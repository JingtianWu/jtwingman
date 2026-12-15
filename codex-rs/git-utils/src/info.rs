use std::collections::BTreeMap;
use std::path::Path;
use std::path::PathBuf;

use schemars::JsonSchema;
use serde::Deserialize;
use serde::Serialize;
use tokio::process::Command;
use tokio::time::Duration as TokioDuration;
use ts_rs::TS;

use crate::GitSha;
use crate::SanitizedGitUrl;
use crate::git_process::run_git_command_with_timeout_output;

/// Return `true` if the project folder specified by the `Config` is inside a
/// Git repository.
///
/// The check walks up the directory hierarchy looking for a `.git` file or
/// directory (note `.git` can be a file that contains a `gitdir` entry). This
/// approach does **not** require the `git` binary or the `git2` crate and is
/// therefore fairly lightweight.
///
pub fn get_git_repo_root(base_dir: &Path) -> Option<PathBuf> {
    let base = if base_dir.is_dir() {
        base_dir
    } else {
        base_dir.parent()?
    };
    find_ancestor_git_entry(base).map(|(repo_root, _)| repo_root)
}

/// Timeout for git commands to prevent freezing on large repositories
const GIT_COMMAND_TIMEOUT: TokioDuration = TokioDuration::from_secs(5);
const DISABLED_HOOKS_PATH: &str = "/dev/null";

#[derive(Serialize, Deserialize, Clone, Debug, JsonSchema, TS)]
pub struct GitInfo {
    /// Current commit hash (SHA)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit_hash: Option<GitSha>,
    /// Current branch name
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Repository URL (if available from remote)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repository_url: Option<SanitizedGitUrl>,
}

/// Collect git repository information from the given working directory using command-line git.
/// Returns None if no git repository is found or if git operations fail.
/// Uses timeouts to prevent freezing on large repositories.
/// All git commands (except the initial repo check) run in parallel for better performance.
pub async fn collect_git_info(cwd: &Path) -> Option<GitInfo> {
    // Check if we're in a git repository first
    let is_git_repo = run_git_command_with_timeout(&["rev-parse", "--git-dir"], cwd)
        .await?
        .status
        .success();

    if !is_git_repo {
        return None;
    }

    // Run all git info collection commands in parallel
    let (commit_result, branch_result, url_result) = tokio::join!(
        run_git_command_with_timeout(&["rev-parse", "HEAD"], cwd),
        run_git_command_with_timeout(&["rev-parse", "--abbrev-ref", "HEAD"], cwd),
        run_git_command_with_timeout(&["remote", "get-url", "origin"], cwd)
    );

    let mut git_info = GitInfo {
        commit_hash: None,
        branch: None,
        repository_url: None,
    };

    // Process commit hash
    if let Some(output) = commit_result
        && output.status.success()
        && let Ok(hash) = String::from_utf8(output.stdout)
    {
        git_info.commit_hash = Some(GitSha::new(hash.trim()));
    }

    // Process branch name
    if let Some(output) = branch_result
        && output.status.success()
        && let Ok(branch) = String::from_utf8(output.stdout)
    {
        let branch = branch.trim();
        if branch != "HEAD" {
            git_info.branch = Some(branch.to_string());
        }
    }

    // Process repository URL
    if let Some(output) = url_result
        && output.status.success()
        && let Ok(url) = String::from_utf8(output.stdout)
    {
        git_info.repository_url = SanitizedGitUrl::try_from(url.trim()).ok();
    }

    Some(git_info)
}

/// Collect fetch remotes without checking whether `cwd` is in a git repo.
pub async fn get_git_remote_urls_assume_git_repo(
    cwd: &Path,
) -> Option<BTreeMap<String, SanitizedGitUrl>> {
    let output = run_git_command_with_timeout(&["remote", "-v"], cwd).await?;
    if !output.status.success() {
        return None;
    }

    let stdout = String::from_utf8(output.stdout).ok()?;
    parse_git_remote_urls(stdout.as_str())
}

/// Return the current HEAD commit hash without checking whether `cwd` is in a git repo.
pub async fn get_head_commit_hash(cwd: &Path) -> Option<GitSha> {
    let output = run_git_command_with_timeout(&["rev-parse", "HEAD"], cwd).await?;
    if !output.status.success() {
        return None;
    }

    let stdout = String::from_utf8(output.stdout).ok()?;
    let hash = stdout.trim();
    if hash.is_empty() {
        None
    } else {
        Some(GitSha::new(hash))
    }
}

