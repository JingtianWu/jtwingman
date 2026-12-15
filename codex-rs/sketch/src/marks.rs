//! One mark at a time: the model's flat form checked and resolved to a shape on the board.

use std::collections::BTreeMap;

use codex_protocol::sketch::SKETCH_BOARD_HEIGHT;
use codex_protocol::sketch::SKETCH_BOARD_WIDTH;
use codex_protocol::sketch::SketchAlign;
use codex_protocol::sketch::SketchFocus;
use codex_protocol::sketch::SketchMark;
use codex_protocol::sketch::SketchPoint;
use codex_protocol::sketch::SketchShape;
use codex_protocol::sketch::SketchTextSize;
use codex_protocol::sketch::SketchTone;
use serde::Deserialize;
use serde_json::Value;

const MAX_TEXT_CHARS: usize = 60;
pub(crate) const MAX_ID_CHARS: usize = 40;
const MAX_POINTS: usize = 24;
const MAX_CELLS: usize = 16;
const MAX_CELL_CHARS: usize = 12;
/// The smallest side of a shape.
const MIN_SIDE: i32 = 12;
/// How far past the board's edge a value may be and still be moved onto it.
const EDGE: f64 = 80.0;
/// The space an arrow leaves before the shape it points at.
const GAP: f64 = 12.0;
const MIN_LINK: f64 = 20.0;

/// Where a named shape is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Place {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    round: bool,
}

impl Place {
    /// A box given as x, y, width and height, kept on the board and at least `least` each way.
    pub(crate) fn boxed([x, y, w, h]: [Option<f64>; 4], least: i32) -> Result<Self, String> {
        let x = along(x, "x", SKETCH_BOARD_WIDTH)?;
        let y = along(y, "y", SKETCH_BOARD_HEIGHT)?;
        let w = side(w, "w", x, SKETCH_BOARD_WIDTH)?;
        let h = side(h, "h", y, SKETCH_BOARD_HEIGHT)?;
        if w.min(h) < least {
            return Err(format!("its box is under {least} wide or high"));
        }
        Ok(Self {
            x,
            y,
            w,
            h,
            round: false,
        })
    }

    pub(crate) fn sides(self) -> [i32; 4] {
        [self.x, self.y, self.w, self.h]
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Block,
    Orb,
    Trace,
    Link,
    Note,
    Focus,
    Cells,
}

/// A number in a type that can be one of several. serde_json's exact numbers reach those in a form
/// that only its own number type reads.
#[derive(Deserialize, Clone, Copy)]
#[serde(try_from = "serde_json::Number")]
pub(crate) struct Real(pub(crate) f64);

impl TryFrom<serde_json::Number> for Real {
    type Error = String;

