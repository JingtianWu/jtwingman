//! Estimated cost of a model call from the price table, then the bundled models.dev snapshot.
//!
//! Amounts are whole nano-dollars (10^-9 USD). A model neither lists, or a call through an
//! unpriced route, is unknown, never $0. Provider, base URL and model are plain text, and an
//! empty one counts as not given.

use codex_protocol::protocol::TokenUsage;

use crate::catalog::models_dev_entry;
use crate::price_table::ANTHROPIC_FAST_MODE;
use crate::price_table::CostSource;
use crate::price_table::OFFICIAL_DOCS_PRICING;
use crate::price_table::OPENAI_ULTRAFAST;
use crate::price_table::PricingEntry;
use crate::price_table::Rates;

const NANOS_PER_USD: u64 = 1_000_000_000;

/// Rates are pico-dollars per token; amounts are nano-dollars.
const PICOS_PER_NANO: u128 = 1_000;

const NOUS_DEFAULT_BASE_URL: &str = "https://inference-api.nousresearch.com/v1";

/// Below one cent a label shows four decimals, so a cheap call never reads as $0.00.
const SUBCENT_THRESHOLD_NANOS: u64 = NANOS_PER_USD / 100;

/// Attached to every included cost, so "free because of a subscription" is told apart from
/// "free because the price is $0".
const INCLUDED_NOTE: &str = "subscription-included; no provider invoice for usage";

const INCLUDED_ENTRY: PricingEntry = PricingEntry {
    rates: Rates {
        input: Some(0),
        output: Some(0),
        cache_read: Some(0),
        cache_write: Some(0),
    },
    tier: None,
    source: CostSource::None,
    pricing_version: "included-route",
};

/// How a subscription sign-in's cost reads: it has no amount and is never unknown.
pub(crate) const SUBSCRIPTION_LABEL: &str = "subscription, not billed per token";

/// Attached to every subscription cost.
const SUBSCRIPTION_NOTE: &str = "subscription sign-in; not billed per token";

const SUBSCRIPTION_ENTRY: PricingEntry = PricingEntry {
    pricing_version: "subscription-route",
    ..INCLUDED_ENTRY
};

/// A provider whose sign-ins are subscriptions not billed per token.
struct SubscriptionSignIn {
    provider: &'static str,
    /// The billing provider its subscription calls are priced by.
    billed: &'static str,
    /// The credentials that draw on the subscription.
    credentials: &'static [Credential],
}

/// The providers whose sign-ins were subscriptions. JT no longer signs in to them; calls recorded
/// through one still read as a subscription's. A token pasted for xAI goes to its API, which
/// bills per token.
const SUBSCRIPTION_SIGN_INS: &[SubscriptionSignIn] = &[
    SubscriptionSignIn {
        provider: "anthropic",
        billed: "anthropic-subscription",
        credentials: &[Credential::SignIn],
    },
    SubscriptionSignIn {
        provider: "github-copilot",
        billed: "github-copilot-subscription",
        credentials: &[Credential::SignIn],
    },
    SubscriptionSignIn {
        provider: "minimax-portal",
        billed: "minimax-portal-subscription",
        credentials: &[Credential::SignIn, Credential::Token],
    },
    SubscriptionSignIn {
        provider: "xai",
        billed: "xai-subscription",
        credentials: &[Credential::SignIn],
    },
];

/// How sure a cost is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CostStatus {
    /// Priced from the snapshot's list rates.
    Estimated,
    /// Covered by a ChatGPT sign-in; no invoice for the usage.
    Included,
    /// Covered by another provider's subscription sign-in, which is not billed per token.
    Subscription,
    /// No price is known for the model on its route.
    Unknown,
}

impl CostStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Estimated => "estimated",
            Self::Included => "included",
            Self::Subscription => "subscription",
            Self::Unknown => "unknown",
        }
    }
}

/// How a route is billed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BillingMode {
    /// A ChatGPT sign-in covers the usage.
    SubscriptionIncluded,
    /// Another provider's subscription sign-in covers the usage; it is not billed per token.
    SubscriptionSignIn,
    /// The aggregator publishes its prices through its models API.
    OfficialModelsApi,
    /// A provider whose published prices are in the snapshot.
    OfficialDocsSnapshot,
    Unknown,
}

