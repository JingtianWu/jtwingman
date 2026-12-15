//! The app scope of a coding agent's `computer_use` task, after Claude Code's computer use: the
//! user approves each app once for the coding agent, with a warning for apps that reach beyond
//! one app; the task acts only on that app's windows; it never types or presses keys in a
//! terminal or an editor; and a browser is never its app, so the web goes through `browser_use`.
//! Slow thinking's tasks are not scoped. No `computer_use` task ever acts on JT itself.

use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::OnceLock;
use std::sync::PoisonError;

use serde_json::Value;

/// A known app: its bundle id (or the start of a family of ids) and the names it goes by.
struct KnownApp {
    bundle_id: &'static str,
    /// Every bundle id that starts with `bundle_id` is the app.
    family: bool,
    names: &'static [&'static str],
}

const fn app(bundle_id: &'static str, names: &'static [&'static str]) -> KnownApp {
    KnownApp {
        bundle_id,
        family: false,
        names,
    }
}

const fn family(bundle_id: &'static str, names: &'static [&'static str]) -> KnownApp {
    KnownApp {
        bundle_id,
        family: true,
        names,
    }
}

/// Terminal emulators: cua-driver's list.
const TERMINALS: &[KnownApp] = &[
    app("co.zeit.hyper", &["hyper"]),
    app("com.apple.terminal", &["terminal"]),
    app("com.github.wez.wezterm", &["wezterm"]),
    app("com.googlecode.iterm2", &["iterm", "iterm2"]),
    app("com.mitchellh.ghostty", &["ghostty"]),
    app("dev.warp.warp-stable", &["warp"]),
    app("io.alacritty", &["alacritty"]),
    app("net.kovidgoyal.kitty", &["kitty"]),
    app("org.alacritty", &["alacritty"]),
];

/// Code editors and IDEs, which run what is typed into their terminals and tasks: JT's own list
/// (no reference has one).
const EDITORS: &[KnownApp] = &[
    app(
        "com.microsoft.vscode",
        &["visual studio code", "code", "vs code"],
    ),
    app("com.todesktop.230313mzl4w4u92", &["cursor"]),
    app("com.exafunction.windsurf", &["windsurf"]),
    app("com.apple.dt.xcode", &["xcode"]),
    family("dev.zed.zed", &["zed"]),
    family("com.sublimetext.", &["sublime text"]),
    app("com.panic.nova", &["nova"]),
    family(
        "com.jetbrains.",
        &[
            "intellij idea",
            "pycharm",
            "webstorm",
            "goland",
            "clion",
            "rider",
            "rustrover",
            "phpstorm",
            "rubymine",
            "datagrip",
            "fleet",
        ],
    ),
    app("com.google.android.studio", &["android studio"]),
];

/// Web browsers: cua-driver's browser families.
const BROWSERS: &[KnownApp] = &[
    family("com.google.chrome", &["google chrome", "chrome"]),
    family("com.microsoft.edge", &["microsoft edge", "edge"]),
    family("org.chromium.chromium", &["chromium"]),
    family("com.brave.browser", &["brave browser", "brave"]),
    family("com.vivaldi.vivaldi", &["vivaldi"]),
    family("com.operasoftware.opera", &["opera"]),
    family("company.thebrowser.browser", &["arc"]),
    app("com.apple.safari", &["safari"]),
    family("org.mozilla.firefox", &["firefox"]),
    family("net.imput.helium", &["helium"]),
];

/// Apps besides terminals whose reach goes beyond one app: the whole file system and the Mac's
/// settings.
const BROAD_REACH: &[KnownApp] = &[
    app("com.apple.finder", &["finder"]),
    app(
        "com.apple.systempreferences",
        &["system settings", "system preferences"],
    ),
];

/// JT.app's bundle id while no JT.app is attached.
const JT_BUNDLE_ID: &str = "com.jtwingman.jt";
/// JT.app's name.
const JT_NAME: &str = "JT";

/// Which app is JT itself, which no `computer_use` task ever acts on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct JtApp {
    bundle_id: String,
    pid: Option<i64>,
}

impl JtApp {
    /// JT as the attached JT.app names itself; by JT.app's bundle id alone while none is
    /// attached.
    pub(crate) fn current() -> Self {
        match crate::desktop_driver::host() {
            Some(host) => Self::new(Some(host.bundle_id), Some(host.pid)),
            None => Self::new(/*bundle_id*/ None, /*pid*/ None),
        }
    }

    /// JT with the bundle id and pid JT.app gives, either of which may be missing.
    pub(crate) fn new(bundle_id: Option<String>, pid: Option<u32>) -> Self {
        Self {
            bundle_id: bundle_id
                .map(|bundle_id| bundle_id.trim().to_string())
                .filter(|bundle_id| !bundle_id.is_empty())
                .unwrap_or_else(|| JT_BUNDLE_ID.to_string()),
            pid: pid.map(i64::from),
        }
    }

    /// Whether `pid` is JT's.
    pub(crate) fn has_pid(&self, pid: i64) -> bool {
        self.pid == Some(pid)
    }

    /// Whether `app`, a bare name or bundle id, is JT.
    pub(crate) fn is_named(&self, app: &str) -> bool {
        let app = normalized(app);
        app == normalized(&self.bundle_id) || app == normalized(JT_NAME)
    }

    /// Whether a record of the driver's app list is JT's, by its bundle id or pid.
    pub(crate) fn is_record(&self, record: &Value) -> bool {
        record["bundle_id"]
            .as_str()
            .is_some_and(|bundle_id| normalized(bundle_id) == normalized(&self.bundle_id))
            || record["pid"].as_i64().is_some_and(|pid| self.has_pid(pid))
    }
}

/// An app's name or bundle id as JT compares it.
fn normalized(app: &str) -> String {
    let app = app.trim().rsplit('/').next().unwrap_or(app).to_lowercase();
    app.strip_suffix(".app").unwrap_or(&app).trim().to_string()
}

fn is_one_of(app: &str, known: &[KnownApp]) -> bool {
    let app = normalized(app);
    known.iter().any(|known| {
        (if known.family {
            app.starts_with(known.bundle_id)
        } else {
            app == known.bundle_id
        }) || known.names.contains(&app.as_str())
    })
}

pub(crate) fn is_browser(app: &str) -> bool {
    is_one_of(app, BROWSERS)
}

/// A terminal or an editor, where typed text and keys may run as commands.
pub(crate) fn runs_what_is_typed(app: &str) -> bool {
    is_one_of(app, TERMINALS) || is_one_of(app, EDITORS)
}

/// An app whose reach goes beyond itself: a terminal, Finder or System Settings.
pub(crate) fn reaches_beyond_itself(app: &str) -> bool {
    is_one_of(app, TERMINALS) || is_one_of(app, BROAD_REACH)
}

/// Whether a record of the driver's app list (`name`, `bundle_id`) is `app`, by name or id.
pub(crate) fn is_app(record: &Value, app: &str) -> bool {
    let app = normalized(app);
    ["name", "bundle_id"].iter().any(|field| {
        record[*field]
            .as_str()
            .is_some_and(|value| normalized(value) == app)
    })
}

/// The bundle id of `app`, named by its name or bundle id, in the driver's app list (`apps`, as
/// `list_apps` answers); `None` when the list has no such app.
pub fn bundle_id_of(apps: &Value, app: &str) -> Option<String> {
    apps["apps"]
        .as_array()?
        .iter()
        .find(|record| is_app(record, app))
        .and_then(|record| record["bundle_id"].as_str())
        .map(str::to_string)
}

/// The question that asks the user to let `caller`'s tasks operate `app`.
pub(crate) fn approval_question(
    caller: &str,
    app: &str,
    identity: &str,
    objective: &str,
) -> String {
    let mut question = format!(
        "{caller} asks JT to operate {app} for this task: \"{objective}\". Allow {caller}'s \
         tasks to use {app}?"
    );
    if reaches_beyond_itself(identity) {
        question.push_str(&format!(
            " Warning: {app} reaches beyond one app; approving lets these tasks act on your files, \
             settings or anything a command can do."
        ));
    }
    if runs_what_is_typed(identity) {
        question.push_str(" JT will not type or press keys in it.");
    }
    question
}

/// The question that asks the user to let `caller`'s task use their signed-in Chrome.
pub(crate) fn users_chrome_question(caller: &str, objective: &str) -> String {
    format!(
        "{caller} asks JT to use your own signed-in Chrome for this task: \"{objective}\". Allow \
         it?"
    )
}

#[derive(Default)]
struct Scopes {
    /// The apps the user approved, by the coding agent's delegation.
    approved: HashMap<String, HashSet<String>>,
    /// Only one task asks for the same caller/app approval at a time.
    approving: HashMap<(String, String), Arc<tokio::sync::Mutex<()>>>,
    /// The one app each running scoped task operates, by its thread.
    tasks: HashMap<String, String>,
    /// The one app each running task of slow thinking's is for, by its thread.
    own: HashMap<String, String>,
}

fn scopes() -> MutexGuard<'static, Scopes> {
    static SCOPES: OnceLock<Mutex<Scopes>> = OnceLock::new();
    SCOPES
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn approval_lock(caller: &str, app: &str) -> Arc<tokio::sync::Mutex<()>> {
    Arc::clone(
        scopes()
            .approving
            .entry((caller.to_string(), normalized(app)))
            .or_default(),
    )
}

/// Whether the user approved `app` for the tasks of coding agent delegation `caller`.
pub(crate) fn approved(caller: &str, app: &str) -> bool {
    scopes()
        .approved
        .get(caller)
        .is_some_and(|apps| apps.contains(&normalized(app)))
}

pub(crate) fn approve(caller: &str, app: &str) {
    scopes()
        .approved
        .entry(caller.to_string())
        .or_default()
        .insert(normalized(app));
}

/// The task running in `thread` operates `app` only.
pub(crate) fn enter(thread: &str, app: &str) {
    scopes().tasks.insert(thread.to_string(), app.to_string());
}

/// Slow thinking's task running in `thread` is for `app` only: it acts on no other app.
pub(crate) fn enter_own(thread: &str, app: &str) {
    scopes().own.insert(thread.to_string(), app.to_string());
}

pub(crate) fn leave(thread: &str) {
    let mut scopes = scopes();
    scopes.tasks.remove(thread);
    scopes.own.remove(thread);
}

/// The app the task running in `thread` is scoped to, if it is a coding agent's.
pub(crate) fn app_of(thread: &str) -> Option<String> {
    scopes().tasks.get(thread).cloned()
}

/// The app slow thinking's task running in `thread` is for, if its instruction names one.
pub(crate) fn own_app_of(thread: &str) -> Option<String> {
    scopes().own.get(thread).cloned()
}

#[cfg(test)]
#[path = "app_scope_tests.rs"]
mod tests;
