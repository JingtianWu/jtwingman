//! A snapshot of the providers' published prices: dollars per million tokens, kept as
//! pico-dollars per token. Every published rate has at most six decimals of a dollar per
//! million tokens, so each prices exactly; a finer rate fails the build.

use std::collections::HashMap;
use std::sync::LazyLock;

/// Where a price came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CostSource {
    /// The providers' published prices, as of the snapshot's pricing version.
    OfficialDocsSnapshot,
    /// A models API's price list: the bundled models.dev snapshot.
    ProviderModelsApi,
    /// No price source.
    None,
}

impl CostSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OfficialDocsSnapshot => "official_docs_snapshot",
            Self::ProviderModelsApi => "provider_models_api",
            Self::None => "none",
        }
    }
}

/// Per-token rates in pico-dollars (10^-12 USD); `None` where the provider publishes no rate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Rates {
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub cache_read: Option<u64>,
    pub cache_write: Option<u64>,
}

/// Rates that replace the base rates for the whole request once its prompt passes a size, as
/// the providers bill it (not marginal brackets). A missing rate falls back to the base rate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PriceTier {
    pub above_prompt_tokens: u64,
    pub rates: Rates,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PricingEntry {
    pub rates: Rates,
    pub tier: Option<PriceTier>,
    pub source: CostSource,
    pub pricing_version: &'static str,
}

/// Decimals of a dollar per million tokens that one pico-dollar per token holds.
const RATE_DECIMALS: u32 = 6;

/// A published rate in dollars per million tokens, as pico-dollars per token; `None` unless it
/// is a plain decimal number with at most six decimals that fits the unit.
pub(crate) const fn parse_rate(text: &str) -> Option<u64> {
    let bytes = text.as_bytes();
    let mut seen_digit = false;
    let mut whole: u64 = 0;
    let mut fraction: u64 = 0;
    let mut fraction_digits = 0;
    let mut seen_point = false;
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'.' {
            if seen_point {
                return None;
            }
            seen_point = true;
        } else if byte.is_ascii_digit() {
            seen_digit = true;
            let digit = (byte - b'0') as u64;
            if seen_point {
                fraction = fraction * 10 + digit;
                fraction_digits += 1;
                if fraction_digits > RATE_DECIMALS {
                    return None;
                }
            } else {
                whole = match whole.checked_mul(10) {
                    Some(shifted) => match shifted.checked_add(digit) {
                        Some(sum) => sum,
                        None => return None,
                    },
                    None => return None,
                };
            }
        } else {
            return None;
        }
        index += 1;
    }
    if !seen_digit {
        return None;
    }
    while fraction_digits < RATE_DECIMALS {
        fraction *= 10;
        fraction_digits += 1;
    }
    match whole.checked_mul(10_u64.pow(RATE_DECIMALS)) {
        Some(scaled) => scaled.checked_add(fraction),
        None => None,
    }
}

/// A published rate, evaluated when the tables are compiled, so a rate finer than the unit
/// fails the build.
const fn rate(text: &str) -> u64 {
    match parse_rate(text) {
        Some(rate) => rate,
        None => panic!("a rate is a decimal number with at most six decimals"),
    }
}

/// Rates as published: input, output, then cache read and cache write where given.
const fn rates(published: &[&str]) -> Rates {
    assert!(
        matches!(published.len(), 2..=4),
        "rates are input, output and up to two cache rates"
    );
    Rates {
        input: Some(rate(published[0])),
        output: Some(rate(published[1])),
        cache_read: if published.len() > 2 {
            Some(rate(published[2]))
        } else {
            None
        },
        cache_write: if published.len() > 3 {
            Some(rate(published[3]))
        } else {
            None
        },
    }
}

const fn snap(rates: Rates, version: &'static str) -> PricingEntry {
    PricingEntry {
        rates,
        tier: None,
        source: CostSource::OfficialDocsSnapshot,
        pricing_version: version,
    }
}

