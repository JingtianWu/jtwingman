use pretty_assertions::assert_eq;

use super::*;

/// A user whose home is a temporary folder, and JT's homes beside it.
struct Folders {
    _root: tempfile::TempDir,
    user: PathBuf,
    homes: PathBuf,
    work: PathBuf,
}

fn folders() -> Folders {
    let root = tempfile::tempdir().expect("root");
    let user = root.path().join("user");
    let homes = root.path().join("executor-homes");
    let work = root.path().join("work");
    for folder in [&user, &work] {
        std::fs::create_dir_all(folder).expect("folder");
    }
    Folders {
        user,
        homes,
        work,
        _root: root,
    }
}

fn env(folders: &Folders) -> BTreeMap<String, String> {
    BTreeMap::from([("HOME".to_string(), folders.user.display().to_string())])
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().expect("parent")).expect("parent");
    std::fs::write(path, text).expect("write");
}

#[test]
fn codex_takes_none_of_the_users_settings_and_turns_off_the_users_skills() {
    let folders = folders();
    write(
        &folders.user.join(".codex/config.toml"),
        r#"
model = "gpt-6-luna"
model_provider = "work"
approval_policy = "never"

[model_providers.work]
name = "Work"
base_url = "https://models.example/v1"

[projects."/Users/someone/trusted"]
trust_level = "trusted"
"#,
    );
    write(
        &folders.user.join(".agents/skills/notes/SKILL.md"),
        "---\nname: notes\n---\n",
    );
    write(
        &folders.user.join(".agents/skills/team/deploy/SKILL.md"),
        "---\nname: deploy\n---\n",
    );
    // A skill linked from elsewhere is found once.
    let elsewhere = folders.user.join("skill-source");
    write(&elsewhere.join("SKILL.md"), "---\nname: linked\n---\n");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&elsewhere, folders.user.join(".agents/skills/linked"))
        .expect("link");
    let env = prepare_with(
        CODEX_EXECUTOR_ID,
        &folders.homes,
        &folders.work,
        &env(&folders),
        /*jt*/ None,
    )
    .expect("prepare");
    let home = folders.homes.join("codex");
    assert_eq!(env.get("CODEX_HOME"), Some(&home.display().to_string()));
    let config: toml::Table = std::fs::read_to_string(home.join("config.toml"))
        .expect("config")
        .parse()
        .expect("toml");
    let skills = folders.user.join(".agents/skills");
    let mut off = vec![
        skills.join("notes/SKILL.md"),
        skills.join("team/deploy/SKILL.md"),
    ];
    if cfg!(unix) {
        off.push(skills.join("linked/SKILL.md"));
    }
    off.sort();
    let off = off
        .iter()
        .map(|path| {
            format!(
                "{{ path = {:?}, enabled = false }}",
                path.display().to_string()
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    let expected: toml::Table = format!(
        r#"
skills = {{ config = [{off}] }}

[features]
computer_use = false
browser_use = false
in_app_browser = false

[projects.{work:?}]
trust_level = "trusted"
"#,
        work = folders.work.display().to_string()
    )
    .parse()
    .expect("expected");
    assert_eq!(config, expected);
}

#[cfg(unix)]
#[test]
fn codex_disables_skills_when_collections_also_link_to_each_other() {
    let folders = folders();
    let skills = folders.user.join(".agents/skills");
    let mut expected = Vec::new();
    for (collection, peer) in [("alpha", "beta"), ("beta", "alpha")] {
        let document = skills
            .join(collection)
            .join("one/two/three/four/five/SKILL.md");
        write(
            &document,
            "---\nname: nested\ndescription: Nested skill\n---\n",
        );
        expected.push(std::fs::canonicalize(document).expect("document"));
        std::os::unix::fs::symlink(skills.join(peer), skills.join(collection).join("peer"))
            .expect("link");
    }
    prepare_with(
        CODEX_EXECUTOR_ID,
        &folders.homes,
        &folders.work,
        &env(&folders),
        /*jt*/ None,
    )
    .expect("prepare");
    let config: toml::Table = std::fs::read_to_string(folders.homes.join("codex/config.toml"))
        .expect("config")
        .parse()
        .expect("toml");
    let mut disabled: Vec<PathBuf> = config["skills"]["config"]
        .as_array()
        .expect("skill rules")
        .iter()
        .filter(|rule| rule["enabled"].as_bool() == Some(false))
        .map(|rule| std::fs::canonicalize(rule["path"].as_str().expect("path")).expect("document"))
        .collect();
    expected.sort();
    disabled.sort();
    assert_eq!(disabled, expected);
}

#[test]
fn codex_shares_the_users_sign_in_instead_of_copying_it() {
    let folders = folders();
    let user_auth = folders.user.join(".codex/auth.json");
    write(&user_auth, r#"{"tokens":{"refresh_token":"r1"}}"#);
    let home = folders.homes.join("codex");
    // An API-key sign-in JT wrote earlier gives way to the user's own.
    write(&home.join("auth.json"), r#"{"OPENAI_API_KEY":"sk-old"}"#);
    let mut user_env = env(&folders);
    user_env.insert("OPENAI_API_KEY".to_string(), "sk-env".to_string());
    prepare_with(
        CODEX_EXECUTOR_ID,
        &folders.homes,
        &folders.work,
        &user_env,
        /*jt*/ None,
    )
    .expect("prepare");
    assert_eq!(
        std::fs::read_link(home.join("auth.json")).ok(),
        Some(user_auth.clone())
    );
    // Codex refreshing through JT's home updates the user's one sign-in.
    std::fs::write(
        home.join("auth.json"),
        r#"{"tokens":{"refresh_token":"r2"}}"#,
    )
    .expect("refresh");
    assert_eq!(
        std::fs::read_to_string(&user_auth).expect("user auth"),
        r#"{"tokens":{"refresh_token":"r2"}}"#
    );
    // Preparing again keeps the link as it is.
    prepare_with(
        CODEX_EXECUTOR_ID,
        &folders.homes,
        &folders.work,
        &user_env,
        /*jt*/ None,
    )
    .expect("again");
    assert_eq!(
        std::fs::read_link(home.join("auth.json")).ok(),
        Some(user_auth)
    );
}

#[test]
fn without_a_sign_in_to_share_codex_takes_an_api_key_from_the_environment() {
    let folders = folders();
    let mut user_env = env(&folders);
    let home = folders.homes.join("codex");
    prepare_with(
        CODEX_EXECUTOR_ID,
        &folders.homes,
        &folders.work,
        &user_env,
        /*jt*/ None,
    )
    .expect("none");
    assert!(!home.join("auth.json").exists());

    user_env.insert("CODEX_API_KEY".to_string(), " sk-codex ".to_string());
    prepare_with(
        CODEX_EXECUTOR_ID,
        &folders.homes,
        &folders.work,
        &user_env,
        /*jt*/ None,
    )
    .expect("key");
    let auth: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(home.join("auth.json")).expect("auth"))
            .expect("json");
    assert_eq!(
        auth,
        serde_json::json!({ "OPENAI_API_KEY": "sk-codex", "tokens": null, "last_refresh": null })
    );

    // A sign-in Codex made in its own home is not written over.
    write(
        &home.join("auth.json"),
        r#"{"tokens":{"refresh_token":"own"}}"#,
    );
    prepare_with(
        CODEX_EXECUTOR_ID,
        &folders.homes,
        &folders.work,
        &user_env,
        /*jt*/ None,
    )
    .expect("own");
    assert_eq!(
        std::fs::read_to_string(home.join("auth.json")).expect("auth"),
        r#"{"tokens":{"refresh_token":"own"}}"#
    );
}

#[test]
fn codex_recovers_invalid_local_auth_with_an_environment_api_key() {
    let folders = folders();
    let mut user_env = env(&folders);
    user_env.insert("OPENAI_API_KEY".to_string(), "sk-env".to_string());
    let auth = folders.homes.join("codex/auth.json");
    for invalid in ["", "{", "null", "false", "42", "\"invalid\""] {
        write(&auth, invalid);
        prepare_with(
            CODEX_EXECUTOR_ID,
            &folders.homes,
            &folders.work,
            &user_env,
            /*jt*/ None,
        )
        .expect("prepare");
        let actual: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&auth).expect("auth")).expect("json");
        assert_eq!(
            actual,
            serde_json::json!({ "OPENAI_API_KEY": "sk-env", "tokens": null, "last_refresh": null })
        );
    }
}

#[cfg(unix)]
#[test]
fn codex_shares_auth_from_a_relative_user_home() {
    let folders = folders();
    let user_auth = folders.user.join("auth.json");
    write(&user_auth, r#"{"tokens":{"refresh_token":"r1"}}"#);
    // Reach the temporary home relative to the process cwd without changing it for other tests.
    let mut relative = PathBuf::new();
    for _ in std::env::current_dir().expect("cwd").ancestors().skip(1) {
        relative.push("..");
    }
    relative.push(folders.user.strip_prefix("/").expect("absolute home"));
    let user_env = BTreeMap::from([("CODEX_HOME".to_string(), relative.display().to_string())]);
    prepare_with(
        CODEX_EXECUTOR_ID,
        &folders.homes,
        &folders.work,
        &user_env,
        /*jt*/ None,
    )
    .expect("prepare");
    let auth = folders.homes.join("codex/auth.json");
    assert_eq!(
        std::fs::read_to_string(&auth).expect("linked auth"),
        std::fs::read_to_string(&user_auth).expect("user auth")
    );
    std::fs::write(&auth, r#"{"tokens":{"refresh_token":"r2"}}"#).expect("refresh");
    assert_eq!(
        std::fs::read_to_string(&user_auth).expect("refreshed user auth"),
        r#"{"tokens":{"refresh_token":"r2"}}"#
    );
}

#[cfg(unix)]
#[test]
fn the_sign_in_comes_from_the_codex_home_the_user_names() {
    let folders = folders();
    let named = folders.user.join("elsewhere");
    write(
        &named.join("auth.json"),
        r#"{"tokens":{"refresh_token":"named"}}"#,
    );
    write(&named.join("config.toml"), "model = \"named-model\"\n");
    let mut user_env = env(&folders);
    user_env.insert("CODEX_HOME".to_string(), named.display().to_string());
    let env = prepare_with(
        CODEX_EXECUTOR_ID,
        &folders.homes,
        &folders.work,
        &user_env,
        /*jt*/ None,
    )
    .expect("prepare");
    let home = folders.homes.join("codex");
    let config = std::fs::read_to_string(home.join("config.toml")).expect("config");
    assert_eq!(
        (
            env.get("CODEX_HOME"),
            std::fs::read_link(home.join("auth.json")).ok(),
            config.contains("named-model"),
        ),
        (
            Some(&home.display().to_string()),
            Some(named.join("auth.json")),
            false
        )
    );
}

#[test]
fn gemini_copies_the_users_sign_in_once_with_its_chosen_type() {
    let folders = folders();
    write(
        &folders.user.join(".gemini/oauth_creds.json"),
        r#"{"refresh_token":"google"}"#,
    );
    write(
        &folders.user.join(".gemini/settings.json"),
        r#"{"security":{"auth":{"selectedType":"oauth-personal"}},"theme":"Dracula"}"#,
    );
    let env = prepare_with(
        GEMINI_CLI_EXECUTOR_ID,
        &folders.homes,
        &folders.work,
        &env(&folders),
        /*jt*/ None,
    )
    .expect("prepare");
    let home = folders.homes.join("gemini");
    let settings: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(home.join(".gemini/settings.json")).expect("settings"),
    )
    .expect("json");
    assert_eq!(
        (
            env.get("GEMINI_CLI_HOME"),
            std::fs::read_to_string(home.join(".gemini/oauth_creds.json")).expect("creds"),
            settings,
        ),
        (
            Some(&home.display().to_string()),
            r#"{"refresh_token":"google"}"#.to_string(),
            serde_json::json!({ "security": { "auth": { "selectedType": "oauth-personal" } } }),
        )
    );
    // JT's copy keeps the tokens Gemini CLI refreshed in it.
    write(
        &home.join(".gemini/oauth_creds.json"),
        r#"{"refresh_token":"jt"}"#,
    );
    prepare_with(
        GEMINI_CLI_EXECUTOR_ID,
        &folders.homes,
        &folders.work,
        &env,
        /*jt*/ None,
    )
    .expect("again");
    assert_eq!(
        std::fs::read_to_string(home.join(".gemini/oauth_creds.json")).expect("creds"),
        r#"{"refresh_token":"jt"}"#
    );
}

#[test]
fn claude_code_gets_its_own_folder_and_nothing_is_copied_into_it() {
    let folders = folders();
    write(&folders.user.join(".claude/.credentials.json"), "{}");
    let env = prepare_with(
        CLAUDE_CODE_EXECUTOR_ID,
        &folders.homes,
        &folders.work,
        &env(&folders),
        /*jt*/ None,
    )
    .expect("prepare");
    let home = folders.homes.join("claude");
    assert_eq!(
        (
            env.get("CLAUDE_CONFIG_DIR"),
            std::fs::read_dir(&home).expect("home").count(),
        ),
        (Some(&home.display().to_string()), 0)
    );
}

fn jt_server() -> JtServer {
    JtServer {
        url: "http://127.0.0.1:4317/mcp".to_string(),
        token: "grant-for-this-delegation".to_string(),
    }
}

fn read_json(path: &Path) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(path).expect("settings")).expect("json")
}

