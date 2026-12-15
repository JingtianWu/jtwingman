//! The form's field tree on a loaded document: terminal fields by kind and fully qualified
//! name, their widgets, inherited entries and flags.

use std::collections::HashSet;

use lopdf::Dictionary;
use lopdf::Document;
use lopdf::Object;
use lopdf::ObjectId;

use super::objects::Fault;
use super::objects::Res;
use super::objects::decode_text;
use super::objects::dict_of;
use super::objects::dict_of_mut;
use super::objects::lookup;
use super::objects::lookup_array;
use super::objects::lookup_dict;
use super::objects::number_of;
use super::objects::resolve;

pub(super) const FLAG_MULTILINE: u32 = 1 << 12;
pub(super) const FLAG_PASSWORD: u32 = 1 << 13;
const FLAG_RADIO: u32 = 1 << 15;
const FLAG_PUSH_BUTTON: u32 = 1 << 16;
pub(super) const FLAG_COMBO: u32 = 1 << 17;
pub(super) const FLAG_EDIT: u32 = 1 << 18;
pub(super) const FLAG_SORT: u32 = 1 << 19;
pub(super) const FLAG_FILE_SELECT: u32 = 1 << 20;
pub(super) const FLAG_COMB: u32 = 1 << 24;
pub(super) const FLAG_RICH_TEXT: u32 = 1 << 25;

const OFF: &[u8] = b"Off";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FieldKind {
    Text,
    CheckBox,
    RadioGroup,
    Dropdown,
    OptionList,
    Button,
    Signature,
}

/// A terminal field: the object that holds its value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Field {
    pub(super) id: ObjectId,
    pub(super) kind: FieldKind,
}

// ---- The field tree ----

/// The document's `/AcroForm` dictionary, if it has one.
pub(super) fn acro_form(doc: &Document) -> Res<Option<&Dictionary>> {
    let catalog = doc.catalog().map_err(|_| Fault)?;
    lookup_dict(doc, catalog, b"AcroForm")
}

/// Where the catalog keeps its `/AcroForm` dictionary.
enum FormLocation {
    Object(ObjectId),
    Catalog,
}

fn form_location(doc: &Document) -> Res<Option<FormLocation>> {
    let catalog = doc.catalog().map_err(|_| Fault)?;
    match catalog.get(b"AcroForm") {
        Ok(Object::Reference(id)) => match doc.objects.get(id) {
            Some(Object::Dictionary(_)) => Ok(Some(FormLocation::Object(*id))),
            None | Some(Object::Null) => Ok(None),
            Some(_) => Err(Fault),
        },
        Ok(Object::Dictionary(_)) => Ok(Some(FormLocation::Catalog)),
        Ok(Object::Null) | Err(_) => Ok(None),
        Ok(_) => Err(Fault),
    }
}

/// Gives the document an `/AcroForm` with a `/Fields` array when it lacks either.
pub(super) fn ensure_acro_form(doc: &mut Document) -> Res<()> {
    let Some(location) = form_location(doc)? else {
        let id = doc
            .try_add_object(Dictionary::from_iter([(
                "Fields",
                Object::Array(Vec::new()),
            )]))
            .map_err(|_| Fault)?;
        doc.catalog_mut()
            .map_err(|_| Fault)?
            .set("AcroForm", Object::Reference(id));
        return Ok(());
    };
    let has_fields = acro_form(doc)?
        .and_then(|form| lookup(doc, form, b"Fields"))
        .is_some_and(|fields| matches!(fields, Object::Array(_)));
    if has_fields {
        return Ok(());
    }
    let form = match location {
        FormLocation::Object(id) => dict_of_mut(doc, id)?,
        FormLocation::Catalog => match doc.catalog_mut().map_err(|_| Fault)?.get_mut(b"AcroForm") {
            Ok(Object::Dictionary(form)) => form,
            _ => return Err(Fault),
        },
    };
    form.set("Fields", Object::Array(Vec::new()));
    Ok(())
}

