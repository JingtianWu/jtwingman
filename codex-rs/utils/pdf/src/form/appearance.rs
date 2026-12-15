//! Regenerates the appearance streams of the fields that need them: what each widget's drawing
//! depends on, its default appearance, and the new streams and their placement.

use std::collections::HashSet;
use std::sync::LazyLock;

use lopdf::Dictionary;
use lopdf::Document;
use lopdf::Object;
use lopdf::ObjectId;
use lopdf::Stream;
use lopdf::StringFormat;
use regex_lite::Regex;

use super::fields;
use super::fields::Field;
use super::fields::FieldKind;
use super::helvetica;
use super::layout::Bounds;
use super::objects;
use super::objects::Fault;
use super::objects::Res;
use super::operators;
use super::operators::BLACK;
use super::operators::Color;
use super::operators::RectangleStyle;
use super::providers;

/// The resource name a default appearance gets when its drawing uses no font.
const NO_FONT: &str = "dummy__noop";
const OFF: &[u8] = b"Off";
const YES: &[u8] = b"Yes";

/// The last `/<font> <size> Tf` in a default appearance.
static FONT_SIZE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"/([^\x00\t\n\x0C\r ]+)[\x00\t\n\x0C\r ]+(\d*\.\d+|\d+)[\x00\t\n\x0C\r ]+Tf").ok()
});

/// The last colour operator, `g`, `rg` or `k`, in a default appearance.
static COLOR: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(\d*\.\d+|\d+)[\x00\t\n\x0C\r ]*(\d*\.\d+|\d+)?[\x00\t\n\x0C\r ]*",
        r"(\d*\.\d+|\d+)?[\x00\t\n\x0C\r ]*(\d*\.\d+|\d+)?[\x00\t\n\x0C\r ]+(g|rg|k)"
    ))
    .ok()
});

/// The groups of the last of `regex`'s matches, each found after the one before.
fn find_last_match(value: &str, regex: &Regex) -> Option<Vec<Option<String>>> {
    let mut position = 0;
    let mut last = None;
    while position < value.len() {
        let Some(captures) = regex.captures(&value[position..]) else {
            break;
        };
        let Some(whole) = captures.get(0) else {
            break;
        };
        last = Some(
            (0..captures.len())
                .map(|index| captures.get(index).map(|group| group.as_str().to_string()))
                .collect(),
        );
        position += whole.end().max(1);
    }
    last
}

/// A field's or widget's own `/DA`.
fn default_appearance(doc: &Document, id: ObjectId) -> Res<Option<String>> {
    let dict = objects::dict_of(doc, id)?;
    Ok(match objects::lookup(doc, dict, b"DA") {
        Some(value @ Object::String(_, StringFormat::Hexadecimal)) => objects::decode_text(value),
        Some(Object::String(bytes, StringFormat::Literal)) => Some(objects::decode_name(bytes)),
        _ => None,
    })
}

fn default_font_size(doc: &Document, id: ObjectId) -> Res<Option<f64>> {
    let appearance = default_appearance(doc, id)?.unwrap_or_default();
    let size = FONT_SIZE
        .as_ref()
        .and_then(|regex| find_last_match(&appearance, regex))
        .and_then(|groups| groups.get(2).cloned().flatten())
        .and_then(|size| size.parse::<f64>().ok());
    Ok(size.filter(|size| size.is_finite()))
}

fn default_color(doc: &Document, id: ObjectId) -> Res<Option<Color>> {
    let appearance = default_appearance(doc, id)?.unwrap_or_default();
    let Some(groups) = COLOR
        .as_ref()
        .and_then(|regex| find_last_match(&appearance, regex))
    else {
        return Ok(None);
    };
    let component = |index: usize| -> Option<f64> {
        groups
            .get(index)
            .cloned()
            .flatten()
            .and_then(|value| value.parse().ok())
    };
    let space = groups.get(5).cloned().flatten();
    match (
        space.as_deref(),
        component(1),
        component(2),
        component(3),
        component(4),
    ) {
        (Some("g"), Some(gray), ..) => operators::grayscale(gray).map(Some),
        (Some("rg"), Some(red), Some(green), Some(blue), _) => {
            operators::rgb(red, green, blue).map(Some)
        }
        (Some("k"), Some(cyan), Some(magenta), Some(yellow), Some(key)) => {
            operators::cmyk(cyan, magenta, yellow, key).map(Some)
        }
        _ => Ok(None),
    }
}

