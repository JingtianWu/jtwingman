//! Reading public pages over plain HTTP: the page a watch looks at, as text, and the documents
//! JT's other readers take, such as a podcast's feed and its transcripts.

#[path = "html_text.rs"]
mod html_text;

use std::error::Error as _;
use std::net::IpAddr;
use std::net::Ipv4Addr;
use std::net::Ipv6Addr;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::LazyLock;
use std::time::Duration;

use chardetng::EncodingDetector;
use encoding_rs::Encoding;
use regex::bytes::Regex;
use reqwest::Client;
use reqwest::StatusCode;
use reqwest::Url;
use reqwest::dns::Addrs;
use reqwest::dns::Name;
use reqwest::dns::Resolve;
use reqwest::dns::Resolving;
use reqwest::header::CONTENT_TYPE;
use reqwest::header::LOCATION;
use reqwest::redirect;
use url::Host;

use html_text::html_to_text;

/// What a check sends as its user agent: a browser's, as many pages answer only browsers.
const USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/87.0.4280.66 Safari/537.36";
/// The longest a page may take to answer.
const TIMEOUT: Duration = Duration::from_secs(45);
/// The longest one read may take altogether, its name lookups and redirects included.
const READ_DEADLINE: Duration = Duration::from_secs(60);
/// The most redirects a read follows.
const MAX_REDIRECTS: usize = 10;
/// The largest page a watch's read takes, in bytes.
const MAX_PAGE_BYTES: usize = 10 * 1024 * 1024;
/// How far into a page a `<meta charset>` is looked for.
const META_BYTES: usize = 2000;
/// How far into an XML page its encoding declaration is looked for.
const XML_DECLARATION_BYTES: usize = 200;

#[expect(clippy::expect_used, reason = "the pattern is constant")]
static META_CHARSET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)<meta[^>]+charset\s*=\s*["']?\s*([^"'\s;>]+)"#).expect("meta charset pattern")
});

#[expect(clippy::expect_used, reason = "the pattern is constant")]
static XML_ENCODING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"<\?xml[^>]+encoding=["']([^"']+)["']"#).expect("xml encoding pattern")
});

#[expect(clippy::expect_used, reason = "the pattern is constant")]
static FEED_TITLE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"<title([\s>])|</title>").expect("feed title pattern"));

/// A page as a watch reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Page {
    /// What the page shows, one line for each block.
    pub(crate) text: String,
    /// The page's HTML, when it is an HTML page: what its metadata, such as a product's price,
    /// is read from.
    pub(crate) html: Option<String>,
}

/// A page as it came, decoded, with its text: what JT's readers other than watches take.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    /// The page in its encoding's text: its HTML, its feed's XML or its plain text.
    pub source: String,
    /// What the page shows, one line for each block, as a watch reads it.
    pub text: String,
}

/// Reads the pages that watches look at. `WatchChecks` reads them with [`HttpReader::PUBLIC`];
/// tests give a stand-in that answers with the page they set. An implementation answers with
/// the page, or with why it could not be read, which fails the check.
pub(crate) trait PageReader: Send + Sync {
    /// The page at `url`, or why it could not be read.
    fn read(&self, url: &str) -> impl Future<Output = Result<Page, String>> + Send;
}

/// Reads public pages over plain HTTP: http and https only, every address the page's host
/// resolves to globally reachable, redirects followed one by one and each checked again.
pub struct HttpReader {
    /// A local server that tests may read although its address is not public. JT's own reader
    /// has none.
    test_server: Option<SocketAddr>,
    /// The longest one read may take.
    deadline: Duration,
    /// How host names are resolved, both when an address is checked and when the connection is
    /// made.
    lookup: Lookup,
}

/// A test's answer to a lookup of a host name.
#[cfg(test)]
type Answer = Arc<dyn Fn(&str) -> Vec<IpAddr> + Send + Sync>;

