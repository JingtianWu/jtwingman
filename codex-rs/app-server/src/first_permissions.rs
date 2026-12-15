//! The permission mode of someone who never chose one. A data folder no conversation was ever kept in
//! is given Guarded, saved in its settings, so it stays the default once there are conversations.
//! A folder that has conversations and no saved choice is left as it is: JT's window starts
//! conversations there in Full Access, as it always did (`configuredPermissions` in
//! `hud/web/src/conversations/permission-modes.ts`).

use std::io;
use std::path::Path;

use codex_core::config::Config;
use codex_core::config::edit::ConfigEdit;
use codex_core::config::edit::ConfigEditsBuilder;
use codex_rollout::ARCHIVED_SESSIONS_SUBDIR;
use codex_rollout::SESSIONS_SUBDIR;

/// The Guarded mode, as the page's picker names these settings.
const GUARDED: [(&str, &str); 3] = [
    ("approval_policy", "on-request"),
    ("approvals_reviewer", "user"),
    ("default_permissions", ":workspace"),
];

/// Saves Guarded as the mode of new conversations when `config` names none and its data folder
/// holds no conversation; whether it did.
pub(crate) async fn save_for_a_new_folder(config: &Config) -> io::Result<bool> {
    let settings = config.config_layer_stack.effective_config();
    let chosen = GUARDED
        .iter()
        .map(|(key, _)| *key)
        .chain(["sandbox_mode"])
        .any(|key| settings.get(key).is_some());
    if chosen {
        return Ok(false);
    }
    for folder in [SESSIONS_SUBDIR, ARCHIVED_SESSIONS_SUBDIR] {
        if holds_a_file(config.codex_home.join(folder).as_path())? {
            return Ok(false);
        }
    }
    ConfigEditsBuilder::for_config(config)
        .with_edits(GUARDED.map(|(key, setting)| ConfigEdit::SetPath {
            segments: vec![key.to_string()],
            value: toml_edit::value(setting),
        }))
        .apply()
        .await
        .map_err(io::Error::other)?;
    Ok(true)
}

/// Whether `folder` holds a file at any depth; conversations are kept in folders by day.
fn holds_a_file(folder: &Path) -> io::Result<bool> {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        if !entry.file_type()?.is_dir() || holds_a_file(&entry.path())? {
            return Ok(true);
        }
    }
    Ok(false)
}
