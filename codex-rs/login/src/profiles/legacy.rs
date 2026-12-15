//! Keys JT kept before the credential profiles, moved into the profiles once: OpenAI's API key
//! in the data folder's `auth.json` (`OPENAI_API_KEY`) and each provider key in
//! `credentials/<credential>.json` (`{"key": "..."}`). A key never replaces a profile already
//! stored; a moved key's old file is removed, and any other file stays as it is.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::Map;
use serde_json::Value;

use super::ProfileCredential;
use super::ProfileStore;
use super::default_profile_id;
use super::store::LOCK_FILE;
use super::store::PROFILES_FILE;
use super::store::STATE_FILE;

const AUTH_FILE: &str = "auth.json";
const OPENAI_PROVIDER_ID: &str = "openai";

/// What one old file holds: its key, if that is all it holds.
fn lone_key(object: &Map<String, Value>, key_field: &str, allowed: &[&str]) -> Option<String> {
    if object
        .keys()
        .any(|field| field != key_field && !allowed.contains(&field.as_str()))
    {
        return None;
    }
    object
        .get(key_field)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .map(str::to_string)
}

fn read_object(path: &Path) -> Option<Map<String, Value>> {
    let text = std::fs::read_to_string(path).ok()?;
    match serde_json::from_str(&text).ok()? {
        Value::Object(object) => Some(object),
        _ => None,
    }
}

/// Moves one key into the profiles unless one is stored there; returns whether it moved, so
/// a key not moved keeps its file.
fn move_key(store: &ProfileStore, provider: &str, key: String) -> std::io::Result<bool> {
    let profile_id = default_profile_id(provider);
    store
        .update(|profiles| {
            if profiles.profiles.contains_key(&profile_id) {
                return (false, false);
            }
            profiles.upsert(
                &profile_id,
                ProfileCredential::ApiKey {
                    provider: provider.to_string(),
                    key,
                    email: None,
                    display_name: None,
                    metadata: Default::default(),
                },
            );
            (true, true)
        })
        .map_err(std::io::Error::other)
}

/// Moves the old keys of `data_folder` into its profiles; returns the providers moved.
/// `credential_providers` maps old credential names to the providers that use them. A file
/// without a configured mapping uses its own name as the provider.
pub fn import_legacy_keys(
    data_folder: &Path,
    credential_providers: &BTreeMap<String, Vec<String>>,
) -> std::io::Result<Vec<String>> {
    let store = ProfileStore::new(data_folder);
    let mut moved = Vec::new();

    let auth_file = data_folder.join(AUTH_FILE);
    if let Some(object) = read_object(&auth_file) {
        // Only an API key moves; a file that also holds a sign-in stays as it is.
        if let Some(key) = lone_key(&object, "OPENAI_API_KEY", &["auth_mode"])
            && move_key(&store, OPENAI_PROVIDER_ID, key)?
        {
            std::fs::remove_file(&auth_file)?;
            moved.push(OPENAI_PROVIDER_ID.to_string());
        }
    }

    let folder = data_folder.join("credentials");
    let Ok(entries) = std::fs::read_dir(&folder) else {
        return Ok(moved);
    };
    let mut files: Vec<_> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect();
    files.sort();
    for path in files {
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if matches!(name, PROFILES_FILE | STATE_FILE | LOCK_FILE) || !path.is_file() {
            continue;
        }
        let Some(credential) = name.strip_suffix(".json").filter(|name| !name.is_empty()) else {
            continue;
        };
        let Some(key) = read_object(&path).and_then(|object| lone_key(&object, "key", &[])) else {
            continue;
        };
        let default_provider = [credential.to_string()];
        let providers = credential_providers
            .get(credential)
            .map(Vec::as_slice)
            .unwrap_or(&default_provider);
        let mut file_moved = false;
        for provider in providers {
            if move_key(&store, provider, key.clone())? {
                file_moved = true;
                moved.push(provider.clone());
            }
        }
        if file_moved {
            std::fs::remove_file(&path)?;
        }
    }
    Ok(moved)
}

#[cfg(test)]
#[path = "legacy_tests.rs"]
mod tests;
