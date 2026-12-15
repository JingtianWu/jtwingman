//! New files in a folder.

use std::collections::HashSet;
use std::io::ErrorKind;
use std::path::Path;

use codex_scheduler::CheckOutcome;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;

/// The most new names an alert lists before it says how many more came.
const LISTED: usize = 8;
/// The most characters of a name an alert shows.
const NAME_CHARS: usize = 160;

/// What a folder watch keeps between checks.
#[derive(Serialize, Deserialize)]
struct Seen {
    /// The names the folder showed, sorted.
    names: Vec<String>,
}

/// Lists the folder's top-level entries, leaving out names starting with "." as Finder hides
/// them. The first check notes the names and raises nothing; a later one fires with the names
/// the last check did not have. Names that went away raise nothing.
pub(crate) fn check(folder: &Path, state: Option<&Value>) -> CheckOutcome {
    let shown = folder.display();
    let listed = std::fs::read_dir(folder).and_then(|entries| {
        entries
            .map(|entry| entry.map(|entry| entry.file_name().to_string_lossy().into_owned()))
            .collect::<std::io::Result<Vec<_>>>()
    });
    let mut names = match listed {
        Ok(names) => names,
        Err(error) => {
            let error = match error.kind() {
                ErrorKind::NotFound => format!("{shown} does not exist"),
                ErrorKind::NotADirectory => format!("{shown} is not a folder"),
                _ => format!("could not read {shown}: {error}"),
            };
            return CheckOutcome::Failed { error };
        }
    };
    names.retain(|name| !name.starts_with('.'));
    names.sort();
    let new = match state.and_then(|state| Seen::deserialize(state).ok()) {
        Some(before) => {
            let before: HashSet<String> = before.names.into_iter().collect();
            names
                .iter()
                .filter(|name| !before.contains(name.as_str()))
                .collect()
        }
        None => Vec::new(),
    };
    let fire = !new.is_empty();
    let message = fire.then(|| {
        let mut lines = vec![format!("New files in {shown}:")];
        lines.extend(new.iter().take(LISTED).map(|name| {
            let name: String = name.chars().take(NAME_CHARS).collect();
            format!("• {name}")
        }));
        if new.len() > LISTED {
            lines.push(format!("+{} more", new.len() - LISTED));
        }
        lines.join("\n")
    });
    CheckOutcome::Evaluated {
        fire,
        message,
        state: serde_json::to_value(Seen { names }).ok(),
    }
}

#[cfg(test)]
#[path = "folder_tests.rs"]
mod tests;