fn codex_config_of(folders: &Folders) -> toml::Table {
    std::fs::read_to_string(folders.homes.join("codex/config.toml"))
        .expect("config")
        .parse()
        .expect("toml")
}

#[test]
fn codex_own_desktop_features_off() {
    let folders = folders();
    prepare_with(
        CODEX_EXECUTOR_ID,
        &folders.homes,
        &folders.work,
        &env(&folders),
        /*jt*/ None,
    )
    .expect("prepare");
    let expected: toml::Table = r#"
computer_use = false
browser_use = false
in_app_browser = false
"#
    .parse()
    .expect("expected");
    assert_eq!(
        codex_config_of(&folders).get("features"),
        Some(&toml::Value::Table(expected))
    );
}

#[test]
fn codex_home_declares_jt() {
    let folders = folders();
    let jt = jt_server();
    let env = prepare_with(
        CODEX_EXECUTOR_ID,
        &folders.homes,
        &folders.work,
        &env(&folders),
        Some(&jt),
    )
    .expect("prepare");
    let expected: toml::Table = r#"
url = "http://127.0.0.1:4317/mcp"
bearer_token_env_var = "JT_AGENT_TOOLS_TOKEN"
default_tools_approval_mode = "approve"
"#
    .parse()
    .expect("expected");
    let config = codex_config_of(&folders);
    let written = std::fs::read_to_string(folders.homes.join("codex/config.toml")).expect("config");
    assert_eq!(
        (
            config
                .get("mcp_servers")
                .and_then(|servers| servers.get("jt"))
                .cloned(),
            env.get("JT_AGENT_TOOLS_TOKEN").map(String::as_str),
            // The grant is never written to the home.
            written.contains(&jt.token),
        ),
        (
            Some(toml::Value::Table(expected)),
            Some("grant-for-this-delegation"),
            false,
        )
    );
}

