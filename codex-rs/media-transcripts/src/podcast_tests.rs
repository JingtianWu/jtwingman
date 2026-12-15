use pretty_assertions::assert_eq;
use serde_json::json;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::method;
use wiremock::matchers::path;
use wiremock::matchers::query_param;

use super::*;

const VTT: &str = "text/vtt";
const JSON: &str = "application/json";
const SRT: &str = "application/x-subrip";
const HTML: &str = "text/html";
const PLAIN: &str = "text/plain";

/// The stand-in server answers `route` with `body` of `content_type`.
async fn serve(server: &MockServer, route: &str, body: impl Into<Vec<u8>>, content_type: &str) {
    Mock::given(method("GET"))
        .and(path(route))
        .respond_with(ResponseTemplate::new(200).set_body_raw(body.into(), content_type))
        .mount(server)
        .await;
}

/// The stand-in server would answer `route`, but must never be asked for it.
async fn never(server: &MockServer, route: &str) {
    Mock::given(method("GET"))
        .and(path(route))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw("WEBVTT\n\n00:00.000 --> 00:01.000\nWrong.\n", VTT),
        )
        .expect(0)
        .mount(server)
        .await;
}

/// A feed of `items`.
fn feed(items: &[String]) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0" xmlns:podcast="https://podcastindex.org/namespace/1.0">
<channel><title>A show</title>
{}
</channel></rss>"#,
        items.join("\n")
    )
}

