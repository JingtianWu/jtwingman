use super::*;
use lopdf::Dictionary;
use lopdf::Document;
use lopdf::EncryptionState;
use lopdf::EncryptionVersion;
use lopdf::Object;
use lopdf::ObjectId;
use lopdf::Permissions;
use lopdf::Stream;
use lopdf::dictionary;
use pdfium_render::prelude::PdfFormFieldCommon;
use pretty_assertions::assert_eq;

const PAGE_WIDTH: f64 = 612.0;
const PAGE_HEIGHT: f64 = 792.0;

const FLAG_MULTILINE: i64 = 1 << 12;
const FLAG_RADIO: i64 = 1 << 15;
const FLAG_PUSH_BUTTON: i64 = 1 << 16;
const FLAG_COMBO: i64 = 1 << 17;
const FLAG_EDIT: i64 = 1 << 18;
const FLAG_COMB: i64 = 1 << 24;

fn numbers(values: &[f64]) -> Object {
    Object::Array(
        values
            .iter()
            .map(|&value| {
                if value.fract() == 0.0 {
                    Object::Integer(value as i64)
                } else {
                    Object::Real(value as f32)
                }
            })
            .collect(),
    )
}

/// Sets every entry of `entries` on `dict`, replacing what it held.
fn overwrite(dict: &mut Dictionary, entries: &Dictionary) {
    for (key, value) in entries.iter() {
        dict.set(key.clone(), value.clone());
    }
}

fn text(value: &str) -> Object {
    Object::string_literal(value)
}

fn javascript(code: &str) -> Object {
    Object::Dictionary(dictionary! { "S" => "JavaScript", "JS" => text(code) })
}

/// Builds a form the way PDF writers lay them out: pages with widget annotations, and an
/// `/AcroForm` whose fields keep their values and appearances.
struct FormBuilder {
    doc: Document,
    pages: Vec<ObjectId>,
    annotations: Vec<Vec<Object>>,
    fields: Vec<Object>,
}

impl FormBuilder {
    fn new(page_count: usize) -> Self {
        let mut doc = Document::with_version("1.7");
        let pages = (0..page_count).map(|_| doc.new_object_id()).collect();
        FormBuilder {
            doc,
            pages,
            annotations: vec![Vec::new(); page_count],
            fields: Vec::new(),
        }
    }

    /// A form XObject the size of `rect`, drawing `content`.
    fn appearance(&mut self, rect: [f64; 4], content: &str) -> Object {
        let stream = Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Form",
                "BBox" => numbers(&[0.0, 0.0, rect[2] - rect[0], rect[3] - rect[1]]),
            },
            content.as_bytes().to_vec(),
        );
        Object::Reference(self.doc.add_object(stream))
    }

    /// A widget on `page`, kept in its annotations.
    fn widget(
        &mut self,
        page: usize,
        rect: [f64; 4],
        parent: Option<ObjectId>,
        extra: Dictionary,
    ) -> ObjectId {
        let mut widget = dictionary! {
            "Type" => "Annot",
            "Subtype" => "Widget",
            "Rect" => numbers(&rect),
            "P" => self.pages[page],
            "F" => 4,
            "MK" => dictionary! { "BG" => numbers(&[1.0, 1.0, 1.0]), "BC" => numbers(&[0.65, 0.75, 0.71]) },
            "BS" => dictionary! { "W" => 1 },
        };
        if let Some(parent) = parent {
            widget.set("Parent", parent);
        }
        overwrite(&mut widget, &extra);
        let id = self.doc.add_object(widget);
        self.annotations[page].push(Object::Reference(id));
        id
    }

    /// A field whose widgets are its kids, each `(page, rect, extra widget entries)`.
    fn field(
        &mut self,
        parent: Option<ObjectId>,
        entries: Dictionary,
        widgets: Vec<(usize, [f64; 4], Dictionary)>,
    ) -> ObjectId {
        let id = self.doc.new_object_id();
        let kids: Vec<Object> = widgets
            .into_iter()
            .map(|(page, rect, extra)| Object::Reference(self.widget(page, rect, Some(id), extra)))
            .collect();
        let mut field = entries;
        field.set("Kids", kids);
        if let Some(parent) = parent {
            field.set("Parent", parent);
        } else {
            self.fields.push(Object::Reference(id));
        }
        self.doc.objects.insert(id, Object::Dictionary(field));
        id
    }

    /// A field that is its own widget.
    fn merged_field(&mut self, page: usize, rect: [f64; 4], entries: Dictionary) -> ObjectId {
        let id = self.widget(page, rect, /*parent*/ None, entries);
        self.fields.push(Object::Reference(id));
        id
    }

    /// A text field with one widget and an empty appearance, as after a writer's last save.
    fn text_field(
        &mut self,
        name: &str,
        page: usize,
        rect: [f64; 4],
        extra: Dictionary,
    ) -> ObjectId {
        let empty = self.appearance(rect, "/Tx BMC\nEMC\n");
        let mut entries = dictionary! {
            "FT" => "Tx",
            "T" => text(name),
            "DA" => text("0 g /Helv 12 Tf"),
        };
        overwrite(&mut entries, &extra);
        self.field(
            /*parent*/ None,
            entries,
            vec![(
                page,
                rect,
                dictionary! { "AP" => dictionary! { "N" => empty } },
            )],
        )
    }

    /// Button states drawn as a filled square when on and an outline when off.
    fn states(&mut self, rect: [f64; 4], on: &str) -> Object {
        let width = rect[2] - rect[0];
        let height = rect[3] - rect[1];
        let on_stream = self.appearance(
            rect,
            &format!("0 g 3 3 {} {} re f\n", width - 6.0, height - 6.0),
        );
        let off_stream = self.appearance(
            rect,
            &format!("0 G 0.5 0.5 {} {} re S\n", width - 1.0, height - 1.0),
        );
        Object::Dictionary(dictionary! { on => on_stream, "Off" => off_stream })
    }

    fn button_widget(
        &mut self,
        page: usize,
        rect: [f64; 4],
        on: &str,
        state: &str,
    ) -> (usize, [f64; 4], Dictionary) {
        let states = self.states(rect, on);
        (
            page,
            rect,
            dictionary! { "AS" => state, "AP" => dictionary! { "N" => states } },
        )
    }

    fn finish(mut self, catalog_extra: Dictionary, form_extra: Dictionary) -> Vec<u8> {
        let pages_id = self.doc.new_object_id();
        for (index, &page) in self.pages.iter().enumerate() {
            let contents = self
                .doc
                .add_object(Stream::new(Dictionary::new(), Vec::new()));
            self.doc.objects.insert(
                page,
                Object::Dictionary(dictionary! {
                    "Type" => "Page",
                    "Parent" => pages_id,
                    "MediaBox" => numbers(&[0.0, 0.0, PAGE_WIDTH, PAGE_HEIGHT]),
                    "Contents" => contents,
                    "Annots" => self.annotations[index].clone(),
                }),
            );
        }
        let kids: Vec<Object> = self
            .pages
            .iter()
            .map(|&page| Object::Reference(page))
            .collect();
        self.doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => kids,
                "Count" => self.pages.len() as i64,
            }),
        );
        let helv = self.doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
            "Encoding" => "WinAnsiEncoding",
        });
        let mut form = dictionary! {
            "Fields" => self.fields.clone(),
            "DA" => text("0 g /Helv 0 Tf"),
            "DR" => dictionary! { "Font" => dictionary! { "Helv" => helv } },
        };
        overwrite(&mut form, &form_extra);
        let form = self.doc.add_object(form);
        let mut catalog =
            dictionary! { "Type" => "Catalog", "Pages" => pages_id, "AcroForm" => form };
        overwrite(&mut catalog, &catalog_extra);
        let catalog = self.doc.add_object(catalog);
        self.doc.trailer.set("Root", catalog);
        self.doc.trailer.set(
            "ID",
            Object::Array(vec![
                Object::string_literal(b"0123456789abcdef".to_vec()),
                Object::string_literal(b"fedcba9876543210".to_vec()),
            ]),
        );
        let mut bytes = Vec::new();
        self.doc.save_to(&mut bytes).expect("save the form");
        bytes
    }
}

