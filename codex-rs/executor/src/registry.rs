//! The executors JT can start and how each is found: an adapter installed on the user's
//! `PATH`, then a copy JT carries (given the program it runs), then the adapter's npm package
//! run through `npx`.

use std::collections::BTreeMap;
use std::path::Path;
use std::path::PathBuf;

use crate::AgentLaunch;

/// An executor JT knows how to start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExecutorDefinition {
    pub id: &'static str,
    pub name: &'static str,
    /// The command and arguments of an installed adapter.
    installed: &'static [&'static str],
    /// The adapter's npm package, version and bin, run with `npx -y` when it is not installed.
    package: Option<(&'static str, &'static str)>,
    /// The program a carried adapter runs and the environment variable that names it: the npm
    /// package brings that program, the compiled copy JT carries does not.
    carried_runs: Option<(&'static str, &'static str)>,
    /// JT runs it itself, inside its backend, with no adapter to launch.
    pub in_process: bool,
}

pub const CODEX_EXECUTOR_ID: &str = "codex";
pub const CLAUDE_CODE_EXECUTOR_ID: &str = "claude";
pub const GEMINI_CLI_EXECUTOR_ID: &str = "gemini";
pub const COMPUTER_USE_EXECUTOR_ID: &str = "computer_use";
pub const BROWSER_USE_EXECUTOR_ID: &str = "browser_use";
pub const BRIEFING_EXECUTOR_ID: &str = "briefing";
pub const PDF_FORM_EXECUTOR_ID: &str = "pdf_form";

const EXECUTORS: [ExecutorDefinition; 3] = [
    ExecutorDefinition {
        id: CODEX_EXECUTOR_ID,
        name: "Codex",
        installed: &["codex-acp"],
        package: Some(("@agentclientprotocol/codex-acp", "1.10.0")),
        carried_runs: Some(("codex", "CODEX_PATH")),
        in_process: false,
    },
    ExecutorDefinition {
        id: CLAUDE_CODE_EXECUTOR_ID,
        name: "Claude Code",
        installed: &["claude-agent-acp"],
        package: Some(("@agentclientprotocol/claude-agent-acp", "^0.76.0")),
        carried_runs: None,
        in_process: false,
    },
    ExecutorDefinition {
        id: GEMINI_CLI_EXECUTOR_ID,
        name: "Gemini CLI",
        installed: &["gemini", "--acp"],
        package: None,
        carried_runs: None,
        in_process: false,
    },
];

/// JT's own background agents, which run inside its backend.
const AGENTS: [ExecutorDefinition; 4] = [
    ExecutorDefinition {
        id: COMPUTER_USE_EXECUTOR_ID,
        name: "computer_use",
        installed: &[],
        package: None,
        carried_runs: None,
        in_process: true,
    },
    ExecutorDefinition {
        id: BROWSER_USE_EXECUTOR_ID,
        name: "browser_use",
        installed: &[],
        package: None,
        carried_runs: None,
        in_process: true,
    },
    ExecutorDefinition {
        id: BRIEFING_EXECUTOR_ID,
        name: "briefing",
        installed: &[],
        package: None,
        carried_runs: None,
        in_process: true,
    },
    ExecutorDefinition {
        id: PDF_FORM_EXECUTOR_ID,
        name: "pdf_form",
        installed: &[],
        package: None,
        carried_runs: None,
        in_process: true,
    },
];

pub fn executors() -> &'static [ExecutorDefinition] {
    &EXECUTORS
}

pub fn executor(id: &str) -> Option<&'static ExecutorDefinition> {
    let id = id.trim().to_ascii_lowercase();
    EXECUTORS
        .iter()
        .chain(&AGENTS)
        .find(|definition| definition.id == id)
}

/// Why an executor cannot start here.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LaunchError {
    #[error("no executor is named `{0}`")]
    Unknown(String),
    #[error("{name} is not installed: `{command}` was not found")]
    Missing { name: String, command: String },
}

/// The first executable named `command` on `env`'s `PATH`; a path is taken as it is.
pub fn find_executable(command: &str, env: &BTreeMap<String, String>) -> Option<PathBuf> {
    let is_executable = |path: &Path| {
        std::fs::metadata(path).is_ok_and(|metadata| {
            #[cfg(unix)]
            {
                metadata.is_file() && rustix::fs::access(path, rustix::fs::Access::EXEC_OK).is_ok()
            }
            #[cfg(not(unix))]
            {
                metadata.is_file()
            }
        })
    };
    if command.contains(std::path::MAIN_SEPARATOR) {
        let path = PathBuf::from(command);
        return is_executable(&path).then_some(path);
    }
    let path = env.get("PATH")?;
    std::env::split_paths(path)
        .map(|directory| directory.join(command))
        .find(|candidate| is_executable(candidate))
}

/// How to start `definition` with the user's environment `env`; `carried` is the folder of
/// the adapters JT ships, when it has one.
pub fn resolve_launch(
    definition: &ExecutorDefinition,
    env: &BTreeMap<String, String>,
    carried: Option<&Path>,
) -> Result<AgentLaunch, LaunchError> {
    let launch = |program: PathBuf, args: &[&str]| AgentLaunch {
        program,
        args: args.iter().map(ToString::to_string).collect(),
        env: env.clone(),
    };
    let Some((&command, args)) = definition.installed.split_first() else {
        return Err(LaunchError::Unknown(definition.id.to_string()));
    };
    if let Some(program) = find_executable(command, env) {
        return Ok(launch(program, args));
    }
    if let Some(folder) = carried
        && let Some(program) = find_executable(&folder.join(command).display().to_string(), env)
        && let Some(env) = carried_environment(definition, folder, env)
    {
        return Ok(AgentLaunch {
            env,
            ..launch(program, args)
        });
    }
    if let Some((package, version)) = definition.package
        && let Some(npx) = find_executable("npx", env)
    {
        let spec = format!("{package}@{version}");
        return Ok(launch(npx, &["-y", &spec]));
    }
    Err(LaunchError::Missing {
        name: definition.name.to_string(),
        command: command.to_string(),
    })
}

/// The environment a carried adapter starts with: the program it runs, named as the adapter
/// expects, from beside it or else the user's; `None` when there is none to run.
fn carried_environment(
    definition: &ExecutorDefinition,
    folder: &Path,
    env: &BTreeMap<String, String>,
) -> Option<BTreeMap<String, String>> {
    let Some((program, variable)) = definition.carried_runs else {
        return Some(env.clone());
    };
    if env.contains_key(variable) {
        return Some(env.clone());
    }
    let path = find_executable(&folder.join(program).display().to_string(), env)
        .or_else(|| find_executable(program, env))?;
    let mut env = env.clone();
    env.insert(variable.to_string(), path.display().to_string());
    Some(env)
}

#[cfg(test)]
#[path = "registry_tests.rs"]
mod tests;
