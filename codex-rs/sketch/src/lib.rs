//! An explanation JT speaks and draws at once. Slow thinking writes it as data: sentences, each
//! with the marks drawn while it is spoken. This crate defines that tool, checks what the model
//! sent against hard limits, and resolves it to places on the board. It runs nothing the model
//! writes.

mod decorations;
mod lessons;
mod marks;
mod model_tool;
mod models;
mod parts;
mod tool;

use std::collections::BTreeMap;

use codex_protocol::sketch::SketchBeat;
use codex_protocol::sketch::SketchMark;
use serde::Deserialize;
use serde_json::Value;

use marks::Place;
use models::Model;
pub use tool::TOOL_NAME;
pub use tool::tool;

/// The longest arguments read, in bytes.
const MAX_ARGUMENT_BYTES: usize = 64 * 1024;
const MAX_BEATS: usize = 10;
const MAX_MARKS: usize = 10;
const MAX_SAY_CHARS: usize = 280;
const MAX_TITLE_CHARS: usize = 60;
/// The most left-out marks a result names.
const MAX_REPORTED: usize = 8;

/// The shapes on the user's display, by the ids the model gave them, so that later marks and a
/// continued explanation can point at them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Board {
    places: BTreeMap<String, Place>,
    models: BTreeMap<String, Model>,
}

impl Board {
    fn extend(&mut self, more: Self) {
        self.places.extend(more.places);
        self.models.extend(more.models);
    }
}

/// A checked explanation.
#[derive(Debug, Clone, PartialEq)]
pub struct Sketch {
    pub title: String,
    pub continues: bool,
    pub beats: Vec<Beat>,
    /// Marks left out, each with the reason.
    pub skipped: Vec<String>,
}

/// One sentence and its drawings.
#[derive(Debug, Clone, PartialEq)]
pub struct Beat {
    pub say: String,
    pub marks: Vec<SketchMark>,
    /// What the beat adds to the board.
    added: Board,
}

/// A beat with its place in an explanation, as voice speaks it.
#[derive(Debug, Clone, PartialEq)]
pub struct SpokenBeat {
    sketch_id: String,
    title: String,
    continues: bool,
    index: usize,
    count: usize,
    beat: Beat,
}

#[derive(Deserialize)]
struct Arguments {
    /// The built-in lesson to play, in place of the rest.
    lesson: Option<String>,
    title: Option<String>,
    continues: Option<bool>,
    beats: Option<Vec<BeatArguments>>,
}

#[derive(Deserialize)]
struct BeatArguments {
    say: String,
    #[serde(default)]
    marks: Vec<Value>,
}