/// A sample permission form, with a field of every other kind beside it: radio groups with and
/// without export values, dropdowns, a list, a comb field, a field with a widget on each page,
/// a push button, a signature, and scripts in the places forms keep them.
fn sample_form_builder() -> FormBuilder {
    let mut form = FormBuilder::new(/*page_count*/ 2);

    // Page 1.
    form.text_field(
        "participant_name",
        /*page*/ 0,
        [48.0, 395.0, 564.0, 425.0],
        Dictionary::new(),
    );
    let guardian_rect = [48.0, 305.0, 564.0, 335.0];
    let guardian_appearance = form.appearance(guardian_rect, "/Tx BMC\nEMC\n");
    form.merged_field(
        /*page*/ 0,
        guardian_rect,
        dictionary! {
            "FT" => "Tx",
            "T" => text("guardian_name"),
            "V" => text("Rui Lima"),
            "DA" => text("0 g /Helv 12 Tf"),
            "AP" => dictionary! { "N" => guardian_appearance },
            "AA" => dictionary! { "K" => javascript("event.rc = true;") },
        },
    );
    let contact = form.field(
        /*parent*/ None,
        dictionary! { "T" => text("contact") },
        Vec::new(),
    );
    let email_rect = [48.0, 250.0, 300.0, 270.0];
    let email_appearance = form.appearance(email_rect, "/Tx BMC\nEMC\n");
    let email = form.field(
        Some(contact),
        dictionary! { "FT" => "Tx", "T" => text("email"), "DA" => text("0 g /Helv 10 Tf") },
        vec![(
            0,
            email_rect,
            dictionary! { "AP" => dictionary! { "N" => email_appearance } },
        )],
    );
    form.doc
        .get_dictionary_mut(contact)
        .expect("contact")
        .set("Kids", vec![Object::Reference(email)]);
    let shared_rect = [48.0, 200.0, 300.0, 220.0];
    let shared_first = form.appearance(shared_rect, "/Tx BMC\nEMC\n");
    let shared_second = form.appearance(shared_rect, "/Tx BMC\nEMC\n");
    form.field(
        /*parent*/ None,
        dictionary! { "FT" => "Tx", "T" => text("shared_name"), "DA" => text("0 g /Helv 12 Tf") },
        vec![
            (
                0,
                shared_rect,
                dictionary! { "AP" => dictionary! { "N" => shared_first } },
            ),
            (
                1,
                shared_rect,
                dictionary! { "AP" => dictionary! { "N" => shared_second } },
            ),
        ],
    );
    form.merged_field(
        /*page*/ 0,
        [400.0, 40.0, 500.0, 70.0],
        dictionary! {
            "FT" => "Btn",
            "Ff" => FLAG_PUSH_BUTTON,
            "T" => text("submit"),
            "DA" => text("0 g /Helv 0 Tf"),
            "MK" => dictionary! { "CA" => text("Submit"), "BG" => numbers(&[0.9, 0.9, 0.9]) },
            "A" => javascript("this.submitForm('https://example.com');"),
        },
    );
    form.merged_field(
        /*page*/ 0,
        [300.0, 40.0, 390.0, 70.0],
        dictionary! { "FT" => "Sig", "T" => text("signature") },
    );

    // Page 2.
    form.text_field(
        "emergency_phone",
        /*page*/ 1,
        [48.0, 490.0, 564.0, 520.0],
        dictionary! { "Q" => 2, "DA" => text("0 0 1 rg /Helv 0 Tf") },
    );
    form.text_field(
        "additional_notes",
        /*page*/ 1,
        [48.0, 375.0, 564.0, 437.0],
        dictionary! { "Ff" => FLAG_MULTILINE, "DA" => text("0 g /Helv 10 Tf") },
    );
    form.text_field(
        "member_code",
        /*page*/ 1,
        [48.0, 600.0, 168.0, 630.0],
        dictionary! { "Ff" => FLAG_COMB, "MaxLen" => 6 },
    );
    let permission =
        form.button_widget(/*page*/ 1, [48.0, 290.0, 66.0, 308.0], "Agreed", "Off");
    form.field(
        /*parent*/ None,
        dictionary! {
            "FT" => "Btn",
            "T" => text("permission_granted"),
            "V" => "Off",
            "DA" => text("0 g /ZaDb 0 Tf"),
        },
        vec![permission],
    );
    let agree_first =
        form.button_widget(/*page*/ 0, [400.0, 280.0, 414.0, 294.0], "Yes", "Off");
    let agree_second =
        form.button_widget(/*page*/ 1, [400.0, 280.0, 414.0, 294.0], "Yes", "Off");
    form.field(
        /*parent*/ None,
        dictionary! { "FT" => "Btn", "T" => text("agree_twice"), "V" => "Off" },
        vec![agree_first, agree_second],
    );
    let morning = form.button_widget(
        /*page*/ 1,
        [48.0, 250.0, 62.0, 264.0],
        "morning",
        "Off",
    );
    let afternoon = form.button_widget(
        /*page*/ 1,
        [148.0, 250.0, 162.0, 264.0],
        "afternoon",
        "Off",
    );
    form.field(
        /*parent*/ None,
        dictionary! { "FT" => "Btn", "Ff" => FLAG_RADIO, "T" => text("visit_choice"), "V" => "Off" },
        vec![morning, afternoon],
    );
    let small = form.button_widget(/*page*/ 1, [48.0, 220.0, 62.0, 234.0], "0", "0");
    let large = form.button_widget(/*page*/ 1, [148.0, 220.0, 162.0, 234.0], "1", "Off");
    form.field(
        /*parent*/ None,
        dictionary! {
            "FT" => "Btn",
            "Ff" => FLAG_RADIO,
            "T" => text("size_choice"),
            "V" => "0",
            "Opt" => vec![text("Small"), text("Large")],
        },
        vec![small, large],
    );
    let tshirt_rect = [48.0, 150.0, 248.0, 170.0];
    let tshirt_appearance = form.appearance(tshirt_rect, "/Tx BMC\nEMC\n");
    form.field(
        /*parent*/ None,
        dictionary! {
            "FT" => "Ch",
            "Ff" => FLAG_COMBO,
            "T" => text("tshirt_size"),
            "DA" => text("0 g /Helv 12 Tf"),
            "Opt" => vec![
                Object::Array(vec![text("S"), text("Small")]),
                Object::Array(vec![text("M"), text("Medium")]),
                Object::Array(vec![text("L"), text("Large")]),
            ],
        },
        vec![(
            1,
            tshirt_rect,
            dictionary! { "AP" => dictionary! { "N" => tshirt_appearance } },
        )],
    );
    let custom_rect = [300.0, 150.0, 500.0, 170.0];
    let custom_appearance = form.appearance(custom_rect, "/Tx BMC\nEMC\n");
    form.field(
        /*parent*/ None,
        dictionary! {
            "FT" => "Ch",
            "Ff" => FLAG_COMBO | FLAG_EDIT,
            "T" => text("custom_size"),
            "DA" => text("0 g /Helv 12 Tf"),
            "Opt" => vec![text("Small"), text("Large")],
        },
        vec![(
            1,
            custom_rect,
            dictionary! { "AP" => dictionary! { "N" => custom_appearance } },
        )],
    );
    let list_rect = [48.0, 60.0, 248.0, 120.0];
    let list_appearance = form.appearance(list_rect, "/Tx BMC\nEMC\n");
    form.field(
        /*parent*/ None,
        dictionary! {
            "FT" => "Ch",
            "T" => text("activities"),
            "V" => text("Museum"),
            "I" => vec![Object::Integer(0)],
            "DA" => text("0 g /Helv 10 Tf"),
            "Opt" => vec![text("Museum"), text("Workshop"), text("Lunch")],
        },
        vec![(
            1,
            list_rect,
            dictionary! {
                "AP" => dictionary! { "N" => list_appearance },
                "A" => javascript("app.alert('list');"),
            },
        )],
    );
    form
}