const fn tiered(entry: PricingEntry, above_prompt_tokens: u64, rates: Rates) -> PricingEntry {
    PricingEntry {
        tier: Some(PriceTier {
            above_prompt_tokens,
            rates,
        }),
        ..entry
    }
}

/// Models sharing one rate row.
struct Row {
    models: &'static [&'static str],
    rates: Rates,
}

const fn row(models: &'static [&'static str], published: &[&str]) -> Row {
    Row {
        models,
        rates: rates(published),
    }
}

/// One provider's published prices at one pricing version.
struct Snapshot {
    provider: &'static str,
    version: &'static str,
    rows: &'static [Row],
}

const OPUS: &[&str] = &["5.00", "25.00", "0.50", "6.25"];
const SONNET: &[&str] = &["3.00", "15.00", "0.30", "3.75"];

static SNAPSHOTS: &[Snapshot] = &[
    // OpenAI GPT-5.6. Cache write is 1.25x input, cache read 0.10x input. The "-pro" high-effort
    // modes bill at the same per-token rates (aliased below).
    Snapshot {
        provider: "openai",
        // https://openai.com/index/previewing-gpt-5-6-sol/
        version: "openai-gpt-5.6-2026-12",
        rows: &[
            row(&["gpt-5.6-sol"], &["5.00", "30.00", "0.50", "6.25"]),
            row(&["gpt-5.6-terra"], &["2.00", "12.00", "0.20", "2.50"]),
            row(&["gpt-5.6-luna"], &["0.20", "1.20", "0.02", "0.25"]),
        ],
    },
    // Claude Opus 4.5 to 4.8 share $5/$25.
    Snapshot {
        provider: "anthropic",
        // https://platform.claude.com/docs/en/about-claude/pricing
        version: "anthropic-pricing-2026-05",
        rows: &[
            row(
                &[
                    "claude-opus-4-8",
                    "claude-opus-4-7",
                    "claude-opus-4-7-20250507",
                    "claude-opus-4-6",
                    "claude-opus-4-6-20250414",
                    "claude-opus-4-5",
                ],
                OPUS,
            ),
            row(
                &[
                    "claude-sonnet-4-6",
                    "claude-sonnet-4-6-20250414",
                    "claude-sonnet-4-5",
                    "claude-sonnet-4-20250514",
                    "claude-3-5-sonnet-20241022",
                ],
                SONNET,
            ),
            row(&["claude-haiku-4-5"], &["1.00", "5.00", "0.10", "1.25"]),
            row(
                &["claude-opus-4-20250514", "claude-3-opus-20240229"],
                &["15.00", "75.00", "1.50", "18.75"],
            ),
            row(
                &["claude-3-5-haiku-20241022"],
                &["0.80", "4.00", "0.08", "1.00"],
            ),
            row(
                &["claude-3-haiku-20240307"],
                &["0.25", "1.25", "0.03", "0.30"],
            ),
        ],
    },
    // Fast mode as its own model id, at a 2x premium.
    Snapshot {
        provider: "anthropic",
        // https://openrouter.ai/anthropic/claude-opus-4.8-fast
        version: "anthropic-pricing-2026-05",
        rows: &[row(
            &["claude-opus-4-8-fast"],
            &["10.00", "50.00", "1.00", "12.50"],
        )],
    },
    // Claude Sonnet 5 at its introductory price.
    Snapshot {
        provider: "anthropic",
        // https://platform.claude.com/docs/en/about-claude/pricing
        version: "anthropic-pricing-2026-06-intro",
        rows: &[row(
            &["claude-sonnet-5"],
            &["2.00", "10.00", "0.20", "2.50"],
        )],
    },
    // Opus 5.5 cache hits are 0.05x input (every other Opus: 0.1x).
    Snapshot {
        provider: "anthropic",
        // https://platform.claude.com/docs/en/about-claude/pricing
        version: "anthropic-pricing-2026-09",
        rows: &[
            row(&["claude-opus-5"], OPUS),
            row(&["claude-opus-5-5"], &["4.00", "20.00", "0.20", "5.00"]),
        ],
    },
    Snapshot {
        provider: "openai",
        // https://openai.com/api/pricing/
        version: "openai-pricing-2026-03-16",
        rows: &[
            row(&["gpt-4o"], &["2.50", "10.00", "1.25"]),
            row(&["gpt-4o-mini"], &["0.15", "0.60", "0.075"]),
            row(&["gpt-4.1"], &["2.00", "8.00", "0.50"]),
            row(&["gpt-4.1-mini"], &["0.40", "1.60", "0.10"]),
            row(&["gpt-4.1-nano"], &["0.10", "0.40", "0.025"]),
            row(&["o3"], &["10.00", "40.00", "2.50"]),
            row(&["o3-mini"], &["1.10", "4.40", "0.55"]),
        ],
    },
    // Off-peak rates. The retired deepseek-chat and deepseek-reasoner names are served by the
    // Flash model at its price.
    Snapshot {
        provider: "deepseek",
        // https://api-docs.deepseek.com/quick_start/pricing
        version: "deepseek-pricing-2026-09-10",
        rows: &[
            row(
                &[
                    "deepseek-flash",
                    "deepseek-v4-flash",
                    "deepseek-chat",
                    "deepseek-reasoner",
                ],
                &["0.15", "0.60", "0.003"],
            ),
            row(&["deepseek-v4-pro"], &["0.66", "1.98", "0.022"]),
        ],
    },
    Snapshot {
        provider: "google",
        // https://ai.google.dev/gemini-api/docs/pricing
        version: "google-pricing-2026-09-02",
        rows: &[row(
            &["gemini-3.8-flash", "gemini-3.7-flash"],
            &["0.75", "3.75", "0.075"],
        )],
    },
    Snapshot {
        provider: "google",
        // https://ai.google.dev/gemini-api/docs/pricing
        version: "google-pricing-2026-12",
        rows: &[
            row(&["gemini-4-carbon"], &["4.00", "20.00", "0.20"]),
            row(&["gemini-4-neon"], &["3.00", "15.00", "0.15"]),
            row(&["gemini-4-hydrogen"], &["1.50", "7.50", "0.075"]),
        ],
    },
    Snapshot {
        provider: "google",
        // https://ai.google.dev/gemini-api/docs/pricing
        version: "google-pricing-2026-07-28",
        rows: &[
            row(&["gemini-3.6-flash"], &["1.50", "7.50", "0.15"]),
            row(&["gemini-3.5-flash-lite"], &["0.30", "2.50", "0.03"]),
        ],
    },
    Snapshot {
        provider: "google",
        // https://ai.google.dev/pricing
        version: "google-pricing-2026-07-07",
        rows: &[
            row(&["gemini-3.5-flash"], &["1.50", "9.00", "0.15"]),
            row(&["gemini-3.1-flash-lite"], &["0.25", "1.50", "0.025"]),
            row(&["gemini-3-pro-preview"], &["2.00", "12.00", "0.20"]),
            row(&["gemini-3-flash-preview"], &["0.50", "3.00", "0.05"]),
            row(&["gemini-2.5-flash"], &["0.15", "0.60", "0.015"]),
            row(&["gemini-2.0-flash"], &["0.10", "0.40", "0.01"]),
        ],
    },
    // Bedrock on-demand: the model provider's per-token rates, billed through AWS.
    Snapshot {
        provider: "bedrock",
        // https://aws.amazon.com/bedrock/pricing/
        version: "anthropic-list-2026-07",
        rows: &[row(
            &[
                "anthropic.claude-opus-4-8",
                "anthropic.claude-opus-4-7",
                "anthropic.claude-opus-4-6",
            ],
            OPUS,
        )],
    },
    Snapshot {
        provider: "bedrock",
        // https://aws.amazon.com/bedrock/pricing/
        version: "bedrock-pricing-2026-06",
        rows: &[row(&["anthropic.claude-sonnet-5"], SONNET)],
    },
    Snapshot {
        provider: "bedrock",
        // https://aws.amazon.com/bedrock/pricing/
        version: "bedrock-pricing-2026-04",
        rows: &[
            row(
                &["anthropic.claude-sonnet-4-6", "anthropic.claude-sonnet-4-5"],
                SONNET,
            ),
            row(
                &["anthropic.claude-haiku-4-5"],
                &["0.80", "4.00", "0.08", "1.00"],
            ),
            row(&["amazon.nova-pro"], &["0.80", "3.20"]),
            row(&["amazon.nova-lite"], &["0.06", "0.24"]),
            row(&["amazon.nova-micro"], &["0.035", "0.14"]),
        ],
    },
    Snapshot {
        provider: "minimax",
        version: "minimax-pricing-2026-04",
        rows: &[row(&["minimax-m2.7"], &["0.30", "1.20"])],
    },
    Snapshot {
        provider: "minimax-cn",
        version: "minimax-pricing-2026-04",
        rows: &[row(&["minimax-m2.7"], &["0.30", "1.20"])],
    },
    // Fireworks serverless (Standard tier) publishes a cached-input rate but no cache-write
    // rate. Fast tiers are distinct ids under accounts/fireworks/routers/.
    Snapshot {
        provider: "fireworks",
        // https://docs.fireworks.ai/serverless/pricing
        version: "fireworks-pricing-2026-07",
        rows: &[
            row(&["kimi-k2p6"], &["0.95", "4.00", "0.16"]),
            row(&["kimi-k2p7-code"], &["0.95", "4.00", "0.19"]),
            row(&["glm-5p2"], &["1.40", "4.40", "0.14"]),
            row(&["deepseek-v4-pro"], &["1.74", "3.48", "0.145"]),
            row(&["deepseek-v4-flash"], &["0.14", "0.28", "0.028"]),
            row(&["qwen3p7-plus"], &["0.40", "1.60", "0.08"]),
            row(&["minimax-m3"], &["0.30", "1.20", "0.06"]),
            row(&["gpt-oss-120b"], &["0.15", "0.60", "0.015"]),
            row(&["gpt-oss-20b"], &["0.07", "0.30", "0.035"]),
            row(&["glm-5p1"], &["1.40", "4.40", "0.26"]),
            row(&["minimax-m2p7"], &["0.30", "1.20", "0.06"]),
            row(
                &["kimi-k2p6-fast", "kimi-k2p6-turbo"],
                &["2.00", "8.00", "0.30"],
            ),
            row(&["kimi-k2p7-code-fast"], &["1.90", "8.00", "0.38"]),
            row(&["glm-5p2-fast"], &["2.10", "6.60", "0.21"]),
            row(&["glm-5p1-fast"], &["2.80", "8.80", "0.52"]),
        ],
    },
];

