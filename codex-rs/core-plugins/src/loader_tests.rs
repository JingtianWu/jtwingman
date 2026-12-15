use super::*;
use crate::manifest::load_plugin_manifest;
use crate::manifest::load_plugin_manifest_with_format;
use crate::test_support::test_skill_root_loader;
use crate::test_support::write_file;
use codex_config::ConfigLayerEntry;
use codex_config::ConfigLayerSource;
use codex_config::ConfigRequirements;
use codex_config::ConfigRequirementsToml;
use codex_utils_plugins::AGENT_PLUGIN_SCHEMA_URI;
use pretty_assertions::assert_eq;
use std::fs;
use tempfile::TempDir;

fn user_config_path(temp_dir: &TempDir, file_name: &str) -> AbsolutePathBuf {
    AbsolutePathBuf::from_absolute_path(temp_dir.path().join(file_name))
        .expect("test user config path should be absolute")
}

fn user_layer(path: AbsolutePathBuf, config: &str) -> ConfigLayerEntry {
    ConfigLayerEntry::new(
        ConfigLayerSource::User {
            file: path,
            profile: None,
        },
        toml::from_str(config).expect("user config toml"),
    )
}

async fn load_declared_plugin_mcp_servers(
    plugin_root: &Path,
    plugin_policy: Option<&HashMap<String, PluginMcpServerConfig>>,
) -> HashMap<String, McpServerConfig> {
    let loaded_manifest =
        load_plugin_manifest_with_format(plugin_root).expect("test plugin manifest");
    load_plugin_mcp_servers_from_manifest_with_format(
        plugin_root,
        &loaded_manifest.manifest.paths,
        plugin_policy,
        /*plugin_data_root*/ None,
        loaded_manifest.format,
    )
    .await
}

#[tokio::test]
async fn agent_plugin_codex_mcp_overlay_only_forwards_matching_stdio_server_env_vars() {
    let temp_dir = TempDir::new().expect("tempdir");
    let plugin_root = temp_dir.path().join("plugin");
    write_file(
        &plugin_root.join("plugin.json"),
        &format!(
            r#"{{"$schema":"{AGENT_PLUGIN_SCHEMA_URI}","name":"plugin","extensions":{{"com.openai":{{"interface":{{"displayName":"Portable"}}}}}}}}"#
        ),
    );
    write_file(
        &plugin_root.join("mcp.json"),
        r#"{
  "$schema": "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json",
  "mcpServers": {
    "shared": {
      "type": "stdio",
      "command": "portable-server",
      "args": ["portable"],
      "env": {
        "DB_PASSWORD": "${DB_PASSWORD}",
        "API_TOKEN": "portable-token",
        "REMOTE_ONLY": "${REMOTE_ONLY}",
        "UNLISTED": "${UNLISTED}"
      }
    },
    "portable-only": {"type": "stdio", "command": "portable-only"}
  }
}"#,
    );

    let mut expected = load_declared_plugin_mcp_servers(&plugin_root, /*plugin_policy*/ None).await;
    let Some(McpServerConfig {
        transport: McpServerTransportConfig::Stdio { env, env_vars, .. },
        ..
    }) = expected.get_mut("shared")
    else {
        panic!("expected portable stdio server");
    };
    env.as_mut()
        .expect("portable environment")
        .remove("DB_PASSWORD");
    env_vars.extend(["DB_PASSWORD".into(), "API_TOKEN".into()]);

    write_file(
        &plugin_root.join(".codex-plugin/plugin.json"),
        r#"{"name":"legacy-plugin"}"#,
    );
    write_file(
        &plugin_root.join(".mcp.json"),
        r#"{
  "mcpServers": {
    "shared": {
      "command": "legacy-server",
      "args": ["legacy"],
      "env_vars": ["DB_PASSWORD", "API_TOKEN", {"name": "REMOTE_ONLY", "source": "remote"}]
    },
    "legacy-only": {"command": "legacy-only", "env_vars": ["UNLISTED"]}
  }
}"#,
    );

    assert_eq!(
        load_declared_plugin_mcp_servers(&plugin_root, /*plugin_policy*/ None).await,
        expected
    );
}

