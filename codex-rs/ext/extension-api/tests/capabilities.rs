use codex_extension_api::EntryInjector;
use codex_extension_api::NoopEntryInjector;
use codex_history::entry::EntryBody;
use codex_history::entry::EntryContent;
use codex_history::entry::MessageEntry;
use codex_history::entry::MessageRole;
use codex_history::entry::NewEntry;
use pretty_assertions::assert_eq;

#[tokio::test]
async fn noop_entry_injector_returns_original_entries() {
    let entries = vec![NewEntry::new(EntryBody::Message(MessageEntry {
        role: MessageRole::User,
        content: vec![EntryContent::Text {
            text: "keep this input".to_string(),
        }],
        phase: None,
        signature: None,
    }))];

    let returned_entries = NoopEntryInjector
        .inject_entries(entries.clone())
        .await
        .expect_err("noop injector should reject same-turn injection");

    assert_eq!(returned_entries, entries);
}
