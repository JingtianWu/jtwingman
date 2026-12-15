//! The tool slow thinking explains with, as the model sees it.

use std::collections::BTreeMap;

use codex_protocol::json_schema::JsonSchema;
use codex_protocol::tool_spec::FunctionTool;
use serde_json::json;

use crate::lessons;
use crate::model_tool;

pub const TOOL_NAME: &str = "explain_with_sketch";

const DESCRIPTION: &str = "Explains something aloud while JT draws it on the user's screen. \
Give 1 to 10 beats: each is one sentence, spoken word for word, and the marks drawn while that sentence plays. \
Earlier marks stay, so the drawing builds up. This is your whole answer and ends the turn.";

const MARKS: &str = "Up to 10 marks, drawn in order. The board is 1600 wide and 1000 high from its top left. Kinds: \
block {x,y,w,h,text?}; orb {x,y,w,h,text?}, an ellipse; trace {points,curved?,closed?,arrow?,moving?}, a line or outline; \
link {from,to,text?,bend?}, an arrow between ids or points; note {x,y,text,size?,align?}, words centred on y; \
focus {target or x,y,w,h, style?}, attention to a shape; cells {x,y,w,h,values}, a row of cells, each named id.0, id.1 and so on.";

pub fn tool() -> FunctionTool {
    let string = |text: &str| JsonSchema::string(Some(text.to_string()));
    let number = || JsonSchema::number(None);
    let flag = |text: &str| JsonSchema::boolean(Some(text.to_string()));
    let choice = |values: &[&str], text: &str| {
        JsonSchema::string_enum(
            values.iter().map(|value| json!(value)).collect(),
            Some(text.to_string()),
        )
    };
    let point = || JsonSchema::array(number(), Some("[x, y]".to_string()));
    let end = |text: &str| {
        JsonSchema::any_of(
            vec![JsonSchema::string(None), point()],
            Some(text.to_string()),
        )
    };
    let object = |properties: Vec<(&str, JsonSchema)>, required: &[&str]| {
        JsonSchema::object(
            properties
                .into_iter()
                .map(|(name, schema)| (name.to_string(), schema))
                .collect::<BTreeMap<_, _>>(),
            Some(required.iter().map(ToString::to_string).collect()),
            Some(false.into()),
        )
    };
    let mut fields = vec![
        (
            "kind",
            choice(
                &[
                    "block", "orb", "trace", "link", "note", "focus", "cells", "model", "change",
                ],
                "What is drawn.",
            ),
        ),
        (
            "id",
            string("A name, so later links and focus can point at it."),
        ),
        ("x", number()),
        ("y", number()),
        ("w", number()),
        ("h", number()),
        ("text", string("At most 60 characters; a few words.")),
        ("points", JsonSchema::array(point(), None)),
        ("curved", flag("A smooth line.")),
        ("closed", flag("Joins the last point to the first.")),
        ("arrow", flag("An arrowhead at the last point.")),
        (
            "moving",
            flag(
                "A bright ball goes along the line again and again, for an orbit, a flow or a current.",
            ),
        ),
        ("from", end("An id, or [x, y].")),
        ("to", end("An id, or [x, y].")),
        (
            "bend",
            JsonSchema::number(Some("How far a link bows sideways.".to_string())),
        ),
        (
            "target",
            string("The id focus points at, or the model changed."),
        ),
        (
            "style",
            choice(&["brackets", "underline", "shade"], "How focus looks."),
        ),
        (
            "size",
            choice(
                &["small", "medium", "large", "huge"],
                "A note's size; huge is for the one number or word that matters most.",
            ),
        ),
        (
            "align",
            choice(&["start", "middle", "end"], "Which part of a note x is."),
        ),
        ("values", JsonSchema::array(JsonSchema::string(None), None)),
        (
            "tone",
            choice(
                &["main", "strong", "quiet", "good", "bad"],
                "What it means: strong for the point being made, quiet for background.",
            ),
        ),
        ("bold", flag("Drawn heavier.")),
        ("dashed", flag("A dashed line.")),
        ("filled", flag("Shaded inside.")),
    ];
    fields.extend(model_tool::fields());
    let mark = object(fields, &["kind"]);
    let beat = object(
        vec![
            ("say", string("One short sentence, as it is spoken.")),
            (
                "marks",
                JsonSchema::array(mark, Some(format!("{MARKS}{}", model_tool::MARKS))),
            ),
        ],
        &["say", "marks"],
    );
    FunctionTool {
        name: TOOL_NAME.to_string(),
        description: format!("{DESCRIPTION} {}", lessons::listed()),
        strict: false,
        deferred: false,
        parameters: object(
            vec![
                (
                    "lesson",
                    choice(
                        &lessons::names(),
                        "Plays this built-in lesson. Leave every other field out.",
                    ),
                ),
                (
                    "title",
                    string("A few words, shown above the drawing. Needed unless lesson is given."),
                ),
                (
                    "continues",
                    flag(
                        "True to add to the drawing on the screen, for a follow-up about it; its ids still work. Otherwise the board is cleared.",
                    ),
                ),
                (
                    "beats",
                    JsonSchema::array(beat, Some("Needed unless lesson is given.".to_string())),
                ),
            ],
            &[],
        ),
        output_schema: None,
    }
}
