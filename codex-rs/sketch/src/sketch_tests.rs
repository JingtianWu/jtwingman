use codex_protocol::sketch::SketchBeat;
use codex_protocol::sketch::SketchPoint;
use codex_protocol::sketch::SketchShape;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;

use super::Board;
use super::MAX_BEATS;
use super::MAX_MARKS;
use super::MAX_SAY_CHARS;
use super::Sketch;

fn parse(arguments: Value, board: &Board) -> Result<Sketch, String> {
    Sketch::parse(&arguments.to_string(), board)
}

fn one_beat(marks: Value) -> Value {
    json!({"title": "Heap", "beats": [{"say": "A heap is a tree.", "marks": marks}]})
}

fn begin_all(sketch: Sketch, board: &mut Board) -> Vec<SketchBeat> {
    sketch
        .into_spoken("sketch")
        .into_iter()
        .enumerate()
        .map(|(index, beat)| beat.begin(format!("reply_{index}"), board))
        .collect()
}

/// The scripted example the HUD plays by itself is what these arguments become.
#[test]
fn the_scripted_example_is_what_its_arguments_become() {
    let sketch = Sketch::parse(include_str!("../fixtures/orbit.json"), &Board::default())
        .expect("the example is valid");
    assert_eq!(sketch.skipped, Vec::<String>::new());
    let beats = begin_all(sketch, &mut Board::default());
    let recorded: Vec<SketchBeat> =
        serde_json::from_str(include_str!("../fixtures/orbit-beats.json")).expect("beats");
    assert_eq!(beats, recorded);
}

#[test]
fn a_mark_that_cannot_be_drawn_is_left_out_and_the_rest_is_kept() {
    let good = json!({"kind": "note", "x": 100, "y": 100, "text": "root"});
    let bad = [
        json!({"kind": "script", "x": 1, "y": 1}),
        json!({"kind": "block", "x": 5000, "y": 10, "w": 100, "h": 100}),
        json!({"kind": "block", "x": 10, "y": 10, "w": -5, "h": 100}),
        json!({"kind": "trace", "points": [[1, 1]]}),
        json!({"kind": "note", "x": 10, "y": 10, "text": "x".repeat(61)}),
        json!({"kind": "link", "from": "nowhere", "to": [10, 10]}),
        json!("text"),
    ];
    for mark in bad {
        let sketch = parse(one_beat(json!([mark, good])), &Board::default()).expect("kept");
        assert_eq!(
            (sketch.beats[0].marks.len(), sketch.skipped.len()),
            (1, 1),
            "{mark}"
        );
        assert!(sketch.skipped[0].starts_with("beat 1, mark 1: "), "{mark}");
    }
}

#[test]
fn marks_past_the_limit_are_left_out() {
    let mark = json!({"kind": "note", "x": 100, "y": 100, "text": "root"});
    let sketch = parse(
        one_beat(Value::Array(vec![mark; MAX_MARKS + 3])),
        &Board::default(),
    )
    .expect("kept");
    assert_eq!(
        (sketch.beats[0].marks.len(), sketch.skipped.len()),
        (MAX_MARKS, 3)
    );
}

#[test]
fn an_explanation_that_cannot_be_told_is_refused() {
    let note = json!([{"kind": "note", "x": 100, "y": 100, "text": "root"}]);
    let beat = |say: &str| json!({"say": say, "marks": note});
    let refused = [
        ("no beats", json!({"title": "Heap", "beats": []})),
        (
            "too many beats",
            json!({"title": "Heap", "beats": vec![beat("One."); MAX_BEATS + 1]}),
        ),
        (
            "a silent beat",
            json!({"title": "Heap", "beats": [beat("  ")]}),
        ),
        (
            "a speech for a beat",
            json!({"title": "Heap", "beats": [beat(&"a".repeat(MAX_SAY_CHARS + 1))]}),
        ),
        ("no title", json!({"title": " ", "beats": [beat("One.")]})),
        ("nothing to draw", one_beat(json!([]))),
        (
            "nothing that can be drawn",
            one_beat(json!([{"kind": "orb"}])),
        ),
    ];
    for (case, arguments) in refused {
        assert!(parse(arguments, &Board::default()).is_err(), "{case}");
    }
}

