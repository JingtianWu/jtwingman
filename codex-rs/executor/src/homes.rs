//! Each executor's own home in JT's data folder, as another person's would be: JT's executors
//! use none of the user's own settings, skills, projects or sessions with Codex, Claude Code
//! and Gemini CLI; only the user's sign-in is carried over, so they work without asking.
//!
//! Each home also leaves desktop and browser control to JT: Codex's own computer and browser
//! features are off, and JT's own MCP server, when there is one, is pre-approved, so the coding
//! agent's permission mode never decides a call to it; JT's agents ask the user themselves.

use std::collections::BTreeMap;
use std::collections::VecDeque;
use std::io;
use std::io::Write as _;
use std::path::Path;
use std::path::PathBuf;

use crate::registry::CLAUDE_CODE_EXECUTOR_ID;
use crate::registry::CODEX_EXECUTOR_ID;
use crate::registry::GEMINI_CLI_EXECUTOR_ID;

/// Where the user keeps skills that every Codex home sees, under the user's own home; JT's
/// Codex turns each of them off.
const USER_SKILLS_FOLDER: &str = ".agents/skills";
const SKILL_DOCUMENT: &str = "SKILL.md";
/// How deep JT looks for skills in the user's folder.
const MAX_SKILL_DEPTH: usize = 6;
const CODEX_API_KEY_VARIABLES: [&str; 2] = ["CODEX_API_KEY", "OPENAI_API_KEY"];
/// The name every executor knows JT's own MCP server by.
pub(crate) const JT_SERVER_NAME: &str = "jt";
/// The adapter environment variable that carries the grant to Codex, which reads its servers
/// from its home rather than from ACP.
pub(crate) const JT_TOKEN_VARIABLE: &str = "JT_AGENT_TOOLS_TOKEN";
/// Codex's own features that act on the desktop or a browser; JT's agents do that instead.
const CODEX_DESKTOP_FEATURES: [&str; 3] = ["computer_use", "browser_use", "in_app_browser"];

/// JT's own MCP server, as one delegation reaches it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JtServer {
    /// The server's loopback address.
    pub url: String,
    /// The delegation's grant, sent as a bearer token.
    pub token: String,
}

impl JtServer {
    /// Claude Code's permission rule for every tool of the server.
    fn claude_rule() -> String {
        format!("mcp__{JT_SERVER_NAME}__*")
    }

    /// Gemini CLI's policy name for every tool of the server.
    fn gemini_rule() -> String {
        format!("mcp_{JT_SERVER_NAME}_*")
    }
}

/// The MCP servers `executor`'s session is given over ACP: JT's own, when there is one, for the
/// executors that take it there. Codex declares it in its home instead, since codex-acp drops an
/// ACP server its own settings name.
pub(crate) fn acp_servers(executor: &str, jt: Option<&JtServer>) -> Vec<serde_json::Value> {
    match (executor, jt) {
        (CLAUDE_CODE_EXECUTOR_ID | GEMINI_CLI_EXECUTOR_ID, Some(jt)) => vec![serde_json::json!({
            "type": "http",
            "name": JT_SERVER_NAME,
            "url": jt.url,
            "headers": [{"name": "Authorization", "value": format!("Bearer {}", jt.token)}],
        })],
        _ => Vec::new(),
    }
}