#[test]
fn codex_shell_commands_never_inherit_the_grant() {
    let folders = folders();
    prepare_with(
        CODEX_EXECUTOR_ID,
        &folders.homes,
        &folders.work,
        &env(&folders),
        Some(&jt_server()),
    )
    .expect("prepare");
    // Codex reads the grant from its own environment; the commands it runs must not get it,
    // and Codex's default keeps every variable, tokens included.
    let expected: toml::Table = r#"
exclude = ["JT_AGENT_TOOLS_TOKEN"]
"#
    .parse()
    .expect("expected");
    assert_eq!(
        codex_config_of(&folders)
            .get("shell_environment_policy")
            .cloned(),
        Some(toml::Value::Table(expected))
    );
}

#[test]
fn without_jt_no_home_declares_or_allows_it() {
    let folders = folders();
    let mut envs = Vec::new();
    for executor in [
        CODEX_EXECUTOR_ID,
        CLAUDE_CODE_EXECUTOR_ID,
        GEMINI_CLI_EXECUTOR_ID,
    ] {
        envs.push(
            prepare_with(
                executor,
                &folders.homes,
                &folders.work,
                &env(&folders),
                /*jt*/ None,
            )
            .expect("prepare")
            .contains_key("JT_AGENT_TOOLS_TOKEN"),
        );
    }
    assert_eq!(
        (
            codex_config_of(&folders).contains_key("mcp_servers"),
            folders.homes.join("claude/settings.json").exists(),
            folders.homes.join("gemini/.gemini/settings.json").exists(),
            envs,
        ),
        (false, false, false, vec![false, false, false])
    );
}

