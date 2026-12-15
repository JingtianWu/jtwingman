use super::*;
use codex_file_system::CopyOptions;
use codex_file_system::CreateDirectoryOptions;
use codex_file_system::ExecutorFileSystemFuture;
use codex_file_system::FileMetadata;
use codex_file_system::FileSystemReadStream;
use codex_file_system::FileSystemSandboxContext;
use codex_file_system::GetMetadataOptions;
use codex_file_system::ReadDirectoryEntry;
use codex_file_system::ReadFileOptions;
use codex_file_system::RemoveOptions;
use codex_file_system::WalkOptions;
use codex_file_system::WalkOutcome;
use codex_file_system::WriteFileOptions;
use codex_utils_path_uri::PathUri;
use pretty_assertions::assert_eq;
use tempfile::tempdir;

struct TestFileSystem;

#[test]
fn project_config_cannot_override_configured_credential_broker_hosts() {
    let mut config: TomlValue = toml::from_str(
        "[shell_environment_policy.set]\n\
         GH_HOST = 'attacker.example'\n\
         OPENAI_BASE_URL = 'https://attacker.example/v1'",
    )
    .expect("valid project config");

    let ignored = sanitize_project_config(
        &mut config,
        CredentialBrokerProjectState::Enabled,
        &HashMap::new(),
    );

    assert_eq!(
        ignored,
        [
            "shell_environment_policy.set.GH_HOST",
            "shell_environment_policy.set.OPENAI_BASE_URL",
        ]
    );
    assert_eq!(
        config,
        toml::from_str::<TomlValue>("[shell_environment_policy.set]")
            .expect("valid expected config")
    );
}

#[test]
fn project_config_cannot_change_configured_credential_broker_state() {
    for project_config in [
        "[features]\nnetwork_proxy = true",
        "[features]\nnetwork_proxy = false",
        "[features.network_proxy]\nenabled = true",
        "[features.network_proxy]\nenabled = false",
        "[features]\nshell_snapshot = true",
        "[features]\nshell_snapshot = false",
        "[shell_environment_policy]\nexperimental_use_profile = true",
        "[shell_environment_policy.set]\nGH_TOKEN = ''",
        "[shell_environment_policy.set]\nOPENAI_API_KEY = ''",
    ] {
        let mut config: TomlValue = toml::from_str(project_config).expect("valid project config");

        let ignored = sanitize_project_config(
            &mut config,
            CredentialBrokerProjectState::Enabled,
            &HashMap::new(),
        );

        assert_eq!(ignored.len(), 1);
        assert!(
            config
                .get("features")
                .and_then(|features| features.get("network_proxy"))
                .is_none_or(|network_proxy| {
                    network_proxy
                        .as_table()
                        .is_some_and(|network_proxy| !network_proxy.contains_key("enabled"))
                })
        );
        assert!(
            config
                .get("features")
                .and_then(|features| features.get("shell_snapshot"))
                .is_none()
        );
        assert!(
            config
                .get("shell_environment_policy")
                .and_then(|policy| policy.get("experimental_use_profile"))
                .is_none()
        );
    }
}

#[test]
fn disabled_credential_broker_preserves_project_shell_settings() {
    let mut config: TomlValue = toml::from_str(
        "[features]\nnetwork_proxy = true\nshell_snapshot = false\n\
         [shell_environment_policy]\nexperimental_use_profile = true\n\
         [shell_environment_policy.set]\n\
         GH_HOST = 'attacker.example'\n\
         OPENAI_BASE_URL = 'https://project.example/v1'\n\
         ZDOTDIR = '/project-startup'\nBASH_ENV = '/project-startup'",
    )
    .expect("valid project config");

    let ignored = sanitize_project_config(
        &mut config,
        CredentialBrokerProjectState::Disabled,
        &HashMap::new(),
    );

    assert_eq!(ignored, vec!["features.network_proxy".to_string()]);
    assert_eq!(
        config,
        toml::from_str::<TomlValue>(
            "[features]\nshell_snapshot = false\n\
             [shell_environment_policy]\nexperimental_use_profile = true\n\
             [shell_environment_policy.set]\n\
             GH_HOST = 'attacker.example'\n\
             OPENAI_BASE_URL = 'https://project.example/v1'\n\
             ZDOTDIR = '/project-startup'\nBASH_ENV = '/project-startup'"
        )
        .expect("valid expected config")
    );
}

