use pretty_assertions::assert_eq;

use super::*;

fn text(name: &str, value: &str) -> (String, PdfFormValue) {
    (name.to_string(), PdfFormValue::Text(value.to_string()))
}

/// The copy is named after the form, "— filled", made safe as every stored attachment is.
#[test]
fn the_copy_is_named_after_the_form() {
    assert_eq!(
        (
            copy_name(Path::new("/Users/ana/Permission form.PDF")),
            copy_name(Path::new("/Users/ana/notes")),
        ),
        (
            "Permission_form_filled.pdf".to_string(),
            "notes_filled.pdf".to_string(),
        )
    );
}

/// The same task, form and values keep their copy in one folder, whatever order the values come
/// in; another value, form or task gets another folder.
#[test]
fn the_same_fill_keeps_one_folder() {
    let form = Path::new("/Users/ana/form.pdf");
    let values = vec![text("name", "Ana Lima"), text("phone", "555")];
    let reordered = vec![text("phone", "555"), text("name", "Ana Lima")];
    let folder = copy_folder("task-1", form, &values);
    assert_eq!(
        (
            copy_folder("task-1", form, &reordered) == folder,
            copy_folder("task-1", form, &[text("name", "Rui Lima")]) == folder,
            copy_folder("task-1", Path::new("/Users/ana/other.pdf"), &values) == folder,
            copy_folder("task-2", form, &values) == folder,
        ),
        (true, false, false, false)
    );
}

/// Values are text or true or false, as the form filler takes them.
#[test]
fn values_are_text_or_true_or_false() {
    let fields = |value: Value| {
        let mut fields = serde_json::Map::new();
        fields.insert("agree".to_string(), value);
        form_values(fields).map_err(|error| error.to_string())
    };
    assert_eq!(
        (fields(json!(true)), fields(json!("Ana")), fields(json!(3))),
        (
            Ok(vec![("agree".to_string(), PdfFormValue::Checked(true))]),
            Ok(vec![(
                "agree".to_string(),
                PdfFormValue::Text("Ana".to_string())
            )]),
            Err("PDF field values are text or true or false: agree".to_string()),
        )
    );
}
