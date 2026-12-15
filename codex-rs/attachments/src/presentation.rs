//! PowerPoint decks (PPTX) as Markdown, read from their Office Open XML parts: each slide numbered,
//! its title as a heading, its shapes top then left, groups read in place, tables as Markdown
//! tables, charts as a table of their data, pictures as their alt text, and the speaker notes when
//! there are any.

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::io::Cursor;
use std::io::Read;
use std::io::Seek;
use std::rc::Rc;
use std::time::Instant;

use quick_xml::NsReader;
use quick_xml::XmlVersion;
use quick_xml::events::BytesStart;
use quick_xml::events::Event;
use quick_xml::name::ResolveResult;

use crate::MAX_FILE_BYTES;
use crate::extract::DocumentError;

/// The conventional main part, also used to recognize damaged decks.
pub(crate) const PRESENTATION_PART: &str = "ppt/presentation.xml";
/// The media types accepted, by prefix: decks, slideshows and templates.
const ACCEPTED_TYPE_PREFIX: &str = "application/vnd.openxmlformats-officedocument.presentationml";
/// The main part types of a macro-enabled deck, slideshow and template, which are not accepted,
/// each with the fixed name a refusal gives it, never text from the deck.
const MACRO_ENABLED_TYPES: [(&str, &str); 3] = [
    (
        "application/vnd.ms-powerpoint.presentation.macroenabled.main+xml",
        "application/vnd.ms-powerpoint.presentation.macroEnabled.12",
    ),
    (
        "application/vnd.ms-powerpoint.slideshow.macroenabled.main+xml",
        "application/vnd.ms-powerpoint.slideshow.macroEnabled.12",
    ),
    (
        "application/vnd.ms-powerpoint.template.macroenabled.main+xml",
        "application/vnd.ms-powerpoint.template.macroEnabled.12",
    ),
];
/// How deep elements may nest in a part, libxml2's default limit; deeper parts are refused
/// before their tree is built.
const MAX_XML_DEPTH: usize = 256;
/// How many parser events or rows pass between deadline checks.
const CHECK_EVERY: usize = 4096;
/// A chart's table shows at most this many categories and series, as a sheet's caps.
const MAX_CHART_CATEGORIES: usize = 5_000;
const MAX_CHART_SERIES: usize = 256;
/// How many elements one read parses, across its parts. A dense slide holds a few thousand
/// elements, so this reads a deck of several hundred dense slides with its layouts, masters,
/// notes and charts, while a part of tiny empty elements builds at most a few hundred MB of tree
/// rather than about 45 times its own size.
const MAX_ELEMENTS: usize = 2_000_000;
/// About what one element costs in a part's tree, the node with its name; an element budget
/// refused is told as the tree it would build, in bytes.
const ELEMENT_BYTES: usize = 128;
/// How much Markdown one read writes, the same total a workbook's text may reach. A deck's text is
/// rarely more than a few MB; this stops a chart or shape repeated many times from writing GBs.
const MAX_TEXT_BYTES: usize = MAX_FILE_BYTES;

/// What one read may parse and write.
#[derive(Clone, Copy, Debug)]
struct Limits {
    elements: usize,
    text_bytes: usize,
}

const LIMITS: Limits = Limits {
    elements: MAX_ELEMENTS,
    text_bytes: MAX_TEXT_BYTES,
};

/// The namespaces the reader knows, whatever prefixes a part gives them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ns {
    P,
    A,
    R,
    C,
    Rel,
    Types,
    Svg,
    Other,
}

impl Ns {
    fn of(uri: &[u8]) -> Self {
        match uri {
            b"http://schemas.openxmlformats.org/presentationml/2006/main" => Self::P,
            b"http://schemas.openxmlformats.org/drawingml/2006/main" => Self::A,
            b"http://schemas.openxmlformats.org/officeDocument/2006/relationships" => Self::R,
            b"http://schemas.openxmlformats.org/drawingml/2006/chart" => Self::C,
            b"http://schemas.openxmlformats.org/package/2006/relationships" => Self::Rel,
            b"http://schemas.openxmlformats.org/package/2006/content-types" => Self::Types,
            b"http://schemas.microsoft.com/office/drawing/2016/SVG/main" => Self::Svg,
            _ => Self::Other,
        }
    }
}

/// One element of a part, with its namespace resolved.
#[derive(Debug, Default)]
struct Node {
    ns: Option<Ns>,
    name: String,
    attrs: Vec<(Option<Ns>, String, String)>,
    children: Vec<Node>,
    text: String,
}

impl Node {
    fn is(&self, ns: Ns, name: &str) -> bool {
        self.ns == Some(ns) && self.name == name
    }

    fn child(&self, ns: Ns, name: &str) -> Option<&Node> {
        self.children.iter().find(|child| child.is(ns, name))
    }

    fn children_named<'a>(&'a self, ns: Ns, name: &'a str) -> impl Iterator<Item = &'a Node> {
        self.children.iter().filter(move |child| child.is(ns, name))
    }

    /// The first element down a path of children.
    fn path(&self, steps: &[(Ns, &str)]) -> Option<&Node> {
        steps
            .iter()
            .try_fold(self, |node, (ns, name)| node.child(*ns, name))
    }

    /// An attribute without a namespace, or in `ns`.
    fn attr(&self, ns: Option<Ns>, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(attr_ns, attr_name, _)| *attr_ns == ns && attr_name == name)
            .map(|(_, _, value)| value.as_str())
    }

    fn descendants<'a>(&'a self, ns: Ns, name: &'a str, found: &mut Vec<&'a Node>) {
        for child in &self.children {
            if child.is(ns, name) {
                found.push(child);
            }
            child.descendants(ns, name, found);
        }
    }
}