/// Rewrites a field's or widget's `/DA` to the colour and font size its appearance used.
fn update_default_appearance(
    doc: &mut Document,
    id: ObjectId,
    color: Color,
    font: &str,
    size: f64,
) -> Res<()> {
    let appearance = format!(
        "{}\n{}",
        operators::set_filling_color(color),
        operators::set_font_and_size(font, size)
    );
    objects::dict_of_mut(doc, id)?.set(
        "DA",
        Object::String(appearance.into_bytes(), StringFormat::Literal),
    );
    Ok(())
}

/// What a widget's drawing depends on.
pub(super) struct WidgetLook {
    pub(super) width: f64,
    pub(super) height: f64,
    pub(super) rotation: u16,
    pub(super) border_width: f64,
    pub(super) border_color: Option<Vec<f64>>,
    pub(super) background_color: Option<Vec<f64>>,
    pub(super) caption: Option<String>,
    pub(super) down_caption: Option<String>,
}

impl WidgetLook {
    pub(super) fn read(doc: &Document, widget: ObjectId) -> Res<Self> {
        let dict = objects::dict_of(doc, widget)?;
        let Some(Object::Array(rect)) = objects::lookup(doc, dict, b"Rect") else {
            return Err(Fault);
        };
        if rect.len() != 4 {
            return Err(Fault);
        }
        let mut corners = [0.0; 4];
        for (corner, value) in corners.iter_mut().zip(rect) {
            *corner = objects::resolve(doc, value)
                .and_then(objects::number_of)
                .ok_or(Fault)?;
        }
        let characteristics = match objects::lookup(doc, dict, b"MK") {
            Some(Object::Dictionary(characteristics)) => Some(characteristics),
            _ => None,
        };
        let components = |key: &[u8]| -> Option<Vec<f64>> {
            match characteristics.and_then(|mk| objects::lookup(doc, mk, key)) {
                Some(Object::Array(values)) => {
                    Some(values.iter().filter_map(objects::number_of).collect())
                }
                _ => None,
            }
        };
        let caption = |key: &[u8]| -> Option<String> {
            characteristics
                .and_then(|mk| objects::lookup(doc, mk, key))
                .and_then(objects::decode_text)
        };
        let rotation = characteristics
            .and_then(|mk| objects::lookup(doc, mk, b"R"))
            .and_then(objects::number_of)
            .unwrap_or(0.0);
        let border_width = match objects::lookup(doc, dict, b"BS") {
            Some(Object::Dictionary(style)) => objects::lookup(doc, style, b"W")
                .and_then(objects::number_of)
                .unwrap_or(1.0),
            _ => 0.0,
        };
        Ok(WidgetLook {
            width: corners[2] - corners[0],
            height: corners[3] - corners[1],
            rotation: operators::reduce_rotation(rotation),
            border_width,
            border_color: components(b"BC"),
            background_color: components(b"BG"),
            caption: caption(b"CA"),
            down_caption: caption(b"AC"),
        })
    }

    /// The width and height the widget's content sees once rotated.
    pub(super) fn dims(&self) -> (f64, f64) {
        operators::adjust_dims_for_rotation(self.width, self.height, self.rotation)
    }

    pub(super) fn rotate(&self) -> Vec<String> {
        operators::rotate_in_place(self.width, self.height, self.rotation)
    }

    /// The widget's border and background, inset by half the border.
    pub(super) fn background(
        &self,
        color: Option<Color>,
        border_color: Option<Color>,
    ) -> RectangleStyle {
        let (width, height) = self.dims();
        RectangleStyle {
            x: self.border_width / 2.0,
            y: self.border_width / 2.0,
            width: width - self.border_width,
            height: height - self.border_width,
            border_width: self.border_width,
            color,
            border_color,
        }
    }

    /// The area inside the border and `padding`, where text is laid out.
    pub(super) fn text_bounds(&self, padding: f64) -> Bounds {
        let (width, height) = self.dims();
        let inset = self.border_width + padding;
        Bounds {
            x: inset,
            y: inset,
            width: width - inset * 2.0,
            height: height - inset * 2.0,
        }
    }
}

