//! Podcast transcripts: the transcript an episode's publisher puts in the podcast's feed with the
//! Podcasting 2.0 `<podcast:transcript>` tag.
//!
//! The feed comes from the link: the feed itself; for an Apple Podcasts link, the feed Apple's
//! iTunes lookup gives for the show; for a Spotify link, the feed an iTunes search finds for the
//! show Spotify's embed page names. Every page is read through the public-only reader. An
//! episode's transcripts are tried in turn, WebVTT, JSON, SubRip, HTML and plain text, and a
//! transcript that can't be read gives way to the next of the same episode, never to another
//! episode's. An episode whose feed publishes no transcript has none: its audio is not
//! transcribed.

use std::net::SocketAddr;
use std::sync::LazyLock;

use chrono::DateTime;
use codex_watches::HttpReader;
use regex::Regex;
use serde_json::Value;
use url::Url;

use crate::youtube::format_timestamp;
use feed::Candidate;
use feed::candidates;
use feed::item_title;
use feed::items;
use feed::looks_like_feed;
use feed::normalize_title;
use feed::publishes_transcripts;
use formats::Format;
use formats::essence;

mod feed;
mod formats;

/// Where Apple's podcast directory is.
const ITUNES: &str = "https://itunes.apple.com/";
/// Where Spotify's pages are.
const SPOTIFY: &str = "https://open.spotify.com/";
/// The largest feed, or answer from Apple or Spotify, a read takes, in bytes.
const MAX_FEED_BYTES: usize = 10 * 1024 * 1024;
/// The largest transcript a read takes, in bytes.
const MAX_TRANSCRIPT_BYTES: usize = 5 * 1024 * 1024;
/// How many of a show's episodes Apple's lookup is asked for.
const LOOKUP_LIMIT: &str = "200";
/// How many shows Apple's search is asked for.
const SEARCH_LIMIT: &str = "10";
/// How far into Spotify's page the signs of a refusal are looked for.
const BLOCKED_HEAD_CHARS: usize = 20_000;
/// The hosts whose pages are podcasts' pages: podcast apps, directories and hosting services, and
/// each of their subdomains.
const PODCAST_HOSTS: &[&str] = &[
    "spotify.com",
    "podcasts.apple.com",
    "podchaser.com",
    "podbean.com",
    "buzzsprout.com",
    "spreaker.com",
    "simplecast.com",
    "rss.com",
    "libsyn.com",
    "omny.fm",
    "acast.com",
    "transistor.fm",
    "captivate.fm",
    "soundcloud.com",
    "ivoox.com",
    "iheart.com",
    "megaphone.fm",
    "pca.st",
    "player.fm",
    "castbox.fm",
];

#[expect(clippy::expect_used, reason = "the pattern is constant")]
static APPLE_SHOW_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"/id([0-9]+)(?:/|$)").expect("apple show id pattern"));

#[expect(clippy::expect_used, reason = "the pattern is constant")]
static SPOTIFY_EPISODE_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9]+$").expect("spotify episode id pattern"));

#[expect(clippy::expect_used, reason = "the pattern is constant")]
static XIAOYUZHOU_EPISODE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^https://www\.xiaoyuzhoufm\.com/episode/[a-f0-9]{24}$")
        .expect("xiaoyuzhou episode pattern")
});

#[expect(clippy::expect_used, reason = "the pattern is constant")]
static NEXT_DATA: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)<script[^>]*id=["']__NEXT_DATA__["'][^>]*>(.*?)</script>"#)
        .expect("next data pattern")
});

#[expect(clippy::expect_used, reason = "the pattern is constant")]
static BLOCKED_PAGE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)access denied|attention required|captcha|recaptcha|cloudflare|forbidden|verify you are human",
    )
    .expect("blocked page pattern")
});

