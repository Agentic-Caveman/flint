# Flint Symbol Intelligence - Standalone v1 Specification

**Status:** Normative local specification; ready for an implementation plan after the
component matrix is accepted.

**Scope:** The optional, first-class semantic-symbol capability of standalone Flint.

**Initial backend:** LSP 3.17-compatible JSON-RPC over stdio.

**Initial languages:** JavaScript/TypeScript, Python, Rust, and Go.

**Initial standalone targets:** Windows x86_64, Linux glibc x86_64, and Linux glibc
aarch64. macOS is deferred.

**Provenance:** Independently adapted from the approved upstream Symbol Intelligence
design at Git revision `b2e8636` on 2026-08-12. That revision is historical provenance
only. This document is self-contained and neither implementation nor conformance may
require the upstream repository, its paths, its services, or an application built from it.

**Related local documents:** `FLINT_STANDALONE.md` remains the broad standalone Flint
contract. `flint-symbol-intelligence-v1-component-matrix.md` is the normative, pinned
v1 component and supply-chain matrix. This document owns the detailed Symbol
Intelligence requirements. A general Flint invariant remains in force unless this
document explicitly refines it for Symbol Intelligence.

The terms **must**, **must not**, **required**, and **prohibited** are normative.

---

## 1. Product definition

Flint Symbol Intelligence supplies semantic, language-server-backed navigation and
refactoring to an agent or host. It answers whether a declaration, a use, or an edit
refers to the same program entity. It is not text search decorated as semantic search.

The v1 model tool set is deliberately small:

- `get_symbols_overview`
- `find_symbol`
- `find_references`
- `rename_symbol`

The capability is disabled by default and is enabled explicitly for a trusted canonical
project and an explicit set of supported languages. When disabled it must not detect
languages outside an explicit settings request, download a component, launch a server,
start indexing, or expose a model-visible symbol tool. Ordinary Flint command execution
must have the same behavior whether symbols are compiled in, disabled, or omitted.

When enabled, symbol operations belong to the same Flint project session as command
execution. They use the same canonical project identity, policy, capability model,
process ownership, cancellation ownership, mutation epoch, event sequencing, and
evidence namespace. This is the meaning of first-class: not merely a separate process
started by a client.

The initial servers are:

| Language key | Project files | Managed server and dependencies |
|---|---|---|
| `typescript` | JavaScript, JSX, TypeScript, TSX | `typescript-language-server`, a managed Node runtime, and a managed TypeScript engine |
| `python` | Python | official Microsoft Pyright and a managed Node runtime |
| `rust` | Rust | `rust-analyzer`; explicit Flint-resolved Cargo/Rust toolchain children when needed |
| `go` | Go | `gopls`; an explicit Flint-resolved Go toolchain child |

JavaScript and TypeScript share the `typescript` language key and one language session.
Pyright, rather than BasedPyright, is the required Python server.

Serena is an agent-workflow inspiration only: hierarchical name paths, scoped symbol
search, body inclusion, and symbol-oriented navigation are useful concepts. Flint does
not depend on, embed, or promise wire-schema compatibility with Serena.

### 1.1 Goals

1. Give an agent reliable semantic navigation in the four v1 languages.
2. Expose symbol tools only for an enabled, ready, trusted project.
3. Produce bounded, deterministic, typed, evidence-backed results.
4. Batch read-only queries and cache valid semantic responses safely.
5. Prepare full server rename edits and commit them atomically through a governed host
   mutation broker.
6. Pin, verify, and attribute every managed executable and private runtime.
7. Make standalone Flint usable through Rust, CLI, protocol, and MCP surfaces without
   requiring an embedding product.

### 1.2 Non-goals

V1 does not reimplement a language server; discover servers from `PATH`; use a project
or editor-installed server; accept arbitrary user-configured servers; expose raw LSP to a
model; use TCP LSP transport; keep unsaved editor buffers; provide diagnostics,
completion, hover, signatures, formatting, code actions, implementations, declaration,
or symbol-relative editing tools; support remote servers; or support Java, C#, C/C++, or
additional languages.

The internal client may implement LSP methods necessary to operate a server, but that
does not make those methods model tools. Text search may be offered by ordinary Flint
facilities as an explicitly different operation; it must never be returned, labelled,
or cached as a symbol result.

---

## 2. Non-negotiable invariants

1. **Disabled means absent.** Disabled projects have no model schema, install request,
   server resolution, process, or background indexing. Execution-time guards reject a
   forged symbol call.
2. **Semantic means semantic.** A successful result derives from an LSP semantic response
   or deterministic normalization of one.
3. **Exact server identity.** Every launch records exact component version, immutable
   artifact source, verified artifact and entrypoint digests, target, catalog version,
   adapter version, and provenance. Identity drift blocks launch.
4. **One canonical project boundary.** Tool inputs, server locations, reads, and edits
   resolve under the canonical project root unless a server-originated external location
   is explicitly marked external and is used read-only. External locations are never
   rename targets.
5. **Host-applied mutation.** The symbol engine only prepares a workspace edit plan. A
   host policy and mutation broker authorize and apply it.
6. **All-or-nothing rename.** An accepted rename commits all approved edits or none.
   Unsupported resource operations, stale bases, overlaps, bad decoding, and out-of-root
   paths fail before mutation.
7. **Bounded work.** Detection, requests, result pages, extraction, caches, queues,
   frames, logs, restarts, and shutdown all have stated limits.
8. **Honest capability reporting.** A result reports server capability gaps, project
   toolchain gaps, truncation, partial detection, cache state, and evidence gaps.
9. **Typed errors.** Hosts and model harnesses route from stable error codes and steer
   kinds, never by parsing prose.
10. **No host dependency.** Host-neutral symbol code imports no product framework,
    frontend type, host store, host event name, host path, installer service, or UI
    handle.

---

## 3. Architecture and ownership

### 3.1 Required crate graph

The current foundation workspace does not yet contain `flint-symbols` or
`flint-protocol`. This is the required later graph, not a claim that those crates already
exist:

```text
flint-core
  |\
  | \--> flint-symbols
  |          ^
  \--> flint-runtime -- optional `symbols` feature dependency
              \
flint-symbols + flint-runtime --> flint-protocol --> flint-cli / flint-mcp / clients

embedding hosts --> public Flint APIs only
```

The arrows are deliberately acyclic.

- `flint-symbols` owns public normalized symbol types, name paths, errors, catalog types,
  detection, LSP framing/client/session logic, adapters, caches, symbol evidence, and
  rename preparation.
- `flint-symbols` defines its own narrow symbol host traits. It must not depend on
  `flint-runtime`, `flint-protocol`, `flint-cli`, an MCP implementation, or any host.
  It may use host-neutral primitives from `flint-core` when that does not add runtime
  I/O or policy ownership to `flint-core`.
- `flint-runtime` owns general policy, capability, process, filesystem, mutation,
  cancellation, event, and evidence implementations. Its optional `symbols` feature
  depends on and adapts to `flint-symbols`; no edge is allowed in the reverse direction.
- `flint-protocol` serializes public types from `flint-runtime` and `flint-symbols`.
  Neither runtime crate depends on it.
- `flint-cli` and a future `flint-mcp` consume public APIs. `flint-testkit` may depend on
  production crates it tests; production crates never depend on it.

An embedding application may be a rich reference host, but it consumes only versioned
public contracts. It may add UI, settings presentation, progress display, its own task
timeline, and a policy adapter; it must not fork the LSP client, server manager, cache,
normalizer, or rename engine.

### 3.2 Runtime-owned project session

```text
FlintRuntime
  `- ProjectSession (one canonical workspace)
       |- CommandExecutionPlane
       |- SymbolIntelligencePlane (optional)
       |    |- ProjectSymbolState
       |    `- LanguageSession[typescript | python | rust | go]
       `- SharedGovernance
            |- project identity and trust
            |- policy and approvals
            |- capability resolver
            |- process supervisor
            |- filesystem / mutation broker
            |- evidence and event sinks
            |- cancellation owner
            `- mutation epoch
```

There is at most one language server process per `{canonical project identity, language
key}` in v1. A host may choose lazy startup; it does not create a second manager or cache.
The LSP root is the canonical project root. Detected nested workspace folders can be
provided where an adapter supports them but do not make a second authority boundary.

### 3.3 Host interfaces

`flint-symbols` receives narrow interfaces, conceptually:

```rust
trait SymbolCapabilityResolver { async fn resolve_server(/* exact request */) -> Result</* exact verified component */, SymbolHostError>; }
trait SymbolProcessSupervisor { async fn spawn_language_server(/* fixed executable, args, env, cwd */) -> Result</* owned process */, SymbolHostError>; }
trait SymbolWorkspaceReader { async fn read_versioned(/* canonical project path */) -> Result</* bytes, encoding, identity */, SymbolHostError>; }
trait SymbolWorkspaceMutator { async fn authorize_and_commit(/* validated WorkspaceEditPlan */) -> Result</* commit identities */, SymbolHostError>; }
trait SymbolWorkspaceMutationSource { fn subscribe(/* project */) -> WorkspaceMutationEventStream; }
trait SymbolEvidenceSink { async fn append(/* SymbolOperationEvidence */) -> Result<(), SymbolHostError>; }
trait SymbolEventSink { async fn emit(/* SymbolRuntimeEvent */) -> Result<(), SymbolHostError>; }
```

The actual public types must be written before implementation, but the boundaries above
are fixed: no unbounded application handle and no direct file mutation from
`flint-symbols`.

The foundation currently exposes a compact, host-neutral
`flint_runtime::WorkspaceMutationEvent` with project root, epoch, operation ID, paths,
and coverage. The later symbol milestone must evolve that public contract compatibly, or
introduce a versioned successor with an explicit adapter. The required symbol-facing
event contains canonical project identity, monotonically increasing epoch, source
operation ID and source class, project-relative paths, mutation kinds (`created`,
`modified`, `removed`, `renamed`, or `coverage_lost`), before/after file identities when
observable, optional transaction identity, and coverage/completeness state. The symbol
engine must not learn whether the source was a Flint command, a filesystem watcher, a
CLI action, an editor, or an embedding host.

---

## 4. Activation, trust, and detection

A trusted project may make a non-authoritative request in `flint.toml`:

```toml
[symbols]
schemaVersion = 1
enabled = true
languages = ["typescript", "python"]
```

The request never grants installation, execution, network, read, mutation, or approval
authority. Missing or disabled configuration means disabled. Unknown language keys are
preserved for forward compatibility but ignored by the current runtime. `flint.lock`
eventually records symbol schema versions and exact selected component identities.

