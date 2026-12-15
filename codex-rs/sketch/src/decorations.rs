//! What a part is decorated with: copies, motion, a cut and a label. One that is wrong is dropped
//! with its reason, and the part kept.

use codex_protocol::sketch_solid::SketchAxis;
use codex_protocol::sketch_solid::SketchCopies;
use codex_protocol::sketch_solid::SketchMotion;
use codex_protocol::sketch_solid::SketchNumber;
use codex_protocol::sketch_solid::SketchWay;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::marks::Real;
use crate::parts::Facts;
use crate::parts::MAX_REACH;
use crate::parts::Role;
use crate::parts::Triple;
use crate::parts::find;
use crate::parts::path;
use crate::parts::short;
use crate::parts::vector;
use crate::parts::within;

const MAX_COPIES: u32 = 72;
const MAX_MOTIONS: usize = 3;
const MAX_LABEL_CHARS: usize = 28;
const MAX_CUT: f64 = 300.0;
/// No faster than this, so nothing flickers.
const MIN_EVERY: f64 = 0.4;
const MAX_EVERY: f64 = 120.0;

#[derive(Deserialize)]
pub(crate) struct RepeatArguments {
    count: f64,
    step: Option<Triple>,
    around: Option<SketchAxis>,
    sweep: Option<f64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Way {
    Spin,
    Orbit,
    Travel,
    Bob,
    Pulse,
    Show,
}

#[derive(Deserialize)]
struct MotionArguments {
    kind: Way,
    every: Option<f64>,
    #[serde(default)]
    phase: f64,
    during: Option<[Real; 2]>,
    axis: Option<SketchAxis>,
    around: Option<String>,
    points: Option<Vec<Triple>>,
    #[serde(default)]
    curved: bool,
    #[serde(default)]
    closed: bool,
    by: Option<Triple>,
    rod: Option<f64>,
    amount: Option<f64>,
}

/// A decoration as given, or the reason it cannot be read.
pub(crate) fn read<T: DeserializeOwned>(
    value: &Option<Value>,
    name: &str,
) -> Result<Option<T>, String> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(value) => serde_json::from_value(value.clone())
            .map(Some)
            .map_err(|error| format!("{name}: {error}")),
    }
}

pub(crate) fn keep<T>(read: Result<Option<T>, String>, note: &mut impl FnMut(String)) -> Option<T> {
    read.unwrap_or_else(|reason| {
        note(reason);
        None
    })
}

pub(crate) fn copies(given: RepeatArguments, travels: bool) -> Result<SketchCopies, String> {
    let count = given.count;
    if !(2.0..=f64::from(MAX_COPIES)).contains(&count) {
        return Err(format!("repeat makes 2 to {MAX_COPIES} copies"));
    }
    let count = count.round() as u32;
    Ok(match (given.around, given.step) {
        (Some(axis), _) => SketchCopies::Around {
            count,
            axis,
            sweep: within(given.sweep.unwrap_or(360.0), "sweep", -360.0, 360.0)?,
        },
        (None, Some(step)) => SketchCopies::Row {
            count,
            step: vector(step, "step")?,
        },
        (None, None) if travels => SketchCopies::Spread { count },
        (None, None) => return Err("repeat needs step, or around".to_string()),
    })
}

/// The motions given, or none when the field is missing; an empty list stops them.
pub(crate) fn motions(
    value: &Option<Value>,
    role: Role,
    known: &Facts,
    note: &mut impl FnMut(String),
) -> Option<Vec<SketchMotion>> {
    let given = match value {
        None | Some(Value::Null) => return None,
        Some(Value::Array(list)) => list.clone(),
        Some(one) => vec![one.clone()],
    };
    if given.len() > MAX_MOTIONS {
        note(format!("a part has at most {MAX_MOTIONS} motions"));
    }
    let asked = !given.is_empty();
    let motions = given
        .into_iter()
        .take(MAX_MOTIONS)
        .filter_map(|value| keep(motion(value, known).map(Some), note))
        .collect::<Vec<_>>();
    // What is placed by its ends or painted on a ball can come and go, but not move by itself.
    let (motions, moving): (Vec<_>, Vec<_>) = motions.into_iter().partition(|motion| {
        !matches!(role, Role::Joined | Role::Patch) || motion.way == SketchWay::Show
    });
    if !moving.is_empty() {
        note("it is placed by what it joins or is on; only show does anything".to_string());
    }
    // A motion that could not be read does not stop the ones there are.
    (!asked || !motions.is_empty()).then_some(motions)
}

