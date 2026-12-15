use pretty_assertions::assert_eq;
use serde_json::Value;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::Request;
use wiremock::ResponseTemplate;
use wiremock::matchers::method;
use wiremock::matchers::path;
use wiremock::matchers::query_param;

use super::*;

const WATCH: &str = include_str!("../tests/fixtures/watch.html");
const CONSENT: &str = include_str!("../tests/fixtures/consent.html");
const CONSENT_INVALID: &str = include_str!("../tests/fixtures/consent_invalid.html");
const TOO_MANY_REQUESTS: &str = include_str!("../tests/fixtures/too_many_requests.html");
const PLAYER: &str = include_str!("../tests/fixtures/player.json");
const PLAYER_PO_TOKEN_REQUIRED: &str =
    include_str!("../tests/fixtures/player_po_token_required.json");
const PLAYER_REQUEST_BLOCKED: &str = include_str!("../tests/fixtures/player_request_blocked.json");
const PLAYER_TRANSCRIPTS_DISABLED: &str =
    include_str!("../tests/fixtures/player_transcripts_disabled.json");
const PLAYER_TRANSCRIPTS_DISABLED2: &str =
    include_str!("../tests/fixtures/player_transcripts_disabled2.json");
const PLAYER_UNPLAYABLE: &str = include_str!("../tests/fixtures/player_unplayable.json");
const PLAYER_VIDEO_UNAVAILABLE: &str =
    include_str!("../tests/fixtures/player_video_unavailable.json");
const TRANSCRIPT: &str = include_str!("../tests/fixtures/transcript.xml");
/// A transcript whose only line has no text.
const EMPTY_TRANSCRIPT: &str = r#"<?xml version="1.0" encoding="utf-8" ?>
<transcript>
    <text start="0" dur="1.5"></text>
</transcript>"#;

const VIDEO: &str = "madeupvideo";
const LINK: &str = "https://www.youtube.com/watch?v=madeupvideo";
const API_KEY_ON_PAGE: &str = "made-up-player-key";

fn html(body: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_raw(body.as_bytes().to_vec(), "text/html; charset=utf-8")
}

fn xml(body: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_raw(body.as_bytes().to_vec(), "text/xml; charset=UTF-8")
}

/// A stand-in YouTube: the watch page, the player's answer (with its caption addresses moved to
/// the stand-in) and the timed text.
async fn stand_in_serving(
    watch: ResponseTemplate,
    player: &str,
    transcript: ResponseTemplate,
) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/watch"))
        .respond_with(watch)
        .mount(&server)
        .await;
    let player = player.replace("https://www.youtube.com", &server.uri());
    Mock::given(method("POST"))
        .and(path("/youtubei/v1/player"))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(player.into_bytes(), "application/json"),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/timedtext"))
        .respond_with(transcript)
        .mount(&server)
        .await;
    server
}

async fn stand_in(player: &str) -> MockServer {
    stand_in_serving(html(WATCH), player, xml(TRANSCRIPT)).await
}

/// A reader of the stand-in that tries again without waiting.
fn youtube(server: &MockServer) -> YouTube {
    let mut youtube = YouTube::at(Url::parse(&server.uri()).unwrap());
    youtube.retry_delay = Duration::ZERO;
    youtube
}

async fn requests_to(server: &MockServer, route: &str) -> Vec<Request> {
    server
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|request| request.url.path() == route)
        .collect()
}

fn query(request: &Request, name: &str) -> Option<String> {
    request
        .url
        .query_pairs()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
}

fn languages(codes: &[&str]) -> Vec<String> {
    codes.iter().map(ToString::to_string).collect()
}

/// The player's answer with only the caption tracks `keep` accepts.
fn player_keeping(keep: impl Fn(&Value) -> bool) -> String {
    let mut player: Value = serde_json::from_str(PLAYER).unwrap();
    player
        .pointer_mut("/captions/playerCaptionsTracklistRenderer/captionTracks")
        .and_then(Value::as_array_mut)
        .unwrap()
        .retain(keep);
    player.to_string()
}

fn is_generated(track: &Value) -> bool {
    track.get("kind").and_then(Value::as_str) == Some("asr")
}

fn language_code(track: &Value) -> &str {
    track.get("languageCode").and_then(Value::as_str).unwrap()
}