fn sample_scripts() -> Dictionary {
    dictionary! {
        "OpenAction" => javascript("app.alert('opened');"),
        "Names" => dictionary! {
            "JavaScript" => dictionary! { "Names" => vec![text("init"), javascript("var x = 1;")] },
        },
    }
}

fn sample_form() -> Vec<u8> {
    sample_form_builder().finish(sample_scripts(), Dictionary::new())
}

fn value(name: &str, value: &str) -> (String, PdfFormValue) {
    (name.to_string(), PdfFormValue::Text(value.to_string()))
}

fn checked(name: &str, checked: bool) -> (String, PdfFormValue) {
    (name.to_string(), PdfFormValue::Checked(checked))
}

fn sample_values() -> Vec<(String, PdfFormValue)> {
    vec![
        value("participant_name", "Ana Lima"),
        value("guardian_name", "Rui Lima"),
        value("contact.email", "ana@example.com"),
        value("emergency_phone", "555"),
        value("additional_notes", "Bring a hat.\nLeaves at noon."),
        value("member_code", "AB12"),
        checked("permission_granted", /*checked*/ true),
        value("shared_name", "Shared Value"),
        value("visit_choice", "afternoon"),
        value("size_choice", "Large"),
        value("tshirt_size", "Medium"),
        value("activities", "Workshop"),
    ]
}

fn load(bytes: &[u8]) -> Document {
    Document::load_mem(bytes).expect("a readable copy")
}

/// The field or widget whose partial name is `name`.
fn find(doc: &Document, name: &str) -> ObjectId {
    doc.objects
        .iter()
        .find(|(_, object)| {
            object
                .as_dict()
                .ok()
                .and_then(|dict| dict.get(b"T").ok())
                .and_then(|title| lopdf::decode_text_string(title).ok())
                .is_some_and(|title| title == name)
        })
        .map(|(&id, _)| id)
        .unwrap_or_else(|| panic!("no field {name}"))
}

fn dict(doc: &Document, id: ObjectId) -> &Dictionary {
    doc.get_dictionary(id).expect("a dictionary")
}

fn widgets(doc: &Document, field: ObjectId) -> Vec<ObjectId> {
    match dict(doc, field).get(b"Kids") {
        Ok(Object::Array(kids)) => kids
            .iter()
            .map(|kid| kid.as_reference().expect("a kid"))
            .collect(),
        _ => vec![field],
    }
}

fn name_entry(dict: &Dictionary, key: &[u8]) -> Option<String> {
    dict.get(key)
        .ok()
        .and_then(|value| value.as_name().ok())
        .map(|name| String::from_utf8_lossy(name).into_owned())
}

