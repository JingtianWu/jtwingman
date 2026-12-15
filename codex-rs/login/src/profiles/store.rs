//! The credential files: profiles in one, selection state in the other, both readable only
//! by the user. Every change reads the files fresh under an exclusive lock, so JT processes
//! sharing a data folder never lose each other's writes.

use super::EpochMs;
use super::FailureReason;
use super::PROFILES_VERSION;
use super::ProfileCredential;
use super::ProfileUsageStats;
use super::Profiles;
use super::order::resolve_profile_order;
use super::usage::mark_failure;
use super::usage::mark_success;
use serde::Deserialize;
use serde::Serialize;
use std::collections::BTreeMap;
use std::fs::File;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;
use std::time::Instant;

/// The profiles file in the data folder's `credentials` folder.
pub const PROFILES_FILE: &str = "auth-profiles.json";
/// The selection state file beside it.
pub const STATE_FILE: &str = "auth-state.json";
pub(crate) const LOCK_FILE: &str = ".auth-profiles.lock";
const LOCK_TIMEOUT: Duration = Duration::from_secs(10);
const LOCK_RETRY: Duration = Duration::from_millis(20);

#[derive(Debug, thiserror::Error)]
pub enum ProfileStoreError {
    #[error("failed to access the credential files: {0}")]
    Io(#[from] std::io::Error),
    #[error("{path} is not a credential file JT can read: {message}")]
    Unreadable { path: PathBuf, message: String },
    #[error("{path} was written by a newer JT (format {version})")]
    NewerVersion { path: PathBuf, version: u32 },
    #[error("timed out waiting for another JT to finish with the credential files")]
    LockTimeout,
}

#[derive(Serialize, Deserialize)]
struct ProfilesFile {
    version: u32,
    #[serde(default)]
    profiles: BTreeMap<String, ProfileCredential>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StateFile {
    version: u32,
    #[serde(default)]
    order: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    last_good: BTreeMap<String, String>,
    #[serde(default)]
    usage_stats: BTreeMap<String, ProfileUsageStats>,
}

/// The credential files of one data folder.
#[derive(Debug, Clone)]
pub struct ProfileStore {
    folder: PathBuf,
}

impl ProfileStore {
    /// The store of the data folder `data_folder`.
    pub fn new(data_folder: &Path) -> Self {
        Self {
            folder: data_folder.join("credentials"),
        }
    }

    /// The credential files' folder.
    pub(crate) fn folder(&self) -> &Path {
        &self.folder
    }

    pub fn profiles_path(&self) -> PathBuf {
        self.folder.join(PROFILES_FILE)
    }

    pub fn state_path(&self) -> PathBuf {
        self.folder.join(STATE_FILE)
    }

    /// Every profile and the selection state; empty when nothing is stored. Reading creates
    /// nothing in the data folder.
    pub fn load(&self) -> Result<Profiles, ProfileStoreError> {
        if !self.folder.exists() {
            return Ok(Profiles::default());
        }
        let _lock = self.lock(LockMode::Shared)?;
        self.read()
    }

    /// Reads the files fresh, applies `change` and writes back what changed, all under one
    /// exclusive lock. `change` returns its result and whether it changed anything.
    pub fn update<T>(
        &self,
        change: impl FnOnce(&mut Profiles) -> (T, bool),
    ) -> Result<T, ProfileStoreError> {
        let _lock = self.lock(LockMode::Exclusive)?;
        let before = self.read()?;
        let mut after = before.clone();
        let (result, changed) = change(&mut after);
        if changed {
            if after.profiles != before.profiles {
                self.write(
                    &self.profiles_path(),
                    &ProfilesFile {
                        version: PROFILES_VERSION,
                        profiles: after.profiles.clone(),
                    },
                )?;
            }
            if after.order != before.order
                || after.last_good != before.last_good
                || after.usage_stats != before.usage_stats
            {
                self.write(
                    &self.state_path(),
                    &StateFile {
                        version: PROFILES_VERSION,
                        order: after.order,
                        last_good: after.last_good,
                        usage_stats: after.usage_stats,
                    },
                )?;
            }
        }
        Ok(result)
    }

