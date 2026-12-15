use std::sync::Arc;
use std::sync::Mutex;

use codex_scheduler::CheckOutcome;
use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;
use crate::resolve;
use crate::tests::Runs;
use crate::tests::URL;
use crate::tests::fired;
use crate::tests::quiet;

/// A page reader that answers with the page the test shows. Clones share it.
#[derive(Clone, Default)]
struct Shop(Arc<Mutex<Option<Page>>>);

impl Shop {
    fn show(&self, page: Page) {
        *self.0.lock().unwrap() = Some(page);
    }
}

impl PageReader for Shop {
    async fn read(&self, url: &str) -> Result<Page, String> {
        let page = self.0.lock().unwrap().clone();
        page.ok_or_else(|| format!("no page at {url}"))
    }
}

fn page(html: &str, text: &str) -> Page {
    Page {
        text: text.to_string(),
        html: Some(html.to_string()),
    }
}

/// A product page whose JSON-LD gives `amount` in US dollars.
fn priced(amount: f64) -> Page {
    page(
        &format!(
            r#"<script type="application/ld+json">{{"@type": "Product", "name": "Kettle",
               "offers": {{"@type": "Offer", "price": {amount}, "priceCurrency": "USD"}}}}</script>"#
        ),
        "Kettle",
    )
}

/// Runs of a price watch over each page in turn, keeping its state as the scheduler does.
async fn runs_over(watch: Value, pages: Vec<Page>) -> Vec<CheckOutcome> {
    let shop = Shop::default();
    let mut runs = Runs::of(resolve(&watch, shop.clone()).expect("a price watch"));
    let mut outcomes = Vec::new();
    for page in pages {
        shop.show(page);
        outcomes.push(runs.next().await);
    }
    outcomes
}

fn price(amount: f64, currency: &str) -> Result<Price, NoPrice> {
    Ok(Price {
        amount,
        currency: Some(currency.to_string()),
    })
}

#[test]
fn prices_come_from_json_ld_then_open_graph_then_microdata_then_text() {
    let json_ld = r#"<script type="application/ld+json">
        {"@type": "Product", "offers": {"price": "39,99", "priceCurrency": "EUR"}}</script>"#;
    let open_graph = r#"<meta property="og:price:amount" content="20.00">
        <meta property="og:price:currency" content="GBP">"#;
    let microdata = r#"<div itemscope><span itemprop="price">1.234,50</span>
        <meta itemprop="priceCurrency" content="CHF"></div>"#;
    let text = "Kettle, now $1,040.50 with free delivery";
    let pages = [
        page(&format!("{json_ld}{open_graph}{microdata}"), text),
        page(&format!("{open_graph}{microdata}"), text),
        page(microdata, text),
        Page {
            text: text.to_string(),
            html: None,
        },
    ];
    let prices: Vec<_> = pages.iter().map(page_price).collect();
    assert_eq!(
        prices,
        vec![
            price(39.99, "EUR"),
            price(20.0, "GBP"),
            price(1234.5, "CHF"),
            price(1040.5, "USD"),
        ]
    );
}

#[test]
fn metadata_price_and_currency_fall_back_independently() {
    let json_price = r#"<script type="application/ld+json">{"price": "25.00"}</script>"#;
    let og_price = r#"<meta property="og:price:amount" content="25.00">"#;
    let og_currency = r#"<meta property="og:price:currency" content="EUR">"#;
    let micro_currency = r#"<meta itemprop="priceCurrency" content="GBP">"#;
    let pages = [
        page(&format!("{json_price}{og_currency}{micro_currency}"), "$30"),
        page(&format!("{json_price}{micro_currency}"), "$30"),
        page(&format!("{og_price}{micro_currency}"), "$30"),
        // A higher-priority source can supply currency without supplying the price.
        page(
            &format!(
                r#"<script type="application/ld+json">{{"priceCurrency":"CHF"}}</script>
                   {og_price}{og_currency}"#
            ),
            "$30",
        ),
        // The dollar-text fallback still identifies its own currency.
        page(micro_currency, "$30"),
    ];
    assert_eq!(
        pages.iter().map(page_price).collect::<Vec<_>>(),
        vec![
            price(25.0, "EUR"),
            price(25.0, "GBP"),
            price(25.0, "GBP"),
            price(25.0, "CHF"),
            price(30.0, "USD"),
        ],
    );
}

#[test]
fn metadata_preserves_document_tree_boundaries_and_order() {
    let cases = [
        (
            "template metadata",
            r#"<template><script type="application/ld+json">{"price":5}</script>
                <meta property="og:price:amount" content="10">
                <span itemprop="price">15</span></template>
                <span itemprop="price">25</span><meta itemprop="priceCurrency" content="EUR">"#,
        ),
        (
            "template text inside microdata",
            r#"<span itemprop="price">2<template>0</template>5</span>
                <span itemprop="priceCurrency">E<template>GBP</template>UR</span>"#,
        ),
        (
            "currency moved before a table by HTML repair",
            r#"<table><tr><td><span itemprop="priceCurrency">GBP</span></td></tr>
                <span itemprop="priceCurrency">EUR</span></table>
                <meta itemprop="price" content="25">"#,
        ),
        (
            "attributes on the document element and template itself",
            r#"<html itemprop="priceCurrency" content="EUR"><body>
                <template itemprop="price" content="25"><span itemprop="price">10</span></template>
                </body></html>"#,
        ),
        (
            "JSON-LD scripts do not also supply microdata",
            r#"<script type="application/ld+json" itemprop="price" content="10">invalid</script>
                <meta itemprop="price" content="25"><meta itemprop="priceCurrency" content="EUR">"#,
        ),
    ];
    assert_eq!(
        cases.map(|(case, html)| (case, page_price(&page(html, "")))),
        cases.map(|(case, _)| (case, price(25.0, "EUR"))),
    );
}

