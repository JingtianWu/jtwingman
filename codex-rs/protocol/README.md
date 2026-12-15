# codex-protocol

This crate defines shared execution, conversation, event and persisted-record types used by the JT backend. App-server wire APIs and the separate external Codex client definitions live in `codex-app-server-protocol`.

This crate should have minimal dependencies.

Ideally, we should avoid "material business logic" in this crate, as we can always introduce `Ext`-style traits to add functionality to types in other crates.
