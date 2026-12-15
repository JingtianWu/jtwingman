# codex-exec-server

This crate provides the retained local executor services used by JT's image
viewing, configured integrations, normal turns and internal memory workers.

Its public interfaces include:

- `EnvironmentManager` and `Environment` for the local execution environment.
- `ExecBackend` and `ExecProcess` for process execution and output.
- `ExecutorFileSystem`, `LocalFileSystem` and `LOCAL_FS` for filesystem access.
- Capability-root discovery for configured skills and integrations.
- `HttpClient` and `RouteAwareHttpClient` for retained HTTP operations.
- `run_fs_helper_main` and `run_arg0_exec_helper_main` for packaged helper dispatch.

Filesystem and process implementations preserve sandbox and network-policy
coordination. The standalone app-server owns backend startup and helper dispatch.
Shared request, response and event types remain in `codex-exec-server-protocol`.