fn element(reader: &NsReader<&[u8]>, start: &BytesStart<'_>) -> Result<Node, ()> {
    let (resolved, local) = reader.resolver().resolve_element(start.name());
    let ns = match resolved {
        ResolveResult::Bound(uri) => Some(Ns::of(uri.as_ref())),
        _ => None,
    };
    let mut attrs = Vec::new();
    for attr in start.attributes() {
        let attr = attr.map_err(|_| ())?;
        let (resolved, local) = reader.resolver().resolve_attribute(attr.key);
        let attr_ns = match resolved {
            ResolveResult::Bound(uri) => Some(Ns::of(uri.as_ref())),
            _ => None,
        };
        let value = attr
            .normalized_value(XmlVersion::Implicit1_0)
            .map_err(|_| ())?
            .into_owned();
        attrs.push((
            attr_ns,
            String::from_utf8_lossy(local.as_ref()).into_owned(),
            value,
        ));
    }
    Ok(Node {
        ns,
        name: String::from_utf8_lossy(local.as_ref()).into_owned(),
        attrs,
        ..Node::default()
    })
}

/// Why a part could not be read as XML.
#[derive(Debug, PartialEq, Eq)]
enum ParseError {
    /// Malformed, or nested deeper than [`MAX_XML_DEPTH`].
    Malformed,
    TimedOut,
    /// The read's element budget ran out.
    TooManyElements,
}

impl From<()> for ParseError {
    fn from((): ()) -> Self {
        Self::Malformed
    }
}

/// The part's elements as a tree, nested at most [`MAX_XML_DEPTH`] deep, so neither building nor
/// dropping it recurses further, and built within the deadline.
/// Each element spends one of `elements_left`, the read's budget across its parts.
fn parse(bytes: &[u8], deadline: Instant, elements_left: &mut usize) -> Result<Node, ParseError> {
    let mut reader = NsReader::from_reader(bytes);
    let mut buf = Vec::new();
    // The root stands below the part's elements, so an element's depth is the stack's length.
    let mut stack = vec![Node::default()];
    for events in 1usize.. {
        if events.is_multiple_of(CHECK_EVERY) && Instant::now() > deadline {
            return Err(ParseError::TimedOut);
        }
        buf.clear();
        let (_, event) = reader.read_resolved_event_into(&mut buf).map_err(|_| ())?;
        match event {
            Event::Start(start) => {
                if stack.len() > MAX_XML_DEPTH {
                    return Err(ParseError::Malformed);
                }
                spend_element(elements_left)?;
                let node = element(&reader, &start)?;
                stack.push(node);
            }
            Event::Empty(start) => {
                if stack.len() > MAX_XML_DEPTH {
                    return Err(ParseError::Malformed);
                }
                spend_element(elements_left)?;
                let node = element(&reader, &start)?;
                stack.last_mut().ok_or(())?.children.push(node);
            }
            Event::End(_) => {
                let node = stack.pop().ok_or(())?;
                stack.last_mut().ok_or(())?.children.push(node);
            }
            Event::Text(text) => {
                let text = text.xml10_content().map_err(|_| ())?;
                stack.last_mut().ok_or(())?.text.push_str(&text);
            }
            Event::CData(text) => {
                let text = text.decode().map_err(|_| ())?;
                stack.last_mut().ok_or(())?.text.push_str(&text);
            }
            Event::GeneralRef(reference) => {
                let resolved = if reference.is_char_ref() {
                    reference
                        .resolve_char_ref()
                        .ok()
                        .flatten()
                        .map(String::from)
                } else {
                    reference.decode().ok().and_then(|name| {
                        quick_xml::escape::resolve_predefined_entity(&name).map(str::to_string)
                    })
                };
                stack
                    .last_mut()
                    .ok_or(())?
                    .text
                    .push_str(&resolved.ok_or(())?);
            }
            Event::Eof => break,
            _ => {}
        }
    }
    let mut root = stack.pop().ok_or(())?;
    if !stack.is_empty() {
        return Err(ParseError::Malformed);
    }
    Ok(root.children.pop().ok_or(())?)
}

fn spend_element(elements_left: &mut usize) -> Result<(), ParseError> {
    *elements_left = elements_left
        .checked_sub(1)
        .ok_or(ParseError::TooManyElements)?;
    Ok(())
}

/// Whether the part's first element is a presentation, read no further.
fn root_is_presentation(bytes: &[u8], deadline: Instant) -> bool {
    let mut reader = NsReader::from_reader(bytes);
    let mut buf = Vec::new();
    for events in 1usize.. {
        if events.is_multiple_of(CHECK_EVERY) && Instant::now() > deadline {
            return false;
        }
        buf.clear();
        match reader.read_resolved_event_into(&mut buf) {
            Ok((namespace, Event::Start(start) | Event::Empty(start))) => {
                return matches!(namespace, ResolveResult::Bound(ns) if Ns::of(ns.as_ref()) == Ns::P)
                    && start.local_name().as_ref() == b"presentation";
            }
            Ok((_, Event::Eof)) | Err(_) => return false,
            Ok(_) => {}
        }
    }
    false
}

/// A count of the Markdown a read has written against its limit.
#[derive(Clone, Copy, Debug)]
struct TextBudget {
    used: usize,
    limit: usize,
}

impl TextBudget {
    /// Refuses the deck as too large once `more` bytes past those used would pass the limit.
    fn check(self, more: usize) -> Result<(), DocumentError> {
        let size = self.used.saturating_add(more);
        if size > self.limit {
            Err(DocumentError::TooLarge {
                size: size as u64,
                limit: self.limit,
            })
        } else {
            Ok(())
        }
    }
}

