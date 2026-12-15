use codex_protocol::sketch::SketchBeat;
use codex_protocol::sketch::SketchShape;
use codex_protocol::sketch_solid::SketchForm;
use codex_protocol::sketch_solid::SketchMaterial;
use codex_protocol::sketch_solid::SketchNumber;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;

use super::MAX_BODIES;
use super::MAX_LABELS;
use super::MAX_MODELS;
use super::MAX_PARTS;
use crate::Board;
use crate::Sketch;

fn parse(marks: &[Value]) -> Result<Sketch, String> {
    let beats = marks
        .iter()
        .map(|mark| json!({"say": "It works like this.", "marks": [mark]}))
        .collect::<Vec<_>>();
    Sketch::parse(
        &json!({"title": "Model", "beats": beats}).to_string(),
        &Board::default(),
    )
}

fn model(parts: Value) -> Value {
    json!({"kind": "model", "id": "m", "parts": parts})
}

fn change(fields: Value) -> Value {
    let mut mark = json!({"kind": "change", "target": "m"});
    for (name, value) in fields.as_object().expect("fields") {
        mark[name] = value.clone();
    }
    mark
}

fn shape(sketch: &Sketch, beat: usize) -> &SketchShape {
    &sketch.beats[beat].marks[0].shape
}

/// The ids of the parts a beat adds.
fn added(sketch: &Sketch, beat: usize) -> Vec<&str> {
    match shape(sketch, beat) {
        SketchShape::Model { parts, .. } | SketchShape::Change { parts, .. } => {
            parts.iter().map(|part| part.id.as_str()).collect()
        }
        other => panic!("not a model: {other:?}"),
    }
}

/// The HUD builds and draws these same beats in its own tests and in its demo.
#[test]
fn the_sample_models_are_what_their_arguments_become() {
    let samples = [
        (
            include_str!("../fixtures/rocket.json"),
            include_str!("../fixtures/rocket-beats.json"),
        ),
        (
            include_str!("../fixtures/earth-moon.json"),
            include_str!("../fixtures/earth-moon-beats.json"),
        ),
        (
            include_str!("../fixtures/engine.json"),
            include_str!("../fixtures/engine-beats.json"),
        ),
        (
            include_str!("../fixtures/water.json"),
            include_str!("../fixtures/water-beats.json"),
        ),
        (
            include_str!("../fixtures/bridge.json"),
            include_str!("../fixtures/bridge-beats.json"),
        ),
        (
            include_str!("../fixtures/eye.json"),
            include_str!("../fixtures/eye-beats.json"),
        ),
    ];
    for (arguments, recorded) in samples {
        let sketch = Sketch::parse(arguments, &Board::default()).expect("valid");
        assert_eq!(sketch.skipped, Vec::<String>::new(), "{}", sketch.title);
        let mut board = Board::default();
        let beats = sketch
            .into_spoken("sketch")
            .into_iter()
            .enumerate()
            .map(|(index, beat)| beat.begin(format!("reply_{index}"), &mut board))
            .collect::<Vec<_>>();
        let recorded: Vec<SketchBeat> = serde_json::from_str(recorded).expect("beats");
        assert_eq!(beats, recorded);
    }
}