/// The colour and size a widget's text uses, and where its default appearance is kept: on the
/// widget when the widget sets either, otherwise on the field.
pub(super) struct DefaultLook {
    widget_color: Option<Color>,
    field_color: Option<Color>,
    widget_size: Option<f64>,
    field_size: Option<f64>,
}

impl DefaultLook {
    pub(super) fn read(doc: &Document, field: ObjectId, widget: ObjectId) -> Res<Self> {
        Ok(DefaultLook {
            widget_color: default_color(doc, widget)?,
            field_color: default_color(doc, field)?,
            widget_size: default_font_size(doc, widget)?,
            field_size: default_font_size(doc, field)?,
        })
    }

    pub(super) fn text_color(&self) -> Color {
        self.widget_color.or(self.field_color).unwrap_or(BLACK)
    }

    pub(super) fn font_size(&self) -> Option<f64> {
        self.widget_size.or(self.field_size)
    }

    pub(super) fn update(
        &self,
        doc: &mut Document,
        field: ObjectId,
        widget: ObjectId,
        size: f64,
    ) -> Res<()> {
        let target = if self.widget_color.is_some() || self.widget_size.is_some() {
            widget
        } else {
            field
        };
        update_default_appearance(doc, target, self.text_color(), helvetica::NAME, size)
    }

    /// For a button state's drawing, which uses no font: the colour only.
    pub(super) fn update_color(
        &self,
        doc: &mut Document,
        field: ObjectId,
        widget: ObjectId,
    ) -> Res<()> {
        let target = if self.widget_color.is_some() {
            widget
        } else {
            field
        };
        update_default_appearance(doc, target, self.text_color(), NO_FONT, /*size*/ 0.0)
    }
}

/// The new copy's appearance streams, with the Helvetica they draw in embedded once.
pub(super) struct Appearances<'a> {
    pub(super) doc: &'a mut Document,
    font: Option<ObjectId>,
}

impl Appearances<'_> {
    fn font(&mut self) -> Res<ObjectId> {
        if let Some(font) = self.font {
            return Ok(font);
        }
        let font = self
            .doc
            .try_add_object(helvetica::font_dictionary())
            .map_err(|_| Fault)?;
        self.font = Some(font);
        Ok(font)
    }

    /// A form XObject the size of the widget's rectangle, holding `ops`.
    /// A form XObject for `ops`, which draw text in Helvetica.
    pub(super) fn text_stream(&mut self, widget: ObjectId, ops: &[String]) -> Res<ObjectId> {
        let font = self.font()?;
        self.stream(widget, ops, Some(font))
    }

    fn stream(
        &mut self,
        widget: ObjectId,
        ops: &[String],
        font: Option<ObjectId>,
    ) -> Res<ObjectId> {
        let look = WidgetLook::read(self.doc, widget)?;
        let mut dict = Dictionary::new();
        dict.set(
            "BBox",
            Object::Array(vec![
                Object::Integer(0),
                Object::Integer(0),
                objects::number_object(look.width),
                objects::number_object(look.height),
            ]),
        );
        dict.set(
            "Matrix",
            Object::Array(
                [1, 0, 0, 1, 0, 0]
                    .into_iter()
                    .map(Object::Integer)
                    .collect(),
            ),
        );
        if let Some(font) = font {
            let mut fonts = Dictionary::new();
            fonts.set(helvetica::NAME, Object::Reference(font));
            let mut resources = Dictionary::new();
            resources.set("Font", Object::Dictionary(fonts));
            dict.set("Resources", Object::Dictionary(resources));
        }
        dict.set("Type", "XObject");
        dict.set("Subtype", "Form");
        let mut stream = Stream::new(dict, operators::content(ops));
        stream.compress().map_err(|_| Fault)?;
        self.doc
            .try_add_object(Object::Stream(stream))
            .map_err(|_| Fault)
    }

    /// The on and off states, each its own stream.
    pub(super) fn states(
        &mut self,
        widget: ObjectId,
        on_value: &[u8],
        on: &[String],
        off: &[String],
    ) -> Res<Object> {
        let on = self.stream(widget, on, /*font*/ None)?;
        let off = self.stream(widget, off, /*font*/ None)?;
        let mut states = Dictionary::new();
        states.set(on_value.to_vec(), Object::Reference(on));
        states.set(OFF.to_vec(), Object::Reference(off));
        Ok(Object::Dictionary(states))
    }

    /// Sets the widget's normal appearance and its down appearance, or removes the down one;
    /// a rollover appearance is removed.
    pub(super) fn set(
        &mut self,
        widget: ObjectId,
        normal: Object,
        down: Option<Object>,
    ) -> Res<()> {
        let dict = objects::dict_of(self.doc, widget)?;
        let shared = match dict.get(b"AP") {
            Ok(Object::Reference(id)) => match self.doc.objects.get(id) {
                Some(Object::Dictionary(_)) => Some(*id),
                None | Some(Object::Null) => None,
                Some(_) => return Err(Fault),
            },
            Ok(Object::Dictionary(_)) | Ok(Object::Null) | Err(_) => None,
            Ok(_) => return Err(Fault),
        };
        let appearances = match shared {
            Some(id) => objects::dict_of_mut(self.doc, id)?,
            None => {
                let dict = objects::dict_of_mut(self.doc, widget)?;
                if !matches!(dict.get(b"AP"), Ok(Object::Dictionary(_))) {
                    dict.set("AP", Object::Dictionary(Dictionary::new()));
                }
                match dict.get_mut(b"AP") {
                    Ok(Object::Dictionary(appearances)) => appearances,
                    _ => return Err(Fault),
                }
            }
        };
        appearances.set("N", normal);
        appearances.remove(b"R");
        match down {
            Some(down) => appearances.set("D", down),
            None => {
                appearances.remove(b"D");
            }
        }
        Ok(())
    }
}

