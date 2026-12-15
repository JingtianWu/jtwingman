//! The Swift helper: built from the bundled source with Apple's developer tools, kept in the data
//! folder under the source's digest and the Darwin release, and run with a minimal environment,
//! bounded output and a timeout.

use std::path::Path;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::Duration;

use codex_protocol::conversation::quote_unsafe_integer_literals;
use serde::Deserialize;
use serde_json::Map;
use serde_json::Value;
use sha2::Digest;
use sha2::Sha256;
use tokio::io::AsyncRead;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

/// The helper's Swift source.
pub const SOURCE: &str = include_str!("../assets/AppleFoundationModels.swift");
/// Names a helper to run in place of the built one, on any machine: for stand-ins in checks.
pub const HELPER_OVERRIDE_ENV_VAR: &str = "CODEX_APPLE_FM_HELPER";
const SETUP_REQUIRED: &str = "Run Apple Foundation Models setup again to build its native helper.";
const INFO_TIMEOUT: Duration = Duration::from_secs(15);
const RUN_TIMEOUT: Duration = Duration::from_secs(120);
const PROBE_TIMEOUT: Duration = Duration::from_secs(30);
const TOOL_TIMEOUT: Duration = Duration::from_secs(10);
const COMPILE_TIMEOUT: Duration = Duration::from_secs(120);
const STDOUT_LIMIT: usize = 2 * 1024 * 1024;
const STDERR_LIMIT: usize = 8 * 1024;
const COMPILE_OUTPUT_LIMIT: usize = 64 * 1024;

/// What the helper's `info` reports about the on-device model.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Facts {
    pub available: bool,
    #[serde(default)]
    pub reason: Option<String>,
    pub model_name: String,
    pub context_window: u64,
}

/// A tool call the model proposed; JT runs and approves it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct NativeToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Map<String, Value>,
}

/// One reply from the helper's `run`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeResult {
    pub text: String,
    pub tool_calls: Vec<NativeToolCall>,
    pub input_tokens: u64,
    pub output_tokens: u64,
}

fn darwin_major() -> Option<u32> {
    static MAJOR: OnceLock<Option<u32>> = OnceLock::new();
    *MAJOR.get_or_init(|| {
        if !cfg!(target_os = "macos") {
            return None;
        }
        let output = std::process::Command::new("/usr/bin/uname")
            .arg("-r")
            .output()
            .ok()?;
        String::from_utf8(output.stdout)
            .ok()?
            .trim()
            .split('.')
            .next()?
            .parse()
            .ok()
    })
}

/// Whether the on-device model can be set up here: a supported Mac, or a stand-in helper.
pub fn available_here() -> bool {
    std::env::var_os(HELPER_OVERRIDE_ENV_VAR).is_some_and(|value| !value.is_empty())
        || supports_native_model()
}

/// Whether this Mac can run the on-device model: Apple silicon with Darwin 26 or later.
pub fn supports_native_model() -> bool {
    cfg!(target_os = "macos")
        && cfg!(target_arch = "aarch64")
        && darwin_major().is_some_and(|major| major >= 26)
}

fn helper_environment(command: &mut Command) {
    command.env_clear();
    command.env(
        "HOME",
        std::env::var_os("HOME").unwrap_or_else(|| "/".into()),
    );
    command.env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
    for name in ["TMPDIR", "DEVELOPER_DIR"] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
}

async fn read_bounded<R: AsyncRead + Unpin>(mut reader: R, limit: usize) -> (Vec<u8>, bool) {
    let mut buffer = Vec::new();
    let mut chunk = [0_u8; 8192];
    let mut overflow = false;
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(read) => {
                let room = limit.saturating_sub(buffer.len());
                buffer.extend_from_slice(&chunk[..read.min(room)]);
                overflow |= read > room;
            }
        }
    }
    (buffer, overflow)
}

/// The output of one command run to its end.
struct Finished {
    success: bool,
    code: Option<i32>,
    stdout: Vec<u8>,
    stderr: String,
}

struct KillProcessTreeOnDrop {
    #[cfg(unix)]
    pid: Option<u32>,
}

impl Drop for KillProcessTreeOnDrop {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(pid) = self.pid {
            let _ = codex_utils_pty::process_group::kill_process_group(pid);
        }
    }
}

