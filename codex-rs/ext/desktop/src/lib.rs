//! JT's desktop tools, such as `open_app`, `close_window`, `browser_action` and opening a
//! file, run by the desktop helper `jt-desktop` built from the HUD's Swift package. Both
//! thinking modes offer them, and each step offering them carries the app catalog and the
//! runtime context.

mod extension;
mod helper;
mod tools;

pub use extension::install;

use std::path::Path;

/// Brings the app `bundle_id` to the front through `open_app`, for the user who takes control
/// of a task working in it; refused when JT has no desktop helper beside `self_exe`.
pub async fn activate_app(self_exe: Option<&Path>, bundle_id: &str) -> Result<(), String> {
    let source = helper::location(self_exe)
        .ok_or_else(|| "JT has no desktop helper to bring the app forward".to_string())?;
    helper::DesktopHelper::new(source).activate(bundle_id).await
}