/// Regenerates the appearances of every field that needs them: the fields just set, and any
/// whose widgets lack an appearance for their state. Others keep theirs.
pub(super) fn update_field_appearances(
    doc: &mut Document,
    fields: &[Field],
    dirty: &HashSet<ObjectId>,
) -> Res<()> {
    let mut appearances = Appearances { doc, font: None };
    for field in fields {
        if !needs_update(appearances.doc, field, dirty)? {
            continue;
        }
        let widgets = fields::widgets(appearances.doc, field.id)?;
        for widget in widgets {
            match field.kind {
                FieldKind::Text => providers::text_field(&mut appearances, field.id, widget)?,
                FieldKind::Dropdown => providers::dropdown(&mut appearances, field.id, widget)?,
                FieldKind::OptionList => {
                    providers::option_list(&mut appearances, field.id, widget)?
                }
                FieldKind::Button => providers::button(&mut appearances, field.id, widget)?,
                FieldKind::CheckBox => {
                    let on =
                        fields::on_value(appearances.doc, widget)?.unwrap_or_else(|| YES.to_vec());
                    providers::check_box(&mut appearances, field.id, widget, &on)?;
                }
                FieldKind::RadioGroup => {
                    if let Some(on) = fields::on_value(appearances.doc, widget)? {
                        providers::radio_button(&mut appearances, field.id, widget, &on)?;
                    }
                }
                FieldKind::Signature => {}
            }
        }
    }
    Ok(())
}

fn needs_update(doc: &Document, field: &Field, dirty: &HashSet<ObjectId>) -> Res<bool> {
    match field.kind {
        FieldKind::Signature => Ok(false),
        FieldKind::CheckBox | FieldKind::RadioGroup => {
            for widget in fields::widgets(doc, field.id)? {
                let state = fields::appearance_state(doc, widget)?;
                match fields::normal_appearance(doc, widget)? {
                    Some(Object::Dictionary(states)) => {
                        if state.is_some_and(|state| !states.has(&state)) {
                            return Ok(true);
                        }
                    }
                    _ => return Ok(true),
                }
            }
            Ok(false)
        }
        FieldKind::Text | FieldKind::Dropdown | FieldKind::OptionList | FieldKind::Button => {
            if dirty.contains(&field.id) {
                return Ok(true);
            }
            for widget in fields::widgets(doc, field.id)? {
                if !matches!(
                    fields::normal_appearance(doc, widget)?,
                    Some(Object::Stream(_))
                ) {
                    return Ok(true);
                }
            }
            Ok(false)
        }
    }
}