/// How a reader finds a host name's addresses.
#[derive(Clone)]
enum Lookup {
    /// The system's resolver: JT's own.
    System,
    /// The answers a test gives for each lookup, such as a name that changes its answer.
    #[cfg(test)]
    Answers(Answer),
}

impl Lookup {
    async fn addresses(&self, host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
        match self {
            Self::System => Ok(tokio::net::lookup_host((host, port)).await?.collect()),
            #[cfg(test)]
            Self::Answers(answer) => Ok(answer(host)
                .into_iter()
                .map(|ip| SocketAddr::new(ip, port))
                .collect()),
        }
    }
}

impl HttpReader {
    /// JT's reader: public pages only.
    pub const PUBLIC: Self = Self {
        test_server: None,
        deadline: READ_DEADLINE,
        lookup: Lookup::System,
    };

    /// A reader of public pages that may also read the local stand-in server at `server`, as
    /// tests give one.
    pub fn with_test_server(server: SocketAddr) -> Self {
        Self {
            test_server: Some(server),
            ..Self::PUBLIC
        }
    }

    /// The page at `url` as it came, decoded, with its text, when it is a text page of at most
    /// `max_bytes` bytes; else why it could not be read.
    pub async fn read_document(&self, url: &str, max_bytes: usize) -> Result<Document, String> {
        self.read_within_deadline(url, max_bytes)
            .await
            .map(|(_, document)| document)
    }

    /// The page at `url`, with how it was read, within the reader's deadline.
    async fn read_within_deadline(
        &self,
        url: &str,
        max_bytes: usize,
    ) -> Result<(Kind, Document), String> {
        tokio::time::timeout(self.deadline, self.read_in_time(url, max_bytes))
            .await
            .unwrap_or_else(|_| {
                Err(format!(
                    "{url} could not be read within {} seconds",
                    self.deadline.as_secs()
                ))
            })
    }

    /// The address of a page this reader may read: http or https, with no name, password or
    /// backslash, and, when it names an IP address, a public one. The addresses a host name
    /// resolves to are checked when the page is read.
    pub(crate) fn page_address(&self, url: &str) -> Result<Url, String> {
        if url.contains('\\') {
            return Err(format!("{url} is not a page address: it has a backslash"));
        }
        let address =
            Url::parse(url).map_err(|error| format!("{url} is not a page address: {error}"))?;
        if !matches!(address.scheme(), "http" | "https") {
            return Err(format!("{url} is not an http or https address"));
        }
        if !address.username().is_empty() || address.password().is_some() {
            return Err(format!("{url} has a name or password in it"));
        }
        let ip = match address.host() {
            Some(Host::Ipv4(ip)) => IpAddr::V4(ip),
            Some(Host::Ipv6(ip)) => IpAddr::V6(ip),
            Some(Host::Domain(_)) => return Ok(address),
            None => return Err(format!("{url} has no host")),
        };
        let port = address.port_or_known_default().unwrap_or_default();
        if self.test_server == Some(SocketAddr::new(ip, port)) {
            return Ok(address);
        }
        match non_public(ip) {
            Some(why) => Err(format!("{url} is not a public address: {ip} is {why}")),
            None => Ok(address),
        }
    }

    /// The page's address, checked, with its host name's addresses checked too.
    async fn checked(&self, url: &str) -> Result<Url, String> {
        let address = self.page_address(url)?;
        if let Some(Host::Domain(host)) = address.host() {
            let port = address.port_or_known_default().unwrap_or_default();
            let resolved = self
                .lookup
                .addresses(host, port)
                .await
                .map_err(|error| format!("could not find {host}: {error}"))?;
            for found in resolved {
                if let Some(why) = non_public(found.ip()) {
                    let ip = found.ip();
                    return Err(format!("{url} is not a public address: {ip} is {why}"));
                }
            }
        }
        Ok(address)
    }
}

impl PageReader for HttpReader {
    async fn read(&self, url: &str) -> Result<Page, String> {
        let (kind, Document { source, text }) =
            self.read_within_deadline(url, MAX_PAGE_BYTES).await?;
        Ok(Page {
            text,
            html: (kind == Kind::Html).then_some(source),
        })
    }
}