Detection is advisory and has no activation side effect. Strong markers and extensions
are:

| Language | Strong markers | Extensions |
|---|---|---|
| TypeScript/JavaScript | `tsconfig.json`, `jsconfig.json`, `package.json` | `.ts`, `.tsx`, `.js`, `.jsx`, `.mts`, `.cts`, `.mjs`, `.cjs` |
| Python | `pyproject.toml`, `pyrightconfig.json`, `requirements*.txt`, `setup.py` | `.py`, `.pyi` |
| Rust | `Cargo.toml` | `.rs` |
| Go | `go.mod`, `go.work` | `.go` |

Strong markers outrank extension counts. The detector ignores dependency, generated,
build, cache, VCS, and Flint-control directories; traverses at most 20,000 directory
entries; reads at most 256 KiB of marker files in total; never reads source bodies just
to detect a language; and reports `complete: false` with an explicit coverage reason on
a limit. Multiple languages may be selected per project.

---

## 5. Catalog, installation, and component identity

`flint-symbols` owns a versioned catalog schema and verifier. Each Flint distribution
ships a compiled or signed default catalog under its own trust root. A host may supply a
separate signed catalog only when Flint policy explicitly trusts that signing identity.
A remote mutable manifest never selects a version.

Every production catalog entry contains at least:

| Field | Requirement |
|---|---|
| `schemaVersion` | positive catalog-schema integer |
| `componentId` and `language` | allowlisted stable values |
| `serverVersion`, `adapterVersion`, `protocolProfile` | exact versioned values, never ranges or channels |
| `target` | exact OS/architecture key |
| `artifactSource` | catalog-trusted immutable provider descriptor |
| `manifestSha256` | lowercase 32-byte hexadecimal digest |
| `entrypoint` and `argv` | safe component-relative path and fixed stdio arguments |
| `runtimeComponent` | exact identity when a private runtime is required |
| `license` and `sourceUrl` | reviewed SPDX expression and canonical upstream source |

The catalog rejects symbolic version labels, wildcard/range versions, unknown component
dependencies, unsafe relative paths, missing hashes, unreviewed licenses, or untrusted
provider origins. The exact v1 component identities, target artifacts, licenses,
verification rules, and offline behavior are in the local component matrix. That matrix
is part of this contract, not optional research.

An installer provider may satisfy a catalog entry from a catalog-trusted immutable HTTPS
object, a verified local/offline bundle containing identical manifest bytes, or another
content-addressed provider allowed by Flint policy. It must verify the catalog-pinned
manifest before trusting any file and verify every unpacked file and entrypoint against
the manifest. It must never resolve a server, Node, Cargo, Rust, or Go executable from
ambient `PATH` or a workspace installation.

Install state lives under platform-standard Flint data locations (or the selected
portable root), for example:

```text
<flint-data>/symbols/
  node-runtime/<version>/<target>/
  typescript-language-server/<version>/<target>/
  typescript/<version>/<target>/
  pyright/<version>/<target>/
  rust-analyzer/<version>/<target>/
  gopls/<version>/<target>/
```

Each installed marker records the component/version/target, catalog and manifest digest,
every installed file digest, entrypoint digest, install timestamp, and installer version.
Repair reinstalls the same pin into a clean component directory. Upgrade occurs only on
a newly tested catalog update and does not replace a running binary. Failed upgrades
preserve or restore the prior verified component. Shared Node remains installed while
any component needs it; uninstall is explicit and blocked while in use.

Every install surface and CLI metadata exposes project, upstream author, source,
version, license, disk estimate, and notices. License files and required third-party
notices are installed with the component.

---

## 6. Language adapter requirements

Every adapter declares language key, file extensions, markers, exact component
dependencies, fixed entrypoint and arguments, initialization options, client
capabilities, workspace-folder behavior, explicit project-toolchain children, request
support, normalization behavior, evidence gaps, filters, bounds, environment allowlist,
and shutdown behavior. Adapters do not install components, request authority, mutate
files, or emit product UI events.

### 6.1 TypeScript and JavaScript

The adapter launches the managed Node binary with the managed
`typescript-language-server` entrypoint and `--stdio`. It sends an absolute managed
`initializationOptions.tsserver.path` pointing at the managed TypeScript
`lib/tsserver.js`, and verifies the server's `$/typescriptVersion` notification reports
that identity. It must not fall back to workspace TypeScript, a global package, or a
Node module resolved from the project. It disables automatic type acquisition and
telemetry, filters generated declaration output and dependency trees by default, and
supports the extensions in Section 4.

### 6.2 Python

The adapter launches the managed Node binary with the managed Pyright
`langserver.index.js` and `--stdio`. It honors `pyrightconfig.json` and `[tool.pyright]`
as semantic project input, but uses no project package as the server executable. It
disables telemetry and automatic update behavior. A project interpreter or virtual
environment is semantic input only; missing or unresolved environments produce
degradation/incompleteness rather than fabricated completeness. Site-package and venv
locations outside the project are external read-only results.

### 6.3 Rust

The adapter launches the pinned `rust-analyzer` artifact directly; it never uses
rustup's component, an editor extension, or `PATH`. Required Cargo/Rust capabilities
are exact Flint-resolved child capabilities exposed only by managed shims. Build-script
and proc-macro behavior are governed by Flint containment/opaque-capability policy, and
their gaps appear in evidence. Update checks are disabled. Symbol Intelligence must
never run `cargo fmt`.

### 6.4 Go

The adapter launches the pinned `gopls` component directly and exposes only the pinned
managed Go child capability through a controlled shim. It never invokes `go install` to
obtain or update `gopls`, never finds it on `PATH`, disables telemetry/update behavior,
and records active build tags, GOOS, and GOARCH because results may be configuration
specific.

---

## 7. LSP lifecycle and transport

Each language session has exactly one state:

```text
disabled -> component_missing -> installing -> starting -> initializing -> indexing
                                                       -> ready | degraded | crashed
ready | degraded | crashed -> stopping -> stopped
```

Transitions emit versioned events with project identity, language, generation, reason,
and monotonic project sequence.

Startup verifies activation and canonical identity; resolves installed server and child
capabilities by digest; creates a sanitized environment and controlled child `PATH`;
spawns through the owned Flint process supervisor; frames stdout and captures bounded
stderr; performs `initialize`/capability validation/`initialized`; lazily opens required
documents; mints a server generation; and reaches `ready` or `degraded`.

On disable, project close, component upgrade, fatal protocol failure, or runtime exit,
Flint cancels operations, sends `shutdown`, waits at most five seconds, sends `exit`,
waits at most two more seconds, terminates and reaps the owned process tree, and records
`cleanup_incomplete` if necessary. Unexpected exit permits two automatic restarts in a
rolling 60-second window with one- then five-second backoff. A third failure becomes
`crashed` and needs explicit retry, repair, or project reopen. Automatic restart never
repeats a rename mutation.

Default limits are 10 seconds spawn, 30 seconds initialize/document symbols/prepare
rename, 45 seconds workspace search, 60 seconds references/rename, seven seconds total
graceful shutdown, eight in-flight reads per session, 64 queued requests per language,
and one prepare/commit rename per project. Reads completed against an earlier mutation
epoch are marked stale and are not cached.

V1 uses JSON-RPC 2.0 with LSP `Content-Length` framing on stdio only. It prohibits
newline-delimited JSON, shell wrappers, TCP listeners, inherited stdin, and stdout/stderr
mixing. Header blocks are at most 8 KiB, bodies at most 32 MiB, JSON nesting at most
128. Invalid/duplicate length, non-UTF-8 JSON, or an oversized frame is a fatal
`symbol_protocol_violation`: active work is cancelled, the session stops, and evidence
records the event. Readers handle fragmented headers/bodies and multiple frames per
read.

Every outbound request carries Flint operation ID, JSON-RPC ID, project, language,
generation, mutation epoch, and optional tool correlation. Unknown, cancelled,
prior-generation, or already-completed responses are diagnosed and ignored. Cancellation
removes queued requests, sends `$/cancelRequest` for in-flight requests, completes the
operation as cancelled, and does not kill a healthy shared server solely because one
request ignored cancellation.

The client advertises only implemented capabilities: hierarchical document symbols,
location links, prepare rename, versioned changes, negotiated UTF-8/UTF-16 positions,
bounded progress, and adapter-supported workspace folders. It services
`workspace/configuration`, `workspace/workspaceFolders`, bounded
`window/workDoneProgress/create`, and allowlisted dynamic registration. It rejects
`workspace/applyEdit`, non-interactive message requests, unallowlisted registrations,
and unknown server requests without granting authority.

The filesystem is authoritative. Documents are opened lazily using exact versioned
content; brokered mutations and watcher events advance the epoch and yield `didChange`
or close/open synchronization per adapter. Undecodable files return typed errors. The
client tracks encoding and line-ending conversions for positions and edits.

---

## 8. Normalized model and model tools

Every public symbol has an opaque `symbolId`, name, hierarchical `namePath`, stable
string kind, language, project-relative path, range, selection range, optional
container/children/body, and `external` flag. Model-facing line/column values are
one-based Unicode scalar positions. LSP encodings are converted using exact versioned
content.

`symbolId` binds the symbol schema, canonical project, language, server component/version,
generation, mutation epoch, URI, selection range, kind, and normalized name path. It is
opaque and expires after project change, relevant mutation, or restart; clients must not
parse or manufacture it.

Name paths use `/`: a final `handle` matches a final segment; `Service/handle` matches
that suffix; `/module/Service/handle` is document-tree absolute; overloaded ambiguous
siblings gain deterministic zero-based `[n]` only when needed. Exact matching is the
default. Substring matching is allowed only for the final segment when requested.

Stable kinds are:

```text
file module namespace package class method property field constructor enum interface
function variable constant string number boolean array object key null enum_member
struct event operator type_parameter unknown
```

Unknown future LSP kinds normalize to `unknown` and retain their numeric source kind in
evidence only. Server-returned external locations are read-only, marked external, and
never rename targets.

All read tools batch queries; each query receives an independent result. Top status is
`success`, `partial`, or `failed`. Every result includes evidence ID, server identity,
cache state, completeness, and optional opaque cursor.

