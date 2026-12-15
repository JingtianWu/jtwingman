//! The 3D models on the board: placing one, and changing it in later beats, within limits on
//! everything a client has to build.

use std::collections::BTreeMap;

use codex_protocol::sketch::SKETCH_BOARD_HEIGHT;
use codex_protocol::sketch::SKETCH_BOARD_WIDTH;
use codex_protocol::sketch::SketchMark;
use codex_protocol::sketch::SketchShape;
use codex_protocol::sketch::SketchTone;
use codex_protocol::sketch_solid::SketchAxis;
use codex_protocol::sketch_solid::SketchNumber;
use codex_protocol::sketch_solid::SketchPart;
use codex_protocol::sketch_solid::SketchPartEdit;
use codex_protocol::sketch_solid::SketchView;
use serde::Deserialize;
use serde_json::Value;

use crate::decorations::span;
use crate::marks::MAX_ID_CHARS;
use crate::marks::Place;
use crate::marks::Real;
use crate::parts;
use crate::parts::Fact;
use crate::parts::PartArguments;
use crate::parts::Role;
use crate::parts::short;
use crate::parts::within;

/// The most models on the board at once.
pub(crate) const MAX_MODELS: usize = 2;
/// The most parts of one model, over all its beats.
pub(crate) const MAX_PARTS: usize = 64;
/// The most bodies of one model, copies included.
pub(crate) const MAX_BODIES: u32 = 320;
/// The most triangles of one model, copies included.
pub(crate) const MAX_TRIANGLES: u32 = 400_000;
/// Labels beyond these would leave no room for the model.
pub(crate) const MAX_LABELS: usize = 8;
/// Balls with areas painted on them, each of which is a picture of its own.
const MAX_PAINTED: usize = 3;
/// The latest second of movement a sentence plays.
const MAX_PLAY: f64 = 600.0;
/// The smallest box a model is seen in.
const MIN_BOX: i32 = 200;

/// A model on the board, as later beats may change it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Model {
    parts: BTreeMap<String, Fact>,
    painted: Vec<String>,
    view: SketchView,
}

/// A mark that places or changes a model.
pub(crate) struct Resolved {
    pub mark: SketchMark,
    pub id: String,
    /// Where the model is, when the mark places it.
    pub place: Option<Place>,
    pub model: Model,
    /// Parts left out, and what was dropped from parts that were kept.
    pub dropped: Vec<String>,
}

#[derive(Deserialize)]
struct Placing {
    id: String,
    x: Option<f64>,
    y: Option<f64>,
    w: Option<f64>,
    h: Option<f64>,
    parts: Vec<Value>,
    view: Option<Value>,
    play: Option<[Real; 2]>,
}

#[derive(Deserialize)]
struct Changing {
    target: String,
    #[serde(default)]
    parts: Vec<Value>,
    #[serde(default)]
    remove: Vec<String>,
    highlight: Option<Vec<String>>,
    view: Option<Value>,
    play: Option<[Real; 2]>,
}

#[derive(Deserialize)]
struct ViewArguments {
    turn: Option<f64>,
    tilt: Option<f64>,
    zoom: Option<f64>,
    look: Option<String>,
    light: Option<SketchAxis>,
}

/// Whether a mark is about a model; the rest are drawn flat.
pub(crate) fn is_about_model(mark: &Value) -> bool {
    matches!(mark["kind"].as_str(), Some("model" | "change"))
}

pub(crate) fn resolve(mark: Value, known: &BTreeMap<String, Model>) -> Result<Resolved, String> {
    if mark["kind"] == "model" {
        place(mark, known)
    } else {
        change(mark, known)
    }
}

fn place(mark: Value, known: &BTreeMap<String, Model>) -> Result<Resolved, String> {
    let given: Placing = serde_json::from_value(mark).map_err(|error| error.to_string())?;
    let id = given.id;
    if id.is_empty() || id.chars().count() > MAX_ID_CHARS {
        return Err(format!("an id has 1 to {MAX_ID_CHARS} characters"));
    }
    if known.contains_key(&id) {
        return Err(format!(
            "{} is already on the board; change it instead",
            short(&id)
        ));
    }
    if known.len() >= MAX_MODELS {
        return Err(format!("the board holds at most {MAX_MODELS} models"));
    }
    let place = Place::boxed(
        [
            given.x.or(Some(40.0)),
            given.y.or(Some(15.0)),
            given.w.or(Some(f64::from(SKETCH_BOARD_WIDTH) - 80.0)),
            given.h.or(Some(f64::from(SKETCH_BOARD_HEIGHT) - 30.0)),
        ],
        MIN_BOX,
    )?;
    let mut model = Model {
        parts: BTreeMap::new(),
        painted: Vec::new(),
        view: usual_view(),
    };
    let mut dropped = Vec::new();
    let (parts, _) = model.take(given.parts, &mut dropped);
    if !model
        .parts
        .values()
        .any(|fact| fact.copies > 0 && fact.triangles > 0)
    {
        return Err(format!(
            "the model has no part that can be drawn. {}",
            dropped.join("; ")
        ));
    }
    if let Some(view) = given.view {
        model.look(view, &mut dropped);
    }
    let play = played(given.play, &mut dropped);
    let [x, y, w, h] = place.sides();
    let shape = SketchShape::Model {
        id: id.clone(),
        x,
        y,
        w,
        h,
        parts,
        view: model.view.clone(),
        play,
    };
    Ok(Resolved {
        mark: plain(shape),
        id,
        place: Some(place),
        model,
        dropped,
    })
}

