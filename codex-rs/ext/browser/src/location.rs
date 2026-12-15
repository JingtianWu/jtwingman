//! Where the browser service is and how to run it.

use std::ffi::OsString;
use std::path::Path;
use std::path::PathBuf;

/// Names the service folder to run instead of the carried one, as in development, where it is
/// the repo's `browser/` package.
pub(crate) const SERVICE_DIR_ENV: &str = "JT_BROWSER_SERVICE_DIR";
/// The service JT carries, beside its executable.
const CARRIED_FOLDER: &str = "browser";
/// The service's bundled entry.
const BUNDLE_ENTRY: &str = "dist/main.js";
/// The service's source entry, run through tsx in development.
const SOURCE_ENTRY: &str = "src/main.ts";
/// The Node JT carries with the service.
const CARRIED_NODE: &str = "bin/node";

/// How to start the service.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ServiceLaunch {
    pub(crate) program: PathBuf,
    pub(crate) args: Vec<OsString>,
    pub(crate) cwd: PathBuf,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub(crate) enum LaunchError {
    #[error("the browser service in {} has neither {BUNDLE_ENTRY} nor {SOURCE_ENTRY}", .0.display())]
    NoEntry(PathBuf),
    #[error("no Node to run the browser service in {}", .0.display())]
    NoNode(PathBuf),
}

/// The service folder: the one `JT_BROWSER_SERVICE_DIR` names (empty counts as unset), else
/// the one carried beside `self_exe`; `None` when JT has neither.
pub(crate) fn service_dir(self_exe: Option<&Path>) -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os(SERVICE_DIR_ENV).filter(|dir| !dir.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    let carried = self_exe?.parent()?.join(CARRIED_FOLDER);
    carried.is_dir().then_some(carried)
}

/// How to run the service in `dir`: its source through tsx where it has one (the repo's
/// package), else its bundle (the carried copy); with the Node carried beside it, else
/// `user_node`.
pub(crate) fn launch(dir: &Path, user_node: Option<PathBuf>) -> Result<ServiceLaunch, LaunchError> {
    let carried_node = dir.join(CARRIED_NODE);
    let program = if carried_node.is_file() {
        carried_node
    } else {
        user_node.ok_or_else(|| LaunchError::NoNode(dir.to_path_buf()))?
    };
    let args = if dir.join(SOURCE_ENTRY).is_file() {
        vec![
            OsString::from("--import"),
            OsString::from("tsx"),
            OsString::from(SOURCE_ENTRY),
        ]
    } else if dir.join(BUNDLE_ENTRY).is_file() {
        vec![OsString::from(BUNDLE_ENTRY)]
    } else {
        return Err(LaunchError::NoEntry(dir.to_path_buf()));
    };
    Ok(ServiceLaunch {
        program,
        args,
        cwd: dir.to_path_buf(),
    })
}

/// The user's Node, from the backend's `PATH`.
pub(crate) fn user_node() -> Option<PathBuf> {
    which::which("node").ok()
}

#[cfg(test)]
#[path = "location_tests.rs"]
mod tests;
