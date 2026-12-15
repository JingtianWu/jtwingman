//! 3D models in a sketch: solid parts as checked data, in a model's own units with x to the right,
//! y up and z toward the viewer. A client builds, lights and moves them itself.

use schemars::JsonSchema;
use serde::Deserialize;
use serde::Serialize;
use ts_rs::TS;

/// A finite number. JSON has no other kind, and the checks before this type refuse the rest.
#[derive(
    Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, PartialOrd, JsonSchema, TS,
)]
#[serde(try_from = "serde_json::Number")]
#[ts(type = "number")]
pub struct SketchNumber(f32);

impl Eq for SketchNumber {}

/// Read as a JSON number, because serde_json's exact numbers reach a tagged or flattened type in a
/// form that only its own number type reads.
impl TryFrom<serde_json::Number> for SketchNumber {
    type Error = String;

    fn try_from(number: serde_json::Number) -> Result<Self, String> {
        number
            .as_f64()
            .and_then(Self::new)
            .ok_or_else(|| format!("{number} is out of range"))
    }
}

impl SketchNumber {
    /// `value` to the nearest thousandth, or nothing when it is not finite.
    pub fn new(value: f64) -> Option<Self> {
        let value = ((value * 1000.0).round() / 1000.0) as f32;
        // Adding zero turns -0 into 0.
        value.is_finite().then_some(Self(value + 0.0))
    }

    pub fn get(self) -> f32 {
        self.0
    }
}

/// Across, up and toward the viewer.
pub type SketchVector = [SketchNumber; 3];

/// One part of a model.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq, JsonSchema, TS)]
pub struct SketchPart {
    pub id: String,
    /// The group the part is in, whose origin its place is measured from.
    pub parent: Option<String>,
    #[serde(flatten)]
    #[ts(flatten)]
    pub form: SketchForm,
    /// The way its length, or a plate's thickness, points.
    pub axis: SketchAxis,
    pub at: SketchVector,
    /// Degrees about x, then y, then z.
    pub turn: SketchVector,
    pub material: SketchMaterial,
    pub tint: Option<SketchTint>,
    pub copies: Option<SketchCopies>,
    pub motions: Vec<SketchMotion>,
    /// Degrees taken out of the side toward the viewer.
    pub cut: SketchNumber,
    pub label: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(tag = "solid", rename_all = "camelCase")]
#[ts(tag = "solid", rename_all = "camelCase")]
pub enum SketchForm {
    /// Nothing of its own: it places, copies and moves the parts in it.
    Group,
    Box {
        size: SketchVector,
        hollow: SketchNumber,
    },
    Ball {
        size: SketchVector,
        hollow: SketchNumber,
    },
    Cylinder {
        size: SketchVector,
        hollow: SketchNumber,
    },
    /// `top` is the far end's width as a share of the near end's.
    Cone {
        size: SketchVector,
        top: SketchNumber,
        hollow: SketchNumber,
    },
    /// Open at both ends; `hollow` is the hole's share of its width.
    Tube {
        size: SketchVector,
        hollow: SketchNumber,
    },
    Ring {
        size: SketchVector,
    },
    Capsule {
        size: SketchVector,
        hollow: SketchNumber,
    },
    /// A round pipe along points.
    Pipe {
        points: Vec<SketchVector>,
        thick: SketchNumber,
        curved: bool,
        closed: bool,
    },
    /// A straight pipe whose ends stay joined to parts.
    Rod {
        from: SketchEnd,
        to: SketchEnd,
        thick: SketchNumber,
    },
    Arrow {
        from: SketchEnd,
        to: SketchEnd,
        thick: SketchNumber,
    },
    /// A flat outline given thickness.
    Plate {
        outline: Vec<[SketchNumber; 2]>,
        thick: SketchNumber,
        curved: bool,
    },
    /// A profile of distances from the axis and heights along it, turned about the axis.
    Turned {
        profile: Vec<[SketchNumber; 2]>,
        curved: bool,
        hollow: SketchNumber,
    },
    /// An area painted on a ball, in degrees east and north of its front.
    Patch {
        on: String,
        outline: Vec<[SketchNumber; 2]>,
    },
}