/// One relationship of a part.
struct Relationship {
    id: String,
    kind: String,
    target: String,
}

/// The deck's package: its parts, read within the size limit, the element budget and the
/// deadline.
struct Package<R: Read + Seek> {
    zip: zip::ZipArchive<R>,
    read: u64,
    deadline: Instant,
    elements_left: usize,
    element_limit: usize,
    text_limit: usize,
}

impl<R: Read + Seek> Package<R> {
    fn new(zip: zip::ZipArchive<R>, deadline: Instant, limits: Limits) -> Self {
        Self {
            zip,
            read: 0,
            deadline,
            elements_left: limits.elements,
            element_limit: limits.elements,
            text_limit: limits.text_bytes,
        }
    }

    /// The text budget once `used` bytes are written.
    fn text(&self, used: usize) -> TextBudget {
        TextBudget {
            used,
            limit: self.text_limit,
        }
    }

    fn part(&mut self, name: &str) -> Result<Option<Vec<u8>>, DocumentError> {
        self.check_deadline()?;
        let file = match self.zip.by_name(name) {
            Ok(file) => file,
            Err(zip::result::ZipError::FileNotFound) => return Ok(None),
            Err(_) => return Err(DocumentError::Unreadable),
        };
        let limit = MAX_FILE_BYTES as u64;
        let mut bytes = Vec::new();
        // The sizes a package states can be wrong, so the reading counts too.
        file.take(limit.saturating_sub(self.read) + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| DocumentError::Unreadable)?;
        self.read += bytes.len() as u64;
        if self.read > limit {
            return Err(DocumentError::TooLarge {
                size: self.read,
                limit: MAX_FILE_BYTES,
            });
        }
        Ok(Some(bytes))
    }

    fn xml(&mut self, name: &str) -> Result<Option<Node>, DocumentError> {
        match self.part(name)? {
            Some(bytes) => parse(&bytes, self.deadline, &mut self.elements_left)
                .map(Some)
                .map_err(|err| match err {
                    ParseError::Malformed => DocumentError::Unreadable,
                    ParseError::TimedOut => DocumentError::TimedOut,
                    // Too large, as the tree it would build, rather than damaged.
                    ParseError::TooManyElements => DocumentError::TooLarge {
                        size: (self.element_limit as u64 + 1) * ELEMENT_BYTES as u64,
                        limit: self.element_limit.saturating_mul(ELEMENT_BYTES),
                    },
                }),
            None => Ok(None),
        }
    }

    fn check_deadline(&self) -> Result<(), DocumentError> {
        if Instant::now() > self.deadline {
            Err(DocumentError::TimedOut)
        } else {
            Ok(())
        }
    }

    /// The part's relationships to other parts in the package.
    fn relationships(&mut self, part: &str) -> Result<Vec<Relationship>, DocumentError> {
        let (folder, file) = part.rsplit_once('/').unwrap_or(("", part));
        let rels = if folder.is_empty() {
            format!("_rels/{file}.rels")
        } else {
            format!("{folder}/_rels/{file}.rels")
        };
        let Some(root) = self.xml(&rels)? else {
            return Ok(Vec::new());
        };
        Ok(root
            .children_named(Ns::Rel, "Relationship")
            .filter(|rel| rel.attr(None, "TargetMode") != Some("External"))
            .filter_map(|rel| {
                Some(Relationship {
                    id: rel.attr(None, "Id")?.to_string(),
                    kind: rel.attr(None, "Type")?.to_string(),
                    target: resolve(folder, rel.attr(None, "Target")?),
                })
            })
            .collect())
    }
}

/// A relationship's target as a part name, from the folder of the part that holds it.
fn resolve(folder: &str, target: &str) -> String {
    let mut parts: Vec<&str> = if target.starts_with('/') {
        Vec::new()
    } else {
        folder.split('/').filter(|part| !part.is_empty()).collect()
    };
    for piece in target.split('/') {
        match piece {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            piece => parts.push(piece),
        }
    }
    parts.join("/")
}

/// Each relationship's target by its id, indexed once per list so each lookup is direct. The first
/// relationship with an id is the one it names.
fn targets_by_id(relationships: &[Relationship]) -> HashMap<&str, &str> {
    #[cfg(test)]
    index_use::built(relationships.len());
    let mut targets = HashMap::with_capacity(relationships.len());
    for rel in relationships {
        targets
            .entry(rel.id.as_str())
            .or_insert(rel.target.as_str());
    }
    targets
}

/// What this thread's reads did with relationship indexes: the length of each list indexed, and
/// how many ids were looked up in an index.
#[cfg(test)]
mod index_use {
    use std::cell::Cell;
    use std::cell::RefCell;

    thread_local! {
        static BUILT: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
        static LOOKUPS: Cell<usize> = const { Cell::new(0) };
    }

    pub(super) fn built(relationships: usize) {
        BUILT.with_borrow_mut(|built| built.push(relationships));
    }

    pub(super) fn looked_up() {
        LOOKUPS.set(LOOKUPS.get() + 1);
    }

    /// The lists indexed and the lookups made since the last call.
    pub(super) fn take() -> (Vec<usize>, usize) {
        (BUILT.take(), LOOKUPS.take())
    }
}

