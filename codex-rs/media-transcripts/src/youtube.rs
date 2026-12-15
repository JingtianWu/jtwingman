//! YouTube transcripts: a video's captions read from YouTube's own pages, with the video's page
//! details for a header.
//!
//! A read opens the video's watch page (giving consent to cookies when YouTube asks), takes the
//! page's API key, asks the player for the video's caption tracks, picks a track by language and
//! reads its timed text.

use std::error::Error as _;
use std::sync::Arc;
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use reqwest::Client;
use reqwest::StatusCode;
use reqwest::cookie::Jar;
use reqwest::header::ACCEPT_LANGUAGE;
use reqwest::header::CONTENT_TYPE;
use reqwest::header::HeaderMap;
use reqwest::header::HeaderValue;
use serde_json::Value;
use serde_json::json;
use url::Url;

use parse::decode_references;
use parse::page_details;
use parse::parse_transcript;

mod parse;

/// Where YouTube is.
const YOUTUBE: &str = "https://www.youtube.com";
/// The client the player is asked as.
const PLAYER_CLIENT_NAME: &str = "ANDROID";
const PLAYER_CLIENT_VERSION: &str = "20.10.38";
/// The language YouTube is asked to answer its pages in.
const PAGE_LANGUAGE: &str = "en-US";
/// The longest one request may take.
const TIMEOUT: Duration = Duration::from_secs(45);
/// The largest answer read, in bytes.
const MAX_ANSWER_BYTES: usize = 10 * 1024 * 1024;
/// How many times a transcript is fetched before its failure is final.
const FETCH_TRIES: usize = 3;
/// How long apart those tries are.
const RETRY_DELAY: Duration = Duration::from_secs(2);
/// The language tried after the requested ones, before any other.
const FALLBACK_LANGUAGE: &str = "en";
/// What marks YouTube's page asking for consent to cookies.
const CONSENT_FORM: &str = r#"action="https://consent.youtube.com/s""#;
/// What marks YouTube's page asking to prove a person is there.
const RECAPTCHA: &str = r#"class="g-recaptcha""#;
/// What in a caption track's address asks for a proof-of-origin token.
const PO_TOKEN_MARK: &str = "&exp=xpe";
/// The player's reasons that mean something other than an unplayable video.
const BOT_DETECTED: &str = "Sign in to confirm you’re not a bot";
const AGE_RESTRICTED: &str = "This video may be inappropriate for some users.";
const VIDEO_UNAVAILABLE: &str = "This video is unavailable";
/// The hosts whose links name a video.
const VIDEO_HOSTS: [&str; 5] = [
    "youtu.be",
    "www.youtu.be",
    "youtube.com",
    "www.youtube.com",
    "m.youtube.com",
];

#[expect(clippy::expect_used, reason = "the pattern is constant")]
static VIDEO_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9_-]{11}$").expect("video id pattern"));

#[expect(clippy::expect_used, reason = "the pattern is constant")]
static API_KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#""INNERTUBE_API_KEY":\s*"([a-zA-Z0-9_-]+)""#).expect("api key pattern")
});

#[expect(clippy::expect_used, reason = "the pattern is constant")]
static CONSENT_VALUE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"name="v" value="(.*?)""#).expect("consent value pattern"));

/// Why a video's transcript could not be read. Each says what the user can do about it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TranscriptError {
    /// The link names no YouTube video.
    #[error("{0} is not a YouTube video link. Check that the link is right.")]
    NotAVideoLink(String),
    /// The video has no caption tracks.
    #[error(
        "Transcripts are disabled for this video. Check whether the video page offers subtitles."
    )]
    TranscriptsDisabled,
    /// The video lists caption tracks, but none in any language.
    #[error("No transcript found for this video.")]
    NoTranscriptFound,
    /// The transcript read had no text, in the requested language and in any other.
    #[error("The video's transcript is empty: the video likely has transcripts disabled.")]
    EmptyTranscript,
    #[error("The video is no longer available. Check that the link is right.")]
    VideoUnavailable,
    /// The player won't play the video, such as a private one, for the reason it gives.
    #[error("{}", unplayable(reason.as_deref(), details))]
    VideoUnplayable {
        reason: Option<String>,
        details: Vec<String>,
    },
    #[error(
        "This video is age-restricted, so its transcript can't be read without signing in to YouTube."
    )]
    AgeRestricted,
    /// YouTube refused the requests from this network, as it does after too many of them.
    #[error(
        "YouTube refused the request: it is blocking requests from this network, which usually happens after too many requests. Try again later."
    )]
    RequestBlocked,
    /// YouTube asks for a proof-of-origin token to give the transcript.
    #[error(
        "YouTube refused the request: this video's transcript can't be read without a proof-of-origin token."
    )]
    PoTokenRequired,
    #[error("YouTube asked for consent to cookies, and giving it automatically failed.")]
    ConsentFailed,
    /// A request failed or YouTube answered with an error.
    #[error("The request to YouTube failed: {0}")]
    RequestFailed(String),
    /// YouTube answered with something that can't be read, as when its pages change.
    #[error("YouTube's answer could not be read: {0}")]
    Unparsable(String),
}