#[test]
fn a_part_that_cannot_be_built_is_left_out_and_the_rest_is_kept() {
    let bad = [
        json!({"id": "bad", "solid": "script", "size": 1}),
        json!({"id": "bad", "solid": "ball"}),
        json!({"id": "bad", "solid": "box", "size": [1, -1, 1]}),
        json!({"id": "bad", "solid": "box", "size": [1, 1e300, 1]}),
        json!({"id": "bad", "solid": "box", "size": 1, "at": [0, 5000, 0]}),
        json!({"id": "bad", "solid": "box", "size": 1, "at": [0]}),
        json!({"id": "bad", "solid": "box", "size": 1, "in": "nowhere"}),
        json!({"id": "bad", "solid": "box", "size": 1, "in": "good"}),
        json!({"id": "bad", "solid": "pipe", "points": [[0, 0, 0]], "thick": 1}),
        json!({"id": "bad", "solid": "pipe", "points": vec![[0, 0, 0]; 25], "thick": 1}),
        json!({"id": "bad", "solid": "pipe", "from": "good", "to": "nowhere", "thick": 1}),
        json!({"id": "bad", "solid": "arrow", "from": "good", "to": "good", "thick": 1}),
        json!({"id": "bad", "solid": "plate", "outline": [[0, 0], [1, 1]], "thick": 1}),
        json!({"id": "bad", "solid": "turned", "profile": [[-1, 0], [1, 1]]}),
        json!({"id": "bad", "solid": "patch", "on": "good", "outline": [[0, 0], [9, 0], [9, 9]]}),
        json!("a part"),
    ];
    let good = json!({"id": "good", "solid": "box", "size": 1});
    for part in bad {
        let sketch = parse(&[model(json!([good, part]))]).expect("kept");
        assert_eq!(added(&sketch, 0), vec!["good"], "{part}");
        assert_eq!(sketch.skipped.len(), 1, "{part}");
        assert!(
            sketch.skipped[0].starts_with("beat 1, mark 1, part "),
            "{}",
            sketch.skipped[0]
        );
    }
}

/// A wrong colour or motion is no reason to lose the part it decorates.
#[test]
fn a_decoration_that_cannot_be_read_is_dropped_and_its_part_kept() {
    let decorations = [
        json!({"material": "cheese"}),
        json!({"tint": "#ff0000"}),
        json!({"motion": [{"kind": "spin", "every": 0.01}]}),
        json!({"motion": [{"kind": "orbit", "around": "nowhere"}]}),
        json!({"repeat": {"count": 5000, "around": "y"}}),
        json!({"repeat": {"count": 5}}),
        json!({"cut": 9000}),
        json!({"motion": [{"kind": "show"}]}),
        json!({"motion": [{"kind": "bob", "by": [0, 1, 0], "during": [0.5, 0.2]}]}),
        json!({"motion": [{"kind": "bob", "by": [0, 2, 0], "rod": 0.5}]}),
        json!({"label": "a label that goes on for much too long"}),
        json!({"axis": "up"}),
    ];
    for decoration in decorations {
        let mut part = json!({"id": "part", "solid": "cylinder", "size": 1});
        for (name, value) in decoration.as_object().expect("fields") {
            part[name] = value.clone();
        }
        let sketch = parse(&[model(json!([part]))]).expect("kept");
        let plain = parse(&[model(
            json!([{"id": "part", "solid": "cylinder", "size": 1}]),
        )])
        .expect("valid");
        assert_eq!(shape(&sketch, 0), shape(&plain, 0), "{decoration}");
        assert_eq!(sketch.skipped.len(), 1, "{decoration}");
    }
}

