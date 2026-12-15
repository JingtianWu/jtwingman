//! A page's price falling below a value or changing by a percentage.

use std::sync::LazyLock;

use codex_scheduler::CheckOutcome;
use regex::Regex;
use scraper::ElementRef;
use scraper::Html;
use scraper::Node;
use scraper::Selector;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;

use crate::reader::Page;
use crate::reader::PageReader;

/// A price written with thousands separators only, such as "1,299".
#[expect(clippy::expect_used, reason = "the pattern is constant")]
static THOUSANDS_ONLY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[^0-9]*[0-9]{1,3}(?:,[0-9]{3})+[^0-9]*$").expect("thousands pattern")
});

/// Everything but digits, the decimal point and a minus sign.
#[expect(clippy::expect_used, reason = "the pattern is constant")]
static NOT_NUMERIC: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^0-9.\-]").expect("non-numeric pattern"));

/// A dollar price in a page's text.
#[expect(clippy::expect_used, reason = "the pattern is constant")]
static DOLLARS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:\$|USD)\s*([0-9]+(?:,[0-9]{3})*(?:\.[0-9]{1,2})?)").expect("dollar pattern")
});

/// Elements that can supply JSON-LD, OpenGraph or microdata.
#[expect(clippy::expect_used, reason = "the selector is constant")]
static METADATA: LazyLock<Selector> = LazyLock::new(|| {
    Selector::parse("script[type], meta[property], [itemprop]").expect("metadata selector")
});

/// A page's price.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Price {
    pub(crate) amount: f64,
    pub(crate) currency: Option<String>,
}

/// Why a page has no single price.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum NoPrice {
    Missing,
    Several(Vec<f64>),
}

/// What a price-below watch keeps between checks.
#[derive(Serialize, Deserialize)]
struct SeenBelow {
    price: f64,
    below: bool,
}

/// What a price-change watch keeps between checks.
#[derive(Serialize, Deserialize)]
struct SeenPrice {
    price: f64,
}

/// The price falling below `price`. The first check notes the price and raises nothing; later
/// ones fire only when it goes from not below to below.
pub(crate) async fn below<R: PageReader>(
    reader: &R,
    url: &str,
    price: f64,
    state: Option<&Value>,
) -> CheckOutcome {
    let now = match read_price(reader, url).await {
        Ok(now) => now,
        Err(error) => return CheckOutcome::Failed { error },
    };
    let below = now.amount < price;
    let before = state.and_then(|state| SeenBelow::deserialize(state).ok());
    let message = before
        .filter(|before| !before.below && below)
        .map(|before| {
            let currency = now.currency.as_deref();
            format!(
                "{url} now costs {}, below {} (it was {})",
                shown(now.amount, currency),
                shown(price, currency),
                shown(before.price, currency),
            )
        });
    CheckOutcome::Evaluated {
        fire: message.is_some(),
        message,
        state: serde_json::to_value(SeenBelow {
            price: now.amount,
            below,
        })
        .ok(),
    }
}

/// The price moving by more than `percent` of the last check's price. The first check notes the
/// price and raises nothing; every check replaces the price it compares with.
pub(crate) async fn change<R: PageReader>(
    reader: &R,
    url: &str,
    percent: f64,
    state: Option<&Value>,
) -> CheckOutcome {
    let now = match read_price(reader, url).await {
        Ok(now) => now,
        Err(error) => return CheckOutcome::Failed { error },
    };
    let before = state.and_then(|state| SeenPrice::deserialize(state).ok());
    let message = before.and_then(|before| {
        let currency = now.currency.as_deref();
        let new = shown(now.amount, currency);
        let old = shown(before.price, currency);
        if now.amount == before.price {
            None
        } else if before.price == 0.0 {
            // No percentage of nothing: any change is news.
            Some(format!("{url} now costs {new} (it was {old})"))
        } else {
            let moved = (now.amount - before.price) / before.price * 100.0;
            let way = if moved > 0.0 { "up" } else { "down" };
            let size = moved.abs();
            (size > percent).then(|| format!("{url} now costs {new}, {way} {size:.1}% from {old}"))
        }
    });
    CheckOutcome::Evaluated {
        fire: message.is_some(),
        message,
        state: serde_json::to_value(SeenPrice { price: now.amount }).ok(),
    }
}

/// The price on the page at `url`, or why there is no single one.
async fn read_price<R: PageReader>(reader: &R, url: &str) -> Result<Price, String> {
    let page = reader.read(url).await?;
    page_price(&page).map_err(|why| match why {
        NoPrice::Missing => format!("no price found on {url}"),
        NoPrice::Several(prices) => {
            let prices: Vec<String> = prices
                .iter()
                .map(|price| shown(*price, /*currency*/ None))
                .collect();
            format!(
                "{url} shows more than one price ({}); a price watch needs a page with one product",
                prices.join(", ")
            )
        }
    })
}

/// A price as an alert shows it: two decimals, then the currency when known.
fn shown(amount: f64, currency: Option<&str>) -> String {
    match currency {
        Some(currency) => format!("{amount:.2} {currency}"),
        None => format!("{amount:.2}"),
    }
}