/// Runs `program` with `input` on stdin; a run past `timeout` is killed with its process
/// group (`runCommandBuffered` with `killProcessTree`).
async fn run_command(
    program: &Path,
    args: &[&str],
    input: &[u8],
    timeout: Duration,
    stdout_limit: usize,
    stderr_limit: usize,
) -> Result<Finished, String> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    helper_environment(&mut command);
    #[cfg(unix)]
    command.process_group(0);
    let mut child = command
        .spawn()
        .map_err(|error| format!("could not start {}: {error}", program.display()))?;
    let mut process_tree = KillProcessTreeOnDrop {
        #[cfg(unix)]
        pid: child.id(),
    };
    let mut stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let work = async {
        if let Some(stdin) = stdin.as_mut() {
            // A helper that exits without reading its input is reported by its exit.
            let _ = stdin.write_all(input).await;
        }
        drop(stdin.take());
        let (stdout, stderr) = tokio::join!(
            async {
                match stdout {
                    Some(stdout) => read_bounded(stdout, stdout_limit).await,
                    None => (Vec::new(), false),
                }
            },
            async {
                match stderr {
                    Some(stderr) => read_bounded(stderr, stderr_limit).await.0,
                    None => Vec::new(),
                }
            },
        );
        let status = child.wait().await;
        (status, stdout, stderr)
    };
    let finished = tokio::time::timeout(timeout, work).await;
    let Ok((status, (stdout, overflow), stderr)) = finished else {
        drop(process_tree);
        let _ = child.kill().await;
        return Err(format!(
            "Apple Foundation Models helper failed (timeout after {} s).",
            timeout.as_secs()
        ));
    };
    #[cfg(unix)]
    if status.is_ok() {
        process_tree.pid = None;
    }
    if overflow {
        return Err("Apple Foundation Models helper output exceeds 2 MiB.".to_string());
    }
    let status = status.map_err(|error| error.to_string())?;
    Ok(Finished {
        success: status.success(),
        code: status.code(),
        stdout,
        stderr: String::from_utf8_lossy(&stderr).trim().to_string(),
    })
}

/// The on-device model through its helper, kept under `data_dir`.
#[derive(Debug, Clone)]
pub struct AppleFm {
    data_dir: PathBuf,
    helper_override: Option<PathBuf>,
}

impl AppleFm {
    /// The helper under the data folder, or the stand-in `CODEX_APPLE_FM_HELPER` names.
    pub fn new(data_dir: PathBuf) -> Self {
        let helper_override = std::env::var_os(HELPER_OVERRIDE_ENV_VAR)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        Self::with_helper(data_dir, helper_override)
    }

    pub fn with_helper(data_dir: PathBuf, helper_override: Option<PathBuf>) -> Self {
        Self {
            data_dir,
            helper_override,
        }
    }

    /// Whether the model can run here: a supported Mac, or a stand-in helper.
    pub fn supported(&self) -> bool {
        self.helper_override.is_some() || supports_native_model()
    }

    /// Where the built helper is kept: one per source and Darwin release.
    pub fn helper_path(&self) -> PathBuf {
        let digest = format!("{:x}", Sha256::digest(SOURCE.as_bytes()));
        let release = darwin_major().unwrap_or_default();
        self.data_dir
            .join("tools")
            .join("apple-fm")
            .join(format!("{digest}-{release}"))
            .join("helper")
    }

    /// The helper to run, when one is ready.
    pub async fn ready_helper(&self) -> Option<PathBuf> {
        if let Some(helper) = &self.helper_override {
            return Some(helper.clone());
        }
        if !supports_native_model() {
            return None;
        }
        let helper = self.helper_path();
        is_executable(&helper).await.then_some(helper)
    }

    /// The ready helper's report, without building anything.
    pub async fn info(&self) -> Result<Option<Facts>, String> {
        match self.ready_helper().await {
            Some(helper) => facts(&helper).await.map(Some),
            None => Ok(None),
        }
    }

    /// The model's report, building a throwaway helper when none is ready; nothing is kept before
    /// the user sets the model up. `None` off a supported Mac.
    pub async fn probe(&self) -> Result<Option<Facts>, String> {
        if let Some(facts) = self.info().await? {
            return Ok(Some(facts));
        }
        if !self.supported() {
            return Ok(None);
        }
        let directory = tempfile::Builder::new()
            .prefix("jt-apple-fm-probe-")
            .tempdir()
            .map_err(|error| error.to_string())?;
        let helper = directory.path().join("helper");
        tokio::time::timeout(PROBE_TIMEOUT, async {
            compile_helper(&helper).await?;
            facts(&helper).await.map(Some)
        })
        .await
        .map_err(|_| "Probing Apple Foundation Models timed out.".to_string())?
    }

    /// Builds and keeps the helper, then reports the model.
    pub async fn prepare(&self) -> Result<Facts, String> {
        if !self.supported() {
            return Err(
                "Apple Foundation Models requires an Apple Silicon Mac running macOS 27 or later."
                    .to_string(),
            );
        }
        if let Some(facts) = self.info().await? {
            return Ok(facts);
        }
        let helper = self.helper_path();
        let parent = helper
            .parent()
            .ok_or_else(|| "invalid helper path".to_string())?;
        create_private_dir(parent).await?;
        let directory = tempfile::Builder::new()
            .prefix("build-")
            .tempdir_in(parent)
            .map_err(|error| error.to_string())?;
        let built = directory.path().join("helper");
        compile_helper(&built).await?;
        set_owner_only(&built).await?;
        tokio::fs::rename(&built, &helper)
            .await
            .map_err(|error| error.to_string())?;
        facts(&helper).await
    }