impl BillingMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SubscriptionIncluded => "subscription_included",
            Self::SubscriptionSignIn => "subscription_sign_in",
            Self::OfficialModelsApi => "official_models_api",
            Self::OfficialDocsSnapshot => "official_docs_snapshot",
            Self::Unknown => "unknown",
        }
    }
}

/// The credential a call was made with, as far as its bill goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Credential {
    /// A ChatGPT sign-in through ChatGPT's Codex backend: the subscription covers the usage.
    ChatGptSignIn,
    /// Another provider's OAuth sign-in. It is a subscription only on the providers that sell
    /// sign-ins as one.
    SignIn,
    /// A pasted account token, such as MiniMax's. It is a subscription only
    /// on the providers whose tokens draw on one.
    Token,
    /// An API key, or no stored credential: the provider bills the usage.
    Other,
}

/// One response's tokens in the buckets prices are quoted in.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CanonicalUsage {
    /// Prompt tokens read neither from nor into the cache.
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    /// The part of the output spent on reasoning; already counted in `output_tokens`.
    pub reasoning_tokens: u64,
    /// The service tier the response reports it was served at, lowercased.
    pub served_service_tier: Option<String>,
    /// The speed the response reports it was served at (`fast` for fast mode).
    pub served_speed: Option<String>,
}

impl CanonicalUsage {
    /// Every prompt token, cached or not.
    pub fn prompt_tokens(&self) -> u64 {
        self.input_tokens
            .saturating_add(self.cache_read_tokens)
            .saturating_add(self.cache_write_tokens)
    }

    pub fn total_tokens(&self) -> u64 {
        self.prompt_tokens().saturating_add(self.output_tokens)
    }

    /// This usage with the service tier the response reports it was served at. A request asking
    /// for a tier can be served at another, and is billed at the one that served it.
    pub fn with_served_service_tier(mut self, tier: &str) -> Self {
        let tier = tier.trim();
        if !tier.is_empty() {
            self.served_service_tier = Some(tier.to_lowercase());
        }
        self
    }
}

impl From<&TokenUsage> for CanonicalUsage {
    /// JT's input count includes cache reads and writes; they are taken back out, and negative
    /// counters count as zero.
    fn from(usage: &TokenUsage) -> Self {
        let count = |value: i64| u64::try_from(value).unwrap_or(0);
        let cache_read_tokens = count(usage.cached_input_tokens);
        let cache_write_tokens = count(usage.cache_write_input_tokens);
        Self {
            input_tokens: count(usage.input_tokens)
                .saturating_sub(cache_read_tokens)
                .saturating_sub(cache_write_tokens),
            output_tokens: count(usage.output_tokens),
            cache_read_tokens,
            cache_write_tokens,
            reasoning_tokens: count(usage.reasoning_output_tokens),
            served_service_tier: None,
            served_speed: None,
        }
    }
}

/// Where a model call is billed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BillingRoute {
    pub provider: String,
    pub model: String,
    pub base_url: String,
    pub billing_mode: BillingMode,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CostResult {
    /// Nano-dollars; `None` when the cost is unknown.
    pub amount_nanos: Option<u64>,
    pub status: CostStatus,
    pub source: CostSource,
    pub label: String,
    pub pricing_version: Option<&'static str>,
    pub notes: Vec<&'static str>,
}

const SNAPSHOT_PROVIDER_ALIASES: &[(&str, &str)] = &[
    ("anthropic", "anthropic"),
    ("openai", "openai"),
    ("openai-api", "openai"),
    ("minimax", "minimax"),
    ("minimax-cn", "minimax-cn"),
];

/// AI Studio and Vertex host the same Gemini models.
const GOOGLE_PROVIDER_NAMES: &[&str] = &[
    "google",
    "gemini",
    "vertex",
    "google-gemini",
    "google-ai-studio",
    "google-vertex",
    "vertex-ai",
];