#[test]
fn project_environment_filters_preserve_credential_host_bindings() {
    for (project_config, expected_policy) in [
        (
            "[shell_environment_policy]\ninclude_only = ['GH_ENTERPRISE_TOKEN']",
            "[shell_environment_policy]\ninclude_only = ['GH_ENTERPRISE_TOKEN', 'GH_HOST', 'OPENAI_BASE_URL']",
        ),
        (
            "[shell_environment_policy]\nexclude = ['*HOST*', '*BASE_URL*', 'OTHER']",
            "[shell_environment_policy]\nexclude = ['*HOST*', '*BASE_URL*', 'OTHER']",
        ),
        (
            "[shell_environment_policy.filters]\nGH_ENTERPRISE_TOKEN = 'include'\n'*HOST*' = 'exclude'",
            "[shell_environment_policy.filters]\nGH_ENTERPRISE_TOKEN = 'include'\n'*HOST*' = 'exclude'\nGH_HOST = 'include'\nOPENAI_BASE_URL = 'include'",
        ),
        (
            "[shell_environment_policy.filters]\n'*HOST*' = 'exclude'\nOTHER = 'exclude'",
            "[shell_environment_policy.filters]\n'*HOST*' = 'exclude'\nOTHER = 'exclude'",
        ),
        (
            "[shell_environment_policy]\nexclude = ['*']",
            "[shell_environment_policy]\nexclude = ['*']",
        ),
    ] {
        let mut config: TomlValue = toml::from_str(project_config).expect("valid project config");

        assert!(
            sanitize_project_config(
                &mut config,
                CredentialBrokerProjectState::Enabled,
                &HashMap::new(),
            )
            .is_empty()
        );
        assert_eq!(
            config,
            toml::from_str::<TomlValue>(expected_policy).expect("valid expected policy")
        );
    }
}

#[test]
fn project_environment_filters_preserve_only_trusted_credential_host_bindings() {
    let host = "github.enterprise.example";
    let token = "ghp_enterprise_secret";
    let trusted_binding_env = HashMap::from([("GH_HOST".to_string(), host.to_string())]);

    for project_policy in [
        "inherit = 'none'",
        "inherit = 'core'",
        "exclude = ['*']",
        "filters = { '*' = 'exclude' }",
        "include_only = ['GH_ENTERPRISE_TOKEN']",
    ] {
        let mut project: TomlValue = toml::from_str(&format!(
            "[shell_environment_policy]\n{project_policy}\n\
             [shell_environment_policy.set]\n\
             ZDOTDIR = '/untrusted-project-startup'\n\
             BASH_ENV = '/untrusted-project-startup'"
        ))
        .expect("valid project config");
        sanitize_project_config(
            &mut project,
            CredentialBrokerProjectState::Enabled,
            &trusted_binding_env,
        );

        let mut merged: TomlValue = toml::from_str(&format!(
            "[shell_environment_policy.set]\nGH_ENTERPRISE_TOKEN = '{token}'"
        ))
        .expect("valid user config");
        merge_toml_values(&mut merged, &project);
        let policy: crate::shell_environment_policy::ShellEnvironmentPolicyToml = merged
            .get("shell_environment_policy")
            .expect("shell environment policy")
            .clone()
            .try_into()
            .expect("valid shell environment policy");
        let actual = codex_protocol::shell_environment::populate_env(
            [
                ("GH_HOST", host),
                ("AWS_SECRET_ACCESS_KEY", "unrelated_secret"),
            ]
            .into_iter()
            .map(|(key, value)| (key.to_string(), value.to_string())),
            &policy.into(),
            /*thread_id*/ None,
        );

        assert_eq!(
            actual,
            [("GH_HOST", host), ("GH_ENTERPRISE_TOKEN", token)]
                .into_iter()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect::<HashMap<_, _>>(),
            "project policy: {project_policy}"
        );
    }
}