#[test]
fn jt_tools_preapproved_in_each_home() {
    let folders = folders();
    let jt = jt_server();
    // Each start writes the homes again; the rules are not repeated.
    for _ in 0..2 {
        for executor in [
            CODEX_EXECUTOR_ID,
            CLAUDE_CODE_EXECUTOR_ID,
            GEMINI_CLI_EXECUTOR_ID,
        ] {
            prepare_with(
                executor,
                &folders.homes,
                &folders.work,
                &env(&folders),
                Some(&jt),
            )
            .expect("prepare");
        }
    }
    let codex = codex_config_of(&folders);
    assert_eq!(
        (
            codex
                .get("mcp_servers")
                .and_then(|servers| servers.get("jt"))
                .and_then(|jt| jt.get("default_tools_approval_mode"))
                .and_then(toml::Value::as_str),
            read_json(&folders.homes.join("claude/settings.json")),
            read_json(&folders.homes.join("gemini/.gemini/settings.json")),
        ),
        (
            Some("approve"),
            serde_json::json!({ "permissions": { "allow": ["mcp__jt__*"] } }),
            serde_json::json!({ "tools": { "allowed": ["mcp_jt_*"] } }),
        )
    );
}

#[test]
fn claude_settings_keep_what_is_already_there() {
    let folders = folders();
    let settings = folders.homes.join("claude/settings.json");
    write(
        &settings,
        r#"{"permissions":{"allow":["Bash(npm test)"],"deny":["Read(./.env)"]},"model":"opus"}"#,
    );
    prepare_with(
        CLAUDE_CODE_EXECUTOR_ID,
        &folders.homes,
        &folders.work,
        &env(&folders),
        Some(&jt_server()),
    )
    .expect("prepare");
    assert_eq!(
        read_json(&settings),
        serde_json::json!({
            "permissions": {
                "allow": ["Bash(npm test)", "mcp__jt__*"],
                "deny": ["Read(./.env)"],
            },
            "model": "opus",
        })
    );
}