/// The presentation's slide parts, in its slide list's order.
fn slide_parts(
    presentation: &Node,
    targets: &HashMap<&str, &str>,
    deadline: Instant,
) -> Result<Vec<String>, DocumentError> {
    let Some(list) = presentation.child(Ns::P, "sldIdLst") else {
        return Ok(Vec::new());
    };
    list.children_named(Ns::P, "sldId")
        .enumerate()
        .map(|(index, slide)| {
            if (index + 1).is_multiple_of(CHECK_EVERY) && Instant::now() > deadline {
                return Err(DocumentError::TimedOut);
            }
            slide
                .attr(Some(Ns::R), "id")
                .and_then(|id| {
                    #[cfg(test)]
                    index_use::looked_up();
                    targets.get(id)
                })
                .copied()
                .map(str::to_string)
                .ok_or(DocumentError::Unreadable)
        })
        .collect()
}

fn related_by_kind<'a>(relationships: &'a [Relationship], kind: &str) -> Option<&'a str> {
    relationships
        .iter()
        .find(|rel| rel.kind.rsplit('/').next() == Some(kind))
        .map(|rel| rel.target.as_str())
}

/// Whether the ZIP package at hand holds a deck.
pub(crate) fn is_deck(bytes: &[u8], deadline: Instant) -> bool {
    if Instant::now() > deadline {
        return false;
    }
    let Ok(zip) = zip::ZipArchive::new(Cursor::new(bytes)) else {
        return false;
    };
    if zip.index_for_name(PRESENTATION_PART).is_some() {
        return true;
    }
    let mut package = Package::new(zip, deadline, LIMITS);
    let Ok(main) = main_part(&mut package) else {
        return false;
    };
    if matches!(
        check_type(&mut package, &main),
        Ok(()) | Err(DocumentError::Unsupported { .. })
    ) {
        return true;
    }
    package
        .part(&main)
        .is_ok_and(|part| part.is_some_and(|part| root_is_presentation(&part, deadline)))
}

/// The deck in `bytes` as Markdown.
pub(crate) fn read(bytes: &[u8], deadline: Instant) -> Result<String, DocumentError> {
    read_within(bytes, deadline, LIMITS)
}

/// The deck in `bytes` as Markdown, parsing and writing within `limits`.
fn read_within(bytes: &[u8], deadline: Instant, limits: Limits) -> Result<String, DocumentError> {
    let zip = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|_| DocumentError::Unreadable)?;
    // A deck whose parts say they would inflate past the limit is refused before any is read.
    // Parts written with data descriptors state no size; the reading counts them.
    if let Some(stated) = zip.decompressed_size()
        && stated > MAX_FILE_BYTES as u128
    {
        return Err(DocumentError::TooLarge {
            size: u64::try_from(stated).unwrap_or(u64::MAX),
            limit: MAX_FILE_BYTES,
        });
    }
    let mut package = Package::new(zip, deadline, limits);
    let main_part = main_part(&mut package)?;
    check_type(&mut package, &main_part)?;
    let presentation = package.xml(&main_part)?.ok_or(DocumentError::Unreadable)?;
    let presentation_rels = package.relationships(&main_part)?;
    let slide_parts = slide_parts(
        &presentation,
        &targets_by_id(&presentation_rels),
        package.deadline,
    )?;

    let mut markdown = String::new();
    let mut layouts_read = LayoutCache::default();
    for (index, slide_part) in slide_parts.iter().enumerate() {
        markdown.push_str(&format!("\n\n<!-- Slide number: {} -->\n", index + 1));
        let slide = package.xml(slide_part)?.ok_or(DocumentError::Unreadable)?;
        let slide_rels = package.relationships(slide_part)?;
        let layouts = layouts_read.of(&mut package, &slide_rels)?;
        let tree = slide
            .path(&[(Ns::P, "cSld"), (Ns::P, "spTree")])
            .ok_or(DocumentError::Unreadable)?;
        let title = title_shape(tree);
        let mut context = SlideContext {
            package: &mut package,
            targets: &targets_by_id(&slide_rels),
            layouts: &layouts,
            title,
        };
        for shape in sorted_shapes(tree, &layouts) {
            context.write_shape(shape, &mut markdown)?;
        }
        trim_in_place(&mut markdown);

        if let Some(notes_part) = related_by_kind(&slide_rels, "notesSlide") {
            let notes_text = package
                .xml(notes_part)?
                .and_then(|notes| notes_text(&notes))
                .unwrap_or_default();
            if !notes_text.trim().is_empty() {
                markdown.push_str("\n\n### Notes:\n");
                markdown.push_str(&notes_text);
                trim_in_place(&mut markdown);
            }
        }
        package.text(markdown.len()).check(0)?;
    }
    Ok(markdown.trim().to_string())
}

/// `text.trim()`, without copying what stays.
fn trim_in_place(text: &mut String) {
    text.truncate(text.trim_end().len());
    let start = text.len() - text.trim_start().len();
    text.drain(..start);
}

/// The package's main part: the target of `_rels/.rels`'s office document relationship.
fn main_part<R: Read + Seek>(package: &mut Package<R>) -> Result<String, DocumentError> {
    package
        .relationships("")?
        .into_iter()
        .find(|rel| rel.kind.rsplit('/').next() == Some("officeDocument"))
        .map(|rel| rel.target)
        .ok_or(DocumentError::Unreadable)
}