#[test]
fn a_model_stays_within_its_limits() {
    let many = |count: usize, part: Value| Value::Array(vec![part; count]);
    let cases = [
        (
            "parts",
            many(MAX_PARTS + 5, json!({"solid": "box", "size": 1})),
            MAX_PARTS,
        ),
        // 72 copies each.
        (
            "bodies",
            many(
                8,
                json!({"solid": "box", "size": 1, "repeat": {"count": 72, "around": "y"}}),
            ),
            (MAX_BODIES / 72) as usize,
        ),
        // 22,000 triangles and 9 copies each.
        (
            "triangles",
            many(
                4,
                json!({"solid": "turned", "profile": [[0, 0], [1, 1], [0, 2]], "repeat": {"count": 9, "around": "y"}}),
            ),
            2,
        ),
    ];
    for (case, parts, kept) in cases {
        let sketch = parse(&[model(parts)]).expect("kept");
        assert_eq!(added(&sketch, 0).len(), kept, "{case}");
        assert!(!sketch.skipped.is_empty(), "{case}");
    }

    // Copies of copies count for every one.
    let nested = parse(&[model(json!([
        {"id": "ball", "solid": "ball", "size": 1},
        {"id": "a", "solid": "group", "repeat": {"count": 72, "around": "y"}},
        {"id": "b", "in": "a", "solid": "group", "repeat": {"count": 72, "around": "x"}},
        {"id": "c", "in": "b", "solid": "box", "size": 1},
    ]))])
    .expect("kept");
    assert_eq!(added(&nested, 0), vec!["ball", "a"]);

    let deep = (0..8)
        .map(|level| {
            let mut group = json!({"id": format!("g{level}"), "solid": "group"});
            if level > 0 {
                group["in"] = json!(format!("g{}", level - 1));
            }
            group
        })
        .chain([json!({"id": "box", "solid": "box", "size": 1})])
        .collect::<Vec<_>>();
    let sketch = parse(&[model(Value::Array(deep))]).expect("kept");
    assert_eq!(added(&sketch, 0), vec!["g0", "g1", "g2", "g3", "g4", "box"]);

    let labelled = many(
        MAX_LABELS + 3,
        json!({"solid": "box", "size": 1, "label": "box"}),
    );
    let sketch = parse(&[model(labelled)]).expect("kept");
    let SketchShape::Model { parts, .. } = shape(&sketch, 0) else {
        panic!("not a model");
    };
    assert_eq!(
        (
            parts.len(),
            parts.iter().filter(|part| part.label.is_some()).count()
        ),
        (MAX_LABELS + 3, MAX_LABELS)
    );

    let models = (0..MAX_MODELS + 1)
        .map(|index| {
            json!({"kind": "model", "id": format!("m{index}"), "parts": [{"solid": "box", "size": 1}]})
        })
        .collect::<Vec<_>>();
    let sketch = parse(&models).expect("kept");
    assert!(sketch.beats[MAX_MODELS].marks.is_empty());
}

#[test]
fn a_later_beat_changes_only_what_it_names() {
    let sketch = parse(&[
        model(json!([
            {"id": "arm", "solid": "group"},
            {"id": "hand", "in": "arm", "solid": "ball", "size": 1},
            {"id": "wall", "solid": "tube", "size": 3},
        ])),
        change(json!({
            "parts": [
                {"id": "wall", "cut": 120, "material": "glass"},
                {"id": "core", "solid": "box", "size": 1},
            ],
            "highlight": ["core", "nowhere"],
            "view": {"turn": 400, "zoom": 2},
        })),
        change(json!({"remove": ["arm"]})),
        // Its group is gone, and so is it.
        change(json!({"parts": [{"id": "hand", "tint": "red"}]})),
    ])
    .expect("valid");

    let number = |value: f64| SketchNumber::new(value).expect("finite");
    let SketchShape::Change {
        edits,
        highlight,
        view,
        ..
    } = shape(&sketch, 1)
    else {
        panic!("not a change");
    };
    assert_eq!(added(&sketch, 1), vec!["core"]);
    assert_eq!(highlight, &Some(vec!["core".to_string()]));
    assert_eq!(
        (edits[0].cut, edits[0].material, edits[0].tint, edits[0].at),
        (Some(number(120.0)), Some(SketchMaterial::Glass), None, None)
    );
    let view = view.as_ref().expect("a view");
    assert_eq!(
        (view.turn, view.tilt, view.zoom),
        (number(40.0), number(16.0), number(2.0))
    );
    assert!(sketch.beats[3].marks.is_empty());
}

