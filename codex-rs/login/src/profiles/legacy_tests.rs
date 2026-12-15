use pretty_assertions::assert_eq;

use super::*;

fn key_of(store: &ProfileStore, profile_id: &str) -> Option<String> {
    match store.load().ok()?.profiles.get(profile_id)? {
        ProfileCredential::ApiKey { key, .. } => Some(key.clone()),
        _ => None,
    }
}

#[test]
fn old_keys_move_into_the_profiles_once() {
    let home = tempfile::tempdir().expect("home");
    let folder = home.path().join("credentials");
    std::fs::create_dir_all(&folder).expect("credentials");
    std::fs::write(
        home.path().join("auth.json"),
        r#"{"auth_mode":"apikey","OPENAI_API_KEY":" sk-old "}"#,
    )
    .expect("auth.json");
    std::fs::write(folder.join("anthropic.json"), r#"{"key":"sk-ant-old"}"#).expect("anthropic");
    std::fs::write(folder.join("notes.json"), r#"{"key":"x","other":1}"#).expect("notes");

    assert_eq!(
        import_legacy_keys(home.path(), &BTreeMap::new()).expect("import"),
        vec!["openai".to_string(), "anthropic".to_string()]
    );
    let store = ProfileStore::new(home.path());
    assert_eq!(key_of(&store, "openai:default").as_deref(), Some("sk-old"));
    assert_eq!(
        key_of(&store, "anthropic:default").as_deref(),
        Some("sk-ant-old")
    );
    assert!(!home.path().join("auth.json").exists());
    assert!(!folder.join("anthropic.json").exists());
    // A file holding more than a key is not an old key file.
    assert!(folder.join("notes.json").exists());
    // Nothing is left to move the next time.
    assert_eq!(
        import_legacy_keys(home.path(), &BTreeMap::new()).expect("import"),
        Vec::<String>::new()
    );
}

#[test]
fn a_stored_profile_wins_and_a_sign_in_file_stays() {
    let home = tempfile::tempdir().expect("home");
    let store = ProfileStore::new(home.path());
    store
        .upsert(
            "openai:default",
            ProfileCredential::ApiKey {
                provider: "openai".to_string(),
                key: "sk-new".to_string(),
                email: None,
                display_name: None,
                metadata: Default::default(),
            },
        )
        .expect("profile");
    std::fs::write(
        home.path().join("credentials").join("openai.json"),
        r#"{"key":"sk-old"}"#,
    )
    .expect("old key");
    std::fs::write(
        home.path().join("auth.json"),
        r#"{"OPENAI_API_KEY":"sk-old","tokens":{"access_token":"a"}}"#,
    )
    .expect("auth.json");

    assert_eq!(
        import_legacy_keys(home.path(), &BTreeMap::new()).expect("import"),
        Vec::<String>::new()
    );
    assert_eq!(key_of(&store, "openai:default").as_deref(), Some("sk-new"));
    assert!(home.path().join("auth.json").exists());
    assert!(home.path().join("credentials").join("openai.json").exists());
}

#[test]
fn a_shared_credential_moves_without_replacing_existing_profiles() {
    let home = tempfile::tempdir().expect("home");
    let store = ProfileStore::new(home.path());
    store
        .upsert(
            "custom_a:default",
            ProfileCredential::ApiKey {
                provider: "custom_a".to_string(),
                key: "sk-new".to_string(),
                email: None,
                display_name: None,
                metadata: Default::default(),
            },
        )
        .expect("profile");
    let path = home.path().join("credentials/work-key.json");
    std::fs::write(&path, r#"{"key":"sk-old"}"#).expect("old key");
    let mappings = BTreeMap::from([(
        "work-key".to_string(),
        vec!["custom_a".to_string(), "custom_b".to_string()],
    )]);

    assert_eq!(
        import_legacy_keys(home.path(), &mappings).expect("import"),
        vec!["custom_b".to_string()]
    );
    assert_eq!(
        key_of(&store, "custom_a:default").as_deref(),
        Some("sk-new")
    );
    assert_eq!(
        key_of(&store, "custom_b:default").as_deref(),
        Some("sk-old")
    );
    assert_eq!(key_of(&store, "work-key:default"), None);
    assert!(!path.exists());
}
