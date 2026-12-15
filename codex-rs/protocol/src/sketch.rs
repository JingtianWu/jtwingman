//! What JT draws while it explains something aloud: one beat for each spoken sentence, with its
//! drawings resolved to places on a board of fixed units. Every value here is checked data; a
//! client chooses colours, line widths and motion itself.

use schemars::JsonSchema;
use serde::Deserialize;
use serde::Serialize;
use ts_rs::TS;

use crate::sketch_solid::SketchNumber;
use crate::sketch_solid::SketchPart;
use crate::sketch_solid::SketchPartEdit;
use crate::sketch_solid::SketchView;

/// The board's width, in the units marks use, from its left edge.
pub const SKETCH_BOARD_WIDTH: i32 = 1600;
/// The board's height, from its top edge.
pub const SKETCH_BOARD_HEIGHT: i32 = 1000;

/// One sentence of an explanation and what is drawn while it plays.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub struct SketchBeat {
    pub sketch_id: String,
    pub title: String,
    /// The sketch adds to the drawing already shown, instead of replacing it.
    pub continues: bool,
    /// The beat's place in its sketch, from 0.
    pub index: u32,
    /// How many beats the sketch has.
    pub count: u32,
    /// The voice reply that speaks the sentence; its playback times the drawing.
    pub reply_id: String,
    pub text: String,
    pub marks: Vec<SketchMark>,
}

/// One drawing of a beat.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq, JsonSchema, TS)]
pub struct SketchMark {
    pub tone: SketchTone,
    /// Drawn heavier, for what matters most.
    pub bold: bool,
    pub dashed: bool,
    #[serde(flatten)]
    #[ts(flatten)]
    pub shape: SketchShape,
}

/// What a mark means, which its colour shows.
#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub enum SketchTone {
    #[default]
    Main,
    Strong,
    Quiet,
    Good,
    Bad,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(tag = "shape", rename_all = "camelCase")]
#[ts(tag = "shape", rename_all = "camelCase")]
pub enum SketchShape {
    /// A box with cut corners.
    Block {
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        text: Option<String>,
        filled: bool,
    },
    /// An ellipse inside its box.
    Orb {
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        text: Option<String>,
        filled: bool,
    },
    /// A line through points.
    Trace {
        points: Vec<SketchPoint>,
        curved: bool,
        closed: bool,
        filled: bool,
        arrow: bool,
        /// A bright ball goes along it, again and again, once it is drawn.
        #[serde(default)]
        moving: bool,
    },
    /// An arrow, bowed sideways by `bend`.
    Link {
        from: SketchPoint,
        to: SketchPoint,
        bend: i32,
        text: Option<String>,
    },
    /// Words on their own, centred vertically on `y`.
    Note {
        x: i32,
        y: i32,
        text: String,
        size: SketchTextSize,
        align: SketchAlign,
    },
    /// Attention drawn to an area.
    Focus {
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        style: SketchFocus,
    },
    /// A row of equal cells.
    Cells {
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        values: Vec<String>,
    },
    /// A 3D model, seen inside its box.
    Model {
        id: String,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parts: Vec<SketchPart>,
        view: SketchView,
        /// The seconds of its movement that pass while the sentence is spoken, from one to the
        /// other; none lets it go on at its own pace.
        play: Option<[SketchNumber; 2]>,
    },
    /// A change to a model on the board.
    Change {
        target: String,
        parts: Vec<SketchPart>,
        edits: Vec<SketchPartEdit>,
        remove: Vec<String>,
        /// The parts that stand out from now on; none when that stays as it was.
        highlight: Option<Vec<String>>,
        view: Option<SketchView>,
        /// As a model's own; a change without it lets the movement go on.
        play: Option<[SketchNumber; 2]>,
    },
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq, JsonSchema, TS)]
pub struct SketchPoint {
    pub x: i32,
    pub y: i32,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub enum SketchTextSize {
    Small,
    #[default]
    Medium,
    Large,
    /// For the one number or word that matters most.
    Huge,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub enum SketchAlign {
    #[default]
    Start,
    Middle,
    End,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub enum SketchFocus {
    /// Corner brackets around the area.
    #[default]
    Brackets,
    Underline,
    Shade,
}
