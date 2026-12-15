//! What JT knows of the desktop driver's reads for a coding agent's task: for each recent
//! snapshot of the task's, whether each addressable row is a menu's, from the read's `elements`,
//! its `tree_markdown` rows, or its diff `since` an earlier read; and element tokens read as the
//! driver reads them.

use std::collections::HashMap;
use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::OnceLock;
use std::sync::PoisonError;

use serde_json::Value;

/// How many of the driver's reads JT remembers the rows of.
const REMEMBERED_READS: usize = 64;

/// Whether a role is a menu's: the menu bar, its items, a menu or a menu item. A menu button is
/// a popup button, whose items are menu items.
pub(super) fn is_menu_role(role: &str) -> bool {
    let bare: String = role
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .flat_map(char::to_lowercase)
        .collect();
    let bare = bare.strip_prefix("ax").unwrap_or(&bare);
    bare.starts_with("menu") && bare != "menubutton"
}

/// What an `element_token` names, read as the driver reads it.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum ElementToken {
    /// A row of a snapshot: `s` and eight characters the driver reads as a hexadecimal `u32`
    /// (`s0000002a:11`, and also `s+000002a:11`), then the row.
    Row { snapshot: u32, row: u64 },
    /// A bare row number (`11`), which the driver finds in the window's current snapshot.
    BareRow,
    /// Anything else, which the driver refuses.
    Invalid,
}

/// The driver's snapshot id in a token or a read (`s0000002a`).
fn snapshot_id(handle: &str) -> Option<u32> {
    let hex = handle.strip_prefix('s')?;
    if hex.len() != 8 {
        return None;
    }
    u32::from_str_radix(hex, 16).ok()
}

/// What `token` names, by the driver's grammar: a snapshot handle and a row, else a bare row
/// number, the whole token trimmed.
pub(super) fn element_token(token: &str) -> ElementToken {
    if let Some((handle, row)) = token.split_once(':')
        && let (Some(snapshot), Ok(row)) = (snapshot_id(handle), row.parse::<usize>())
        && let Ok(row) = u64::try_from(row)
    {
        return ElementToken::Row { snapshot, row };
    }
    if token.trim().parse::<usize>().is_ok() {
        ElementToken::BareRow
    } else {
        ElementToken::Invalid
    }
}

/// A row of the driver's markdown (`[12] AXMenuItem "Paste" …`): its index and whether it is a
/// menu's.
fn row_role(row: &str) -> Option<(u64, bool)> {
    let (index, rest) = row.trim_start().strip_prefix('[')?.split_once("] ")?;
    let role = rest.split_whitespace().next()?;
    Some((index.parse().ok()?, is_menu_role(role)))
}

/// The rows of a recent read of `driver`'s for the task in `thread`: whether each addressable
/// row is a menu's.
struct ReadRows {
    driver: String,
    thread: String,
    snapshot: u32,
    menus: HashMap<u64, bool>,
}

/// The tasks' remembered reads, and the highest snapshot number seen from each driver.
#[derive(Default)]
struct Reads {
    rows: VecDeque<ReadRows>,
    highest: HashMap<String, u32>,
}

impl Reads {
    /// Notes that `driver` answered a read numbered `snapshot`. The driver numbers its snapshots
    /// from 1 each time it starts, and every task's reads come through JT, so a number no higher
    /// than one already seen from it means it started again: every task's reads of it are
    /// forgotten, since their numbers now name other reads.
    fn saw(&mut self, driver: &str, snapshot: u32) {
        if self
            .highest
            .get(driver)
            .is_some_and(|highest| snapshot <= *highest)
        {
            self.rows.retain(|read| read.driver != driver);
        }
        self.highest.insert(driver.to_string(), snapshot);
    }
}

fn reads() -> MutexGuard<'static, Reads> {
    static READS: OnceLock<Mutex<Reads>> = OnceLock::new();
    READS
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// Whether row `row` of read `snapshot` of the task in `thread` is a menu's; none when JT has
/// not seen that row.
pub(super) fn read_row_is_menu(thread: &str, snapshot: u32, row: u64) -> Option<bool> {
    reads()
        .rows
        .iter()
        .find(|read| read.thread == thread && read.snapshot == snapshot)?
        .menus
        .get(&row)
        .copied()
}