fn motion(value: Value, known: &Facts) -> Result<SketchMotion, String> {
    let given: MotionArguments =
        serde_json::from_value(value).map_err(|error| format!("motion: {error}"))?;
    let every = given.every.unwrap_or(6.0);
    if !(MIN_EVERY..=MAX_EVERY).contains(&every.abs()) {
        return Err(format!(
            "every {every} is not between {MIN_EVERY} and {MAX_EVERY} seconds"
        ));
    }
    let axis = given.axis.unwrap_or_default();
    let during = given
        .during
        .map(|[Real(from), Real(to)]| span(from, to, "during", 1.0))
        .transpose()?;
    let way = match given.kind {
        Way::Spin => SketchWay::Spin { axis },
        Way::Orbit => {
            if let Some(around) = &given.around
                && matches!(find(around, known)?.role, Role::Joined | Role::Patch)
            {
                return Err(format!("{} has no middle to orbit", short(around)));
            }
            SketchWay::Orbit {
                around: given.around,
                axis,
            }
        }
        Way::Travel => SketchWay::Travel {
            points: path(given.points.as_deref())?,
            curved: given.curved,
            closed: given.closed,
        },
        Way::Bob => {
            let by = vector(given.by.ok_or("bob needs by")?, "by")?;
            let way = by
                .iter()
                .map(|side| f64::from(side.get()).powi(2))
                .sum::<f64>()
                .sqrt();
            // A crank half the way long only turns round with a rod longer than itself.
            let rod = given
                .rod
                .map(|rod| within(rod, "rod", way * 0.55, MAX_REACH))
                .transpose()?;
            SketchWay::Bob { by, rod }
        }
        Way::Pulse => SketchWay::Pulse {
            amount: within(given.amount.unwrap_or(0.12), "amount", 0.0, 0.5)?,
        },
        Way::Show => {
            during.ok_or("show needs during")?;
            SketchWay::Show
        }
    };
    Ok(SketchMotion {
        every: within(every, "every", -MAX_EVERY, MAX_EVERY)?,
        phase: within(given.phase, "phase", -1.0, 1.0)?,
        during,
        way,
    })
}

/// From one value to a later one, both from 0 to `limit`.
pub(crate) fn span(
    from: f64,
    to: f64,
    name: &str,
    limit: f64,
) -> Result<[SketchNumber; 2], String> {
    if from >= to {
        return Err(format!("{name} goes from {from} to {to}, not onward"));
    }
    Ok([
        within(from, name, 0.0, limit)?,
        within(to, name, 0.0, limit)?,
    ])
}

pub(crate) fn cut(
    value: &Option<Value>,
    role: Role,
    note: &mut impl FnMut(String),
) -> Option<SketchNumber> {
    let cut: f64 = keep(read(value, "cut"), note)?;
    match role {
        Role::Ball | Role::Round => keep(within(cut, "cut", 0.0, MAX_CUT).map(Some), note),
        Role::Group | Role::Plain | Role::Joined | Role::Patch => {
            if cut != 0.0 {
                note(
                    "only box, ball, cylinder, cone, tube, ring, capsule and turned can be cut"
                        .to_string(),
                );
            }
            None
        }
    }
}

pub(crate) fn label(
    value: &Option<Value>,
    role: Role,
    note: &mut impl FnMut(String),
) -> Option<String> {
    let label: String = keep(read(value, "label"), note)?;
    let label = crate::one_line(&label);
    let chars = label.chars().count();
    if chars > MAX_LABEL_CHARS {
        note(format!(
            "label has {chars} characters, over {MAX_LABEL_CHARS}"
        ));
        return None;
    }
    if role == Role::Patch && !label.is_empty() {
        note("a patch has no label; label its ball".to_string());
        return None;
    }
    Some(label)
}