/// The environment `env` with the executor's own home, prepared under `root` for work in `cwd`.
/// With `jt`, the home pre-approves JT's own MCP server; Codex also declares it there and gets
/// the grant in its environment, while the other two receive the server over ACP.
pub(crate) fn prepare_with(
    executor: &str,
    root: &Path,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    jt: Option<&JtServer>,
) -> io::Result<BTreeMap<String, String>> {
    let mut env = env.clone();
    match executor {
        CODEX_EXECUTOR_ID => {
            let home = private_folder(&root.join(CODEX_EXECUTOR_ID))?;
            prepare_codex(
                &home,
                user_folder(&env, "CODEX_HOME", ".codex"),
                cwd,
                &env,
                jt,
            )?;
            env.insert("CODEX_HOME".to_string(), home.display().to_string());
            if let Some(jt) = jt {
                env.insert(JT_TOKEN_VARIABLE.to_string(), jt.token.clone());
            }
        }
        CLAUDE_CODE_EXECUTOR_ID => {
            let home = private_folder(&root.join(CLAUDE_CODE_EXECUTOR_ID))?;
            if jt.is_some() {
                allow_in_settings(
                    &home.join("settings.json"),
                    &["permissions", "allow"],
                    &JtServer::claude_rule(),
                )?;
            }
            env.insert("CLAUDE_CONFIG_DIR".to_string(), home.display().to_string());
        }
        GEMINI_CLI_EXECUTOR_ID => {
            let home = private_folder(&root.join(GEMINI_CLI_EXECUTOR_ID))?;
            let user_home = user_folder(&env, "GEMINI_CLI_HOME", "");
            let user = user_home.as_ref().map(|home| home.join(".gemini"));
            prepare_gemini(&home, user.as_deref(), jt)?;
            // With JT's home as Gemini CLI's, the user's own folder is no longer its home, so
            // work there would load the user's own settings as the workspace's: never trust it.
            if [user_home, user_folder(&env, "HOME", "")]
                .iter()
                .flatten()
                .any(|user_home| same_folder(user_home, cwd))
            {
                env.insert(
                    "GEMINI_CLI_TRUST_WORKSPACE".to_string(),
                    "false".to_string(),
                );
            }
            env.insert("GEMINI_CLI_HOME".to_string(), home.display().to_string());
        }
        _ => {}
    }
    Ok(env)
}

fn private_folder(path: &Path) -> io::Result<PathBuf> {
    std::fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(path.to_path_buf())
}