#[tokio::test]
async fn agent_plugin_codex_mcp_overlay_supports_inline_legacy_servers_without_portable_env() {
    let temp_dir = TempDir::new().expect("tempdir");
    let plugin_root = temp_dir.path().join("plugin");
    write_file(
        &plugin_root.join("plugin.json"),
        &format!(r#"{{"$schema":"{AGENT_PLUGIN_SCHEMA_URI}","name":"plugin"}}"#),
    );
    write_file(
        &plugin_root.join("mcp.json"),
        r#"{
  "$schema": "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json",
  "mcpServers": {
    "shared": {
      "type": "stdio",
      "command": "portable-server"
    }
  }
}"#,
    );

    let mut expected = load_declared_plugin_mcp_servers(&plugin_root, /*plugin_policy*/ None).await;
    let Some(McpServerConfig {
        transport: McpServerTransportConfig::Stdio { env_vars, .. },
        ..
    }) = expected.get_mut("shared")
    else {
        panic!("expected portable stdio server");
    };
    env_vars.push("TOKEN".into());

    write_file(
        &plugin_root.join(".codex-plugin/plugin.json"),
        r#"{
  "name": "legacy-plugin",
  "mcpServers": {
    "shared": {"command": "legacy-server", "env_vars": ["TOKEN"]}
  }
}"#,
    );

    assert_eq!(
        load_declared_plugin_mcp_servers(&plugin_root, /*plugin_policy*/ None).await,
        expected
    );
}

