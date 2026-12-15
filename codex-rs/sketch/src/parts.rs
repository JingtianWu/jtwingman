//! One part of a 3D model at a time: the model's flat form checked and resolved. What makes the
//! part is required to be right; a wrong decoration is dropped with its reason and the part kept.

use std::collections::BTreeMap;

use codex_protocol::sketch_solid::SketchAxis;
use codex_protocol::sketch_solid::SketchCopies;
use codex_protocol::sketch_solid::SketchEnd;
use codex_protocol::sketch_solid::SketchForm;
use codex_protocol::sketch_solid::SketchNumber;
use codex_protocol::sketch_solid::SketchPart;
use codex_protocol::sketch_solid::SketchPartEdit;
use codex_protocol::sketch_solid::SketchVector;
use codex_protocol::sketch_solid::SketchWay;
use serde::Deserialize;
use serde_json::Value;

use crate::decorations::copies;
use crate::decorations::cut;
use crate::decorations::keep;
use crate::decorations::label;
use crate::decorations::motions;
use crate::decorations::read;
use crate::marks::MAX_ID_CHARS;
use crate::marks::Real;

/// The farthest a place or a side reaches, in the model's own units.
pub(crate) const MAX_REACH: f64 = 1000.0;
const MIN_SIDE: f64 = 0.005;
const MAX_POINTS: usize = 24;
const MAX_OUTLINE: usize = 40;
const MAX_DEPTH: usize = 4;

/// What later parts and beats need to know of a part on the board.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Fact {
    pub parent: Option<String>,
    pub role: Role,
    /// How many of it are drawn, the copies of its groups included.
    pub copies: u32,
    pub triangles: u32,
    pub depth: usize,
    pub labelled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    Group,
    Ball,
    /// A solid that can be cut open.
    Round,
    /// A solid that cannot.
    Plain,
    /// Placed by its ends.
    Joined,
    Patch,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum Solid {
    Group,
    Box,
    Ball,
    Cylinder,
    Cone,
    Tube,
    Ring,
    Capsule,
    Pipe,
    Arrow,
    Plate,
    Turned,
    Patch,
}

/// Three numbers; a place without its last one is at 0 there.
#[derive(Deserialize, Clone, Copy, PartialEq)]
#[serde(try_from = "Vec<Real>")]
pub(crate) struct Triple([f64; 3]);

impl TryFrom<Vec<Real>> for Triple {
    type Error = String;

    fn try_from(given: Vec<Real>) -> Result<Self, String> {
        match given[..] {
            [Real(x), Real(y)] => Ok(Self([x, y, 0.0])),
            [Real(x), Real(y), Real(z)] => Ok(Self([x, y, z])),
            _ => Err(format!("{} numbers where [x, y, z] goes", given.len())),
        }
    }
}

#[derive(Deserialize, Clone, Copy)]
#[serde(untagged)]
enum Size {
    Every(Real),
    Sides(Triple),
}

#[derive(Deserialize)]
#[serde(untagged)]
enum End {
    Id(String),
    Point(Triple),
}

#[derive(Deserialize)]
pub(crate) struct PartArguments {
    pub id: Option<String>,
    solid: Option<Solid>,
    #[serde(rename = "in")]
    group: Option<String>,
    at: Option<Triple>,
    turn: Option<Triple>,
    size: Option<Size>,
    hollow: Option<f64>,
    top: Option<f64>,
    points: Option<Vec<Triple>>,
    #[serde(default)]
    curved: bool,
    #[serde(default)]
    closed: bool,
    from: Option<End>,
    to: Option<End>,
    thick: Option<f64>,
    sag: Option<f64>,
    outline: Option<Vec<[f64; 2]>>,
    profile: Option<Vec<[f64; 2]>>,
    on: Option<String>,
    scale: Option<f64>,
    axis: Option<Value>,
    material: Option<Value>,
    tint: Option<Value>,
    repeat: Option<Value>,
    motion: Option<Value>,
    cut: Option<Value>,
    label: Option<Value>,
}

pub(crate) type Facts = BTreeMap<String, Fact>;