/// A deck is accepted by its media type's prefix: a deck, a slideshow or a template, not a
/// macro-enabled deck. The bytes give the main part's type in the package's content types: an
/// override for its name, matched in any case, else the default for its extension. No text from
/// the deck goes into the refusal: a macro-enabled deck is named by a fixed type, and any other
/// type JT does not read makes the deck unreadable.
fn check_type<R: Read + Seek>(package: &mut Package<R>, main: &str) -> Result<(), DocumentError> {
    let Some(types) = package.xml("[Content_Types].xml")? else {
        return Err(DocumentError::Unreadable);
    };
    let part_name = format!("/{main}");
    let extension = main.rsplit_once('.').map(|(_, extension)| extension);
    let main_type = types
        .children_named(Ns::Types, "Override")
        .find(|item| {
            item.attr(None, "PartName")
                .is_some_and(|name| name.eq_ignore_ascii_case(&part_name))
        })
        .or_else(|| {
            types.children_named(Ns::Types, "Default").find(|item| {
                item.attr(None, "Extension")
                    .zip(extension)
                    .is_some_and(|(given, own)| given.eq_ignore_ascii_case(own))
            })
        })
        .and_then(|item| item.attr(None, "ContentType"))
        .ok_or(DocumentError::Unreadable)?
        .to_ascii_lowercase();
    if main_type.starts_with(ACCEPTED_TYPE_PREFIX) {
        Ok(())
    } else if let Some((_, name)) = MACRO_ENABLED_TYPES
        .iter()
        .find(|(main, _)| *main == main_type)
    {
        Err(DocumentError::Unsupported {
            mime: Some(name.to_string()),
        })
    } else {
        Err(DocumentError::Unreadable)
    }
}

/// A shape's top and left, when it has them.
type Place = Option<(i64, i64)>;

/// A master's placeholders' places, by type; the first of a type counts.
type MasterPlaces = HashMap<String, Place>;

/// The placeholders a slide's shapes take their places from: its layout's, by index, and its
/// master's, by type. Indexed once per layout, so each shape's lookup is direct.
#[derive(Default)]
struct Layouts {
    by_index: HashMap<u32, (Place, String)>,
    master: Rc<MasterPlaces>,
}

impl Layouts {
    /// Where a slide placeholder sits when it gives no place of its own.
    fn inherited(&self, index: u32) -> Option<(i64, i64)> {
        let (offset, kind) = self.by_index.get(&index)?;
        offset.or_else(|| self.master.get(master_type(kind)).copied().flatten())
    }
}

/// The deck's layouts and masters, each read and counted once.
#[derive(Default)]
struct LayoutCache {
    layouts: HashMap<String, Rc<Layouts>>,
    masters: HashMap<String, Rc<MasterPlaces>>,
}

impl LayoutCache {
    fn of<R: Read + Seek>(
        &mut self,
        package: &mut Package<R>,
        slide_rels: &[Relationship],
    ) -> Result<Rc<Layouts>, DocumentError> {
        let Some(layout_part) = related_by_kind(slide_rels, "slideLayout").map(str::to_string)
        else {
            return Ok(Rc::new(Layouts::default()));
        };
        if let Some(layouts) = self.layouts.get(&layout_part) {
            return Ok(Rc::clone(layouts));
        }
        let mut layouts = Layouts::default();
        if let Some(layout) = package.xml(&layout_part)? {
            for placeholder in placeholders(&layout) {
                layouts
                    .by_index
                    .entry(placeholder_index(placeholder))
                    .or_insert_with(|| {
                        (
                            own_offset(placeholder),
                            placeholder_type(placeholder).to_string(),
                        )
                    });
            }
        }
        let layout_rels = package.relationships(&layout_part)?;
        if let Some(master_part) = related_by_kind(&layout_rels, "slideMaster") {
            layouts.master = match self.masters.get(master_part) {
                Some(master) => Rc::clone(master),
                None => {
                    let mut places = MasterPlaces::new();
                    if let Some(master) = package.xml(master_part)? {
                        for placeholder in placeholders(&master) {
                            places
                                .entry(placeholder_type(placeholder).to_string())
                                .or_insert_with(|| own_offset(placeholder));
                        }
                    }
                    let places = Rc::new(places);
                    self.masters
                        .insert(master_part.to_string(), Rc::clone(&places));
                    places
                }
            };
        }
        let layouts = Rc::new(layouts);
        self.layouts.insert(layout_part, Rc::clone(&layouts));
        Ok(layouts)
    }
}

/// From a layout placeholder's type to the master placeholder it inherits.
fn master_type(kind: &str) -> &'static str {
    match kind {
        "title" | "ctrTitle" => "title",
        "dt" => "dt",
        "ftr" => "ftr",
        "sldNum" => "sldNum",
        _ => "body",
    }
}

/// The top-level shape elements of a part's shape tree that are placeholders.
fn placeholders(part: &Node) -> Vec<&Node> {
    part.path(&[(Ns::P, "cSld"), (Ns::P, "spTree")])
        .map(|tree| {
            tree.children
                .iter()
                .filter(|shape| placeholder(shape).is_some())
                .collect()
        })
        .unwrap_or_default()
}

/// A shape's non-visual properties: `nvSpPr`, `nvPicPr`, `nvGraphicFramePr`, `nvGrpSpPr` or
/// `nvCxnSpPr`.
fn non_visual(shape: &Node) -> Option<&Node> {
    shape
        .children
        .iter()
        .find(|child| child.ns == Some(Ns::P) && child.name.starts_with("nv"))
}

fn placeholder(shape: &Node) -> Option<&Node> {
    non_visual(shape)?.path(&[(Ns::P, "nvPr"), (Ns::P, "ph")])
}

fn placeholder_index(shape: &Node) -> u32 {
    placeholder(shape)
        .and_then(|ph| ph.attr(None, "idx"))
        .and_then(|idx| idx.parse().ok())
        .unwrap_or(0)
}