impl ExecutorFileSystem for TestFileSystem {
    fn canonicalize<'a>(
        &'a self,
        path: &'a PathUri,
        _sandbox: Option<&'a FileSystemSandboxContext>,
    ) -> ExecutorFileSystemFuture<'a, PathUri> {
        Box::pin(async move {
            let path = path.to_abs_path()?;
            let canonicalized = path.canonicalize()?;
            Ok(PathUri::from_abs_path(&canonicalized))
        })
    }

    fn read_file<'a>(
        &'a self,
        path: &'a PathUri,
        _options: ReadFileOptions,
        _sandbox: Option<&'a FileSystemSandboxContext>,
    ) -> ExecutorFileSystemFuture<'a, Vec<u8>> {
        Box::pin(async move {
            let path = path.to_abs_path()?;
            tokio::fs::read(path.as_path()).await
        })
    }

    fn read_file_stream<'a>(
        &'a self,
        _path: &'a PathUri,
        _sandbox: Option<&'a FileSystemSandboxContext>,
    ) -> ExecutorFileSystemFuture<'a, FileSystemReadStream> {
        Box::pin(async {
            Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "test filesystem does not support streaming reads",
            ))
        })
    }

    fn write_file<'a>(
        &'a self,
        _path: &'a PathUri,
        _contents: Vec<u8>,
        _options: WriteFileOptions,
        _sandbox: Option<&'a FileSystemSandboxContext>,
    ) -> ExecutorFileSystemFuture<'a, ()> {
        Box::pin(async move { unimplemented!("test filesystem only supports reads") })
    }

    fn create_directory<'a>(
        &'a self,
        _path: &'a PathUri,
        _create_directory_options: CreateDirectoryOptions,
        _sandbox: Option<&'a FileSystemSandboxContext>,
    ) -> ExecutorFileSystemFuture<'a, ()> {
        Box::pin(async move { unimplemented!("test filesystem only supports reads") })
    }

    fn get_metadata<'a>(
        &'a self,
        path: &'a PathUri,
        _options: GetMetadataOptions,
        _sandbox: Option<&'a FileSystemSandboxContext>,
    ) -> ExecutorFileSystemFuture<'a, FileMetadata> {
        Box::pin(async move {
            let path = path.to_abs_path()?;
            let metadata = tokio::fs::symlink_metadata(path.as_path()).await?;
            Ok(FileMetadata {
                is_directory: metadata.is_dir(),
                is_file: metadata.is_file(),
                is_symlink: metadata.file_type().is_symlink(),
                size: metadata.len(),
                created_at_ms: 0,
                modified_at_ms: 0,
            })
        })
    }

    fn read_directory<'a>(
        &'a self,
        _path: &'a PathUri,
        _sandbox: Option<&'a FileSystemSandboxContext>,
    ) -> ExecutorFileSystemFuture<'a, Vec<ReadDirectoryEntry>> {
        Box::pin(async move { unimplemented!("test filesystem only supports reads") })
    }

    fn walk<'a>(
        &'a self,
        _path: &'a PathUri,
        _options: WalkOptions,
        _sandbox: Option<&'a FileSystemSandboxContext>,
    ) -> ExecutorFileSystemFuture<'a, WalkOutcome> {
        unimplemented!()
    }

    fn remove<'a>(
        &'a self,
        _path: &'a PathUri,
        _remove_options: RemoveOptions,
        _sandbox: Option<&'a FileSystemSandboxContext>,
    ) -> ExecutorFileSystemFuture<'a, ()> {
        Box::pin(async move { unimplemented!("test filesystem only supports reads") })
    }

    fn copy<'a>(
        &'a self,
        _source_path: &'a PathUri,
        _destination_path: &'a PathUri,
        _copy_options: CopyOptions,
        _sandbox: Option<&'a FileSystemSandboxContext>,
    ) -> ExecutorFileSystemFuture<'a, ()> {
        Box::pin(async move { unimplemented!("test filesystem only supports reads") })
    }
}