fn text_entry(dict: &Dictionary, key: &[u8]) -> Option<String> {
    dict.get(key)
        .ok()
        .and_then(|value| lopdf::decode_text_string(value).ok())
}

/// A string entry's bytes as written.
fn raw_entry(dict: &Dictionary, key: &[u8]) -> Option<String> {
    dict.get(key)
        .ok()
        .and_then(|value| value.as_str().ok())
        .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
}

fn normal_appearance(doc: &Document, widget: ObjectId) -> &Object {
    let appearances = dict(doc, widget)
        .get(b"AP")
        .expect("an appearance")
        .as_dict()
        .expect("a dictionary");
    let normal = appearances.get(b"N").expect("a normal appearance");
    match normal {
        Object::Reference(id) => doc.get_object(*id).expect("the appearance"),
        normal => normal,
    }
}

/// The widget's normal appearance stream's operators.
fn appearance_content(doc: &Document, widget: ObjectId) -> String {
    let stream = normal_appearance(doc, widget)
        .as_stream()
        .expect("a stream");
    String::from_utf8(stream.get_plain_content().expect("content")).expect("text operators")
}

fn shown_texts(content: &str) -> Vec<String> {
    content
        .lines()
        .filter(|line| line.ends_with(" Tj"))
        .map(|line| line.trim_end_matches(" Tj").to_string())
        .collect()
}

/// The (x, y) of each text line.
fn text_positions(content: &str) -> Vec<(f64, f64)> {
    content
        .lines()
        .filter(|line| line.ends_with(" Tm"))
        .map(|line| {
            let parts: Vec<f64> = line
                .split(' ')
                .take(6)
                .map(|part| part.parse().expect("a number"))
                .collect();
            (parts[4], parts[5])
        })
        .collect()
}

fn hex(text: &str) -> String {
    let mut out = String::from("<");
    for byte in text.bytes() {
        out.push_str(&format!("{byte:02X}"));
    }
    out.push('>');
    out
}

fn fill(values: &[(String, PdfFormValue)]) -> Document {
    load(&fill_form(&sample_form(), values).expect("a filled copy"))
}

#[test]
fn lists_every_field_kind_with_its_value_and_options() {
    let field = |name: &str, kind: PdfFormFieldKind, value: &str, options: &[&str]| PdfFormField {
        name: name.to_string(),
        kind,
        value: value.to_string(),
        options: options.iter().map(ToString::to_string).collect(),
    };
    assert_eq!(
        inspect_form(&sample_form()).expect("an inspection"),
        PdfFormInspection {
            page_count: 2,
            fields: vec![
                field("participant_name", PdfFormFieldKind::Text, "", &[]),
                field("guardian_name", PdfFormFieldKind::Text, "Rui Lima", &[]),
                field("contact.email", PdfFormFieldKind::Text, "", &[]),
                field("shared_name", PdfFormFieldKind::Text, "", &[]),
                field("submit", PdfFormFieldKind::Unsupported, "", &[]),
                field("signature", PdfFormFieldKind::Unsupported, "", &[]),
                field("emergency_phone", PdfFormFieldKind::Text, "", &[]),
                field("additional_notes", PdfFormFieldKind::Text, "", &[]),
                field("member_code", PdfFormFieldKind::Text, "", &[]),
                field(
                    "permission_granted",
                    PdfFormFieldKind::Checkbox,
                    "false",
                    &[]
                ),
                field("agree_twice", PdfFormFieldKind::Checkbox, "false", &[]),
                field(
                    "visit_choice",
                    PdfFormFieldKind::Radio,
                    "",
                    &["morning", "afternoon"]
                ),
                field(
                    "size_choice",
                    PdfFormFieldKind::Radio,
                    "Small",
                    &["Small", "Large"]
                ),
                field(
                    "tshirt_size",
                    PdfFormFieldKind::Dropdown,
                    "",
                    &["Small", "Medium", "Large"]
                ),
                field(
                    "custom_size",
                    PdfFormFieldKind::Dropdown,
                    "",
                    &["Small", "Large"]
                ),
                field(
                    "activities",
                    PdfFormFieldKind::List,
                    "Museum",
                    &["Museum", "Workshop", "Lunch"]
                ),
            ],
        }
    );
}

#[test]
fn fills_text_with_generated_appearances() {
    let doc = fill(&sample_values());

    let participant = find(&doc, "participant_name");
    assert_eq!(
        text_entry(dict(&doc, participant), b"V").as_deref(),
        Some("Ana Lima")
    );
    let widget = widgets(&doc, participant)[0];
    let content = appearance_content(&doc, widget);
    assert!(content.contains("/Helvetica 12 Tf"), "{content}");
    assert_eq!(shown_texts(&content), vec![hex("Ana Lima")]);
    assert_eq!(
        raw_entry(dict(&doc, participant), b"DA").as_deref(),
        Some("0 g\n/Helvetica 12 Tf")
    );
    let stream = normal_appearance(&doc, widget)
        .as_stream()
        .expect("a stream");
    let font = stream
        .dict
        .get(b"Resources")
        .and_then(Object::as_dict)
        .and_then(|resources| resources.get(b"Font"))
        .and_then(Object::as_dict)
        .and_then(|fonts| fonts.get(b"Helvetica"))
        .and_then(Object::as_reference)
        .expect("the font resource");
    let font = dict(&doc, font);
    assert_eq!(name_entry(font, b"BaseFont").as_deref(), Some("Helvetica"));
    assert_eq!(
        name_entry(font, b"Encoding").as_deref(),
        Some("WinAnsiEncoding")
    );

    // A merged field and widget, and a field named under its parent.
    let guardian = find(&doc, "guardian_name");
    assert_eq!(
        shown_texts(&appearance_content(&doc, guardian)),
        vec![hex("Rui Lima")]
    );
    let email = find(&doc, "email");
    assert_eq!(
        shown_texts(&appearance_content(&doc, widgets(&doc, email)[0])),
        vec![hex("ana@example.com")]
    );

    // Size 0 fits the text to the field: 23 points is the largest whose line, 1.2 times the
    // font's height, fits the 26 points inside the border and padding. `/Q 2` aligns it right,
    // its end at the inner edge, 514 points across; the colour comes from the field's `/DA`.
    let phone = find(&doc, "emergency_phone");
    let content = appearance_content(&doc, widgets(&doc, phone)[0]);
    assert!(content.contains("/Helvetica 23 Tf"), "{content}");
    assert!(content.contains("0 0 1 rg"), "{content}");
    let (x, _) = text_positions(&content)[0];
    let width_of_555 = 3.0 * 556.0 * 23.0 / 1000.0;
    assert!((x + width_of_555 - 514.0).abs() < 1e-6, "{x}");
    assert_eq!(
        raw_entry(dict(&doc, phone), b"DA").as_deref(),
        Some("0 0 1 rg\n/Helvetica 23 Tf")
    );

    // Each line of a multiline field is shown on its own, each below the one before.
    let notes = find(&doc, "additional_notes");
    let content = appearance_content(&doc, widgets(&doc, notes)[0]);
    assert_eq!(
        shown_texts(&content),
        vec![hex("Bring a hat."), hex("Leaves at noon.")]
    );
    let positions = text_positions(&content);
    assert!(positions[1].1 < positions[0].1, "{positions:?}");

    // A comb field shows one character per cell, as many cells as `/MaxLen`.
    let code = find(&doc, "member_code");
    let content = appearance_content(&doc, widgets(&doc, code)[0]);
    assert_eq!(
        shown_texts(&content),
        vec!["<41>", "<42>", "<31>", "<32>", "<>", "<>"]
    );
    let positions = text_positions(&content);
    assert!(
        positions.windows(2).all(|pair| pair[1].0 > pair[0].0),
        "{positions:?}"
    );

    // A field without an appearance gets one, as every save regenerates them: the push
    // button shows its caption.
    let submit = find(&doc, "submit");
    assert_eq!(
        shown_texts(&appearance_content(&doc, submit)),
        vec![hex("Submit")]
    );

    // Viewers are not asked to draw the fields themselves.
    let catalog = doc.catalog().expect("a catalog");
    let form = doc
        .get_dictionary(
            catalog
                .get(b"AcroForm")
                .and_then(Object::as_reference)
                .expect("a form"),
        )
        .expect("a form");
    assert!(!form.has(b"NeedAppearances"));
}

