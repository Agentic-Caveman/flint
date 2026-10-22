# Mixed-language host integration

A project may activate Rust and TypeScript concurrently. File-based overview,
lookup, references, and rename preparation choose the language from the file.
An unqualified `ProjectSymbols::find` remains ambiguous when more than one
language is selected; it returns `LanguageNotSelected` rather than guessing.

A host that has selected a language can call:

```rust,ignore
project.symbols().find_in_language(language, request, cancellation).await
```

The selected language must already be active. A query naming a file with a
conflicting language is refused. Results retain the usual server identity,
evidence, pagination, output bounds, and cancellation behavior. This method
neither installs components nor activates an unselected language, and does not
change the four MCP tool schemas. A mixed-project tool adapter must explicitly
select a language for project-wide searches; it must not label text search as
semantic references or silently substitute another server.

## Process ownership

`SymbolSessionProvider::process_supervisor()` supplies the supervisor used by
activation. The default retains standalone `RuntimeSymbolProcessSupervisor`
behavior. Embedding harnesses must override this method with their own
`SymbolProcessSupervisor` implementation bound to the authorized session and
workspace. A host refusal is not retried through the standalone supervisor.
Providing a session configuration is not itself authorization to spawn.

This seam does not by itself implement Code Dweller's adapter, install consent,
project tool availability, rename review, or idle shutdown. Those belong to the
integrating host, using its existing authorization and lifecycle machinery.

## Focused acceptance

With the verified Rust/TypeScript component state already installed:

```sh
FLINT_RUN_MIXED_SYMBOLS=1 FLINT_TEST_SYMBOL_STATE=<absolute-state-directory> cargo +1.85.0 test -p flint-cli --all-features --test symbol_mixed_project --locked --offline -- --ignored --nocapture --test-threads=1
```

The fixture creates a fresh project with frontend `src/main.ts` and Rust
`src-tauri/src/lib.rs`, then activates both servers. It verifies file/workspace
lookup, references, rename-plan isolation, conflicting routing refusal, and
unchanged Tauri-like command strings. No downloads occur. Its runtime has a
90-second ceiling. This is host API acceptance, not proof of Code Dweller's
Tauri UI/agent transport, native Linux execution, or cross-language rename.

Fast contracts:

```sh
cargo +1.85.0 test -p flint-runtime --all-features --locked --offline --lib mixed_language_routing_tests
cargo +1.85.0 test -p flint-testkit --test symbol_runtime_contract --locked --offline
```