/// A part, which the end follows, or a point.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(untagged)]
#[ts(untagged)]
pub enum SketchEnd {
    Part(String),
    Point(SketchVector),
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq, JsonSchema, TS)]
pub enum SketchAxis {
    #[serde(rename = "x")]
    #[ts(rename = "x")]
    X,
    #[default]
    #[serde(rename = "y")]
    #[ts(rename = "y")]
    Y,
    #[serde(rename = "z")]
    #[ts(rename = "z")]
    Z,
    #[serde(rename = "-x")]
    #[ts(rename = "-x")]
    MinusX,
    #[serde(rename = "-y")]
    #[ts(rename = "-y")]
    MinusY,
    #[serde(rename = "-z")]
    #[ts(rename = "-z")]
    MinusZ,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub enum SketchMaterial {
    /// JT's own: a near-black body with gold edges.
    #[default]
    Dark,
    Metal,
    Gold,
    Shiny,
    Matte,
    Glass,
    Glow,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub enum SketchTint {
    Gold,
    White,
    Gray,
    Black,
    Red,
    Orange,
    Yellow,
    Green,
    Teal,
    Blue,
    Purple,
    Pink,
    Brown,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(tag = "layout", rename_all = "camelCase")]
#[ts(tag = "layout", rename_all = "camelCase")]
pub enum SketchCopies {
    Row {
        count: u32,
        step: SketchVector,
    },
    /// About an axis through the origin of the part's group, over `sweep` degrees.
    Around {
        count: u32,
        axis: SketchAxis,
        sweep: SketchNumber,
    },
    /// Evenly along the path the part travels.
    Spread {
        count: u32,
    },
}

/// Movement that goes on while the model shows.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq, JsonSchema, TS)]
pub struct SketchMotion {
    /// The seconds one round takes; below zero it runs backward.
    pub every: SketchNumber,
    /// Where in its round it starts, from 0 to 1.
    pub phase: SketchNumber,
    /// The share of its round it happens in, from 0 to 1; for the rest of it the part waits.
    pub during: Option<[SketchNumber; 2]>,
    #[serde(flatten)]
    #[ts(flatten)]
    pub way: SketchWay,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(tag = "motion", rename_all = "camelCase")]
#[ts(tag = "motion", rename_all = "camelCase")]
pub enum SketchWay {
    Spin {
        axis: SketchAxis,
    },
    /// Around a part, or around the origin of its own group.
    Orbit {
        around: Option<String>,
        axis: SketchAxis,
    },
    Travel {
        points: Vec<SketchVector>,
        curved: bool,
        closed: bool,
    },
    /// To `by` from its place and back. With `rod`, as a crank drives it through a rod that long.
    Bob {
        by: SketchVector,
        rod: Option<SketchNumber>,
    },
    /// Grows and shrinks by `amount` of its size.
    Pulse {
        amount: SketchNumber,
    },
    /// Seen only `during` its share of the round.
    Show,
}

/// Where a model is seen from, in degrees: `turn` around it, `tilt` from level to above.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq, JsonSchema, TS)]
pub struct SketchView {
    pub turn: SketchNumber,
    pub tilt: SketchNumber,
    pub zoom: SketchNumber,
    /// The part in the middle, or the whole model.
    pub look: Option<String>,
    /// The side sunlight comes from, or even light.
    pub light: Option<SketchAxis>,
}

/// What a later beat changes about a part; what is missing stays as it was.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq, JsonSchema, TS)]
pub struct SketchPartEdit {
    pub id: String,
    pub at: Option<SketchVector>,
    pub turn: Option<SketchVector>,
    pub scale: Option<SketchNumber>,
    pub material: Option<SketchMaterial>,
    pub tint: Option<SketchTint>,
    pub motions: Option<Vec<SketchMotion>>,
    pub cut: Option<SketchNumber>,
    /// Empty takes the label away.
    pub label: Option<String>,
}
