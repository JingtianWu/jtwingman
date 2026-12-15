use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicI64;
use std::sync::atomic::Ordering;

use codex_inbox::Delivery;
use codex_inbox::Inbox;
use codex_inbox::InboxItem;
use codex_inbox::ItemKind;
use codex_inbox::item_id;
use codex_scheduler::Clock;
use codex_scheduler::Job;
use codex_scheduler::JobStore;
use codex_scheduler::Payload;
use codex_scheduler::Schedule;
use codex_scheduler::Scheduler;
use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;
use crate::reader::Page;

pub(crate) const URL: &str = "https://shop.example/kettle";
const T0: i64 = 1_800_000_000_000;
const MINUTE: i64 = 60_000;

/// A page reader that answers with the text the test gave each address. Clones share it.
#[derive(Clone, Default)]
pub(crate) struct StandInReader {
    pages: Arc<Mutex<HashMap<String, String>>>,
}

impl StandInReader {
    /// From now on the page at `url` reads as `text`.
    pub(crate) fn show(&self, url: &str, text: &str) {
        self.pages
            .lock()
            .unwrap()
            .insert(url.to_string(), text.to_string());
    }
}

impl PageReader for StandInReader {
    async fn read(&self, url: &str) -> Result<Page, String> {
        let text = self.pages.lock().unwrap().get(url).cloned();
        text.map(|text| Page { text, html: None })
            .ok_or_else(|| format!("no page at {url}"))
    }
}

struct FakeClock(AtomicI64);

impl Clock for FakeClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// JT's watch checks with pages read by a stand-in.
struct StandInChecks(StandInReader);

impl CheckResolver for StandInChecks {
    fn resolve(&self, check: &Value) -> Result<Box<dyn TypedCheck>, String> {
        resolve(check, self.0.clone())
    }
}

/// Runs one watch's check again and again, keeping what it keeps between runs as the scheduler
/// does: replaced by an evaluated run, left alone by a failed one.
pub(crate) struct Runs {
    check: Box<dyn TypedCheck>,
    state: Option<Value>,
}

impl Runs {
    pub(crate) fn of(check: Box<dyn TypedCheck>) -> Self {
        Self { check, state: None }
    }

    pub(crate) async fn next(&mut self) -> CheckOutcome {
        let outcome = self.check.run(self.state.as_ref()).await;
        if let CheckOutcome::Evaluated {
            state: Some(state), ..
        } = &outcome
        {
            self.state = Some(state.clone());
        }
        outcome
    }
}

/// A run that raises nothing and keeps `state`.
pub(crate) fn quiet(state: Value) -> CheckOutcome {
    CheckOutcome::Evaluated {
        fire: false,
        message: None,
        state: Some(state),
    }
}

/// A run that raises `message` and keeps `state`.
pub(crate) fn fired(message: &str, state: Value) -> CheckOutcome {
    CheckOutcome::Evaluated {
        fire: true,
        message: Some(message.to_string()),
        state: Some(state),
    }
}

#[test]
fn watch_definitions_are_checked() {
    let appears = |text: &str| Watch::TextAppears {
        url: URL.to_string(),
        text: text.to_string(),
    };
    let disappears = |text: &str| Watch::TextDisappears {
        url: URL.to_string(),
        text: text.to_string(),
    };
    let below = |price| Watch::PriceBelow {
        url: URL.to_string(),
        price,
    };
    let change = |percent| Watch::PriceChange {
        url: URL.to_string(),
        percent,
    };
    let files = |folder: &str| Watch::NewFiles {
        folder: PathBuf::from(folder),
    };
    let watches = [
        (
            "a page",
            Watch::PageChange {
                url: URL.to_string(),
            },
            Ok(()),
        ),
        ("text", appears("In stock"), Ok(())),
        ("300 characters", appears(&"é".repeat(300)), Ok(())),
        ("text to go", disappears("Sold out"), Ok(())),
        ("no text", appears(""), Err(InvalidWatch::Text)),
        ("blank text", disappears(" \n\t "), Err(InvalidWatch::Text)),
        (
            "301 characters",
            appears(&"é".repeat(301)),
            Err(InvalidWatch::Text),
        ),
        ("a price", below(19.99), Ok(())),
        ("a zero price", below(0.0), Err(InvalidWatch::Price)),
        ("a negative price", below(-5.0), Err(InvalidWatch::Price)),
        (
            "an infinite price",
            below(f64::INFINITY),
            Err(InvalidWatch::Price),
        ),
        ("no price", below(f64::NAN), Err(InvalidWatch::Price)),
        ("a percentage", change(5.0), Ok(())),
        ("a zero percentage", change(0.0), Err(InvalidWatch::Percent)),
        ("a whole percent", change(100.0), Ok(())),
        (
            "over 100 percent",
            change(100.5),
            Err(InvalidWatch::Percent),
        ),
        (
            "a negative percentage",
            change(-1.0),
            Err(InvalidWatch::Percent),
        ),
        (
            "an infinite percentage",
            change(f64::INFINITY),
            Err(InvalidWatch::Percent),
        ),
        (
            "no percentage",
            change(f64::NAN),
            Err(InvalidWatch::Percent),
        ),
        ("a folder", files("/Users/jt/Downloads"), Ok(())),
        (
            "a relative folder",
            files("Downloads"),
            Err(InvalidWatch::Folder),
        ),
        (
            "a home-relative folder",
            files("~/Downloads"),
            Err(InvalidWatch::Folder),
        ),
        ("no folder", files(""), Err(InvalidWatch::Folder)),
    ];
    let checked: Vec<_> = watches
        .iter()
        .map(|(case, watch, _)| (*case, watch.validate()))
        .collect();
    let expected: Vec<_> = watches
        .iter()
        .map(|(case, _, result)| (*case, *result))
        .collect();
    assert_eq!(checked, expected);

    let intervals = [0, 1, Watch::DEFAULT_INTERVAL_MINUTES, 10_080, 10_081];
    assert_eq!(
        intervals.map(Watch::validate_interval),
        [
            Err(InvalidWatch::Interval),
            Ok(()),
            Ok(()),
            Ok(()),
            Err(InvalidWatch::Interval),
        ]
    );
}