| Tool | LSP basis | Required limits |
|---|---|---|
| `get_symbols_overview` | `textDocument/documentSymbol` | 1-64 queries; depth 0-4; limit 1-200, default 100 |
| `find_symbol` | `workspace/symbol` plus document trees | 1-64 queries; depth 0-4; limit 1-200, default 50; optional body capped at 32 KiB |
| `find_references` | `textDocument/references` | 1-32 queries; context 0-10, default 2; limit 1-500, default 100 |
| `rename_symbol` | `prepareRename` then `rename` | exactly one target; name 1-512 Unicode scalars; no mutation batch |

References accept a preferred exact `symbolId`, or uniquely resolvable `{path,
namePath}`, or `{path, line, column}`. Results are grouped with a containing symbol where
available. `scopePath` post-filters inside a project subtree. Overview normalizes flat
server results into the best hierarchy available and marks an inferred hierarchy in
evidence.

Model-facing output is at most 256 KiB. Before the hard cap, shaping removes excess
context, then excess body content, then middle result pages. It never silently drops
counts, completeness, cursor, server identity, evidence ID, or error state. Results sort
by project-relative path, start line, start column, normalized name path, kind, then ID.

Cursors bind cursor schema, normalized query hash, project, language, generation, epoch,
result identity, offset, and expiration. Mutation, restart, project/query change, or
expiration produces a typed stale/invalid cursor error.

Every query returns `complete` and `incompleteReasons`. V1 reasons include
`server_reported_incomplete`, `result_limit`, `output_limit`, `scan_limit`,
`external_locations_filtered`, `project_toolchain_missing`,
`build_configuration_specific`, `macro_expansion_unavailable`, `body_truncated`, and
`server_capability_missing`.

---

## 9. Caching, mutation, and rename

There are two per-canonical-project cache layers:

1. Document-symbol cache keyed by file identity, language, generation, adapter version,
   and relevant initialization settings.
2. Operation-result cache keyed by normalized request, project, language, generation,
   epoch, catalog version, adapter version, and policy fingerprint.

File identity includes a content hash within hashing policy, byte length, modified
identity, encoding, and relevant line-ending identity. Valid empty results may be cached;
failed, cancelled, denied, protocol-invalid, and stale-generation results must not be.
Rename plans are never reused to apply a later rename. A preview can be displayed from
cache only if application re-prepares it.

Default bounds are 2,000 document entries or 128 MiB; 512 operation entries or 128 MiB;
64 cursor result sets or 64 MiB; deterministic LRU metadata; and no entry surviving a
server or adapter version change. A cache hit creates new evidence linked to source
evidence, not a claim that another LSP request ran.

The mutation epoch advances and affected caches invalidate after any brokered mutation
event, watcher event, project root/trust change, selected-language change, server
restart/upgrade, project-toolchain change, or relevant config/environment fingerprint
change. Watcher overflow invalidates the whole project and reports coverage loss. Command
mutations therefore invalidate symbols; semantic rename commits therefore invalidate
ordinary command validation state through the same broker.

Rename resolves one exact current in-project target; calls `prepareRename` when
available; calls `rename`; accepts `changes` and `documentChanges`; normalizes URIs and
positions; validates every edit against exact current bases; and builds a
`WorkspaceEditPlan` before asking for authority.

V1 supports text edits to existing project files and creation of project files only when
the host already provides atomic creation. Rename/delete resource operations are rejected
as `symbol_rename_resource_operation_unsupported`; no subset is applied. Before authority,
all URIs must be canonical in-root, source identities current, ranges valid, conversions
non-overlapping, duplicate edits byte-identical, edits ordered end-to-start, original
encoding writable, dominant line ending preservable, and total effect within 500 files,
20,000 edits, 16 MiB inserted text, and 32 MiB source bytes read.

The host receives normalized paths read/mutated/created, edit/byte counts, bounded
before/after previews, server identity, target/new name, and assurance gaps. The model
cannot approve its own mutation. Immediately before commit the host rechecks bases; it
commits every target or rolls back every transaction-owned target; preserves permissions,
encoding, and line endings; advances epoch once; synchronizes servers; and records
before/after identities. Incomplete rollback returns
`symbol_rename_rollback_incomplete`, preserves recovery artifacts, lists restored and
unrestored files, blocks further rename, and never reports success.

---

## 10. Policy, evidence, errors, and public surfaces

Risk classes are bounded project read (detection), local component-state read,
network-plus-managed-dependency mutation (install/repair), managed external capability
execution (server launch), project read plus managed analysis (read/preview), and
multi-file mutation (apply rename). Pinned servers are still third-party processes. Flint
uses a sanitized environment, no ambient secrets, controlled cwd, declared child shims,
disabled telemetry/update settings, owned trees, and honest containment evidence.

Project configuration, models, and LSP server requests never authorize install, mutation,
network, persistence, secrets, privilege, catalog changes, markers, grants, policy, or
evidence-integrity state. If a platform cannot enforce a direct server filesystem or
network boundary, the assurance result must say so.

Each operation emits `SymbolOperationEvidence` joined to generic Flint evidence. Required
fields include schema/evidence/operation IDs; correlation; project and epoch; operation
kind and normalized request hash; language; server component/version/digest/generation;
adapter and symbol schemas; child capability identities; timing; cache lineage; LSP
methods; result counts/hash; page/truncation/completeness; paths read; rename plan/commit
identities; policy/approval; assurance/evidence gaps; and terminal typed outcome. Raw LSP
frames are off by default and, when explicit debugging enables them, bounded and
secret-filtered.

The stable v1 errors are:

```text
symbol_tools_disabled, symbol_language_not_selected, symbol_language_not_supported,
symbol_component_missing, symbol_component_install_failed, symbol_component_drift,
symbol_project_toolchain_required, symbol_server_start_failed,
symbol_server_initialization_failed, symbol_server_busy, symbol_server_crashed,
symbol_server_unhealthy, symbol_protocol_violation, symbol_request_timed_out,
symbol_request_cancelled, symbol_operation_unsupported, symbol_not_found,
symbol_ambiguous, symbol_address_stale, symbol_cursor_invalid, symbol_cursor_stale,
symbol_path_outside_project, symbol_source_unreadable, symbol_position_invalid,
symbol_result_too_large, symbol_rename_not_valid, symbol_rename_plan_too_large,
symbol_rename_resource_operation_unsupported, symbol_rename_conflict,
symbol_rename_denied, symbol_rename_commit_failed, symbol_rename_rollback_incomplete,
symbol_internal_error
```

Steer kinds are `enable_symbol_tools`, `select_project_language`,
`install_symbol_component`, `repair_symbol_component`, `resolve_project_toolchain`,
`retry_symbol_operation`, `repeat_symbol_discovery`, `narrow_symbol_scope`,
`continue_symbol_page`, `choose_symbol_candidate`, `use_text_search_explicitly`, and
`ask_operator`.

The later public Rust API provides `describe`, `detect`, `activate`, `status`,
`overview`, `find`, `references`, `prepare_rename`, `apply_rename`, and `deactivate` on
the project symbols surface. Every operation accepts correlation, cancellation, and
limits. Protocol negotiation reports availability, protocol/schema versions, languages,
catalogs, per-language tool support, limits, position encodings, and rename resource-op
support. Required protocol methods are `symbols.describe`, `symbols.detect`,
`symbols.activate`, `symbols.deactivate`, `symbols.status`, `symbols.overview`,
`symbols.find`, `symbols.references`, `symbols.rename.prepare`, `symbols.rename.apply`,
and `symbols.operation.cancel`.

CLI commands are `flint symbols describe`, `detect`, `status`, `enable`, `disable`,
`overview`, `find`, `references`, `rename [--preview]`, `install`, `repair`, and
`uninstall`. Human and `--json` output use the same serialized types. The MCP surface
offers only the four model tools and never auto-enables, auto-installs, auto-approves,
flattens errors, drops evidence IDs, or bypasses identity verification. `flint doctor`
adds catalog/marker/runtime integrity, spawn and initialize/shutdown tests, child
resolution, cache health, orphan-process check, and protocol compatibility.

---

## 11. Quality gates and compatibility

Targets on a warm indexed representative project, excluding first install, are p95 under
50 ms for cached overview/exact find, under 750 ms warm uncached document overview,
under 2 seconds workspace find, under 5 seconds references, and under 10 seconds rename
preparation affecting fewer than 100 files. Per session, stderr retains at most 1 MiB,
progress tokens at most 128, open documents and queues are bounded, and panic/failure
cannot cross the public runtime boundary or silently mutate source.

`flint-testkit` must provide a deterministic fake LSP executable that scripts capability
variants, symbols, references, rename, client requests, progress, delayed/out-of-order
responses, fragmented/malformed/oversized frames, cancellation, crash, and hung shutdown.
Core safety tests use it rather than real-server timing. Pinned real-server fixtures for
all four languages cover nested and duplicate symbols, overloads where applicable,
cross-file references, Unicode positions, generated/dependency filtering, multi-file
rename, ambiguity, stale addresses, and a language-specific incompleteness case.

Required test classes include opt-out; installer mismatch/interruption/traversal/drift/
repair/rollback/uninstall; framing/correlation/cancellation/restart; cache invalidation;
rename validation/approval/rollback/encoding; security and no-ambient-environment; and
platform process lifecycle. A platform is supported only after installer, fake-server,
real-server, lifecycle, security, cache, and rename gates pass on it. Windows x86_64 and
Linux glibc x86_64 require full suites; Linux glibc aarch64 requires build plus
appropriate fixture coverage until equivalent runner capacity exists.

Contracts independently version symbol protocol, normalized schema, name-path algorithm,
server catalog, adapters, evidence, cursors, project settings, and installed markers.
Additive fields are tolerated; an adapter change that changes normalization increments its
version and invalidates cache; server upgrade runs the complete real-server suite;
breaking public changes negotiate versions; IDs/cursors expire rather than migrate; and
stored state migrates atomically without trusting old marker files before re-verification.

Standalone Symbol Intelligence is complete only when all of these gates pass:

1. The acyclic crate/runtime boundary is implemented and remains host-neutral.
2. Every component installs from a verified immutable provider without a product service.
3. Rust, protocol, CLI, and MCP use one semantic engine and expose real bounded results.
4. Rename has full authority preview, durable atomic commit/rollback, and post-commit
   cache/server synchronization.
5. Evidence, cancellation, crash, restart, and no-orphan guarantees pass.
6. Each declared standalone platform passes its own suite.

A rich embedding host has a separate, optional integration gate: it must consume public
Flint APIs, keep symbol tools project-aware, render full rename scope before authority,
translate all relevant host mutations into the generic event contract, and preserve
server/cache/evidence lifecycle. Its absence cannot block a standalone release.