/// Remembers the rows of a `get_window_state` result (`state`, its structured content). A full
/// read lists them in `tree_markdown` or `elements`. A read `since` an earlier one lists the
/// added and changed rows, and the rest keep their rows from that read, moved by its
/// `reindexed:` lines; when JT has not seen that read, or the moves are not all listed, only the
/// listed rows are known. `driver` is the driver that answered, and `thread` the task's.
pub(super) fn remember_read(driver: &str, thread: &str, state: &Value) {
    let Some(snapshot) = state["snapshot_id"].as_str().and_then(snapshot_id) else {
        return;
    };
    let since = state["since"].as_str().and_then(snapshot_id);
    // Restart detection and insertion must be atomic: another task must not clear these
    // rows while they are being prepared, only for this call to put them back afterwards.
    let mut reads = reads();
    reads.saw(driver, snapshot);
    let baseline = since.and_then(|since| {
        reads
            .rows
            .iter()
            .find(|read| read.driver == driver && read.thread == thread && read.snapshot == since)
            .map(|read| read.menus.clone())
    });
    let mut menus = HashMap::new();
    if let Some(diff) = state["tree_diff"].as_str() {
        let mut carried = baseline;
        let mut listed = HashMap::new();
        let mut moves = Vec::new();
        for line in diff.lines() {
            if let Some(row) = line.strip_prefix("+ ").or_else(|| line.strip_prefix("~ ")) {
                listed.extend(row_role(row));
            } else if let Some(row) = line.strip_prefix("- ") {
                if let (Some(carried), Some((index, _))) = (&mut carried, row_role(row)) {
                    carried.remove(&index);
                }
            } else if let Some(moved) = line.strip_prefix("reindexed: ") {
                let range = |range: &str| -> Option<(i64, i64)> {
                    let (first, last) = range
                        .strip_prefix('[')?
                        .strip_suffix(']')?
                        .split_once('-')?;
                    Some((first.parse().ok()?, last.parse().ok()?))
                };
                match moved
                    .split_once(" -> ")
                    .and_then(|(old, new)| Some((range(old)?, range(new)?)))
                {
                    Some(((first, last), (new_first, _))) => {
                        moves.push((first, last, new_first - first));
                    }
                    None => carried = None,
                }
            }
        }
        if let Some(carried) = carried {
            let mut moved = HashMap::new();
            for (index, menu) in carried {
                let Ok(old) = i64::try_from(index) else {
                    continue;
                };
                if let Some((_, _, delta)) = moves
                    .iter()
                    .find(|(first, last, _)| (*first..=*last).contains(&old))
                {
                    if let Ok(index) = u64::try_from(old + delta) {
                        moved.insert(index, menu);
                    }
                } else {
                    menus.insert(index, menu);
                }
            }
            // Changed rows are listed only at their new index, so their old slots may still
            // be carried. Explicit moves take precedence over those obsolete slots.
            menus.extend(moved);
        }
        menus.extend(listed);
    } else {
        for element in state["elements"].as_array().into_iter().flatten() {
            if let (Some(index), Some(role)) =
                (element["element_index"].as_u64(), element["role"].as_str())
            {
                menus.insert(index, is_menu_role(role));
            }
        }
        for line in state["tree_markdown"].as_str().unwrap_or_default().lines() {
            if let Some(row) = line.trim_start().strip_prefix("- ") {
                menus.extend(row_role(row));
            }
        }
    }
    if reads.rows.len() >= REMEMBERED_READS {
        reads.rows.pop_front();
    }
    reads.rows.push_back(ReadRows {
        driver: driver.to_string(),
        thread: thread.to_string(),
        snapshot,
        menus,
    });
}

/// Notes a read `driver` answered for a task whose rows JT does not keep (slow thinking's), so a
/// driver that started again is noticed from any task's read.
pub(super) fn note_read(driver: &str, state: &Value) {
    if let Some(snapshot) = state["snapshot_id"].as_str().and_then(snapshot_id) {
        reads().saw(driver, snapshot);
    }
}

/// Forgets the reads of the task in `thread`, whose connection to its driver is made afresh and
/// may reach a driver that started again.
pub(super) fn forget_reads(thread: &str) {
    reads().rows.retain(|read| read.thread != thread);
}

#[cfg(test)]
#[path = "worker_gate_reads_tests.rs"]
mod tests;