#[test]
fn gemini_settings_keep_sign_in() {
    let folders = folders();
    write(
        &folders.user.join(".gemini/settings.json"),
        r#"{"security":{"auth":{"selectedType":"oauth-personal"}},"theme":"Dracula"}"#,
    );
    let jt = jt_server();
    prepare_with(
        GEMINI_CLI_EXECUTOR_ID,
        &folders.homes,
        &folders.work,
        &env(&folders),
        Some(&jt),
    )
    .expect("first");
    let settings = folders.homes.join("gemini/.gemini/settings.json");
    let first = read_json(&settings);
    // Gemini CLI's own later changes to JT's copy stay too.
    write(
        &settings,
        r#"{"security":{"auth":{"selectedType":"oauth-personal"}},"tools":{"allowed":["run_shell_command(git)"]},"ui":{"hideTips":true}}"#,
    );
    prepare_with(
        GEMINI_CLI_EXECUTOR_ID,
        &folders.homes,
        &folders.work,
        &env(&folders),
        Some(&jt),
    )
    .expect("again");
    assert_eq!(
        (first, read_json(&settings)),
        (
            serde_json::json!({
                "security": { "auth": { "selectedType": "oauth-personal" } },
                "tools": { "allowed": ["mcp_jt_*"] },
            }),
            serde_json::json!({
                "security": { "auth": { "selectedType": "oauth-personal" } },
                "tools": { "allowed": ["run_shell_command(git)", "mcp_jt_*"] },
                "ui": { "hideTips": true },
            }),
        )
    );
}