fn placeholder_type(shape: &Node) -> &str {
    placeholder(shape)
        .and_then(|ph| ph.attr(None, "type"))
        .unwrap_or("obj")
}

/// The slide's title: the first top-level placeholder with index 0.
fn title_shape(tree: &Node) -> Option<*const Node> {
    tree.children
        .iter()
        .find(|shape| placeholder(shape).is_some() && placeholder_index(shape) == 0)
        .map(|shape| shape as *const Node)
}

/// The shape's own top and left, from its transform.
fn own_offset(shape: &Node) -> Option<(i64, i64)> {
    let transform = match shape.name.as_str() {
        "graphicFrame" => shape.child(Ns::P, "xfrm"),
        "grpSp" => shape.path(&[(Ns::P, "grpSpPr"), (Ns::A, "xfrm")]),
        _ => shape.path(&[(Ns::P, "spPr"), (Ns::A, "xfrm")]),
    }?;
    let offset = transform.child(Ns::A, "off")?;
    let top = offset.attr(None, "y")?.parse().ok()?;
    let left = offset.attr(None, "x")?.parse().ok()?;
    Some((top, left))
}

fn offset(shape: &Node, layouts: &Layouts) -> Option<(i64, i64)> {
    own_offset(shape).or_else(|| {
        placeholder(shape)
            .is_some()
            .then(|| layouts.inherited(placeholder_index(shape)))
            .flatten()
    })
}

const SHAPES: [&str; 5] = ["sp", "pic", "graphicFrame", "grpSp", "cxnSp"];

/// A tree's shapes sorted top then left, a missing place first.
fn sorted_shapes<'a>(tree: &'a Node, layouts: &Layouts) -> Vec<&'a Node> {
    let mut shapes: Vec<(&Node, (i64, i64))> = tree
        .children
        .iter()
        .filter(|child| child.ns == Some(Ns::P) && SHAPES.contains(&child.name.as_str()))
        .map(|shape| {
            let (top, left) = match offset(shape, layouts) {
                Some((top, left)) => (top, left),
                None => (i64::MIN, i64::MIN),
            };
            (shape, (top, left))
        })
        .collect();
    shapes.sort_by_key(|(_, place)| *place);
    shapes.into_iter().map(|(shape, _)| shape).collect()
}