/// What `languages` read from a stand-in serving `player`: the transcript's language code,
/// whether it was generated, and the timed text's `lang` and `kind` as requested.
async fn picked(player: &str, codes: &[&str]) -> (String, bool, Option<String>, Option<String>) {
    let server = stand_in(player).await;
    let transcript = youtube(&server)
        .transcript(LINK, &languages(codes))
        .await
        .unwrap();
    let requests = requests_to(&server, "/api/timedtext").await;
    let request = requests.last().unwrap();
    (
        transcript.language_code,
        transcript.is_generated,
        query(request, "lang"),
        query(request, "kind"),
    )
}

#[test]
fn video_id_from_every_url_form() {
    let id = "dQw4w9WgXcQ";
    for link in [
        "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
        "https://youtube.com/watch?v=dQw4w9WgXcQ&t=42s",
        "https://m.youtube.com/watch?feature=share&v=dQw4w9WgXcQ",
        "http://www.youtube.com/watch?v=dQw4w9WgXcQ",
        "www.youtube.com/watch?v=dQw4w9WgXcQ",
        "https://youtu.be/dQw4w9WgXcQ?si=Ab12",
        "https://www.youtu.be/dQw4w9WgXcQ",
        "youtu.be/dQw4w9WgXcQ",
        "https://www.youtube.com/shorts/dQw4w9WgXcQ",
        "https://www.youtube.com/embed/dQw4w9WgXcQ?start=10",
        "https://www.youtube.com/live/dQw4w9WgXcQ?feature=share",
        "dQw4w9WgXcQ",
        "  dQw4w9WgXcQ\n",
    ] {
        assert_eq!(video_id(link), Ok(id.to_string()), "{link}");
    }
    for link in [
        "https://vimeo.com/123456789",
        "https://notyoutube.com/watch?v=dQw4w9WgXcQ",
        "ftp://youtu.be/dQw4w9WgXcQ",
        "https://www.youtube.com/@channel",
        "https://www.youtube.com/watch?v=short",
        "dQw4w9WgXc",
        "what does this video say?",
    ] {
        assert_eq!(
            video_id(link),
            Err(TranscriptError::NotAVideoLink(link.trim().to_string())),
            "{link}"
        );
    }
}

#[tokio::test]
async fn fetches_a_transcript_with_timestamps_and_language() {
    let server = stand_in(PLAYER).await;

    let transcript = youtube(&server).transcript(LINK, &[]).await.unwrap();

    let description = transcript.details.description.clone().unwrap();
    assert!(
        description.starts_with(
            "A made-up review of the Example Tablet.\nMore at https://example.com/tablet\n\nThis"
        ),
        "the page's full description, not its shortened metadata: {description}"
    );
    assert_eq!(
        transcript,
        Transcript {
            video_id: VIDEO.to_string(),
            details: VideoDetails {
                title: Some("Example Tablet Review - It’s Small".to_string()),
                description: Some(description),
                views: None,
                keywords: Some("Example,Review,Example Tablet,cheap tablet".to_string()),
                runtime: Some("PT5M17S".to_string()),
            },
            language: "English".to_string(),
            language_code: "en".to_string(),
            is_generated: false,
            snippets: vec![
                Snippet {
                    text: "This is the first line".to_string(),
                    start: 0.0,
                    duration: 1.54,
                },
                Snippet {
                    text: "and this is not the last one".to_string(),
                    start: 1.54,
                    duration: 4.16,
                },
                Snippet {
                    text: "that line had no words; this one does".to_string(),
                    start: 5.7,
                    duration: 3.239,
                },
            ],
        }
    );
    assert_eq!(
        transcript.timestamped_text(),
        "0:00 This is the first line\n\
         0:01 and this is not the last one\n\
         0:05 that line had no words; this one does"
    );
    assert_eq!(transcript.duration(), "0:08");
    assert_eq!(format_timestamp(3725.9), "1:02:05");

    let watch = requests_to(&server, "/watch").await;
    assert_eq!(watch.len(), 1);
    assert_eq!(query(&watch[0], "v").as_deref(), Some(VIDEO));
    assert_eq!(
        watch[0]
            .headers
            .get("accept-language")
            .and_then(|value| value.to_str().ok()),
        Some("en-US")
    );
    let player = requests_to(&server, "/youtubei/v1/player").await;
    assert_eq!(player.len(), 1);
    assert_eq!(query(&player[0], "key").as_deref(), Some(API_KEY_ON_PAGE));
    let body: Value = serde_json::from_slice(&player[0].body).unwrap();
    assert_eq!(
        body,
        json!({
            "context": {"client": {"clientName": "ANDROID", "clientVersion": "20.10.38"}},
            "videoId": VIDEO,
        })
    );
    let timed_text = requests_to(&server, "/api/timedtext").await;
    assert_eq!(timed_text.len(), 1);
    assert_eq!(query(&timed_text[0], "lang").as_deref(), Some("en"));
    assert_eq!(
        query(&timed_text[0], "fmt"),
        None,
        "the classic timed text, not srv3"
    );
}