fn parse_git_remote_urls(stdout: &str) -> Option<BTreeMap<String, SanitizedGitUrl>> {
    let mut remotes = BTreeMap::new();
    for line in stdout.lines() {
        let Some(fetch_line) = line.strip_suffix(" (fetch)") else {
            continue;
        };

        let Some((name, url_part)) = fetch_line
            .split_once('\t')
            .or_else(|| fetch_line.split_once(' '))
        else {
            continue;
        };

        let url = url_part.trim_start();
        if !url.is_empty()
            && let Ok(url) = SanitizedGitUrl::try_from(url)
        {
            remotes.insert(name.to_string(), url);
        }
    }

    if remotes.is_empty() {
        None
    } else {
        Some(remotes)
    }
}

/// Run a git command with a timeout to prevent blocking on large repositories
async fn run_git_command_with_timeout(args: &[&str], cwd: &Path) -> Option<std::process::Output> {
    // These callers only inspect repository metadata.
    run_git_command_with_timeout_from(
        Path::new("git"),
        args,
        cwd,
        crate::FsmonitorOverride::Disabled,
    )
    .await
}

struct LocalFsmonitorProbeRunner<'a> {
    git: &'a Path,
    cwd: &'a Path,
}

impl crate::FsmonitorProbeRunner for LocalFsmonitorProbeRunner<'_> {
    async fn run_probe(&mut self, args: &[&str]) -> Option<Vec<u8>> {
        // Both probes are fast, bounded metadata queries that do not inspect the
        // worktree or index, so do not reduce the requested command's timeout.
        let mut command = Command::new(self.git);
        command
            .args(["-c", crate::SAFE_BARE_REPOSITORY_CONFIG])
            .args(args)
            .current_dir(self.cwd);
        match run_git_command_with_timeout_output(&mut command, GIT_COMMAND_TIMEOUT).await {
            Some(output) if output.status.success() => Some(output.stdout),
            _ => None,
        }
    }
}

pub(crate) async fn detect_local_fsmonitor_override(
    git: &Path,
    cwd: &Path,
) -> crate::FsmonitorOverride {
    let mut runner = LocalFsmonitorProbeRunner { git, cwd };
    crate::detect_fsmonitor_override(&mut runner).await
}

pub(crate) async fn run_git_command_with_timeout_from(
    git: &Path,
    args: &[&str],
    cwd: &Path,
    fsmonitor: crate::FsmonitorOverride,
) -> Option<std::process::Output> {
    let mut command = Command::new(git);
    command
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args(["-c", crate::SAFE_BARE_REPOSITORY_CONFIG])
        // Keep internal Git commands independent of repository-selected hooks
        // and fsmonitor helpers while preserving built-in fsmonitor acceleration.
        .args(["-c", &format!("core.hooksPath={DISABLED_HOOKS_PATH}")])
        .args(["-c", fsmonitor.git_config_arg()])
        .args(args)
        .current_dir(cwd);
    run_git_command_with_timeout_output(&mut command, GIT_COMMAND_TIMEOUT).await
}

