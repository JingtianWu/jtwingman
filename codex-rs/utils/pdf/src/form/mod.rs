//! AcroForm inspection and filling. A filled form is always a new copy: values are set, the
//! fields that need it get new appearance streams drawn in Helvetica, and every script and
//! action is removed from the copy. Encrypted and XFA forms are refused.

mod appearance;
mod fields;
mod helvetica;
mod layout;
mod objects;
mod operators;
mod providers;
mod values;

use std::collections::HashMap;
use std::collections::HashSet;

use lopdf::Dictionary;
use lopdf::Document;
use lopdf::Object;
use lopdf::ObjectId;

use fields::FieldKind;
use objects::Fault;
use values::SetError;

/// Largest document read, in bytes.
const MAX_PDF_BYTES: usize = 10 * 1024 * 1024;
/// Most pages a document may have.
const MAX_PDF_PAGES: usize = 500;
/// Longest text a text field takes, in UTF-16 code units.
const MAX_TEXT_LENGTH: usize = 10_000;
/// Where a PDF's header must start.
const HEADER_WINDOW: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PdfFormError {
    #[error("Invalid PDF: expected nonempty PDF bytes up to 10 MiB")]
    InvalidBytes,
    #[error("Encrypted PDFs are not supported")]
    Encrypted,
    #[error("Unsupported XFA PDF form")]
    Xfa,
    #[error("PDF must contain between 1 and 500 pages")]
    PageCount,
    #[error("Invalid or malformed PDF")]
    Malformed,
    #[error("Cannot inspect PDF: a text field contains a malformed value")]
    MalformedTextValue,
    #[error("Cannot inspect PDF: the document contains malformed or unsupported form fields")]
    Uninspectable,
    #[error("Unknown PDF field: {0}")]
    UnknownField(String),
    #[error("PDF text field requires a string: {0}")]
    TextRequiresString(String),
    #[error("PDF text field value is too long: {0}")]
    TextTooLong(String),
    #[error(
        "Attempted to set text with length={length} for TextField with maxLength={max_length} and name={name}"
    )]
    ExceedsMaxLength {
        length: usize,
        max_length: String,
        name: String,
    },
    #[error("PDF checkbox requires a boolean: {0}")]
    CheckboxRequiresBoolean(String),
    #[error("PDF radio group requires a string: {0}")]
    RadioRequiresString(String),
    #[error("PDF dropdown requires a string: {0}")]
    DropdownRequiresString(String),
    #[error("PDF option list requires a string: {0}")]
    OptionListRequiresString(String),
    #[error("PDF field value is not one of its options: {0}")]
    NotAnOption(String),
    #[error("Unsupported PDF field: {0}")]
    UnsupportedField(String),
    #[error("Could not fill PDF: the document contains malformed or unsupported form fields")]
    Unfillable,
    #[error(
        "Could not render PDF field values; use characters supported by this form's font or choose a compatible PDF form"
    )]
    Unrenderable,
}

/// A form's pages and fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfFormInspection {
    pub page_count: usize,
    pub fields: Vec<PdfFormField>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfFormField {
    /// The fully qualified name, which `fill_form` takes.
    pub name: String,
    pub kind: PdfFormFieldKind,
    /// The current value: the text, "true" or "false" for a checkbox, the selected option, or
    /// a list's selected options joined by ", ".
    pub value: String,
    /// The options a radio group, dropdown or list offers.
    pub options: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PdfFormFieldKind {
    Text,
    Checkbox,
    Radio,
    Dropdown,
    List,
    /// Push buttons and signatures, which are not filled.
    Unsupported,
}

impl PdfFormFieldKind {
    pub fn as_str(self) -> &'static str {
        match self {
            PdfFormFieldKind::Text => "text",
            PdfFormFieldKind::Checkbox => "checkbox",
            PdfFormFieldKind::Radio => "radio",
            PdfFormFieldKind::Dropdown => "dropdown",
            PdfFormFieldKind::List => "list",
            PdfFormFieldKind::Unsupported => "unsupported",
        }
    }
}

/// A value for one field: text for text fields and the option to select, a boolean for
/// checkboxes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PdfFormValue {
    Text(String),
    Checked(bool),
}