/// The billing provider for a JT provider id: OpenAI through a ChatGPT sign-in is included in
/// the subscription, a credential that draws on a provider's subscription is billed by that
/// subscription, and Amazon Bedrock prices from its own rows. Google and Vertex ids are matched
/// as they are.
pub fn billing_provider(provider_id: &str, credential: Credential) -> &str {
    match (provider_id, credential) {
        ("openai", Credential::ChatGptSignIn) => "openai-codex",
        ("amazon-bedrock", _) => "bedrock",
        (other, _) => SUBSCRIPTION_SIGN_INS
            .iter()
            .find(|sign_in| sign_in.provider == other && sign_in.credentials.contains(&credential))
            .map_or(other, |sign_in| sign_in.billed),
    }
}

pub fn resolve_billing_route(model_name: &str, provider: &str, base_url: &str) -> BillingRoute {
    let mut provider_name = provider.trim().to_lowercase();
    let base = base_url.trim().to_lowercase();
    let mut model = model_name.trim();
    if provider_name.is_empty()
        && let Some((inferred_provider, bare_model)) = model.split_once('/')
        && matches!(inferred_provider, "anthropic" | "openai" | "google")
    {
        provider_name = inferred_provider.to_string();
        model = bare_model;
    }

    // Fireworks ids look like accounts/fireworks/models/<name>; every snapshot provider keys
    // on the last path segment.
    let bare = model.rsplit('/').next().unwrap_or(model);
    // The host is matched whole or as a subdomain, so `evil.com/openrouter.ai` and
    // `openrouter.ai.evil` do not match.
    let hostname = base_url_hostname(base_url);
    let host = |domain: &str| hostname == domain || hostname.ends_with(&format!(".{domain}"));
    let route = |provider: &str, model: &str, base_url: &str, billing_mode| BillingRoute {
        provider: provider.to_string(),
        model: model.to_string(),
        base_url: base_url.to_string(),
        billing_mode,
    };

    if provider_name == "openai-codex" {
        return route(
            "openai-codex",
            model,
            base_url,
            BillingMode::SubscriptionIncluded,
        );
    }
    if let Some(sign_in) = SUBSCRIPTION_SIGN_INS
        .iter()
        .find(|sign_in| sign_in.billed == provider_name)
    {
        return route(
            sign_in.billed,
            model,
            base_url,
            BillingMode::SubscriptionSignIn,
        );
    }
    if provider_name == "openrouter" || host("openrouter.ai") {
        return route(
            "openrouter",
            model,
            base_url,
            BillingMode::OfficialModelsApi,
        );
    }
    if provider_name == "nous" || host("inference-api.nousresearch.com") {
        let nous_url = if base_url.is_empty() {
            NOUS_DEFAULT_BASE_URL
        } else {
            base_url
        };
        return route("nous", model, nous_url, BillingMode::OfficialModelsApi);
    }
    let snapshot_provider = SNAPSHOT_PROVIDER_ALIASES
        .iter()
        .find(|(name, _)| *name == provider_name)
        .map(|(_, snapshot_provider)| *snapshot_provider)
        .or_else(|| {
            if GOOGLE_PROVIDER_NAMES.contains(&provider_name.as_str())
                || host("aiplatform.googleapis.com")
                || host("generativelanguage.googleapis.com")
            {
                Some("google")
            } else if provider_name == "fireworks" || host("api.fireworks.ai") {
                Some("fireworks")
            } else {
                None
            }
        });
    if let Some(snapshot_provider) = snapshot_provider {
        return route(
            snapshot_provider,
            bare,
            base_url,
            BillingMode::OfficialDocsSnapshot,
        );
    }
    let local_host =
        !base.is_empty() && matches!(base_url_hostname(&base).as_str(), "localhost" | "127.0.0.1");
    if matches!(provider_name.as_str(), "custom" | "local") || local_host {
        let provider = if provider_name.is_empty() {
            "custom"
        } else {
            provider_name.as_str()
        };
        return route(provider, model, base_url, BillingMode::Unknown);
    }
    let provider = if provider_name.is_empty() {
        "unknown"
    } else {
        provider_name.as_str()
    };
    route(provider, bare, base_url, BillingMode::Unknown)
}

const BEDROCK_REGION_PREFIXES: &[&str] = &[
    "global.", "us.", "eu.", "apac.", "ap.", "au.", "jp.", "ca.", "sa.", "me.", "af.",
];