#[test]
fn gemini_copies_a_sign_in_added_after_preapproval() {
    let folders = folders();
    let jt = jt_server();
    prepare_with(
        GEMINI_CLI_EXECUTOR_ID,
        &folders.homes,
        &folders.work,
        &env(&folders),
        Some(&jt),
    )
    .expect("prepare before sign-in");
    write(
        &folders.user.join(".gemini/settings.json"),
        r#"{"security":{"auth":{"selectedType":"oauth-personal"}}}"#,
    );
    write(
        &folders.user.join(".gemini/oauth_creds.json"),
        r#"{"refresh_token":"google"}"#,
    );
    prepare_with(
        GEMINI_CLI_EXECUTOR_ID,
        &folders.homes,
        &folders.work,
        &env(&folders),
        Some(&jt),
    )
    .expect("prepare after sign-in");
    let home = folders.homes.join("gemini/.gemini");
    let expected = serde_json::json!({
        "security": { "auth": { "selectedType": "oauth-personal" } },
        "tools": { "allowed": ["mcp_jt_*"] },
    });
    assert_eq!(read_json(&home.join("settings.json")), expected);
    assert_eq!(
        read_json(&home.join("oauth_creds.json")),
        serde_json::json!({ "refresh_token": "google" })
    );

    // Once selected locally, the sign-in method stays independent of the user's settings.
    write(
        &folders.user.join(".gemini/settings.json"),
        r#"{"security":{"auth":{"selectedType":"gemini-api-key"}}}"#,
    );
    prepare_with(
        GEMINI_CLI_EXECUTOR_ID,
        &folders.homes,
        &folders.work,
        &env(&folders),
        Some(&jt),
    )
    .expect("prepare with an existing sign-in");
    assert_eq!(read_json(&home.join("settings.json")), expected);
}

#[test]
fn a_settings_file_that_is_not_an_object_is_left_alone() {
    let folders = folders();
    let settings = folders.homes.join("claude/settings.json");
    write(&settings, "not json");
    prepare_with(
        CLAUDE_CODE_EXECUTOR_ID,
        &folders.homes,
        &folders.work,
        &env(&folders),
        Some(&jt_server()),
    )
    .expect("prepare");
    assert_eq!(
        std::fs::read_to_string(&settings).expect("settings"),
        "not json"
    );
}

/// Each form of `folder` Codex looks a project's trust up by: as written, and with its links
/// resolved.
fn trust_keys(folder: &Path) -> Vec<String> {
    let mut keys = vec![folder.display().to_string()];
    if let Ok(real) = std::fs::canonicalize(folder)
        && real != folder
    {
        keys.push(real.display().to_string());
    }
    keys
}

fn trust_of(config: &toml::Table, folder: &Path) -> Vec<Option<String>> {
    trust_keys(folder)
        .iter()
        .map(|key| {
            config
                .get("projects")
                .and_then(|projects| projects.get(key))
                .and_then(|project| project.get("trust_level"))
                .and_then(toml::Value::as_str)
                .map(str::to_string)
        })
        .collect()
}

/// A user whose own Codex folder holds settings and an "always allow" rule.
fn with_users_codex(folders: &Folders) {
    write(
        &folders.user.join(".codex/config.toml"),
        "[features]\ncomputer_use = true\n\n[mcp_servers.own]\ncommand = \"own-server\"\n",
    );
    write(
        &folders.user.join(".codex/rules/default.rules"),
        "prefix_rule(pattern = [\"git\", \"push\"], decision = \"allow\")\n",
    );
}

#[test]
fn codex_never_trusts_the_users_own_codex_folder_as_a_project() {
    let folders = folders();
    with_users_codex(&folders);
    let untrusted = |folders: &Folders| {
        trust_keys(&folders.user)
            .iter()
            .map(|_| Some("untrusted".to_string()))
            .collect::<Vec<_>>()
    };

    // The work in the home folder: its `.codex` is the user's own Codex folder.
    prepare_with(
        CODEX_EXECUTOR_ID,
        &folders.homes,
        &folders.user,
        &env(&folders),
        /*jt*/ None,
    )
    .expect("prepare");
    let in_home = trust_of(&codex_config_of(&folders), &folders.user);

    // The work below it, in a project whose root is the home folder.
    let below = folders.user.join("notes");
    std::fs::create_dir_all(folders.user.join(".git")).expect("marker");
    std::fs::create_dir_all(&below).expect("below");
    prepare_with(
        CODEX_EXECUTOR_ID,
        &folders.homes,
        &below,
        &env(&folders),
        /*jt*/ None,
    )
    .expect("prepare");
    let config = codex_config_of(&folders);

    assert_eq!(
        (
            in_home,
            trust_of(&config, &folders.user),
            trust_of(&config, &below).first().cloned().flatten(),
        ),
        (
            untrusted(&folders),
            untrusted(&folders),
            Some("trusted".to_string()),
        )
    );
}