    fn try_from(number: serde_json::Number) -> Result<Self, String> {
        number
            .as_f64()
            .map(Self)
            .ok_or_else(|| format!("{number} is out of range"))
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum End {
    Id(String),
    Point([Real; 2]),
}

#[derive(Deserialize)]
struct Mark {
    kind: Kind,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    tone: Option<SketchTone>,
    #[serde(default)]
    bold: bool,
    #[serde(default)]
    dashed: bool,
    #[serde(default)]
    filled: bool,
    #[serde(default)]
    curved: bool,
    #[serde(default)]
    closed: bool,
    #[serde(default)]
    arrow: bool,
    #[serde(default)]
    moving: bool,
    x: Option<f64>,
    y: Option<f64>,
    w: Option<f64>,
    h: Option<f64>,
    text: Option<String>,
    size: Option<SketchTextSize>,
    align: Option<SketchAlign>,
    points: Option<Vec<[f64; 2]>>,
    from: Option<End>,
    to: Option<End>,
    bend: Option<f64>,
    target: Option<String>,
    style: Option<SketchFocus>,
    values: Option<Vec<String>>,
}

/// The mark's shape, and the places its id names; `known` holds the shapes drawn before it.
pub(crate) fn resolve(
    value: Value,
    known: &BTreeMap<String, Place>,
) -> Result<(SketchMark, Vec<(String, Place)>), String> {
    let mark: Mark = serde_json::from_value(value).map_err(|error| error.to_string())?;
    let text = mark.text.as_deref().map(words).transpose()?.flatten();
    let mut cells = 0;
    let (shape, place) = match mark.kind {
        Kind::Block => {
            let place = mark.area(/*round*/ false)?;
            let Place { x, y, w, h, .. } = place;
            let filled = mark.filled;
            (
                SketchShape::Block {
                    x,
                    y,
                    w,
                    h,
                    text,
                    filled,
                },
                Some(place),
            )
        }
        Kind::Orb => {
            let place = mark.area(/*round*/ true)?;
            let Place { x, y, w, h, .. } = place;
            let filled = mark.filled;
            (
                SketchShape::Orb {
                    x,
                    y,
                    w,
                    h,
                    text,
                    filled,
                },
                Some(place),
            )
        }
        Kind::Trace => {
            let given = mark.points.as_deref().unwrap_or_default();
            if !(2..=MAX_POINTS).contains(&given.len()) {
                return Err(format!("a trace takes 2 to {MAX_POINTS} points"));
            }
            let points = given.iter().map(point).collect::<Result<Vec<_>, _>>()?;
            let place = bounds(&points);
            let shape = SketchShape::Trace {
                points,
                curved: mark.curved,
                closed: mark.closed,
                filled: mark.filled,
                arrow: mark.arrow,
                moving: mark.moving,
            };
            (shape, Some(place))
        }
        Kind::Link => {
            let from = mark.from.as_ref().ok_or("a link needs from")?;
            let to = mark.to.as_ref().ok_or("a link needs to")?;
            let (from, to) = join(locate(from, known)?, locate(to, known)?)?;
            let bend = mark.bend.unwrap_or_default().clamp(-400.0, 400.0).round() as i32;
            (
                SketchShape::Link {
                    from,
                    to,
                    bend,
                    text,
                },
                None,
            )
        }
        Kind::Note => {
            let text = text.ok_or("a note needs text")?;
            let x = along(mark.x, "x", SKETCH_BOARD_WIDTH)?;
            let y = along(mark.y, "y", SKETCH_BOARD_HEIGHT)?;
            let size = mark.size.unwrap_or_default();
            let align = mark.align.unwrap_or_default();
            let place = note_place(x, y, &text, size, align);
            (
                SketchShape::Note {
                    x,
                    y,
                    text,
                    size,
                    align,
                },
                Some(place),
            )
        }
        Kind::Focus => {
            let place = match &mark.target {
                Some(id) => named(id, known)?,
                None => mark.area(/*round*/ false)?,
            };
            let Place { x, y, w, h, .. } = place;
            let style = mark.style.unwrap_or_default();
            (SketchShape::Focus { x, y, w, h, style }, None)
        }
        Kind::Cells => {
            let place = mark.area(/*round*/ false)?;
            let Place { x, y, w, h, .. } = place;
            let given = mark.values.as_deref().unwrap_or_default();
            if !(1..=MAX_CELLS).contains(&given.len()) {
                return Err(format!("cells take 1 to {MAX_CELLS} values"));
            }
            let values = given
                .iter()
                .map(|value| crate::one_line(value))
                .collect::<Vec<_>>();
            if values
                .iter()
                .any(|value| value.chars().count() > MAX_CELL_CHARS)
            {
                return Err(format!(
                    "a cell's value has at most {MAX_CELL_CHARS} characters"
                ));
            }
            cells = values.len() as i32;
            (SketchShape::Cells { x, y, w, h, values }, Some(place))
        }
    };
    let mut places = Vec::new();
    if let (Some(id), Some(place)) = (mark.id, place) {
        if id.is_empty() || id.chars().count() > MAX_ID_CHARS {
            return Err(format!("an id has 1 to {MAX_ID_CHARS} characters"));
        }
        for index in 0..cells {
            let (start, end) = (place.w * index / cells, place.w * (index + 1) / cells);
            let cell = Place {
                x: place.x + start,
                w: end - start,
                ..place
            };
            places.push((format!("{id}.{index}"), cell));
        }
        places.push((id, place));
    }
    let mark = SketchMark {
        tone: mark.tone.unwrap_or_default(),
        bold: mark.bold,
        dashed: mark.dashed,
        shape,
    };
    Ok((mark, places))
}

impl Mark {
    /// The mark's box, kept on the board.
    fn area(&self, round: bool) -> Result<Place, String> {
        let x = along(self.x, "x", SKETCH_BOARD_WIDTH)?;
        let y = along(self.y, "y", SKETCH_BOARD_HEIGHT)?;
        let w = side(self.w, "w", x, SKETCH_BOARD_WIDTH)?;
        let h = side(self.h, "h", y, SKETCH_BOARD_HEIGHT)?;
        Ok(Place { x, y, w, h, round })
    }
}

/// Words a mark carries; blank ones are none.
fn words(text: &str) -> Result<Option<String>, String> {
    let text = crate::one_line(text);
    let chars = text.chars().count();
    if chars > MAX_TEXT_CHARS {
        return Err(format!(
            "text has {chars} characters, over {MAX_TEXT_CHARS}"
        ));
    }
    Ok((!text.is_empty()).then_some(text))
}

/// A coordinate on the board.
fn along(value: Option<f64>, name: &str, limit: i32) -> Result<i32, String> {
    let value = value.ok_or_else(|| format!("{name} is missing"))?;
    let limit = f64::from(limit);
    if !(-EDGE..=limit + EDGE).contains(&value) {
        return Err(format!(
            "{name} {value} is off the board, which ends at {limit}"
        ));
    }
    Ok(value.clamp(0.0, limit).round() as i32)
}

/// A side starting at `start`, shortened to end on the board.
fn side(value: Option<f64>, name: &str, start: i32, limit: i32) -> Result<i32, String> {
    let value = value.ok_or_else(|| format!("{name} is missing"))?;
    let room = f64::from(limit - start);
    if value > room + EDGE {
        return Err(format!("{name} {value} reaches off the board"));
    }
    let side = value.min(room).round() as i32;
    if side < MIN_SIDE {
        return Err(format!("{name} is under {MIN_SIDE}"));
    }
    Ok(side)
}

fn point(&[x, y]: &[f64; 2]) -> Result<SketchPoint, String> {
    Ok(SketchPoint {
        x: along(Some(x), "x", SKETCH_BOARD_WIDTH)?,
        y: along(Some(y), "y", SKETCH_BOARD_HEIGHT)?,
    })
}

fn named(id: &str, known: &BTreeMap<String, Place>) -> Result<Place, String> {
    known.get(id).copied().ok_or_else(|| {
        let id: String = id.chars().take(MAX_ID_CHARS).collect();
        format!("no shape {id:?} is drawn before it")
    })
}

/// A link's end: a shape, or a bare point as a place with no size.
fn locate(end: &End, known: &BTreeMap<String, Place>) -> Result<Place, String> {
    match end {
        End::Id(id) => named(id, known),
        End::Point([Real(x), Real(y)]) => {
            let SketchPoint { x, y } = point(&[*x, *y])?;
            Ok(Place {
                x,
                y,
                w: 0,
                h: 0,
                round: false,
            })
        }
    }
}

/// The ends of an arrow between two places, stopping short of the shapes' edges.
fn join(from: Place, to: Place) -> Result<(SketchPoint, SketchPoint), String> {
    let (start, end) = (center(from), center(to));
    let (dx, dy) = (end.0 - start.0, end.1 - start.1);
    let length = dx.hypot(dy);
    let (out, back) = (reach(from, dx, dy, length), reach(to, dx, dy, length));
    if length - out - back < MIN_LINK {
        return Err("the link's ends touch".to_string());
    }
    let at = |distance: f64| SketchPoint {
        x: (start.0 + dx / length * distance).round() as i32,
        y: (start.1 + dy / length * distance).round() as i32,
    };
    Ok((at(out), at(length - back)))
}

fn center(place: Place) -> (f64, f64) {
    (
        f64::from(place.x) + f64::from(place.w) / 2.0,
        f64::from(place.y) + f64::from(place.h) / 2.0,
    )
}

/// How far a line toward `(dx, dy)` runs from a place's centre to just outside its edge.
fn reach(place: Place, dx: f64, dy: f64, length: f64) -> f64 {
    if place.w == 0 || length == 0.0 {
        return 0.0;
    }
    let (across, down) = (
        (dx / length / (f64::from(place.w) / 2.0)).abs(),
        (dy / length / (f64::from(place.h) / 2.0)).abs(),
    );
    let scale = if place.round {
        across.hypot(down)
    } else {
        across.max(down)
    };
    1.0 / scale + GAP
}

fn bounds(points: &[SketchPoint]) -> Place {
    let range = |values: Vec<i32>| {
        let low = values.iter().copied().min().unwrap_or_default();
        let high = values.iter().copied().max().unwrap_or_default();
        (low, (high - low).max(1))
    };
    let (x, w) = range(points.iter().map(|point| point.x).collect());
    let (y, h) = range(points.iter().map(|point| point.y).collect());
    Place {
        x,
        y,
        w,
        h,
        round: false,
    }
}

/// About where a note's words are: the client lays them out, so this is an estimate.
fn note_place(x: i32, y: i32, text: &str, size: SketchTextSize, align: SketchAlign) -> Place {
    let height = match size {
        SketchTextSize::Small => 26,
        SketchTextSize::Medium => 34,
        SketchTextSize::Large => 50,
        SketchTextSize::Huge => 110,
    };
    let w = text.chars().count() as i32 * height * 53 / 100;
    let left = match align {
        SketchAlign::Start => x,
        SketchAlign::Middle => x - w / 2,
        SketchAlign::End => x - w,
    };
    Place {
        x: left,
        y: y - height * 2 / 3,
        w,
        h: height * 4 / 3,
        round: false,
    }
}