fn find_ancestor_git_entry(base_dir: &Path) -> Option<(PathBuf, PathBuf)> {
    let mut dir = base_dir.to_path_buf();

    loop {
        let dot_git = dir.join(".git");
        if dot_git.exists() && (!dot_git.is_dir() || dot_git.join("HEAD").exists()) {
            return Some((dir, dot_git));
        }

        // Pop one component (go up one directory). `pop` returns false when
        // we have reached the filesystem root.
        if !dir.pop() {
            break;
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use std::process::Stdio;

    #[tokio::test]
    async fn git_metadata_commands_do_not_inherit_stdin() {
        const CHILD_ENV: &str = "CODEX_GIT_UTILS_STDIN_CHILD";

        if std::env::var_os(CHILD_ENV).is_some() {
            let temp_dir = tempfile::tempdir().expect("create temp dir");
            let status = Command::new("git")
                .args(["init", "-q"])
                .current_dir(temp_dir.path())
                .stdin(Stdio::null())
                .status()
                .await
                .expect("initialize test repository");
            assert!(status.success(), "initialize test repository");

            let git = Path::new("git");
            let mut runner = LocalFsmonitorProbeRunner {
                git,
                cwd: temp_dir.path(),
            };
            assert!(
                crate::FsmonitorProbeRunner::run_probe(&mut runner, &["cat-file", "--batch"])
                    .await
                    .is_some()
            );
            assert!(
                run_git_command_with_timeout_from(
                    git,
                    &["cat-file", "--batch"],
                    temp_dir.path(),
                    crate::FsmonitorOverride::Disabled,
                )
                .await
                .is_some()
            );
            return;
        }

        let mut child =
            Command::new(std::env::current_exe().expect("find current test executable"))
                .args(["git_metadata_commands_do_not_inherit_stdin", "--nocapture"])
                .env(CHILD_ENV, "1")
                .stdin(Stdio::piped())
                .spawn()
                .expect("spawn child test process");
        let stdin = child.stdin.take().expect("hold child stdin open");
        let status = child.wait().await.expect("wait for child test process");
        drop(stdin);

        assert!(status.success(), "child test process failed: {status}");
    }

    /// Fetch remotes must be sanitized before they enter workspace metadata.
    #[test]
    fn parse_git_remote_urls_sanitizes_fetch_credentials() {
        let remotes = parse_git_remote_urls(
            "origin\thttps://alice:secret@github.com/org/repo.git (fetch)\n\
             origin\thttps://alice:secret@github.com/org/repo.git (push)\n\
             upstream\tgit@github.com:org/upstream.git (fetch)\n",
        );

        assert_eq!(
            remotes,
            Some(BTreeMap::from([
                (
                    "origin".to_string(),
                    SanitizedGitUrl::try_from("https://github.com/org/repo.git")
                        .expect("parse expected remote URL"),
                ),
                (
                    "upstream".to_string(),
                    SanitizedGitUrl::try_from("git@github.com:org/upstream.git")
                        .expect("parse expected remote URL"),
                ),
            ]))
        );
    }

    /// Malformed remote entries are omitted instead of leaking their raw contents.
    #[test]
    fn parse_git_remote_urls_skips_malformed_entries() {
        let remotes = parse_git_remote_urls(
            "bad\thttps://alice:secret@[invalid (fetch)\n\
             origin\thttps://github.com/org/repo.git (fetch)\n",
        );

        assert_eq!(
            remotes,
            Some(BTreeMap::from([(
                "origin".to_string(),
                SanitizedGitUrl::try_from("https://github.com/org/repo.git")
                    .expect("parse expected remote URL"),
            )]))
        );
    }

    /// Both metadata collection paths must sanitize credentials introduced by `insteadOf`.
    #[tokio::test]
    async fn git_metadata_collection_sanitizes_rewritten_remote_credentials() {
        let temp_dir = tempfile::tempdir().expect("create temp dir");
        let repo = temp_dir.path();

        let status = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(repo)
            .status()
            .expect("initialize test repository");
        assert!(status.success(), "initialize test repository");

        let status = std::process::Command::new("git")
            .args([
                "config",
                "url.https://alice:secret-token@example.invalid/.insteadOf",
                "https://short.invalid/",
            ])
            .current_dir(repo)
            .status()
            .expect("configure credential-bearing remote rewrite");
        assert!(
            status.success(),
            "configure credential-bearing remote rewrite"
        );

        let status = std::process::Command::new("git")
            .args([
                "remote",
                "add",
                "origin",
                "https://short.invalid/org/repo.git",
            ])
            .current_dir(repo)
            .status()
            .expect("configure rewritten remote");
        assert!(status.success(), "configure rewritten remote");

        let git_info = collect_git_info(repo).await.expect("collect git info");
        let remotes = get_git_remote_urls_assume_git_repo(repo).await;
        let expected = SanitizedGitUrl::try_from("https://example.invalid/org/repo.git")
            .expect("parse expected remote URL");

        assert_eq!(
            (git_info.repository_url, remotes),
            (
                Some(expected.clone()),
                Some(BTreeMap::from([("origin".to_string(), expected)])),
            )
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn fsmonitor_override_rejects_configured_helper() {
        let temp_dir = tempfile::tempdir().expect("create temp dir");
        let git = temp_dir.path().join("git");
        let log = temp_dir.path().join("git.log");
        std::fs::write(
            &git,
            "#!/bin/sh\n\
             if [ \"$1\" = \"-c\" ] && [ \"$2\" = \"safe.bareRepository=explicit\" ]; then shift 2; fi\n\
             printf '%s\\n' \"$*\" >>\"$0.log\"\n\
             case \"$1\" in\n\
             config) printf '/tmp/fsmonitor-helper\\000' ;;\n\
             *) printf 'worktree output\\n' ;;\n\
             esac\n",
        )
        .expect("write fake Git");
        let mut permissions = std::fs::metadata(&git)
            .expect("read fake Git metadata")
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&git, permissions).expect("mark fake Git executable");

        // The config response mirrors:
        // git -c core.fsmonitor=/tmp/fsmonitor-helper \
        //   config --null --get core.fsmonitor
        let fsmonitor = detect_local_fsmonitor_override(&git, temp_dir.path()).await;
        let output = run_git_command_with_timeout_from(
            &git,
            &["status", "--porcelain"],
            temp_dir.path(),
            fsmonitor,
        )
        .await
        .expect("run fake Git");

        assert_eq!(
            (output.status.code(), output.stdout),
            (Some(0), b"worktree output\n".to_vec())
        );
        let disabled_hooks = format!("core.hooksPath={DISABLED_HOOKS_PATH}");
        assert_eq!(
            std::fs::read_to_string(log)
                .expect("read fake Git log")
                .lines()
                .map(str::to_string)
                .collect::<Vec<_>>(),
            vec![
                "config --null --get core.fsmonitor".to_string(),
                "config --null --type=bool --fixed-value --get core.fsmonitor /tmp/fsmonitor-helper"
                    .to_string(),
                format!("-c {disabled_hooks} -c core.fsmonitor=false status --porcelain"),
            ]
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn fsmonitor_override_uses_effective_layered_config_value() {
        let temp_dir = tempfile::tempdir().expect("create temp dir");
        let repo = temp_dir.path().join("repo");
        std::fs::create_dir(&repo).expect("create repository directory");
        let init_status = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&repo)
            .status()
            .expect("initialize test repository");
        assert_eq!(init_status.code(), Some(0), "initialize test repository");

        let git = temp_dir.path().join("git");
        let global_config = temp_dir.path().join("git.global");
        let log = temp_dir.path().join("git.log");
        std::fs::write(
            &git,
            "#!/bin/sh\n\
             if [ \"$1\" = \"-c\" ] && [ \"$2\" = \"safe.bareRepository=explicit\" ]; then shift 2; fi\n\
             printf '%s\\n' \"$*\" >>\"$0.log\"\n\
             case \"$1\" in\n\
             config)\n\
               GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=\"$0.global\" exec git \"$@\"\n\
               ;;\n\
             version) printf 'feature: fsmonitor--daemon\\n' ;;\n\
             *) printf 'worktree output\\n' ;;\n\
             esac\n",
        )
        .expect("write layered-config Git");
        let mut permissions = std::fs::metadata(&git)
            .expect("read layered-config Git metadata")
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&git, permissions).expect("mark layered-config Git executable");

        let global_status = std::process::Command::new("git")
            .args([
                "config",
                "--file",
                global_config.to_str().expect("global config path"),
                "core.fsmonitor",
                "/tmp/fsmonitor-helper",
            ])
            .status()
            .expect("write global fsmonitor helper");
        assert_eq!(
            global_status.code(),
            Some(0),
            "write global fsmonitor helper"
        );
        let local_status = std::process::Command::new("git")
            .args(["config", "core.fsmonitor", "true"])
            .current_dir(&repo)
            .status()
            .expect("write local built-in fsmonitor config");
        assert_eq!(
            local_status.code(),
            Some(0),
            "write local built-in fsmonitor config"
        );

        let fsmonitor = detect_local_fsmonitor_override(&git, repo.as_path()).await;
        let output = run_git_command_with_timeout_from(
            &git,
            &["status", "--porcelain"],
            repo.as_path(),
            fsmonitor,
        )
        .await
        .expect("run Git with layered config");
        assert_eq!(
            (output.status.code(), output.stdout),
            (Some(0), b"worktree output\n".to_vec())
        );

        let actual = std::fs::read_to_string(log).expect("read layered-config Git log");
        let disabled_hooks = format!("core.hooksPath={DISABLED_HOOKS_PATH}");
        assert_eq!(
            actual.lines().map(str::to_string).collect::<Vec<_>>(),
            vec![
                "config --null --get core.fsmonitor".to_string(),
                "version --build-options".to_string(),
                format!("-c {disabled_hooks} -c core.fsmonitor=true status --porcelain"),
            ]
        );
    }
}