#[test]
fn checks_boxes_with_their_own_on_state_names() {
    let doc = fill(&[checked("permission_granted", /*checked*/ true)]);
    let field = find(&doc, "permission_granted");
    let widget = widgets(&doc, field)[0];
    assert_eq!(
        name_entry(dict(&doc, field), b"V").as_deref(),
        Some("Agreed")
    );
    assert_eq!(
        name_entry(dict(&doc, widget), b"AS").as_deref(),
        Some("Agreed")
    );
    // The box's own appearances stay; only its state changes.
    let states: Vec<String> = normal_appearance(&doc, widget)
        .as_dict()
        .expect("states")
        .iter()
        .map(|(key, _)| String::from_utf8_lossy(key).into_owned())
        .collect();
    assert_eq!(states, vec!["Agreed", "Off"]);

    let copy = fill_form(
        &sample_form(),
        &[checked("permission_granted", /*checked*/ true)],
    )
    .expect("checked");
    let permission = inspect_form(&copy)
        .expect("an inspection")
        .fields
        .into_iter()
        .find(|field| field.name == "permission_granted")
        .expect("the checkbox");
    assert_eq!(permission.value, "true");

    let unchecked = load(
        &fill_form(&copy, &[checked("permission_granted", /*checked*/ false)]).expect("unchecked"),
    );
    let field = find(&unchecked, "permission_granted");
    assert_eq!(
        name_entry(dict(&unchecked, field), b"V").as_deref(),
        Some("Off")
    );
    assert_eq!(
        name_entry(dict(&unchecked, widgets(&unchecked, field)[0]), b"AS").as_deref(),
        Some("Off")
    );
}

#[test]
fn selects_radio_buttons_dropdown_and_list_options() {
    let copy = fill_form(
        &sample_form(),
        &[
            value("visit_choice", "afternoon"),
            value("size_choice", "Large"),
            value("tshirt_size", "Medium"),
            value("custom_size", "Extra large"),
            value("activities", "Workshop"),
        ],
    )
    .expect("a filled copy");
    let doc = load(&copy);

    let visit = find(&doc, "visit_choice");
    assert_eq!(
        name_entry(dict(&doc, visit), b"V").as_deref(),
        Some("afternoon")
    );
    let states: Vec<Option<String>> = widgets(&doc, visit)
        .into_iter()
        .map(|widget| name_entry(dict(&doc, widget), b"AS"))
        .collect();
    assert_eq!(
        states,
        vec![Some("Off".to_string()), Some("afternoon".to_string())]
    );

    // An option given by its export value selects the button whose state is its index.
    let size = find(&doc, "size_choice");
    assert_eq!(name_entry(dict(&doc, size), b"V").as_deref(), Some("1"));
    let states: Vec<Option<String>> = widgets(&doc, size)
        .into_iter()
        .map(|widget| name_entry(dict(&doc, widget), b"AS"))
        .collect();
    assert_eq!(states, vec![Some("Off".to_string()), Some("1".to_string())]);

    // An option is stored by its export value, which viewers match `/V` against, and shown by
    // its text.
    let tshirt = find(&doc, "tshirt_size");
    assert_eq!(text_entry(dict(&doc, tshirt), b"V").as_deref(), Some("M"));
    assert!(!dict(&doc, tshirt).has(b"I"));
    assert_eq!(
        shown_texts(&appearance_content(&doc, widgets(&doc, tshirt)[0])),
        vec![hex("Medium")]
    );

    let custom = find(&doc, "custom_size");
    assert_eq!(
        text_entry(dict(&doc, custom), b"V").as_deref(),
        Some("Extra large")
    );

    // A list shows every option and highlights the selected one; its stale `/I` goes.
    let activities = find(&doc, "activities");
    assert_eq!(
        text_entry(dict(&doc, activities), b"V").as_deref(),
        Some("Workshop")
    );
    assert!(!dict(&doc, activities).has(b"I"));
    let content = appearance_content(&doc, widgets(&doc, activities)[0]);
    assert_eq!(
        shown_texts(&content),
        vec![hex("Museum"), hex("Workshop"), hex("Lunch")]
    );
    let highlight = format!("{} {} {} rg", 153.0 / 255.0, 193.0 / 255.0, 218.0 / 255.0);
    assert!(content.contains(&highlight), "{content}");

    let inspected = inspect_form(&copy).expect("an inspection");
    let values: Vec<(&str, &str)> = inspected
        .fields
        .iter()
        .filter(|field| {
            [
                "visit_choice",
                "size_choice",
                "tshirt_size",
                "custom_size",
                "activities",
            ]
            .contains(&field.name.as_str())
        })
        .map(|field| (field.name.as_str(), field.value.as_str()))
        .collect();
    assert_eq!(
        values,
        vec![
            ("visit_choice", "afternoon"),
            ("size_choice", "Large"),
            ("tshirt_size", "Medium"),
            ("custom_size", "Extra large"),
            ("activities", "Workshop"),
        ]
    );
}