/// Entries with a whole-request tier above a prompt size: GPT-6 above 272K prompt tokens (2x
/// input and cache, 1.5x output), Gemini Pro above 200K.
static TIERED: &[(&str, &str, PricingEntry)] = &[
    (
        "openai",
        "gpt-6.3-astra",
        tiered(
            snap(
                rates(&["8.00", "40.00", "0.40", "10.00"]),
                "openai-pricing-2026-12",
                // https://developers.openai.com/api/docs/models/gpt-6.3-astra
            ),
            /*above_prompt_tokens*/ 272_000,
            rates(&["16.00", "60.00", "0.80", "20.00"]),
        ),
    ),
    (
        "openai",
        "gpt-6.2-astra",
        tiered(
            snap(
                rates(&["8.00", "40.00", "0.40", "10.00"]),
                "openai-pricing-2026-12",
                // https://developers.openai.com/api/docs/models/gpt-6.2-astra
            ),
            /*above_prompt_tokens*/ 272_000,
            rates(&["16.00", "60.00", "0.80", "20.00"]),
        ),
    ),
    (
        "openai",
        "gpt-6.2-sol",
        tiered(
            snap(
                rates(&["2.00", "10.00", "0.10", "2.50"]),
                "openai-pricing-2026-12",
                // https://developers.openai.com/api/docs/models/gpt-6.2-sol
            ),
            /*above_prompt_tokens*/ 272_000,
            rates(&["4.00", "15.00", "0.20", "5.00"]),
        ),
    ),
    (
        "openai",
        "gpt-6-astra",
        tiered(
            snap(
                rates(&["10.00", "50.00", "1.00", "12.50"]),
                "openai-gpt-6-astra-2026-09",
                // https://developers.openai.com/api/docs/models/gpt-6-astra
            ),
            /*above_prompt_tokens*/ 272_000,
            rates(&["20.00", "75.00", "2.00", "25.00"]),
        ),
    ),
    (
        "openai",
        "gpt-6-sol",
        tiered(
            snap(
                rates(&["2.00", "10.00", "0.20", "2.50"]),
                "openai-gpt-6-tiers-2026-09",
                // https://developers.openai.com/api/docs/models/gpt-6-sol
            ),
            /*above_prompt_tokens*/ 272_000,
            rates(&["4.00", "15.00", "0.40", "5.00"]),
        ),
    ),
    // 6.1 Sol: as 6 Sol, but cached input is 0.05x input.
    (
        "openai",
        "gpt-6.1-sol",
        tiered(
            snap(
                rates(&["2.00", "10.00", "0.10", "2.50"]),
                "openai-gpt-6-tiers-2026-09",
                // https://developers.openai.com/api/docs/models/gpt-6.1-sol
            ),
            /*above_prompt_tokens*/ 272_000,
            rates(&["4.00", "15.00", "0.20", "5.00"]),
        ),
    ),
    (
        "openai",
        "gpt-6.1-terra",
        tiered(
            snap(
                rates(&["1.00", "5.00", "0.05", "1.25"]),
                "openai-gpt-6.1-terra-2026-12",
                // https://developers.openai.com/api/docs/models/gpt-6.1-terra
            ),
            /*above_prompt_tokens*/ 272_000,
            rates(&["2.00", "7.50", "0.10", "2.50"]),
        ),
    ),
    (
        "openai",
        "gpt-6-luna",
        tiered(
            snap(
                rates(&["0.10", "0.50", "0.01", "0.125"]),
                "openai-gpt-6-tiers-2026-09",
                // https://developers.openai.com/api/docs/models/gpt-6-luna
            ),
            /*above_prompt_tokens*/ 272_000,
            rates(&["0.20", "0.75", "0.02", "0.25"]),
        ),
    ),
    (
        "google",
        "gemini-3.1-pro",
        tiered(
            snap(
                rates(&["2.00", "12.00", "0.20"]),
                "google-pricing-2026-07-07",
                // https://ai.google.dev/pricing
            ),
            /*above_prompt_tokens*/ 200_000,
            rates(&["4.00", "18.00", "0.40"]),
        ),
    ),
    (
        "google",
        "gemini-2.5-pro",
        tiered(
            snap(
                rates(&["1.25", "10.00", "0.125"]),
                "google-pricing-2026-07-07",
                // https://ai.google.dev/pricing
            ),
            /*above_prompt_tokens*/ 200_000,
            rates(&["2.50", "15.00"]),
        ),
    ),
];

