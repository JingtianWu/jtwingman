use std::ffi::OsString;
use std::path::Path;
use std::path::PathBuf;

use pretty_assertions::assert_eq;

use super::LaunchError;
use super::ServiceLaunch;
use super::launch;

fn write(dir: &Path, file: &str) {
    let path = dir.join(file);
    std::fs::create_dir_all(path.parent().expect("parent")).expect("create folder");
    std::fs::write(path, "").expect("write file");
}

fn args(args: &[&str]) -> Vec<OsString> {
    args.iter().map(OsString::from).collect()
}

#[test]
fn runs_the_bundle_with_the_carried_node() {
    let dir = tempfile::tempdir().expect("tempdir");
    write(dir.path(), "bin/node");
    write(dir.path(), "dist/main.js");

    assert_eq!(
        launch(dir.path(), Some(PathBuf::from("/usr/local/bin/node"))),
        Ok(ServiceLaunch {
            program: dir.path().join("bin/node"),
            args: args(&["dist/main.js"]),
            cwd: dir.path().to_path_buf(),
        })
    );
}

#[test]
fn runs_the_source_through_tsx_with_the_user_node_even_once_built() {
    let dir = tempfile::tempdir().expect("tempdir");
    write(dir.path(), "src/main.ts");
    write(dir.path(), "dist/main.js");

    assert_eq!(
        launch(dir.path(), Some(PathBuf::from("/usr/local/bin/node"))),
        Ok(ServiceLaunch {
            program: PathBuf::from("/usr/local/bin/node"),
            args: args(&["--import", "tsx", "src/main.ts"]),
            cwd: dir.path().to_path_buf(),
        })
    );
}

#[test]
fn refuses_a_folder_without_an_entry_or_without_node() {
    let dir = tempfile::tempdir().expect("tempdir");
    assert_eq!(
        launch(dir.path(), Some(PathBuf::from("/usr/local/bin/node"))),
        Err(LaunchError::NoEntry(dir.path().to_path_buf()))
    );
    write(dir.path(), "dist/main.js");
    assert_eq!(
        launch(dir.path(), None),
        Err(LaunchError::NoNode(dir.path().to_path_buf()))
    );
}
