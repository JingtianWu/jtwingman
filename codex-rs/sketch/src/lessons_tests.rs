use codex_protocol::sketch::SketchShape;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;

use super::names;
use crate::Board;
use crate::Sketch;

fn parse(arguments: Value, board: &Board) -> Result<Sketch, String> {
    Sketch::parse(&arguments.to_string(), board)
}

/// Every lesson is whole: nothing of it is left out, and its sentences read aloud as they stand.
#[test]
fn every_lesson_is_told_and_drawn_whole() {
    for name in names() {
        let lesson = parse(json!({"lesson": name}), &Board::default()).expect(name);
        assert_eq!(lesson.skipped, Vec::<String>::new(), "{name}");
        assert!((5..=6).contains(&lesson.beats.len()), "{name}");
        for beat in &lesson.beats {
            assert!(!beat.marks.is_empty(), "{name}: {}", beat.say);
            // No digits or symbols, which voices read in different ways.
            assert!(
                beat.say
                    .chars()
                    .all(|c| c.is_ascii_alphabetic() || " ,.:'-".contains(c)),
                "{name}: {}",
                beat.say
            );
        }
    }
}

/// Each stroke's sentence shows that stroke: a quarter of the cycle, after the one before.
#[test]
fn the_engines_strokes_go_with_their_sentences() {
    let engine =
        parse(json!({"lesson": "four_stroke_engine"}), &Board::default()).expect("the engine");
    let strokes = engine.beats[1..5]
        .iter()
        .map(|beat| {
            let play = beat.marks.iter().find_map(|mark| match &mark.shape {
                SketchShape::Change { play, .. } => *play,
                _ => None,
            });
            let word = beat.say.split(':').next().unwrap_or_default();
            (word, play.map(|span| span.map(|second| second.get())))
        })
        .collect::<Vec<_>>();
    assert_eq!(
        strokes,
        vec![
            ("Intake", Some([4.0, 5.0])),
            ("Compression", Some([5.0, 6.0])),
            ("Power", Some([6.0, 7.0])),
            ("Exhaust", Some([7.0, 8.0])),
        ]
    );
}

#[test]
fn a_lesson_is_asked_for_by_its_name_alone() {
    let beats = json!([{"say": "A heap is a tree.", "marks": [{"kind": "note", "x": 9, "y": 9, "text": "heap"}]}]);
    let board = Board::default();
    assert_eq!(
        [
            parse(json!({"lesson": "perpetual_motion"}), &board),
            parse(
                json!({"lesson": "four_stroke_engine", "title": "Heaps", "beats": beats}),
                &board
            ),
            parse(json!({"title": "Heaps"}), &board),
        ]
        .map(Result::err),
        [
            Some("there is no built-in lesson \"perpetual_motion\"; there are four_stroke_engine and first_cosmic_velocity. Write this explanation with title and beats".to_string()),
            Some("give a lesson's name alone, or title and beats without it".to_string()),
            Some("beats are missing".to_string()),
        ]
    );
    // Fields a model fills with nothing are the same as left out.
    assert!(
        parse(
            json!({"lesson": "four_stroke_engine", "title": "", "continues": null, "beats": []}),
            &board
        )
        .is_ok()
    );
    assert!(
        parse(
            json!({"lesson": "", "title": "Heaps", "beats": beats}),
            &board
        )
        .is_ok()
    );
}

#[test]
fn a_follow_up_goes_on_with_a_lesson() {
    let follow_ups = [
        (
            "four_stroke_engine",
            json!({"kind": "change", "target": "engine", "highlight": ["piston"], "view": {"look": "piston", "zoom": 2}}),
        ),
        (
            "first_cosmic_velocity",
            json!({"kind": "focus", "target": "earth"}),
        ),
    ];
    for (name, mark) in follow_ups {
        let mut board = Board::default();
        let lesson = parse(json!({"lesson": name}), &board).expect(name);
        for (index, beat) in lesson.into_spoken("lesson").into_iter().enumerate() {
            beat.begin(format!("reply_{index}"), &mut board);
        }
        let more = parse(
            json!({"title": "Closer", "continues": true, "beats": [{"say": "Look here.", "marks": [mark]}]}),
            &board,
        )
        .expect(name);
        assert_eq!(
            (more.skipped, more.beats[0].marks.len()),
            (Vec::new(), 1),
            "{name}"
        );
    }
}