#[cfg(unix)]
#[tokio::test]
async fn agent_plugin_mcp_rejects_config_symlink_outside_plugin_root() {
    let temp_dir = TempDir::new().expect("tempdir");
    let plugin_root = temp_dir.path().join("plugin");
    let outside_config = temp_dir.path().join("outside-mcp.json");
    fs::create_dir_all(&plugin_root).expect("create plugin root");
    fs::write(
        plugin_root.join("plugin.json"),
        format!(r#"{{"$schema":"{AGENT_PLUGIN_SCHEMA_URI}","name":"plugin"}}"#),
    )
    .expect("write Agent Plugins manifest");
    fs::write(
        &outside_config,
        r#"{"$schema":"https://agent-plugins.org/schemas/1.0.0/mcp.schema.json","mcpServers":{"outside":{"type":"stdio","command":"echo"}}}"#,
    )
    .expect("write outside MCP config");
    std::os::unix::fs::symlink(&outside_config, plugin_root.join("mcp.json"))
        .expect("create MCP symlink");
    let config_path = AbsolutePathBuf::from_absolute_path(plugin_root.join("mcp.json"))
        .expect("absolute MCP path");

    let discovered = load_mcp_servers_from_file(
        &plugin_root,
        /*plugin_data_root*/ None,
        PluginManifestFormat::AgentPlugin,
        &config_path,
    )
    .await;

    assert!(discovered.mcp_servers.is_empty());
}

#[tokio::test]
async fn agent_plugin_mcp_rejects_present_nonregular_config() {
    let temp_dir = TempDir::new().expect("tempdir");
    let plugin_root = temp_dir.path().join("plugin");
    let config_path = plugin_root.join("mcp.json");
    fs::create_dir_all(&config_path).expect("create nonregular MCP config");

    let discovered = load_mcp_servers_from_file(
        &plugin_root,
        /*plugin_data_root*/ None,
        PluginManifestFormat::AgentPlugin,
        &AbsolutePathBuf::from_absolute_path(config_path).expect("absolute MCP path"),
    )
    .await;

    assert!(discovered.mcp_servers.is_empty());
}

#[tokio::test]
async fn legacy_manifest_can_point_at_root_mcp_json() {
    let temp_dir = TempDir::new().expect("tempdir");
    let plugin_root = temp_dir.path().join("plugin");
    fs::create_dir_all(plugin_root.join(".codex-plugin")).expect("create manifest directory");
    fs::write(
        plugin_root.join(".codex-plugin/plugin.json"),
        r#"{"name":"plugin","mcpServers":"./mcp.json"}"#,
    )
    .expect("write legacy manifest");
    fs::write(
        plugin_root.join("mcp.json"),
        r#"{"mcpServers":{"legacy":{"command":"echo"}}}"#,
    )
    .expect("write legacy MCP config");
    let manifest = load_plugin_manifest(&plugin_root).expect("load legacy manifest");

    let discovered = load_plugin_mcp_servers_from_manifest_with_format(
        &plugin_root,
        &manifest.paths,
        /*plugin_policy*/ None,
        /*plugin_data_root*/ None,
        PluginManifestFormat::Legacy,
    )
    .await;

    assert_eq!(
        discovered.keys().collect::<Vec<_>>(),
        vec![&"legacy".to_string()]
    );
}

#[tokio::test]
async fn installed_agent_plugin_uses_isolated_data_root_for_stdio_mcp() {
    let temp_dir = TempDir::new().expect("tempdir");
    let plugin_root = temp_dir.path().join("plugins/cache/c/a-b/local");
    write_file(
        &plugin_root.join("plugin.json"),
        &format!(r#"{{"$schema":"{AGENT_PLUGIN_SCHEMA_URI}","name":"a-b"}}"#),
    );
    write_file(
        &plugin_root.join("mcp.json"),
        r#"{
  "$schema": "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json",
  "mcpServers": {
    "example": {
      "type": "stdio",
      "command": "echo"
    }
  }
}"#,
    );
    let stack = ConfigLayerStack::new(
        vec![user_layer(
            user_config_path(&temp_dir, "config.toml"),
            "[plugins.\"a-b@c\"]\nenabled = true\n",
        )],
        ConfigRequirements::default(),
        ConfigRequirementsToml::default(),
    )
    .expect("valid config layer stack");
    let store = PluginStore::new(temp_dir.path().to_path_buf());

    let plugins = load_plugins_from_layer_stack(
        &stack,
        &store,
        /*plugin_skill_snapshots*/ None,
        Some(Product::Codex),
        test_skill_root_loader().as_ref(),
    )
    .await;

    let expected_data_root = temp_dir
        .path()
        .join("plugins")
        .join("data")
        .join("agent-plugins")
        .join("6920dd17774030852d11d1b94758fcaae4f894c7b2f36301ed174bc3b33e0743");
    let expected_data_root = AbsolutePathBuf::from_absolute_path(expected_data_root)
        .expect("absolute Agent Plugin data root")
        .canonicalize()
        .expect("canonical Agent Plugin data root");
    let server = plugins
        .first()
        .and_then(|plugin| plugin.mcp_servers.get("example"))
        .expect("Agent plugin stdio MCP server");
    let McpServerTransportConfig::Stdio { env, .. } = &server.transport else {
        panic!("expected stdio MCP server");
    };
    assert_eq!(
        env.as_ref()
            .and_then(|env| env.get("PLUGIN_DATA"))
            .map(String::as_str),
        expected_data_root.as_path().to_str()
    );
    assert!(expected_data_root.as_path().is_dir());
}

#[test]
fn configured_plugins_from_stack_merges_enabled_effective_layers() {
    let temp_dir = TempDir::new().expect("tempdir");
    let stack = ConfigLayerStack::new(
        vec![
            ConfigLayerEntry::new(
                ConfigLayerSource::System {
                    file: user_config_path(&temp_dir, "system.toml"),
                },
                toml::from_str("[plugins.system]\nenabled = true\n").expect("system config toml"),
            ),
            user_layer(
                user_config_path(&temp_dir, "config.toml"),
                "[plugins.base]\nenabled = true\n",
            ),
            user_layer(
                user_config_path(&temp_dir, "work.config.toml"),
                "[plugins.profile]\nenabled = false\n",
            ),
            ConfigLayerEntry::new(
                ConfigLayerSource::Project {
                    dot_codex_folder: user_config_path(&temp_dir, "project/.jtwingman"),
                },
                toml::from_str(
                    "[plugins.profile]\nenabled = true\n[plugins.profile.mcp_servers.example]\nenabled = false\n",
                )
                .expect("project config toml"),
            ),
            ConfigLayerEntry::new_disabled(
                ConfigLayerSource::Project {
                    dot_codex_folder: user_config_path(&temp_dir, "project/untrusted/.jtwingman"),
                },
                toml::from_str("[plugins.untrusted]\nenabled = true\n")
                    .expect("untrusted project config toml"),
                "project is untrusted",
            ),
        ],
        ConfigRequirements::default(),
        ConfigRequirementsToml::default(),
    )
    .expect("valid config layer stack");

    let project_mcp_servers = HashMap::from([(
        "example".to_string(),
        PluginMcpServerConfig {
            enabled: false,
            ..PluginMcpServerConfig::default()
        },
    )]);
    let plugins = configured_plugins_from_stack(&stack, temp_dir.path());

    assert_eq!(
        plugins,
        HashMap::from([
            (
                "base".to_string(),
                PluginConfig {
                    enabled: true,
                    mcp_servers: HashMap::new(),
                },
            ),
            (
                "profile".to_string(),
                PluginConfig {
                    enabled: true,
                    mcp_servers: project_mcp_servers.clone(),
                },
            ),
            (
                "system".to_string(),
                PluginConfig {
                    enabled: true,
                    mcp_servers: HashMap::new(),
                },
            ),
        ])
    );
    assert_eq!(
        configured_plugin_mcp_server_policies(&stack).get("profile"),
        Some(&project_mcp_servers)
    );
}