#[test]
fn video_id_uses_url_paths_and_decoded_query_parameters() {
    for link in [
        "https://www.youtube.com/watch?v=dQw4w9WgXc%51",
        "https://www.youtube.com/watch?%76=dQw4w9WgXcQ",
        "https://www.youtube.com/watch?previous_v=aaaaaaaaaaa&v=dQw4w9WgXcQ",
        "https://youtu.be//dQw4w9WgXcQ",
        "https://www.youtube.com/shorts//dQw4w9WgXcQ",
    ] {
        assert_eq!(video_id(link), Ok("dQw4w9WgXcQ".to_string()), "{link}");
    }
    let link = "https://www.youtube.com/watch?previous_v=aaaaaaaaaaa";
    assert_eq!(
        video_id(link),
        Err(TranscriptError::NotAVideoLink(link.to_string()))
    );
}

#[tokio::test]
async fn a_truncated_transcript_is_retried_instead_of_returned() {
    for truncated in [
        r#"<transcript><text start="0">first</text><text start="1">cut off"#,
        r#"<transcript><text start="0">first</text>"#,
    ] {
        let server = stand_in(PLAYER).await;
        Mock::given(method("GET"))
            .and(path("/api/timedtext"))
            .respond_with(xml(truncated))
            .up_to_n_times(1)
            .with_priority(1)
            .mount(&server)
            .await;

        let transcript = youtube(&server).transcript(LINK, &[]).await.unwrap();
        assert_eq!(transcript.snippets.len(), 3);
        assert_eq!(requests_to(&server, "/api/timedtext").await.len(), 2);

        let server = stand_in_serving(html(WATCH), PLAYER, xml(truncated)).await;
        assert!(matches!(
            youtube(&server).transcript(LINK, &[]).await,
            Err(TranscriptError::Unparsable(_))
        ));
        assert_eq!(requests_to(&server, "/api/timedtext").await.len(), 3);
    }
}

#[tokio::test]
async fn a_consent_page_is_answered_with_the_consent_cookie() {
    let server = stand_in(PLAYER).await;
    Mock::given(method("GET"))
        .and(path("/watch"))
        .respond_with(html(CONSENT))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;

    let transcript = youtube(&server).transcript(LINK, &[]).await.unwrap();

    assert_eq!(transcript.snippets.len(), 3);
    let requests = server.received_requests().await.unwrap();
    assert_eq!(
        requests.len(),
        4,
        "the consent page, the page, the player, the text"
    );
    assert_eq!(requests[0].headers.get("cookie"), None);
    for request in &requests[1..] {
        assert_eq!(
            request
                .headers
                .get("cookie")
                .and_then(|value| value.to_str().ok()),
            Some("CONSENT=YES+cb.20210328-17-p0.de+FX+119"),
            "{}",
            request.url
        );
    }

    for consent in [CONSENT, CONSENT_INVALID] {
        let server = stand_in_serving(html(consent), PLAYER, xml(TRANSCRIPT)).await;
        assert_eq!(
            youtube(&server).transcript(LINK, &[]).await,
            Err(TranscriptError::ConsentFailed)
        );
    }
}

#[tokio::test]
async fn manual_captions_before_generated() {
    assert_eq!(
        picked(PLAYER, &["en"]).await,
        ("en".to_string(), false, Some("en".to_string()), None)
    );

    let generated_english_only =
        player_keeping(|track| language_code(track) != "en" || is_generated(track));
    let server = stand_in(&generated_english_only).await;
    let transcript = youtube(&server)
        .transcript(LINK, &languages(&["en"]))
        .await
        .unwrap();
    assert_eq!(transcript.language, "English (auto-generated)");
    assert!(transcript.is_generated);
    let requests = requests_to(&server, "/api/timedtext").await;
    assert_eq!(query(&requests[0], "kind").as_deref(), Some("asr"));
}