---

## 12. Explicitly deferred extensions

After v1, Flint may add declaration/implementation tools, diagnostics, hover/type data,
safe delete, symbol-relative edits, extra languages, a non-LSP backend, macOS targets,
preapproved offline bundles, resource-operation package/file renames, and richer
framework adapters. None may appear in a v1 tool schema or capability claim.

Flint Symbol Intelligence is therefore optional in activation but first-class in runtime
ownership: the same standalone engine is installed, governed, executed, cached,
evidenced, versioned, and exposed through stable public contracts without requiring any
particular host application.

---

## 13. Detailed configuration, activation, and detection contract

This section expands Sections 1 and 4. It is deliberately explicit so that a fresh
implementer can build the configuration surface and its tests without recovering hidden
behavior from an embedding application.

### 13.1 Authoritative state and settings validation

The host owns its private trust record. A repository file can request Symbol Intelligence
but cannot make its project trusted or grant policy. The standalone default host stores
trusted project identity and user decisions in Flint private state, alongside the
foundation's existing capability grants and evidence. It must key decisions by canonical
project identity, not a display path alone. Moving or replacing a project requires a new
identity/trust decision.

A v1 `flint.toml` request is:

```toml
[symbols]
schemaVersion = 1
enabled = true
languages = ["typescript", "rust"]
```

The request is non-authoritative and is evaluated only for a trusted active project under
host policy. Missing `[symbols]`, a missing `enabled` field, or `enabled = false` means
disabled. `enabled = false` makes the effective language set empty even if the persisted
language list remains for a later explicit re-enable. A host may offer a distinct
"forget" action that removes the remembered selection; disabling alone does not uninstall
shared components.

Settings parsing and validation must:

- preserve unknown language keys for a future runtime but ignore them when calculating
  the effective v1 set;
- reject duplicate selected language keys after normalization;
- reject an enabled setting whose normalized effective v1 selection is empty;
- reject a root that cannot be canonicalized or whose stored identity differs from the
  active session;
- write private state atomically and expose schema versions for public project state;
- ensure that a repository write cannot turn a disabled project into an installed or
  executable project without host policy and operator approval;
- keep project request, user decision, catalog selection, and installed-component marker
  as separate versioned records.

The eventual `flint.lock` records the symbol settings schema and exact selected server
and runtime capability identities. It is a reproducibility record only; it cannot
broaden trust, download, process, network, or mutation authority.

### 13.2 Enable, decline, disable, repair, and uninstall

An enable operation is a deliberate host flow:

1. The host establishes or confirms a canonical trusted project.
2. It runs bounded detection only after the user or a host-owned settings action asks for
   it.
3. It presents proposed v1 languages and exact required components from the active signed
   catalog.
4. The user selects languages and explicitly approves any missing-component installation.
5. The installer downloads or resolves the catalog-selected artifacts, verifies them,
   installs immutable markers, and exposes notices and disk estimates.
6. The runtime opens language sessions (or leaves them for lazy startup) and emits the
   ready/degraded state.
7. The host adds only ready selected language tools to that project's allowed tool set.

Declining installation leaves the project disabled. Disabling an enabled project removes
tools before the next model request, rejects not-yet-started calls, cancels active symbol
operations, and begins language-session shutdown. Components are global/shared by exact
identity and remain installed for other projects. Uninstall is a separate explicit
operation and is rejected while a session uses the component. Repair replaces only the
same catalog-selected identity; it does not silently update a server.

If an enabled language needs a project toolchain, Flint resolves only already-granted
exact child capabilities. It never searches `PATH` at request time. A missing child puts
that language in `degraded` or `blocked` according to the adapter and server response,
emits `symbol_project_toolchain_required`, and leaves other selected languages usable.

### 13.3 Detection outputs and limits

The detector returns a versioned result containing canonical project identity, detected
language candidates, strong-marker/extension counts without source-body excerpts,
ignored-path classes, `complete`, and one or more coverage reasons. It must not create a
server session, modify a project, read a source body, or infer a grant.

Strong markers and source extensions are exactly:

| Language key | Strong markers | Source extensions |
|---|---|---|
| `typescript` | `tsconfig.json`, `jsconfig.json`, `package.json` | `.ts`, `.tsx`, `.js`, `.jsx`, `.mts`, `.cts`, `.mjs`, `.cjs` |
| `python` | `pyproject.toml`, `pyrightconfig.json`, `requirements*.txt`, `setup.py` | `.py`, `.pyi` |
| `rust` | `Cargo.toml` | `.rs` |
| `go` | `go.mod`, `go.work` | `.go` |

Strong markers outrank extension counts. The detector traverses no more than 20,000
directory entries and reads no more than 256 KiB of marker-file content in total. It
stops descending into VCS, dependency, generated, build-output, cache, and Flint-control
directories. The ignored-directory predicate must itself be versioned/tested so that a
new ignore does not silently change a detector result. Reaching either limit returns a
partial proposal with `complete: false`; it must not hide the coverage gap.

### 13.4 Multi-language and workspace behavior

An active canonical project may select any combination of the four v1 languages. V1 owns
one language-server process for each `{project identity, language key}`. The canonical
project root is the LSP root. An adapter may provide server-supported nested workspace
folders detected within that root, but nested folders never create a second project
identity, authority boundary, trust record, cache namespace, or rename scope.

---

## 14. Detailed catalog, artifact, and installer contract

### 14.1 Catalog schema and trust root

`flint-symbols` owns catalog types, catalog validation, component identity, installed
state contracts, and verifier semantics. The default standalone distribution ships a
compiled or signed catalog. A distributor may ship a different catalog under its own
trust root; runtime policy must explicitly trust that root before accepting it. The
catalog selects identities, never a mutable remote endpoint.

Every catalog entry must contain the following exact fields:

| Field | Requirement |
|---|---|
| `schemaVersion` | positive catalog-schema integer |
| `componentId` | stable allowlisted component identifier |
| `language` | one supported v1 language key |
| `serverVersion` | literal immutable upstream version; no range, channel, or `latest` |
| `adapterVersion` | positive normalization/adapter version |
| `protocolProfile` | negotiated Flint LSP profile identifier |
| `target` | exact operating-system and architecture key |
| `artifactSource` | immutable provider descriptor understood by an installer provider |
| `manifestSha256` | exactly 32 bytes encoded as lowercase hexadecimal |
| `entrypoint` | safe component-relative executable or script path |
| `argv` | fixed argument vector, including stdio mode |
| `runtimeComponent` | exact managed runtime identity where required |
| `license` | reviewed SPDX expression |
| `sourceUrl` | reviewed canonical upstream HTTPS repository |

Validation rejects symbolic labels, version ranges, wildcard values, mutable channels,
unknown provider kinds/origins, missing hashes, unreviewed licenses, unsafe paths, or
unknown dependencies. A catalog entry is executable only after its target and exact
runtime dependencies match the current platform. The local component matrix supplies
the v1 source-of-truth version/target table that the first catalog must encode.

The v1 catalog uses the component matrix's eight IDs (`node-runtime`,
`typescript-language-server`, `typescript`, `pyright`, `rust-analyzer`,
`rust-toolchain`, `go-toolchain`, `gopls`) and Flint target keys
`windows-x86_64`, `linux-glibc-x86_64`, `linux-glibc-aarch64`. Upstream Rust target
triples describe source assets and are not catalog target keys. Runtime
dependencies identify `node-runtime`, rather than a separate `node` component.

### 14.2 Provider-neutral immutable artifacts

An installer provider accepts one of the following, all yielding exactly the
catalog-selected manifest bytes:

- an immutable HTTPS object at a catalog-trusted origin;
- a verified local or offline bundle containing the exact object; or
- another content-addressed provider implemented by the host and permitted by Flint
  policy.

The provider returns the manifest bytes before any file is trusted. The runtime hashes
them, compares the bytes to `manifestSha256`, then verifies every artifact and unpacked
file against the manifest. A provider is not trusted merely because it uses TLS or has a
familiar name. The identifier must be content-addressed or an immutable versioned path,
and a distribution must prohibit replacing bytes under an existing versioned key.

The recommended object layout is:

```text
/lsp/<component>/<server-version>/<target>/manifest.json
/lsp/<component>/<server-version>/<target>/<artifact>
/lsp/node-runtime/<node-version>/<target>/manifest.json
```

It is a layout convention, not a dependency on a particular storage service. A new tested
version receives a new catalog record and distribution release. A mutable remote manifest
may advertise a future Flint release but may not influence the installed release's
component choice.

### 14.3 Manifest and installed-state requirements

A component manifest is a versioned, canonical serialized record containing its
component/version/target, source identifier, archive/file hashes, archive format,
extraction root, every installed relative path and SHA-256, entrypoint digest, notices,
and installed marker schema. It is invalid if it contains an absolute path, `..`, a
platform device name, duplicate normalized path, link/special entry, invalid entrypoint,
or a component identity that disagrees with the catalog.

`artifactSha256` is a required 64-character lowercase hexadecimal field pinning
the exact provider-returned artifact bytes. Verify it before decompression, even
when a modified container would extract the same file contents. The manifest's
entrypoint must also equal the catalog's entrypoint. Component archives reject
duplicate normalized members before activation; ordinary Flint archive commands
retain their separately documented duplicate-file behavior.

Each file inventory entry records an `executable` boolean (absent legacy fixture
values mean false). The installer applies verified executable permissions to the
staged files before activation on Unix; verification refuses loss of those
permissions. Ordinary archive-command permissions are unaffected.

The installer also understands bounded `tar_gzip` and single-file `gzip`
artifacts required by the component matrix. Manifests may explicitly record
`archiveRoot` and `layout` (`preserve`, `strip_root`, or the Rust distribution's
`rust_payloads` selection); omission retains the early fixture's `.`/`preserve`
behavior. Root normalization never accepts an outside-root member. Rust payload
selection requires the distribution's `components` record, Cargo, rustc, and the
selected target standard library; conflicting normalized files refuse.

Small UTF-8 attribution files may be carried as `embeddedFiles` entries with
`path` and `content`, only when declared as notices and hash/size-matched in the
same file inventory. They may not collide with extracted members. Bound this
metadata to 64 files and 8 MiB total. This lets a manifest include exact reviewed
licenses for an upstream binary asset without replacing that asset's pinned bytes.

Generated production manifests record the selected `sourceVerification` proof
(algorithm, published value, and metadata URI) as well as the delivered artifact
SHA-256. SHA/SRI-backed upstream artifacts verify both pins. Source-built Go
module checksums describe build inputs; delivered binary identity is independently
pinned by the artifact SHA-256 and its source-build provenance.