fn change(mark: Value, known: &BTreeMap<String, Model>) -> Result<Resolved, String> {
    let given: Changing = serde_json::from_value(mark).map_err(|error| error.to_string())?;
    let mut model = known
        .get(&given.target)
        .cloned()
        .ok_or_else(|| format!("no model {} is on the board", short(&given.target)))?;
    let mut dropped = Vec::new();
    let mut remove = Vec::new();
    for id in given.remove {
        if model.parts.contains_key(&id) {
            model.remove(&id);
            remove.push(id);
        } else {
            dropped.push(format!("remove: there is no part {}", short(&id)));
        }
    }
    let (parts, edits) = model.take(given.parts, &mut dropped);
    let highlight = given.highlight.map(|ids| {
        let asked = !ids.is_empty();
        let (found, missing): (Vec<_>, Vec<_>) =
            ids.into_iter().partition(|id| model.parts.contains_key(id));
        for id in &missing {
            dropped.push(format!("highlight: there is no part {}", short(id)));
        }
        (asked, found)
    });
    // Asking only for parts that are not there leaves the highlight as it was.
    let highlight = highlight
        .filter(|(asked, found)| !asked || !found.is_empty())
        .map(|(_, found)| found);
    let view = given
        .view
        .filter(|view| model.look(view.clone(), &mut dropped))
        .map(|_| model.view.clone());
    let play = played(given.play, &mut dropped);
    if parts.is_empty()
        && edits.is_empty()
        && remove.is_empty()
        && highlight.is_none()
        && view.is_none()
        && play.is_none()
    {
        return Err(format!("nothing changes. {}", dropped.join("; ")));
    }
    let shape = SketchShape::Change {
        target: given.target.clone(),
        parts,
        edits,
        remove,
        highlight,
        view,
        play,
    };
    Ok(Resolved {
        mark: plain(shape),
        id: given.target,
        place: None,
        model,
        dropped,
    })
}

/// The seconds of movement a sentence plays; a wrong span is dropped and the movement goes on.
fn played(given: Option<[Real; 2]>, dropped: &mut Vec<String>) -> Option<[SketchNumber; 2]> {
    let [Real(from), Real(to)] = given?;
    span(from, to, "play", MAX_PLAY)
        .map_err(|reason| dropped.push(reason))
        .ok()
}

impl Model {
    /// Takes the parts that are right and fit the limits: new ones, and changes to known ones.
    fn take(
        &mut self,
        given: Vec<Value>,
        dropped: &mut Vec<String>,
    ) -> (Vec<SketchPart>, Vec<SketchPartEdit>) {
        let (mut parts, mut edits) = (Vec::new(), Vec::new());
        for (index, value) in given.into_iter().enumerate() {
            let named = value["id"].as_str().map(short);
            let name = named.unwrap_or_else(|| format!("{}", index + 1));
            let result = serde_json::from_value::<PartArguments>(value)
                .map_err(|error| error.to_string())
                .and_then(|part| self.take_one(part, index));
            match result {
                Ok((Taken::New(part), notes)) => {
                    dropped.extend(
                        notes
                            .iter()
                            .map(|note| format!("part {name} kept, but {note}")),
                    );
                    parts.push(*part);
                }
                Ok((Taken::Changed(edit), notes)) => {
                    dropped.extend(
                        notes
                            .iter()
                            .map(|note| format!("part {name} changed, but {note}")),
                    );
                    edits.push(*edit);
                }
                Err(reason) => dropped.push(format!("part {name}: {reason}")),
            }
        }
        (parts, edits)
    }