/// The name without its first matching prefix (at most one).
fn strip_prefix<'a>(name: &'a str, prefixes: &[&str]) -> &'a str {
    prefixes
        .iter()
        .find_map(|prefix| name.strip_prefix(prefix))
        .unwrap_or(name)
}

/// Dotted versions as dashed ones (`4.7` to `4-7`), each digits-dot-digits run once.
fn dash_dotted_versions(name: &str) -> String {
    let bytes = name.as_bytes();
    let digits_end = |start: usize| {
        bytes[start..]
            .iter()
            .position(|byte| !byte.is_ascii_digit())
            .map_or(bytes.len(), |offset| start + offset)
    };
    let mut out = String::with_capacity(name.len());
    let mut index = 0;
    while index < bytes.len() {
        if !bytes[index].is_ascii_digit() {
            let next = bytes[index..]
                .iter()
                .position(u8::is_ascii_digit)
                .map_or(bytes.len(), |offset| index + offset);
            out.push_str(&name[index..next]);
            index = next;
            continue;
        }
        let end = digits_end(index);
        if end + 1 < bytes.len() && bytes[end] == b'.' && bytes[end + 1].is_ascii_digit() {
            let second_end = digits_end(end + 1);
            out.push_str(&name[index..end]);
            out.push('-');
            out.push_str(&name[end + 1..second_end]);
            index = second_end;
        } else {
            out.push_str(&name[index..end]);
            index = end;
        }
    }
    out
}

/// The name without a trailing separator followed by `digits` digits (any count when `None`).
fn strip_numbered_suffix<'a>(name: &'a str, separator: &str, digits: Option<usize>) -> &'a str {
    let number_start = name
        .bytes()
        .rposition(|byte| !byte.is_ascii_digit())
        .map_or(0, |index| index + 1);
    let count = name.len() - number_start;
    if count == 0 || digits.is_some_and(|digits| digits != count) {
        return name;
    }
    name[..number_start].strip_suffix(separator).unwrap_or(name)
}

/// No `anthropic/` prefix, and dashed versions (`4.7` to `4-7`).
fn normalize_anthropic_model_name(model: &str) -> String {
    let lowered = model.trim().to_lowercase();
    dash_dotted_versions(strip_prefix(&lowered, &["anthropic/"]))
}

/// The price of a model on its route. A subscription route is included or not billed per token;
/// otherwise the price table, then the models.dev snapshot for a provider's direct route. An
/// aggregator's own prices are not bundled, so it has none.
pub(crate) fn get_pricing_entry(
    model_name: &str,
    provider: &str,
    base_url: &str,
) -> Option<PricingEntry> {
    let route = resolve_billing_route(model_name, provider, base_url);
    match route.billing_mode {
        BillingMode::SubscriptionIncluded => return Some(INCLUDED_ENTRY),
        BillingMode::SubscriptionSignIn => return Some(SUBSCRIPTION_ENTRY),
        BillingMode::OfficialModelsApi
        | BillingMode::OfficialDocsSnapshot
        | BillingMode::Unknown => {}
    }
    if route.provider == "openrouter" {
        return None;
    }
    official_docs_entry(&route).or_else(|| models_dev_entry(&route))
}

fn official_docs_entry(route: &BillingRoute) -> Option<PricingEntry> {
    let models = OFFICIAL_DOCS_PRICING.get(route.provider.as_str())?;
    let model = route.model.to_lowercase();
    if let Some(entry) = models.get(model.as_str()) {
        return Some(*entry);
    }
    // Anthropic's dotted ids, and Bedrock's region-scoped inference profiles (`us.`,
    // `global.`, ...) with their trailing date, revision and profile (`-20250514-v1:0`).
    let normalized = match route.provider.as_str() {
        "anthropic" => normalize_anthropic_model_name(&model),
        "bedrock" => {
            let name = dash_dotted_versions(strip_prefix(&model, BEDROCK_REGION_PREFIXES));
            let name = strip_numbered_suffix(&name, ":", /*digits*/ None);
            let name = strip_numbered_suffix(name, "-v", /*digits*/ None);
            strip_numbered_suffix(name, "-", Some(8)).to_string()
        }
        _ => return None,
    };
    if normalized == model {
        return None;
    }
    models.get(normalized.as_str()).copied()
}