impl PartArguments {
    /// A new part, what is known of it from now on, and what was dropped from it.
    pub(crate) fn build(
        self,
        id: String,
        known: &Facts,
    ) -> Result<(SketchPart, Fact, Vec<String>), String> {
        let solid = self.solid.ok_or_else(|| {
            format!(
                "there is no part {} to change, and no solid to make it",
                short(&id)
            )
        })?;
        let parent = match &self.group {
            None => None,
            Some(group) => Some((group.clone(), find(group, known)?)),
        };
        if let Some((group, fact)) = &parent
            && fact.role != Role::Group
        {
            return Err(format!("{} is not a group", short(group)));
        }
        let depth = parent.as_ref().map_or(0, |(_, fact)| fact.depth + 1);
        if depth > MAX_DEPTH {
            return Err(format!("groups nest at most {MAX_DEPTH} deep"));
        }
        let (form, role, triangles) = self.form(solid, known)?;
        let mut dropped = Vec::new();
        let mut note = |reason: String| dropped.push(reason);
        let usual = if matches!(solid, Solid::Plate) {
            SketchAxis::Z
        } else {
            SketchAxis::Y
        };
        let axis = keep(read(&self.axis, "axis"), &mut note).unwrap_or(usual);
        let placed = !matches!(role, Role::Joined | Role::Patch);
        if !placed && (self.at.is_some() || self.turn.is_some() || self.repeat.is_some()) {
            note(
                "it is placed by what it joins or is on; at, turn and repeat do nothing"
                    .to_string(),
            );
        }
        let at = match self.at {
            Some(at) if placed => vector(at, "at")?,
            _ => Default::default(),
        };
        let turn = match self.turn {
            Some(turn) if placed => vector(turn, "turn")?,
            _ => Default::default(),
        };
        let motions = motions(&self.motion, role, known, &mut note).unwrap_or_default();
        let travels = motions
            .iter()
            .any(|motion| matches!(motion.way, SketchWay::Travel { .. }));
        let copies = if placed {
            keep(read(&self.repeat, "repeat"), &mut note)
                .and_then(|given| keep(copies(given, travels).map(Some), &mut note))
        } else {
            None
        };
        let part = SketchPart {
            id,
            parent: self.group,
            form,
            axis,
            at,
            turn,
            material: keep(read(&self.material, "material"), &mut note).unwrap_or_default(),
            tint: keep(read(&self.tint, "tint"), &mut note),
            motions,
            cut: cut(&self.cut, role, &mut note).unwrap_or_default(),
            label: label(&self.label, role, &mut note).filter(|label| !label.is_empty()),
            copies,
        };
        let count = match part.copies {
            Some(
                SketchCopies::Row { count, .. }
                | SketchCopies::Around { count, .. }
                | SketchCopies::Spread { count },
            ) => count,
            None => 1,
        };
        let fact = Fact {
            parent: part.parent.clone(),
            role,
            copies: count.saturating_mul(parent.map_or(1, |(_, fact)| fact.copies)),
            triangles,
            depth,
            labelled: part.label.is_some(),
        };
        Ok((part, fact, dropped))
    }

    /// A change to the part `fact` tells of.
    pub(crate) fn edit(
        self,
        id: String,
        fact: &Fact,
        known: &Facts,
    ) -> Result<(SketchPartEdit, Vec<String>), String> {
        let mut dropped = Vec::new();
        let mut note = |reason: String| dropped.push(reason);
        let placed = !matches!(fact.role, Role::Joined | Role::Patch);
        let edit = SketchPartEdit {
            at: self
                .at
                .filter(|_| placed)
                .map(|at| vector(at, "at"))
                .transpose()?,
            turn: self
                .turn
                .filter(|_| placed)
                .map(|turn| vector(turn, "turn"))
                .transpose()?,
            scale: self
                .scale
                .filter(|_| placed)
                .map(|scale| within(scale, "scale", 0.05, 20.0))
                .transpose()?,
            material: keep(read(&self.material, "material"), &mut note),
            tint: keep(read(&self.tint, "tint"), &mut note),
            motions: motions(&self.motion, fact.role, known, &mut note),
            cut: cut(&self.cut, fact.role, &mut note),
            label: label(&self.label, fact.role, &mut note),
            id,
        };
        let unchanged = SketchPartEdit {
            id: edit.id.clone(),
            ..Default::default()
        };
        if edit == unchanged {
            let reasons = dropped.join("; ");
            return Err(format!(
                "{} is already there, and nothing about it changes. {reasons}",
                short(&edit.id)
            ));
        }
        Ok((edit, dropped))
    }