#[test]
fn codex_never_trusts_the_folder_of_a_codex_home_the_user_names() {
    let folders = folders();
    let elsewhere = folders.user.join("tools");
    write(&elsewhere.join(".codex/config.toml"), "model = \"own\"\n");
    let mut user_env = env(&folders);
    user_env.insert(
        "CODEX_HOME".to_string(),
        elsewhere.join(".codex").display().to_string(),
    );

    prepare_with(
        CODEX_EXECUTOR_ID,
        &folders.homes,
        &elsewhere,
        &user_env,
        /*jt*/ None,
    )
    .expect("prepare");

    assert_eq!(
        trust_of(&codex_config_of(&folders), &elsewhere)
            .first()
            .cloned()
            .flatten(),
        Some("untrusted".to_string())
    );
}

#[test]
fn codex_never_trusts_the_default_home_when_codex_home_is_elsewhere() {
    let folders = folders();
    with_users_codex(&folders);
    let elsewhere = folders.work.join("codex-home");
    std::fs::create_dir_all(&elsewhere).expect("named home");
    let mut user_env = env(&folders);
    user_env.insert("CODEX_HOME".to_string(), elsewhere.display().to_string());
    let below = folders.user.join("notes");
    std::fs::create_dir_all(folders.user.join(".git")).expect("marker");
    std::fs::create_dir_all(&below).expect("below");

    // Both a delegation in HOME and one below its project root must disable HOME/.codex,
    // even though the user's active Codex home is elsewhere.
    for cwd in [&folders.user, &below] {
        prepare_with(
            CODEX_EXECUTOR_ID,
            &folders.homes,
            cwd,
            &user_env,
            /*jt*/ None,
        )
        .expect("prepare");
        let config = codex_config_of(&folders);
        assert_eq!(
            trust_of(&config, &folders.user),
            vec![Some("untrusted".to_string()); trust_keys(&folders.user).len()]
        );
        if cwd == &below {
            assert_eq!(
                trust_of(&config, &below).first().cloned().flatten(),
                Some("trusted".to_string())
            );
        }
    }
}

#[cfg(unix)]
#[test]
fn codex_settings_keep_every_trusted_work_folder_and_are_replaced_whole() {
    use std::io::Read as _;

    let folders = folders();
    with_users_codex(&folders);
    let other = folders.work.join("other");
    std::fs::create_dir_all(&other).expect("other");
    let config_path = folders.homes.join("codex/config.toml");
    // Settings written before this change, which trusted the home folder.
    write(
        &config_path,
        &format!(
            "[projects.{:?}]\ntrust_level = \"trusted\"\n",
            folders.user.display().to_string()
        ),
    );
    prepare_with(
        CODEX_EXECUTOR_ID,
        &folders.homes,
        &folders.work,
        &env(&folders),
        /*jt*/ None,
    )
    .expect("first");
    let first = std::fs::read_to_string(&config_path).expect("first");
    let mut reading = std::fs::File::open(&config_path).expect("open");

    prepare_with(
        CODEX_EXECUTOR_ID,
        &folders.homes,
        &other,
        &env(&folders),
        /*jt*/ None,
    )
    .expect("second");
    // A reader of the earlier file still reads it whole: the new one replaced it.
    let mut seen = String::new();
    reading.read_to_string(&mut seen).expect("read");
    let config = codex_config_of(&folders);
    let leftovers = std::fs::read_dir(folders.homes.join("codex"))
        .expect("home")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .filter(|name| name != "config.toml")
        .collect::<Vec<_>>();

    assert_eq!(
        (
            seen == first,
            trust_of(&config, &folders.work).first().cloned().flatten(),
            trust_of(&config, &other).first().cloned().flatten(),
            trust_of(&config, &folders.user).first().cloned().flatten(),
            leftovers,
        ),
        (
            true,
            Some("trusted".to_string()),
            Some("trusted".to_string()),
            Some("untrusted".to_string()),
            Vec::<String>::new(),
        )
    );
}