    fn take_one(
        &mut self,
        part: PartArguments,
        index: usize,
    ) -> Result<(Taken, Vec<String>), String> {
        // A part nothing points at needs no name.
        let id = match &part.id {
            Some(id) if id.is_empty() || id.chars().count() > MAX_ID_CHARS => {
                return Err(format!("an id has 1 to {MAX_ID_CHARS} characters"));
            }
            Some(id) => id.clone(),
            None => format!("#{}.{index}", self.parts.len()),
        };
        let labels = self.parts.values().filter(|fact| fact.labelled).count();
        if let Some(fact) = self.parts.get(&id) {
            let (mut edit, mut notes) = part.edit(id.clone(), fact, &self.parts)?;
            let mut labelled = fact.labelled;
            if let Some(label) = &edit.label {
                if !label.is_empty() && !fact.labelled && labels >= MAX_LABELS {
                    edit.label = None;
                    notes.push(format!("a model shows at most {MAX_LABELS} labels"));
                } else {
                    labelled = !label.is_empty();
                }
            }
            if let Some(fact) = self.parts.get_mut(&id) {
                fact.labelled = labelled;
            }
            return Ok((Taken::Changed(Box::new(edit)), notes));
        }
        if self.parts.len() >= MAX_PARTS {
            return Err(format!("a model has at most {MAX_PARTS} parts"));
        }
        let (mut part, mut fact, mut notes) = part.build(id.clone(), &self.parts)?;
        let drawn = |fact: &Fact| if fact.triangles > 0 { fact.copies } else { 0 };
        let bodies = self
            .parts
            .values()
            .map(drawn)
            .fold(drawn(&fact), u32::saturating_add);
        if bodies > MAX_BODIES || fact.copies > MAX_BODIES {
            return Err(format!("its copies make more than {MAX_BODIES} bodies"));
        }
        let size = |fact: &Fact| fact.triangles.saturating_mul(fact.copies);
        if self
            .parts
            .values()
            .map(size)
            .fold(size(&fact), u32::saturating_add)
            > MAX_TRIANGLES
        {
            return Err(
                "the model has too much detail; use fewer copies or plainer solids".to_string(),
            );
        }
        if let codex_protocol::sketch_solid::SketchForm::Patch { on, .. } = &part.form
            && !self.painted.contains(on)
        {
            if self.painted.len() >= MAX_PAINTED {
                return Err(format!("at most {MAX_PAINTED} balls are painted"));
            }
            self.painted.push(on.clone());
        }
        if fact.labelled && labels >= MAX_LABELS {
            part.label = None;
            fact.labelled = false;
            notes.push(format!("a model shows at most {MAX_LABELS} labels"));
        }
        self.parts.insert(id, fact);
        Ok((Taken::New(Box::new(part)), notes))
    }

    /// Takes away a part and everything in it.
    fn remove(&mut self, id: &str) {
        self.parts.remove(id);
        self.painted.retain(|ball| ball != id);
        let inside = self
            .parts
            .iter()
            .filter(|(_, fact)| fact.parent.as_deref() == Some(id))
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        for id in inside {
            self.remove(&id);
        }
    }

    /// Sees the model as asked; false, and as before, when that cannot be read.
    fn look(&mut self, view: Value, dropped: &mut Vec<String>) -> bool {
        match self.seen(view) {
            Ok(view) => {
                self.view = view;
                true
            }
            Err(reason) => {
                dropped.push(format!("view: {reason}"));
                false
            }
        }
    }

    fn seen(&self, view: Value) -> Result<SketchView, String> {
        let given: ViewArguments =
            serde_json::from_value(view).map_err(|error| error.to_string())?;
        let mut view = self.view.clone();
        if let Some(turn) = given.turn {
            view.turn = within(turn % 360.0, "turn", -360.0, 360.0)?;
        }
        if let Some(tilt) = given.tilt {
            view.tilt = within(tilt, "tilt", -89.0, 89.0)?;
        }
        if let Some(zoom) = given.zoom {
            view.zoom = within(zoom, "zoom", 0.4, 5.0)?;
        }
        view.light = given.light.or(view.light);
        view.look = given.look.filter(|look| !look.is_empty());
        if let Some(look) = &view.look
            && matches!(parts::find(look, &self.parts)?.role, Role::Patch)
        {
            return Err("look at the ball, not a patch on it".to_string());
        }
        Ok(view)
    }
}

enum Taken {
    New(Box<SketchPart>),
    Changed(Box<SketchPartEdit>),
}

fn usual_view() -> SketchView {
    let number = |value| within(value, "view", -360.0, 360.0).unwrap_or_default();
    SketchView {
        turn: number(25.0),
        tilt: number(16.0),
        zoom: number(1.0),
        look: None,
        light: None,
    }
}

fn plain(shape: SketchShape) -> SketchMark {
    SketchMark {
        tone: SketchTone::default(),
        bold: false,
        dashed: false,
        shape,
    }
}

#[cfg(test)]
#[path = "models_tests.rs"]
mod tests;
