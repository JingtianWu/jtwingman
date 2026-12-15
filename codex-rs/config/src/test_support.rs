//! Test-only helpers exposed for cross-crate integration tests.

use crate::LoaderOverrides;
use std::path::Path;

/// Write a local requirements file and retain the test's other loader overrides.
#[allow(clippy::expect_used)]
pub fn requirements_loader_overrides(
    codex_home: &Path,
    contents: impl AsRef<str>,
    mut overrides: LoaderOverrides,
) -> LoaderOverrides {
    let path = codex_home.join("requirements.toml");
    std::fs::write(&path, contents.as_ref()).expect("write test requirements");
    overrides.system_requirements_path = Some(path);
    overrides
}