fn load(bytes: &[u8]) -> Result<Document, PdfFormError> {
    let header = &bytes[..bytes.len().min(HEADER_WINDOW)];
    if bytes.is_empty()
        || bytes.len() > MAX_PDF_BYTES
        || !header.windows(5).any(|window| window == b"%PDF-")
    {
        return Err(PdfFormError::InvalidBytes);
    }
    let doc = Document::load_mem(bytes).map_err(|err| {
        let encrypted = matches!(
            err,
            lopdf::Error::Decryption(_)
                | lopdf::Error::InvalidPassword
                | lopdf::Error::UnsupportedSecurityHandler(_)
        ) || Document::load_metadata_mem(bytes)
            .is_ok_and(|metadata| metadata.encrypted);
        if encrypted {
            PdfFormError::Encrypted
        } else {
            PdfFormError::Malformed
        }
    })?;
    // The trailer's `/Encrypt` may be a reference or a direct dictionary; lopdf decrypts only
    // the first and loads no objects for the second, leaving the entry in place. A document
    // lopdf could decrypt with an empty user password loads with the entry gone, and
    // `was_encrypted` tells it.
    if doc.trailer.has(b"Encrypt") || doc.was_encrypted() {
        return Err(PdfFormError::Encrypted);
    }
    let form = fields::acro_form(&doc).map_err(|_| PdfFormError::Malformed)?;
    if form.is_some_and(|form| form.has(b"XFA")) {
        return Err(PdfFormError::Xfa);
    }
    if !(1..=MAX_PDF_PAGES).contains(&doc.get_pages().len()) {
        return Err(PdfFormError::PageCount);
    }
    Ok(doc)
}

/// The document's page count and its fields, by fully qualified name, in the form's order.
pub fn inspect_form(bytes: &[u8]) -> Result<PdfFormInspection, PdfFormError> {
    let doc = load(bytes)?;
    let page_count = doc.get_pages().len();
    let all = fields::all_fields(&doc).map_err(|_| PdfFormError::Uninspectable)?;
    let mut fields = Vec::with_capacity(all.len());
    for field in &all {
        match inspect_field(&doc, field) {
            Ok(Ok(field)) => fields.push(field),
            Ok(Err(err)) => return Err(err),
            Err(Fault) => return Err(PdfFormError::Uninspectable),
        }
    }
    Ok(PdfFormInspection { page_count, fields })
}

fn inspect_field(
    doc: &Document,
    field: &fields::Field,
) -> Result<Result<PdfFormField, PdfFormError>, Fault> {
    let name = fields::name(doc, field.id)?;
    let (kind, value, options) = match field.kind {
        FieldKind::Text => {
            if !values::own_value_is_text(doc, field.id)? {
                return Ok(Err(PdfFormError::MalformedTextValue));
            }
            let text = values::text(doc, field.id)?.unwrap_or_default();
            (PdfFormFieldKind::Text, text, Vec::new())
        }
        FieldKind::CheckBox => (
            PdfFormFieldKind::Checkbox,
            values::is_checked(doc, field.id)?.to_string(),
            Vec::new(),
        ),
        FieldKind::RadioGroup => (
            PdfFormFieldKind::Radio,
            values::radio_selected(doc, field.id)?.unwrap_or_default(),
            values::radio_options(doc, field.id)?,
        ),
        FieldKind::Dropdown => (
            PdfFormFieldKind::Dropdown,
            values::choice_selected(doc, field.id)?.join(", "),
            values::choice_display_options(doc, field.id)?,
        ),
        FieldKind::OptionList => (
            PdfFormFieldKind::List,
            values::choice_selected(doc, field.id)?.join(", "),
            values::choice_display_options(doc, field.id)?,
        ),
        FieldKind::Button | FieldKind::Signature => {
            (PdfFormFieldKind::Unsupported, String::new(), Vec::new())
        }
    };
    Ok(Ok(PdfFormField {
        name,
        kind,
        value,
        options,
    }))
}

/// Fills the form with `values`, by fully qualified field name, into a new copy, which is
/// returned; the bytes given are never changed. A value that does not fit its field refuses
/// the whole fill, naming the field.
pub fn fill_form(bytes: &[u8], values: &[(String, PdfFormValue)]) -> Result<Vec<u8>, PdfFormError> {
    let mut doc = load(bytes)?;
    fields::ensure_acro_form(&mut doc).map_err(|_| PdfFormError::Unfillable)?;
    let all = fields::all_fields(&doc).map_err(|_| PdfFormError::Unfillable)?;
    let mut by_name = HashMap::new();
    for field in &all {
        let name = fields::name(&doc, field.id).map_err(|_| PdfFormError::Unfillable)?;
        by_name.insert(name, *field);
    }
    let mut dirty = HashSet::new();
    for (name, value) in values {
        let field = by_name
            .get(name)
            .ok_or_else(|| PdfFormError::UnknownField(name.clone()))?;
        set_value(&mut doc, field, name, value).map_err(|err| match err {
            SetError::Refused(err) => err,
            SetError::Fault => PdfFormError::Unfillable,
        })?;
        dirty.insert(field.id);
    }
    remove_actions(&mut doc);
    appearance::update_field_appearances(&mut doc, &all, &dirty)
        .map_err(|_| PdfFormError::Unrenderable)?;
    let mut copy = Vec::new();
    doc.save_modern(&mut copy)
        .map_err(|_| PdfFormError::Unrenderable)?;
    Ok(copy)
}