The installer must stage into a clean sibling directory, validate archive traversal and
all hashes before activation, create the installed marker atomically, and then atomically
switch the verified component into its version/target location. It must preserve the old
verified component until a newly staged version is valid. Interrupted download,
extraction, verification, marker write, or activation must leave the prior verified
state usable and record a typed failure. It must reject a wrong platform, an entrypoint
digest mismatch, a component already in use for removal, and a repair/upgrade attempting
to change the selected version.

Markers include component/version/target, catalog version and manifest digest, all
installed file digests, entrypoint digest, install timestamp, and installer version.
Each launch re-verifies the marker and entrypoint according to policy; any drift is
`symbol_component_drift` and blocks the process.

### 14.4 Managed Node and shared components

The TypeScript and Python adapters use one exact catalog-selected private Node runtime.
They never use system Node, a project `node_modules/.bin`, a version manager, an editor's
runtime, or a node binary found on `PATH`. Node is a shared component with its own target,
hashes, marker, notice files, and dependency reference count. The runtime removes it only
when no verified installed server needs it.

### 14.5 Attribution, upgrades, offline bundles, and fixture artifacts

A host can present the same portable metadata through CLI, JSON, MCP, or UI: component
name, upstream author/organization, canonical source, exact version, license, notices,
source artifact, disk estimate, and installed state. Notice and license files must be
installed with the component; an internet connection is not required to inspect them.

Offline installation never obtains a component from the network. It validates an offline
bundle against the active catalog and every contained manifest/artifact hash exactly as it
would a network provider. A real-server fixture must either use verified component pins
from the matrix or be skipped with an explicit `component-not-present` reason; fake-server
tests must not download anything. The component matrix defines the offline fake/fixture
policy and any source-build admission gate for a component that has no official binary.

---

## 15. Detailed language-adapter and process contract

### 15.1 Shared adapter declarations

An adapter exposes a versioned declarative profile containing language key; marker files;
extensions; server and runtime dependency IDs; entrypoint and argv; initialization
options; client capability profile; workspace-folder behavior; required/optional child
capabilities; supported request matrix; normalization rules; known evidence gaps;
filters/caps; allowed environment keys; and shutdown behavior. An adapter never downloads
software, makes an approval request, writes project files, or emits an embedding host's
events.

The runtime creates an environment from an allowlist, removes ambient secrets, sets a
controlled working directory to the canonical root, and sets a child `PATH` containing
only Flint-managed child-capability shims. A server is an external capability even when
its digest is pinned; a digest proves identity, not absence of filesystem/network effects.

### 15.2 TypeScript/JavaScript profile

Required components are managed Node, exact `typescript-language-server`, and exact
TypeScript. The process is the managed Node executable with the managed server's
`lib/cli.mjs` entrypoint and `--stdio`. Initialize with the absolute managed
`typescript/lib/tsserver.js` via `initializationOptions.tsserver.path`; it must not offer
the server a workspace path as a TypeScript fallback. The adapter validates the server's
TypeScript version notification against the catalog-selected engine and marks mismatch
or workspace resolution as a component/identity failure.

Automatic type acquisition, version acquisition, and telemetry are disabled. JS and TS
share a session. `node_modules`, generated declaration output, and dependency trees are
filtered from default results. The profile must preserve a future internal replacement of
the LSP wrapper without changing Flint's public normalized schema.

### 15.3 Python profile

Required components are managed Node and official Microsoft Pyright. The process is the
managed Node executable with Pyright's managed `langserver.index.js` and `--stdio`.
`pyrightconfig.json` and `[tool.pyright]` are semantic input under the project root; a
project Python environment is only semantic input, never the server executable. Disable
telemetry and automatic update behavior. External venv/site-package locations may appear
as `external: true` read-only results. Missing interpreter/environment resolution must
produce a degraded/incomplete result, never a claim of project-wide completeness.

### 15.4 Rust profile

Required component is the pinned standalone `rust-analyzer` binary. Required project
children are exact Flint-resolved Cargo and, where the server needs it, Rust toolchain or
`rustc`. The adapter never invokes a rustup component, an editor extension, or anything
found on `PATH`. It provides approved child tools only through managed shims; it disables
update checks; applies Flint containment policy to build scripts/proc macros; and records
macro/build-script gaps in evidence. Symbol Intelligence must never execute `cargo fmt`.

### 15.5 Go profile

Required component is the pinned standalone `gopls` binary. Its required child is an
exact Flint-resolved Go toolchain. The adapter must never obtain/update `gopls` via
`go install`, permit a project gopls executable, or resolve it through `PATH`. It exposes
the managed Go child only through a controlled shim; disables telemetry/update behavior;
and records active Go build configuration, including relevant tags, GOOS, and GOARCH, in
evidence and completeness reports.

### 15.6 Language session states and transitions

Every session is in one state:

```text
disabled
component_missing
installing
starting
initializing
indexing
ready
degraded
crashed
stopping
stopped
```

Transitions are explicit and valid only through the state machine. Each transition emits
a versioned `symbols.language_state_changed` event containing project ID, language,
server generation when available, prior/new state, reason code, operation correlation,
and a monotonic project-symbol sequence. `ready`, `degraded`, and `crashed` are not
interchangeable: `ready` has passed initialization and required adapter checks,
`degraded` serves only operations it can represent honestly, and `crashed` serves none
until user retry, repair, or reopen.

Startup performs these steps in order: check activation/identity; resolve exact verified
installed server; resolve child capabilities; construct sanitized environment/shims;
spawn through Flint's supervisor; create bounded stdout framing/stderr capture; send
`initialize`; validate capabilities; send `initialized`; lazily open documents; mint a
new generation; record evidence; and transition to ready or degraded. Failure exits by
typed error and cleanup, never by a half-owned detached child.

On project close, disable, component upgrade, fatal protocol violation, or runtime
shutdown, Flint cancels requests, sends `shutdown`, waits no more than five seconds,
sends `exit`, waits no more than two seconds, terminates the owned process tree, reaps it,
and records cleanup success or `cleanup_incomplete`. An unexpected exit permits two
automatic restarts in a rolling 60 seconds, backed off one second then five seconds. The
third transitions to `crashed`. A restart must never repeat or apply an outstanding
rename.

---

## 16. Detailed LSP transport, correlation, and synchronization contract

### 16.1 Framing and hard limits

V1 uses JSON-RPC 2.0 over stdio with LSP `Content-Length` framing. It explicitly
prohibits newline-delimited JSON, TCP listeners, shell wrappers, inherited stdin, and
mixing server stderr into protocol stdout. The framing reader must handle fragmented
headers, fragmented bodies, several frames per read, and arbitrary non-message stderr
without letting stderr affect protocol correlation.

The hard protocol limits are:

| Item | Maximum |
|---|---:|
| header block | 8 KiB |
| message body | 32 MiB |
| JSON nesting after parsing | 128 |
| bounded stderr ring per active session | 1 MiB |
| progress-token registry | 128 |
| concurrent read requests per language | 8 |
| queued requests per language | 64 |

An invalid/missing/duplicate `Content-Length`, a non-UTF-8 body, malformed JSON, an
oversized frame, or a framing ambiguity is a fatal `symbol_protocol_violation`. The
runtime cancels affected requests, stops the session through owned cleanup, records
sanitized diagnostic evidence, and does not allow a partial parse to be treated as a
semantic response. Queue overflow is `symbol_server_busy` and does not evict an existing
operation.

### 16.2 Request identity, timeouts, and cancellation

Each outbound LSP request retains Flint operation ID, JSON-RPC request ID, canonical
project identity, language key, server generation, mutation epoch, request kind, and
optional host/model correlation. A response for an unknown, prior-generation, cancelled,
or completed request ID is recorded as a protocol diagnostic and ignored. It cannot
resurrect an old symbol address or populate a cache.

Default operation limits are:

| Operation | Limit |
|---|---:|
| process spawn | 10 seconds |
| initialize response | 30 seconds |
| document symbols | 30 seconds |
| workspace symbol search | 45 seconds |
| references | 60 seconds |
| prepare rename | 30 seconds |
| rename response | 60 seconds |
| graceful shutdown | 7 seconds total |

A host may lower a limit. Any attempt to raise it is bounded by Flint policy and included
in evidence. Cancelling an operation removes queued work, sends `$/cancelRequest` for an
in-flight request, and completes the Flint operation with `symbol_request_cancelled`.
It must not terminate a healthy shared server merely because one request ignores
cancellation; it may restart the session when an ignored request blocks the bounded
queue. One rename may prepare or commit per project. It excludes other symbol mutations
but does not forcibly abandon already-running reads; a read completing against the old
epoch is stale and not cached.

### 16.3 Client capabilities and server-to-client requests

The client advertises only what it implements. The minimum v1 profile includes
hierarchical document symbols, location links, `prepareRename`, versioned document
changes, negotiated UTF-8/UTF-16 position encoding, bounded progress notifications, and
adapter-supported workspace folders. Dynamic registration is denied unless an adapter
explicitly allowlists it.

Server-to-client requests have this required behavior:

| Request | Required behavior |
|---|---|
| `workspace/configuration` | return only fixed adapter-owned configuration |
| `workspace/workspaceFolders` | return canonical approved folders only |
| `window/workDoneProgress/create` | accept a bounded progress token |
| `client/registerCapability` | accept only adapter-allowlisted registrations |
| `client/unregisterCapability` | remove only a registration previously accepted by Flint |
| `workspace/applyEdit` | deny; never mutate directly |
| `window/showMessageRequest` | return noninteractive cancellation/default and emit a diagnostic |
| unknown request | JSON-RPC method-not-found plus diagnostic evidence |

No server-to-client request grants install, file mutation, persistence, network, secrets,
privilege, or approval authority. The adapter owns the configurations it exposes; a
server does not get an ambient host configuration object.

### 16.4 Filesystem authority and document synchronization

The canonical project filesystem is authoritative. Symbol Intelligence maintains no
independent unsaved editor buffer. It opens documents lazily using `SymbolWorkspaceReader`
versioned content. A file that cannot be decoded produces `symbol_source_unreadable` and
is not opened. The engine tracks original encoding and dominant line ending so that LSP
positions and later rename edits map to the exact bytes.