impl HttpReader {
    /// Reads the page, at most `max_bytes` of it, with no deadline of its own.
    async fn read_in_time(&self, url: &str, max_bytes: usize) -> Result<(Kind, Document), String> {
        let mut current = self.checked(url).await?;
        // The connection itself resolves the host again, so a name that changes its answer
        // between the check above and the connection is refused there too.
        let client = Client::builder()
            .user_agent(USER_AGENT)
            .cookie_store(true)
            .timeout(TIMEOUT)
            .redirect(redirect::Policy::none())
            .no_proxy()
            .dns_resolver(Arc::new(PublicResolver {
                lookup: self.lookup.clone(),
            }))
            .build()
            .map_err(|error| unreadable(&current, error))?;
        let mut response = client
            .get(current.clone())
            .send()
            .await
            .map_err(|error| unreadable(&current, error))?;
        let mut redirects = 0;
        while let Some(location) = redirect_location(&response) {
            if redirects == MAX_REDIRECTS {
                return Err(format!("{url} redirected more than {MAX_REDIRECTS} times"));
            }
            if location.contains('\\') {
                return Err(format!(
                    "{current} redirected to {location}, which is not a page address: it has a backslash"
                ));
            }
            let next = current.join(&location).map_err(|error| {
                format!("{current} redirected to {location}, which is not a page address: {error}")
            })?;
            current = self.checked(next.as_str()).await?;
            response = client
                .get(current.clone())
                .send()
                .await
                .map_err(|error| unreadable(&current, error))?;
            redirects += 1;
        }
        // What the headers say is checked before the body is read, and the body is read only up
        // to the largest page this read takes.
        let status = response.status();
        if status != StatusCode::OK {
            return Err(format!("{current} answered {status}"));
        }
        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let kind = match content_type.as_deref() {
            Some(content_type) => kind(content_type)
                .ok_or_else(|| format!("{current} is not a text page ({content_type})"))?,
            None => Kind::Html,
        };
        let too_large = || format!("{current} is larger than {} MB", max_bytes / (1024 * 1024));
        if response
            .content_length()
            .is_some_and(|length| length > max_bytes as u64)
        {
            return Err(too_large());
        }
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|error| unreadable(&current, error))?
        {
            if body.len() + chunk.len() > max_bytes {
                return Err(too_large());
            }
            body.extend_from_slice(&chunk);
        }
        if body.is_empty() {
            return Err(format!("{current} answered with an empty page"));
        }
        let source = decode(&body, content_type.as_deref(), kind);
        let text = match kind {
            Kind::Html => html_to_text(&source),
            // A feed's titles are its headings.
            Kind::Feed => html_to_text(&FEED_TITLE.replace_all(
                &source,
                |captures: &regex::Captures| match captures.get(1) {
                    Some(after) => format!("<h1{}", after.as_str()),
                    None => "</h1>".to_string(),
                },
            )),
            Kind::Plain => source.clone(),
        };
        Ok((kind, Document { source, text }))
    }
}

/// Resolves host names for the reader's connections, refusing any name with an address that is
/// not public.
struct PublicResolver {
    lookup: Lookup,
}

impl Resolve for PublicResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let lookup = self.lookup.clone();
        Box::pin(async move {
            let host = name.as_str();
            let found: Vec<SocketAddr> = lookup.addresses(host, 0).await?;
            if let Some((ip, why)) = found
                .iter()
                .find_map(|address| non_public(address.ip()).map(|why| (address.ip(), why)))
            {
                return Err(format!("{host} is not a public address: {ip} is {why}").into());
            }
            Ok(Box::new(found.into_iter()) as Addrs)
        })
    }
}

/// Where a redirect answer sends the reader, if it is one.
fn redirect_location(response: &reqwest::Response) -> Option<String> {
    let redirect = matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308);
    let location = response.headers().get(LOCATION)?.to_str().ok()?;
    redirect.then(|| location.to_string())
}