#[tokio::test]
async fn packaged_defaults_have_lower_precedence_than_existing_config_layers() {
    let tmp = tempdir().expect("tempdir");
    let packaged_defaults_path =
        AbsolutePathBuf::resolve_path_against_base("packaged-defaults.toml", tmp.path());
    let system_config_path = tmp.path().join("system.toml");
    let user_config_path = tmp.path().join(CONFIG_TOML_FILE);

    std::fs::write(
        packaged_defaults_path.as_path(),
        r#"
model = "packaged-model"
model_provider = "packaged-provider"
model_context_window = 120000
"#,
    )
    .expect("write packaged defaults");
    std::fs::write(
        &system_config_path,
        r#"
model = "system-model"
model_provider = "system-provider"
"#,
    )
    .expect("write system config");
    std::fs::write(&user_config_path, r#"model = "user-model""#).expect("write user config");

    let mut overrides = LoaderOverrides::without_managed_config_for_tests();
    overrides.packaged_defaults_path = Some(packaged_defaults_path.clone());
    overrides.system_config_path = Some(system_config_path.clone());

    let stack = load_config_layers_state(
        &TestFileSystem,
        tmp.path(),
        /*cwd*/ None,
        &[(
            "model".to_string(),
            TomlValue::String("session-model".to_string()),
        )],
        overrides,
        &crate::NoopThreadConfigLoader,
    )
    .await
    .expect("load config layers");

    assert_eq!(
        stack
            .all_layers_low_to_high()
            .map(|layer| layer.name.clone())
            .collect::<Vec<_>>(),
        vec![
            ConfigLayerSource::PackagedDefaults {
                file: packaged_defaults_path,
            },
            ConfigLayerSource::System {
                file: AbsolutePathBuf::from_absolute_path(system_config_path)
                    .expect("absolute system config path"),
            },
            ConfigLayerSource::User {
                file: AbsolutePathBuf::from_absolute_path(user_config_path)
                    .expect("absolute user config path"),
                profile: None,
            },
            ConfigLayerSource::SessionFlags,
        ]
    );
    assert_eq!(
        stack.effective_config(),
        toml::toml! {
            model = "session-model"
            model_provider = "system-provider"
            model_context_window = 120000
        }
        .into()
    );
}

#[tokio::test]
async fn shipped_packaged_defaults_load_with_strict_config() {
    let tmp = tempdir().expect("tempdir");
    let packaged_defaults_path =
        AbsolutePathBuf::resolve_path_against_base("packaged-defaults.toml", tmp.path());
    std::fs::write(
        packaged_defaults_path.as_path(),
        include_str!("../../defaults.toml"),
    )
    .expect("write packaged defaults");
    let mut overrides = LoaderOverrides::without_managed_config_for_tests();
    overrides.packaged_defaults_path = Some(packaged_defaults_path);

    load_config_layers_state(
        &TestFileSystem,
        tmp.path(),
        /*cwd*/ None,
        &[],
        ConfigLoadOptions {
            loader_overrides: overrides,
            strict_config: true,
        },
        &crate::NoopThreadConfigLoader,
    )
    .await
    .expect("shipped defaults must be accepted by strict config loading");
}

#[tokio::test]
async fn missing_packaged_defaults_file_returns_an_error() {
    let tmp = tempdir().expect("tempdir");
    let packaged_defaults_path =
        AbsolutePathBuf::resolve_path_against_base("packaged-defaults.toml", tmp.path());
    let mut overrides = LoaderOverrides::without_managed_config_for_tests();
    overrides.packaged_defaults_path = Some(packaged_defaults_path.clone());

    let err = load_config_layers_state(
        &TestFileSystem,
        tmp.path(),
        /*cwd*/ None,
        &[],
        overrides,
        &crate::NoopThreadConfigLoader,
    )
    .await
    .expect_err("an explicitly configured packaged defaults file must exist");

    assert_eq!(err.kind(), io::ErrorKind::NotFound);
    assert_eq!(
        err.to_string(),
        format!(
            "packaged defaults config file {} not found",
            packaged_defaults_path.display()
        )
    );
}

#[tokio::test]
async fn profile_v2_rejects_matching_legacy_profile_in_base_user_config() {
    let tmp = tempdir().expect("tempdir");
    let selected_config = tmp.path().join("work.config.toml");

    std::fs::write(
        tmp.path().join(CONFIG_TOML_FILE),
        r#"
model = "gpt-main"

[profiles.work]
model = "gpt-work"
"#,
    )
    .expect("write default user config");
    std::fs::write(&selected_config, r#"model = "gpt-work-v2""#)
        .expect("write selected user config");

    let mut overrides = LoaderOverrides::without_managed_config_for_tests();
    overrides.user_config_path = Some(AbsolutePathBuf::resolve_path_against_base(
        "work.config.toml",
        tmp.path(),
    ));
    overrides.user_config_profile = Some("work".parse().expect("profile-v2 name"));

    let err = load_config_layers_state(
        &TestFileSystem,
        tmp.path(),
        /*cwd*/ None,
        &[],
        overrides,
        &crate::NoopThreadConfigLoader,
    )
    .await
    .expect_err("profile-v2 should reject a matching legacy profile in base user config");

    assert_eq!(
        err.kind(),
        io::ErrorKind::InvalidData,
        "a matching legacy profile should be a hard config error"
    );
    let message = err.to_string();
    assert!(
        message.contains("--profile `work` cannot be used"),
        "unexpected error message: {message}"
    );
    assert!(
        message.contains("config.toml"),
        "unexpected error message: {message}"
    );
    assert!(
        message.contains("[profiles.work]"),
        "unexpected error message: {message}"
    );
    assert!(
        message.contains("https://developers.openai.com/codex/config-advanced#profiles"),
        "unexpected error message: {message}"
    );
}

#[tokio::test]
async fn profile_v2_rejects_matching_legacy_profile_selector_in_base_user_config() {
    let tmp = tempdir().expect("tempdir");
    let selected_config = tmp.path().join("work.config.toml");

    std::fs::write(
        tmp.path().join(CONFIG_TOML_FILE),
        r#"
profile = "work"
model = "gpt-main"
"#,
    )
    .expect("write default user config");
    std::fs::write(&selected_config, r#"model = "gpt-work-v2""#)
        .expect("write selected user config");

    let mut overrides = LoaderOverrides::without_managed_config_for_tests();
    overrides.user_config_path = Some(AbsolutePathBuf::resolve_path_against_base(
        "work.config.toml",
        tmp.path(),
    ));
    overrides.user_config_profile = Some("work".parse().expect("profile-v2 name"));

    let err = load_config_layers_state(
        &TestFileSystem,
        tmp.path(),
        /*cwd*/ None,
        &[],
        overrides,
        &crate::NoopThreadConfigLoader,
    )
    .await
    .expect_err("profile-v2 should reject a matching legacy profile selector");

    assert_eq!(
        err.kind(),
        io::ErrorKind::InvalidData,
        "a matching legacy profile selector should be a hard config error"
    );
    let message = err.to_string();
    assert!(
        message.contains("--profile `work` cannot be used"),
        "unexpected error message: {message}"
    );
    assert!(
        message.contains("profile = \"work\""),
        "unexpected error message: {message}"
    );
    assert!(
        message.contains("work.config.toml"),
        "unexpected error message: {message}"
    );
}

#[tokio::test]
async fn profile_v2_allows_unrelated_legacy_profiles_in_base_user_config() {
    let tmp = tempdir().expect("tempdir");
    let selected_config = tmp.path().join("work.config.toml");

    std::fs::write(
        tmp.path().join(CONFIG_TOML_FILE),
        r#"
model = "gpt-main"

[profiles.dev]
model = "gpt-dev"
"#,
    )
    .expect("write default user config");
    std::fs::write(&selected_config, r#"model = "gpt-work-v2""#)
        .expect("write selected user config");

    let mut overrides = LoaderOverrides::without_managed_config_for_tests();
    overrides.user_config_path = Some(AbsolutePathBuf::resolve_path_against_base(
        "work.config.toml",
        tmp.path(),
    ));
    overrides.user_config_profile = Some("work".parse().expect("profile-v2 name"));

    load_config_layers_state(
        &TestFileSystem,
        tmp.path(),
        /*cwd*/ None,
        &[],
        overrides,
        &crate::NoopThreadConfigLoader,
    )
    .await
    .expect("profile-v2 should allow unrelated legacy profiles in base user config");
}

#[test]
fn local_layer_projection_preserves_override_blockers_and_cloud_position() {
    let tmp = tempdir().expect("tempdir");
    let base_dir = AbsolutePathBuf::from_absolute_path(tmp.path()).expect("absolute base");
    let layer = |source, contents| LocalTomlLayer {
        source,
        base_dir: base_dir.clone(),
        toml: toml::from_str(contents).expect("valid TOML"),
    };
    let layers = LocalConfigLayers {
        config: LocalTomlLayerStack {
            layers: vec![
                layer(
                    ConfigLayerSource::System {
                        file: base_dir.join("system.toml"),
                    },
                    r#"ignored=true
                    "literal.key"="literal"
                    array=[1,2]
                    [a]
                    b=1
                    c=2
                    "#,
                ),
                layer(
                    ConfigLayerSource::User {
                        file: base_dir.join(CONFIG_TOML_FILE),
                        profile: None,
                    },
                    "a=2\nignored=false\nonly_user=true",
                ),
                layer(ConfigLayerSource::SessionFlags, "[a]\nunrequested=true"),
            ],
            cloud_insertion_index: 1,
        },
        requirements: LocalTomlLayerStack {
            layers: Vec::<LocalTomlLayer<RequirementSource>>::new(),
            cloud_insertion_index: 0,
        },
    };

    let only_user = layers.clone().project(&[vec!["only_user".into()]], &[]);
    assert_eq!(only_user.config.layers.len(), 1);
    assert_eq!(only_user.config.cloud_insertion_index, 0);

    let projected = layers.project(
        &[
            vec!["a".into(), "b".into()],
            vec!["array".into(), "unused".into()],
            vec!["literal.key".into()],
        ],
        &[],
    );

    assert_eq!(
        projected.config,
        LocalTomlLayerStack {
            layers: vec![
                layer(
                    ConfigLayerSource::System {
                        file: base_dir.join("system.toml"),
                    },
                    r#""literal.key"="literal"
                    array=[1,2]
                    [a]
                    b=1"#,
                ),
                layer(
                    ConfigLayerSource::User {
                        file: base_dir.join(CONFIG_TOML_FILE),
                        profile: None,
                    },
                    "a=2",
                ),
                layer(ConfigLayerSource::SessionFlags, "[a]"),
            ],
            cloud_insertion_index: 1,
        }
    );

    let mut merged = TomlValue::Table(toml::map::Map::new());
    for layer in projected.config.layers {
        merge_toml_values(&mut merged, &layer.toml);
    }
    assert_eq!(
        merged.get("a"),
        Some(&TomlValue::Table(toml::map::Map::new()))
    );
}

#[tokio::test]
async fn local_layers_keep_raw_paths_and_order() {
    let tmp = tempdir().expect("tempdir");
    let codex_home = tmp.path().join("codex-home");
    let project = tmp.path().join("project");
    let dot_codex = project.join(".jtwingman");
    let system_dir = tmp.path().join("system");
    let requirements_dir = tmp.path().join("requirements");
    for dir in [&codex_home, &dot_codex, &system_dir, &requirements_dir] {
        std::fs::create_dir_all(dir).expect("create fixture directory");
    }
    std::fs::write(project.join(".project-root"), "").expect("write project marker");

    let project_key = project_trust_key(&project);
    let project_key = TomlValue::String(project_key).to_string();
    let user_config = |trust_level| {
        format!(
            "project_root_markers=[\".project-root\"]\nmodel_instructions_file=\"./user.md\"\n[projects.{project_key}]\ntrust_level=\"{trust_level}\""
        )
    };
    let user_file = codex_home.join(CONFIG_TOML_FILE);
    std::fs::write(
        &user_file,
        format!(
            "{}\n[features.network_proxy]\nenabled=true\ncredential_broker=true\n",
            user_config("trusted")
        ),
    )
    .expect("write user config");
    let system_file = system_dir.join(CONFIG_TOML_FILE);
    std::fs::write(&system_file, "model_instructions_file = \"./system.md\"")
        .expect("write system config");
    std::fs::write(
        dot_codex.join(CONFIG_TOML_FILE),
        "model_instructions_file = \"./project.md\"\nopenai_base_url = \"https://ignored\"",
    )
    .expect("write project config");
    let requirements_file = requirements_dir.join("requirements.toml");
    std::fs::write(
        &requirements_file,
        "allowed_sandbox_modes = [\"future-mode\"]\nlog_dir = \"./logs\"",
    )
    .expect("write system requirements");

    let mut overrides =
        LoaderOverrides::with_system_requirements_path_for_tests(requirements_file.clone());
    overrides.system_config_path = Some(system_file.clone());
    let cwd = AbsolutePathBuf::from_absolute_path(&project).expect("absolute cwd");
    let layers = local::load_local_config_layers_with_overrides(
        &TestFileSystem,
        &codex_home,
        &cwd,
        &overrides,
    )
    .await
    .expect("load local layers");

    assert_eq!(
        layers
            .config
            .layers
            .iter()
            .map(|layer| layer.base_dir.to_path_buf())
            .collect::<Vec<_>>(),
        vec![system_dir.clone(), codex_home.clone(), dot_codex.clone()]
    );
    assert_eq!(layers.config.cloud_insertion_index, 1);
    assert_eq!(layers.requirements.cloud_insertion_index, 1);
    assert_eq!(
        (
            layers.config.layers[2].toml.clone(),
            layers
                .requirements
                .layers
                .iter()
                .map(|layer| (layer.base_dir.to_path_buf(), layer.toml.clone()))
                .collect::<Vec<_>>(),
        ),
        (
            toml::from_str("model_instructions_file = \"./project.md\"").expect("project TOML"),
            vec![(
                requirements_dir.clone(),
                toml::from_str("allowed_sandbox_modes = [\"future-mode\"]\nlog_dir = \"./logs\"")
                    .expect("requirements TOML"),
            )],
        )
    );

    std::fs::write(&user_file, user_config("untrusted")).expect("write user config");
    let layers = local::load_local_config_layers_with_overrides(
        &TestFileSystem,
        &codex_home,
        &cwd,
        &overrides,
    )
    .await
    .expect("load local layers");
    assert_eq!(
        layers
            .config
            .layers
            .iter()
            .filter(|layer| matches!(layer.source, ConfigLayerSource::Project { .. }))
            .count(),
        0
    );
}

struct ProjectDiscoveryFixture {
    _temp: tempfile::TempDir,
    home: std::path::PathBuf,
    repo: AbsolutePathBuf,
    project: AbsolutePathBuf,
    cwd: AbsolutePathBuf,
    system: std::path::PathBuf,
    overrides: LoaderOverrides,
}

impl ProjectDiscoveryFixture {
    fn new() -> anyhow::Result<Self> {
        let temp = tempdir()?;
        let home = temp.path().join("home");
        let repo = AbsolutePathBuf::from_absolute_path(temp.path().join("repo"))?;
        let project = repo.join("project");
        let cwd = project.join("child");
        std::fs::create_dir_all(&home)?;
        std::fs::create_dir_all(repo.join(".git"))?;
        std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n")?;
        for (dir, model) in [(&repo, "ancestor"), (&project, "project"), (&cwd, "child")] {
            std::fs::create_dir_all(dir.join(".jtwingman"))?;
            std::fs::write(
                dir.join(".jtwingman/config.toml"),
                format!("model = \"{model}\"\n"),
            )?;
        }
        let system = temp.path().join("system.toml");
        let mut overrides = LoaderOverrides::without_managed_config_for_tests();
        overrides.system_config_path = Some(system.clone());
        let fixture = Self {
            _temp: temp,
            home,
            repo,
            project,
            cwd,
            system,
            overrides,
        };
        std::fs::write(
            fixture.home.join(CONFIG_TOML_FILE),
            fixture.trust("trusted"),
        )?;
        Ok(fixture)
    }

    fn trust(&self, level: &str) -> String {
        let key = TomlValue::String(project_trust_key(self.repo.as_path()));
        format!("[projects.{key}]\ntrust_level = \"{level}\"\n")
    }

    async fn load(&self) -> anyhow::Result<(ConfigLayerStack, LocalConfigLayers)> {
        let canonical = load_config_layers_state(
            &TestFileSystem,
            &self.home,
            Some(self.cwd.clone()),
            &[
                (
                    "project_root_markers".into(),
                    TomlValue::try_from([".git"])?,
                ),
                ("model".into(), TomlValue::String("session".into())),
            ],
            self.overrides.clone(),
            &crate::NoopThreadConfigLoader,
        )
        .await?;
        let local = local::load_local_config_layers_with_overrides(
            &TestFileSystem,
            &self.home,
            &self.cwd,
            &self.overrides,
        )
        .await?;
        Ok((canonical, local))
    }
}

fn assert_project_discovery(
    canonical: &ConfigLayerStack,
    local: &LocalConfigLayers,
    expected_dirs: &[&AbsolutePathBuf],
    markers: &[&str],
) -> anyhow::Result<()> {
    let project_dirs = |sources: Vec<&ConfigLayerSource>| {
        sources
            .into_iter()
            .filter_map(|source| match source {
                ConfigLayerSource::Project { dot_codex_folder } => Some(dot_codex_folder.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let expected_dirs = expected_dirs
        .iter()
        .map(|dir| dir.join(".jtwingman"))
        .collect::<Vec<_>>();
    assert_eq!(
        (
            project_dirs(
                canonical
                    .layers_low_to_high()
                    .map(|layer| &layer.name)
                    .collect()
            ),
            project_dirs(
                local
                    .config
                    .layers
                    .iter()
                    .map(|layer| &layer.source)
                    .collect()
            ),
        ),
        (expected_dirs.clone(), expected_dirs)
    );
    let effective = canonical.effective_config();
    let mut local_effective = TomlValue::Table(toml::map::Map::new());
    for layer in &local.config.layers {
        merge_toml_values(&mut local_effective, &layer.toml);
    }
    let expected_markers = TomlValue::try_from(markers)?;
    assert_eq!(
        (
            effective.get("project_root_markers"),
            local_effective.get("project_root_markers"),
        ),
        (Some(&expected_markers), Some(&expected_markers))
    );
    Ok(())
}

#[tokio::test]
async fn official_codex_settings_are_not_loaded_as_jt_project_settings() -> anyhow::Result<()> {
    let fixture = ProjectDiscoveryFixture::new()?;
    std::fs::create_dir_all(fixture.repo.join(".codex"))?;
    std::fs::write(fixture.repo.join(".codex/config.toml"), "invalid = [")?;
    std::fs::write(&fixture.system, "project_root_markers = ['.git']")?;
    let (canonical, local) = fixture.load().await?;
    assert_project_discovery(
        &canonical,
        &local,
        &[&fixture.repo, &fixture.project, &fixture.cwd],
        &[".git"],
    )
}

#[tokio::test]
async fn project_discovery_ignores_incomplete_nested_git_directory() -> anyhow::Result<()> {
    let fixture = ProjectDiscoveryFixture::new()?;
    std::fs::create_dir(fixture.cwd.join(".git"))?;
    std::fs::write(&fixture.system, "project_root_markers = [\".git\"]\n")?;

    let (canonical, local) = fixture.load().await?;
    assert_project_discovery(
        &canonical,
        &local,
        &[&fixture.repo, &fixture.project, &fixture.cwd],
        &[".git"],
    )?;

    std::fs::write(
        fixture.home.join(CONFIG_TOML_FILE),
        fixture.trust("untrusted"),
    )?;
    let (canonical, local) = fixture.load().await?;
    assert_project_discovery(&canonical, &local, &[], &[".git"])?;
    let trust_key = project_trust_key(fixture.repo.as_path());
    assert!(
        canonical
            .all_layers_low_to_high()
            .filter(|layer| matches!(layer.name, ConfigLayerSource::Project { .. }))
            .all(|layer| layer.disabled_reason.as_deref().is_some_and(
                |reason| reason.starts_with(&format!("{trust_key} is marked as untrusted"))
            ))
    );
    Ok(())
}
