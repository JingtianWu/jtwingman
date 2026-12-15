//! Where attached files are kept: one folder per thread, one folder per attachment.

use crate::classify;
use std::io;
use std::path::Path;
use std::path::PathBuf;

/// Folder under the data folder that keeps attached files.
pub const ATTACHMENTS_DIR: &str = "attachments";
const STORED_NAME_MAX_CHARS: usize = 60;

/// The folder that keeps a thread's attachments.
pub fn thread_dir(codex_home: &Path, thread_id: &str) -> PathBuf {
    codex_home.join(ATTACHMENTS_DIR).join(thread_id)
}

/// Removes a thread's attachments; a thread without any is not an error.
pub async fn remove_thread(codex_home: &Path, thread_id: &str) -> io::Result<()> {
    match tokio::fs::remove_dir_all(thread_dir(codex_home, thread_id)).await {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// A file name safe on every file system: letters, digits, `.`, `_` and `-`, with an extension
/// for its type when it has none.
pub fn stored_name(name: &str, mime: Option<&str>) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let mut sanitized = String::new();
    for c in base.chars() {
        let keep = c.is_alphanumeric() || matches!(c, '.' | '_' | '-');
        if keep {
            sanitized.push(c);
        } else if !sanitized.ends_with('_') {
            sanitized.push('_');
        }
    }
    let collapsed = sanitized
        .split('_')
        .filter(|segment| !segment.is_empty())
        .collect::<Vec<_>>()
        .join("_");
    let mut name = collapsed
        .chars()
        .take(STORED_NAME_MAX_CHARS)
        .collect::<String>()
        .trim_start_matches('.')
        .to_string();
    if name.is_empty() {
        name = "attachment".to_string();
    }
    let has_extension = name.rsplit_once('.').is_some_and(|(stem, ext)| {
        !stem.is_empty() && !ext.is_empty() && ext.chars().all(|c| c.is_ascii_alphanumeric())
    });
    if !has_extension && let Some(ext) = mime.and_then(classify::extension_for_mime) {
        name.push_str(ext);
    }
    name
}

/// Saves bytes in a new folder of their own under `dir`.
pub async fn save(dir: &Path, name: &str, bytes: &[u8]) -> io::Result<PathBuf> {
    let folder = dir.join(uuid::Uuid::now_v7().to_string());
    tokio::fs::create_dir_all(&folder).await?;
    let path = folder.join(name);
    tokio::fs::write(&path, bytes).await?;
    Ok(path)
}

/// Saves bytes in the folder `folder` under `dir`, which the caller names the same for the same
/// work, so that saving that work again gives the copy already saved rather than a second one. A
/// copy is written whole before it takes its name.
pub async fn save_keyed(dir: &Path, folder: &str, name: &str, bytes: &[u8]) -> io::Result<PathBuf> {
    let folder = dir.join(folder);
    let path = folder.join(name);
    if tokio::fs::try_exists(&path).await? {
        return Ok(path);
    }
    tokio::fs::create_dir_all(&folder).await?;
    let partial = beside(&path, &format!("{}.partial", uuid::Uuid::now_v7()));
    tokio::fs::write(&partial, bytes).await?;
    tokio::fs::rename(&partial, &path).await?;
    Ok(path)
}

/// A file beside a stored copy: `<copy>.<suffix>`.
pub(crate) fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".");
    name.push(suffix);
    path.with_file_name(name)
}