fn unknown_cost(source: CostSource, notes: &[&'static str]) -> CostResult {
    CostResult {
        amount_nanos: None,
        status: CostStatus::Unknown,
        source,
        label: "n/a".to_string(),
        pricing_version: None,
        notes: notes.to_vec(),
    }
}

pub fn estimate_usage_cost(
    model_name: &str,
    usage: &CanonicalUsage,
    provider: &str,
    base_url: &str,
) -> CostResult {
    let route = resolve_billing_route(model_name, provider, base_url);
    if route.billing_mode == BillingMode::SubscriptionIncluded {
        return CostResult {
            amount_nanos: Some(0),
            status: CostStatus::Included,
            source: CostSource::None,
            label: "included".to_string(),
            pricing_version: Some(INCLUDED_ENTRY.pricing_version),
            notes: vec![INCLUDED_NOTE],
        };
    }
    if route.billing_mode == BillingMode::SubscriptionSignIn {
        return CostResult {
            amount_nanos: Some(0),
            status: CostStatus::Subscription,
            source: CostSource::None,
            label: SUBSCRIPTION_LABEL.to_string(),
            pricing_version: Some(SUBSCRIPTION_ENTRY.pricing_version),
            notes: vec![SUBSCRIPTION_NOTE],
        };
    }

    let mut entry = get_pricing_entry(model_name, provider, base_url);
    if route.provider == "anthropic" && usage.served_speed.as_deref() == Some("fast") {
        let fast_mode = |name: &str| {
            ANTHROPIC_FAST_MODE
                .iter()
                .find(|(model, _)| *model == name)
                .map(|(_, entry)| *entry)
        };
        let name = route.model.to_lowercase();
        entry = fast_mode(&name).or_else(|| fast_mode(&normalize_anthropic_model_name(&name)));
        if entry.is_none() {
            return unknown_cost(
                CostSource::OfficialDocsSnapshot,
                &["fast-mode pricing unavailable for model"],
            );
        }
    }
    if route.provider == "openai" && usage.served_service_tier.as_deref() == Some("ultrafast") {
        entry = OPENAI_ULTRAFAST
            .iter()
            .find(|(model, _)| *model == route.model)
            .map(|(_, entry)| *entry);
        if entry.is_none() {
            return unknown_cost(
                CostSource::OfficialDocsSnapshot,
                &["ultrafast pricing unavailable for model"],
            );
        }
    }
    let Some(entry) = entry else {
        return unknown_cost(CostSource::None, &[]);
    };

    // Above the tier's prompt size its rates apply to the whole request; a missing one falls
    // back to the base rate.
    let tier = entry
        .tier
        .filter(|tier| usage.prompt_tokens() > tier.above_prompt_tokens);
    let pick = |base: Option<u64>, above: fn(&Rates) -> Option<u64>| {
        tier.and_then(|tier| above(&tier.rates)).or(base)
    };
    let buckets = [
        (
            usage.input_tokens,
            pick(entry.rates.input, |rates| rates.input),
            None,
        ),
        (
            usage.output_tokens,
            pick(entry.rates.output, |rates| rates.output),
            None,
        ),
        (
            usage.cache_read_tokens,
            pick(entry.rates.cache_read, |rates| rates.cache_read),
            Some("cache-read pricing unavailable for route"),
        ),
        (
            usage.cache_write_tokens,
            pick(entry.rates.cache_write, |rates| rates.cache_write),
            Some("cache-write pricing unavailable for route"),
        ),
    ];
    let mut picos: u128 = 0;
    for (tokens, rate, note) in buckets {
        let Some(rate) = rate else {
            if tokens > 0 {
                let notes: Vec<&'static str> = note.into_iter().collect();
                return unknown_cost(entry.source, &notes);
            }
            continue;
        };
        picos += u128::from(tokens) * u128::from(rate);
    }
    // To whole nano-dollars, ties to even.
    let remainder = picos % PICOS_PER_NANO;
    let mut nanos = picos / PICOS_PER_NANO;
    if remainder * 2 > PICOS_PER_NANO || (remainder * 2 == PICOS_PER_NANO && nanos % 2 == 1) {
        nanos += 1;
    }
    let amount = u64::try_from(nanos).unwrap_or(u64::MAX);

    let mut notes = Vec::new();
    let mut status = CostStatus::Estimated;
    let mut label = format_cost_label(amount);
    if entry.source == CostSource::None && amount == 0 {
        status = CostStatus::Included;
        label = "included".to_string();
        notes.push(INCLUDED_NOTE);
    }
    CostResult {
        amount_nanos: Some(amount),
        status,
        source: entry.source,
        label,
        pricing_version: Some(entry.pricing_version),
        notes,
    }
}

/// Whether a price is known for the model on its route.
pub fn has_known_pricing(model_name: &str, provider: &str, base_url: &str) -> bool {
    get_pricing_entry(model_name, provider, base_url).is_some()
}

/// A cost for display: zero is "$0.00"; under a cent four decimals ("~$0.0046"), or
/// "~$<0.0001" when that would read as zero; otherwise two decimals ("~$1.23"). Ties round to
/// even.
pub fn format_cost_label(amount_nanos: u64) -> String {
    if amount_nanos == 0 {
        return "$0.00".to_string();
    }
    if amount_nanos < SUBCENT_THRESHOLD_NANOS {
        let label = format!("~${}", fixed_point(amount_nanos, /*places*/ 4));
        return if label == "~$0.0000" {
            "~$<0.0001".to_string()
        } else {
            label
        };
    }
    format!("~${}", fixed_point(amount_nanos, /*places*/ 2))
}

/// Nano-dollars as dollars with `places` decimals, ties to even.
fn fixed_point(amount_nanos: u64, places: u32) -> String {
    let unit = 10_u64.pow(9 - places);
    let half = unit / 2;
    let remainder = amount_nanos % unit;
    let mut units = amount_nanos / unit;
    if remainder > half || (remainder == half && units % 2 == 1) {
        units += 1;
    }
    let scale = 10_u64.pow(places);
    let whole = units / scale;
    let fraction = units % scale;
    let width = places as usize;
    format!("{whole}.{fraction:0width$}")
}

/// A base URL's scheme (empty without one), host and port text (when one follows the host). A
/// bare `host[:port][/path]` without a scheme is read as a host.
fn base_url_parts(base_url: &str) -> (&str, &str, Option<&str>) {
    let raw = base_url.trim();
    let (scheme, after_scheme) = raw.split_once("://").unwrap_or(("", raw));
    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    let host_and_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let (host, port) = match host_and_port.split_once('[') {
        Some((_, bracketed)) => match bracketed.split_once(']') {
            Some((host, rest)) => (host, rest.strip_prefix(':')),
            None => (bracketed, None),
        },
        None => match host_and_port.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (host_and_port, None),
        },
    };
    (scheme, host, port)
}

/// A base URL's host, lowercased and without a trailing dot; empty when it has none.
fn base_url_hostname(base_url: &str) -> String {
    let (_, host, _) = base_url_parts(base_url);
    host.to_lowercase().trim_end_matches('.').to_string()
}

/// A base URL's origin: its lowercased scheme, its host as `base_url_hostname` reads it, and
/// its port, 443 for https and 80 for http when none is given (0 for another scheme). `None`
/// without a host, or with a port that is not a number up to 65535.
pub(crate) fn base_url_origin(base_url: &str) -> Option<(String, String, u16)> {
    let (scheme, _, port) = base_url_parts(base_url);
    let hostname = base_url_hostname(base_url);
    if hostname.is_empty() {
        return None;
    }
    let scheme = scheme.to_lowercase();
    let port = match port.filter(|port| !port.is_empty()) {
        Some(port) if port.bytes().all(|byte| byte.is_ascii_digit()) => port.parse().ok()?,
        Some(_) => return None,
        None => match scheme.as_str() {
            "https" => 443,
            "http" => 80,
            _ => 0,
        },
    };
    Some((scheme, hostname, port))
}

#[cfg(test)]
#[path = "pricing_tests.rs"]
mod tests;
