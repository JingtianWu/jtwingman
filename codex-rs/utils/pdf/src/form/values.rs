//! Field values: reading each kind's value and options, and the setters that fill them.

use lopdf::Document;
use lopdf::Object;
use lopdf::ObjectId;

use super::PdfFormError;
use super::fields::FLAG_COMB;
use super::fields::FLAG_COMBO;
use super::fields::FLAG_EDIT;
use super::fields::FLAG_FILE_SELECT;
use super::fields::FLAG_MULTILINE;
use super::fields::FLAG_PASSWORD;
use super::fields::FLAG_RICH_TEXT;
use super::fields::FLAG_SORT;
use super::fields::flags;
use super::fields::has_flag;
use super::fields::inheritable;
use super::fields::on_value;
use super::fields::set_flag_to;
use super::fields::widgets;
use super::objects::Fault;
use super::objects::Res;
use super::objects::decode_name;
use super::objects::decode_text;
use super::objects::dict_of;
use super::objects::dict_of_mut;
use super::objects::lookup;
use super::objects::number_of;
use super::objects::resolve;
use super::objects::text_object;
use super::objects::text_of;

const OFF: &[u8] = b"Off";
const YES: &[u8] = b"Yes";

// ---- Text fields ----

pub(super) fn is_multiline(doc: &Document, id: ObjectId) -> Res<bool> {
    has_flag(doc, id, FLAG_MULTILINE)
}

pub(super) fn max_length(doc: &Document, id: ObjectId) -> Res<Option<f64>> {
    Ok(lookup(doc, dict_of(doc, id)?, b"MaxLen").and_then(number_of))
}

/// Whether the text is laid out one character per comb cell.
pub(super) fn is_combed(doc: &Document, id: ObjectId) -> Res<bool> {
    let flags = flags(doc, id)?;
    Ok(flags & FLAG_COMB != 0
        && flags & FLAG_MULTILINE == 0
        && flags & FLAG_PASSWORD == 0
        && flags & FLAG_FILE_SELECT == 0
        && max_length(doc, id)?.is_some())
}

/// The field's `/Q`: 0 left, 1 centre, 2 right.
pub(super) fn quadding(doc: &Document, id: ObjectId) -> Res<Option<f64>> {
    Ok(lookup(doc, dict_of(doc, id)?, b"Q").and_then(number_of))
}

/// Whether the field's own `/V` entry, when present, is a string.
pub(super) fn own_value_is_text(doc: &Document, id: ObjectId) -> Res<bool> {
    let dict = dict_of(doc, id)?;
    Ok(
        match dict.get(b"V").ok().and_then(|value| resolve(doc, value)) {
            None => true,
            Some(value) => matches!(value, Object::String(..)),
        },
    )
}

/// The text field's text. A rich-text field without a plain value can't be read.
pub(super) fn text(doc: &Document, id: ObjectId) -> Res<Option<String>> {
    let value = inheritable(doc, id, b"V")?.and_then(decode_text);
    if value.is_none() && has_flag(doc, id, FLAG_RICH_TEXT)? {
        return Err(Fault);
    }
    Ok(value)
}