/// Every terminal field of a known kind, in the order of the field tree.
pub(super) fn all_fields(doc: &Document) -> Res<Vec<Field>> {
    let Some(form) = acro_form(doc)? else {
        return Ok(Vec::new());
    };
    let Some(Object::Array(entries)) = lookup(doc, form, b"Fields") else {
        return Ok(Vec::new());
    };
    let mut fields = Vec::new();
    let mut visited = HashSet::new();
    for entry in entries {
        let Object::Reference(id) = entry else {
            return Err(Fault);
        };
        let dict = dict_of(doc, *id)?;
        push_fields(doc, *id, dict, &mut fields, &mut visited)?;
    }
    Ok(fields)
}

fn push_fields(
    doc: &Document,
    id: ObjectId,
    dict: &Dictionary,
    fields: &mut Vec<Field>,
    visited: &mut HashSet<ObjectId>,
) -> Res<()> {
    if !visited.insert(id) {
        return Err(Fault);
    }
    if is_non_terminal(doc, dict) {
        for kid in lookup_array(doc, dict, b"Kids")?.into_iter().flatten() {
            if let Object::Reference(kid_id) = kid
                && let Some(Object::Dictionary(kid_dict)) = doc.objects.get(kid_id)
            {
                push_fields(doc, *kid_id, kid_dict, fields, visited)?;
            }
        }
        return Ok(());
    }
    if let Some(kind) = terminal_kind(doc, id)? {
        fields.push(Field { id, kind });
    }
    Ok(())
}

/// A field whose kids include fields, told from widgets by their partial name.
fn is_non_terminal(doc: &Document, dict: &Dictionary) -> bool {
    let Some(Object::Array(kids)) = lookup(doc, dict, b"Kids") else {
        return false;
    };
    kids.iter()
        .any(|kid| matches!(resolve(doc, kid), Some(Object::Dictionary(kid)) if kid.has(b"T")))
}

fn terminal_kind(doc: &Document, id: ObjectId) -> Res<Option<FieldKind>> {
    let Some(Object::Name(field_type)) = inheritable(doc, id, b"FT")? else {
        return Err(Fault);
    };
    let flags = flags(doc, id)?;
    Ok(match field_type.as_slice() {
        b"Btn" if flags & FLAG_PUSH_BUTTON != 0 => Some(FieldKind::Button),
        b"Btn" if flags & FLAG_RADIO != 0 => Some(FieldKind::RadioGroup),
        b"Btn" => Some(FieldKind::CheckBox),
        b"Ch" if flags & FLAG_COMBO != 0 => Some(FieldKind::Dropdown),
        b"Ch" => Some(FieldKind::OptionList),
        b"Tx" => Some(FieldKind::Text),
        b"Sig" => Some(FieldKind::Signature),
        _ => None,
    })
}

/// The field's parent, when `/Parent` refers to one.
fn parent(doc: &Document, dict: &Dictionary) -> Res<Option<ObjectId>> {
    match dict.get(b"Parent") {
        Ok(Object::Reference(id)) => {
            dict_of(doc, *id)?;
            Ok(Some(*id))
        }
        _ => Ok(None),
    }
}

/// An entry from the field or, when it lacks it, its nearest ancestor that has it.
pub(super) fn inheritable<'a>(
    doc: &'a Document,
    id: ObjectId,
    key: &[u8],
) -> Res<Option<&'a Object>> {
    let mut visited = HashSet::new();
    let mut node = Some(id);
    while let Some(current) = node {
        if !visited.insert(current) {
            return Err(Fault);
        }
        let dict = dict_of(doc, current)?;
        if let Ok(value) = dict.get(key) {
            return Ok(resolve(doc, value).filter(|value| !value.is_null()));
        }
        node = parent(doc, dict)?;
    }
    Ok(None)
}