/// Why an episode's published transcript could not be read. Each says what the user can do.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PodcastError {
    /// The link is not an http or https link.
    #[error(
        "{0} is not a podcast link. Give the podcast's feed, or the episode's Apple Podcasts or Spotify link."
    )]
    NotAPodcastLink(String),
    /// The feed names no transcript for the episode (or, for a feed link with no episode named,
    /// for any episode), or has no episode by the title asked for.
    #[error(
        "The podcast's feed publishes no transcript for this episode, and JT reads only published transcripts."
    )]
    NoTranscript,
    /// The link is a page, not a feed.
    #[error(
        "No published transcript was found: the link is not a podcast feed. Ask for the podcast's feed, or the episode's Apple Podcasts or Spotify link."
    )]
    NotAFeed,
    /// The episode's transcripts were each tried, and none could be read.
    #[error("The episode's published transcript could not be read: {0}")]
    TranscriptUnreadable(String),
    #[error("The podcast's feed could not be read: {0}")]
    FeedUnreadable(String),
    /// Apple's lookup or search failed or answered with something that can't be read.
    #[error("Apple's podcast directory could not be read: {0}")]
    DirectoryUnreadable(String),
    /// Apple lists no episode of the show by the link's episode id, or no episodes at all.
    #[error("Apple Podcasts lists no such episode of this show. Check that the link is right.")]
    AppleEpisodeNotFound,
    /// Apple names no feed for the show.
    #[error(
        "Apple Podcasts gives no feed for this show, so its published transcript can't be read."
    )]
    AppleNoFeed,
    /// Spotify answered with a page asking to prove a person is there.
    #[error(
        "Spotify refused the request: it asked to prove a person is there. Try the podcast's Apple Podcasts link or its feed."
    )]
    SpotifyRefused,
    #[error("Spotify's page for the episode could not be read: {0}")]
    SpotifyUnreadable(String),
    /// Spotify's page does not name the episode and its show.
    #[error("Spotify's page does not name the episode and its show, so its feed can't be found.")]
    SpotifyNoDetails,
    /// Apple's directory has no feed for the show Spotify names.
    #[error(
        "Apple's podcast directory has no feed for the episode's show, so its published transcript can't be found."
    )]
    NoFeedFound,
}

/// A published transcript of an episode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EpisodeTranscript {
    /// The episode's title in its feed.
    pub title: Option<String>,
    /// The transcript's MIME type, as the feed names it, such as `text/vtt`.
    pub transcript_type: String,
    /// Who speaks, and what they say.
    pub entries: Vec<Entry>,
}

/// A part of a transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    /// Who speaks the lines that follow, several joined by ", ".
    Speaker(String),
    /// What is said, with when it starts and ends where the transcript gives the times.
    Text {
        text: String,
        start_ms: Option<u64>,
        end_ms: Option<u64>,
    },
}

impl Entry {
    /// What is said, from `start_ms` to `end_ms`.
    pub fn timed(text: String, start_ms: Option<u64>, end_ms: Option<u64>) -> Self {
        Self::Text {
            text,
            start_ms,
            end_ms,
        }
    }
}

impl EpisodeTranscript {
    /// How long the transcript runs, as `M:SS` or `H:MM:SS`, when it gives times.
    pub fn length(&self) -> Option<String> {
        self.entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::Text {
                    start_ms, end_ms, ..
                } => end_ms.or(*start_ms),
                Entry::Speaker(_) => None,
            })
            .max()
            .map(|ms| format_timestamp(ms as f64 / 1000.0))
    }

    /// The transcript one line per entry: its time where it has one, then its speaker when the
    /// speaker changes, then what is said.
    pub fn timestamped_text(&self) -> String {
        let mut lines = Vec::new();
        let mut speaker: Option<&str> = None;
        for entry in &self.entries {
            match entry {
                Entry::Speaker(name) => {
                    if let Some(silent) = speaker.replace(name) {
                        lines.push(format!("{silent}:"));
                    }
                }
                Entry::Text { text, start_ms, .. } => {
                    let mut line = String::new();
                    if let Some(ms) = start_ms {
                        line.push_str(&format_timestamp(*ms as f64 / 1000.0));
                        line.push(' ');
                    }
                    if let Some(name) = speaker.take() {
                        line.push_str(name);
                        line.push_str(": ");
                    }
                    line.push_str(text);
                    lines.push(line);
                }
            }
        }
        if let Some(silent) = speaker {
            lines.push(format!("{silent}:"));
        }
        lines.join("\n")
    }
}

/// Which episode an Apple Podcasts link names.
enum AppleEpisode {
    /// The episode with this id.
    Id(String),
    /// None: the show's newest.
    Newest,
    /// An episode id that is not one.
    Invalid,
}

/// Reads podcast episodes' published transcripts.
pub struct Podcasts {
    /// Reads every page: public pages only.
    reader: HttpReader,
    /// Where Apple's podcast directory is: Apple's, or a stand-in.
    itunes: Url,
    /// Where Spotify's pages are: Spotify's, or a stand-in.
    spotify: Url,
}

