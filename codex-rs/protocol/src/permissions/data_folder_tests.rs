use super::*;
use crate::permissions::FileSystemPath;
use pretty_assertions::assert_eq;
use std::fs;
use std::os::unix::fs::symlink;

struct Home {
    _temp: tempfile::TempDir,
    workspace: AbsolutePathBuf,
    data: AbsolutePathBuf,
    secret: AbsolutePathBuf,
}

/// A home holding a workspace and a data folder with no credential files yet.
/// The temporary folder sits under macOS's `/var` alias, so logical and real paths differ.
fn empty_home() -> Home {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = AbsolutePathBuf::from_absolute_path(temp.path()).expect("absolute tempdir");
    let workspace = root.join("workspace");
    let data = root.join(".jt-data");
    fs::create_dir_all(data.join("sessions")).expect("create data folder");
    fs::create_dir_all(workspace.as_path()).expect("create workspace");
    Home {
        _temp: temp,
        workspace,
        data,
        secret: root.join("repo/.env"),
    }
}

/// A home whose data folder holds every credential file, with `.env` linking outside it.
fn home() -> Home {
    let home = empty_home();
    fs::create_dir_all(home.secret.parent().expect("repo")).expect("create repo");
    fs::create_dir_all(home.data.join("credentials")).expect("create credentials");
    fs::write(home.data.join("credentials/auth-profiles.json"), "{}").expect("write profiles");
    fs::write(home.data.join(".credentials.json"), "{}").expect("write MCP sign-ins");
    fs::write(&home.secret, "KEY=value").expect("write secret");
    symlink(&home.secret, home.data.join(".env")).expect("link .env");
    home
}

fn protected(policy: &FileSystemSandboxPolicy, home: &Home) -> FileSystemSandboxPolicy {
    let cwd = PathUri::from_abs_path(&home.workspace);
    let context = FileSystemSandboxPolicyContext {
        cwd: &cwd,
        workspace_roots: std::slice::from_ref(&cwd),
        user_home_dir: None,
        temporary_directories: None,
    };
    let mut policy = policy.clone();
    policy.protect_data_folder(&DataFolderProtection::new(&home.data), &context);
    policy
}

fn access(
    policy: &FileSystemSandboxPolicy,
    home: &Home,
    path: &AbsolutePathBuf,
) -> FileSystemAccessMode {
    policy.resolve_access_for_local_path_with_cwd(path.as_path(), home.workspace.as_path())
}

fn real(path: &AbsolutePathBuf) -> AbsolutePathBuf {
    AbsolutePathBuf::from_absolute_path(path.as_path().canonicalize().expect("canonicalize"))
        .expect("absolute real path")
}

#[test]
fn writable_data_folder_becomes_read_only_and_credentials_unreadable() {
    let home = home();
    let parent = home.data.parent().expect("home");
    let policy = protected(
        &FileSystemSandboxPolicy::workspace_write(
            std::slice::from_ref(&parent),
            /*exclude_tmpdir_env_var*/ true,
            /*exclude_slash_tmp*/ true,
        ),
        &home,
    );
    for spelling in [
        home.data.join("sessions/rollout.jsonl"),
        real(&home.data).join("sessions/rollout.jsonl"),
    ] {
        assert_eq!(
            access(&policy, &home, &spelling),
            FileSystemAccessMode::Read
        );
        assert!(
            !policy.can_write_local_path_with_cwd(spelling.as_path(), home.workspace.as_path())
        );
    }
    assert!(!policy.can_write_local_path_with_cwd(
        home.data.join("memories/notes.md").as_path(),
        home.workspace.as_path()
    ));
    assert!(policy.can_write_local_path_with_cwd(
        home.workspace.join("file.txt").as_path(),
        home.workspace.as_path()
    ));
    for credential in [
        home.data.join("credentials/auth-profiles.json"),
        home.data.join("credentials/auth-state.json"),
        home.data.join(".env"),
        home.data.join(".credentials.json"),
        real(&home.data).join("credentials/auth-profiles.json"),
        real(&home.data).join(".credentials.json"),
        real(&home.secret),
    ] {
        assert_eq!(
            access(&policy, &home, &credential),
            FileSystemAccessMode::Deny,
            "{}",
            credential.display()
        );
    }
}

#[test]
fn data_folder_outside_writable_roots_keeps_its_access() {
    let home = home();
    // Read-only reads the whole disk: only the credentials change.
    let read_only = protected(&FileSystemSandboxPolicy::read_only(), &home);
    assert_eq!(
        access(&read_only, &home, &home.data.join("sessions/rollout.jsonl")),
        FileSystemAccessMode::Read
    );
    for credential in [
        home.data.join("credentials/auth-profiles.json"),
        home.data.join(".credentials.json"),
    ] {
        assert_eq!(
            access(&read_only, &home, &credential),
            FileSystemAccessMode::Deny,
            "{}",
            credential.display()
        );
    }
    assert!(
        !read_only
            .entries
            .iter()
            .any(|entry| entry.access == FileSystemAccessMode::Read
                && entry.path == FileSystemPath::from(home.data.clone()))
    );

    // A policy that reads only its workspace gains no read access to the data folder.
    let workspace_only = FileSystemSandboxPolicy::restricted(vec![FileSystemSandboxEntry::new(
        home.workspace.clone().into(),
        FileSystemAccessMode::Write,
    )]);
    let protected = protected(&workspace_only, &home);
    assert_eq!(
        access(&protected, &home, &home.data.join("sessions/rollout.jsonl")),
        FileSystemAccessMode::Deny
    );
}