/// Names that bill as another model: GPT-5.6 and GPT-6 "-pro" high-effort modes bill at the
/// base model's per-token rates, and the "-900k" picker variants are the same model; the
/// Gemini API emits preview ids for two models.
static ALIASES: &[(&str, &str, &str)] = &[
    ("openai", "gpt-5.6-sol-pro", "gpt-5.6-sol"),
    ("openai", "gpt-5.6-sol-900k", "gpt-5.6-sol"),
    ("openai", "gpt-5.6-terra-pro", "gpt-5.6-terra"),
    ("openai", "gpt-5.6-terra-900k", "gpt-5.6-terra"),
    ("openai", "gpt-5.6-luna-pro", "gpt-5.6-luna"),
    ("openai", "gpt-5.6-luna-900k", "gpt-5.6-luna"),
    ("openai", "gpt-6-sol-pro", "gpt-6-sol"),
    ("openai", "gpt-6-sol-900k", "gpt-6-sol"),
    ("openai", "gpt-6-luna-pro", "gpt-6-luna"),
    ("openai", "gpt-6-luna-900k", "gpt-6-luna"),
    ("openai", "gpt-6.1-sol-pro", "gpt-6.1-sol"),
    ("openai", "gpt-6.1-sol-900k", "gpt-6.1-sol"),
    ("openai", "gpt-6.1-terra-pro", "gpt-6.1-terra"),
    ("openai", "gpt-6.1-terra-900k", "gpt-6.1-terra"),
    ("google", "gemini-3.1-pro-preview", "gemini-3.1-pro"),
    (
        "google",
        "gemini-3.1-flash-lite-preview",
        "gemini-3.1-flash-lite",
    ),
];