    fn form(&self, solid: Solid, known: &Facts) -> Result<(SketchForm, Role, u32), String> {
        let hollow = |usual: f64| within(self.hollow.unwrap_or(usual), "hollow", 0.0, 0.98);
        let curved = self.curved;
        Ok(match solid {
            Solid::Group => (SketchForm::Group, Role::Group, 0),
            Solid::Box => {
                let (size, hollow) = (self.size()?, hollow(0.0)?);
                (SketchForm::Box { size, hollow }, Role::Round, 40)
            }
            Solid::Ball => {
                let (size, hollow) = (self.size()?, hollow(0.0)?);
                (SketchForm::Ball { size, hollow }, Role::Ball, 6400)
            }
            Solid::Cylinder => {
                let (size, hollow) = (self.size()?, hollow(0.0)?);
                (SketchForm::Cylinder { size, hollow }, Role::Round, 700)
            }
            Solid::Cone => {
                let top = within(self.top.unwrap_or_default(), "top", 0.0, 1.0)?;
                let (size, hollow) = (self.size()?, hollow(0.0)?);
                (SketchForm::Cone { size, top, hollow }, Role::Round, 700)
            }
            Solid::Tube => {
                let size = self.size()?;
                let hollow = within(self.hollow.unwrap_or(0.8), "hollow", 0.05, 0.98)?;
                (SketchForm::Tube { size, hollow }, Role::Round, 500)
            }
            Solid::Ring => (SketchForm::Ring { size: self.size()? }, Role::Round, 2300),
            Solid::Capsule => {
                let (size, hollow) = (self.size()?, hollow(0.0)?);
                (SketchForm::Capsule { size, hollow }, Role::Round, 5800)
            }
            Solid::Pipe if self.points.is_none() => {
                let (from, to) = self.ends(known)?;
                let thick = self.thick()?;
                if let Some(sag) = self.sag.filter(|sag| *sag != 0.0) {
                    let (SketchEnd::Point(from), SketchEnd::Point(to)) = (&from, &to) else {
                        return Err("sag needs from and to as points".to_string());
                    };
                    let points = hanging(*from, *to, sag)?;
                    let form = SketchForm::Pipe {
                        points,
                        thick,
                        curved: true,
                        closed: false,
                    };
                    return Ok((form, Role::Plain, 4400));
                }
                (SketchForm::Rod { from, to, thick }, Role::Joined, 110)
            }
            Solid::Pipe => {
                let points = path(self.points.as_deref())?;
                let (thick, closed) = (self.thick()?, self.closed);
                let form = SketchForm::Pipe {
                    points,
                    thick,
                    curved,
                    closed,
                };
                (form, Role::Plain, 4400)
            }
            Solid::Arrow => {
                let (from, to) = self.ends(known)?;
                let thick = self.thick()?;
                (SketchForm::Arrow { from, to, thick }, Role::Joined, 210)
            }
            Solid::Plate => {
                let outline = outline(self.outline.as_deref(), "outline", 3, MAX_REACH)?;
                let thick = self.thick()?;
                let form = SketchForm::Plate {
                    outline,
                    thick,
                    curved,
                };
                (form, Role::Plain, 500)
            }
            Solid::Turned => {
                let profile = outline(self.profile.as_deref(), "profile", 2, MAX_REACH)?;
                if profile.iter().any(|[radius, _]| radius.get() < 0.0) {
                    return Err("a profile's radius is below 0".to_string());
                }
                if profile
                    .iter()
                    .all(|[radius, _]| f64::from(radius.get()) < MIN_SIDE)
                {
                    return Err("a profile needs a radius above 0".to_string());
                }
                let form = SketchForm::Turned {
                    profile,
                    curved,
                    hollow: hollow(0.0)?,
                };
                (form, Role::Round, 22_000)
            }
            Solid::Patch => {
                let on = self.on.as_ref().ok_or("a patch needs on")?;
                if find(on, known)?.role != Role::Ball {
                    return Err("a patch goes on a ball".to_string());
                }
                let outline = outline(self.outline.as_deref(), "outline", 3, /*limit*/ 360.0)?;
                (
                    SketchForm::Patch {
                        on: on.clone(),
                        outline,
                    },
                    Role::Patch,
                    0,
                )
            }
        })
    }