impl Default for Podcasts {
    fn default() -> Self {
        Self::new()
    }
}

impl Podcasts {
    /// Reads public feeds, Apple's directory and Spotify's pages.
    pub fn new() -> Self {
        #[expect(clippy::expect_used, reason = "the addresses are constant")]
        let (itunes, spotify) = (
            Url::parse(ITUNES).expect("Apple's directory"),
            Url::parse(SPOTIFY).expect("Spotify's pages"),
        );
        Self {
            reader: HttpReader::PUBLIC,
            itunes,
            spotify,
        }
    }

    /// Reads from a test's stand-in server at `server`, which serves Apple's directory and
    /// Spotify's pages and may serve feeds and transcripts; every other page must be public.
    pub fn at(server: SocketAddr) -> Self {
        #[expect(clippy::expect_used, reason = "a socket address makes an http address")]
        let base = Url::parse(&format!("http://{server}/")).expect("the stand-in's address");
        Self {
            reader: HttpReader::with_test_server(server),
            itunes: base.clone(),
            spotify: base,
        }
    }

    /// The published transcript of the episode `link` names: the feed's newest episode with a
    /// transcript, or the episode titled `episode`, for a feed link; the episode an Apple
    /// Podcasts or Spotify link names, which `episode` doesn't change.
    pub async fn transcript(
        &self,
        link: &str,
        episode: Option<&str>,
    ) -> Result<EpisodeTranscript, PodcastError> {
        let link = link.trim();
        let address = Url::parse(link)
            .ok()
            .filter(|address| matches!(address.scheme(), "http" | "https"))
            .ok_or_else(|| PodcastError::NotAPodcastLink(link.to_string()))?;
        if let Some((show, episode)) = apple_link(&address) {
            return self.apple(&show, episode).await;
        }
        if let Some(episode) = spotify_episode(&address) {
            return self.spotify(&episode).await;
        }
        let feed = self
            .reader
            .read_document(link, MAX_FEED_BYTES)
            .await
            .map_err(PodcastError::FeedUnreadable)?;
        if !looks_like_feed(&feed.source) {
            return Err(PodcastError::NotAFeed);
        }
        self.feed_transcript(&feed.source, episode).await
    }

    /// The episode's transcript through Apple's lookup of the show: the episode by its id, or
    /// the show's newest, and the show's feed.
    async fn apple(
        &self,
        show: &str,
        episode: AppleEpisode,
    ) -> Result<EpisodeTranscript, PodcastError> {
        if matches!(episode, AppleEpisode::Invalid) {
            return Err(PodcastError::AppleEpisodeNotFound);
        }
        let results = self
            .directory(
                "lookup",
                &[
                    ("id", show),
                    ("entity", "podcastEpisode"),
                    ("limit", LOOKUP_LIMIT),
                ],
            )
            .await?;
        let feed_url = results
            .iter()
            .find(|result| {
                string(result, "wrapperType") == Some("track")
                    && string(result, "kind") == Some("podcast")
            })
            .and_then(|show| string(show, "feedUrl"))
            .map(str::trim)
            .filter(|feed_url| !feed_url.is_empty())
            .map(str::to_string);
        let episodes = results
            .iter()
            .filter(|result| string(result, "wrapperType") == Some("podcastEpisode"))
            .collect::<Vec<_>>();
        let chosen = match episode {
            AppleEpisode::Id(id) => episodes
                .iter()
                .find(|candidate| track_id(candidate) == id)
                .copied(),
            AppleEpisode::Newest | AppleEpisode::Invalid => newest(&episodes),
        }
        .ok_or(PodcastError::AppleEpisodeNotFound)?;
        let feed_url = feed_url.ok_or(PodcastError::AppleNoFeed)?;
        let Some(title) = string(chosen, "trackName")
            .map(str::trim)
            .filter(|title| !title.is_empty())
        else {
            return Err(PodcastError::NoTranscript);
        };
        let feed = self.feed(&feed_url).await?;
        self.feed_transcript(&feed, Some(title)).await
    }