/// OpenAI Ultrafast (`service_tier: "ultrafast"`): 6x Standard on every bucket, with the same
/// whole-request tier. Chosen by the tier the response was served at.
pub(crate) static OPENAI_ULTRAFAST: &[(&str, PricingEntry)] = &[(
    "gpt-6-astra",
    tiered(
        snap(
            rates(&["60.00", "300.00", "6.00", "75.00"]),
            "openai-ultrafast-2026-09",
            // https://developers.openai.com/api/docs/pricing?latest-pricing=ultrafast
        ),
        /*above_prompt_tokens*/ 272_000,
        rates(&["120.00", "450.00", "12.00", "150.00"]),
    ),
)];

/// Anthropic fast mode (`speed: "fast"`): a premium on the whole context window, with the
/// prompt-caching multipliers on top. Chosen by the speed the response was served at.
const OPUS_FAST: PricingEntry = snap(
    rates(&["10.00", "50.00", "1.00", "12.50"]),
    "anthropic-fast-mode-2026-09",
    // https://platform.claude.com/docs/en/about-claude/pricing#fast-mode-pricing
);
pub(crate) static ANTHROPIC_FAST_MODE: &[(&str, PricingEntry)] = &[
    ("claude-opus-4-8", OPUS_FAST),
    ("claude-opus-5", OPUS_FAST),
    (
        "claude-opus-5-5",
        snap(
            rates(&["8.00", "40.00", "0.40", "10.00"]),
            "anthropic-fast-mode-2026-09",
            // https://platform.claude.com/docs/en/about-claude/pricing#fast-mode-pricing
        ),
    ),
];

/// The snapshot by provider, then model. A later row replaces an earlier one for the same model.
pub(crate) static OFFICIAL_DOCS_PRICING: LazyLock<
    HashMap<&'static str, HashMap<&'static str, PricingEntry>>,
> = LazyLock::new(|| {
    let mut table: HashMap<&'static str, HashMap<&'static str, PricingEntry>> = HashMap::new();
    for snapshot in SNAPSHOTS {
        for row in snapshot.rows {
            let entry = snap(row.rates, snapshot.version);
            for model in row.models {
                table
                    .entry(snapshot.provider)
                    .or_default()
                    .insert(*model, entry);
            }
        }
    }
    for (provider, model, entry) in TIERED {
        table.entry(*provider).or_default().insert(*model, *entry);
    }
    for (provider, alias, canonical) in ALIASES {
        let models = table.entry(*provider).or_default();
        if let Some(entry) = models.get(canonical).copied() {
            models.insert(*alias, entry);
        }
    }
    table
});