    fn size(&self) -> Result<SketchVector, String> {
        let sides = match self.size.ok_or("size is missing")? {
            Size::Every(Real(side)) => [side; 3],
            Size::Sides(Triple(sides)) => sides,
        };
        let [w, h, d] = sides.map(|side| within(side, "size", MIN_SIDE, MAX_REACH));
        Ok([w?, h?, d?])
    }

    fn thick(&self) -> Result<SketchNumber, String> {
        within(
            self.thick.ok_or("thick is missing")?,
            "thick",
            MIN_SIDE,
            MAX_REACH,
        )
    }

    fn ends(&self, known: &Facts) -> Result<(SketchEnd, SketchEnd), String> {
        let end = |end: &Option<End>, name: &str| match end {
            None => Err(format!("{name} is missing")),
            Some(End::Point(at)) => Ok(SketchEnd::Point(vector(*at, name)?)),
            Some(End::Id(id)) => match find(id, known)?.role {
                Role::Joined | Role::Patch => Err(format!("{} has no middle to join", short(id))),
                Role::Group | Role::Ball | Role::Round | Role::Plain => {
                    Ok(SketchEnd::Part(id.clone()))
                }
            },
        };
        let (from, to) = (end(&self.from, "from")?, end(&self.to, "to")?);
        if from == to {
            return Err("from and to are the same".to_string());
        }
        Ok((from, to))
    }
}

/// `id` as a reason quotes it.
pub(crate) fn short(id: &str) -> String {
    format!("{:?}", id.chars().take(MAX_ID_CHARS).collect::<String>())
}

pub(crate) fn find<'a>(id: &str, known: &'a Facts) -> Result<&'a Fact, String> {
    known
        .get(id)
        .ok_or_else(|| format!("no part {} comes before it", short(id)))
}

pub(crate) fn within(value: f64, name: &str, low: f64, high: f64) -> Result<SketchNumber, String> {
    SketchNumber::new(value)
        .filter(|_| (low..=high).contains(&value))
        .ok_or_else(|| format!("{name} {value} is not between {low} and {high}"))
}

pub(crate) fn vector(Triple(values): Triple, name: &str) -> Result<SketchVector, String> {
    let [x, y, z] = values.map(|value| within(value, name, -MAX_REACH, MAX_REACH));
    Ok([x?, y?, z?])
}

pub(crate) fn path(points: Option<&[Triple]>) -> Result<Vec<SketchVector>, String> {
    let points = points.ok_or("points are missing")?;
    if !(2..=MAX_POINTS).contains(&points.len()) {
        return Err(format!("a path takes 2 to {MAX_POINTS} points"));
    }
    if points.windows(2).all(|pair| pair[0] == pair[1]) {
        return Err("a path's points are all the same".to_string());
    }
    points
        .iter()
        .map(|point| vector(*point, "points"))
        .collect()
}

/// A line hanging between two points, `sag` below halfway between them.
fn hanging(from: SketchVector, to: SketchVector, sag: f64) -> Result<Vec<SketchVector>, String> {
    const STEPS: u32 = 10;
    let (from, to) = (
        from.map(|value| f64::from(value.get())),
        to.map(|value| f64::from(value.get())),
    );
    (0..=STEPS)
        .map(|step| {
            let share = f64::from(step) / f64::from(STEPS);
            let mut at = [0, 1, 2].map(|side| from[side] + (to[side] - from[side]) * share);
            at[1] -= sag * 4.0 * share * (1.0 - share);
            vector(Triple(at), "sag")
        })
        .collect()
}

fn outline(
    points: Option<&[[f64; 2]]>,
    name: &str,
    fewest: usize,
    limit: f64,
) -> Result<Vec<[SketchNumber; 2]>, String> {
    let points = points.ok_or_else(|| format!("{name} is missing"))?;
    // A closed outline may repeat its first point.
    let points = match points {
        [first, middle @ .., last] if first == last && middle.len() + 1 >= fewest => {
            &points[..points.len() - 1]
        }
        _ => points,
    };
    if !(fewest..=MAX_OUTLINE).contains(&points.len()) {
        return Err(format!("{name} takes {fewest} to {MAX_OUTLINE} points"));
    }
    points
        .iter()
        .map(|[x, y]| {
            Ok([
                within(*x, name, -limit, limit)?,
                within(*y, name, -limit, limit)?,
            ])
        })
        .collect()
}
