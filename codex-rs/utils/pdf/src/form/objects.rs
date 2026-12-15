//! Reading and writing the document's objects as the form code needs them: references resolved
//! one level, typed lookups, numbers, and text strings.

use lopdf::Dictionary;
use lopdf::Document;
use lopdf::Object;
use lopdf::ObjectId;
use lopdf::StringFormat;

/// The form's structure is not what its kind of field needs. The caller reports it in the
/// words of the step that failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Fault;

pub(super) type Res<T> = Result<T, Fault>;

/// An object with a reference resolved one level.
pub(super) fn resolve<'a>(doc: &'a Document, object: &'a Object) -> Option<&'a Object> {
    match object {
        Object::Reference(id) => doc.objects.get(id),
        object => Some(object),
    }
}

/// A key's value with a reference resolved; null counts as absent.
pub(super) fn lookup<'a>(
    doc: &'a Document,
    dict: &'a Dictionary,
    key: &[u8],
) -> Option<&'a Object> {
    dict.get(key)
        .ok()
        .and_then(|value| resolve(doc, value))
        .filter(|value| !value.is_null())
}

/// A key that, when present, must hold a dictionary.
pub(super) fn lookup_dict<'a>(
    doc: &'a Document,
    dict: &'a Dictionary,
    key: &[u8],
) -> Res<Option<&'a Dictionary>> {
    match lookup(doc, dict, key) {
        None => Ok(None),
        Some(Object::Dictionary(found)) => Ok(Some(found)),
        Some(_) => Err(Fault),
    }
}

/// A key that, when present, must hold an array.
pub(super) fn lookup_array<'a>(
    doc: &'a Document,
    dict: &'a Dictionary,
    key: &[u8],
) -> Res<Option<&'a Vec<Object>>> {
    match lookup(doc, dict, key) {
        None => Ok(None),
        Some(Object::Array(found)) => Ok(Some(found)),
        Some(_) => Err(Fault),
    }
}

pub(super) fn dict_of(doc: &Document, id: ObjectId) -> Res<&Dictionary> {
    match doc.objects.get(&id) {
        Some(Object::Dictionary(dict)) => Ok(dict),
        _ => Err(Fault),
    }
}

pub(super) fn dict_of_mut(doc: &mut Document, id: ObjectId) -> Res<&mut Dictionary> {
    match doc.objects.get_mut(&id) {
        Some(Object::Dictionary(dict)) => Ok(dict),
        _ => Err(Fault),
    }
}

/// A number's value. A real keeps the decimal the file wrote, not its single-precision
/// rounding.
pub(super) fn number_of(object: &Object) -> Option<f64> {
    match object {
        Object::Integer(value) => Some(*value as f64),
        Object::Real(value) => Some(value.to_string().parse().unwrap_or(f64::from(*value))),
        _ => None,
    }
}

/// A number written as an integer when it is one.
pub(super) fn number_object(value: f64) -> Object {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        Object::Integer(value as i64)
    } else {
        Object::Real(value as f32)
    }
}

/// A text string's text: UTF-16 after its byte-order mark, otherwise PDFDocEncoding.
pub(super) fn decode_text(object: &Object) -> Option<String> {
    let Object::String(bytes, _) = object else {
        return None;
    };
    Some(lopdf::decode_text_string(object).unwrap_or_else(|_| {
        if let Some(utf8) = bytes.strip_prefix(b"\xEF\xBB\xBF") {
            return String::from_utf8_lossy(utf8).into_owned();
        }
        let units: Vec<u16> = bytes
            .get(2..)
            .unwrap_or_default()
            .chunks_exact(2)
            .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    }))
}

/// A name's text, one character per byte.
pub(super) fn decode_name(name: &[u8]) -> String {
    name.iter().map(|&byte| char::from(byte)).collect()
}

/// Text as a hexadecimal UTF-16 string with its byte-order mark.
pub(super) fn text_object(text: &str) -> Object {
    let mut bytes = Vec::new();
    lopdf::encode_utf16_be(text, &mut bytes);
    Object::String(bytes, StringFormat::Hexadecimal)
}

pub(super) fn text_of(doc: &Document, object: &Object) -> Option<String> {
    resolve(doc, object).and_then(decode_text)
}