#[test]
fn numbers_parse_as_parse_currency() {
    let written = [
        "1,299",
        "39,99",
        "1.400,00",
        "1,400.00",
        "$ 159",
        "€12,50",
        "USD 1,299.99",
        "1.299",
        "-5",
        "Call us",
        "1.2.3",
    ];
    let parsed: Vec<_> = written
        .iter()
        .map(|raw| (*raw, parse_currency(raw)))
        .collect();
    assert_eq!(
        parsed,
        vec![
            ("1,299", Some(1299.0)),
            ("39,99", Some(39.99)),
            ("1.400,00", Some(1400.0)),
            ("1,400.00", Some(1400.0)),
            ("$ 159", Some(159.0)),
            ("€12,50", Some(12.5)),
            ("USD 1,299.99", Some(1299.99)),
            ("1.299", Some(1.299)),
            ("-5", Some(-5.0)),
            ("Call us", None),
            ("1.2.3", None),
        ]
    );
}

#[tokio::test]
async fn the_first_price_check_is_a_baseline() {
    let mut outcomes = runs_over(
        json!({ "kind": "priceBelow", "url": URL, "price": 30.0 }),
        vec![priced(25.0)],
    )
    .await;
    outcomes.extend(
        runs_over(
            json!({ "kind": "priceChange", "url": URL, "percent": 10.0 }),
            vec![priced(25.0)],
        )
        .await,
    );
    // Already below the value, the first check still raises nothing.
    assert_eq!(
        outcomes,
        vec![
            quiet(json!({ "price": 25.0, "below": true })),
            quiet(json!({ "price": 25.0 })),
        ]
    );
}

#[tokio::test]
async fn price_below_fires_once_on_the_transition() {
    let outcomes = runs_over(
        json!({ "kind": "priceBelow", "url": URL, "price": 20.0 }),
        [25.0, 22.0, 18.0, 17.0, 21.0, 19.5].map(priced).to_vec(),
    )
    .await;
    assert_eq!(
        outcomes,
        vec![
            quiet(json!({ "price": 25.0, "below": false })),
            quiet(json!({ "price": 22.0, "below": false })),
            fired(
                &format!("{URL} now costs 18.00 USD, below 20.00 USD (it was 22.00 USD)"),
                json!({ "price": 18.0, "below": true }),
            ),
            quiet(json!({ "price": 17.0, "below": true })),
            quiet(json!({ "price": 21.0, "below": false })),
            fired(
                &format!("{URL} now costs 19.50 USD, below 20.00 USD (it was 21.00 USD)"),
                json!({ "price": 19.5, "below": true }),
            ),
        ]
    );
}

#[tokio::test]
async fn a_price_change_beyond_the_percentage_fires() {
    let outcomes = runs_over(
        json!({ "kind": "priceChange", "url": URL, "percent": 10.0 }),
        [100.0, 115.0, 100.0].map(priced).to_vec(),
    )
    .await;
    assert_eq!(
        outcomes,
        vec![
            quiet(json!({ "price": 100.0 })),
            fired(
                &format!("{URL} now costs 115.00 USD, up 15.0% from 100.00 USD"),
                json!({ "price": 115.0 }),
            ),
            fired(
                &format!("{URL} now costs 100.00 USD, down 13.0% from 115.00 USD"),
                json!({ "price": 100.0 }),
            ),
        ]
    );
}

#[tokio::test]
async fn a_smaller_price_change_stays_quiet() {
    // Each change is measured from the last check's price, so two steps of 5% stay quiet.
    let mut outcomes = runs_over(
        json!({ "kind": "priceChange", "url": URL, "percent": 10.0 }),
        [100.0, 105.0, 110.25].map(priced).to_vec(),
    )
    .await;
    // A change of exactly the percentage is not more than it.
    outcomes.extend(
        runs_over(
            json!({ "kind": "priceChange", "url": URL, "percent": 10.0 }),
            [100.0, 110.0].map(priced).to_vec(),
        )
        .await,
    );
    assert_eq!(
        outcomes,
        vec![
            quiet(json!({ "price": 100.0 })),
            quiet(json!({ "price": 105.0 })),
            quiet(json!({ "price": 110.25 })),
            quiet(json!({ "price": 100.0 })),
            quiet(json!({ "price": 110.0 })),
        ]
    );
}

#[tokio::test]
async fn no_price_or_several_prices_fail_the_check() {
    let several = page(
        r#"<script type="application/ld+json">{"@type": "Product", "offers": [
            {"@type": "Offer", "price": "10.00"}, {"@type": "Offer", "price": "12.50"}]}</script>"#,
        "Kettles",
    );
    // One price written several ways is still one price.
    let one = page(
        r#"<script type="application/ld+json">[{"offers": {"price": "$159"}},
            {"offers": {"price": 159}}, {"offers": {"price": "159.00"}}]</script>"#,
        "Kettle",
    );
    let outcomes = runs_over(
        json!({ "kind": "priceBelow", "url": URL, "price": 200.0 }),
        vec![page("<p>Kettle</p>", "Kettle"), several, one],
    )
    .await;
    assert_eq!(
        outcomes,
        vec![
            CheckOutcome::Failed {
                error: format!("no price found on {URL}"),
            },
            CheckOutcome::Failed {
                error: format!(
                    "{URL} shows more than one price (10.00, 12.50); a price watch needs a \
                     page with one product"
                ),
            },
            quiet(json!({ "price": 159.0, "below": true })),
        ]
    );
}