pub(super) fn flags(doc: &Document, id: ObjectId) -> Res<u32> {
    match inheritable(doc, id, b"Ff")? {
        None => Ok(0),
        Some(object) => number_of(object)
            .map(|value| value as i64 as u32)
            .ok_or(Fault),
    }
}

pub(super) fn has_flag(doc: &Document, id: ObjectId, flag: u32) -> Res<bool> {
    Ok(flags(doc, id)? & flag != 0)
}

pub(super) fn set_flag_to(doc: &mut Document, id: ObjectId, flag: u32, enable: bool) -> Res<()> {
    let flags = flags(doc, id)?;
    let flags = if enable { flags | flag } else { flags & !flag };
    dict_of_mut(doc, id)?.set("Ff", Object::Integer(i64::from(flags as i32)));
    Ok(())
}

fn partial_name(doc: &Document, dict: &Dictionary) -> Res<Option<String>> {
    match lookup(doc, dict, b"T") {
        None => Ok(None),
        Some(object) => decode_text(object).map(Some).ok_or(Fault),
    }
}

/// The field's name with its ancestors' names before it, separated by dots.
pub(super) fn name(doc: &Document, id: ObjectId) -> Res<String> {
    let mut parts = Vec::new();
    let mut visited = HashSet::new();
    let mut node = Some(id);
    while let Some(current) = node {
        if !visited.insert(current) {
            return Err(Fault);
        }
        let dict = dict_of(doc, current)?;
        parts.push(partial_name(doc, dict)?);
        node = parent(doc, dict)?;
    }
    if parts.len() == 1 {
        return Ok(parts.pop().flatten().unwrap_or_default());
    }
    let names: Vec<String> = parts
        .into_iter()
        .rev()
        .map(|part| part.unwrap_or_else(|| "undefined".to_string()))
        .collect();
    Ok(names.join("."))
}

/// The field's widgets: the field itself when it has no kids, otherwise its kids.
pub(super) fn widgets(doc: &Document, id: ObjectId) -> Res<Vec<ObjectId>> {
    let dict = dict_of(doc, id)?;
    let Some(kids) = lookup_array(doc, dict, b"Kids")? else {
        return Ok(vec![id]);
    };
    kids.iter()
        .map(|kid| match kid {
            Object::Reference(kid_id) => dict_of(doc, *kid_id).map(|_| *kid_id),
            _ => Err(Fault),
        })
        .collect()
}

// ---- Widgets ----

/// The widget's normal appearance, a stream or a dictionary of states.
pub(super) fn normal_appearance(doc: &Document, widget: ObjectId) -> Res<Option<&Object>> {
    let dict = dict_of(doc, widget)?;
    let Some(appearances) = lookup_dict(doc, dict, b"AP")? else {
        return Ok(None);
    };
    let is_appearance =
        |object: &Object| matches!(object, Object::Dictionary(_) | Object::Stream(_));
    for key in [b"R".as_slice(), b"D"] {
        if let Some(object) = lookup(doc, appearances, key)
            && !is_appearance(object)
        {
            return Err(Fault);
        }
    }
    match lookup(doc, appearances, b"N") {
        Some(normal) if is_appearance(normal) => Ok(Some(normal)),
        _ => Err(Fault),
    }
}

/// The widget's own on-state: the first state of its normal appearance other than `/Off`.
pub(super) fn on_value(doc: &Document, widget: ObjectId) -> Res<Option<Vec<u8>>> {
    let Some(Object::Dictionary(states)) = normal_appearance(doc, widget)? else {
        return Ok(None);
    };
    Ok(states
        .iter()
        .map(|(key, _)| key)
        .find(|key| key.as_slice() != OFF)
        .cloned())
}

pub(super) fn appearance_state(doc: &Document, widget: ObjectId) -> Res<Option<Vec<u8>>> {
    Ok(match lookup(doc, dict_of(doc, widget)?, b"AS") {
        Some(Object::Name(state)) => Some(state.clone()),
        _ => None,
    })
}