/// Text's length in UTF-16 code units.
pub(super) fn text_length(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Sets the text field's value, as plain text, after its `/MaxLen`.
pub(super) fn set_text(
    doc: &mut Document,
    id: ObjectId,
    field_name: &str,
    text: &str,
) -> Result<(), SetError> {
    let length = text_length(text);
    if let Some(max) = max_length(doc, id)?
        && !text.is_empty()
        && length as f64 > max
    {
        return Err(SetError::Refused(PdfFormError::ExceedsMaxLength {
            length,
            max_length: super::operators::number(max),
            name: field_name.to_string(),
        }));
    }
    set_flag_to(doc, id, FLAG_RICH_TEXT, /*enable*/ false)?;
    let dict = dict_of_mut(doc, id)?;
    if text.is_empty() {
        dict.remove(b"V");
    } else {
        dict.set("V", text_object(text));
    }
    Ok(())
}

/// A setter's failure: a value the field refuses, or a structure it can't take.
#[derive(Debug)]
pub(super) enum SetError {
    Refused(PdfFormError),
    Fault,
}

impl From<Fault> for SetError {
    fn from(_: Fault) -> Self {
        SetError::Fault
    }
}

// ---- Buttons ----

fn button_value(doc: &Document, id: ObjectId) -> Res<Vec<u8>> {
    Ok(match inheritable(doc, id, b"V")? {
        Some(Object::Name(value)) => value.clone(),
        _ => OFF.to_vec(),
    })
}

/// The check box's on-state: its first widget's.
fn check_box_on_value(doc: &Document, id: ObjectId) -> Res<Option<Vec<u8>>> {
    match widgets(doc, id)?.first() {
        Some(&widget) => on_value(doc, widget),
        None => Ok(None),
    }
}

pub(super) fn is_checked(doc: &Document, id: ObjectId) -> Res<bool> {
    let on = check_box_on_value(doc, id)?;
    let value = button_value(doc, id)?;
    Ok(on.is_some_and(|on| on == value))
}

/// Sets the button's `/V` as a name, and each widget's `/AS` to it where it is the widget's own
/// on-state, otherwise to `/Off`.
fn set_button_value(doc: &mut Document, id: ObjectId, value: &[u8]) -> Res<()> {
    let widgets = widgets(doc, id)?;
    let mut states = Vec::with_capacity(widgets.len());
    for &widget in &widgets {
        let on = on_value(doc, widget)?;
        let state = if on.as_deref() == Some(value) {
            value
        } else {
            OFF
        };
        states.push((widget, state.to_vec()));
    }
    dict_of_mut(doc, id)?.set("V", Object::Name(value.to_vec()));
    for (widget, state) in states {
        dict_of_mut(doc, widget)?.set("AS", Object::Name(state));
    }
    Ok(())
}

pub(super) fn set_checked(doc: &mut Document, id: ObjectId, checked: bool) -> Res<()> {
    let on = check_box_on_value(doc, id)?.unwrap_or_else(|| YES.to_vec());
    let value = if checked { on } else { OFF.to_vec() };
    set_button_value(doc, id, &value)
}

fn radio_on_values(doc: &Document, id: ObjectId) -> Res<Vec<Vec<u8>>> {
    let mut values = Vec::new();
    for widget in widgets(doc, id)? {
        if let Some(on) = on_value(doc, widget)? {
            values.push(on);
        }
    }
    Ok(values)
}

/// The radio group's export values from its `/Opt`, one per button.
fn export_values(doc: &Document, id: ObjectId) -> Res<Option<Vec<String>>> {
    match lookup(doc, dict_of(doc, id)?, b"Opt") {
        None => Ok(None),
        Some(value @ Object::String(..)) => Ok(Some(decode_text(value).into_iter().collect())),
        Some(Object::Array(items)) => Ok(Some(
            items.iter().filter_map(|item| text_of(doc, item)).collect(),
        )),
        Some(_) => Err(Fault),
    }
}

/// The radio group's options: its export values, or else its buttons' on-states.
pub(super) fn radio_options(doc: &Document, id: ObjectId) -> Res<Vec<String>> {
    if let Some(exports) = export_values(doc, id)? {
        return Ok(exports);
    }
    Ok(radio_on_values(doc, id)?
        .iter()
        .map(|value| decode_name(value))
        .collect())
}

pub(super) fn radio_selected(doc: &Document, id: ObjectId) -> Res<Option<String>> {
    let value = button_value(doc, id)?;
    if value == OFF {
        return Ok(None);
    }
    if let Some(exports) = export_values(doc, id)? {
        let on_values = radio_on_values(doc, id)?;
        if let Some(index) = on_values.iter().position(|on| *on == value)
            && let Some(export) = exports.get(index)
        {
            return Ok(Some(export.clone()));
        }
    }
    Ok(Some(decode_name(&value)))
}

/// Selects the radio button whose option is `option`, which must be one of the options.
pub(super) fn select_radio(doc: &mut Document, id: ObjectId, option: &str) -> Res<()> {
    let on_values = radio_on_values(doc, id)?;
    let matches: Vec<Option<Vec<u8>>> = match export_values(doc, id)? {
        Some(exports) => exports
            .iter()
            .enumerate()
            .filter(|(_, export)| export.as_str() == option)
            .map(|(index, _)| on_values.get(index).cloned())
            .collect(),
        None => on_values
            .iter()
            .filter(|on| decode_name(on) == option)
            .cloned()
            .map(Some)
            .collect(),
    };
    for value in matches {
        let value = value.ok_or(Fault)?;
        let valid = radio_on_values(doc, id)?;
        if !valid.contains(&value) && value != OFF {
            return Err(Fault);
        }
        set_button_value(doc, id, &value)?;
    }
    Ok(())
}

// ---- Choice fields ----

/// The choice field's options, each its export value and the text shown for it.
fn choice_options(doc: &Document, id: ObjectId) -> Res<Vec<(String, String)>> {
    match lookup(doc, dict_of(doc, id)?, b"Opt") {
        None => Ok(Vec::new()),
        Some(value @ Object::String(..)) => Ok(decode_text(value)
            .map(|text| vec![(text.clone(), text)])
            .unwrap_or_default()),
        Some(Object::Array(items)) => {
            let mut options = Vec::new();
            for item in items {
                match resolve(doc, item) {
                    Some(value @ Object::String(..)) => {
                        if let Some(text) = decode_text(value) {
                            options.push((text.clone(), text));
                        }
                    }
                    Some(Object::Array(pair)) if !pair.is_empty() => {
                        let first = text_of(doc, &pair[0]).ok_or(Fault)?;
                        let second = match pair.get(1).and_then(|second| resolve(doc, second)) {
                            None | Some(Object::Null) => None,
                            Some(second) => Some(decode_text(second).ok_or(Fault)?),
                        };
                        options.push((first.clone(), second.unwrap_or(first)));
                    }
                    _ => {}
                }
            }
            Ok(options)
        }
        Some(_) => Err(Fault),
    }
}

/// The choice field's options as shown.
pub(super) fn choice_display_options(doc: &Document, id: ObjectId) -> Res<Vec<String>> {
    Ok(choice_options(doc, id)?
        .into_iter()
        .map(|(_, display)| display)
        .collect())
}

/// The choice field's selected options as shown: a value that is an option's export value
/// reads as that option's text; any other value, such as an editable dropdown's own text or a
/// writer's that stored the text shown, reads as it is.
pub(super) fn choice_selected(doc: &Document, id: ObjectId) -> Res<Vec<String>> {
    let values: Vec<String> = match inheritable(doc, id, b"V")? {
        Some(value @ Object::String(..)) => decode_text(value).into_iter().collect(),
        Some(Object::Array(values)) => values
            .iter()
            .filter_map(|value| text_of(doc, value))
            .collect(),
        _ => Vec::new(),
    };
    let options = choice_options(doc, id)?;
    Ok(values
        .into_iter()
        .map(|value| {
            options
                .iter()
                .find(|(export, _)| *export == value)
                .map_or(value.clone(), |(_, display)| display.clone())
        })
        .collect())
}

pub(super) fn is_editable(doc: &Document, id: ObjectId) -> Res<bool> {
    has_flag(doc, id, FLAG_EDIT)
}

pub(super) fn is_sorted(doc: &Document, id: ObjectId) -> Res<bool> {
    has_flag(doc, id, FLAG_SORT)
}

/// Selects one value of a dropdown or list. A value that is not an option is taken only by an
/// editable dropdown; the caller has refused it otherwise.
/// An option is stored by its export value, which viewers match `/V` against, so that they see
/// it selected; a custom value is stored as it is.
pub(super) fn select_choice(doc: &mut Document, id: ObjectId, value: &str) -> Res<()> {
    let options = choice_options(doc, id)?;
    let chosen = options
        .iter()
        .find(|(_, display)| display == value)
        .map(|(export, _)| export.clone());
    let dropdown = has_flag(doc, id, FLAG_COMBO)?;
    if chosen.is_none() && dropdown {
        set_flag_to(doc, id, FLAG_EDIT, /*enable*/ true)?;
    }
    let dict = dict_of_mut(doc, id)?;
    dict.set("V", text_object(chosen.as_deref().unwrap_or(value)));
    dict.remove(b"I");
    Ok(())
}