#[test]
fn fills_every_widget_of_a_shared_field() {
    let doc = fill(&[
        value("shared_name", "Shared Value"),
        checked("agree_twice", /*checked*/ true),
    ]);

    let shared = find(&doc, "shared_name");
    assert_eq!(
        text_entry(dict(&doc, shared), b"V").as_deref(),
        Some("Shared Value")
    );
    let shared_widgets = widgets(&doc, shared);
    assert_eq!(shared_widgets.len(), 2);
    for widget in shared_widgets {
        assert!(!dict(&doc, widget).has(b"V"));
        assert_eq!(
            shown_texts(&appearance_content(&doc, widget)),
            vec![hex("Shared Value")]
        );
    }

    let agree = find(&doc, "agree_twice");
    assert_eq!(name_entry(dict(&doc, agree), b"V").as_deref(), Some("Yes"));
    for widget in widgets(&doc, agree) {
        assert_eq!(
            name_entry(dict(&doc, widget), b"AS").as_deref(),
            Some("Yes")
        );
    }
}

/// Whether any dictionary outside an appearance holds an action or a script: an `/A`,
/// `/OpenAction`, `/AA` or `/JavaScript` dictionary, or a `/JS` entry. Stream dictionaries are
/// not looked into.
fn has_actions(doc: &Document, object: &Object) -> bool {
    match object {
        Object::Dictionary(dict) => {
            let holds_dictionary = |key: &[u8]| match dict.get(key) {
                Ok(Object::Dictionary(_)) => true,
                Ok(Object::Reference(id)) => {
                    matches!(doc.objects.get(id), Some(Object::Dictionary(_)))
                }
                _ => false,
            };
            [b"A".as_slice(), b"OpenAction", b"AA", b"JavaScript"]
                .into_iter()
                .any(holds_dictionary)
                || dict.has(b"JS")
                || dict
                    .iter()
                    .any(|(key, value)| key.as_slice() != b"AP" && has_actions(doc, value))
        }
        Object::Array(items) => items.iter().any(|item| has_actions(doc, item)),
        _ => false,
    }
}

#[test]
fn strips_actions_and_leaves_the_original_unchanged() {
    let original = sample_form();
    let before = original.clone();
    let original_doc = load(&original);
    assert!(
        original_doc
            .objects
            .values()
            .any(|object| has_actions(&original_doc, object))
    );

    let copy = fill_form(&original, &sample_values()).expect("a filled copy");

    assert_eq!(original, before);
    assert_ne!(copy, original);
    let doc = load(&copy);
    let with_actions: Vec<&ObjectId> = doc
        .objects
        .iter()
        .filter(|(_, object)| has_actions(&doc, object))
        .map(|(id, _)| id)
        .collect();
    assert_eq!(with_actions, Vec::<&ObjectId>::new());
    assert_eq!(
        inspect_form(&copy).expect("an inspection").fields.len(),
        inspect_form(&original).expect("an inspection").fields.len()
    );
}

#[test]
fn keeps_appearance_states_named_like_actions() {
    let mut form = FormBuilder::new(/*page_count*/ 1);
    let mut grade_a = form.button_widget(/*page*/ 0, [48.0, 700.0, 62.0, 714.0], "A", "Off");
    grade_a.2.set("A", javascript("app.alert('A');"));
    grade_a
        .2
        .set("AA", dictionary! { "U" => javascript("app.alert('up');") });
    let grade_b = form.button_widget(/*page*/ 0, [98.0, 700.0, 112.0, 714.0], "B", "Off");
    let grade_c = form.button_widget(/*page*/ 0, [148.0, 700.0, 162.0, 714.0], "C", "Off");
    form.field(
        /*parent*/ None,
        dictionary! { "FT" => "Btn", "Ff" => FLAG_RADIO, "T" => text("grade"), "V" => "Off" },
        vec![grade_a, grade_b, grade_c],
    );
    let original = form.finish(sample_scripts(), Dictionary::new());
    let options = inspect_form(&original).expect("an inspection").fields[0]
        .options
        .clone();
    assert_eq!(options, vec!["A", "B", "C"]);

    let doc = load(&fill_form(&original, &[value("grade", "A")]).expect("a filled copy"));

    let grade = find(&doc, "grade");
    assert_eq!(name_entry(dict(&doc, grade), b"V").as_deref(), Some("A"));
    let buttons = widgets(&doc, grade);
    let states: Vec<Option<String>> = buttons
        .iter()
        .map(|&widget| name_entry(dict(&doc, widget), b"AS"))
        .collect();
    assert_eq!(
        states,
        vec![
            Some("A".to_string()),
            Some("Off".to_string()),
            Some("Off".to_string())
        ]
    );
    // Option A keeps its own on appearance, a stream, beside its off one.
    let normal = normal_appearance(&doc, buttons[0])
        .as_dict()
        .expect("states");
    let on = normal
        .get(b"A")
        .and_then(Object::as_reference)
        .expect("A's on appearance");
    assert!(doc.get_object(on).and_then(Object::as_stream).is_ok());
    assert!(normal.has(b"Off"));
    // The button's own action and its additional actions are gone, as are the document's.
    assert!(!dict(&doc, buttons[0]).has(b"A"));
    assert!(!dict(&doc, buttons[0]).has(b"AA"));
    let with_actions: Vec<&ObjectId> = doc
        .objects
        .iter()
        .filter(|(_, object)| has_actions(&doc, object))
        .map(|(id, _)| id)
        .collect();
    assert_eq!(with_actions, Vec::<&ObjectId>::new());
}