/// The folder the user's own copy of a tool keeps: the one `variable` names, else `default`
/// in the user's home; none when the environment names neither.
fn user_folder(env: &BTreeMap<String, String>, variable: &str, default: &str) -> Option<PathBuf> {
    let named = |name: &str| {
        env.get(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    named(variable).or_else(|| named("HOME").map(|home| home.join(default)))
}

/// Whether `left` and `right` name one folder, as written or with links resolved.
fn same_folder(left: &Path, right: &Path) -> bool {
    folder_forms(left)
        .iter()
        .any(|left| folder_forms(right).contains(left))
}

/// `folder` as an absolute path, and with its links resolved when they differ.
fn folder_forms(folder: &Path) -> Vec<PathBuf> {
    let mut forms = Vec::new();
    if let Ok(absolute) = std::path::absolute(folder) {
        forms.push(absolute);
    }
    if let Ok(real) = std::fs::canonicalize(folder)
        && !forms.contains(&real)
    {
        forms.push(real);
    }
    forms
}

/// Replaces the file at `path` whole: a reader sees the old contents or the new, never a part.
fn replace_private(path: &Path, contents: &[u8]) -> io::Result<()> {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default();
    let draft = path.with_file_name(format!(
        ".{name}.{}.{}",
        std::process::id(),
        uuid::Uuid::now_v7()
    ));
    let written = write_private(&draft, contents).and_then(|()| std::fs::rename(&draft, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&draft);
    }
    written
}

fn write_private(path: &Path, contents: &[u8]) -> io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(contents)?;
    file.flush()
}

/// Codex's settings for JT's work, written anew at every start: the `projects` trusted, each
/// of the user's own skills turned off, Codex's own desktop and browser features off, and JT's
/// own MCP server pre-approved when there is one, with its grant kept from the commands Codex
/// runs; nothing of the user's own settings.
fn codex_config(projects: toml::Table, user_skills: &[PathBuf], jt: Option<&JtServer>) -> String {
    let mut config = toml::Table::new();
    let features = CODEX_DESKTOP_FEATURES
        .iter()
        .map(|feature| (feature.to_string(), toml::Value::Boolean(false)))
        .collect::<toml::Table>();
    config.insert("features".to_string(), toml::Value::Table(features));
    if let Some(jt) = jt {
        let mut server = toml::Table::new();
        server.insert("url".to_string(), toml::Value::String(jt.url.clone()));
        // The grant stays out of the file: Codex reads it from the adapter's environment.
        server.insert(
            "bearer_token_env_var".to_string(),
            toml::Value::String(JT_TOKEN_VARIABLE.to_string()),
        );
        server.insert(
            "default_tools_approval_mode".to_string(),
            toml::Value::String("approve".to_string()),
        );
        let mut servers = toml::Table::new();
        servers.insert(JT_SERVER_NAME.to_string(), toml::Value::Table(server));
        config.insert("mcp_servers".to_string(), toml::Value::Table(servers));
        // Only Codex itself holds the grant: the commands it runs inherit its whole
        // environment by default, tokens included.
        let mut shell = toml::Table::new();
        shell.insert(
            "exclude".to_string(),
            toml::Value::Array(vec![toml::Value::String(JT_TOKEN_VARIABLE.to_string())]),
        );
        config.insert(
            "shell_environment_policy".to_string(),
            toml::Value::Table(shell),
        );
    }
    config.insert("projects".to_string(), toml::Value::Table(projects));
    if !user_skills.is_empty() {
        let off: Vec<toml::Value> = user_skills
            .iter()
            .map(|path| {
                let mut skill = toml::Table::new();
                skill.insert(
                    "path".to_string(),
                    toml::Value::String(path.display().to_string()),
                );
                skill.insert("enabled".to_string(), toml::Value::Boolean(false));
                toml::Value::Table(skill)
            })
            .collect();
        let mut skills = toml::Table::new();
        skills.insert("config".to_string(), toml::Value::Array(off));
        config.insert("skills".to_string(), toml::Value::Table(skills));
    }
    format!(
        "# Written by JT for its work with Codex.\n{}",
        toml::to_string(&config).unwrap_or_default()
    )
}

/// The skill documents in the user's own skills folder, which Codex finds from any home.
fn user_skill_documents(env: &BTreeMap<String, String>) -> Vec<PathBuf> {
    let Some(home) = env.get("HOME").filter(|home| !home.is_empty()) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    let mut visited = Vec::new();
    let mut pending = VecDeque::from([(PathBuf::from(home).join(USER_SKILLS_FOLDER), 0)]);
    while let Some((folder, depth)) = pending.pop_front() {
        // Read each real folder at its shallowest depth so deeper links cannot hide skills.
        let Ok(real) = std::fs::canonicalize(&folder) else {
            continue;
        };
        if visited.contains(&real) {
            continue;
        }
        visited.push(real);
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if depth < MAX_SKILL_DEPTH {
                    pending.push_back((path, depth + 1));
                }
            } else if entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.eq_ignore_ascii_case(SKILL_DOCUMENT))
            {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

/// The sign-in JT writes for an API key from the user's environment. Codex never writes this
/// form: it leaves out absent tokens and refresh time rather than writing them as null.
fn api_key_auth(key: &str) -> serde_json::Value {
    serde_json::json!({
        "OPENAI_API_KEY": key,
        "tokens": null,
        "last_refresh": null,
    })
}

/// Whether `auth` is exactly a sign-in JT wrote: an API key with null tokens and refresh time,
/// and nothing else. A sign-in Codex made has its own form, tokens included.
fn jt_wrote(auth: &serde_json::Value) -> bool {
    auth.get("OPENAI_API_KEY")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|key| *auth == api_key_auth(key))
}

/// What `auth.json` holds: none when absent, `Some(None)` when it is not JSON.
fn read_auth(path: &Path) -> Option<Option<serde_json::Value>> {
    let text = std::fs::read_to_string(path).ok()?;
    Some(serde_json::from_str::<serde_json::Value>(&text).ok())
}

/// Whether JT may write `auth.json`: it is absent, invalid, or a sign-in JT wrote. A sign-in
/// Codex made is never written over.
fn can_write_api_key_auth(path: &Path) -> bool {
    read_auth(path).is_none_or(|auth| {
        auth.is_none_or(|auth| {
            !matches!(
                auth,
                serde_json::Value::Object(_) | serde_json::Value::Array(_)
            ) || jt_wrote(&auth)
        })
    })
}

/// The folders whose `.codex` is the user's own Codex folder: the one the user names and the
/// default one in the home folder. Codex would read either as a project's settings.
fn users_codex_parents(user_home: Option<&Path>, env: &BTreeMap<String, String>) -> Vec<PathBuf> {
    let mut parents = Vec::new();
    for folder in [
        user_home.map(Path::to_path_buf),
        user_folder(env, "HOME", "").map(|home| home.join(".codex")),
    ]
    .into_iter()
    .flatten()
    {
        if folder.file_name() == Some(std::ffi::OsStr::new(".codex"))
            && folder.is_dir()
            && let Some(parent) = folder.parent()
        {
            for form in folder_forms(parent) {
                if !parents.contains(&form) {
                    parents.push(form);
                }
            }
        }
    }
    parents
}

/// The projects of Codex's settings: those JT already trusted, `cwd` now too, and never a
/// folder whose `.codex` is the user's own when Codex could read it, from `cwd` or before.
fn codex_projects(existing: Option<&toml::Table>, cwd: &Path, users: &[PathBuf]) -> toml::Table {
    let trust = |level: &str| {
        let mut trust = toml::Table::new();
        trust.insert(
            "trust_level".to_string(),
            toml::Value::String(level.to_string()),
        );
        toml::Value::Table(trust)
    };
    let mut projects = existing.cloned().unwrap_or_default();
    projects.insert(cwd.display().to_string(), trust("trusted"));
    let under = |parent: &Path| {
        folder_forms(cwd)
            .iter()
            .any(|cwd| cwd.ancestors().any(|ancestor| ancestor == parent))
    };
    for parent in users {
        let key = parent.display().to_string();
        if under(parent) || projects.contains_key(&key) {
            projects.insert(key, trust("untrusted"));
        }
    }
    projects
}

/// Codex's home is shared by its delegations: one writes its settings at a time.
static CODEX_SETTINGS: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn prepare_codex(
    home: &Path,
    user_home: Option<PathBuf>,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    jt: Option<&JtServer>,
) -> io::Result<()> {
    {
        let _writing = CODEX_SETTINGS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let path = home.join("config.toml");
        let existing = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| text.parse::<toml::Table>().ok());
        let projects = codex_projects(
            existing
                .as_ref()
                .and_then(|config| config.get("projects"))
                .and_then(toml::Value::as_table),
            cwd,
            &users_codex_parents(user_home.as_deref(), env),
        );
        replace_private(
            &path,
            codex_config(projects, &user_skill_documents(env), jt).as_bytes(),
        )?;
    }
    let auth = home.join("auth.json");
    let user_auth = user_home.map(|user| user.join("auth.json"));
    let linked = std::fs::read_link(&auth).ok();
    if let Some(user_auth) = user_auth.filter(|user_auth| user_auth.is_file()) {
        let user_auth = std::path::absolute(user_auth)?;
        // Shared, not copied: Codex rewrites the file in place and reloads it before refreshing,
        // so the user's Codex and JT's take turns with one sign-in. A copy would hold the same
        // refresh token, and the first refresh would sign the other out.
        if linked.as_deref() != Some(user_auth.as_path()) {
            remove_if_present(&auth)?;
            link(&user_auth, &auth)?;
        }
        return Ok(());
    }
    if linked.is_some() {
        remove_if_present(&auth)?;
    }
    // The environment is the user's own: JT's settings never reach it.
    let key = CODEX_API_KEY_VARIABLES
        .iter()
        .find_map(|variable| env.get(*variable).filter(|key| !key.trim().is_empty()));
    let Some(key) = key else {
        // A key JT wrote at an earlier start is not kept once the user's environment has none.
        if read_auth(&auth)
            .flatten()
            .is_some_and(|auth| jt_wrote(&auth))
        {
            remove_if_present(&auth)?;
        }
        return Ok(());
    };
    if can_write_api_key_auth(&auth) {
        let auth_json = api_key_auth(key.trim());
        write_private(&auth, format!("{auth_json}\n").as_bytes())?;
    }
    Ok(())
}

