use codex_login::profiles::ProfileCredential;
use codex_login::profiles::ProfileStore;
use codex_login::profiles::default_profile_id;
use std::path::Path;

/// Stores `key` as `provider`'s API-key credential profile in the data folder `codex_home`,
/// as `account/login/start` does.
pub fn store_provider_key(codex_home: &Path, provider: &str, key: &str) -> anyhow::Result<()> {
    ProfileStore::new(codex_home).upsert(
        &default_profile_id(provider),
        ProfileCredential::ApiKey {
            provider: provider.to_string(),
            key: key.to_string(),
            email: None,
            display_name: None,
            metadata: Default::default(),
        },
    )?;
    Ok(())
}