    /// One reply for `request`.
    pub async fn run(&self, request: &Value) -> Result<NativeResult, String> {
        if !self.supported() {
            return Err(
                "Apple Foundation Models is only available on Apple Silicon with macOS 27 or later."
                    .to_string(),
            );
        }
        let helper = self
            .ready_helper()
            .await
            .ok_or_else(|| SETUP_REQUIRED.to_string())?;
        let input = serde_json::to_vec(request).map_err(|error| error.to_string())?;
        let value = invoke(&helper, "run", &input, RUN_TIMEOUT).await?;
        serde_json::from_value(value)
            .map_err(|error| format!("Apple Foundation Models returned an invalid reply: {error}"))
    }
}

async fn is_executable(path: &Path) -> bool {
    match tokio::fs::symlink_metadata(path).await {
        Ok(metadata) => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
            }
            #[cfg(not(unix))]
            {
                metadata.is_file()
            }
        }
        Err(_) => false,
    }
}

async fn create_private_dir(path: &Path) -> Result<(), String> {
    let mut builder = tokio::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o700);
    builder
        .create(path)
        .await
        .map_err(|error| error.to_string())
}

async fn set_owner_only(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
            .await
            .map_err(|error| error.to_string())?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// Runs the helper with `argument` and its JSON input; a reported `error` is an error.
async fn invoke(
    helper: &Path,
    argument: &str,
    input: &[u8],
    timeout: Duration,
) -> Result<Value, String> {
    let finished = run_command(
        helper,
        &[argument],
        input,
        timeout,
        STDOUT_LIMIT,
        STDERR_LIMIT,
    )
    .await?;
    if !finished.success {
        return Err(format!(
            "Apple Foundation Models helper failed (exit, exit {}). {}",
            finished
                .code
                .map_or_else(|| "none".to_string(), |code| code.to_string()),
            finished.stderr
        )
        .trim()
        .to_string());
    }
    let text = String::from_utf8_lossy(&finished.stdout);
    let value: Value =
        serde_json::from_str(&quote_unsafe_integer_literals(&text)).map_err(|error| {
            format!("Apple Foundation Models helper returned invalid JSON: {error}")
        })?;
    if let Some(error) = value
        .as_object()
        .and_then(|object| object.get("error"))
        .and_then(Value::as_str)
    {
        return Err(error.to_string());
    }
    Ok(value)
}

async fn facts(helper: &Path) -> Result<Facts, String> {
    let value = invoke(helper, "info", b"", INFO_TIMEOUT).await?;
    serde_json::from_value(value)
        .map_err(|error| format!("Apple Foundation Models helper returned invalid info: {error}"))
}

/// Builds the helper at `output`.
async fn compile_helper(output: &Path) -> Result<(), String> {
    let developer_tools = run_command(
        Path::new("/usr/bin/xcode-select"),
        &["-p"],
        b"",
        TOOL_TIMEOUT,
        4 * 1024,
        4 * 1024,
    )
    .await?;
    if !developer_tools.success {
        return Err("Install Apple's developer tools with the macOS 27 SDK, then rerun Apple Foundation Models setup. JT does not install developer tools automatically.".to_string());
    }
    let directory = tempfile::Builder::new()
        .prefix("jt-apple-fm-source-")
        .tempdir()
        .map_err(|error| error.to_string())?;
    let source = directory.path().join("AppleFoundationModels.swift");
    tokio::fs::write(&source, SOURCE)
        .await
        .map_err(|error| error.to_string())?;
    let source = source.to_string_lossy().to_string();
    let output_path = output.to_string_lossy().to_string();
    let result = run_command(
        Path::new("/usr/bin/xcrun"),
        &[
            "--sdk",
            "macosx",
            "swiftc",
            "-parse-as-library",
            "-O",
            "-target",
            "arm64-apple-macos27.0",
            &source,
            "-o",
            &output_path,
        ],
        b"",
        COMPILE_TIMEOUT,
        COMPILE_OUTPUT_LIMIT,
        COMPILE_OUTPUT_LIMIT,
    )
    .await?;
    if !result.success {
        return Err(format!(
            "Could not build the Apple Foundation Models helper. Select Apple developer tools with the macOS 27 SDK and retry setup. {}",
            result.stderr
        )
        .trim()
        .to_string());
    }
    Ok(())
}

#[cfg(all(test, unix))]
#[path = "native_tests.rs"]
mod tests;
