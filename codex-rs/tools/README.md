# codex-tools

`codex-tools` is the shared support crate for building, adapting, and executing
model-visible tools outside `codex-core`.

Today this crate owns the host-facing tool models and helpers that no longer
need to live in `core/src/tools/spec.rs` or `core/src/client_common.rs`:

- aggregate host models such as `ToolSpec`, `ConfiguredToolSpec`,
  `LoadableToolSpec`, `ResponsesApiNamespace`, and
  `ResponsesApiNamespaceTool`
- host discovery models used while assembling tool sets, including
  discoverable-tool models
- host adapters such as schema sanitization, MCP/dynamic conversion, code-mode
  augmentation, and image-detail normalization
- shared executable-tool contracts such as `ToolExecutor`, `ToolCall`, and
  `ToolOutput`

## Crate conventions

This crate should start with stricter structure than `core/src/tools` so it
stays easy to grow:

- `src/lib.rs` should remain exports-only.
- Business logic should live in named module files such as `foo.rs`.
- Unit tests for `foo.rs` should live in a sibling `foo_tests.rs`.
- The implementation file should wire tests with:

```rust
#[cfg(test)]
#[path = "foo_tests.rs"]
mod tests;
```

If this crate starts accumulating code that needs runtime state from
`codex-core`, that is a sign to revisit the extraction boundary before adding
more here.