/// An arrow runs between the shapes' edges, not their centres, whichever shape they are.
#[test]
fn a_link_stops_short_of_the_shapes_it_joins() {
    let sketch = parse(
        one_beat(json!([
            {"kind": "block", "id": "a", "x": 100, "y": 100, "w": 100, "h": 100},
            {"kind": "orb", "id": "b", "x": 500, "y": 100, "w": 100, "h": 100},
            {"kind": "link", "from": "a", "to": "b"},
        ])),
        &Board::default(),
    )
    .expect("valid");
    assert_eq!(
        sketch.beats[0].marks[2].shape,
        SketchShape::Link {
            from: SketchPoint { x: 212, y: 150 },
            to: SketchPoint { x: 488, y: 150 },
            bend: 0,
            text: None,
        }
    );
}

/// An end is an id or a point, and a point's numbers may be written in any way.
#[test]
fn a_link_takes_points_however_their_numbers_are_written() {
    let link = |number: &str| {
        let arguments = format!(
            r#"{{"title": "Heap", "beats": [{{"say": "This.", "marks": [
                {{"kind": "link", "from": [{number}, {number}], "to": [400.0, 4e2]}}
            ]}}]}}"#
        );
        Sketch::parse(&arguments, &Board::default()).expect("valid")
    };
    assert_eq!(link("100.0"), link("100"));
    assert_eq!(link("100.50").skipped, Vec::<String>::new());
}

#[test]
fn a_cell_is_pointed_at_by_its_number() {
    let sketch = parse(
        one_beat(json!([
            {"kind": "cells", "id": "row", "x": 100, "y": 100, "w": 400, "h": 100, "values": ["9", "7", "5", "1"]},
            {"kind": "focus", "target": "row.2"},
        ])),
        &Board::default(),
    )
    .expect("valid");
    assert!(matches!(
        sketch.beats[0].marks[1].shape,
        SketchShape::Focus {
            x: 300,
            y: 100,
            w: 100,
            h: 100,
            ..
        }
    ));
}

/// A follow-up points at what was drawn. What an interruption kept from being drawn is not on
/// the board, and a new explanation starts with an empty one.
#[test]
fn a_follow_up_points_only_at_what_was_drawn() {
    let first = json!({"title": "Heap", "beats": [
        {"say": "The root.", "marks": [{"kind": "orb", "id": "root", "x": 700, "y": 100, "w": 100, "h": 100}]},
        {"say": "A leaf.", "marks": [{"kind": "orb", "id": "leaf", "x": 700, "y": 600, "w": 100, "h": 100}]},
    ]});
    let mut board = Board::default();
    let mut beats = parse(first, &board).expect("valid").into_spoken("first");
    // The user interrupts during the first sentence.
    beats.remove(0).begin("reply".to_string(), &mut board);

    let follow_up = |target: &str, continues: bool| {
        let mut arguments = one_beat(json!([{"kind": "focus", "target": target}]));
        arguments["continues"] = json!(continues);
        parse(arguments, &board).is_ok()
    };
    assert_eq!(
        (
            follow_up("root", /*continues*/ true),
            follow_up("leaf", /*continues*/ true),
            follow_up("root", /*continues*/ false),
        ),
        (true, false, false)
    );

    let fresh = parse(
        one_beat(json!([{"kind": "orb", "id": "new", "x": 1, "y": 1, "w": 50, "h": 50}])),
        &board,
    )
    .expect("valid");
    begin_all(fresh, &mut board);
    assert_eq!(board.places.keys().collect::<Vec<_>>(), vec!["new"]);
}