#[test]
fn refuses_unknown_fields_wrong_types_long_text_bad_options_and_unsupported_fields() {
    let form = sample_form();
    let refusal =
        |values: &[(String, PdfFormValue)]| fill_form(&form, values).expect_err("refused");
    let name = |name: &str| name.to_string();

    assert_eq!(
        refusal(&[value("nickname", "Ana")]),
        PdfFormError::UnknownField(name("nickname"))
    );
    assert_eq!(
        refusal(&[value("nickname", "Ana")]).to_string(),
        "Unknown PDF field: nickname"
    );
    assert_eq!(
        refusal(&[checked("participant_name", /*checked*/ true)]),
        PdfFormError::TextRequiresString(name("participant_name"))
    );
    assert_eq!(
        refusal(&[value("permission_granted", "yes")]),
        PdfFormError::CheckboxRequiresBoolean(name("permission_granted"))
    );
    assert_eq!(
        refusal(&[value("participant_name", &"a".repeat(10_001))]),
        PdfFormError::TextTooLong(name("participant_name"))
    );
    assert!(fill_form(&form, &[value("participant_name", &"a".repeat(10_000))]).is_ok());
    assert_eq!(
        refusal(&[value("member_code", "ABCDEFG")]).to_string(),
        "Attempted to set text with length=7 for TextField with maxLength=6 and name=member_code"
    );
    assert_eq!(
        refusal(&[value("visit_choice", "evening")]),
        PdfFormError::NotAnOption(name("visit_choice"))
    );
    assert_eq!(
        refusal(&[checked("visit_choice", /*checked*/ true)]),
        PdfFormError::RadioRequiresString(name("visit_choice"))
    );
    assert_eq!(
        refusal(&[value("tshirt_size", "Huge")]),
        PdfFormError::NotAnOption(name("tshirt_size"))
    );
    assert_eq!(
        refusal(&[checked("tshirt_size", /*checked*/ true)]),
        PdfFormError::DropdownRequiresString(name("tshirt_size"))
    );
    assert_eq!(
        refusal(&[value("activities", "Swimming")]),
        PdfFormError::NotAnOption(name("activities"))
    );
    assert_eq!(
        refusal(&[checked("activities", /*checked*/ true)]),
        PdfFormError::OptionListRequiresString(name("activities"))
    );
    assert_eq!(
        refusal(&[value("submit", "Send")]),
        PdfFormError::UnsupportedField(name("submit"))
    );
    assert_eq!(
        refusal(&[value("signature", "Ana Lima")]),
        PdfFormError::UnsupportedField(name("signature"))
    );
    // The first value that doesn't fit refuses the whole fill.
    assert_eq!(
        refusal(&[
            value("participant_name", "Ana Lima"),
            value("nickname", "Ana")
        ]),
        PdfFormError::UnknownField(name("nickname"))
    );
}

fn encrypted(user_password: &str) -> Vec<u8> {
    let mut doc = load(&sample_form());
    let state = EncryptionState::try_from(EncryptionVersion::V2 {
        document: &doc,
        owner_password: "owner",
        user_password,
        key_length: 128,
        permissions: Permissions::all(),
    })
    .expect("an encryption state");
    doc.encrypt(&state).expect("encrypted");
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).expect("save");
    bytes
}

fn both(bytes: &[u8]) -> (PdfFormError, PdfFormError) {
    (
        inspect_form(bytes).expect_err("inspection refused"),
        fill_form(bytes, &[value("participant_name", "Ana Lima")]).expect_err("fill refused"),
    )
}

#[test]
fn refuses_non_pdf_oversized_encrypted_and_xfa_documents() {
    let invalid = (PdfFormError::InvalidBytes, PdfFormError::InvalidBytes);
    assert_eq!(both(b""), invalid);
    assert_eq!(both(b"hello, not a PDF"), invalid);
    let mut late_header = vec![b' '; 1024];
    late_header.extend_from_slice(&sample_form());
    assert_eq!(both(&late_header), invalid);
    let mut oversized = sample_form();
    oversized.resize(10 * 1024 * 1024 + 1, b' ');
    assert_eq!(both(&oversized), invalid);
    assert_eq!(
        PdfFormError::InvalidBytes.to_string(),
        "Invalid PDF: expected nonempty PDF bytes up to 10 MiB"
    );

    let malformed = both(b"%PDF-1.7\nthis is not a PDF body");
    assert_eq!(
        malformed,
        (PdfFormError::Malformed, PdfFormError::Malformed)
    );

    let pages = (PdfFormError::PageCount, PdfFormError::PageCount);
    assert_eq!(
        both(&FormBuilder::new(/*page_count*/ 0).finish(Dictionary::new(), Dictionary::new())),
        pages
    );
    assert_eq!(
        both(&FormBuilder::new(/*page_count*/ 501).finish(Dictionary::new(), Dictionary::new())),
        pages
    );
    assert!(
        inspect_form(
            &FormBuilder::new(/*page_count*/ 500).finish(Dictionary::new(), Dictionary::new())
        )
        .is_ok()
    );

    let refused = (PdfFormError::Encrypted, PdfFormError::Encrypted);
    assert_eq!(both(&encrypted("")), refused);
    assert_eq!(both(&encrypted("secret")), refused);
    assert_eq!(
        PdfFormError::Encrypted.to_string(),
        "Encrypted PDFs are not supported"
    );

    let xfa = sample_form_builder().finish(
        Dictionary::new(),
        dictionary! { "XFA" => vec![text("template"), text("<template/>")] },
    );
    assert_eq!(both(&xfa), (PdfFormError::Xfa, PdfFormError::Xfa));
    assert_eq!(PdfFormError::Xfa.to_string(), "Unsupported XFA PDF form");
}