#[test]
fn credential_files_absent_now_are_denied() {
    // A command already running when a sign-in writes its file must not read it.
    let home = empty_home();
    let parent = home.data.parent().expect("home");
    for policy in [
        FileSystemSandboxPolicy::workspace_write(
            std::slice::from_ref(&parent),
            /*exclude_tmpdir_env_var*/ true,
            /*exclude_slash_tmp*/ true,
        ),
        FileSystemSandboxPolicy::read_only(),
    ] {
        let policy = protected(&policy, &home);
        for folder in [home.data.clone(), real(&home.data)] {
            for name in [
                "credentials/auth-profiles.json",
                ".env",
                ".credentials.json",
            ] {
                let credential = folder.join(name);
                assert_eq!(
                    access(&policy, &home, &credential),
                    FileSystemAccessMode::Deny,
                    "{}",
                    credential.display()
                );
            }
        }
    }
}

#[test]
fn full_access_is_left_as_it_is() {
    let home = home();
    let unrestricted = FileSystemSandboxPolicy::unrestricted();
    assert_eq!(protected(&unrestricted, &home), unrestricted);
}

#[test]
fn real_data_folder_path_meets_an_aliased_writable_root() {
    // The backend's data folder is its real path; the writable root keeps the `/var` alias.
    let home = home();
    let parent = home.data.parent().expect("home");
    let cwd = PathUri::from_abs_path(&home.workspace);
    let context = FileSystemSandboxPolicyContext {
        cwd: &cwd,
        workspace_roots: std::slice::from_ref(&cwd),
        user_home_dir: None,
        temporary_directories: None,
    };
    let mut policy = FileSystemSandboxPolicy::workspace_write(
        std::slice::from_ref(&parent),
        /*exclude_tmpdir_env_var*/ true,
        /*exclude_slash_tmp*/ true,
    );
    policy.protect_data_folder(&DataFolderProtection::new(&real(&home.data)), &context);
    for spelling in [&home.data, &real(&home.data)] {
        assert!(!policy.can_write_local_path_with_cwd(
            spelling.join("sessions/rollout.jsonl").as_path(),
            home.workspace.as_path()
        ));
    }
}

/// A home whose data folder also holds a leftover sign-in, the executor homes' sign-ins (one a
/// link to the user's own Codex sign-in outside it), and a link from the workspace to a
/// credential.
fn home_with_every_secret() -> (Home, Vec<AbsolutePathBuf>) {
    let home = home();
    let root = home.data.parent().expect("home");
    let user_codex_auth = root.join("user/.codex/auth.json");
    let codex_auth = home.data.join("executor-homes/codex/auth.json");
    let files = [
        home.data.join("auth.json"),
        home.data
            .join("executor-homes/gemini/.gemini/oauth_creds.json"),
        home.data.join("executor-homes/claude/.credentials.json"),
        user_codex_auth.clone(),
    ];
    for file in &files {
        fs::create_dir_all(file.parent().expect("folder")).expect("create folder");
        fs::write(file, "{}").expect("write fake secret");
    }
    fs::create_dir_all(codex_auth.parent().expect("folder")).expect("create folder");
    symlink(&user_codex_auth, &codex_auth).expect("link Codex sign-in");
    let link = home.workspace.join("profiles.json");
    symlink(home.data.join("credentials/auth-profiles.json"), &link).expect("link profiles");
    let mut secrets = files.to_vec();
    secrets.extend([
        codex_auth,
        link,
        home.data.join("credentials/auth-profiles.json"),
        home.data.join(".env"),
        real(&home.secret),
        home.data.join(".credentials.json"),
    ]);
    (home, secrets)
}

#[test]
fn every_secret_jt_keeps_is_denied_through_links_and_real_paths() {
    let (home, secrets) = home_with_every_secret();
    let protection = DataFolderProtection::new(&home.data);
    let policy = protected(&FileSystemSandboxPolicy::read_only(), &home);
    for secret in &secrets {
        assert!(
            protection.denies_read(secret.as_path()),
            "{}",
            secret.display()
        );
        // The sandbox sees through a link to its target, so the target itself is denied.
        assert_eq!(
            access(&policy, &home, &real(secret)),
            FileSystemAccessMode::Deny,
            "{}",
            secret.display()
        );
    }
    for readable in [
        home.data.join("sessions"),
        home.data.join("sessions/rollout.jsonl"),
        home.workspace.join("notes.txt"),
    ] {
        assert!(
            !protection.denies_read(readable.as_path()),
            "{}",
            readable.display()
        );
    }
}