Every brokered mutation and every external watcher event advances the project mutation
epoch. The adapter emits `didChange`, `didClose`, and/or `didOpen` according to its
versioned policy for affected open documents. A watcher overflow becomes a coverage-lost
mutation event, invalidates the entire project cache, marks associated evidence
incomplete, and prevents false cache certainty. The engine may never treat a watcher
signal alone as a content identity; it obtains exact base content when operation or rename
validation needs it.

---

## 17. Detailed normalized symbol and read-tool schemas

### 17.1 Canonical symbol record and addresses

Every returned symbol uses this logical serialized shape. Concrete Rust/protocol types
may add versioned fields but may not weaken these meanings:

```json
{
  "symbolId": "sym_opaque",
  "name": "handle",
  "namePath": "Service/handle",
  "kind": "method",
  "language": "rust",
  "path": "src/service.rs",
  "range": {
    "start": { "line": 12, "column": 1 },
    "end": { "line": 20, "column": 2 }
  },
  "selectionRange": {
    "start": { "line": 12, "column": 8 },
    "end": { "line": 12, "column": 14 }
  },
  "containerName": "Service",
  "children": [],
  "body": null,
  "external": false
}
```

Lines and columns are one-based Unicode scalar positions. The LSP client's negotiated
UTF-8 or UTF-16 positions convert through exact versioned file content; a conversion that
cannot be proven is an error, not an approximate range.

`symbolId` is opaque. Its authenticated/encoded identity binds symbol schema version,
canonical project, language, server component/version, server generation, mutation epoch,
canonical document URI, selection range, kind, and normalized name path. It is valid only
within the same active project session and generation/epoch. After a relevant mutation or
restart, reuse returns `symbol_address_stale` with `repeat_symbol_discovery`. Neither a
host nor a model may parse, construct, or edit it.

Name path behavior is fixed:

- `handle` matches a symbol whose final segment is `handle`;
- `Service/handle` matches that suffix beneath any higher container;
- `/module/Service/handle` is an absolute path in one document symbol tree;
- overloaded ambiguous siblings add a deterministic zero-based index only when the plain
  path is ambiguous: `handle[0]`, `handle[1]`;
- ordering for these indices is frozen for a file identity and adapter version; and
- source-language names containing a separator are escaped by the normalizer.

Exact match is the default. Substring matching applies only to the final segment and only
when a caller asks for it. Stable public kinds are:

```text
file module namespace package class method property field constructor enum interface
function variable constant string number boolean array object key null enum_member
struct event operator type_parameter unknown
```

Future/unknown numeric LSP kinds map to `unknown`; raw numeric evidence can retain the
source value but the model schema cannot depend on it. A location outside the canonical
project is returned only if the server supplied it, the host can canonicalize it, the
operation is read-only, and the result is marked `external: true`. Body extraction for an
external result is omitted unless separate host policy authorizes that read. It can never
be a rename target.

### 17.2 Common read-tool envelope

The three read tools batch queries. Each input array element has an implicit index based
on its array order. One invalid query must not suppress unrelated queries. The top-level
outcome is `success` only if all queries succeed, `partial` if at least one succeeds and
at least one fails, and `failed` if none succeeds. Each result includes an `evidenceId`,
server identity, cache metadata, `complete`, `incompleteReasons`, and an optional opaque
`nextCursor`.

### 17.3 `get_symbols_overview`

Purpose: return hierarchical definitions for one or more project files.

```json
{
  "queries": [
    {
      "path": "src/service.rs",
      "depth": 1,
      "kinds": ["struct", "method"],
      "limit": 100,
      "cursor": null
    }
  ]
}
```

`queries` has 1-64 entries. `path` is required and project-relative. `depth` defaults to
0 and is 0-4. `kinds` is an optional stable-kind filter. `limit` defaults to 100 and is
1-200. `cursor` is an optional opaque cursor emitted by the same normalized query. The
backend method is `textDocument/documentSymbol`. A flat `SymbolInformation` response is
normalized into the best hierarchy supported by container metadata/ranges, and the
evidence explicitly records inferred hierarchy.

### 17.4 `find_symbol`

Purpose: find declarations by hierarchical semantic name.

```json
{
  "queries": [
    {
      "namePath": "Service/handle",
      "path": "src",
      "matchMode": "exact",
      "depth": 1,
      "includeBody": false,
      "kinds": ["method"],
      "limit": 50,
      "cursor": null
    }
  ]
}
```

`queries` has 1-64 entries. `namePath` is a required non-empty name/path; `path` is an
optional project-relative file or directory and defaults to project root; `matchMode` is
`exact` or `substring` and defaults to exact; `depth` defaults to 0 and is 0-4;
`includeBody` defaults false; `kinds` is optional; `limit` defaults 50 and is 1-200; and
`cursor` is optional. The engine begins with `workspace/symbol` where the server supports
it and uses cached document-symbol trees for file-scoped resolution. The normalizer,
rather than raw server fuzzy matching, verifies name-path semantics.

If `includeBody` is true, Flint reads the exact versioned source range through the
workspace reader. Each body is limited to 32 KiB and marks truncation explicitly.

### 17.5 `find_references`

Purpose: find semantic uses of one exact symbol.

```json
{
  "queries": [
    {
      "target": { "symbolId": "sym_opaque" },
      "includeDeclaration": false,
      "scopePath": "src",
      "contextLines": 2,
      "limit": 100,
      "cursor": null
    }
  ]
}
```

Targets are preferred `{ "symbolId": "sym_opaque" }`, or a uniquely resolving
`{ "path": "src/service.rs", "namePath": "Service/handle" }`, or
`{ "path": "src/service.rs", "line": 12, "column": 8 }`. `queries` has 1-32
entries. Positions are one-based. `scopePath` post-filters within a project-relative
subtree. `contextLines` defaults 2 and is 0-10. `limit` defaults 100 and is 1-500.

The backend method is `textDocument/references`. When a document-symbol tree identifies
the containing symbol, references are grouped by it; lack of a containing symbol does not
discard the valid reference. Context comes through the versioned workspace reader and is
bounded. An ambiguous path/name target returns `symbol_ambiguous` with candidates and
applies no mutation.

---

## 18. Result shaping, pagination, and completeness

Normalized results sort deterministically by project-relative path using platform-correct
stable comparison, start line, start column, normalized name path, kind, and opaque
symbol ID as the final tie-breaker. Server return order is diagnostic evidence, not a
public ordering contract.

One serialized model-facing result is limited to 256 KiB. Before the hard limit, the
shaper removes, in order: context beyond the requested minimum; body content beyond
per-symbol limits; then middle result pages. It must never silently drop result count,
completeness flag, incomplete reason, cursor, typed error, server identity, cache state,
or evidence ID. If a meaningful bounded response still cannot be emitted, return
`symbol_result_too_large` with a steer to narrow scope.

Cursors are opaque and bind cursor schema version, normalized query hash, project,
language, server generation, mutation epoch, result-set identity, next offset, and
expiration. Project change, query change, mutation, server restart, or expiry invalidates
the cursor with `symbol_cursor_stale` or `symbol_cursor_invalid`.

Every query result includes:

```json
{
  "complete": true,
  "incompleteReasons": []
}
```

The v1 reason enum includes:

```text
server_reported_incomplete
result_limit
output_limit
scan_limit
external_locations_filtered
project_toolchain_missing
build_configuration_specific
macro_expansion_unavailable
body_truncated
server_capability_missing
```

`complete: false` is not itself an error: the returned subset remains semantic and valid.
An adapter may append a versioned language-specific reason only after exposing it through
public schema negotiation.

---

## 19. Detailed cache and generic mutation contract

### 19.1 Cache layers and exact keys

The subsystem has two cache layers, both scoped to canonical project identity:

1. **Document-symbol cache.** Keyed by exact file identity, language, server generation,
   adapter version, and relevant initialization-setting fingerprint.
2. **Operation-result cache.** Keyed by normalized request, canonical project identity,
   language, server generation, mutation epoch, catalog version, adapter version, and
   policy fingerprint.

No key may be a path/timestamp pair alone. File identity contains content hash when
permitted by hashing policy, byte length, modified identity, and relevant encoding and
line-ending identity. The later implementation must write serializable key types and unit
tests that show a same-length content replacement cannot hit an old entry.

Cache hits return the original evidence lineage plus a new cache-hit evidence record. A
cache hit must never claim that a new LSP request ran. Stale-generation responses, failed
operations, cancellation, policy denials, and protocol-invalid data are not cacheable;
valid empty semantic result sets are cacheable. Rename plans are never reused for an
apply. A preview-only plan may be retained for display but must be re-prepared and
revalidated before any later commit.

### 19.2 Bounds and eviction

Default limits per canonical project are:

| Cache | Entry bound | Byte bound |
|---|---:|---:|
| document symbols | 2,000 | 128 MiB |
| operation results | 512 | 128 MiB |
| cursor result sets | 64 active sets | 64 MiB |

Eviction is LRU with deterministic metadata. Cache state must be observable through
doctor/metrics without exposing source bodies. No entry survives a server-version or
adapter-version change. The implementation must bound each key, result body, cursor
payload, and metadata before insertion; an oversized result does not become a memory
resident cache entry merely because it was shaped for a caller.

### 19.3 Mutation sources and invalidation

Advance the project mutation epoch and invalidate affected cache entries after:

- any brokered `WorkspaceMutationEvent`;
- an external watcher event translated into that event;
- project root or trust change;
- selected language configuration change;
- server restart, crash replacement, or upgrade;
- relevant project-toolchain capability change; or
- relevant adapter configuration/environment fingerprint change.

Watcher overflow invalidates the full project cache and creates an explicit coverage gap.
An event with `coverage_lost` likewise invalidates broadly regardless of its path list.

The generic event must retain sufficient data for cache invalidation without knowing its
host. In addition to the foundation's existing `project_root`, `epoch`, `operation_id`,
`paths`, and `complete` fields, the successor or compatibly evolved version includes:

```text
canonical project identity
monotonically increasing mutation epoch
source operation ID
source class (host-neutral enum)
affected project-relative paths
mutation kinds: created, modified, removed, renamed, coverage_lost
before/after file identities when observable
transaction identity when applicable
coverage/completeness state
```

The source class is descriptive evidence, not a dispatch dependency. The symbol engine
must receive the same contract if the event came from an ordinary Flint command, local CLI
action, filesystem watcher, external editor, embedding host, or its own committed rename.
The default standalone runtime must translate its existing filesystem broker mutations
into the generic event; an embedding host may translate its own operations at its public
adapter boundary.

---

## 20. Detailed semantic rename contract

### 20.1 Target resolution and preview

