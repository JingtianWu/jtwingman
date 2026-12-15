//! A folder of JSON records, one private file each, replaced whole so a reader never sees half
//! of one.

use std::io::Write as _;
use std::marker::PhantomData;
use std::path::Path;
use std::path::PathBuf;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use serde::Serialize;
use serde::de::DeserializeOwned;

/// Unix milliseconds of the wall clock.
pub fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
        .unwrap_or_default()
}

pub struct RecordFolder<T> {
    folder: PathBuf,
    prefix: &'static str,
    record: PhantomData<fn() -> T>,
}

impl<T: Serialize + DeserializeOwned> RecordFolder<T> {
    /// `prefix` names the temporary files written beside the records.
    pub fn new(folder: PathBuf, prefix: &'static str) -> Self {
        Self {
            folder,
            prefix,
            record: PhantomData,
        }
    }

    fn path(&self, id: &str) -> std::io::Result<PathBuf> {
        let safe = !id.is_empty()
            && id
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || character == '_');
        if safe {
            Ok(self.folder.join(format!("{id}.json")))
        } else {
            Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("invalid record id: {id}"),
            ))
        }
    }

    /// Writes the record privately: the folder only the user can open, the file only the user
    /// can read. With `replace` false, an existing record stays and the answer is false.
    fn write(&self, id: &str, record: &T, replace: bool) -> std::io::Result<bool> {
        let path = self.path(id)?;
        create_private_folder(&self.folder)?;
        let mut temporary = tempfile::Builder::new()
            .prefix(self.prefix)
            .tempfile_in(&self.folder)?;
        set_private(temporary.path(), 0o600)?;
        let json = serde_json::to_vec_pretty(record).map_err(std::io::Error::other)?;
        temporary.write_all(&json)?;
        temporary.write_all(b"\n")?;
        temporary.as_file().sync_all()?;
        if replace {
            temporary.persist(path).map_err(|error| error.error)?;
            return Ok(true);
        }
        match temporary.persist_noclobber(path) {
            Ok(_) => Ok(true),
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
            Err(error) => Err(error.error),
        }
    }

    pub fn save(&self, id: &str, record: &T) -> std::io::Result<()> {
        self.write(id, record, /*replace*/ true).map(|_| ())
    }

    /// Saves the record only if none has its id; true when it was saved.
    pub fn save_new(&self, id: &str, record: &T) -> std::io::Result<bool> {
        self.write(id, record, /*replace*/ false)
    }

    pub fn load(&self, id: &str) -> std::io::Result<Option<T>> {
        match self.path(id) {
            Ok(path) => read_record(&path),
            Err(_) => Ok(None),
        }
    }

    /// Every record, in no particular order; unreadable files are passed over.
    pub fn list(&self) -> std::io::Result<Vec<T>> {
        Ok(self
            .entries()?
            .into_iter()
            .map(|(_, record)| record)
            .collect())
    }

    /// Every record with its id, in no particular order; unreadable files are passed over.
    pub fn entries(&self) -> std::io::Result<Vec<(String, T)>> {
        let entries = match std::fs::read_dir(&self.folder) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        Ok(entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "json")
            })
            .filter_map(|path| {
                let id = path.file_stem()?.to_str()?.to_string();
                let record = read_record(&path).ok().flatten()?;
                Some((id, record))
            })
            .collect())
    }

    /// Deletes the record; true when there was one.
    pub fn remove(&self, id: &str) -> std::io::Result<bool> {
        let Ok(path) = self.path(id) else {
            return Ok(false);
        };
        match std::fs::remove_file(path) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }
}

fn read_record<T: DeserializeOwned>(path: &Path) -> std::io::Result<Option<T>> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(std::io::Error::other),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn create_private_folder(folder: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(folder)?;
    set_private(folder, 0o700)
}

fn set_private(path: &Path, mode: u32) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
        Ok(())
    }
}
