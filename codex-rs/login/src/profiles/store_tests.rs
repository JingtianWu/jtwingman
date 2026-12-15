use super::*;
use crate::profiles::OAuthMetadata;
use pretty_assertions::assert_eq;
use serde_json::json;

const NOW: EpochMs = 1_800_000_000_000;

fn api_key(provider: &str, key: &str) -> ProfileCredential {
    ProfileCredential::ApiKey {
        provider: provider.to_string(),
        key: key.to_string(),
        email: None,
        display_name: None,
        metadata: Default::default(),
    }
}

fn read_json(path: &Path) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(path).expect("read")).expect("json")
}

#[test]
fn profiles_are_kept_in_the_credential_files_readable_only_by_the_user() {
    let data_folder = tempfile::tempdir().expect("data folder");
    let store = ProfileStore::new(data_folder.path());
    assert_eq!(store.load().expect("load"), Profiles::default());
    // Reading creates nothing.
    assert!(!data_folder.path().join("credentials").exists());

    store
        .upsert("anthropic:default", api_key("anthropic", "sk-ant"))
        .expect("upsert");
    store
        .upsert(
            "openai:me@example.com",
            ProfileCredential::OAuth {
                provider: "openai".to_string(),
                access: "acc".to_string(),
                refresh: "ref".to_string(),
                expires: NOW,
                email: Some("me@example.com".to_string()),
                display_name: None,
                metadata: Box::new(OAuthMetadata {
                    account_id: Some("acct".to_string()),
                    ..OAuthMetadata::default()
                }),
            },
        )
        .expect("upsert");

    let path = data_folder.path().join("credentials").join(PROFILES_FILE);
    assert_eq!(
        read_json(&path),
        json!({
            "version": 1,
            "profiles": {
                "anthropic:default": {"type": "api_key", "provider": "anthropic", "key": "sk-ant"},
                "openai:me@example.com": {
                    "type": "oauth",
                    "provider": "openai",
                    "access": "acc",
                    "refresh": "ref",
                    "expires": NOW,
                    "email": "me@example.com",
                    "accountId": "acct"
                }
            }
        })
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path)
            .expect("metadata")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    // Nothing but profiles changed, so there is no state file yet.
    assert!(!store.state_path().exists());
    let loaded = store.load().expect("load");
    assert_eq!(loaded.profiles.len(), 2);
}

#[test]
fn selection_state_is_kept_apart_from_the_secrets() {
    let data_folder = tempfile::tempdir().expect("data folder");
    let store = ProfileStore::new(data_folder.path());
    store
        .upsert("openai:default", api_key("openai", "sk-1"))
        .expect("upsert");
    let profiles_before = std::fs::read(store.profiles_path()).expect("read");

    store
        .mark_failure("openai:default", FailureReason::Overloaded, None, NOW)
        .expect("failure");
    store
        .update(|profiles| {
            profiles.set_order("openai", vec!["openai:default".to_string()]);
            ((), true)
        })
        .expect("order");

    assert_eq!(
        std::fs::read(store.profiles_path()).expect("read"),
        profiles_before
    );
    let state = read_json(&store.state_path());
    assert_eq!(state["version"], json!(1));
    assert_eq!(state["order"], json!({"openai": ["openai:default"]}));
    assert_eq!(
        state["usageStats"]["openai:default"]["cooldownUntil"],
        json!(NOW + 30_000)
    );
    assert_eq!(
        state["usageStats"]["openai:default"]["cooldownReason"],
        json!("overloaded")
    );

    store
        .mark_success("openai", "openai:default", NOW + 40_000)
        .expect("success");
    let (order, profiles) = store
        .order("openai", None, None, NOW + 40_001)
        .expect("order");
    assert_eq!(order, vec!["openai:default"]);
    assert_eq!(
        profiles.last_good.get("openai").map(String::as_str),
        Some("openai:default")
    );

    assert!(store.remove("openai:default").expect("remove"));
    let state = read_json(&store.state_path());
    assert_eq!(state["order"], json!({}));
    assert_eq!(state["lastGood"], json!({}));
    assert_eq!(state["usageStats"], json!({}));
}

#[test]
fn a_file_jt_cannot_read_is_never_overwritten() {
    let data_folder = tempfile::tempdir().expect("data folder");
    let store = ProfileStore::new(data_folder.path());
    std::fs::create_dir_all(data_folder.path().join("credentials")).expect("folder");

    std::fs::write(store.profiles_path(), r#"{"version": 2, "profiles": {}}"#).expect("write");
    assert!(matches!(
        store.load(),
        Err(ProfileStoreError::NewerVersion { version: 2, .. })
    ));
    assert!(
        store
            .upsert("openai:default", api_key("openai", "sk"))
            .is_err()
    );
    assert_eq!(
        std::fs::read_to_string(store.profiles_path()).expect("read"),
        r#"{"version": 2, "profiles": {}}"#
    );

    std::fs::write(store.profiles_path(), "not json").expect("write");
    assert!(matches!(
        store.load(),
        Err(ProfileStoreError::Unreadable { .. })
    ));
    assert!(
        store
            .upsert("openai:default", api_key("openai", "sk"))
            .is_err()
    );
    assert_eq!(
        std::fs::read_to_string(store.profiles_path()).expect("read"),
        "not json"
    );
}

#[test]
fn concurrent_changes_are_all_kept() {
    let data_folder = tempfile::tempdir().expect("data folder");
    let threads: Vec<_> = (0..8)
        .map(|index| {
            let store = ProfileStore::new(data_folder.path());
            std::thread::spawn(move || {
                store
                    .upsert(&format!("p:{index}"), api_key("p", &format!("sk-{index}")))
                    .expect("upsert");
            })
        })
        .collect();
    for thread in threads {
        thread.join().expect("join");
    }
    let profiles = ProfileStore::new(data_folder.path()).load().expect("load");
    assert_eq!(profiles.profiles.len(), 8);
}