/// What an interruption kept from being built cannot be changed by a follow-up.
#[test]
fn a_follow_up_changes_only_what_was_built() {
    let sketch = parse(&[
        model(json!([{"id": "a", "solid": "box", "size": 1}])),
        change(json!({"parts": [{"id": "b", "solid": "box", "size": 1}]})),
    ])
    .expect("valid");
    let mut board = Board::default();
    sketch
        .into_spoken("first")
        .remove(0)
        .begin("reply".to_string(), &mut board);
    let follow_up = |id: &str| {
        let mark = change(json!({"highlight": [id]}));
        let arguments = json!({"title": "Model", "continues": true, "beats": [{"say": "This.", "marks": [mark]}]});
        Sketch::parse(&arguments.to_string(), &board).is_ok()
    };
    assert_eq!((follow_up("a"), follow_up("b")), (true, false));
}

#[test]
fn a_cable_hangs_by_its_sag() {
    let sketch = parse(&[model(
        json!([{"solid": "pipe", "from": [-4, 6, 0], "to": [4, 6, 0], "sag": 3, "thick": 0.1}]),
    )])
    .expect("valid");
    let SketchShape::Model { parts, .. } = shape(&sketch, 0) else {
        panic!("not a model");
    };
    let SketchForm::Pipe { points, curved, .. } = &parts[0].form else {
        panic!("not a pipe");
    };
    let place = |at: &[SketchNumber; 3]| at.map(SketchNumber::get);
    assert_eq!(
        (
            place(&points[0]),
            place(&points[points.len() / 2]),
            place(&points[points.len() - 1]),
            *curved
        ),
        ([-4.0, 6.0, 0.0], [0.0, 3.0, 0.0], [4.0, 6.0, 0.0], true)
    );
}

/// However a number is written, it is read.
#[test]
fn numbers_may_be_written_in_any_way() {
    let parts = |number: &str| {
        let arguments = format!(
            r#"{{"title": "Model", "beats": [{{"say": "This.", "marks": [{{"kind": "model", "id": "m", "parts": [
                {{"id": "a", "solid": "ball", "size": {number}}},
                {{"solid": "pipe", "from": "a", "to": [{number}, {number}, 5], "thick": {number}}}
            ]}}]}}]}}"#
        );
        Sketch::parse(&arguments, &Board::default()).expect("valid")
    };
    assert_eq!(parts("2.50").skipped, Vec::<String>::new());
    assert_eq!(parts("2.50"), parts("25e-1"));
}

/// A sentence plays its own part of the movement, and steps take turns within one round.
#[test]
fn a_sentence_plays_its_part_of_the_movement() {
    let sketch = parse(&[
        model(json!([
            {"id": "valve", "solid": "cylinder", "size": 1, "motion": {"kind": "bob", "by": [0, -1, 0], "every": 4, "during": [0, 0.25]}},
            {"id": "head", "solid": "box", "size": 1, "at": [0, 3, 0]},
            {"id": "gas", "solid": "pipe", "from": "head", "to": "valve", "thick": 1, "motion": {"kind": "show", "every": 4, "during": [0.5, 1]}},
        ])),
        change(json!({"play": [0, 1]})),
        change(json!({"play": [3, 1], "highlight": ["gas"]})),
    ])
    .expect("valid");
    assert_eq!(
        sketch.skipped,
        vec!["beat 3, mark 1, play goes from 3 to 1, not onward".to_string()]
    );
    let plays = [1, 2].map(|beat| match shape(&sketch, beat) {
        SketchShape::Change { play, .. } => play.map(|span| span.map(|second| second.get())),
        other => panic!("not a change: {other:?}"),
    });
    assert_eq!(plays, [Some([0.0, 1.0]), None]);
    let SketchShape::Model { parts, .. } = shape(&sketch, 0) else {
        panic!("not a model");
    };
    let shares = parts
        .iter()
        .map(|part| {
            part.motions
                .iter()
                .filter_map(|motion| motion.during.map(|span| span.map(|share| share.get())))
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    assert_eq!(shares, vec![vec![[0.0, 0.25]], vec![], vec![[0.5, 1.0]]]);
}
