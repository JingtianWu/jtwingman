use super::INPUT_SAMPLE_RATE;
use super::SpeechAudio;
use base64::Engine;
use pretty_assertions::assert_eq;

const SECOND: usize = INPUT_SAMPLE_RATE as usize;

/// `seconds` of samples whose bytes are all `value`.
fn tone(value: u8, seconds: usize) -> Vec<u8> {
    vec![value; seconds * SECOND * 2]
}

fn resent(audio: &mut SpeechAudio, start: u64) -> Vec<u8> {
    audio
        .resend(start)
        .iter()
        .flat_map(|frame| {
            base64::engine::general_purpose::STANDARD
                .decode(&frame.data)
                .unwrap_or_default()
        })
        .collect()
}

#[test]
fn keeps_only_the_latest_30_seconds() {
    let mut audio = SpeechAudio::default();
    audio.push(/*start*/ 0, tone(1, 20));
    audio.push(/*start*/ 20 * INPUT_SAMPLE_RATE, tone(2, 15));

    assert_eq!(audio.samples(), 30 * INPUT_SAMPLE_RATE);
    assert_eq!(
        resent(&mut audio, /*start*/ 0),
        [tone(1, 15), tone(2, 15)].concat()
    );
}

#[test]
fn removes_a_confirmed_range_across_runs() {
    let mut audio = SpeechAudio::default();
    audio.push(/*start*/ 0, tone(1, 2));
    audio.push(/*start*/ 2 * INPUT_SAMPLE_RATE, tone(2, 2));

    audio.remove(INPUT_SAMPLE_RATE..3 * INPUT_SAMPLE_RATE);

    assert_eq!(audio.samples(), 2 * INPUT_SAMPLE_RATE);
    assert_eq!(
        resent(&mut audio, /*start*/ 0),
        [tone(1, 1), tone(2, 1)].concat()
    );
}

#[test]
fn resent_audio_takes_its_place_on_the_new_timeline() {
    let mut audio = SpeechAudio::default();
    audio.push(/*start*/ 50 * INPUT_SAMPLE_RATE, tone(1, 1));
    audio.push(/*start*/ 60 * INPUT_SAMPLE_RATE, tone(2, 1));
    let frames = audio.resend(/*start*/ 0);
    assert_eq!(frames.len(), 20);

    // A range of the new connection now confirms it.
    audio.remove(0..INPUT_SAMPLE_RATE);
    assert_eq!(resent(&mut audio, /*start*/ 0), tone(2, 1));
}

#[test]
fn splits_at_a_timeline_position() {
    let mut audio = SpeechAudio::default();
    audio.push(/*start*/ 0, [tone(1, 1), tone(2, 1)].concat());
    audio.push(/*start*/ 2 * INPUT_SAMPLE_RATE, tone(3, 1));

    let mut after = audio.split_off(INPUT_SAMPLE_RATE);

    assert_eq!(
        (audio.samples(), after.samples()),
        (INPUT_SAMPLE_RATE, 2 * INPUT_SAMPLE_RATE)
    );
    assert_eq!(resent(&mut audio, /*start*/ 0), tone(1, 1));
    assert_eq!(
        resent(&mut after, /*start*/ 0),
        [tone(2, 1), tone(3, 1)].concat()
    );
}