/// An episode titled `title` publishing each of `transcripts`, a link and its MIME type.
fn item(title: &str, transcripts: &[(String, &str)]) -> String {
    let tags = transcripts
        .iter()
        .map(|(url, mime)| format!(r#"<podcast:transcript url="{url}" type="{mime}" />"#))
        .collect::<String>();
    format!("<item><title>{title}</title>{tags}</item>")
}

/// A one-cue WebVTT transcript saying `text`.
fn vtt(text: &str) -> String {
    format!("WEBVTT\n\n00:00.000 --> 00:01.000\n{text}\n")
}

/// What a one-cue transcript from [`vtt`] reads as.
fn one_cue(title: &str, text: &str) -> EpisodeTranscript {
    EpisodeTranscript {
        title: Some(title.to_string()),
        transcript_type: VTT.to_string(),
        entries: vec![Entry::timed(text.to_string(), Some(0), Some(1000))],
    }
}

/// An answer from Apple's directory with `results`.
fn directory(results: serde_json::Value) -> Vec<u8> {
    json!({"resultCount": 1, "results": results})
        .to_string()
        .into_bytes()
}

fn podcasts(server: &MockServer) -> Podcasts {
    Podcasts::at(*server.address())
}

/// With a feed link, the newest episode with a transcript is read, or the episode whose title
/// matches the one asked for once both are normalised; the result names the episode and the
/// transcript's type.
#[tokio::test]
async fn reads_an_episodes_published_transcript_from_its_feed() {
    let server = MockServer::start().await;
    let base = server.uri();
    let items = [
        item("Newest, with no transcript", &[]),
        item("Episode two", &[(format!("{base}/two.vtt"), VTT)]),
        item(
            "<![CDATA[Épisode one]]>",
            &[(format!("{base}/one.srt"), SRT)],
        ),
    ];
    serve(&server, "/feed.xml", feed(&items), "application/rss+xml").await;
    serve(
        &server,
        "/two.vtt",
        "WEBVTT\n\n00:00.000 --> 00:02.000\nHello from episode two.\n",
        VTT,
    )
    .await;
    serve(
        &server,
        "/one.srt",
        "1\n00:00:01,000 --> 00:00:03,500\nHello from episode one.\n",
        SRT,
    )
    .await;
    let link = format!("{base}/feed.xml");

    let newest = podcasts(&server).transcript(&link, None).await;
    let named = podcasts(&server)
        .transcript(&link, Some("episode ONE"))
        .await;

    assert_eq!(
        (newest, named),
        (
            Ok(EpisodeTranscript {
                title: Some("Episode two".to_string()),
                transcript_type: VTT.to_string(),
                entries: vec![Entry::timed(
                    "Hello from episode two.".to_string(),
                    Some(0),
                    Some(2000)
                )],
            }),
            Ok(EpisodeTranscript {
                title: Some("Épisode one".to_string()),
                transcript_type: SRT.to_string(),
                entries: vec![Entry::timed(
                    "Hello from episode one.".to_string(),
                    Some(1000),
                    Some(3500)
                )],
            }),
        )
    );
}

/// How each format reads: WebVTT voices and SubRip or HTML `Name: ` prefixes as speakers, JSON in
/// the Podcast Index shape and in the `text`/`start` shape, tags and character references
/// dropped, lines split mid-sentence joined; plain text as it is.
#[tokio::test]
async fn reads_vtt_json_srt_html_and_plain_transcripts() {
    let server = MockServer::start().await;
    let base = server.uri();
    let transcripts = [
        (
            "WebVTT",
            VTT,
            "/t.vtt",
            "WEBVTT\n\n00:00.000 --> 00:01.000\n<v Alice>Hello there.\n\n\
             00:01.000 --> 00:02.500 align:start\n<v Alice>How are you?\n\n\
             00:02.500 --> 00:04.000\n<v.loud Bob>Fine, <i>thanks</i> &amp; you?\n"
                .to_string(),
        ),
        (
            "Podcast Index JSON",
            JSON,
            "/index.json",
            json!({"version": "1.0.0", "segments": [
                {"speaker": "Alice", "startTime": 0.5, "endTime": 2, "body": "Hello there."},
                {"speaker": "Bob", "startTime": 2, "endTime": 3.25, "body": "Hi Alice."},
            ]})
            .to_string(),
        ),
        (
            "Other JSON",
            JSON,
            "/other.json",
            json!({"segments": [{"start": 1.5, "end": 3, "text": "Hello from the other shape."}]})
                .to_string(),
        ),
        (
            "SubRip",
            SRT,
            "/t.srt",
            "1\n00:00:00,000 --> 00:00:01,000\nSpeaker 1: <i>Hello</i> there,\n\n\
             2\n00:00:01,000 --> 00:00:02,000\nand welcome.\n"
                .to_string(),
        ),
        (
            "HTML",
            HTML,
            "/t.html",
            "<p>Alice: Hello there.</p>\n<p><!-- a note --><b>Bob</b>: Hi &amp; welcome.</p>"
                .to_string(),
        ),
        (
            "Plain",
            PLAIN,
            "/t.txt",
            "  This is the whole transcript.\nIt has two lines.\n".to_string(),
        ),
    ];
    let mut items = Vec::new();
    for (title, mime, route, body) in &transcripts {
        serve(&server, route, body.clone(), mime).await;
        items.push(item(title, &[(format!("{base}{route}"), *mime)]));
    }
    serve(&server, "/feed.xml", feed(&items), "application/rss+xml").await;

    let mut read = Vec::new();
    for (title, ..) in &transcripts {
        let transcript = podcasts(&server)
            .transcript(&format!("{base}/feed.xml"), Some(*title))
            .await
            .map(|transcript| {
                (
                    transcript.transcript_type.clone(),
                    transcript.timestamped_text(),
                    transcript.length(),
                )
            });
        read.push(transcript);
    }

    let read_as = |mime: &str, text: &str, length: Option<&str>| {
        Ok((
            mime.to_string(),
            text.to_string(),
            length.map(str::to_string),
        ))
    };
    assert_eq!(
        read,
        vec![
            read_as(
                VTT,
                "0:00 Alice: Hello there.\n0:01 How are you?\n0:02 Bob: Fine, thanks & you?",
                Some("0:04")
            ),
            read_as(
                JSON,
                "0:00 Alice: Hello there.\n0:02 Bob: Hi Alice.",
                Some("0:03")
            ),
            read_as(JSON, "0:01 Hello from the other shape.", Some("0:03")),
            read_as(
                SRT,
                "0:00 Speaker 1: Hello there, and welcome.",
                Some("0:02")
            ),
            read_as(HTML, "Alice: Hello there.\nBob: Hi & welcome.", None),
            read_as(
                PLAIN,
                "This is the whole transcript.\nIt has two lines.",
                None
            ),
        ]
    );
}

/// An episode's transcripts are tried WebVTT, JSON, SubRip, HTML, then plain text, whatever the
/// feed's order; one that fails to load or to parse, or HTML that is a web page, gives way to the
/// next of the same episode, never to another episode's.
#[tokio::test]
async fn prefers_vtt_then_json_srt_html_and_falls_through_on_failure() {
    let server = MockServer::start().await;
    let base = server.uri();
    let url = |route: &str| format!("{base}{route}");

    // Every format offered: WebVTT is read and nothing else is asked for.
    serve(&server, "/order.vtt", vtt("The WebVTT one."), VTT).await;
    for route in ["/order.html", "/order.srt", "/order.json"] {
        never(&server, route).await;
    }
    let order = item(
        "All formats",
        &[
            (url("/order.html"), HTML),
            (url("/order.srt"), SRT),
            (url("/order.json"), JSON),
            (url("/order.vtt"), VTT),
        ],
    );
    serve(&server, "/order.xml", feed(&[order]), "application/rss+xml").await;

    // A missing WebVTT file and unreadable JSON give way to SubRip.
    Mock::given(method("GET"))
        .and(path("/fall.json"))
        .respond_with(ResponseTemplate::new(200).set_body_raw("not json", JSON))
        .expect(1)
        .mount(&server)
        .await;
    serve(
        &server,
        "/fall.srt",
        "1\n00:00:00,000 --> 00:00:01,000\nThe SubRip one.\n",
        SRT,
    )
    .await;
    let fall = item(
        "Falls through",
        &[
            (url("/fall.srt"), SRT),
            (url("/fall.json"), JSON),
            (url("/missing.vtt"), VTT),
        ],
    );
    serve(&server, "/fall.xml", feed(&[fall]), "application/rss+xml").await;

    // HTML with a script is a web page, so plain text is read.
    let web_page = "<script>location = 'https://example.com'</script><p>Text</p>";
    serve(&server, "/web.html", web_page, HTML).await;
    serve(&server, "/web.txt", "The plain one.", PLAIN).await;
    let script = item(
        "Web page",
        &[(url("/web.txt"), PLAIN), (url("/web.html"), HTML)],
    );
    serve(
        &server,
        "/script.xml",
        feed(&[script]),
        "application/rss+xml",
    )
    .await;

    // The newest episode's transcripts all fail: an older episode's is not read instead.
    never(&server, "/older.vtt").await;
    let broken = [
        item(
            "Newest",
            &[(url("/missing.vtt"), VTT), (url("/web.html"), HTML)],
        ),
        item("Older", &[(url("/older.vtt"), VTT)]),
    ];
    serve(&server, "/broken.xml", feed(&broken), "application/rss+xml").await;

    let mut read = Vec::new();
    for route in ["/order.xml", "/fall.xml", "/script.xml"] {
        read.push(
            podcasts(&server)
                .transcript(&url(route), None)
                .await
                .map(|transcript| {
                    (
                        transcript.transcript_type.clone(),
                        transcript.timestamped_text(),
                    )
                }),
        );
    }
    let broken = podcasts(&server)
        .transcript(&url("/broken.xml"), None)
        .await;

    assert_eq!(
        (read, broken),
        (
            vec![
                Ok((VTT.to_string(), "0:00 The WebVTT one.".to_string())),
                Ok((SRT.to_string(), "0:00 The SubRip one.".to_string())),
                Ok((PLAIN.to_string(), "The plain one.".to_string())),
            ],
            Err(PodcastError::TranscriptUnreadable(format!(
                "text/vtt: {base}/missing.vtt answered 404 Not Found; \
                 text/html: it is a web page with a script, not a transcript"
            ))),
        )
    );
}

/// An Apple Podcasts link's show is looked up in Apple's directory: its feed, and the episode by
/// the link's `i=` id, or the newest by release date without one; an id the show doesn't list is
/// not taken for another episode.
#[tokio::test]
async fn an_apple_podcasts_link_reads_the_feed_found_by_itunes_lookup() {
    let server = MockServer::start().await;
    let base = server.uri();
    Mock::given(method("GET"))
        .and(path("/lookup"))
        .and(query_param("id", "111"))
        .and(query_param("entity", "podcastEpisode"))
        .and(query_param("limit", "200"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            directory(json!([
                {"wrapperType": "track", "kind": "podcast", "feedUrl": format!("{base}/apple.xml")},
                {"wrapperType": "podcastEpisode", "trackId": 222, "trackName": "Older episode",
                 "releaseDate": "2026-01-01T00:00:00Z"},
                {"wrapperType": "podcastEpisode", "trackId": 333, "trackName": "Newest episode",
                 "releaseDate": "2026-02-01T00:00:00Z"},
            ])),
            "text/javascript; charset=utf-8",
        ))
        .mount(&server)
        .await;
    let items = [
        item("Newest episode", &[(format!("{base}/newest.vtt"), VTT)]),
        item("Older episode", &[(format!("{base}/older.vtt"), VTT)]),
    ];
    serve(&server, "/apple.xml", feed(&items), "application/rss+xml").await;
    serve(&server, "/newest.vtt", vtt("This is the newest."), VTT).await;
    serve(&server, "/older.vtt", vtt("This is the older one."), VTT).await;
    let show = "https://podcasts.apple.com/us/podcast/a-show/id111";

    let mut read = Vec::new();
    for link in [
        format!("{show}?i=222"),
        show.to_string(),
        format!("{show}?i=999"),
    ] {
        read.push(podcasts(&server).transcript(&link, None).await);
    }

    assert_eq!(
        read,
        vec![
            Ok(one_cue("Older episode", "This is the older one.")),
            Ok(one_cue("Newest episode", "This is the newest.")),
            Err(PodcastError::AppleEpisodeNotFound),
        ]
    );
}

/// A Spotify link's embed page names the show and the episode; Apple's search finds the show's
/// feed, an exact match of the normalised name before the first result; a page asking for a
/// captcha says Spotify refused.
#[tokio::test]
async fn a_spotify_link_reads_the_feed_found_by_itunes_search() {
    let server = MockServer::start().await;
    let base = server.uri();
    let embed = |show: &str, episode: &str| {
        let data = json!({"props": {"pageProps": {"state": {"data": {"entity":
            {"title": episode, "subtitle": show}}}}}});
        format!(
            r#"<html><body><script id="__NEXT_DATA__" type="application/json">{data}</script></body></html>"#
        )
    };
    serve(
        &server,
        "/embed/episode/abc123",
        embed("Café Ünicode", "Episode 1"),
        "text/html",
    )
    .await;
    serve(
        &server,
        "/embed/episode/def456",
        embed("Other Show", "Episode 9"),
        "text/html",
    )
    .await;
    serve(
        &server,
        "/embed/episode/blocked1",
        "<html><head><title>Attention Required! | Cloudflare</title></head>\
         <body>Please complete the captcha.</body></html>",
        "text/html",
    )
    .await;
    let search = |term: &str, results: serde_json::Value| {
        Mock::given(method("GET"))
            .and(path("/search"))
            .and(query_param("term", term))
            .and(query_param("media", "podcast"))
            .and(query_param("entity", "podcast"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(directory(results), JSON))
    };
    search(
        "Café Ünicode",
        json!([
            {"collectionName": "Cafe Unicode Something", "feedUrl": format!("{base}/wrong.xml")},
            {"collectionName": "Cafe Unicode", "feedUrl": format!("{base}/right.xml")},
        ]),
    )
    .mount(&server)
    .await;
    search(
        "Other Show",
        json!([{"collectionName": "Not it", "feedUrl": format!("{base}/first.xml")}]),
    )
    .mount(&server)
    .await;
    never(&server, "/wrong.xml").await;
    let right = item("Episode 1", &[(format!("{base}/right.vtt"), VTT)]);
    serve(&server, "/right.xml", feed(&[right]), "application/rss+xml").await;
    serve(&server, "/right.vtt", vtt("The right show."), VTT).await;
    let first = item("Episode 9", &[(format!("{base}/first.vtt"), VTT)]);
    serve(&server, "/first.xml", feed(&[first]), "application/rss+xml").await;
    serve(&server, "/first.vtt", vtt("The first result."), VTT).await;

    let mut read = Vec::new();
    for episode in ["abc123", "def456", "blocked1"] {
        let link = format!("https://open.spotify.com/episode/{episode}?si=share");
        read.push(podcasts(&server).transcript(&link, None).await);
    }

    assert_eq!(
        read,
        vec![
            Ok(one_cue("Episode 1", "The right show.")),
            Ok(one_cue("Episode 9", "The first result.")),
            Err(PodcastError::SpotifyRefused),
        ]
    );
}

/// An episode whose feed publishes no transcript, or a title the feed has no episode of, says
/// that the feed publishes no transcript; the episode's audio is never fetched. A page that is
/// not a feed says so.
#[tokio::test]
async fn an_episode_without_a_published_transcript_says_so() {
    let server = MockServer::start().await;
    let base = server.uri();
    never(&server, "/episode.mp3").await;
    never(&server, "/has-one.vtt").await;
    let audio_only = format!(
        r#"<item><title>Only audio</title><enclosure url="{base}/episode.mp3" type="audio/mpeg" /></item>"#
    );
    serve(
        &server,
        "/audio.xml",
        feed(&[audio_only]),
        "application/rss+xml",
    )
    .await;
    let tagged = [
        item("Has one", &[(format!("{base}/has-one.vtt"), VTT)]),
        item("Bare", &[]),
    ];
    serve(&server, "/tagged.xml", feed(&tagged), "application/rss+xml").await;
    Mock::given(method("GET"))
        .and(path("/lookup"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            directory(json!([
                {"wrapperType": "track", "kind": "podcast", "feedUrl": format!("{base}/audio.xml")},
                {"wrapperType": "podcastEpisode", "trackId": 7, "trackName": "Only audio"},
            ])),
            JSON,
        ))
        .mount(&server)
        .await;
    serve(
        &server,
        "/page.html",
        "<html><body><p>Listen to our show!</p></body></html>",
        "text/html",
    )
    .await;

    let podcasts = podcasts(&server);
    let read = vec![
        podcasts
            .transcript(&format!("{base}/audio.xml"), None)
            .await,
        podcasts
            .transcript(&format!("{base}/tagged.xml"), Some("Bare"))
            .await,
        podcasts
            .transcript(&format!("{base}/tagged.xml"), Some("No such episode"))
            .await,
        podcasts
            .transcript("https://podcasts.apple.com/us/podcast/a/id1?i=7", None)
            .await,
        podcasts
            .transcript(&format!("{base}/page.html"), None)
            .await,
    ];

    assert_eq!(
        (read, PodcastError::NoTranscript.to_string()),
        (
            vec![
                Err(PodcastError::NoTranscript),
                Err(PodcastError::NoTranscript),
                Err(PodcastError::NoTranscript),
                Err(PodcastError::NoTranscript),
                Err(PodcastError::NotAFeed),
            ],
            "The podcast's feed publishes no transcript for this episode, and JT reads only published transcripts."
                .to_string(),
        )
    );
}

/// Feeds and transcripts are read through the public-only reader: a loopback address, a name
/// that resolves to one, a redirect to a private address and a private feed from Apple's
/// directory are each refused before anything is fetched from them.
#[tokio::test]
async fn feed_and_transcript_hosts_must_be_public() {
    let server = MockServer::start().await;
    let base = server.uri();
    let port = server.address().port();
    never(&server, "/local.vtt").await;
    let local = item(
        "Local",
        &[(format!("http://localhost:{port}/local.vtt"), VTT)],
    );
    serve(&server, "/local.xml", feed(&[local]), "application/rss+xml").await;
    Mock::given(method("GET"))
        .and(path("/moved.vtt"))
        .respond_with(ResponseTemplate::new(302).insert_header("Location", "http://10.0.0.1/t.vtt"))
        .mount(&server)
        .await;
    let moved = item("Moved", &[(format!("{base}/moved.vtt"), VTT)]);
    serve(&server, "/moved.xml", feed(&[moved]), "application/rss+xml").await;
    Mock::given(method("GET"))
        .and(path("/lookup"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            directory(json!([
                {"wrapperType": "track", "kind": "podcast", "feedUrl": "http://192.168.1.1/feed.xml"},
                {"wrapperType": "podcastEpisode", "trackId": 5, "trackName": "Ep"},
            ])),
            JSON,
        ))
        .mount(&server)
        .await;
    never(&server, "/public-only.xml").await;

    let loopback = podcasts(&server)
        .transcript("http://127.0.0.1:9/feed.xml", None)
        .await;
    let without_stand_in = Podcasts::new()
        .transcript(&format!("{base}/public-only.xml"), None)
        .await;
    let resolved = podcasts(&server)
        .transcript(&format!("{base}/local.xml"), None)
        .await;
    let redirected = podcasts(&server)
        .transcript(&format!("{base}/moved.xml"), None)
        .await;
    let apple = podcasts(&server)
        .transcript("https://podcasts.apple.com/us/podcast/a/id5?i=5", None)
        .await;

    let resolved_to_loopback = match &resolved {
        Err(PodcastError::TranscriptUnreadable(why)) => why.starts_with(&format!(
            "text/vtt: http://localhost:{port}/local.vtt is not a public address: "
        )),
        _ => false,
    };
    assert_eq!(
        (
            loopback,
            without_stand_in,
            resolved_to_loopback,
            redirected,
            apple
        ),
        (
            Err(PodcastError::FeedUnreadable(
                "http://127.0.0.1:9/feed.xml is not a public address: 127.0.0.1 is loopback"
                    .to_string()
            )),
            Err(PodcastError::FeedUnreadable(format!(
                "{base}/public-only.xml is not a public address: 127.0.0.1 is loopback"
            ))),
            true,
            Err(PodcastError::TranscriptUnreadable(
                "text/vtt: http://10.0.0.1/t.vtt is not a public address: 10.0.0.1 is private"
                    .to_string()
            )),
            Err(PodcastError::FeedUnreadable(
                "http://192.168.1.1/feed.xml is not a public address: 192.168.1.1 is private"
                    .to_string()
            )),
        ),
        "{resolved:?}"
    );
}

/// A transcript larger than 5 MiB is refused, while the feed it is listed in may be larger.
#[tokio::test]
async fn an_oversized_transcript_is_refused() {
    let server = MockServer::start().await;
    let base = server.uri();
    let mut big = vtt("Too long.").into_bytes();
    big.resize(MAX_TRANSCRIPT_BYTES + 1, b'a');
    serve(&server, "/big.vtt", big, VTT).await;
    serve(&server, "/small.vtt", vtt("Short enough."), VTT).await;
    let padding = format!("<!-- {} -->", "x".repeat(6 * 1024 * 1024));
    let items = [
        padding,
        item("Big", &[(format!("{base}/big.vtt"), VTT)]),
        item("Small", &[(format!("{base}/small.vtt"), VTT)]),
    ];
    serve(&server, "/feed.xml", feed(&items), "application/rss+xml").await;
    let link = format!("{base}/feed.xml");

    let big = podcasts(&server).transcript(&link, Some("Big")).await;
    let small = podcasts(&server).transcript(&link, Some("Small")).await;

    assert_eq!(
        (big, small),
        (
            Err(PodcastError::TranscriptUnreadable(format!(
                "text/vtt: {base}/big.vtt is larger than 5 MB"
            ))),
            Ok(one_cue("Small", "Short enough.")),
        )
    );
}

/// A page is a podcast's by its host: a podcast app, directory or hosting service and their
/// subdomains, Amazon Music's podcasts and a Xiaoyuzhou episode. A video site's page, such as
/// Bilibili's, and an ordinary web page are not.
#[test]
fn a_podcasts_page_is_known_by_its_host() {
    let links = [
        "https://open.spotify.com/episode/7makk4oTQel546B0PZlDM5",
        "https://open.spotify.com/show/abc123",
        "https://podcasts.apple.com/us/podcast/foo/id123456789",
        "https://subdomain.simplecast.com/episodes/foo",
        "https://www.podbean.com/ew/pb-abcde-12345",
        "https://music.amazon.co.uk/podcasts/foo",
        "https://www.xiaoyuzhoufm.com/episode/6a55a96dca0de6c44ae6bb29",
        "https://music.amazon.co.uk/music/foo",
        "https://www.xiaoyuzhoufm.com/podcast/foo",
        "https://notsimplecast.com/episodes/foo",
        "https://www.bilibili.com/video/BV1GJ411x7h7",
        "https://example.com/podcast",
        "bad url",
    ];

    let hosts = links
        .iter()
        .map(|link| (*link, is_podcast_host(link)))
        .collect::<Vec<_>>();

    assert_eq!(
        hosts,
        vec![
            (
                "https://open.spotify.com/episode/7makk4oTQel546B0PZlDM5",
                true
            ),
            ("https://open.spotify.com/show/abc123", true),
            (
                "https://podcasts.apple.com/us/podcast/foo/id123456789",
                true
            ),
            ("https://subdomain.simplecast.com/episodes/foo", true),
            ("https://www.podbean.com/ew/pb-abcde-12345", true),
            ("https://music.amazon.co.uk/podcasts/foo", true),
            (
                "https://www.xiaoyuzhoufm.com/episode/6a55a96dca0de6c44ae6bb29",
                true
            ),
            ("https://music.amazon.co.uk/music/foo", false),
            ("https://www.xiaoyuzhoufm.com/podcast/foo", false),
            ("https://notsimplecast.com/episodes/foo", false),
            ("https://www.bilibili.com/video/BV1GJ411x7h7", false),
            ("https://example.com/podcast", false),
            ("bad url", false),
        ]
    );
}
