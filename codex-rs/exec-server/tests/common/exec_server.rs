use std::path::PathBuf;

// Not used by every test binary.
#[allow(dead_code)]
pub(crate) struct TestCodexHelperPaths {
    pub(crate) codex_exe: PathBuf,
}

// Not used by every test binary.
#[allow(dead_code)]
pub(crate) fn test_codex_helper_paths() -> anyhow::Result<TestCodexHelperPaths> {
    let helper_binary = super::current_test_binary_helper_paths()?;
    Ok(TestCodexHelperPaths {
        codex_exe: helper_binary,
    })
}