#[tokio::test]
async fn each_watch_kind_is_a_typed_check() {
    let folder = tempfile::tempdir().unwrap();
    let reader = StandInReader::default();
    reader.show(URL, "Sold out. Back soon at $24.99.");
    let page_change = json!({ "kind": "pageChange", "url": URL });
    let text_appears = json!({ "kind": "textAppears", "url": URL, "text": "In stock" });
    let text_disappears = json!({ "kind": "textDisappears", "url": URL, "text": "Sold out" });
    let price_below = json!({ "kind": "priceBelow", "url": URL, "price": 20.0 });
    let price_change = json!({ "kind": "priceChange", "url": URL, "percent": 5.0 });
    let new_files = json!({ "kind": "newFiles", "folder": folder.path() });

    // Every kind evaluates.
    let mut outcomes = Vec::new();
    for kind in [
        &page_change,
        &text_appears,
        &text_disappears,
        &price_below,
        &price_change,
        &new_files,
    ] {
        let check = resolve(kind, reader.clone()).expect("a watch kind resolves");
        outcomes.push(check.run(/*state*/ None).await);
    }
    assert_eq!(
        outcomes,
        vec![
            quiet(json!({
                "hash": "275047ea121c664c5ac7eb5084611535500b7a9e0da03b194051b0ecf3f54bc8",
                "timelessHash": "275047ea121c664c5ac7eb5084611535500b7a9e0da03b194051b0ecf3f54bc8",
                "lines": ["Sold out. Back soon at $24.99."],
            })),
            quiet(json!({ "present": false })),
            quiet(json!({ "present": true })),
            quiet(json!({ "price": 24.99, "below": false })),
            quiet(json!({ "price": 24.99 })),
            quiet(json!({ "names": [] })),
        ]
    );

    // JT's own reader reads only public pages, so each watch that reads a local one fails.
    let local = "http://127.0.0.1:9/";
    let mut outcomes = Vec::new();
    for kind in [
        json!({ "kind": "pageChange", "url": local }),
        json!({ "kind": "textAppears", "url": local, "text": "In stock" }),
        json!({ "kind": "textDisappears", "url": local, "text": "Sold out" }),
        json!({ "kind": "priceBelow", "url": local, "price": 20.0 }),
        json!({ "kind": "priceChange", "url": local, "percent": 5.0 }),
    ] {
        let check = WatchChecks.resolve(&kind).expect("a watch kind resolves");
        outcomes.push(check.run(/*state*/ None).await);
    }
    let refused = CheckOutcome::Failed {
        error: format!("{local} is not a public address: 127.0.0.1 is loopback"),
    };
    assert_eq!(outcomes, vec![refused; 5]);
}

#[test]
fn other_checks_are_not_watches() {
    for check in [
        json!({ "kind": "script", "source": "return {fire: true}" }),
        json!({ "kind": "pageChange" }),
    ] {
        assert!(WatchChecks.resolve(&check).is_err(), "{check}");
    }
}

#[tokio::test]
async fn a_watch_alert_reaches_the_inbox_through_the_scheduler() {
    let data = tempfile::tempdir().unwrap();
    let reader = StandInReader::default();
    let clock = Arc::new(FakeClock(AtomicI64::new(T0)));
    let inbox = Inbox::open(data.path().join("inbox"));
    let store = JobStore::new(data.path().join("schedules"));
    let interval = i64::from(Watch::DEFAULT_INTERVAL_MINUTES) * MINUTE;
    let job = Job::new(
        "Kettle back in stock".to_string(),
        Schedule::Every {
            every_ms: interval,
            anchor_ms: None,
        },
        Payload::Check {
            check: json!({ "kind": "textAppears", "url": URL, "text": "In stock" }),
        },
        T0,
    );
    store.save(&job).unwrap();
    let scheduler = Scheduler::new(
        store,
        clock.clone(),
        Arc::new(StandInChecks(reader.clone())),
        inbox.clone(),
    );

    // The first check saves the baseline, the second fires, the third stays quiet.
    for (run, page) in [
        (1, "Kettle. Sold out."),
        (2, "Kettle. In stock."),
        (3, "Kettle. In stock."),
    ] {
        reader.show(URL, page);
        clock.0.store(T0 + run * interval, Ordering::SeqCst);
        scheduler.tick().await;
    }

    let items = inbox.list().unwrap();
    let key = format!("schedule:{}:{}", job.id, T0 + 2 * interval);
    let raised = items.first().map(|item| (item.created_at, item.updated_at));
    let (created_at, updated_at) = raised.expect("one item");
    assert_eq!(
        items,
        vec![InboxItem {
            id: item_id(&key),
            key,
            kind: ItemKind::Watch,
            title: "Kettle back in stock".to_string(),
            body: format!("\"In stock\" appeared on {URL}"),
            conversation_id: None,
            delegation_id: None,
            schedule_id: Some(job.id),
            request_id: None,
            read: false,
            // Raised by the scheduler with no listener here to deliver it.
            delivery: Delivery::Pending,
            resolved: false,
            occurrences: 1,
            snoozed_until: None,
            created_at,
            updated_at,
        }]
    );
}
