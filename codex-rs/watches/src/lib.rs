//! Watches: typed checks of a page or a folder that the scheduler runs with no model call, and
//! the public-only page reader they share with JT's other readers of public pages.

mod folder;
mod page;
mod price;
mod reader;
mod text;
mod trigger;

use std::fmt;
use std::ops::RangeInclusive;
use std::path::PathBuf;

use codex_scheduler::CheckOutcome;
use codex_scheduler::CheckResolver;
use codex_scheduler::TypedCheck;
use futures::future::BoxFuture;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;

use crate::reader::PageReader;
use crate::text::Change;

pub use crate::reader::Document;
pub use crate::reader::HttpReader;
pub use crate::trigger::FolderTrigger;

/// The most characters of text a watch looks for.
const MAX_TEXT_CHARS: usize = 300;
/// How many minutes apart a watch may be checked: from every minute to once a week.
const INTERVAL_MINUTES: RangeInclusive<u32> = 1..=10_080;

/// What a watch looks for, as a schedule's check stores it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Watch {
    /// Any change of a page's text.
    PageChange { url: String },
    /// Text appearing on a page.
    TextAppears { url: String, text: String },
    /// Text disappearing from a page.
    TextDisappears { url: String, text: String },
    /// A page's price falling below a value.
    PriceBelow { url: String, price: f64 },
    /// A page's price changing by at least a percentage.
    PriceChange { url: String, percent: f64 },
    /// New files in a folder.
    NewFiles { folder: PathBuf },
}

impl Watch {
    /// Minutes between a watch's checks when the user names none.
    pub const DEFAULT_INTERVAL_MINUTES: u32 = 15;

    /// Checks a watch before it is kept: a page's address http or https, with no name, password
    /// or backslash, and public when it is an IP address (the addresses a host name resolves to
    /// are checked each time the page is read); text of 1 to 300 characters, not all blank; a
    /// positive price; a percentage above 0 and at most 100; a folder by its absolute path.
    pub fn validate(&self) -> Result<(), InvalidWatch> {
        let url = match self {
            Watch::PageChange { url }
            | Watch::TextAppears { url, .. }
            | Watch::TextDisappears { url, .. }
            | Watch::PriceBelow { url, .. }
            | Watch::PriceChange { url, .. } => Some(url),
            Watch::NewFiles { .. } => None,
        };
        if url.is_some_and(|url| HttpReader::PUBLIC.page_address(url).is_err()) {
            return Err(InvalidWatch::Url);
        }
        let (valid, invalid) = match self {
            Watch::PageChange { .. } => return Ok(()),
            Watch::TextAppears { text, .. } | Watch::TextDisappears { text, .. } => (
                !text.trim().is_empty() && text.chars().count() <= MAX_TEXT_CHARS,
                InvalidWatch::Text,
            ),
            Watch::PriceBelow { price, .. } => {
                (price.is_finite() && *price > 0.0, InvalidWatch::Price)
            }
            Watch::PriceChange { percent, .. } => {
                (*percent > 0.0 && *percent <= 100.0, InvalidWatch::Percent)
            }
            Watch::NewFiles { folder } => (folder.is_absolute(), InvalidWatch::Folder),
        };
        if valid { Ok(()) } else { Err(invalid) }
    }

    /// Checks how many minutes apart a watch's checks are: from every minute to once a week.
    pub fn validate_interval(minutes: u32) -> Result<(), InvalidWatch> {
        if INTERVAL_MINUTES.contains(&minutes) {
            Ok(())
        } else {
            Err(InvalidWatch::Interval)
        }
    }
}

/// Why a watch cannot be kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvalidWatch {
    /// The page's address is not a public http or https address.
    Url,
    /// The text to look for is blank or longer than 300 characters.
    Text,
    /// The price is not a positive number.
    Price,
    /// The percentage is not above 0 and at most 100.
    Percent,
    /// The folder is not given by its absolute path.
    Folder,
    /// The checks would be less than a minute or more than a week apart.
    Interval,
}

impl fmt::Display for InvalidWatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InvalidWatch::Url => {
                f.write_str("the page's address must be a public http or https address")
            }
            InvalidWatch::Text => {
                write!(
                    f,
                    "the text to watch for must be 1 to {MAX_TEXT_CHARS} characters"
                )
            }
            InvalidWatch::Price => f.write_str("the price must be a positive number"),
            InvalidWatch::Percent => f.write_str("the percentage must be above 0 and at most 100"),
            InvalidWatch::Folder => f.write_str("the folder must be an absolute path"),
            InvalidWatch::Interval => write!(
                f,
                "a watch is checked every {} to {} minutes",
                INTERVAL_MINUTES.start(),
                INTERVAL_MINUTES.end()
            ),
        }
    }
}

impl std::error::Error for InvalidWatch {}

/// Reads a schedule's stored check as a watch.
pub struct WatchChecks;

impl CheckResolver for WatchChecks {
    fn resolve(&self, check: &Value) -> Result<Box<dyn TypedCheck>, String> {
        resolve(check, HttpReader::PUBLIC)
    }
}

/// A stored check as a watch whose pages `reader` reads.
fn resolve<R: PageReader + 'static>(
    check: &Value,
    reader: R,
) -> Result<Box<dyn TypedCheck>, String> {
    let watch = Watch::deserialize(check).map_err(|error| format!("not a watch: {error}"))?;
    Ok(Box::new(WatchCheck { watch, reader }))
}

/// A watch with what reads its pages.
struct WatchCheck<R> {
    watch: Watch,
    reader: R,
}

impl<R: PageReader> TypedCheck for WatchCheck<R> {
    fn run<'a>(&'a self, state: Option<&'a Value>) -> BoxFuture<'a, CheckOutcome> {
        let reader = &self.reader;
        Box::pin(async move {
            match &self.watch {
                Watch::PageChange { url } => page::check(reader, url, state).await,
                Watch::TextAppears { url, text } => {
                    text::check(reader, url, text, Change::Appears, state).await
                }
                Watch::TextDisappears { url, text } => {
                    text::check(reader, url, text, Change::Disappears, state).await
                }
                Watch::PriceBelow { url, price } => price::below(reader, url, *price, state).await,
                Watch::PriceChange { url, percent } => {
                    price::change(reader, url, *percent, state).await
                }
                Watch::NewFiles { folder } => folder::check(folder, state),
            }
        })
    }
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