/// Why a page could not be read, with each cause.
fn unreadable(url: &Url, error: reqwest::Error) -> String {
    let error = error.without_url();
    let mut message = format!("could not read {url}: {error}");
    let mut cause = error.source();
    while let Some(next) = cause {
        message.push_str(&format!(": {next}"));
        cause = next.source();
    }
    message
}

/// How a page's text is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Html,
    /// An XML page, such as an RSS or Atom feed.
    Feed,
    Plain,
}

/// How a page of `content_type` is read; none when it is not text.
fn kind(content_type: &str) -> Option<Kind> {
    let essence = content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    if essence == "text/html" || essence == "application/xhtml+xml" {
        Some(Kind::Html)
    } else if essence.contains("xml") || essence.contains("rss") {
        Some(Kind::Feed)
    } else if essence.starts_with("text/")
        || matches!(
            essence.as_str(),
            "application/json" | "application/srt" | "application/x-subrip"
        )
    {
        Some(Kind::Plain)
    } else {
        None
    }
}

/// The page's text in its encoding: the one its content type names; else, for a feed, its XML
/// declaration's or UTF-8; else its byte order mark's, its `<meta charset>`'s, or a guess.
fn decode(body: &[u8], content_type: Option<&str>, kind: Kind) -> String {
    let named = content_type.and_then(|content_type| {
        content_type.split(';').skip(1).find_map(|parameter| {
            let (name, value) = parameter.split_once('=')?;
            name.trim()
                .eq_ignore_ascii_case("charset")
                .then(|| value.trim().trim_matches(['"', '\'']))
                .and_then(|label| Encoding::for_label(label.as_bytes()))
        })
    });
    let encoding = named.unwrap_or_else(|| match kind {
        Kind::Feed => XML_ENCODING
            .captures(&body[..body.len().min(XML_DECLARATION_BYTES)])
            .and_then(|captures| Encoding::for_label(&captures[1]))
            .unwrap_or(encoding_rs::UTF_8),
        Kind::Html | Kind::Plain => Encoding::for_bom(body)
            .map(|(encoding, _)| encoding)
            .or_else(|| {
                META_CHARSET
                    .captures(&body[..body.len().min(META_BYTES)])
                    .and_then(|captures| Encoding::for_label(&captures[1]))
            })
            .unwrap_or_else(|| {
                let mut detector = EncodingDetector::new();
                detector.feed(body, true);
                detector.guess(None, true)
            }),
    });
    encoding.decode(body).0.into_owned()
}

/// Why `ip` is not a public address, if it is not: the special-purpose ranges IANA lists as not
/// globally reachable, with an IPv4 address inside an IPv6 one judged as itself.
fn non_public(ip: IpAddr) -> Option<String> {
    match ip {
        IpAddr::V4(ip) => non_public_v4(ip).map(str::to_string),
        IpAddr::V6(ip) => non_public_v6(ip),
    }
}

/// IPv4 ranges that are not public, with why, in the order they are tried.
const V4_RANGES: [(Ipv4Addr, u32, &str); 16] = [
    (Ipv4Addr::new(0, 0, 0, 0), 32, "unspecified"),
    (Ipv4Addr::new(0, 0, 0, 0), 8, "private"),
    (Ipv4Addr::new(10, 0, 0, 0), 8, "private"),
    (Ipv4Addr::new(100, 64, 0, 0), 10, "shared address space"),
    (Ipv4Addr::new(127, 0, 0, 0), 8, "loopback"),
    (Ipv4Addr::new(169, 254, 0, 0), 16, "link-local"),
    (Ipv4Addr::new(172, 16, 0, 0), 12, "private"),
    (Ipv4Addr::new(192, 0, 0, 0), 24, "private"),
    (Ipv4Addr::new(192, 0, 2, 0), 24, "private"),
    (Ipv4Addr::new(192, 88, 99, 0), 24, "a 6to4 relay"),
    (Ipv4Addr::new(192, 168, 0, 0), 16, "private"),
    (Ipv4Addr::new(198, 18, 0, 0), 15, "private"),
    (Ipv4Addr::new(198, 51, 100, 0), 24, "private"),
    (Ipv4Addr::new(203, 0, 113, 0), 24, "private"),
    (Ipv4Addr::new(224, 0, 0, 0), 4, "multicast"),
    (Ipv4Addr::new(240, 0, 0, 0), 4, "reserved"),
];