#[tokio::test]
async fn the_requested_language_then_english_then_any() {
    assert_eq!(
        picked(PLAYER, &["de"]).await,
        ("de".to_string(), false, Some("de".to_string()), None),
        "the requested language"
    );
    assert_eq!(
        picked(PLAYER, &["xx", "ja"]).await,
        ("ja".to_string(), false, Some("ja".to_string()), None),
        "the first requested language the video has"
    );
    assert_eq!(
        picked(PLAYER, &["xx"]).await,
        ("en".to_string(), false, Some("en".to_string()), None),
        "English when the video has no requested language"
    );
    let no_english = player_keeping(|track| language_code(track) != "en");
    assert_eq!(
        picked(&no_english, &["xx"]).await,
        ("zh".to_string(), false, Some("zh".to_string()), None),
        "the first listed language when there is no English"
    );
    let generated_only = player_keeping(is_generated);
    assert_eq!(
        picked(&generated_only, &[]).await,
        (
            "en".to_string(),
            true,
            Some("en".to_string()),
            Some("asr".to_string())
        ),
        "a generated transcript when there is no other"
    );
}

#[tokio::test]
async fn a_failed_fetch_is_tried_three_times() {
    let server = stand_in(PLAYER).await;
    Mock::given(method("GET"))
        .and(path("/api/timedtext"))
        .respond_with(ResponseTemplate::new(500))
        .up_to_n_times(2)
        .with_priority(1)
        .mount(&server)
        .await;

    let transcript = youtube(&server).transcript(LINK, &[]).await.unwrap();

    assert_eq!(transcript.snippets.len(), 3);
    assert_eq!(requests_to(&server, "/api/timedtext").await.len(), 3);
    assert_eq!(
        requests_to(&server, "/youtubei/v1/player").await.len(),
        3,
        "each try lists the tracks again"
    );

    let server = stand_in_serving(html(WATCH), PLAYER, ResponseTemplate::new(503)).await;
    assert_eq!(
        youtube(&server).transcript(LINK, &[]).await,
        Err(TranscriptError::RequestFailed(
            "YouTube answered 503 Service Unavailable".to_string()
        ))
    );
    assert_eq!(requests_to(&server, "/api/timedtext").await.len(), 3);

    let server = stand_in(PLAYER_VIDEO_UNAVAILABLE).await;
    assert_eq!(
        youtube(&server).transcript(LINK, &[]).await,
        Err(TranscriptError::VideoUnavailable)
    );
    assert_eq!(
        requests_to(&server, "/youtubei/v1/player").await.len(),
        1,
        "what the first listing finds is final"
    );
}

#[tokio::test]
async fn transcripts_disabled_says_so_and_suggests_the_video_page() {
    for player in [PLAYER_TRANSCRIPTS_DISABLED, PLAYER_TRANSCRIPTS_DISABLED2] {
        let server = stand_in(player).await;
        let error = youtube(&server).transcript(LINK, &[]).await.unwrap_err();
        assert_eq!(error, TranscriptError::TranscriptsDisabled);
        let message = error.to_string();
        assert!(
            message.contains("Transcripts are disabled for this video."),
            "{message}"
        );
        assert!(
            message.contains("video page") && message.contains("subtitles"),
            "{message}"
        );
        assert_eq!(requests_to(&server, "/api/timedtext").await.len(), 0);
    }
}