/// Gemini CLI's sign-in, copied once into JT's home: Google keeps the refresh token across
/// refreshes, so two copies do not sign each other out, and JT's copy then keeps its own
/// refreshed tokens. The user's choice of sign-in comes along so Gemini CLI does not ask. JT's
/// own MCP server's tools are then allowed in the same settings, which keep everything else.
fn prepare_gemini(
    home: &Path,
    user_folder: Option<&Path>,
    jt: Option<&JtServer>,
) -> io::Result<()> {
    let folder = private_folder(&home.join(".gemini"))?;
    let settings = folder.join("settings.json");
    if let Some(user_folder) = user_folder {
        let creds = folder.join("oauth_creds.json");
        if !creds.exists()
            && let Ok(user_creds) = std::fs::read(user_folder.join("oauth_creds.json"))
        {
            write_private(&creds, &user_creds)?;
        }
        let selected = std::fs::read_to_string(user_folder.join("settings.json"))
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            .and_then(|user| user.pointer("/security/auth/selectedType").cloned());
        if let Some(selected) = selected
            && let Some(mut settings_json) = read_settings(&settings)?
        {
            // Pre-approval may have created settings before the user signed in. Copy a
            // missing sign-in choice while preserving any choice Gemini made in this home.
            let auth = settings_json
                .as_object_mut()
                .and_then(|settings| {
                    settings
                        .entry("security")
                        .or_insert_with(|| serde_json::json!({}))
                        .as_object_mut()
                })
                .and_then(|security| {
                    security
                        .entry("auth")
                        .or_insert_with(|| serde_json::json!({}))
                        .as_object_mut()
                });
            if let Some(auth) = auth
                && !auth.contains_key("selectedType")
            {
                auth.insert("selectedType".to_string(), selected);
                write_private(&settings, format!("{settings_json:#}\n").as_bytes())?;
            }
        }
    }
    if jt.is_some() {
        // Rules from `tools.allowed` cover the servers a session receives over ACP too: they
        // join the same settings before the policy is built.
        allow_in_settings(&settings, &["tools", "allowed"], &JtServer::gemini_rule())?;
    }
    Ok(())
}