    /// The episode's transcript through Spotify's embed page, which names the episode and its
    /// show, and Apple's search for the show's feed.
    async fn spotify(&self, episode: &str) -> Result<EpisodeTranscript, PodcastError> {
        let embed = self
            .spotify
            .join(&format!("embed/episode/{episode}"))
            .map_err(|error| PodcastError::SpotifyUnreadable(error.to_string()))?;
        let page = self
            .reader
            .read_document(embed.as_str(), MAX_FEED_BYTES)
            .await
            .map_err(PodcastError::SpotifyUnreadable)?;
        if looks_blocked(&page.source) {
            return Err(PodcastError::SpotifyRefused);
        }
        let (show, title) = embed_titles(&page.source).ok_or(PodcastError::SpotifyNoDetails)?;
        let results = self
            .directory(
                "search",
                &[
                    ("term", show.as_str()),
                    ("media", "podcast"),
                    ("entity", "podcast"),
                    ("limit", SEARCH_LIMIT),
                ],
            )
            .await?;
        let target = normalize_title(&show);
        let best = results
            .iter()
            .find(|result| {
                !target.is_empty()
                    && normalize_title(string(result, "collectionName").unwrap_or_default())
                        == target
            })
            .or(results.first())
            .ok_or(PodcastError::NoFeedFound)?;
        let feed_url = string(best, "feedUrl")
            .map(str::trim)
            .filter(|feed_url| {
                let lower = feed_url.to_ascii_lowercase();
                lower.starts_with("http://") || lower.starts_with("https://")
            })
            .ok_or(PodcastError::NoFeedFound)?;
        let feed = self.feed(feed_url).await?;
        self.feed_transcript(&feed, Some(&title)).await
    }

    /// The results Apple's directory answers at `path` with `query`.
    async fn directory(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<Vec<Value>, PodcastError> {
        let mut address = self
            .itunes
            .join(path)
            .map_err(|error| PodcastError::DirectoryUnreadable(error.to_string()))?;
        address.query_pairs_mut().extend_pairs(query);
        let answer = self
            .reader
            .read_document(address.as_str(), MAX_FEED_BYTES)
            .await
            .map_err(PodcastError::DirectoryUnreadable)?;
        let answer = serde_json::from_str::<Value>(&answer.source).map_err(|error| {
            PodcastError::DirectoryUnreadable(format!("its answer is not JSON: {error}"))
        })?;
        Ok(answer
            .get("results")
            .and_then(Value::as_array)
            .map(|results| {
                results
                    .iter()
                    .filter(|result| result.is_object())
                    .cloned()
                    .collect()
            })
            .unwrap_or_default())
    }

    /// The feed at `url`.
    async fn feed(&self, url: &str) -> Result<String, PodcastError> {
        self.reader
            .read_document(url, MAX_FEED_BYTES)
            .await
            .map(|feed| feed.source)
            .map_err(PodcastError::FeedUnreadable)
    }

    /// The transcript of the feed's episode titled `title`, or of its first episode with a
    /// transcript JT reads when no title is given.
    async fn feed_transcript(
        &self,
        xml: &str,
        title: Option<&str>,
    ) -> Result<EpisodeTranscript, PodcastError> {
        if !publishes_transcripts(xml) {
            return Err(PodcastError::NoTranscript);
        }
        let target = title.map(normalize_title);
        if target.as_deref() == Some("") {
            return Err(PodcastError::NoTranscript);
        }
        for item in items(xml) {
            let item_title = item_title(item);
            if let Some(target) = &target
                && item_title.as_deref().map(normalize_title).as_ref() != Some(target)
            {
                continue;
            }
            let readable = candidates(item)
                .into_iter()
                .filter_map(|candidate| {
                    let format = Format::of(candidate.mime.as_deref()?)?;
                    Some((format, candidate))
                })
                .collect::<Vec<_>>();
            if readable.is_empty() {
                if target.is_some() {
                    return Err(PodcastError::NoTranscript);
                }
                continue;
            }
            return self.read_episode(item_title, readable).await;
        }
        Err(PodcastError::NoTranscript)
    }

    /// The first of the episode's transcripts that reads, in the order of their formats.
    async fn read_episode(
        &self,
        title: Option<String>,
        mut candidates: Vec<(Format, Candidate)>,
    ) -> Result<EpisodeTranscript, PodcastError> {
        candidates.sort_by_key(|(format, _)| *format);
        let mut failures = Vec::new();
        for (format, Candidate { url, mime }) in candidates {
            let mime = essence(mime.as_deref().unwrap_or_default());
            let read = self
                .reader
                .read_document(&url, MAX_TRANSCRIPT_BYTES)
                .await
                .and_then(|document| formats::read(format, &document));
            match read {
                Ok(entries) => {
                    return Ok(EpisodeTranscript {
                        title,
                        transcript_type: mime,
                        entries,
                    });
                }
                Err(why) => failures.push(format!("{mime}: {why}")),
            }
        }
        Err(PodcastError::TranscriptUnreadable(failures.join("; ")))
    }
}

/// Whether `link` is a podcast's page by where it is: a page of a podcast app, directory or
/// hosting service, Amazon Music's podcasts, or a Xiaoyuzhou episode. Such a page is a podcast's
/// even when it is not its feed.
pub fn is_podcast_host(link: &str) -> bool {
    let link = link.trim();
    if XIAOYUZHOU_EPISODE.is_match(link) {
        return true;
    }
    let Some(address) = Url::parse(link).ok() else {
        return false;
    };
    let Some(host) = address.host_str().map(str::to_lowercase) else {
        return false;
    };
    let host = host.strip_prefix("www.").unwrap_or(&host);
    if host.starts_with("music.amazon.") && address.path().contains("/podcasts/") {
        return true;
    }
    PODCAST_HOSTS.iter().any(|podcast_host| {
        host == *podcast_host
            || host
                .strip_suffix(podcast_host)
                .is_some_and(|subdomain| subdomain.ends_with('.'))
    })
}

/// The show id and episode an Apple Podcasts link names, if it is one.
fn apple_link(address: &Url) -> Option<(String, AppleEpisode)> {
    let host = address.host_str()?.to_lowercase();
    if host.strip_prefix("www.").unwrap_or(&host) != "podcasts.apple.com" {
        return None;
    }
    let show = APPLE_SHOW_ID.captures(address.path())?.get(1)?.as_str();
    let episode = match address.query_pairs().find(|(key, _)| key == "i") {
        Some((_, id)) if !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()) => {
            AppleEpisode::Id(id.into_owned())
        }
        Some(_) => AppleEpisode::Invalid,
        None => AppleEpisode::Newest,
    };
    Some((show.to_string(), episode))
}

