use codex_protocol::protocol::TokenUsage;
use pretty_assertions::assert_eq;

use super::*;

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

fn amount(model: &str, usage: &CanonicalUsage, provider: &str) -> Option<u64> {
    estimate_usage_cost(model, usage, provider, "").amount_nanos
}

fn entry(model: &str, provider: &str) -> PricingEntry {
    get_pricing_entry(model, provider, "").unwrap_or_else(|| panic!("{provider} prices {model}"))
}

fn estimated(amount_nanos: u64, pricing_version: &'static str) -> CostResult {
    CostResult {
        amount_nanos: Some(amount_nanos),
        status: CostStatus::Estimated,
        source: CostSource::OfficialDocsSnapshot,
        label: format_cost_label(amount_nanos),
        pricing_version: Some(pricing_version),
        notes: Vec::new(),
    }
}

fn unknown(source: CostSource, notes: &[&'static str]) -> CostResult {
    CostResult {
        amount_nanos: None,
        status: CostStatus::Unknown,
        source,
        label: "n/a".to_string(),
        pricing_version: None,
        notes: notes.to_vec(),
    }
}

/// An Anthropic response served at `speed`.
fn anthropic_usage(speed: Option<&str>) -> CanonicalUsage {
    CanonicalUsage {
        served_speed: speed.map(str::to_string),
        ..tokens([100_000, 10_000, 200_000, 50_000])
    }
}

#[test]
fn a_snapshot_model_is_priced_per_million() {
    // A million tokens in each bucket at Sonnet 4.6's $3 / $15 / $0.30 / $3.75.
    let million = tokens([1_000_000; 4]);
    let sonnet = estimate_usage_cost("claude-sonnet-4-6", &million, "anthropic", "");
    assert_eq!(
        sonnet,
        estimated(
            /*amount_nanos*/ 22_050_000_000,
            "anthropic-pricing-2026-05"
        )
    );
    assert_eq!(sonnet.label, "~$22.05");

    // 100K * $2/M + 10K * $12/M; exactly 200K is still the lower tier.
    assert_eq!(
        estimate_usage_cost(
            "gemini-3.1-pro",
            &tokens([100_000, 10_000, 0, 0]),
            "google",
            ""
        ),
        estimated(
            /*amount_nanos*/ 320_000_000,
            "google-pricing-2026-07-07"
        )
    );
    assert_eq!(
        amount("gemini-3.1-pro", &tokens([200_000, 10_000, 0, 0]), "google"),
        Some(520_000_000)
    );

    // A flat entry keeps its rates however long the prompt: 250K * $0.25/M + 10K * $1.50/M.
    assert_eq!(
        amount(
            "gemini-3.1-flash-lite",
            &tokens([250_000, 10_000, 0, 0]),
            "google"
        ),
        Some(77_500_000)
    );

    // Anthropic fast mode prices from the fast row; a response served at standard speed is billed
    // as one that names no speed.
    for model in ["claude-opus-4-8", "claude-opus-5", "claude-opus-5-5"] {
        let standard_entry = entry(model, "anthropic");
        let fast = estimate_usage_cost(model, &anthropic_usage(Some("fast")), "anthropic", "");
        let standard =
            estimate_usage_cost(model, &anthropic_usage(/*speed*/ None), "anthropic", "");
        assert_eq!(fast.pricing_version, Some("anthropic-fast-mode-2026-09"));
        assert_eq!(
            standard.pricing_version,
            Some(standard_entry.pricing_version)
        );
        assert!(fast.amount_nanos > standard.amount_nanos, "{model}");
        assert_eq!(
            amount(model, &anthropic_usage(Some("standard")), "anthropic"),
            standard.amount_nanos
        );
    }
    // Opus 5.5 fast: 100K * $8 + 10K * $40 + 200K * $0.40 + 50K * $10 per million; standard at
    // $4 / $20 / $0.20 / $5.
    assert_eq!(
        amount(
            "claude-opus-5-5",
            &anthropic_usage(Some("fast")),
            "anthropic"
        ),
        Some(1_780_000_000)
    );
    assert_eq!(
        amount(
            "claude-opus-5-5",
            &anthropic_usage(/*speed*/ None),
            "anthropic"
        ),
        Some(890_000_000)
    );

    // OpenAI Ultrafast is chosen by the tier the response was served at: 100K * $60/M + 10K *
    // $300/M, against Standard's 100K * $10/M + 10K * $50/M.
    let astra = tokens([100_000, 10_000, 0, 0]);
    let ultrafast = astra.clone().with_served_service_tier(" UltraFast ");
    assert_eq!(
        ultrafast,
        CanonicalUsage {
            served_service_tier: Some("ultrafast".to_string()),
            ..astra.clone()
        }
    );
    assert_eq!(
        estimate_usage_cost("gpt-6-astra", &ultrafast, "openai", ""),
        estimated(
            /*amount_nanos*/ 9_000_000_000,
            "openai-ultrafast-2026-09"
        )
    );
    let served_default = astra.with_served_service_tier("default");
    assert_eq!(
        amount("gpt-6-astra", &served_default, "openai"),
        Some(1_500_000_000)
    );
}

#[test]
fn a_long_prompt_uses_the_whole_request_tier() {
    // Crossing 272K prompt tokens re-prices every bucket, cache writes included.
    // 100K * $10 + 10K * $50 + 10K * $1 + 10K * $12.50 per million.
    assert_eq!(
        estimate_usage_cost(
            "gpt-6-astra",
            &tokens([100_000, 10_000, 10_000, 10_000]),
            "openai",
            ""
        ),
        estimated(
            /*amount_nanos*/ 1_635_000_000,
            "openai-gpt-6-astra-2026-09"
        )
    );
    // 100K * $20 + 10K * $75 + 100K * $2 + 100,001 * $25 per million.
    assert_eq!(
        estimate_usage_cost(
            "gpt-6-astra",
            &tokens([100_000, 10_000, 100_000, 100_001]),
            "openai",
            ""
        ),
        estimated(
            /*amount_nanos*/ 5_450_025_000,
            "openai-gpt-6-astra-2026-09"
        )
    );

    // Gemini 3.1 Pro above 200K: 250K * $4/M + 10K * $18/M, not $0.62 at the base rates.
    assert_eq!(
        amount("gemini-3.1-pro", &tokens([250_000, 10_000, 0, 0]), "google"),
        Some(1_180_000_000)
    );
    // Cache reads count toward the tier and bill at its $0.40/M: 150K * $4/M + 100K * $0.40/M.
    assert_eq!(
        amount(
            "gemini-3.1-pro",
            &tokens([150_000, 0, 100_000, 0]),
            "google"
        ),
        Some(640_000_000)
    );
    // The preview id shares the tiered row.
    assert_eq!(
        amount(
            "gemini-3.1-pro-preview",
            &tokens([250_000, 10_000, 0, 0]),
            "google"
        ),
        Some(1_180_000_000)
    );

    // Gemini 2.5 Pro: 250K * $2.50/M + 10K * $15/M; it has no tiered cache-read rate, so cache
    // reads keep the base $0.125/M: 150K * $2.50/M + 100K * $0.125/M.
    assert_eq!(
        amount("gemini-2.5-pro", &tokens([250_000, 10_000, 0, 0]), "google"),
        Some(775_000_000)
    );
    assert_eq!(
        amount(
            "gemini-2.5-pro",
            &tokens([150_000, 0, 100_000, 0]),
            "google"
        ),
        Some(387_500_000)
    );

    // GPT-6 Sol above 272K: 300K * $4/M + 10K * $15/M, and its "-pro" mode bills the same.
    let long_prompt = tokens([300_000, 10_000, 0, 0]);
    assert_eq!(
        amount("gpt-6-sol", &long_prompt, "openai"),
        Some(1_350_000_000)
    );
    assert_eq!(
        amount("gpt-6-sol-pro", &long_prompt, "openai"),
        Some(1_350_000_000)
    );
    // GPT-6.1 Terra: 100K * $1/M + 10K * $5/M, then 300K * $2/M + 10K * $7.50/M.
    assert_eq!(
        amount("gpt-6.1-terra", &tokens([100_000, 10_000, 0, 0]), "openai"),
        Some(150_000_000)
    );
    assert_eq!(
        amount("gpt-6.1-terra", &long_prompt, "openai"),
        Some(675_000_000)
    );
}

#[test]
fn a_bucket_without_a_rate_makes_the_cost_unknown() {
    // GPT-4o publishes no cache-write rate.
    assert_eq!(
        estimate_usage_cost("gpt-4o", &tokens([1_000, 100, 0, 1_000]), "openai", ""),
        unknown(
            CostSource::OfficialDocsSnapshot,
            &["cache-write pricing unavailable for route"]
        )
    );
    // An empty bucket needs no rate: 1,000 * $1.25/M.
    assert_eq!(
        estimate_usage_cost("gpt-4o", &tokens([0, 0, 1_000, 0]), "openai", ""),
        estimated(/*amount_nanos*/ 1_250_000, "openai-pricing-2026-03-16")
    );
    // Nova publishes no cache rates at all.
    assert_eq!(
        estimate_usage_cost(
            "amazon.nova-pro",
            &tokens([1_000, 100, 10, 0]),
            "bedrock",
            ""
        ),
        unknown(
            CostSource::OfficialDocsSnapshot,
            &["cache-read pricing unavailable for route"]
        )
    );
    // A fast or Ultrafast response without a fast or Ultrafast row is unknown, not priced at
    // the standard rate.
    assert_eq!(
        estimate_usage_cost(
            "claude-sonnet-4-6",
            &anthropic_usage(Some("fast")),
            "anthropic",
            ""
        ),
        unknown(
            CostSource::OfficialDocsSnapshot,
            &["fast-mode pricing unavailable for model"]
        )
    );
    assert_eq!(
        estimate_usage_cost(
            "gpt-6-sol",
            &tokens([1_000, 100, 0, 0]).with_served_service_tier("ultrafast"),
            "openai",
            ""
        ),
        unknown(
            CostSource::OfficialDocsSnapshot,
            &["ultrafast pricing unavailable for model"]
        )
    );
}

#[test]
fn a_chatgpt_sign_in_is_included() {
    assert_eq!(
        billing_provider("openai", Credential::ChatGptSignIn),
        "openai-codex"
    );
    assert_eq!(billing_provider("openai", Credential::Other), "openai");

    let chatgpt = "https://chatgpt.com/backend-api/codex";
    let signed_in = billing_provider("openai", Credential::ChatGptSignIn);
    let included = CostResult {
        amount_nanos: Some(0),
        status: CostStatus::Included,
        source: CostSource::None,
        label: "included".to_string(),
        pricing_version: Some("included-route"),
        notes: vec![INCLUDED_NOTE],
    };
    let turn = tokens([1_000, 500, 0, 0]);
    assert_eq!(
        estimate_usage_cost("gpt-5.4-mini", &turn, signed_in, chatgpt),
        included
    );
    assert_eq!(
        resolve_billing_route("gpt-5.4-mini", signed_in, chatgpt),
        BillingRoute {
            provider: "openai-codex".to_string(),
            model: "gpt-5.4-mini".to_string(),
            base_url: chatgpt.to_string(),
            billing_mode: BillingMode::SubscriptionIncluded,
        }
    );
    assert!(has_known_pricing("gpt-5.4-mini", signed_in, chatgpt));
    // A model in the snapshot is not priced at list rates through the sign-in.
    assert_eq!(
        estimate_usage_cost("gpt-4o", &turn, signed_in, chatgpt),
        included
    );

    // The same model with an API key is billed at its rate: 1,000 * $2.50/M + 500 * $10/M.
    assert_eq!(
        estimate_usage_cost(
            "gpt-4o",
            &turn,
            billing_provider("openai", Credential::Other),
            ""
        ),
        estimated(/*amount_nanos*/ 7_500_000, "openai-pricing-2026-03-16")
    );
}

/// The cost of a call on a subscription sign-in: no amount, never unknown.
fn subscription() -> CostResult {
    CostResult {
        amount_nanos: Some(0),
        status: CostStatus::Subscription,
        source: CostSource::None,
        label: "subscription, not billed per token".to_string(),
        pricing_version: Some("subscription-route"),
        notes: vec![SUBSCRIPTION_NOTE],
    }
}

#[test]
fn subscription_sign_ins_are_not_billed_per_token() {
    let turn = tokens([1_000, 500, 200, 0]);
    for (provider, billed, model, base_url) in [
        (
            "github-copilot",
            "github-copilot-subscription",
            "gpt-6",
            "https://api.individual.githubcopilot.com",
        ),
        (
            "minimax-portal",
            "minimax-portal-subscription",
            "MiniMax-M3",
            "https://api.minimax.io/anthropic",
        ),
        (
            "xai",
            "xai-subscription",
            "grok-4.7",
            "https://cli-chat-proxy.grok.com/v1",
        ),
        // A model the snapshot prices for a key is not priced at list rates through the
        // subscription token.
        (
            "anthropic",
            "anthropic-subscription",
            "claude-sonnet-4-6",
            "https://api.anthropic.com",
        ),
    ] {
        assert_eq!(
            billing_provider(provider, Credential::SignIn),
            billed,
            "{provider}"
        );
        assert_eq!(
            resolve_billing_route(model, billed, base_url),
            BillingRoute {
                provider: billed.to_string(),
                model: model.to_string(),
                base_url: base_url.to_string(),
                billing_mode: BillingMode::SubscriptionSignIn,
            },
            "{provider}"
        );
        assert_eq!(
            estimate_usage_cost(model, &turn, billed, base_url),
            subscription(),
            "{provider}"
        );
        assert!(has_known_pricing(model, billed, base_url), "{provider}");
    }
}

#[test]
fn keys_and_other_sign_ins_are_priced_as_before() {
    let turn = tokens([1_000, 500, 0, 0]);
    // An Anthropic key is billed at its rate: 1,000 * $3/M + 500 * $15/M.
    assert_eq!(
        estimate_usage_cost(
            "claude-sonnet-4-6",
            &turn,
            billing_provider("anthropic", Credential::Other),
            "https://api.anthropic.com"
        ),
        estimated(
            /*amount_nanos*/ 10_500_000,
            "anthropic-pricing-2026-05"
        )
    );
    // Keys, Coding and Token Plan keys included, and sign-ins no provider sells as a
    // subscription keep their own provider, so they are priced, or unknown, as before.
    for (provider, credential) in [
        ("xai", Credential::Other),
        ("minimax-portal", Credential::Other),
        ("minimax", Credential::Other),
        ("qwen", Credential::Other),
        ("zai", Credential::Other),
        ("kimi", Credential::Other),
        ("chutes", Credential::SignIn),
        ("radius", Credential::SignIn),
        ("openrouter", Credential::SignIn),
        // An OpenAI sign-in that does not go through ChatGPT's Codex backend.
        ("openai", Credential::SignIn),
    ] {
        assert_eq!(
            billing_provider(provider, credential),
            provider,
            "{provider} {credential:?}"
        );
    }
    let chutes = billing_provider("chutes", Credential::SignIn);
    assert_eq!(
        estimate_usage_cost("deepseek-ai/DeepSeek-V3.2-TEE", &turn, chutes, ""),
        unknown(CostSource::None, &[])
    );
    assert_eq!(
        resolve_billing_route("grok-4.7", "xai", "https://api.x.ai/v1").billing_mode,
        BillingMode::Unknown
    );
}

#[test]
fn a_pasted_xai_token_is_billed_per_token() {
    // Only xAI's OAuth sign-in goes to Grok's subscription; a pasted token goes to xAI's API,
    // which bills per token, so it is priced as a key: grok-4.7 from the models.dev snapshot,
    // 1,000 × $2/M + 500 × $6/M.
    let billed = billing_provider("xai", Credential::Token);
    assert_eq!(billed, "xai");
    assert_eq!(
        resolve_billing_route("grok-4.7", billed, "https://api.x.ai/v1").billing_mode,
        BillingMode::Unknown
    );
    assert_eq!(
        estimate_usage_cost(
            "grok-4.7",
            &tokens([1_000, 500, 0, 0]),
            billed,
            "https://api.x.ai/v1"
        ),
        CostResult {
            source: CostSource::ProviderModelsApi,
            ..estimated(/*amount_nanos*/ 5_000_000, "models.dev-2026-12-15")
        }
    );
    // A model no price source lists stays unknown, never a subscription.
    assert_eq!(
        estimate_usage_cost("grok-9", &tokens([1_000, 500, 0, 0]), billed, ""),
        unknown(CostSource::None, &[])
    );
    // The providers whose pasted tokens draw on a subscription keep it.
    for (provider, subscription) in [("minimax-portal", "minimax-portal-subscription")] {
        assert_eq!(
            billing_provider(provider, Credential::Token),
            subscription,
            "{provider}"
        );
    }
    // Tokens of providers that sell no subscription keep their own provider.
    for provider in ["chutes", "openai", "openrouter"] {
        assert_eq!(
            billing_provider(provider, Credential::Token),
            provider,
            "{provider}"
        );
    }
}

#[test]
fn an_unpriced_provider_is_unknown() {
    let turn = tokens([1_000, 500, 200, 0]);
    let unpriced = unknown(CostSource::None, &[]);
    for (model, provider, base_url) in [
        // Providers with no published prices in the snapshot.
        (
            "qwen3.8-max",
            "qwen",
            "https://dashscope-intl.aliyuncs.com/compatible-mode/v1",
        ),
        ("gpt-realtime-2.1-mini", "openai", ""),
        // A model of a snapshot provider that neither the snapshot nor models.dev lists.
        ("gpt-4.5-preview", "openai", "https://api.openai.com/v1"),
        // Local servers.
        ("llama3", "ollama", "http://127.0.0.1:11434"),
        ("local-model", "", "http://localhost:8080/v1"),
        ("local-model", "custom", ""),
        // An aggregator prices from its own models API, never from the snapshot.
        ("anthropic/claude-sonnet-4-6", "openrouter", ""),
        // No provider at all.
        ("some-model", "", ""),
    ] {
        assert_eq!(
            estimate_usage_cost(model, &turn, provider, base_url),
            unpriced,
            "{model} on {provider:?}"
        );
        assert!(
            !has_known_pricing(model, provider, base_url),
            "{model} on {provider:?}"
        );
    }

    let route = |model: &str, provider: &str, base_url: &str| {
        let route = resolve_billing_route(model, provider, base_url);
        (route.provider, route.billing_mode)
    };
    assert_eq!(
        route("llama3", "ollama", "http://127.0.0.1:11434"),
        ("ollama".to_string(), BillingMode::Unknown)
    );
    assert_eq!(
        route("local-model", "", "http://localhost:8080/v1"),
        ("custom".to_string(), BillingMode::Unknown)
    );
    assert_eq!(
        route("anthropic/claude-sonnet-4-6", "openrouter", ""),
        ("openrouter".to_string(), BillingMode::OfficialModelsApi)
    );
    assert_eq!(
        route("some-model", "", ""),
        ("unknown".to_string(), BillingMode::Unknown)
    );
}

#[test]
fn dotted_and_regional_names_find_their_price() {
    // Vendor-prefixed and dotted Anthropic ids.
    assert_eq!(
        entry("anthropic/claude-opus-5.5", "anthropic"),
        entry("claude-opus-5-5", "anthropic")
    );
    assert_eq!(
        entry("claude-opus-4.7", "anthropic"),
        entry("claude-opus-4-7", "anthropic")
    );
    assert_eq!(
        amount(
            "anthropic/claude-opus-5.5",
            &anthropic_usage(Some("fast")),
            "anthropic"
        ),
        amount(
            "claude-opus-5-5",
            &anthropic_usage(Some("fast")),
            "anthropic"
        )
    );

    // JT's Amazon Bedrock id, with region-scoped and versioned inference profiles.
    let bedrock = billing_provider("amazon-bedrock", Credential::Other);
    assert_eq!(bedrock, "bedrock");
    let bare = entry("anthropic.claude-sonnet-4-6", bedrock);
    for model in [
        "us.anthropic.claude-sonnet-4-6-20250514-v1:0",
        "global.anthropic.claude-sonnet-4-6-20250514-v1:0",
        "eu.anthropic.claude-sonnet-4.6",
    ] {
        assert_eq!(entry(model, bedrock), bare, "{model}");
    }
    // A cached Bedrock Claude session: 55 * $5 + 7,113 * $25 + 1,369,379 * $0.50 + 42,135 *
    // $6.25 per million.
    assert_eq!(
        estimate_usage_cost(
            "us.anthropic.claude-opus-4-6",
            &tokens([55, 7_113, 1_369_379, 42_135]),
            bedrock,
            "https://bedrock-runtime.us-east-1.amazonaws.com",
        ),
        estimated(
            /*amount_nanos*/ 1_126_133_250,
            "anthropic-list-2026-07"
        )
    );

    // Gemini, Vertex (JT's `google-vertex`) and Vertex's host share Google's rows.
    for (model, provider, base_url) in [
        ("model", "gemini", ""),
        ("model", "google", ""),
        ("google/model", "vertex", ""),
        ("google/model", "google-vertex", ""),
        (
            "google/model",
            "custom",
            "https://aiplatform.googleapis.com/v1/projects/example",
        ),
    ] {
        assert_eq!(
            resolve_billing_route(model, provider, base_url),
            BillingRoute {
                provider: "google".to_string(),
                model: "model".to_string(),
                base_url: base_url.to_string(),
                billing_mode: BillingMode::OfficialDocsSnapshot,
            }
        );
    }
    assert_eq!(
        entry("google/gemini-3.1-pro", "google-vertex"),
        entry("gemini-3.1-pro", "google")
    );

    // DeepSeek's retired names bill as Flash.
    let flash = entry("deepseek-flash", "deepseek");
    for alias in ["deepseek-v4-flash", "deepseek-chat", "deepseek-reasoner"] {
        assert_eq!(entry(alias, "deepseek").rates, flash.rates, "{alias}");
    }

    // Fireworks' fast routers are their own, dearer rows.
    let fireworks = "https://api.fireworks.ai/inference/v1";
    let standard = get_pricing_entry(
        "accounts/fireworks/models/kimi-k2p6",
        "fireworks",
        fireworks,
    );
    let fast = get_pricing_entry(
        "accounts/fireworks/routers/kimi-k2p6-fast",
        "fireworks",
        fireworks,
    );
    let (Some(standard), Some(fast)) = (standard, fast) else {
        panic!("Fireworks prices both Kimi K2.6 rows");
    };
    assert!(fast.rates.input > standard.rates.input);
    assert!(fast.rates.output > standard.rates.output);
    // The host is matched whole, not as text inside another host.
    assert!(has_known_pricing("kimi-k2p6", "custom", fireworks));
    assert!(!has_known_pricing(
        "kimi-k2p6",
        "custom",
        "https://api.fireworks.ai.example.com/v1"
    ));

    // A vendor prefix names the provider when none is given: 1,000 * $2.50/M + 500 * $10/M.
    assert_eq!(
        estimate_usage_cost("openai/gpt-4o", &tokens([1_000, 500, 0, 0]), "", "").amount_nanos,
        Some(7_500_000)
    );
}

#[test]
fn sub_cent_costs_never_read_as_zero() {
    assert_eq!(format_cost_label(/*amount_nanos*/ 0), "$0.00");
    // $0.004640
    assert_eq!(format_cost_label(/*amount_nanos*/ 4_640_000), "~$0.0046");
    // $0.01 and $1.23
    assert_eq!(format_cost_label(/*amount_nanos*/ 10_000_000), "~$0.01");
    assert_eq!(format_cost_label(/*amount_nanos*/ 1_230_000_000), "~$1.23");
    // $0.00004, and $0.00005, which rounds to 0.0000 with ties to even.
    assert_eq!(format_cost_label(/*amount_nanos*/ 40_000), "~$<0.0001");
    assert_eq!(format_cost_label(/*amount_nanos*/ 50_000), "~$<0.0001");
    // Ties round to even: $0.125 and $0.135.
    assert_eq!(format_cost_label(/*amount_nanos*/ 125_000_000), "~$0.12");
    assert_eq!(format_cost_label(/*amount_nanos*/ 135_000_000), "~$0.14");

    // One token at $0.10/M is a tenth of a micro-dollar, kept and labelled as more than zero.
    assert_eq!(
        estimate_usage_cost("gpt-4.1-nano", &tokens([1, 0, 0, 0]), "openai", ""),
        CostResult {
            amount_nanos: Some(100),
            status: CostStatus::Estimated,
            source: CostSource::OfficialDocsSnapshot,
            label: "~$<0.0001".to_string(),
            pricing_version: Some("openai-pricing-2026-03-16"),
            notes: Vec::new(),
        }
    );
    // 1,000 tokens at $0.15/M is $0.00015, shown as ~$0.0002.
    assert_eq!(
        estimate_usage_cost(
            "deepseek-v4-flash",
            &tokens([1_000, 0, 0, 0]),
            "deepseek",
            ""
        )
        .label,
        "~$0.0002"
    );
}

#[test]
fn jt_usage_converts_to_priced_buckets() {
    // Responses: input counts cached reads and writes (input 100, cached 60, cache write 10,
    // output 20 with 5 of reasoning).
    let responses = TokenUsage {
        input_tokens: 100,
        cached_input_tokens: 60,
        cache_write_input_tokens: 10,
        output_tokens: 20,
        reasoning_output_tokens: 5,
        total_tokens: 120,
        ..TokenUsage::default()
    };
    assert_eq!(
        CanonicalUsage::from(&responses),
        CanonicalUsage {
            reasoning_tokens: 5,
            ..tokens([30, 20, 60, 10])
        }
    );

    // Anthropic Messages: 80 uncached input, 50 cache reads and 10 cache writes, which JT's
    // contract folds into a prompt of 140.
    let anthropic = TokenUsage {
        input_tokens: 140,
        cached_input_tokens: 50,
        cache_write_input_tokens: 10,
        output_tokens: 20,
        total_tokens: 160,
        ..TokenUsage::default()
    };
    assert_eq!(CanonicalUsage::from(&anthropic), tokens([80, 20, 50, 10]));

    // Chat Completions: a prompt of 500 with 200 cached.
    let chat = TokenUsage {
        input_tokens: 500,
        cached_input_tokens: 200,
        output_tokens: 100,
        total_tokens: 600,
        ..TokenUsage::default()
    };
    assert_eq!(CanonicalUsage::from(&chat), tokens([300, 100, 200, 0]));

    // Negative counters count as zero.
    let negative = TokenUsage {
        input_tokens: 100,
        cached_input_tokens: -10,
        cache_write_input_tokens: -20,
        output_tokens: -5,
        reasoning_output_tokens: -3,
        ..TokenUsage::default()
    };
    assert_eq!(CanonicalUsage::from(&negative), tokens([100, 0, 0, 0]));

    // Cache counts larger than the prompt leave no uncached input and keep the cache buckets.
    let inconsistent = TokenUsage {
        input_tokens: 100,
        cached_input_tokens: 80,
        cache_write_input_tokens: 50,
        output_tokens: 10,
        ..TokenUsage::default()
    };
    let converted = CanonicalUsage::from(&inconsistent);
    assert_eq!(converted, tokens([0, 10, 80, 50]));
    assert_eq!(converted.prompt_tokens(), 130);
}