/// IPv4 addresses inside a range above that are globally reachable all the same.
const V4_PUBLIC: [Ipv4Addr; 2] = [Ipv4Addr::new(192, 0, 0, 9), Ipv4Addr::new(192, 0, 0, 10)];

fn non_public_v4(ip: Ipv4Addr) -> Option<&'static str> {
    if V4_PUBLIC.contains(&ip) {
        return None;
    }
    V4_RANGES
        .iter()
        .find(|(network, prefix, _)| {
            let mask = u32::MAX.checked_shl(32 - prefix).unwrap_or(0);
            u32::from(ip) & mask == u32::from(*network) & mask
        })
        .map(|(_, _, why)| *why)
}

/// IPv6 ranges that are not public, with why, in the order they are tried.
const V6_RANGES: [(u128, u32, &str); 27] = [
    (0, 128, "unspecified"),
    (1, 128, "loopback"),
    (0xfe80 << 112, 10, "link-local"),
    (0xff00 << 112, 8, "multicast"),
    (0x0064_ff9b_0001 << 80, 48, "private"),
    (0x0100 << 112, 64, "private"),
    (0x2001_0db8 << 96, 32, "private"),
    (0x2001 << 112, 23, "private"),
    (0x2002 << 112, 16, "private"),
    (0x3fff << 112, 20, "private"),
    (0xfc00 << 112, 7, "private"),
    (0xfec0 << 112, 10, "site-local"),
    (0, 8, "reserved"),
    (0x0100 << 112, 8, "reserved"),
    (0x0200 << 112, 7, "reserved"),
    (0x0400 << 112, 6, "reserved"),
    (0x0800 << 112, 5, "reserved"),
    (0x1000 << 112, 4, "reserved"),
    (0x4000 << 112, 3, "reserved"),
    (0x6000 << 112, 3, "reserved"),
    (0x8000 << 112, 3, "reserved"),
    (0xa000 << 112, 3, "reserved"),
    (0xc000 << 112, 3, "reserved"),
    (0xe000 << 112, 4, "reserved"),
    (0xf000 << 112, 5, "reserved"),
    (0xf800 << 112, 6, "reserved"),
    (0xfe00 << 112, 9, "reserved"),
];

/// IPv6 ranges inside a range above that are globally reachable all the same.
const V6_PUBLIC: [(u128, u32); 6] = [
    ((0x2001_0001 << 96) | 1, 128),
    ((0x2001_0001 << 96) | 2, 128),
    (0x2001_0003 << 96, 32),
    ((0x2001_0004 << 96) | (0x0112 << 80), 48),
    (0x2001_0020 << 96, 28),
    (0x2001_0030 << 96, 28),
];

fn non_public_v6(ip: Ipv6Addr) -> Option<String> {
    if let Some(inner) = ip.to_ipv4_mapped() {
        let why = non_public_v4(inner).unwrap_or("public");
        return Some(format!("an IPv4 address inside IPv6 ({inner} is {why})"));
    }
    let bits = u128::from(ip);
    let within = |network: u128, prefix: u32| {
        let mask = u128::MAX.checked_shl(128 - prefix).unwrap_or(0);
        bits & mask == network & mask
    };
    if V6_PUBLIC
        .iter()
        .any(|(network, prefix)| within(*network, *prefix))
    {
        return None;
    }
    V6_RANGES
        .iter()
        .find(|(network, prefix, _)| within(*network, *prefix))
        .map(|(_, _, why)| why.to_string())
}

#[cfg(test)]
#[path = "reader_tests.rs"]
mod tests;