/// The episode id a Spotify episode link names, if it is one.
fn spotify_episode(address: &Url) -> Option<String> {
    let host = address.host_str()?.to_lowercase();
    let host = host.strip_suffix('.').unwrap_or(&host);
    let host = host.strip_prefix("www.").unwrap_or(host);
    if host != "spotify.com" && !host.ends_with(".spotify.com") {
        return None;
    }
    let mut parts = address.path().split('/').filter(|part| !part.is_empty());
    parts.find(|part| *part == "episode")?;
    parts
        .next()
        .filter(|id| SPOTIFY_EPISODE_ID.is_match(id))
        .map(str::to_string)
}

/// Whether Spotify's page refuses rather than shows the episode.
fn looks_blocked(page: &str) -> bool {
    let head = page
        .chars()
        .take(BLOCKED_HEAD_CHARS)
        .collect::<String>()
        .to_lowercase();
    !head.contains("__next_data__") && BLOCKED_PAGE.is_match(&head)
}

/// The show's and the episode's titles in Spotify's embed page.
fn embed_titles(page: &str) -> Option<(String, String)> {
    let data = NEXT_DATA.captures(page)?.get(1)?.as_str();
    let data = serde_json::from_str::<Value>(data).ok()?;
    let entity = data.pointer("/props/pageProps/state/data/entity")?;
    let title_of = |key: &str| {
        string(entity, key)
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .map(str::to_string)
    };
    Some((title_of("subtitle")?, title_of("title")?))
}

/// The string at `key` of a JSON object.
fn string<'a>(record: &'a Value, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

/// An episode's id in Apple's directory, as text.
fn track_id(episode: &Value) -> String {
    match episode.get("trackId") {
        Some(Value::String(id)) => id.clone(),
        Some(Value::Null) | None => String::new(),
        Some(id) => id.to_string(),
    }
}

/// The newest of `episodes` by release date; one whose date can't be read is older than any.
fn newest<'a>(episodes: &[&'a Value]) -> Option<&'a Value> {
    let released = |episode: &Value| {
        string(episode, "releaseDate")
            .and_then(|date| DateTime::parse_from_rfc3339(date).ok())
            .map(|date| date.timestamp_millis())
    };
    let mut newest: Option<&'a Value> = None;
    for episode in episodes.iter().copied() {
        if newest.is_none_or(|best| released(episode) > released(best)) {
            newest = Some(episode);
        }
    }
    newest
}

#[cfg(test)]
#[path = "podcast_tests.rs"]
mod tests;