`rename_symbol` accepts exactly one target and one new name:

```json
{
  "target": { "symbolId": "sym_opaque" },
  "newName": "process_request",
  "previewOnly": false
}
```

It accepts the same alternative targets as `find_references`. `newName` must be non-empty
and contain at most 512 Unicode scalar values. `previewOnly` defaults false. A preview
does all semantic preparation and validation but requests no mutation authority and
applies no changes. A non-preview operation always results in a host policy/approval
decision over the complete normalized plan. A denied rename is a typed denial, never a
successful preview.

Rename first resolves one exact, current, in-project symbol. An ambiguous name path
returns candidates and changes nothing. It then calls `textDocument/prepareRename` where
available, calls `textDocument/rename`, accepts both `changes` and `documentChanges`,
normalizes URIs/positions, validates every candidate edit, reads exact base identities,
and constructs one bounded `WorkspaceEditPlan`.

### 20.2 Supported operations and validation

V1 supports text edits to existing in-project files, plus creation of in-project files
only when the selected host mutation broker already supports atomic creation. It rejects
LSP rename/delete resource operations with
`symbol_rename_resource_operation_unsupported`; it never applies a convenient subset.

Before authority is requested, the engine verifies:

- every URI canonicalizes inside the project root;
- every source matches the captured exact identity;
- every range is valid for exact decoded content;
- position conversions are valid for negotiated encoding;
- edits do not overlap;
- duplicate edits are deduplicated only if byte-identical;
- per-file edits are sorted from end to start;
- the resulting content encodes in original encoding;
- dominant line endings are preserved;
- paths, file counts, edits, and byte totals fit policy limits; and
- no target is an external dependency or protected Flint state.

The default maximum plan is 500 files, 20,000 text edits, 16 MiB total inserted text,
and 32 MiB total source bytes read while preparing. Exceeding a limit returns the
corresponding typed failure and applies nothing.

### 20.3 Authorization surface

The mutation broker receives normalized effects, not vague prose such as "rename
symbol": paths read, paths mutated, paths created, edit and byte counts, bounded
before/after previews, server component/version/digest, exact target/new name, and any
assurance/evidence gaps. A host policy decides whether approval is required. The model
has no path to approve its own pending rename. A standalone noninteractive host must
serialize the complete scope in a structured approval-required result rather than depend
on a richer product UI.

### 20.4 Atomic commit, synchronization, and recovery

Immediately before commit the mutation broker rechecks all expected bases. Once commit
starts, it either writes every transaction-owned target or rolls back every such target.
It preserves permissions, original encoding, and dominant line endings. One successful
transaction advances the mutation epoch exactly once and emits one generic mutation event
with transaction identity. That event invalidates affected semantic cache entries and
ordinary Flint command validation state. The adapter synchronizes affected open documents
with the language server and evidence captures committed before/after identities.

On commit failure, return `symbol_rename_commit_failed` unless durable rollback is
incomplete. On incomplete rollback, return `symbol_rename_rollback_incomplete`; keep
recovery artifacts; enumerate restored, unrestored, and untouched paths; block further
rename in that project until recovery is resolved; and never report success. A process
crash during durable transaction recovery follows the mutation broker's recovery journal
contract, not a best-effort editor write.

---

## 21. Detailed policy, security, evidence, and error contract

### 21.1 Risk classes and authority boundary

The baseline classifications are:

| Operation | Default classification |
|---|---|
| local detection scan | bounded project read |
| component state query | local configuration read |
| component install/repair | network plus managed dependency mutation |
| server launch | managed external capability execution |
| overview/find/references | project read plus managed external analysis |
| preview rename | project read plus managed external analysis |
| apply rename | multi-file project mutation |

Language servers are third-party processes. Exact pins establish identity but not perfect
containment. The runtime gives them sanitized environment, no ambient secrets, controlled
cwd, only approved child-capability shims, disabled telemetry/update settings where
supported, owned process-tree lifecycle, and an honest assurance summary. If the platform
cannot prevent a server from reading a local file or making a network request directly,
the evidence must state the limitation rather than claim no access.

Rust analyzer and gopls may need Cargo/Rust/Go children. These are explicit exact
capabilities, never inherited ambient commands. Build scripts, proc macros, Go generators,
and similarly unbounded child behavior are governed by Flint's opaque-capability and
containment policies. Enabling Symbol Intelligence does not grant arbitrary project-code
execution.

### 21.2 Protected state and network rules

Project configuration, a model-originated request, and a language-server request cannot
mutate server catalog, installed markers, component digests, private opt-in/trust records,
capability grants, policy, evidence-integrity state, or Flint runtime binaries.
`workspace/applyEdit`, server commands, dynamic registration, and message requests never
authorize installation, mutation, network, persistence, secrets, or privilege.

Only the installer ordinarily needs network access. A server gets no intended network
capability. Where enforcement is unavailable, the runtime still disables known update and
telemetry settings and records the assurance gap. It must not use network containment
failure as a reason to quietly use an ambient or unverified executable.

### 21.3 Symbol evidence

Symbol operations produce `SymbolOperationEvidence`, not a repurposed command-evidence
record, although both join Flint's generic evidence stream. Its required fields are:

- evidence schema version, evidence ID, operation ID, and tool-call/host correlation;
- canonical project identity, workspace mutation epoch, operation kind, and normalized
  request hash;
- language; server component/version/digest/generation; adapter and normalized-symbol
  schema versions; and project-toolchain capability identities;
- start/finish timestamps and duration; cache state/source evidence ID; LSP methods;
  result count/hash; page/cursor metadata; truncation/completeness; and paths read;
- rename plan/commit identities where applicable; policy/approval decisions; assurance
  summary/evidence gaps; and terminal outcome/typed error.

Raw LSP frames can contain source, paths, diagnostics, and logs. They are not persisted
by default. Explicit debug retention is bounded, secret-filtered, separately authorized,
and off by default. Model result shaping/pagination cannot alter the original counts and
gaps held by evidence. A cache hit creates new evidence that points to source evidence,
cache-key digest, original creation time, validation identities, and current operation ID;
it must not claim an LSP call happened again.

### 21.4 Stable errors and steering

The required stable errors are:

```text
symbol_tools_disabled; symbol_language_not_selected; symbol_language_not_supported;
symbol_component_missing; symbol_component_install_failed; symbol_component_drift;
symbol_project_toolchain_required; symbol_server_start_failed;
symbol_server_initialization_failed; symbol_server_busy; symbol_server_crashed;
symbol_server_unhealthy; symbol_protocol_violation; symbol_request_timed_out;
symbol_request_cancelled; symbol_operation_unsupported; symbol_not_found;
symbol_ambiguous; symbol_address_stale; symbol_cursor_invalid; symbol_cursor_stale;
symbol_path_outside_project; symbol_source_unreadable; symbol_position_invalid;
symbol_result_too_large; symbol_rename_not_valid; symbol_rename_plan_too_large;
symbol_rename_resource_operation_unsupported; symbol_rename_conflict;
symbol_rename_denied; symbol_rename_commit_failed; symbol_rename_rollback_incomplete;
symbol_internal_error
```

Required steer kinds are:

```text
enable_symbol_tools; select_project_language; install_symbol_component;
repair_symbol_component; resolve_project_toolchain; retry_symbol_operation;
repeat_symbol_discovery; narrow_symbol_scope; continue_symbol_page;
choose_symbol_candidate; use_text_search_explicitly; ask_operator
```

Messages are presentation only. Hosts and model harnesses route from `code` and
`steer.kind`, and errors must carry project/language/operation identifiers where relevant.
A `symbol_ambiguous` response returns bounded candidates with `symbolId`, `namePath`,
path, and line so the caller can choose an exact target without parsing prose.

---

## 22. Public Rust, protocol, CLI, MCP, and runtime event contract

### 22.1 Public Rust API

When the optional runtime `symbols` feature is present, an active project exposes these
asynchronous methods. Each accepts correlation metadata, cancellation, and operation
limits; each returns serializable public result/error types rather than an LSP value:

```rust
project.symbols().describe()
project.symbols().detect()
project.symbols().activate(/* settings and approval context */)
project.symbols().status()
project.symbols().overview(/* batched overview request */)
project.symbols().find(/* batched find request */)
project.symbols().references(/* batched references request */)
project.symbols().prepare_rename(/* exact target, new name */)
project.symbols().apply_rename(/* prepared plan identity */)
project.symbols().deactivate()
```

If symbols are omitted from a build, `describe`/protocol negotiation report unavailable
and every other symbol method yields a typed unsupported result before any side effect.
No public caller reaches into `flint-symbols` private LSP modules to recreate the engine.

### 22.2 Cross-process negotiation and methods

During Flint initialization, the cross-process protocol reports symbol subsystem
availability, supported symbol-protocol versions, normalized-symbol schema versions,
supported language keys, available/installed catalog versions, per-language tool support,
maximum batch/page/body sizes, supported position encodings, and rename resource-operation
support. Incompatibility fails before a symbol operation begins.

Required methods are:

```text
symbols.describe
symbols.detect
symbols.activate
symbols.deactivate
symbols.status
symbols.overview
symbols.find
symbols.references
symbols.rename.prepare
symbols.rename.apply
symbols.operation.cancel
```

Required events are:

```text
symbols.project_state_changed
symbols.language_state_changed
symbols.install_required
symbols.server_started
symbols.server_progress
symbols.server_degraded
symbols.server_crashed
symbols.request_started
symbols.request_completed
symbols.request_failed
symbols.rename_prepared
symbols.rename_authorization_required
symbols.rename_committed
symbols.rename_rolled_back
symbols.cache_invalidated
symbols.evidence_appended
```

Every event carries canonical project identity and operation correlation where applicable,
plus monotonic sequence within the project symbol session. An event schema version
prevents a host from assuming a new field or enum is universally understood.

### 22.3 CLI and MCP

The standalone CLI surface is:

```text
flint symbols describe
flint symbols detect [PATH]
flint symbols status [PATH]
flint symbols enable [PATH] --language <LANG>
flint symbols disable [PATH]
flint symbols overview <FILE>
flint symbols find <NAME_PATH> [--path PATH]
flint symbols references <TARGET>
flint symbols rename <TARGET> <NEW_NAME> [--preview]
flint symbols install <LANG>
flint symbols repair <LANG>
flint symbols uninstall <LANG>
```

Human output and `--json` share the same underlying serialized types. Mutating CLI
commands use the same policy/approval boundary as Rust APIs and do not become a backdoor
to auto-enable or auto-install.