    /// Adds or replaces a profile.
    pub fn upsert(
        &self,
        profile_id: &str,
        credential: ProfileCredential,
    ) -> Result<(), ProfileStoreError> {
        self.update(|profiles| {
            profiles.upsert(profile_id, credential);
            ((), true)
        })
    }

    /// Removes a profile; returns whether it was there.
    pub fn remove(&self, profile_id: &str) -> Result<bool, ProfileStoreError> {
        self.update(|profiles| {
            let removed = profiles.remove(profile_id);
            (removed, removed)
        })
    }

    /// The profiles a request to `provider` tries, in order (see [`resolve_profile_order`]).
    pub fn order(
        &self,
        provider: &str,
        preferred: Option<&str>,
        for_model: Option<Option<&str>>,
        now: EpochMs,
    ) -> Result<(Vec<String>, Profiles), ProfileStoreError> {
        let mut profiles = self.load()?;
        let order = resolve_profile_order(&mut profiles, provider, preferred, for_model, now);
        Ok((order, profiles))
    }

    /// Records that a request through the profile worked.
    pub fn mark_success(
        &self,
        provider: &str,
        profile_id: &str,
        now: EpochMs,
    ) -> Result<(), ProfileStoreError> {
        self.update(|profiles| ((), mark_success(profiles, provider, profile_id, now)))
    }

    /// Records that a request through the profile failed.
    pub fn mark_failure(
        &self,
        profile_id: &str,
        reason: FailureReason,
        model: Option<&str>,
        now: EpochMs,
    ) -> Result<(), ProfileStoreError> {
        self.update(|profiles| ((), mark_failure(profiles, profile_id, reason, model, now)))
    }

    fn read(&self) -> Result<Profiles, ProfileStoreError> {
        let profiles: Option<ProfilesFile> = read_file(&self.profiles_path())?;
        let state: Option<StateFile> = read_file(&self.state_path())?;
        let mut loaded = Profiles::default();
        if let Some(file) = profiles {
            check_version(&self.profiles_path(), file.version)?;
            loaded.profiles = file.profiles;
        }
        if let Some(file) = state {
            check_version(&self.state_path(), file.version)?;
            loaded.order = file.order;
            loaded.last_good = file.last_good;
            loaded.usage_stats = file.usage_stats;
        }
        Ok(loaded)
    }

    fn write<T: Serialize>(&self, path: &Path, value: &T) -> Result<(), ProfileStoreError> {
        let json = serde_json::to_string_pretty(value).map_err(std::io::Error::other)?;
        let mut file = tempfile::Builder::new()
            .prefix(".auth-")
            .tempfile_in(&self.folder)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.as_file()
                .set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(json.as_bytes())?;
        file.as_file().sync_all()?;
        file.persist(path).map_err(|err| err.error)?;
        Ok(())
    }

    fn lock(&self, mode: LockMode) -> Result<File, ProfileStoreError> {
        std::fs::create_dir_all(&self.folder)?;
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(self.folder.join(LOCK_FILE))?;
        let deadline = Instant::now() + LOCK_TIMEOUT;
        loop {
            let attempt = match mode {
                LockMode::Shared => file.try_lock_shared(),
                LockMode::Exclusive => file.try_lock(),
            };
            match attempt {
                Ok(()) => return Ok(file),
                Err(std::fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                    std::thread::sleep(LOCK_RETRY);
                }
                Err(std::fs::TryLockError::WouldBlock) => {
                    return Err(ProfileStoreError::LockTimeout);
                }
                Err(std::fs::TryLockError::Error(err)) => return Err(err.into()),
            }
        }
    }
}

#[derive(Clone, Copy)]
enum LockMode {
    Shared,
    Exclusive,
}

fn read_file<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<Option<T>, ProfileStoreError> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|err| ProfileStoreError::Unreadable {
            path: path.to_path_buf(),
            message: err.to_string(),
        })
}

fn check_version(path: &Path, version: u32) -> Result<(), ProfileStoreError> {
    if version > PROFILES_VERSION {
        return Err(ProfileStoreError::NewerVersion {
            path: path.to_path_buf(),
            version,
        });
    }
    if version < PROFILES_VERSION {
        return Err(ProfileStoreError::Unreadable {
            path: path.to_path_buf(),
            message: format!("unknown format {version}"),
        });
    }
    Ok(())
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
