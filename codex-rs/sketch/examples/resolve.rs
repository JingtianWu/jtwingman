//! Checks an explanation as slow thinking writes it and saves the beats a client gets, for
//! `HUD --sketch-demo`: `cargo run -p codex-sketch --example resolve -- in.json beats.json`.

use codex_sketch::Board;
use codex_sketch::Sketch;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut paths = std::env::args().skip(1);
    let (Some(from), Some(to)) = (paths.next(), paths.next()) else {
        return Err("give the explanation's file and where its beats go".into());
    };
    let sketch = Sketch::parse(&std::fs::read_to_string(from)?, &Board::default())?;
    let reasons = sketch.skipped.clone();
    let mut board = Board::default();
    let beats = sketch
        .into_spoken("sketch")
        .into_iter()
        .enumerate()
        .map(|(index, beat)| beat.begin(format!("reply_{index}"), &mut board))
        .collect::<Vec<_>>();
    std::fs::write(to, serde_json::to_string(&beats)?)?;
    if reasons.is_empty() {
        Ok(())
    } else {
        Err(format!("saved, but left out: {}", reasons.join("; ")).into())
    }
}