#[tokio::test]
async fn an_unavailable_or_private_video_asks_to_check_the_link() {
    let mut private: Value = serde_json::from_str(PLAYER_UNPLAYABLE).unwrap();
    private["playabilityStatus"]["status"] = json!("LOGIN_REQUIRED");
    private["playabilityStatus"]["reason"] = json!("This video is private");
    let cases = [
        (
            PLAYER_VIDEO_UNAVAILABLE.to_string(),
            TranscriptError::VideoUnavailable,
            vec!["no longer available"],
        ),
        (
            PLAYER_UNPLAYABLE.to_string(),
            TranscriptError::VideoUnplayable {
                reason: Some("Custom Reason".to_string()),
                details: vec!["Sub Reason 1".to_string(), "Sub Reason 2".to_string()],
            },
            vec!["Custom Reason", "Sub Reason 1", "Sub Reason 2"],
        ),
        (
            private.to_string(),
            TranscriptError::VideoUnplayable {
                reason: Some("This video is private".to_string()),
                details: vec!["Sub Reason 1".to_string(), "Sub Reason 2".to_string()],
            },
            vec!["This video is private"],
        ),
    ];
    for (player, expected, relayed) in cases {
        let server = stand_in(&player).await;
        let error = youtube(&server).transcript(LINK, &[]).await.unwrap_err();
        assert_eq!(error, expected);
        let message = error.to_string();
        for part in relayed {
            assert!(message.contains(part), "{message}");
        }
        assert!(
            message.contains("Check that the link is right."),
            "{message}"
        );
    }

    let server = stand_in(PLAYER).await;
    let error = youtube(&server)
        .transcript("https://vimeo.com/123456789", &[])
        .await
        .unwrap_err();
    assert_eq!(
        error,
        TranscriptError::NotAVideoLink("https://vimeo.com/123456789".to_string())
    );
    assert!(error.to_string().contains("Check that the link is right."));
    assert_eq!(server.received_requests().await.unwrap().len(), 0);
}

#[tokio::test]
async fn a_blocked_request_says_youtube_refused() {
    let cases = [
        (
            "the player asks to sign in to prove it is no bot",
            stand_in(PLAYER_REQUEST_BLOCKED).await,
            TranscriptError::RequestBlocked,
        ),
        (
            "the watch page asks to prove a person is there",
            stand_in_serving(html(TOO_MANY_REQUESTS), PLAYER, xml(TRANSCRIPT)).await,
            TranscriptError::RequestBlocked,
        ),
        (
            "the watch page answers too many requests",
            stand_in_serving(ResponseTemplate::new(429), PLAYER, xml(TRANSCRIPT)).await,
            TranscriptError::RequestBlocked,
        ),
        (
            "the timed text answers too many requests",
            stand_in_serving(html(WATCH), PLAYER, ResponseTemplate::new(429)).await,
            TranscriptError::RequestBlocked,
        ),
        (
            "the caption track needs a proof-of-origin token",
            stand_in(PLAYER_PO_TOKEN_REQUIRED).await,
            TranscriptError::PoTokenRequired,
        ),
    ];
    for (case, server, expected) in cases {
        let error = youtube(&server)
            .transcript(LINK, &languages(&["en"]))
            .await
            .unwrap_err();
        assert_eq!(error, expected, "{case}");
        let message = error.to_string();
        assert!(
            message.starts_with("YouTube refused the request"),
            "{case}: {message}"
        );
    }
}

#[tokio::test]
async fn an_empty_transcript_is_retried_without_a_language() {
    let server = stand_in(PLAYER).await;
    Mock::given(method("GET"))
        .and(path("/api/timedtext"))
        .and(query_param("lang", "de"))
        .respond_with(xml(EMPTY_TRANSCRIPT))
        .with_priority(1)
        .mount(&server)
        .await;

    let transcript = youtube(&server)
        .transcript(LINK, &languages(&["de"]))
        .await
        .unwrap();

    assert_eq!(transcript.language_code, "en");
    assert_eq!(transcript.snippets.len(), 3);
    let asked: Vec<Option<String>> = requests_to(&server, "/api/timedtext")
        .await
        .iter()
        .map(|request| query(request, "lang"))
        .collect();
    assert_eq!(asked, vec![Some("de".to_string()), Some("en".to_string())]);

    let server = stand_in_serving(html(WATCH), PLAYER, xml(EMPTY_TRANSCRIPT)).await;
    let error = youtube(&server)
        .transcript(LINK, &languages(&["de"]))
        .await
        .unwrap_err();
    assert_eq!(error, TranscriptError::EmptyTranscript);
    assert!(
        error
            .to_string()
            .contains("likely has transcripts disabled"),
        "{error}"
    );
    assert_eq!(requests_to(&server, "/api/timedtext").await.len(), 2);

    let server = stand_in_serving(html(WATCH), PLAYER, xml(EMPTY_TRANSCRIPT)).await;
    assert_eq!(
        youtube(&server).transcript(LINK, &[]).await,
        Err(TranscriptError::EmptyTranscript)
    );
    assert_eq!(
        requests_to(&server, "/api/timedtext").await.len(),
        1,
        "no language was asked for, so there is nothing to drop"
    );
}