fn set_value(
    doc: &mut Document,
    field: &fields::Field,
    name: &str,
    value: &PdfFormValue,
) -> Result<(), SetError> {
    let refuse = |err: PdfFormError| Err(SetError::Refused(err));
    match (field.kind, value) {
        (FieldKind::Text, PdfFormValue::Text(text)) => {
            if values::text_length(text) > MAX_TEXT_LENGTH {
                return refuse(PdfFormError::TextTooLong(name.to_string()));
            }
            values::set_text(doc, field.id, name, text)
        }
        (FieldKind::Text, _) => refuse(PdfFormError::TextRequiresString(name.to_string())),
        (FieldKind::CheckBox, PdfFormValue::Checked(checked)) => {
            Ok(values::set_checked(doc, field.id, *checked)?)
        }
        (FieldKind::CheckBox, _) => refuse(PdfFormError::CheckboxRequiresBoolean(name.to_string())),
        (FieldKind::RadioGroup, PdfFormValue::Text(option)) => {
            if !values::radio_options(doc, field.id)?.contains(option) {
                return refuse(PdfFormError::NotAnOption(name.to_string()));
            }
            Ok(values::select_radio(doc, field.id, option)?)
        }
        (FieldKind::RadioGroup, _) => refuse(PdfFormError::RadioRequiresString(name.to_string())),
        (FieldKind::Dropdown, PdfFormValue::Text(option)) => {
            let offered = values::choice_display_options(doc, field.id)?.contains(option);
            if !offered && !values::is_editable(doc, field.id)? {
                return refuse(PdfFormError::NotAnOption(name.to_string()));
            }
            Ok(values::select_choice(doc, field.id, option)?)
        }
        (FieldKind::Dropdown, _) => refuse(PdfFormError::DropdownRequiresString(name.to_string())),
        (FieldKind::OptionList, PdfFormValue::Text(option)) => {
            if !values::choice_display_options(doc, field.id)?.contains(option) {
                return refuse(PdfFormError::NotAnOption(name.to_string()));
            }
            Ok(values::select_choice(doc, field.id, option)?)
        }
        (FieldKind::OptionList, _) => {
            refuse(PdfFormError::OptionListRequiresString(name.to_string()))
        }
        (FieldKind::Button | FieldKind::Signature, _) => {
            refuse(PdfFormError::UnsupportedField(name.to_string()))
        }
    }
}

/// Removes the actions and scripts from the dictionaries within each object: an `/A` or
/// `/OpenAction` holding an action, an `/AA` dictionary, the `/JavaScript` name tree, and an
/// action's `/JS`. Appearances under `/AP`, whose states may carry those names, and stream
/// dictionaries are left as they are.
fn remove_actions(doc: &mut Document) {
    struct Indirect {
        /// Objects that are actions: dictionaries with an `/S` type.
        actions: HashSet<ObjectId>,
        dictionaries: HashSet<ObjectId>,
    }

    impl Indirect {
        fn is_action(&self, value: &Object) -> bool {
            match value {
                Object::Dictionary(dict) => dict.has(b"S"),
                Object::Reference(id) => self.actions.contains(id),
                _ => false,
            }
        }

        fn is_dictionary(&self, value: &Object) -> bool {
            match value {
                Object::Dictionary(_) => true,
                Object::Reference(id) => self.dictionaries.contains(id),
                _ => false,
            }
        }
    }

    fn strip(dict: &mut Dictionary, indirect: &Indirect) {
        let mut keys: Vec<&[u8]> = Vec::new();
        for key in [b"A".as_slice(), b"OpenAction"] {
            if dict.get(key).is_ok_and(|value| indirect.is_action(value)) {
                keys.push(key);
            }
        }
        for key in [b"AA".as_slice(), b"JavaScript"] {
            if dict
                .get(key)
                .is_ok_and(|value| indirect.is_dictionary(value))
            {
                keys.push(key);
            }
        }
        if dict.has(b"S") {
            keys.push(b"JS");
        }
        let entries = dict.as_hashmap_mut();
        for key in keys {
            entries.shift_remove(key);
        }
    }

    fn visit(object: &mut Object, indirect: &Indirect) {
        match object {
            Object::Dictionary(dict) => {
                strip(dict, indirect);
                for (key, value) in dict.iter_mut() {
                    if key.as_slice() != b"AP" {
                        visit(value, indirect);
                    }
                }
            }
            Object::Array(items) => items.iter_mut().for_each(|item| visit(item, indirect)),
            _ => {}
        }
    }

    let mut indirect = Indirect {
        actions: HashSet::new(),
        dictionaries: HashSet::new(),
    };
    for (id, object) in &doc.objects {
        if let Object::Dictionary(dict) = object {
            indirect.dictionaries.insert(*id);
            if dict.has(b"S") {
                indirect.actions.insert(*id);
            }
        }
    }
    for object in doc.objects.values_mut() {
        visit(object, &indirect);
    }
}