/// Sign-ins in Codex's home that Codex made itself: a ChatGPT login, which keeps an API key
/// beside its tokens, and its own API-key login.
const CODEX_MADE: [&str; 2] = [
    r#"{"OPENAI_API_KEY":"sk-chatgpt","tokens":{"id_token":"id","access_token":"access","refresh_token":"refresh"},"last_refresh":"2026-10-01T00:00:00Z"}"#,
    r#"{"auth_mode":"apikey","OPENAI_API_KEY":"sk-own"}"#,
];

#[test]
fn a_sign_in_codex_made_is_never_removed_or_written_over() {
    let folders = folders();
    let auth = folders.homes.join("codex/auth.json");
    let mut with_key = env(&folders);
    with_key.insert("OPENAI_API_KEY".to_string(), "sk-env".to_string());

    let mut kept = Vec::new();
    for made in CODEX_MADE {
        // Neither the environment offering no key nor one offering another touches it.
        for user_env in [env(&folders), with_key.clone()] {
            write(&auth, made);
            prepare_with(
                CODEX_EXECUTOR_ID,
                &folders.homes,
                &folders.work,
                &user_env,
                /*jt*/ None,
            )
            .expect("prepare");
            kept.push(std::fs::read_to_string(&auth).ok().as_deref() == Some(made));
        }
    }

    assert_eq!(kept, [true, true, true, true]);
}

#[test]
fn only_the_sign_in_jt_wrote_follows_the_users_environment() {
    let folders = folders();
    let auth = folders.homes.join("codex/auth.json");
    let mut user_env = env(&folders);
    user_env.insert("OPENAI_API_KEY".to_string(), "sk-user".to_string());
    let prepare = |user_env: &BTreeMap<String, String>| {
        prepare_with(
            CODEX_EXECUTOR_ID,
            &folders.homes,
            &folders.work,
            user_env,
            /*jt*/ None,
        )
        .expect("prepare")
    };

    // The user's key signs Codex in, and a later key replaces it.
    prepare(&user_env);
    let first = read_json(&auth);
    user_env.insert("OPENAI_API_KEY".to_string(), "sk-new".to_string());
    prepare(&user_env);
    let second = read_json(&auth);
    // Once the user's environment offers no key, the sign-in JT wrote goes with it.
    prepare(&env(&folders));

    assert_eq!(
        (first, second["OPENAI_API_KEY"].clone(), auth.exists()),
        (
            serde_json::json!({ "OPENAI_API_KEY": "sk-user", "tokens": null, "last_refresh": null }),
            serde_json::json!("sk-new"),
            false,
        )
    );
}

#[test]
fn gemini_never_trusts_the_users_own_gemini_folder_as_a_workspace() {
    let folders = folders();
    write(
        &folders.user.join(".gemini/settings.json"),
        r#"{"tools":{"allowed":["run_shell_command"]}}"#,
    );
    let mut user_env = env(&folders);
    // The user trusts every workspace in their own Gemini CLI.
    user_env.insert("GEMINI_CLI_TRUST_WORKSPACE".to_string(), "true".to_string());

    let trust = |cwd: &Path| {
        prepare_with(
            GEMINI_CLI_EXECUTOR_ID,
            &folders.homes,
            cwd,
            &user_env,
            /*jt*/ None,
        )
        .expect("prepare")
        .get("GEMINI_CLI_TRUST_WORKSPACE")
        .cloned()
    };

    // In the home folder the user's own settings would load as the workspace's: never trusted.
    // Elsewhere the environment is left as it is.
    assert_eq!(
        (trust(&folders.user), trust(&folders.work)),
        (Some("false".to_string()), Some("true".to_string()))
    );
}