impl Sketch {
    /// Checks the tool's `arguments`. A mark that cannot be drawn is left out with its reason; an
    /// explanation that could not be told, or has nothing to draw, is refused whole.
    pub fn parse(arguments: &str, board: &Board) -> Result<Self, String> {
        if arguments.len() > MAX_ARGUMENT_BYTES {
            return Err("the explanation is too long".to_string());
        }
        let mut arguments: Arguments =
            serde_json::from_str(arguments).map_err(|error| error.to_string())?;
        if let Some(name) = arguments.lesson.filter(|name| !name.is_empty()) {
            if arguments.beats.is_some_and(|beats| !beats.is_empty()) {
                return Err("give a lesson's name alone, or title and beats without it".to_string());
            }
            arguments =
                serde_json::from_str(lessons::find(&name)?).map_err(|error| error.to_string())?;
        }
        let title = one_line(&arguments.title.ok_or("title is missing")?);
        let given = arguments.beats.ok_or("beats are missing")?;
        let continues = arguments.continues.unwrap_or_default();
        if title.is_empty() {
            return Err("title is empty".to_string());
        }
        let count = given.len();
        if !(1..=MAX_BEATS).contains(&count) {
            return Err(format!("{count} beats; give 1 to {MAX_BEATS}"));
        }
        let mut known = if continues {
            board.clone()
        } else {
            Board::default()
        };
        let mut skipped = Vec::new();
        let mut beats = Vec::with_capacity(count);
        for (index, beat) in given.into_iter().enumerate() {
            let number = index + 1;
            let say = one_line(&beat.say);
            let chars = say.chars().count();
            if !(1..=MAX_SAY_CHARS).contains(&chars) {
                return Err(format!(
                    "beat {number}: say has {chars} characters; give one sentence of 1 to {MAX_SAY_CHARS}"
                ));
            }
            let mut marks = Vec::new();
            let mut added = Board::default();
            for (index, mark) in beat.marks.into_iter().enumerate() {
                let mark_number = index + 1;
                let resolved = if index >= MAX_MARKS {
                    Err(format!("a beat draws at most {MAX_MARKS} marks"))
                } else if models::is_about_model(&mark) {
                    models::resolve(mark, &known.models).map(|resolved| {
                        skipped.extend(
                            resolved
                                .dropped
                                .iter()
                                .map(|note| format!("beat {number}, mark {mark_number}, {note}")),
                        );
                        added
                            .places
                            .extend(resolved.place.map(|place| (resolved.id.clone(), place)));
                        added.models.insert(resolved.id, resolved.model);
                        resolved.mark
                    })
                } else {
                    marks::resolve(mark, &known.places).map(|(mark, named)| {
                        added.places.extend(named);
                        mark
                    })
                };
                match resolved {
                    Ok(mark) => {
                        marks.push(mark);
                        known.extend(added.clone());
                    }
                    Err(reason) => {
                        skipped.push(format!("beat {number}, mark {mark_number}: {reason}"))
                    }
                }
            }
            beats.push(Beat { say, marks, added });
        }
        if beats.iter().all(|beat| beat.marks.is_empty()) {
            let reasons = skipped
                .into_iter()
                .take(MAX_REPORTED)
                .collect::<Vec<_>>()
                .join("; ");
            return Err(format!("nothing can be drawn. {reasons}"));
        }
        Ok(Self {
            title: title.chars().take(MAX_TITLE_CHARS).collect(),
            continues,
            beats,
            skipped,
        })
    }

    /// The explanation's words, as the conversation records them.
    pub fn text(&self) -> String {
        self.beats
            .iter()
            .map(|beat| beat.say.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// What the model is told: that it is being spoken, and which marks were left out.
    pub fn result(&self) -> String {
        let mut result = serde_json::json!({"accepted": true, "beats": self.beats.len()});
        if !self.skipped.is_empty() {
            result["left_out"] = self
                .skipped
                .iter()
                .take(MAX_REPORTED)
                .map(String::as_str)
                .collect::<Vec<_>>()
                .into();
        }
        result.to_string()
    }

    pub fn into_spoken(self, sketch_id: &str) -> Vec<SpokenBeat> {
        let count = self.beats.len();
        self.beats
            .into_iter()
            .enumerate()
            .map(|(index, beat)| SpokenBeat {
                sketch_id: sketch_id.to_string(),
                title: self.title.clone(),
                continues: self.continues,
                index,
                count,
                beat,
            })
            .collect()
    }
}

impl SpokenBeat {
    pub fn say(&self) -> &str {
        &self.beat.say
    }

    /// The beat's reply `reply_id` has started: its shapes are on the board from now on, and the
    /// client draws them as the reply plays.
    pub fn begin(self, reply_id: String, board: &mut Board) -> SketchBeat {
        if self.index == 0 && !self.continues {
            *board = Board::default();
        }
        board.extend(self.beat.added);
        SketchBeat {
            sketch_id: self.sketch_id,
            title: self.title,
            continues: self.continues,
            index: self.index as u32,
            count: self.count as u32,
            reply_id,
            text: self.beat.say,
            marks: self.beat.marks,
        }
    }
}

/// `text` on one line, its control characters and runs of white space as single spaces.
fn one_line(text: &str) -> String {
    text.split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
#[path = "sketch_tests.rs"]
mod tests;
