use pretty_assertions::assert_eq;

use super::*;
use crate::pricing::CanonicalUsage;
use crate::pricing::CostResult;
use crate::pricing::CostStatus;
use crate::pricing::estimate_usage_cost;
use crate::pricing::format_cost_label;
use crate::pricing::has_known_pricing;
use crate::pricing::resolve_billing_route;

const SNAPSHOT_VERSION: &str = "models.dev-2026-12-15";

/// Input, output, cache-read and cache-write tokens.
fn tokens([input, output, cache_read, cache_write]: [u64; 4]) -> CanonicalUsage {
    CanonicalUsage {
        input_tokens: input,
        output_tokens: output,
        cache_read_tokens: cache_read,
        cache_write_tokens: cache_write,
        ..CanonicalUsage::default()
    }
}

fn estimated(amount_nanos: u64, source: CostSource, pricing_version: &'static str) -> CostResult {
    CostResult {
        amount_nanos: Some(amount_nanos),
        status: CostStatus::Estimated,
        source,
        label: format_cost_label(amount_nanos),
        pricing_version: Some(pricing_version),
        notes: Vec::new(),
    }
}

#[test]
fn a_model_only_models_dev_lists_is_priced_from_the_snapshot() {
    let million = tokens([1_000_000, 1_000_000, 1_000_000, 0]);
    // GPT-5.3 Codex on OpenAI's own API: $1.75 / $14 / $0.175 per million.
    assert_eq!(
        estimate_usage_cost(
            "gpt-5.3-codex",
            &million,
            "openai",
            "https://api.openai.com/v1"
        ),
        estimated(
            /*amount_nanos*/ 15_925_000_000,
            CostSource::ProviderModelsApi,
            SNAPSHOT_VERSION
        )
    );
    // Grok 4.3 on xAI's default endpoint: $1.25 / $2.50 per million, and $2.50 / $5 for the
    // whole request above 200,000 prompt tokens, which this million-token prompt is.
    assert_eq!(
        estimate_usage_cost("grok-4.3", &tokens([1_000_000, 1_000_000, 0, 0]), "xai", ""),
        estimated(
            /*amount_nanos*/ 7_500_000_000,
            CostSource::ProviderModelsApi,
            SNAPSHOT_VERSION
        )
    );
    assert!(has_known_pricing("grok-4.3", "xai", ""));
    // MiMo V2.6 Pro: $0.435 / $0.87, and cache reads at $0.0036 per million, finer than a
    // nano-dollar a token.
    assert_eq!(
        estimate_usage_cost(
            "mimo-v2.6-pro",
            &million,
            "xiaomi",
            "https://api.xiaomimimo.com/v1"
        ),
        estimated(
            /*amount_nanos*/ 1_308_600_000,
            CostSource::ProviderModelsApi,
            SNAPSHOT_VERSION
        )
    );
    // One cache read is 3.6 nano-dollars, rounded to the nearest whole one.
    assert_eq!(
        estimate_usage_cost("mimo-v2.6-pro", &tokens([0, 0, 1, 0]), "xiaomi", "").amount_nanos,
        Some(4)
    );
}

#[test]
fn a_model_in_the_price_table_keeps_its_rate() {
    let turn = tokens([1_000_000, 1_000_000, 0, 0]);
    for (model, base_url, models_dev_input, amount_nanos, pricing_version) in [
        // GPT-5.6 Sol, which models.dev lists at the same $5 / $30.
        (
            "gpt-5.6-sol",
            "",
            "5",
            35_000_000_000,
            "openai-gpt-5.6-2026-12",
        ),
        // GPT-5.6 Luna at $0.20 / $1.20, on the API's address.
        (
            "gpt-5.6-luna",
            "https://api.openai.com/v1",
            "0.2",
            1_400_000_000,
            "openai-gpt-5.6-2026-12",
        ),
    ] {
        let listed = models_dev_entry(&resolve_billing_route(model, "openai", base_url));
        assert_eq!(
            listed.map(|entry| entry.rates.input),
            Some(parse_rate(models_dev_input)),
            "models.dev lists {model} too"
        );
        assert_eq!(
            estimate_usage_cost(model, &turn, "openai", base_url),
            estimated(
                amount_nanos,
                CostSource::OfficialDocsSnapshot,
                pricing_version
            ),
            "{model}"
        );
    }
}