#[test]
fn refuses_encrypted_documents_whose_encrypt_entry_is_a_direct_dictionary() {
    // Written by MuPDF, which puts `/Encrypt` in the trailer as a direct dictionary.
    let fixtures: [(&str, &[u8]); 5] = [
        (
            "RC4-128, user password",
            include_bytes!("../tests/fixtures/encrypted_rc4_128_password.pdf"),
        ),
        (
            "RC4-128, empty user password",
            include_bytes!("../tests/fixtures/encrypted_rc4_128_empty_password.pdf"),
        ),
        (
            "AES-128, user password",
            include_bytes!("../tests/fixtures/encrypted_aes_128_password.pdf"),
        ),
        (
            "AES-256, user password",
            include_bytes!("../tests/fixtures/encrypted_aes_256_password.pdf"),
        ),
        (
            "AES-256, empty user password",
            include_bytes!("../tests/fixtures/encrypted_aes_256_empty_password.pdf"),
        ),
    ];
    for (fixture, bytes) in fixtures {
        assert_eq!(
            (fixture, both(bytes)),
            (fixture, (PdfFormError::Encrypted, PdfFormError::Encrypted))
        );
    }
}

#[test]
fn refuses_characters_the_font_lacks() {
    let form = sample_form();
    let font_error = PdfFormError::Unrenderable;
    assert_eq!(
        fill_form(&form, &[value("participant_name", "Łucja Nowak")]),
        Err(font_error.clone())
    );
    assert_eq!(
        fill_form(&form, &[value("additional_notes", "Allergies:\n花粉")]),
        Err(font_error.clone())
    );
    assert_eq!(
        font_error.to_string(),
        "Could not render PDF field values; use characters supported by this form's font or choose a compatible PDF form"
    );

    // WinAnsi's other characters draw, the non-breaking space and the euro sign among them.
    let doc = load(
        &fill_form(&form, &[value("participant_name", "Zoë\u{00A0}Müller €5")])
            .expect("a filled copy"),
    );
    let widget = widgets(&doc, find(&doc, "participant_name"))[0];
    assert_eq!(
        shown_texts(&appearance_content(&doc, widget)),
        vec!["<5A6FEBA04DFC6C6C6572208035>"]
    );
}

/// The page's pixels, rendered with the form's widgets drawn.
fn render(bytes: &[u8], page: usize) -> image::RgbaImage {
    let pdfium = pdfium().expect("PDFium");
    let document = pdfium
        .load_pdf_from_byte_slice(bytes, None)
        .expect("a document");
    let page = document.pages().get(page as i32).expect("a page");
    let config = PdfRenderConfig::new()
        .set_target_size((PAGE_WIDTH * 2.0) as i32, (PAGE_HEIGHT * 2.0) as i32)
        .render_form_data(true);
    page.render_with_config(&config)
        .and_then(|bitmap| bitmap.as_image())
        .expect("a render")
        .to_rgba8()
}

/// Whether two renders differ anywhere inside `rect`, in points from the page's lower left.
fn differs_within(before: &image::RgbaImage, after: &image::RgbaImage, rect: [f64; 4]) -> bool {
    let scale = 2.0;
    let left = (rect[0] * scale) as u32;
    let right = (rect[2] * scale) as u32;
    let top = ((PAGE_HEIGHT - rect[3]) * scale) as u32;
    let bottom = ((PAGE_HEIGHT - rect[1]) * scale) as u32;
    (top..bottom).any(|y| (left..right).any(|x| before.get_pixel(x, y) != after.get_pixel(x, y)))
}

#[test]
#[ignore = "needs libpdfium.dylib next to the test binaries"]
fn filled_values_show_in_a_pdfium_render() {
    let original = sample_form();
    let mut values = sample_values();
    values.push(checked("agree_twice", /*checked*/ true));
    let copy = fill_form(&original, &values).expect("a filled copy");

    let filled_widgets: [(usize, [f64; 4]); 15] = [
        (0, [400.0, 280.0, 414.0, 294.0]),
        (1, [400.0, 280.0, 414.0, 294.0]),
        (0, [48.0, 395.0, 564.0, 425.0]),
        (0, [48.0, 250.0, 300.0, 270.0]),
        (0, [48.0, 200.0, 300.0, 220.0]),
        (1, [48.0, 200.0, 300.0, 220.0]),
        (1, [48.0, 490.0, 564.0, 520.0]),
        (1, [48.0, 375.0, 564.0, 437.0]),
        (1, [48.0, 600.0, 168.0, 630.0]),
        (1, [48.0, 290.0, 66.0, 308.0]),
        (1, [148.0, 250.0, 162.0, 264.0]),
        (1, [48.0, 220.0, 62.0, 234.0]),
        (1, [148.0, 220.0, 162.0, 234.0]),
        (1, [48.0, 150.0, 248.0, 170.0]),
        (1, [48.0, 60.0, 248.0, 120.0]),
    ];
    let before = [render(&original, /*page*/ 0), render(&original, /*page*/ 1)];
    let after = [render(&copy, /*page*/ 0), render(&copy, /*page*/ 1)];
    for (page, rect) in filled_widgets {
        assert!(
            differs_within(&before[page], &after[page], rect),
            "page {} widget {rect:?} looks the same",
            page + 1
        );
    }

    // PDFium reads the values back too.
    let pdfium = pdfium().expect("PDFium");
    let document = pdfium
        .load_pdf_from_byte_slice(&copy, None)
        .expect("a document");
    let values = document
        .form()
        .expect("a form")
        .field_values(document.pages());
    let read = |name: &str| values.get(name).cloned().flatten();
    assert_eq!(read("participant_name").as_deref(), Some("Ana Lima"));
    assert_eq!(read("contact.email").as_deref(), Some("ana@example.com"));
    assert_eq!(read("shared_name").as_deref(), Some("Shared Value"));
    assert_eq!(
        read("additional_notes").as_deref(),
        Some("Bring a hat.\nLeaves at noon.")
    );
    assert_eq!(read("tshirt_size").as_deref(), Some("Medium"));
    assert_eq!(read("activities").as_deref(), Some("Workshop"));
    // pdfium-render's `is_checked` counts a box checked only when its state is named `/Yes`, so
    // it reads a box with the on-state `/Yes` as checked, and one with its own on-state, such as
    // `/Agreed`, by PDFium's value of the field: that on-state's name.
    assert_eq!(read("agree_twice").as_deref(), Some("true"));
    let permission = document
        .pages()
        .iter()
        .flat_map(|page| {
            page.annotations()
                .iter()
                .filter_map(|annotation| {
                    let field = annotation.as_form_field()?;
                    (field.name().as_deref() == Some("permission_granted"))
                        .then(|| field.as_checkbox_field()?.group_value())
                        .flatten()
                })
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    assert_eq!(permission, vec!["Agreed".to_string()]);
}