/// A text frame's text: its paragraphs on lines, a line break inside one as a new line.
fn text_frame(body: &Node) -> String {
    body.children_named(Ns::A, "p")
        .map(|paragraph| {
            let mut text = String::new();
            for run in &paragraph.children {
                match (run.ns, run.name.as_str()) {
                    (Some(Ns::A), "r" | "fld") => {
                        if let Some(t) = run.child(Ns::A, "t") {
                            text.push_str(&t.text);
                        }
                    }
                    (Some(Ns::A), "br") => text.push('\n'),
                    _ => {}
                }
            }
            text
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The notes slide's body placeholder text.
fn notes_text(notes: &Node) -> Option<String> {
    let tree = notes.path(&[(Ns::P, "cSld"), (Ns::P, "spTree")])?;
    let body = tree.children.iter().find(|shape| {
        shape.is(Ns::P, "sp")
            && placeholder(shape).and_then(|ph| ph.attr(None, "type")) == Some("body")
    })?;
    body.child(Ns::P, "txBody").map(text_frame)
}

const CHART_URI: &str = "http://schemas.openxmlformats.org/drawingml/2006/chart";

struct SlideContext<'p, 'r, R: Read + Seek> {
    package: &'p mut Package<R>,
    targets: &'r HashMap<&'r str, &'r str>,
    layouts: &'r Layouts,
    title: Option<*const Node>,
}

impl<R: Read + Seek> SlideContext<'_, '_, R> {
    fn write_shape(&mut self, shape: &Node, out: &mut String) -> Result<(), DocumentError> {
        self.package.check_deadline()?;
        self.package.text(out.len()).check(0)?;
        if is_picture(shape) {
            out.push_str(&picture(shape));
        }
        let data = shape.path(&[(Ns::A, "graphic"), (Ns::A, "graphicData")]);
        if shape.is(Ns::P, "graphicFrame")
            && let Some(table) = data.and_then(|data| data.child(Ns::A, "tbl"))
        {
            out.push_str(&markdown_table(table));
        }
        let chart = (shape.is(Ns::P, "graphicFrame")
            && data.and_then(|data| data.attr(None, "uri")) == Some(CHART_URI))
        .then(|| data.and_then(|data| data.child(Ns::C, "chart")))
        .flatten();
        if let Some(chart) = chart {
            let part = chart
                .attr(Some(Ns::R), "id")
                .and_then(|id| {
                    #[cfg(test)]
                    index_use::looked_up();
                    self.targets.get(id)
                })
                .copied()
                .map(str::to_string);
            let chart = match part {
                Some(part) => self.package.xml(&part)?,
                None => None,
            };
            let text = self.package.text(out.len());
            out.push_str(&chart_markdown(
                chart.as_ref(),
                self.package.deadline,
                text,
            )?);
        } else if shape.is(Ns::P, "sp") {
            // An autoshape always has a text frame, empty without a text body.
            let text = shape
                .child(Ns::P, "txBody")
                .map(text_frame)
                .unwrap_or_default();
            if self.title.is_some_and(|title| std::ptr::eq(title, shape)) {
                if !text.trim().is_empty() {
                    out.push_str("# ");
                    out.push_str(text.trim_start());
                    out.push('\n');
                }
            } else {
                out.push_str(&text);
                out.push('\n');
            }
        }
        if shape.is(Ns::P, "grpSp") {
            for member in sorted_shapes(shape, self.layouts) {
                self.write_shape(member, out)?;
            }
        }
        Ok(())
    }
}

/// A picture, or a placeholder holding an image.
fn is_picture(shape: &Node) -> bool {
    if !shape.is(Ns::P, "pic") {
        return false;
    }
    if placeholder(shape).is_none() {
        // A picture holding a video is a movie, which is skipped.
        let video = non_visual(shape)
            .and_then(|nv| nv.path(&[(Ns::P, "nvPr"), (Ns::A, "videoFile")]))
            .is_some();
        return !video;
    }
    let mut blips = Vec::new();
    shape.descendants(Ns::A, "blip", &mut blips);
    let mut svgs = Vec::new();
    shape.descendants(Ns::Svg, "svgBlip", &mut svgs);
    blips
        .iter()
        .any(|blip| blip.attr(Some(Ns::R), "embed").is_some())
        || svgs
            .iter()
            .any(|svg| svg.attr(Some(Ns::R), "embed").is_some())
}

/// A picture as Markdown: its alt text, else its name, and a file name made from its name.
fn picture(shape: &Node) -> String {
    let properties = non_visual(shape).and_then(|nv| nv.child(Ns::P, "cNvPr"));
    let name = properties
        .and_then(|cnv| cnv.attr(None, "name"))
        .unwrap_or_default();
    let description = properties
        .and_then(|cnv| cnv.attr(None, "descr"))
        .unwrap_or_default();
    let alt = if description.trim().is_empty() {
        name
    } else {
        description
    };
    let alt = alt
        .chars()
        .map(|c| {
            if matches!(c, '\r' | '\n' | '[' | ']') {
                ' '
            } else {
                c
            }
        })
        .collect::<String>();
    let alt = alt.split_whitespace().collect::<Vec<_>>().join(" ");
    let file = name
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '_')
        .collect::<String>();
    format!("\n![{alt}]({file}.jpg)\n")
}

/// A table as a Markdown table, its first row the header.
fn markdown_table(table: &Node) -> String {
    let rows = table
        .children_named(Ns::A, "tr")
        .map(|row| {
            row.children_named(Ns::A, "tc")
                .map(|cell| {
                    let text = cell
                        .child(Ns::A, "txBody")
                        .map(text_frame)
                        .unwrap_or_default();
                    text.split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                        .replace('*', "\\*")
                        .replace('_', "\\_")
                })
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let Some(header) = rows.first() else {
        return "\n".to_string();
    };
    let line = |cells: &[String]| format!("| {} |", cells.join(" | "));
    let mut lines = vec![
        line(header),
        format!("| {} |", vec!["---"; header.len()].join(" | ")),
    ];
    lines.extend(rows[1..].iter().map(|row| line(row)));
    format!("{}\n", lines.join("\n"))
}

/// The plot types whose series are read; any other makes the chart unsupported.
const PLOT_TYPES: [&str; 8] = [
    "areaChart",
    "barChart",
    "bubbleChart",
    "doughnutChart",
    "lineChart",
    "pieChart",
    "radarChart",
    "scatterChart",
];
/// All plot elements a plot area may hold.
const ALL_PLOT_TYPES: [&str; 16] = [
    "areaChart",
    "area3DChart",
    "barChart",
    "bar3DChart",
    "bubbleChart",
    "doughnutChart",
    "lineChart",
    "line3DChart",
    "ofPieChart",
    "pieChart",
    "pie3DChart",
    "radarChart",
    "scatterChart",
    "stockChart",
    "surfaceChart",
    "surface3DChart",
];

/// A chart as its title and a table of its categories and series values, or
/// "[unsupported chart]" when it cannot be read that way.
/// The table stops once it would pass `text`.
fn chart_markdown(
    chart_part: Option<&Node>,
    deadline: Instant,
    text: TextBudget,
) -> Result<String, DocumentError> {
    Ok(chart_table(chart_part, deadline, text)?
        .unwrap_or_else(|| "\n\n[unsupported chart]\n\n".to_string()))
}

fn chart_table(
    chart_part: Option<&Node>,
    deadline: Instant,
    text: TextBudget,
) -> Result<Option<String>, DocumentError> {
    let Some(chart) = chart_part.and_then(|part| part.child(Ns::C, "chart")) else {
        return Ok(None);
    };
    let mut markdown = "\n\n### Chart".to_string();
    if let Some(rich) = chart.path(&[(Ns::C, "title"), (Ns::C, "tx"), (Ns::C, "rich")]) {
        markdown.push_str(": ");
        markdown.push_str(&text_frame(rich));
    }
    markdown.push_str("\n\n");
    let Some(plot_area) = chart.child(Ns::C, "plotArea") else {
        return Ok(None);
    };
    let plots = plot_area
        .children
        .iter()
        .filter(|child| child.ns == Some(Ns::C) && ALL_PLOT_TYPES.contains(&child.name.as_str()))
        .collect::<Vec<_>>();
    let Some(first) = plots.first() else {
        return Ok(None);
    };
    if plots
        .iter()
        .any(|plot| !PLOT_TYPES.contains(&plot.name.as_str()))
    {
        return Ok(None);
    }
    let categories = first
        .child(Ns::C, "ser")
        .and_then(|series| series.child(Ns::C, "cat"))
        .map(points)
        .unwrap_or_default();
    let series = plots
        .iter()
        .flat_map(|plot| {
            let mut series = plot.children_named(Ns::C, "ser").collect::<Vec<_>>();
            series.sort_by_key(|ser| {
                ser.child(Ns::C, "order")
                    .and_then(|order| order.attr(None, "val"))
                    .and_then(|val| val.parse::<i64>().ok())
                    .unwrap_or(0)
            });
            let value_name = match plot.name.as_str() {
                "scatterChart" | "bubbleChart" => "yVal",
                _ => "val",
            };
            series.into_iter().map(move |ser| (ser, value_name))
        })
        .collect::<Vec<_>>();
    // The table is cut at the caps, as a sheet is, rather than built whole.
    let shown_series = &series[..series.len().min(MAX_CHART_SERIES)];
    let shown_categories = categories.count.min(MAX_CHART_CATEGORIES);
    let values = shown_series
        .iter()
        .map(|(ser, value_name)| ser.child(Ns::C, value_name).map(points).unwrap_or_default())
        .collect::<Vec<_>>();
    let line = |cells: &[String]| format!("| {} |", cells.join(" | "));
    let header = std::iter::once("Category".to_string())
        .chain(shown_series.iter().map(|(ser, _)| series_name(ser)))
        .collect::<Vec<_>>();
    let mut lines = vec![
        line(&header),
        format!("|{}|", vec!["---"; header.len()].join("|")),
    ];
    let mut written = markdown.len() + lines.iter().map(|line| line.len() + 1).sum::<usize>();
    text.check(written)?;
    for index in 0..shown_categories {
        if (index + 1).is_multiple_of(CHECK_EVERY) && Instant::now() > deadline {
            return Err(DocumentError::TimedOut);
        }
        let mut row = vec![categories.get(index).unwrap_or_default().to_string()];
        for series_values in &values {
            row.push(python_float(
                series_values
                    .get(index)
                    .and_then(|value| value.parse::<f64>().ok()),
            ));
        }
        let row = line(&row);
        written += row.len() + 1;
        text.check(written)?;
        lines.push(row);
    }
    let mut cuts = Vec::new();
    if categories.count > shown_categories {
        cuts.push(format!(
            "{shown_categories} of {} categories",
            categories.count
        ));
    }
    if series.len() > shown_series.len() {
        cuts.push(format!("{} of {} series", shown_series.len(), series.len()));
    }
    if !cuts.is_empty() {
        lines.push(format!("[Chart cut: showing {}.]", cuts.join(" and ")));
    }
    markdown.push_str(&lines.join("\n"));
    Ok(Some(markdown))
}

/// A series' name, from its cached text.
fn series_name(series: &Node) -> String {
    let Some(tx) = series.child(Ns::C, "tx") else {
        return String::new();
    };
    if let Some(value) = tx.child(Ns::C, "v") {
        return value.text.clone();
    }
    tx.path(&[(Ns::C, "strRef"), (Ns::C, "strCache")])
        .and_then(|cache| cache.child(Ns::C, "pt"))
        .and_then(|pt| pt.child(Ns::C, "v"))
        .map(|value| value.text.clone())
        .unwrap_or_default()
}

/// A reference's cached points: how many it declares, and those it holds, by index. Only the
/// points present are kept, so a large declared count costs nothing.
#[derive(Debug, Default, PartialEq, Eq)]
struct Points {
    count: usize,
    present: BTreeMap<usize, String>,
}

impl Points {
    fn get(&self, index: usize) -> Option<&str> {
        self.present.get(&index).map(String::as_str)
    }
}

fn points(reference: &Node) -> Points {
    let cache = ["strRef", "numRef", "multiLvlStrRef"]
        .iter()
        .find_map(|kind| reference.child(Ns::C, kind))
        .and_then(|reference| {
            reference
                .children
                .iter()
                .find(|child| child.ns == Some(Ns::C) && child.name.ends_with("Cache"))
        })
        .or_else(|| {
            ["strLit", "numLit"]
                .iter()
                .find_map(|kind| reference.child(Ns::C, kind))
        });
    let Some(cache) = cache else {
        return Points::default();
    };
    // A multi-level reference's categories are its leaf level.
    let level = cache.child(Ns::C, "lvl").unwrap_or(cache);
    let count = cache
        .child(Ns::C, "ptCount")
        .and_then(|count| count.attr(None, "val"))
        .and_then(|val| val.parse::<usize>().ok())
        .unwrap_or(0);
    let mut present = BTreeMap::new();
    for point in level.children_named(Ns::C, "pt") {
        let Some(index) = point
            .attr(None, "idx")
            .and_then(|idx| idx.parse::<usize>().ok())
        else {
            continue;
        };
        if index >= count {
            continue;
        }
        match point.child(Ns::C, "v") {
            Some(value) => present.insert(index, value.text.clone()),
            None => present.remove(&index),
        };
    }
    Points { count, present }
}

/// A value as Python's `repr` prints a float, `None` for a missing one: the shortest digits,
/// in exponent form below 1e-4 or from 1e16.
fn python_float(value: Option<f64>) -> String {
    let Some(value) = value else {
        return "None".to_string();
    };
    if value.is_nan() {
        return "nan".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 { "inf" } else { "-inf" }.to_string();
    }
    let scientific = format!("{value:e}");
    let (mantissa, exponent) = scientific
        .split_once('e')
        .unwrap_or((scientific.as_str(), "0"));
    let exponent = exponent.parse::<i32>().unwrap_or(0);
    if value != 0.0 && !(-4..16).contains(&exponent) {
        let sign = if exponent < 0 { '-' } else { '+' };
        return format!("{mantissa}e{sign}{:02}", exponent.abs());
    }
    let fixed = value.to_string();
    if fixed.contains('.') {
        fixed
    } else {
        format!("{fixed}.0")
    }
}

#[cfg(test)]
#[path = "presentation_tests.rs"]
mod tests;