fn unplayable(reason: Option<&str>, details: &[String]) -> String {
    let mut message = format!(
        "The video can't be played: {}",
        reason.unwrap_or("YouTube gave no reason.")
    );
    if !details.is_empty() {
        message.push_str("\n\nAdditional details:");
        for detail in details {
            message.push_str(&format!("\n - {detail}"));
        }
    }
    message.push_str("\n\nCheck that the link is right.");
    message
}

/// A video's transcript, with the details its page shows.
#[derive(Debug, Clone, PartialEq)]
pub struct Transcript {
    pub video_id: String,
    pub details: VideoDetails,
    /// The transcript's language as YouTube names it, such as "English (auto-generated)".
    pub language: String,
    pub language_code: String,
    /// Whether YouTube generated the captions rather than someone writing them.
    pub is_generated: bool,
    /// The lines, in order, each with its time. Lines may overlap.
    pub snippets: Vec<Snippet>,
}

impl Transcript {
    /// How long the transcript runs, to the end of its last line, as `M:SS` or `H:MM:SS`.
    pub fn duration(&self) -> String {
        format_timestamp(
            self.snippets
                .last()
                .map_or(0.0, |last| last.start + last.duration),
        )
    }

    /// The transcript one line per snippet, each after its time.
    pub fn timestamped_text(&self) -> String {
        self.snippets
            .iter()
            .map(|snippet| format!("{} {}", format_timestamp(snippet.start), snippet.text))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// One line of a transcript.
#[derive(Debug, Clone, PartialEq)]
pub struct Snippet {
    pub text: String,
    /// When the line appears, in seconds from the start.
    pub start: f64,
    /// How long the line stays on screen, in seconds; not how long it is spoken.
    pub duration: f64,
}

/// What a video's watch page says about it, as far as it says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VideoDetails {
    pub title: Option<String>,
    pub description: Option<String>,
    pub views: Option<String>,
    pub keywords: Option<String>,
    /// How long the video runs, as the page gives it, such as `PT5M17S`.
    pub runtime: Option<String>,
}

/// A time in seconds as `M:SS`, or `H:MM:SS` from an hour on.
pub fn format_timestamp(seconds: f64) -> String {
    let total = seconds as u64;
    let (hours, rest) = (total / 3600, total % 3600);
    let (minutes, seconds) = (rest / 60, rest % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// The 11-character id of the video a link names: a watch, short, embed or live link on
/// youtube.com (with or without `www.` or `m.`), a youtu.be link, or a bare id.
pub fn video_id(link: &str) -> Result<String, TranscriptError> {
    let link = link.trim();
    if VIDEO_ID.is_match(link) {
        return Ok(link.to_string());
    }
    let not_a_video = || TranscriptError::NotAVideoLink(link.to_string());
    let address = youtube_address(link).ok_or_else(not_a_video)?;
    let mut parts = address.path().split('/').filter(|part| !part.is_empty());
    let first = parts.next();
    let id = if matches!(address.host_str(), Some("youtu.be" | "www.youtu.be")) {
        first.map(str::to_string)
    } else {
        match first {
            Some("watch") => address
                .query_pairs()
                .find(|(key, value)| key == "v" && !value.is_empty())
                .map(|(_, value)| value.into_owned()),
            Some("shorts" | "embed" | "live") => parts.next().map(str::to_string),
            _ => None,
        }
    };
    id.filter(|id| VIDEO_ID.is_match(id))
        .ok_or_else(not_a_video)
}

/// Whether `link` is a link to a page of YouTube's, a video's or any other.
pub fn is_youtube_link(link: &str) -> bool {
    youtube_address(link.trim()).is_some()
}

/// The address `link` names when it is an http or https link on youtube.com (with or without
/// `www.` or `m.`) or youtu.be; a link without a scheme is read as https.
fn youtube_address(link: &str) -> Option<Url> {
    let address = if link.contains("://") {
        Url::parse(link)
    } else {
        Url::parse(&format!("https://{link}"))
    }
    .ok()?;
    (matches!(address.scheme(), "http" | "https")
        && address
            .host_str()
            .is_some_and(|host| VIDEO_HOSTS.contains(&host)))
    .then_some(address)
}

/// Reads YouTube transcripts.
#[derive(Debug, Clone)]
pub struct YouTube {
    /// Where YouTube's pages are: YouTube itself, or a stand-in.
    base: Url,
    /// How long apart a failed fetch is tried again.
    retry_delay: Duration,
}

impl Default for YouTube {
    fn default() -> Self {
        Self::new()
    }
}

impl YouTube {
    /// Reads from YouTube.
    pub fn new() -> Self {
        #[expect(clippy::expect_used, reason = "the address is constant")]
        let base = Url::parse(YOUTUBE).expect("YouTube's address");
        Self::at(base)
    }

    /// Reads from a stand-in for YouTube at `base`, such as a test's server.
    pub fn at(base: Url) -> Self {
        Self {
            base,
            retry_delay: RETRY_DELAY,
        }
    }

    /// The transcript of the video `link` names, in the first of `languages` it has, else in
    /// English, else in the first language it lists. Hand-written captions come before generated
    /// ones in the same language. An empty transcript is read again with no language asked for.
    pub async fn transcript(
        &self,
        link: &str,
        languages: &[String],
    ) -> Result<Transcript, TranscriptError> {
        let video_id = video_id(link)?;
        let transcript = self.fetch(&video_id, languages).await?;
        if !transcript.snippets.is_empty() {
            return Ok(transcript);
        }
        if !languages.is_empty() {
            let transcript = self.fetch(&video_id, &[]).await?;
            if !transcript.snippets.is_empty() {
                return Ok(transcript);
            }
        }
        Err(TranscriptError::EmptyTranscript)
    }

    /// The video's transcript. What the first listing of its tracks finds wrong is final; a
    /// failure after it is tried again, up to [`FETCH_TRIES`] times in all.
    async fn fetch(
        &self,
        video_id: &str,
        languages: &[String],
    ) -> Result<Transcript, TranscriptError> {
        let session = Session::new(&self.base)?;
        let listing = session.list(video_id).await?;
        let mut failure = match session.read(video_id, &listing, languages).await {
            Ok(transcript) => return Ok(transcript),
            Err(error) => error,
        };
        for _ in 1..FETCH_TRIES {
            tokio::time::sleep(self.retry_delay).await;
            let attempt = match session.list(video_id).await {
                Ok(listing) => session.read(video_id, &listing, languages).await,
                Err(error) => Err(error),
            };
            match attempt {
                Ok(transcript) => return Ok(transcript),
                Err(error) => failure = error,
            }
        }
        Err(failure)
    }
}

/// One fetch's requests, which share their cookies, the consent cookie among them.
struct Session {
    client: Client,
    cookies: Arc<Jar>,
    base: Url,
}

/// A watch page, as it came and with its character references decoded.
struct WatchPage {
    html: String,
    decoded: String,
}

/// The caption tracks a video lists, each language once in each kind, in the order listed.
struct Listing {
    details: VideoDetails,
    written: Vec<Track>,
    generated: Vec<Track>,
}

#[derive(Debug)]
struct Track {
    url: String,
    language: String,
    language_code: String,
    is_generated: bool,
}

impl Listing {
    /// The track for the first of `languages` the video has, then English, then the first
    /// listed; in each language, hand-written before generated.
    fn find(&self, languages: &[String]) -> Option<&Track> {
        let first_listed = self
            .written
            .first()
            .or_else(|| self.generated.first())
            .map(|track| track.language_code.as_str());
        languages
            .iter()
            .map(String::as_str)
            .chain([FALLBACK_LANGUAGE])
            .chain(first_listed)
            .find_map(|code| {
                [&self.written, &self.generated]
                    .into_iter()
                    .find_map(|tracks| tracks.iter().find(|track| track.language_code == code))
            })
    }
}

impl Session {
    fn new(base: &Url) -> Result<Self, TranscriptError> {
        let cookies = Arc::new(Jar::default());
        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT_LANGUAGE, HeaderValue::from_static(PAGE_LANGUAGE));
        let client = Client::builder()
            .default_headers(headers)
            .cookie_provider(Arc::clone(&cookies))
            .timeout(TIMEOUT)
            .build()
            .map_err(failed)?;
        Ok(Self {
            client,
            cookies,
            base: base.clone(),
        })
    }

    /// The video's caption tracks, with its page's details.
    async fn list(&self, video_id: &str) -> Result<Listing, TranscriptError> {
        let page = self.watch_page(video_id).await?;
        let api_key = api_key(&page.decoded)?;
        let player = self.player(video_id, &api_key).await?;
        let (written, generated) = caption_tracks(&player)?;
        Ok(Listing {
            details: page_details(&page.html),
            written,
            generated,
        })
    }

    /// The video's transcript from the track `languages` pick.
    async fn read(
        &self,
        video_id: &str,
        listing: &Listing,
        languages: &[String],
    ) -> Result<Transcript, TranscriptError> {
        let track = listing
            .find(languages)
            .ok_or(TranscriptError::NoTranscriptFound)?;
        if track.url.contains(PO_TOKEN_MARK) {
            return Err(TranscriptError::PoTokenRequired);
        }
        let address = self.base.join(&track.url).map_err(|error| {
            TranscriptError::Unparsable(format!("the caption track's address: {error}"))
        })?;
        let response = self.client.get(address).send().await.map_err(failed)?;
        let xml = answer_text(response).await?;
        Ok(Transcript {
            video_id: video_id.to_string(),
            details: listing.details.clone(),
            language: track.language.clone(),
            language_code: track.language_code.clone(),
            is_generated: track.is_generated,
            snippets: parse_transcript(&xml)?,
        })
    }

    /// The video's watch page, past YouTube's question about cookies.
    async fn watch_page(&self, video_id: &str) -> Result<WatchPage, TranscriptError> {
        let page = self.watch_html(video_id).await?;
        if !page.decoded.contains(CONSENT_FORM) {
            return Ok(page);
        }
        let value = CONSENT_VALUE
            .captures(&page.decoded)
            .and_then(|captures| captures.get(1))
            .ok_or(TranscriptError::ConsentFailed)?;
        self.cookies.add_cookie_str(
            &format!("CONSENT=YES+{}; Path=/", value.as_str()),
            &self.base,
        );
        let page = self.watch_html(video_id).await?;
        if page.decoded.contains(CONSENT_FORM) {
            return Err(TranscriptError::ConsentFailed);
        }
        Ok(page)
    }

    async fn watch_html(&self, video_id: &str) -> Result<WatchPage, TranscriptError> {
        let mut address = self.address("/watch")?;
        address.query_pairs_mut().append_pair("v", video_id);
        let response = self.client.get(address).send().await.map_err(failed)?;
        let html = answer_text(response).await?;
        let decoded = decode_references(&html);
        Ok(WatchPage { html, decoded })
    }

    /// What the player says about the video.
    async fn player(&self, video_id: &str, api_key: &str) -> Result<Value, TranscriptError> {
        let mut address = self.address("/youtubei/v1/player")?;
        address.query_pairs_mut().append_pair("key", api_key);
        let body = json!({
            "context": {
                "client": {
                    "clientName": PLAYER_CLIENT_NAME,
                    "clientVersion": PLAYER_CLIENT_VERSION,
                },
            },
            "videoId": video_id,
        });
        let response = self
            .client
            .post(address)
            .header(CONTENT_TYPE, "application/json")
            .body(body.to_string())
            .send()
            .await
            .map_err(failed)?;
        let answer = answer_bytes(response).await?;
        serde_json::from_slice(&answer).map_err(|error| {
            TranscriptError::Unparsable(format!("the player's answer is not JSON: {error}"))
        })
    }

    fn address(&self, path: &str) -> Result<Url, TranscriptError> {
        self.base
            .join(path)
            .map_err(|error| TranscriptError::RequestFailed(error.to_string()))
    }
}

/// The API key the watch page gives its player.
fn api_key(page: &str) -> Result<String, TranscriptError> {
    if let Some(key) = API_KEY.captures(page).and_then(|captures| captures.get(1)) {
        return Ok(key.as_str().to_string());
    }
    if page.contains(RECAPTCHA) {
        return Err(TranscriptError::RequestBlocked);
    }
    Err(TranscriptError::Unparsable(
        "the watch page has no API key".to_string(),
    ))
}

/// The video's hand-written and generated caption tracks, once the player says it can be
/// played.
fn caption_tracks(player: &Value) -> Result<(Vec<Track>, Vec<Track>), TranscriptError> {
    check_playability(player.get("playabilityStatus"))?;
    let tracks = player
        .get("captions")
        .and_then(|captions| captions.get("playerCaptionsTracklistRenderer"))
        .and_then(|renderer| renderer.get("captionTracks"))
        .ok_or(TranscriptError::TranscriptsDisabled)?;
    let tracks = tracks
        .as_array()
        .ok_or_else(|| unparsable_tracks("they are not a list"))?;
    let mut written: Vec<Track> = Vec::new();
    let mut generated: Vec<Track> = Vec::new();
    for caption in tracks {
        let is_generated = caption.get("kind").and_then(Value::as_str) == Some("asr");
        let text = |value: Option<&Value>, what: &str| {
            value
                .and_then(Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| unparsable_tracks(&format!("a track has no {what}")))
        };
        let track = Track {
            url: text(caption.get("baseUrl"), "address")?.replace("&fmt=srv3", ""),
            language: text(caption.pointer("/name/runs/0/text"), "language name")?,
            language_code: text(caption.get("languageCode"), "language code")?,
            is_generated,
        };
        let kind = if is_generated {
            &mut generated
        } else {
            &mut written
        };
        // A language listed twice keeps its first place and its last track.
        match kind
            .iter_mut()
            .find(|listed| listed.language_code == track.language_code)
        {
            Some(listed) => *listed = track,
            None => kind.push(track),
        }
    }
    Ok((written, generated))
}

fn unparsable_tracks(why: &str) -> TranscriptError {
    TranscriptError::Unparsable(format!("the video's caption tracks: {why}"))
}

/// Whether the player will play the video, and why not.
fn check_playability(status: Option<&Value>) -> Result<(), TranscriptError> {
    let Some(status) = status else {
        return Ok(());
    };
    let state = match status.get("status") {
        None | Some(Value::Null) => return Ok(()),
        Some(Value::String(state)) if state == "OK" => return Ok(()),
        Some(state) => state.as_str(),
    };
    let reason = status.get("reason").and_then(Value::as_str);
    if state == Some("LOGIN_REQUIRED") {
        if reason == Some(BOT_DETECTED) {
            return Err(TranscriptError::RequestBlocked);
        }
        if reason == Some(AGE_RESTRICTED) {
            return Err(TranscriptError::AgeRestricted);
        }
    }
    if state == Some("ERROR") && reason == Some(VIDEO_UNAVAILABLE) {
        return Err(TranscriptError::VideoUnavailable);
    }
    let details = status
        .pointer("/errorScreen/playerErrorMessageRenderer/subreason/runs")
        .and_then(Value::as_array)
        .map(|runs| {
            runs.iter()
                .map(|run| {
                    run.get("text")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string()
                })
                .collect()
        })
        .unwrap_or_default();
    Err(TranscriptError::VideoUnplayable {
        reason: reason.map(str::to_string),
        details,
    })
}

/// An answer's text, once its status says it is one.
async fn answer_text(response: reqwest::Response) -> Result<String, TranscriptError> {
    let bytes = answer_bytes(response).await?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// An answer's body, up to [`MAX_ANSWER_BYTES`], once its status says it is one.
async fn answer_bytes(mut response: reqwest::Response) -> Result<Vec<u8>, TranscriptError> {
    let status = response.status();
    if status == StatusCode::TOO_MANY_REQUESTS {
        return Err(TranscriptError::RequestBlocked);
    }
    if status.is_client_error() || status.is_server_error() {
        return Err(TranscriptError::RequestFailed(format!(
            "YouTube answered {status}"
        )));
    }
    let too_large = || {
        TranscriptError::RequestFailed(format!(
            "YouTube's answer is larger than {} MB",
            MAX_ANSWER_BYTES / (1024 * 1024)
        ))
    };
    if response
        .content_length()
        .is_some_and(|length| length > MAX_ANSWER_BYTES as u64)
    {
        return Err(too_large());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(failed)? {
        if body.len() + chunk.len() > MAX_ANSWER_BYTES {
            return Err(too_large());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// A request that failed, with its causes and without its address, which carries the API key.
fn failed(error: reqwest::Error) -> TranscriptError {
    let error = error.without_url();
    let mut message = error.to_string();
    let mut cause = error.source();
    while let Some(next) = cause {
        message.push_str(&format!(": {next}"));
        cause = next.source();
    }
    TranscriptError::RequestFailed(message)
}

#[cfg(test)]
#[path = "youtube_tests.rs"]
mod tests;