#[test]
fn an_unlisted_model_is_unknown() {
    let unknown = CostResult {
        amount_nanos: None,
        status: CostStatus::Unknown,
        source: CostSource::None,
        label: "n/a".to_string(),
        pricing_version: None,
        notes: Vec::new(),
    };
    let turn = tokens([1_000, 500, 200, 0]);
    assert!(
        CATALOG.providers["google"]["gemini-3.5-live-translate-preview"].audio_rates,
        "the snapshot lists the model with its audio rates"
    );
    for (model, provider, base_url) in [
        // Neither the table nor models.dev lists it.
        ("grok-9", "xai", "https://api.x.ai/v1"),
        // models.dev's list price holds only on the provider's own API over HTTPS on 443.
        ("gpt-5.3-codex", "openai", "https://proxy.example.com/v1"),
        (
            "gpt-5.3-codex",
            "openai",
            "https://api.openai.com.example/v1",
        ),
        ("gpt-5.3-codex", "openai", "http://api.openai.com/v1"),
        ("gpt-5.3-codex", "openai", "https://api.openai.com:8443/v1"),
        // A token plan is not the provider's pay-per-token route.
        (
            "mimo-v2.6-pro",
            "xiaomi-token-plan",
            "https://token-plan-sgp.xiaomimimo.com/v1",
        ),
        // An aggregator prices from its own models API, which is not bundled.
        ("gpt-5.3-codex", "openrouter", ""),
        ("gpt-realtime-2.1", "openai", "https://api.openai.com/v1"),
        // models.dev bills its audio at its own rates, which JT's usage rows cannot split from
        // text, so text rates would under-estimate it.
        (
            "gemini-3.5-live-translate-preview",
            "google",
            "https://generativelanguage.googleapis.com/v1beta",
        ),
    ] {
        assert_eq!(
            estimate_usage_cost(model, &turn, provider, base_url),
            unknown,
            "{model} on {provider:?} at {base_url:?}"
        );
        assert!(
            !has_known_pricing(model, provider, base_url),
            "{model} on {provider:?} at {base_url:?}"
        );
    }
}

#[test]
fn the_bundled_snapshot_is_embedded_and_parses() {
    let catalog = parse_snapshot(SNAPSHOT_JSON).expect("the bundled snapshot parses");
    // What pricing reads is the parsed snapshot, not the empty fallback.
    assert_eq!(*CATALOG, catalog);
    assert_eq!(catalog.pricing_version, SNAPSHOT_VERSION);
    let mut direct: Vec<&str> = DIRECT_HOSTS.iter().map(|(provider, _)| *provider).collect();
    direct.sort_unstable();
    assert_eq!(
        catalog
            .providers
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        direct
    );
    assert!(catalog.providers.values().all(|models| !models.is_empty()));

    // A rate finer than a pico-dollar a token, or not a number, is refused.
    for rate in ["0.0000001", "1e-6", "", "."] {
        let json = format!(
            r#"{{"pricing_version": "v", "providers": {{"xai": {{"m": {{"input": "{rate}", "output": "1"}}}}}}}}"#
        );
        assert!(parse_snapshot(&json).is_err(), "{rate:?}");
    }
}

#[test]
fn a_snapshot_models_long_prompt_tier_prices_the_whole_request() {
    // Claude Haiku 5.5 on Anthropic's own API: $0.10 / $0.50 / $0.01 / $0.125 per million, and
    // $0.50 / $2.50 / $0.05 / $0.625 for the whole request once the prompt passes 100,000
    // tokens, cache reads and writes included.
    let haiku = |usage: &CanonicalUsage| {
        estimate_usage_cost("claude-haiku-5-5", usage, "anthropic", "").amount_nanos
    };
    // Below the size: 99,999 × $0.10/M + 1,000 × $0.50/M.
    assert_eq!(haiku(&tokens([99_999, 1_000, 0, 0])), Some(10_499_900));
    // At the size the base rates still apply: 100,000 × $0.10/M + 1,000 × $0.50/M.
    assert_eq!(haiku(&tokens([100_000, 1_000, 0, 0])), Some(10_500_000));
    // One cached token past it, every bucket is at the tier's rates: 90,000 × $0.50/M +
    // 1,000 × $2.50/M + 10,000 × $0.05/M + 1 × $0.625/M.
    assert_eq!(haiku(&tokens([90_000, 1_000, 10_000, 1])), Some(48_000_625));
    // A 150,000-token prompt costs 150,000 × $0.50/M, not the base rate's $0.015.
    assert_eq!(
        estimate_usage_cost(
            "claude-haiku-5-5",
            &tokens([150_000, 0, 0, 0]),
            "anthropic",
            "https://api.anthropic.com"
        ),
        estimated(
            /*amount_nanos*/ 75_000_000,
            CostSource::ProviderModelsApi,
            SNAPSHOT_VERSION
        )
    );
    // Grok 4.7 on xAI's API: $2 / $6 per million, $4 / $12 above 200,000 prompt tokens.
    let grok = |input| {
        estimate_usage_cost(
            "grok-4.7",
            &tokens([input, 1_000, 0, 0]),
            "xai",
            "https://api.x.ai/v1",
        )
        .amount_nanos
    };
    assert_eq!(grok(200_000), Some(406_000_000));
    assert_eq!(grok(200_001), Some(812_004_000));

    // A tier's rate that does not parse refuses the snapshot.
    let json = r#"{"pricing_version": "v", "providers": {"xai": {"m": {"input": "1", "output": "2", "tier": {"above_prompt_tokens": 10, "input": "1e-6", "output": "4"}}}}}"#;
    assert!(parse_snapshot(json).is_err());
}