/// The page's one price: from its JSON-LD, else its OpenGraph tags, else its microdata, else a
/// dollar amount in its text; metadata price and currency fall back independently.
pub(crate) fn page_price(page: &Page) -> Result<Price, NoPrice> {
    let metadata = page.html.as_deref().map(metadata).unwrap_or_default();
    let currency = metadata
        .json_ld
        .currency
        .or(metadata.open_graph.currency)
        .or(metadata.microdata.currency);
    let prices = [
        metadata.json_ld.prices,
        metadata.open_graph.prices,
        metadata.microdata.prices,
    ]
    .into_iter()
    .find(|prices| !prices.is_empty());
    let found = match prices {
        Some(prices) => Found { prices, currency },
        None => Found {
            prices: DOLLARS
                .captures_iter(&page.text)
                .filter_map(|captures| captures[1].replace(',', "").parse().ok())
                .collect(),
            currency: Some("USD".to_string()),
        },
    };
    let mut distinct: Vec<f64> = Vec::new();
    for price in found.prices {
        if !distinct.contains(&price) {
            distinct.push(price);
        }
    }
    match distinct.as_slice() {
        [] => Err(NoPrice::Missing),
        [amount] => Ok(Price {
            amount: *amount,
            currency: found.currency,
        }),
        _ => Err(NoPrice::Several(distinct)),
    }
}

/// Prices one source gave, with its currency.
#[derive(Default)]
struct Found {
    prices: Vec<f64>,
    currency: Option<String>,
}

/// The prices a page's metadata gives, by source.
#[derive(Default)]
struct Metadata {
    json_ld: Found,
    open_graph: Found,
    microdata: Found,
}

/// Reads the page's JSON-LD blocks, OpenGraph tags and microdata for prices and currencies, in
/// the order the page has them.
fn metadata(html: &str) -> Metadata {
    let mut page = Html::parse_document(html);
    // Template contents are separate document fragments, not part of the page's metadata or
    // an enclosing microdata element's text. Keep attributes on the template element itself.
    let fragments: Vec<_> = page
        .tree
        .nodes()
        .filter(|node| matches!(node.value(), Node::Fragment))
        .map(|node| node.id())
        .collect();
    for id in fragments {
        if let Some(mut fragment) = page.tree.get_mut(id) {
            fragment.detach();
        }
    }
    let mut found = Metadata::default();
    // Walk the attached DOM in document order, including the document element. Allocation
    // order can differ when the HTML parser reparents elements (for example around tables).
    for item in page
        .tree
        .root()
        .descendants()
        .filter_map(ElementRef::wrap)
        .filter(|item| METADATA.matches(item))
    {
        if item.value().name() == "script"
            && item
                .attr("type")
                .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("application/ld+json"))
        {
            if let Ok(block) = serde_json::from_str::<Value>(&item.text().collect::<String>()) {
                json_ld_prices(&block, &mut found.json_ld);
            }
            continue;
        }
        if item.value().name() == "meta"
            && let (Some(property), Some(content)) = (item.attr("property"), item.attr("content"))
        {
            if property.contains("price:amount") {
                found.open_graph.prices.extend(parse_currency(content));
            } else if property.contains("price:currency") && found.open_graph.currency.is_none() {
                found.open_graph.currency = Some(content.to_string());
            }
        }
        let value = || match item.attr("content") {
            Some(content) => content.to_string(),
            None => item.text().collect(),
        };
        match item.attr("itemprop") {
            Some("price") => found
                .microdata
                .prices
                .extend(parse_currency(value().trim())),
            Some("priceCurrency") if found.microdata.currency.is_none() => {
                let value = value();
                let value = value.trim();
                if !value.is_empty() {
                    found.microdata.currency = Some(value.to_string());
                }
            }
            _ => {}
        }
    }
    found
}

/// Every `price` in a JSON-LD block, at any depth, in the order written, and the first currency.
fn json_ld_prices(block: &Value, found: &mut Found) {
    let mut values = vec![block];
    while let Some(value) = values.pop() {
        match value {
            Value::Object(fields) => {
                for (key, field) in fields {
                    match key.as_str() {
                        "price" | "Price" => match field {
                            Value::Array(items) => {
                                found.prices.extend(items.iter().filter_map(json_price));
                            }
                            other => found.prices.extend(json_price(other)),
                        },
                        "priceCurrency" | "currency" if found.currency.is_none() => {
                            if let Value::String(currency) = field {
                                found.currency = Some(currency.clone());
                            }
                        }
                        _ => {}
                    }
                }
                values.extend(fields.values().rev());
            }
            Value::Array(items) => values.extend(items.iter().rev()),
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
        }
    }
}

/// A JSON-LD price: a number, or a string read as `parse_currency` reads it.
fn json_price(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => parse_currency(text),
        Value::Null | Value::Bool(_) | Value::Array(_) | Value::Object(_) => None,
    }
}

/// A price written in any common way as a number: "1,299" and "1,400.00" are 1299 and 1400,
/// "39,99" and "1.400,00" are 39.99 and 1400; none when no number is left.
pub(crate) fn parse_currency(raw: &str) -> Option<f64> {
    let standardized = if raw.contains(',') && raw.contains('.') {
        // The separator that comes last is the decimal one.
        if raw.rfind('.') > raw.rfind(',') {
            raw.replace(',', "")
        } else {
            raw.replace('.', "").replace(',', ".")
        }
    } else if THOUSANDS_ONLY.is_match(raw) {
        raw.replace(',', "")
    } else {
        raw.replace(',', ".")
    };
    let numeric = NOT_NUMERIC.replace_all(&standardized, "");
    if numeric.is_empty() {
        return None;
    }
    numeric.parse().ok()
}

#[cfg(test)]
#[path = "price_tests.rs"]
mod tests;