/// Reads settings without replacing malformed files; an absent file starts as an empty object.
fn read_settings(path: &Path) -> io::Result<Option<serde_json::Value>> {
    match std::fs::read_to_string(path) {
        Ok(text) => match serde_json::from_str::<serde_json::Value>(&text) {
            Ok(settings @ serde_json::Value::Object(_)) => Ok(Some(settings)),
            _ => Ok(None),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Some(serde_json::json!({}))),
        Err(error) => Err(error),
    }
}

/// Adds `rule` to the list at `keys` in the JSON settings file at `path`, keeping everything
/// else in it. A file that is not a JSON object is left as it is.
fn allow_in_settings(path: &Path, keys: &[&str], rule: &str) -> io::Result<()> {
    let Some(mut settings) = read_settings(path)? else {
        return Ok(());
    };
    let mut slot = &mut settings;
    for key in keys {
        let Some(object) = slot.as_object_mut() else {
            return Ok(());
        };
        slot = object
            .entry(key.to_string())
            .or_insert_with(|| serde_json::json!({}));
    }
    if !slot.is_array() {
        if !slot.as_object().is_some_and(serde_json::Map::is_empty) {
            return Ok(());
        }
        *slot = serde_json::json!([]);
    }
    let Some(list) = slot.as_array_mut() else {
        return Ok(());
    };
    if list.iter().any(|item| item.as_str() == Some(rule)) {
        return Ok(());
    }
    list.push(serde_json::Value::String(rule.to_string()));
    write_private(path, format!("{settings:#}\n").as_bytes())
}

fn remove_if_present(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[cfg(unix)]
fn link(target: &Path, path: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, path)
}

/// Elsewhere the sign-in is not carried: a copy would sign one of the two out.
#[cfg(not(unix))]
fn link(_target: &Path, _path: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
#[path = "homes_tests.rs"]
mod tests;
