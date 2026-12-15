//! Prices from a bundled snapshot of models.dev, for models the price table does not list.
//!
//! models.dev's rate card is a provider's own list price only on its direct first-party route:
//! no base URL (the provider's default) or HTTPS on port 443 to its API domain. A proxy, relay or
//! custom endpoint serving the same model id may bill differently, so it gets no price here.
//! A model whose audio models.dev bills at its own rate gets no price either: JT's usage rows
//! count audio inside input and output, so text rates would under-estimate it, and an unknown
//! cost is better than a low one. A model's long-prompt tier is kept with it: above the tier's
//! prompt size its rates price the whole request, as the price table's tiers do. The snapshot is
//! read from the binary, never fetched.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use serde::Deserialize;

use crate::price_table::CostSource;
use crate::price_table::PriceTier;
use crate::price_table::PricingEntry;
use crate::price_table::Rates;
use crate::price_table::parse_rate;
use crate::pricing::BillingRoute;
use crate::pricing::base_url_origin;

const SNAPSHOT_JSON: &str = include_str!("../data/models-dev-snapshot.json");

/// Billing providers whose models.dev prices are their own list prices, with their API domain.
const DIRECT_HOSTS: &[(&str, &str)] = &[
    ("openai", "openai.com"),
    ("xai", "x.ai"),
    ("anthropic", "anthropic.com"),
    ("google", "googleapis.com"),
    ("deepseek", "deepseek.com"),
    ("xiaomi", "xiaomimimo.com"),
];

/// The snapshot's rates by provider, then model, with the pricing version they are stored under.
#[derive(Debug, Default, PartialEq, Eq)]
struct Catalog {
    pricing_version: String,
    providers: BTreeMap<String, BTreeMap<String, ListedModel>>,
}

/// A model as the snapshot lists it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ListedModel {
    rates: Rates,
    /// The rates that price a whole request once its prompt passes a size.
    tier: Option<PriceTier>,
    /// Whether models.dev bills its audio at a rate of its own.
    audio_rates: bool,
}

#[derive(Deserialize)]
struct SnapshotFile {
    pricing_version: String,
    providers: BTreeMap<String, BTreeMap<String, SnapshotRates>>,
}

/// Dollars per million tokens as decimal text, so each rate parses exactly.
#[derive(Deserialize)]
struct SnapshotRates {
    input: String,
    output: String,
    cache_read: Option<String>,
    cache_write: Option<String>,
    tier: Option<SnapshotTier>,
    #[serde(default)]
    audio: bool,
}

/// A long-prompt tier: the prompt size it applies above, and its rates as decimal text.
#[derive(Deserialize)]
struct SnapshotTier {
    above_prompt_tokens: u64,
    input: String,
    output: String,
    cache_read: Option<String>,
    cache_write: Option<String>,
}

/// The bundled snapshot; empty, so every model it would price stays unknown, if it does not
/// parse.
static CATALOG: LazyLock<Catalog> =
    LazyLock::new(|| parse_snapshot(SNAPSHOT_JSON).unwrap_or_default());

/// A snapshot file's rates, or what is wrong with it.
fn parse_snapshot(json: &str) -> Result<Catalog, String> {
    let file: SnapshotFile = serde_json::from_str(json).map_err(|err| err.to_string())?;
    let rate = |provider: &str, model: &str, text: &str| {
        parse_rate(text).ok_or_else(|| format!("{provider}/{model}: rate {text:?} does not parse"))
    };
    let mut providers = BTreeMap::new();
    for (provider, models) in file.providers {
        let mut parsed = BTreeMap::new();
        for (model, rates) in models {
            let optional =
                |text: Option<&String>| text.map(|text| rate(&provider, &model, text)).transpose();
            let parsed_rates = |input: &str,
                                output: &str,
                                cache_read: Option<&String>,
                                cache_write: Option<&String>| {
                Ok::<_, String>(Rates {
                    input: Some(rate(&provider, &model, input)?),
                    output: Some(rate(&provider, &model, output)?),
                    cache_read: optional(cache_read)?,
                    cache_write: optional(cache_write)?,
                })
            };
            let tier = match &rates.tier {
                Some(tier) => Some(PriceTier {
                    above_prompt_tokens: tier.above_prompt_tokens,
                    rates: parsed_rates(
                        &tier.input,
                        &tier.output,
                        tier.cache_read.as_ref(),
                        tier.cache_write.as_ref(),
                    )?,
                }),
                None => None,
            };
            let listed = ListedModel {
                rates: parsed_rates(
                    &rates.input,
                    &rates.output,
                    rates.cache_read.as_ref(),
                    rates.cache_write.as_ref(),
                )?,
                tier,
                audio_rates: rates.audio,
            };
            parsed.insert(model, listed);
        }
        providers.insert(provider, parsed);
    }
    Ok(Catalog {
        pricing_version: file.pricing_version,
        providers,
    })
}

/// The snapshot's price for a route's model: only for a direct first-party route, matched by
/// exact id and then ignoring case, and only when it charges for input or output and bills no
/// audio of its own; with its long-prompt tier, when it has one.
pub(crate) fn models_dev_entry(route: &BillingRoute) -> Option<PricingEntry> {
    let (_, domain) = DIRECT_HOSTS
        .iter()
        .find(|(provider, _)| *provider == route.provider)?;
    if route.model.is_empty() {
        return None;
    }
    if !route.base_url.is_empty() {
        let (scheme, host, port) = base_url_origin(&route.base_url)?;
        let on_domain = host == *domain || host.ends_with(&format!(".{domain}"));
        if scheme != "https" || port != 443 || !on_domain {
            return None;
        }
    }
    let catalog: &'static Catalog = &CATALOG;
    let models = catalog.providers.get(route.provider.as_str())?;
    let listed = models.get(route.model.as_str()).or_else(|| {
        let lowered = route.model.to_lowercase();
        models
            .iter()
            .find(|(model, _)| model.to_lowercase() == lowered)
            .map(|(_, listed)| listed)
    })?;
    if listed.audio_rates {
        return None;
    }
    let rates = &listed.rates;
    let charges = |rate: Option<u64>| rate.is_some_and(|rate| rate > 0);
    if !charges(rates.input) && !charges(rates.output) {
        return None;
    }
    Some(PricingEntry {
        rates: *rates,
        tier: listed.tier,
        source: CostSource::ProviderModelsApi,
        pricing_version: catalog.pricing_version.as_str(),
    })
}

#[cfg(test)]
#[path = "catalog_tests.rs"]
mod tests;