A future `flint-mcp` adapter exposes only the four model-facing tools. It must not
auto-enable projects, auto-install a component, autoapprove a rename, flatten typed
errors, drop evidence IDs, or bypass catalog/entrypoint verification. It consumes public
Flint APIs just like any other client.

### 22.4 Doctor and describe

`flint doctor` must add catalog integrity, component marker/file integrity, managed Node
integrity, per-language spawn self-test, LSP initialize/shutdown self-test,
project-toolchain child resolution, cache health, orphan-process check, and protocol schema
compatibility. `flint describe --json` emits runtime metadata, not a static declaration,
so it accurately reports a feature omitted from the build, component identity drift, or
the current catalog availability.

---

## 23. Testing and conformance requirements

### 23.1 Deterministic fake server

`flint-testkit` provides a deterministic fake LSP executable (or component fixture)
capable of scripted initialization/capability variants, document/workspace symbols,
references, prepare rename/rename, server-to-client requests, progress, delayed and
out-of-order responses, fragmented frames, malformed frames, oversized frames,
cancellation, crash, and hung shutdown. Core client, cache, and safety tests must use the
fake server rather than depend on timing from a real server.

### 23.2 Pinned real-server fixtures

Every catalog release runs fixtures against the exact component matrix identities for all
four language profiles. Each fixture contains nested symbols; duplicate final names under
different containers; overloads where supported; cross-file references; Unicode
identifiers and characters before positions; generated/dependency directories; a semantic
multi-file rename; an intentionally ambiguous lookup; a stale-address case after
mutation; and a language-specific incompleteness case. Golden checks target Flint's
normalized contract, not raw server formatting or incidental diagnostic text.

### 23.3 Required opt-out and installer tests

For a disabled project, tests prove no install request, no network request, no server
process, no symbol tool in outgoing model schemas, forged execution failure, and unchanged
ordinary Flint commands.

Installer tests cover manifest digest mismatch, file digest mismatch, interrupted
download, interrupted extraction, traversal archive, executable drift, clean repair,
upgrade rollback, uninstall-while-in-use rejection, shared Node retention,
platform/architecture mismatch, immutable-version URL enforcement, offline-bundle
verification, and the source-build/provider admission path used for any component without
an official binary artifact.

### 23.4 Required protocol and lifecycle tests

Protocol tests cover fragmented/multiple frames; missing/incorrect/duplicate content
length; non-UTF-8 body; nesting/body/header limit; unknown response ID; prior-generation
response; server-request allow/deny matrix; cancellation races; queue overflow; shutdown
timeout; crash restart budget; and no raw stderr interpreted as JSON-RPC. Process tests
prove normal shutdown, cancellation, crash, runtime exit, and forced termination reap
the server and child tree on Windows and Linux.

### 23.5 Required cache tests

Cache tests prove a same file/query hit; same-length changed content miss; broker mutation
invalidation; external watcher invalidation; watcher-overflow full invalidation; server
restart invalidation; adapter/catalog change invalidation; stale response discard; valid
cached empty result; cursor expiry after mutation; bounded eviction; and cache evidence
pointing to source evidence instead of claiming a new server call.

### 23.6 Required rename tests

Rename tests cover multi-file success; preview-only no mutation; authority denial no
mutation; stale base no mutation; overlapping edit rejection; out-of-root rejection;
external-dependency rejection; unsupported resource-operation rejection; UTF-8 and
UTF-16 conversion; CRLF preservation; supported non-UTF-8 encoding preservation;
transaction rollback; incomplete rollback recovery; generic mutation event emission;
ordinary validation invalidation; and post-commit language-server synchronization.

### 23.7 Required security tests

Security tests prove project config cannot self-authorize; model tool calls cannot enable
or install; a model cannot approve rename; server `workspace/applyEdit` cannot mutate;
server cannot alter catalog/grants/markers; secrets are absent from child environment;
child `PATH` contains only declared shims; executable drift blocks spawn; path traversal
and symlink/junction escape are blocked; and telemetry/update settings are disabled where
the adapter/server supports them.

### 23.8 Platform matrix

Windows x86_64 and Linux glibc x86_64 run full unit, fake-server, installer, lifecycle,
security, cache, rename, and real-server suites. Linux glibc aarch64 runs build plus
fixture coverage appropriate to available runners, and cannot be marketed as full support
until equivalent relevant checks pass. A standalone platform is not gated on an embedding
application existing or having a build for that platform.

---

## 24. Observability, reliability, compatibility, and implementation order

### 24.1 Performance and resource targets

On a warm indexed representative project, excluding first install, the targets are:

| Operation | p95 target |
|---|---:|
| cached document overview | under 50 ms |
| cached exact symbol lookup | under 50 ms |
| warm uncached document overview | under 750 ms |
| warm workspace symbol lookup | under 2 seconds |
| warm references | under 5 seconds |
| rename preparation affecting fewer than 100 files | under 10 seconds |

Indexing time is reported separately and is never hidden inside tool latency. Per active
language session, request queue/concurrency, stderr, progress registry, open documents,
protocol frames, restart budget, and shutdown waits are bounded. A panic must not cross
the public runtime boundary. An internal failure returns `symbol_internal_error`, records
diagnostic evidence, cancels affected work, cleans resources, and never mutates source
unless a durable host transaction had already entered its commit/recovery path.

### 24.2 Runtime diagnostics

Structured logs/events include project/language state transitions, install progress,
process ID/generation without source leakage, queue depth, request duration, cache
hit/miss, result count/completeness, restart/crash reason, cancellation/timeout, rename
plan/commit/rollback counts, and evidence ID. Default logs must not include full source
bodies, raw LSP frames, environment values, secret-bearing paths/arguments beyond a
sanitized policy representation, or full workspace edits.

Doctor/aggregate diagnostics report active sessions, server versions, crash/restart
counts, per-operation/language latency, cache size/hit rate, cursor storage,
orphan-cleanup failures, incomplete-result reasons, and rename
success/denial/conflict/rollback counts. Diagnostic retention is bounded and respects the
foundation privacy modes.

### 24.3 Versioning and compatibility

The following contracts version independently: symbol protocol; normalized symbol schema;
name-path algorithm; server catalog; each language adapter; evidence schema; cursor
schema; project symbol settings; and installed-marker schema.

Additive fields are tolerated. A tool schema cannot change silently because a server
updated. An adapter change that alters normalization/name paths requires an adapter
version bump and cache invalidation. A server upgrade requires the real-server fixture
matrix. Breaking tool/protocol changes require negotiation. Stored symbol IDs and cursors
are never migrated; they expire. Settings migrations are explicit and atomic. Marker
migrations never trust old installed files until they are re-verified.

### 24.4 Implementation dependency order

This order is a dependency sequence, not a partial-release shortcut. The feature does not
claim v1 completion until the acceptance gates below pass.

1. **Contract and testkit:** standalone `flint-symbols` types, errors, limits, events,
   evidence, name paths, fake server, and protocol-conformance tests.
2. **Catalog, detection, installer provider:** schema/verifier, bounded detection,
   immutable component/installed-state contracts, default standalone provider, and the
   matrix-backed artifact admission checks.
3. **Runtime client and lifecycle:** framing, correlation/cancellation, process ownership,
   session state machine, and the four adapters.
4. **Read tools:** document-symbol normalization, name-path lookup, references, batching,
   pagination, body/context reads, shaping, and completeness.
5. **Caching and evidence:** generic mutation epoch integration, both cache layers,
   durable symbol evidence, and public event contracts.
6. **Rename:** preparation/normalization/validation, host authorization/mutation traits,
   default standalone atomic commit/rollback, cache/evidence/server synchronization.
7. **Public standalone surfaces:** stable Rust API, protocol, CLI, MCP, doctor/describe,
   crate feature boundaries, and offline/provider behavior.
8. **Standalone platform delivery:** platform artifacts, path/process/installer adapters,
   real-server conformance, and independent release gates for Windows and Linux.
9. **Optional embedding-host integration:** a host consumes public APIs, presents its own
   opt-in/approval/progress UX, translates host mutations to the generic contract, and
   passes its separate lifecycle/tool-exposure tests. This step does not change the
   symbol engine or delay a standalone release.

### 24.5 Independent completion gates

**Standalone crate and runtime gate:** `flint-symbols` originates in the standalone
workspace; dependencies follow the acyclic arrows; the enabled plane belongs to the Flint
project session; runtime implementations adapt symbol traits; generic broker mutations
invalidate symbol cache; rename emits a generic mutation that invalidates command
validation; host-neutral code imports no product/framework types; and the optional
feature can be absent without impairing ordinary Flint.

**Standalone supply-chain and install gate:** Every server/runtime has exact version and
verified identity; no language server/private Node comes from PATH; immutable manifests
and artifact references are enforced; a verified provider or offline bundle installs every
supported component without a product service; licenses/notices are public metadata and
installed files; drift/corruption/wrong target/interruption fail closed; and install,
repair, status, rollback, and removal traverse the standalone installer contract.

**Standalone public-tool gate:** Rust API, protocol, CLI, and MCP use one engine; all four
tools use real semantic responses; read calls batch with independent outcomes; results are
deterministic, bounded, paged, and honestly incomplete; name paths/IDs disambiguate;
cache hits are correct/observable; and disabled/unhealthy projects expose no executable
tools.

**Standalone rename gate:** Rename resolves one exact semantic target; validates a full
plan before authority; passes complete normalized scope to host policy; default standalone
host presents or serializes scope without a richer host; commits atomically with durable
rollback; applies no unsupported resource operation; preserves bases/encoding/line
endings; and synchronizes host/server/cache after commit.

**Standalone reliability/evidence gate:** Cancellation, timeout, crash, restart, and
shutdown are bounded; owned process trees are not orphaned in the matrix; every operation
has versioned evidence; cache evidence does not lie; truncation/gaps are explicit; and
typed errors/steering need no prose parsing.

**Standalone platform gate:** A platform is declared only after installer, fake-server,
real-server, lifecycle, security, cache, and rename suites pass there. Incomplete support
in another host or platform cannot block a verified standalone target.

Passing all six standalone gates completes standalone Flint Symbol Intelligence. A richer
embedding host may have a further reference-host gate: it must consume public Flint APIs,
maintain explicit per-project opt-in, expose tools only when ready, show full rename
scope, translate all host file mutations to `WorkspaceMutationEvent`, preserve tool
lifecycle/cancellation/evidence, and pass its own platform matrix. That host's gate is
separate by design and cannot make standalone Flint depend on it.
