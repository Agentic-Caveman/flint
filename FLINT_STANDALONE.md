# Flint Standalone

## Canonical Specification and Foundation Implementation Plan

**Status:** Canonical public source of truth
**Version:** 1
**Scope:** Complete standalone target contract plus the first executable foundation milestone
**Authority:** When another document, implementation note, or historical behavior conflicts with this file, this file wins.
**Time estimates:** Intentionally omitted. Build order is dependency-driven, not calendar-driven.

**Foundation status:** The `foundation-1` implementation is present in this repository and
the F1–F8 completion gate has been exercised. Part III is retained as the historical
implementation checklist; checked items record completed work, while the larger
`agent-shell-1` and product surfaces remain governed by the boundaries stated in Part I.

**Production-host decision (2026-10-20):** Part I now defines an operator-oriented
standalone default and explicitly configured governed-host profiles. The loopback-only,
workspace-contained `LocalHost` in Section 42.4 records the historical foundation contract.
Part I defines the production default and configured profiles. The standalone production host and policy selection
are now implemented. The versioned file format is defined in
[`docs/policy/host-policy-v1.md`](./docs/policy/host-policy-v1.md).
Generalized supervised approvals, interactive shell UX, and Symbol Intelligence remain
outside this standalone implementation.

This repository begins from one public contract. A developer must be able to understand,
implement, test, and embed Flint without access to any other product, repository, drive,
private note, or historical source tree.

Local extraction notes may accelerate implementation, but they are never normative.
Anything learned from them must first be expressed here as a host-neutral requirement,
public interface, or executable test.

---

# Part I — Product Contract

---

## 1. Mission

Flint is a first-party, agent-native command language and execution runtime for AI systems.

Its purpose is to let an agent express familiar Bash-like command intent while Flint owns the parts models are unreliable at handling themselves:

- parsing and expansion;
- cross-platform command semantics;
- filesystem and process access;
- capability discovery and acquisition;
- authorization and policy enforcement;
- secret handling;
- failure recovery guidance;
- child-process lifecycle;
- structured execution evidence;
- harness integration.

The long-term product test is simple:

> “What runtime should we use for agent execution?”
>
> “Flint.”

Flint is defined from the start as an independent runtime. Historical implementations
may inform private research, but they are not part of Flint's public boundary.

Flint succeeds when a developer can install it or embed it into any agent system and
receive the same dependable execution contract without importing host-specific
frameworks, application types, policy stores, or infrastructure.

---

## 2. Product Definition

Flint is all of the following:

1. **A Bash-like agent command language.**
   Familiar enough that coding models can use it without learning a proprietary tool syntax.

2. **An owned execution runtime.**
   Flint owns the lexer, parser, AST, expansion rules, builtins, execution planner, process supervisor, I/O broker, errors, and evidence model.

3. **A policy enforcement point.**
   Models propose effects. Flint describes and enforces those effects under the policy
   supplied by the embedding harness or standalone host. An operator-owned standalone
   invocation uses its documented operator policy; it is not automatically treated as
   an untrusted agent execution.

4. **A capability broker.**
   External executables are explicit, pinned, classified, and governed. Flint never silently falls through to the ambient `PATH`.

5. **A cross-platform compatibility layer.**
   The same agent intent must behave predictably on Windows, Linux, and macOS.

6. **An evidence-producing runtime.**
   Results include machine-readable proof of what ran, what was authorized, what changed, what failed, and what assurance level applies.

7. **An embeddable infrastructure component.**
   Rust applications use the native crate API. Any other harness uses the stable process protocol. Official adapters make common integrations easier without becoming the canonical boundary.

Flint is not a general replacement for Bash, PowerShell, Python, containers, or operating-system sandboxes. It is the execution layer designed specifically for AI-agent command workloads.

---

## 3. Non-Negotiable Invariants

### 3.1 No ambient shell

Flint never implements `run_command` by forwarding the command string to Bash, PowerShell, `cmd.exe`, `sh`, or another host shell.

External programs are spawned directly with an argument vector after Flint has parsed, expanded, classified, and authorized the command.

### 3.2 No silent `PATH` fallback

A command resolves to exactly one of:

- a Flint builtin;
- a host-provided or user-granted capability;
- a known capability requiring acquisition or approval;
- a deliberate policy denial;
- a genuinely unknown command.

The ambient `PATH` is never consulted at execution time.

### 3.3 Every denial teaches

Every denial carries a stable error code and, when a sanctioned alternative exists, a structured `steer` object.

An agent must never receive an unexplained dead end for behavior Flint knows how to classify.

### 3.4 Structure is deterministic

Models choose intent. Flint owns structural correctness:

- parsing;
- expansion order;
- command resolution;
- policy checkpoints;
- state transitions;
- process lifetime;
- output limits;
- evidence ordering;
- cancellation;
- cleanup.

### 3.5 Authorization is external to model authority

A command cannot grant itself access, mutate the control plane, approve its own capability request, weaken policy, alter evidence, or write the grant store.

Project configuration may request capability or policy scope. It may never grant it.

### 3.6 Hosts depend on Flint; Flint never depends on hosts

No core Flint crate may import an embedding application's framework, stores, events,
agent types, task records, or security modules.

Every embedding application integrates through public host interfaces.

### 3.7 Evidence does not overclaim

Flint distinguishes what it can prove from what it can only observe.

A first-party builtin can produce semantic effect evidence. An opaque external executable cannot be represented as fully brokered merely because Flint launched it.

### 3.8 Fail closed without becoming useless

Unclear authority fails closed. Missing command coverage does not masquerade as security policy. Known alternatives and acquisition paths remain visible.

### 3.9 No invisible retries of side effects

Flint never automatically repeats a command that may have produced an external effect.

Safe internal retries, such as reopening a read-only metadata handle, must be explicitly bounded and recorded.

### 3.10 Offline core

Parsing, builtins, local filesystem work, validation, capability inspection, evidence verification, and documented core workflows function without internet access.

### 3.11 Security is configurable host authority, not a universal restriction

Flint exposes granular effect enforcement to AI harnesses. A host can allow Flint
command execution while independently denying network egress, limiting reads or
writes, or requiring approval for a particular effect. The same parser, builtin
implementations, I/O brokers, and evidence machinery serve operator and governed
hosts; neither profile may bypass an effect check inside Flint-controlled operations.

Direct standalone operator use has a different default authority source: the human
invokes Flint under their operating-system account. In its **operator** profile,
Flint adds no mandatory workspace confinement, no loopback-only network restriction,
and no prompt merely to reapprove that invocation. Flint's language, capability
resolution, resource, integrity, and control-plane invariants still apply; this is
not an ambient-shell or arbitrary-executable bypass.

A terminal, TTY, user-controlled flag, or `flint run` subprocess does **not** prove
human authorship. Agent integrations must select their policy through a trusted
host-controlled entry point; an agent must not be able to switch its restricted
session into operator mode through a script, project file, or model-callable option.
The host is responsible for preventing an uncontained agent from independently
launching an unrestricted operator CLI as an escape path. See Sections 17.6-17.8,
23.1, and 42.4.

---

## 4. Primary Users and Required Journeys

### 4.1 Standalone developer

A developer installs Flint, opens a terminal, and runs:

```text
flint run 'find src -name "*.rs" | xargs grep -n TODO'
```

The command behaves consistently on a supported Windows, Linux, or macOS machine.

Ordinary direct CLI invocation uses the operator profile: network and filesystem
effects are permitted to the extent allowed by the operating system and Flint's
intrinsic safety/verification contracts, without redundant permission prompts.
An operator may deliberately select a locked, supervised, headless, or bounded
workspace/network policy to test the same runtime under harness-style limits.

The developer can inspect:

```text
flint explain last-error
flint evidence show last
flint capabilities list
flint doctor
```

### 4.2 Embedded Rust host

A Rust application constructs a runtime with custom policy, capability, secret, and evidence providers, executes commands asynchronously, consumes typed events, and cancels executions without launching a separate daemon.

### 4.3 Non-Rust agent harness

A TypeScript, Python, Go, Java, .NET, or other harness launches:

```text
flint serve --stdio
```

It negotiates protocol versions, opens a session, executes commands, receives streamed events, answers approval requests, and obtains a structured final result.

No language-specific native binding is required.

### 4.4 MCP-compatible harness

An optional `flint mcp` adapter exposes the stable Flint execution contract through MCP. MCP is an adapter, not Flint’s internal API and not its only interoperability path.

### 4.5 Headless CI or server

A CI runner or server supplies a predeclared policy and capability lock, runs noninteractively, and fails with a typed `approval_required` or `capability_required` result instead of hanging for input.

### 4.6 Air-gapped operator

The operator installs a signed offline bundle, uses only builtins and preloaded capabilities, disables network acquisition, and verifies all artifacts locally.

### 4.7 Product host

A product host implements public interfaces for permissions, protected boundaries,
secrets, capability acquisition, execution-stream routing, and correlation. It receives
no private Flint internals.

---

## 5. Supported Platforms

The release pipeline must produce and verify first-party artifacts for:

- Windows x86-64;
- Windows ARM64;
- Linux x86-64 using glibc;
- Linux ARM64 using glibc;
- Linux x86-64 static or musl-compatible portable build where dependencies permit;
- macOS x86-64;
- macOS ARM64.

Platforms are tiered:

- **Tier 1 — release-gating:** Windows x86-64, Linux x86-64 (glibc), macOS ARM64. Full CI, installer verification, and clean-machine acceptance tests gate every stable release.
- **Tier 2 — built and smoke-tested:** Windows ARM64, Linux ARM64 (glibc), the Linux portable/musl build, macOS x86-64. Artifacts are produced and smoke-tested. A Tier 2 platform is promoted to Tier 1 when demand and CI capacity justify the full gate.

A release must publish an explicit compatibility matrix stating each platform’s tier. “Cross-platform” never means untested best effort; a Tier 2 artifact is labeled as such and never implied to carry Tier 1 guarantees.

### Platform requirements

- No WSL requirement on Windows.
- No Bash installation requirement on Windows.
- No administrator/root requirement for portable or per-user installation.
- UTF-8 is the default textual interchange format.
- Native process arguments preserve the operating system’s argument model.
- Non-UTF-8 output is retained as bytes and represented losslessly in the protocol.
- Platform-specific execution behavior is isolated behind internal OS adapters.
- Platform differences that cannot be normalized are exposed as capabilities or assurance differences, never hidden.

---

## 6. Repository and Crate Architecture

The standalone repository is a Cargo workspace.

```text
flint/
├── Cargo.toml
├── crates/
│   ├── flint-core/
│   ├── flint-runtime/
│   ├── flint-protocol/
│   ├── flint-cli/
│   ├── flint-oracle/
│   └── flint-testkit/
├── adapters/
│   ├── flint-mcp/
│   ├── typescript/
│   └── python/
├── registry/
│   ├── known-commands.json
│   ├── builtin-compatibility.json
│   └── steer-table.json
├── corpus/
│   ├── schema/
│   ├── frozen/
│   ├── fixtures/
│   └── reports/
├── docs/
│   ├── language/
│   ├── embedding/
│   ├── protocol/
│   ├── policy/
│   ├── security/
│   └── compatibility/
├── examples/
│   ├── rust-host/
│   ├── stdio-host/
│   ├── typescript-agent/
│   ├── python-agent/
│   └── headless-ci/
└── packaging/
    ├── winget/
    ├── homebrew/
    ├── deb/
    ├── rpm/
    ├── container/
    └── install-script/
```

### 6.1 `flint-core`

Pure, host-neutral language machinery:

- lexer;
- parser;
- AST;
- source spans and stable node IDs;
- expansion;
- language validation;
- builtin definitions and semantics;
- structured errors and steering types;
- execution-plan types;
- path and argument normalization;
- language-profile metadata.

`flint-core` may not perform host I/O, spawn processes, read user configuration, emit UI events, or know about installation.

### 6.2 `flint-runtime`

Execution and governance:

- runtime builder and public Rust API;
- execution sessions;
- I/O broker;
- process supervisor;
- capability manifest and resolver interfaces;
- authorization requests;
- approval suspension and resumption;
- secret handles;
- network broker;
- resource limits;
- event stream;
- evidence bundles;
- platform adapters;
- default local host implementation.

### 6.3 `flint-protocol`

Stable cross-process contract:

- request, response, event, error, and evidence schemas;
- JSON Schema generation;
- protocol negotiation;
- framing;
- compatibility tests;
- generated TypeScript types;
- generated Python models.

This crate may depend on serializable public types, not runtime internals.

### 6.4 `flint-cli`

User-facing executable:

- `run`;
- `script`;
- `check`;
- `serve`;
- `mcp`;
- `capabilities`;
- `policy`;
- `evidence`;
- `doctor`;
- `init`;
- `trust`;
- `config`;
- `completion`;
- `version`.

### 6.5 `flint-oracle`

Differential and Flint-specific conformance runner. It must execute without an
embedding application or application framework.

### 6.6 `flint-testkit`

Utilities for host and adapter authors:

- in-memory policy engine;
- fake approval broker;
- fixture workspace;
- deterministic clock;
- fake capability resolver;
- event recorder;
- assertion helpers;
- protocol compliance harness.

### 6.7 Adapters

Adapters depend on Flint. Flint does not depend on adapters.

Product-specific adapters remain in their owning repositories unless a component is
host-neutral and belongs in the public adapter contract.

### 6.8 Dependency direction

```text
flint-core
    ↑
flint-runtime
    ↑
flint-cli

flint-core + public runtime types
    ↑
flint-protocol
    ↑
stdio / MCP / language clients

Embedding hosts
    ↓
public Flint APIs only
```

No circular dependencies. No feature flag may reverse this direction.

---

## 7. Public Rust API

The Rust API is asynchronous and event-driven.

End-state usage shape; the exact foundation API is fixed in Section 42:

```rust
let runtime = FlintRuntime::builder()
    .policy_engine(policy)
    .approval_broker(approvals)
    .capability_resolver(capabilities)
    .secret_provider(secrets)
    .evidence_sink(evidence)
    .event_sink(events)
    .build()?;

let execution = runtime.execute(ExecutionRequest {
    script: r#"git status | head -n 20"#.into(),
    cwd: workspace.into(),
    session_id: None,
    stdin: StdinSource::Closed,
    limits: ExecutionLimits::default(),
    context: ExecutionContext::default(),
}).await?;

let result = execution.wait().await?;
```

### 7.1 Narrow host interfaces

Flint must not expose one unbounded “god host” interface. The minimum host-facing interfaces are:

```rust
trait PolicyEngine {
    async fn evaluate(
        &self,
        request: AuthorizationRequest,
    ) -> Result<PolicyDecision, HostError>;
}

trait ApprovalBroker {
    async fn request(
        &self,
        request: ApprovalRequest,
    ) -> Result<ApprovalDecision, HostError>;
}

trait CapabilityResolver {
    async fn inspect(
        &self,
        request: CapabilityRequest,
    ) -> Result<CapabilityResolution, HostError>;
}

trait SecretProvider {
    async fn materialize(
        &self,
        request: SecretMaterializationRequest,
    ) -> Result<SecretMaterialization, HostError>;
}

trait EvidenceSink {
    async fn append(
        &self,
        event: EvidenceEvent,
    ) -> Result<(), HostError>;
}

trait EventSink {
    async fn emit(
        &self,
        event: RuntimeEvent,
    ) -> Result<(), HostError>;
}
```

Interfaces may be combined by convenience adapters, but their responsibilities remain separate.

### 7.2 `ExecutionRequest`

Required fields:

- script or prevalidated AST;
- working directory;
- execution/session identifier;
- stdin policy;
- environment additions or secret references;
- resource limits;
- policy context;
- correlation metadata;
- requested language profile;
- requested capability lock;
- output retention policy.

### 7.3 `ExecutionResult`

Required fields:

- execution ID;
- runtime outcome;
- shell exit code;
- native exit status when available;
- stdout and stderr descriptors;
- truncation markers;
- start and finish timestamps;
- duration;
- evidence bundle reference or inline bundle;
- applied language profile;
- applied policy profile;
- assurance summary;
- terminal error, when execution did not complete normally.

A nonzero command exit is a completed command result, not automatically a Flint runtime error.

### 7.4 Execution handle

The handle supports:

- event subscription;
- cancellation;
- stdin delivery when explicitly enabled;
- approval response routing;
- waiting for completion;
- current-state inspection.

---

## 8. Cross-Process Protocol

The canonical non-Rust integration is versioned JSON-RPC over standard input/output using explicit message framing. Newline-delimited JSON is not sufficient because command output and payloads may contain arbitrary newlines.

### 8.1 Required methods

- `initialize`
- `runtime.describe`
- `session.open`
- `session.close`
- `execution.validate`
- `execution.start`
- `execution.cancel`
- `execution.status`
- `approval.respond`
- `capability.list`
- `capability.inspect`
- `capability.resolve`
- `capability.revoke`
- `policy.describe`
- `evidence.get`
- `evidence.verify`
- `shutdown`

### 8.2 Required events

- `execution.state_changed`
- `execution.stdout`
- `execution.stderr`
- `execution.command_started`
- `execution.command_finished`
- `execution.effect_requested`
- `execution.effect_authorized`
- `execution.effect_denied`
- `execution.approval_required`
- `execution.capability_required`
- `execution.capability_resolved`
- `execution.resource_warning`
- `execution.cancelled`
- `execution.completed`
- `execution.failed`
- `evidence.appended`

### 8.3 Initialization negotiation

The handshake reports:

- Flint runtime version;
- protocol versions supported;
- language profiles supported;
- evidence schema versions;
- capability-manifest schema versions;
- operating system and architecture;
- enabled runtime features;
- containment providers available;
- maximum message size;
- transport limits.

A client selects mutually supported versions. Incompatibility fails before execution.

### 8.4 Correlation and ordering

Every request, execution, command node, pipeline, approval, capability request, and evidence event carries a stable ID.

Events within one execution have a monotonically increasing sequence number. Consumers never infer order from timestamps alone.

### 8.5 Binary data

Non-UTF-8 output and binary streams use explicit byte payloads or content-addressed spool references. They are never silently decoded with replacement characters and treated as authoritative text.

### 8.6 Daemon transport

An optional local daemon may expose the same protocol over:

- Windows named pipes;
- Unix domain sockets on Linux and macOS.

No network listener is enabled by default. Remote transport, authentication, and multi-tenant service operation are separate host concerns.

---

## 9. CLI Contract

### 9.1 Command execution

```text
flint run 'command'
flint run --json 'command'
flint script path/to/script.flint
flint script --check path/to/script.flint
```

`flint run` is noninteractive by default. Stdin is closed unless explicitly supplied.
"Noninteractive" here describes the input channel, **not** the default authorization
profile. Direct standalone `flint run`, including `--json` and scripted invocation,
uses the operator profile unless trusted operator configuration selects otherwise.
Protocol/agent-facing services follow the separate governed-host rule in Section 17.8.

Production-host policy selection is explicit and inspectable. The target CLI includes
`--policy-profile <operator|locked|supervised|headless|trusted-workspace>` and an
optional trusted `--policy-file <ABSOLUTE_PATH>` for effect rules. The exact effective
profile, authority source, filesystem scope, network rules, and approval behavior
must be observable through `flint policy show` (human and JSON modes). A malformed
or unreadable explicitly selected policy fails visibly; it never falls back to the
permissive operator profile. These flags and `policy show` are implemented; selecting
`supervised` currently returns typed `approval_required` before execution because the
generalized trusted approval responder is not implemented.

### 9.2 Validation and explanation

```text
flint check 'command'
flint check path/to/script.flint
flint explain last-error
flint explain --code capability_denied
flint describe --json
```

### 9.3 Capability management

```text
flint capabilities list
flint capabilities inspect git
flint capabilities resolve ffmpeg
flint capabilities grant /absolute/path/to/tool
flint capabilities revoke ffmpeg
flint capabilities verify
flint capabilities export
flint capabilities import
```

A project can declare required capabilities. Only an operator or host can grant them.

### 9.4 Policy inspection

```text
flint policy show
flint policy test 'rm -rf build'
flint policy validate flint-policy.toml
```

`policy test` performs classification and reports the expected decision without executing.

### 9.5 Evidence

```text
flint evidence show last
flint evidence export <execution-id>
flint evidence verify <bundle>
flint evidence prune
```

### 9.6 Integration

```text
flint serve --stdio
flint mcp
flint completion powershell
flint completion bash
flint completion zsh
```

### 9.7 Setup and diagnostics

```text
flint init
flint trust
flint untrust
flint doctor
flint config show
flint config validate
flint version --verbose
```

### 9.8 Exit behavior

JSON output is the canonical automation interface.

Human CLI mode returns the executed script’s shell exit code when execution reached the script. Pre-execution Flint failures use documented runtime exit codes. The result always distinguishes:

- command failure;
- Flint validation failure;
- denial;
- approval required;
- capability required;
- timeout;
- cancellation;
- internal failure.

---

## 10. Execution Lifecycle

Every execution follows a backend-owned state machine:

```text
received
→ parsing
→ validated
→ static_preflight
→ awaiting_authorization
→ resolving_capabilities
→ ready
→ running
→ completing
→ completed

Terminal alternatives:
denied
capability_required
failed
timed_out
cancelled
```

### 10.1 Parse before effect

Flint parses the complete submitted script before performing any effect.

Unsupported syntax is rejected with source span, construct name, error code, and steer when available.

### 10.2 Static preflight

Static preflight identifies:

- command names visible before expansion;
- syntactic redirections;
- obvious path effects;
- requested network operations;
- required capabilities;
- unsupported constructs;
- control-plane targets;
- resource declarations.

Static preflight is advisory for dynamic values. It never replaces runtime gating.

### 10.3 Dynamic re-gating

Flint re-evaluates authority after:

- variable expansion;
- command substitution;
- glob expansion;
- path normalization;
- alias translation;
- capability resolution;
- redirection-target expansion.

An innocuous source token cannot expand into an unauthorized effect and bypass policy.

### 10.4 Execution planning

The parsed AST becomes an execution plan with:

- stable node IDs;
- pipeline IDs;
- command resolution status;
- declared effects;
- required policy decisions;
- expected assurance level;
- resource limits;
- output routes.

### 10.5 Approval suspension

When approval is needed, the execution enters `awaiting_authorization`.

The approval request is:

- bound to one execution;
- bound to the normalized effect;
- single use;
- expiring;
- non-transferable;
- cryptographically or structurally protected by the host transport.

A changed command or changed target invalidates the approval.

### 10.6 Completion

Completion finalizes output streams, process-tree cleanup, evidence hashes, resource measurements, and terminal state before returning the result.

### 10.7 Crash recovery

The standalone CLI does not claim to resume arbitrary partially executed scripts after a process crash.

The evidence store records the last durable event and marks the execution `interrupted`. Hosts may decide whether a new execution is safe. Flint does not replay it automatically.

---

## 11. Execution Sessions

### 11.1 Ephemeral execution

Default mode. Each request starts with explicit cwd and environment, then disappears after completion.

### 11.2 Named session

A host may open a session that retains:

- current working directory;
- exported environment values that are not secret material;
- shell options;
- function definitions supported by the active language profile;
- session-scoped capability grants;
- execution history references.

Commands within one session are serialized unless the host explicitly opens independent lanes.

### 11.3 Session restrictions

- No unmanaged background jobs.
- No orphan processes after session close.
- Secret values are not persisted in session state.
- Session state is not restored after runtime restart unless a host explicitly serializes safe state.
- A session cannot carry an approval into another session unless the grant scope explicitly permits it.

---

## 12. Flint Agent Shell Language Contract

Flint’s language is called **Flint Agent Shell**.

It is Bash-like, not “Bash-compatible” without qualification. Every construct is classified as:

- `bash_compatible`;
- `flint_divergence`;
- `unsupported_with_steer`;
- `policy_denied`.

A versioned language profile defines the exact contract.

### 12.1 Required profile: `agent-shell-1`

The first stable standalone profile must support the high-frequency command language observed in real agent corpora.

#### Command structure

- simple commands;
- assignments;
- command lists separated by newline or `;`;
- pipelines using `|`;
- logical lists using `&&` and `||`;
- pipeline negation using `!`;
- grouping required by the frozen corpus;
- comments;
- line continuation.

#### Quoting and expansion

- single quotes;
- double quotes;
- backslash escaping;
- common ANSI-C quoting where corpus evidence requires it;
- variable expansion;
- common parameter defaults such as `${VAR:-value}`;
- assignment defaults such as `${VAR:=value}`;
- alternate-value and required-value parameter forms;
- string length;
- tilde expansion;
- field splitting;
- globbing;
- arithmetic expansion;
- command substitution using `$(...)`;
- backtick compatibility normalized to command substitution;
- deterministic expansion order.

#### Redirection

- stdin and stdout redirection;
- append redirection;
- stderr redirection;
- descriptor duplication such as `2>&1`;
- combined stdout/stderr where explicitly supported;
- `/dev/null` as a virtual endpoint on every platform;
- here-documents;
- here-strings only if included in the frozen profile;
- redirection order matching the compatibility contract.

#### Control flow

The stable standalone profile must support the control flow commonly emitted by coding agents:

- `if` / `elif` / `else`;
- `for`;
- `while`;
- `until`;
- `case`;
- `break`;
- `continue`;
- functions;
- `return`;
- `set -e`;
- `set -u`;
- `set -x`;
- `set -o pipefail`.

The implementation must specify exact semantics and differential tests. It may not accept syntax and then approximate behavior silently.

`set -e` is deliberately classified `flint_divergence`, not `bash_compatible`. Bash’s errexit exceptions — call-site-dependent suppression inside function bodies invoked from conditionals, `local` and assignment masking of command-substitution failures, version-dependent subshell inheritance — are human-legacy footguns that mislead an agent about fail-fast behavior. Flint’s `set -e` follows coherent documented rules: a command failure not consumed by an explicit conditional context aborts the execution uniformly. The divergence carries a stable identifier, dedicated fixtures in the divergence oracle, and documentation of exactly where Bash differs. Replicating Bash’s errexit corner cases is explicitly not a conformance target for the differential oracle.

#### Script composition

- `source` and `.` may load another Flint script only through the filesystem broker;
- sourced files are parsed and gated as Flint, never forwarded to another shell;
- `source` and `.` may re-enter an active file, directly or indirectly, without a source-specific nesting limit;
- each load is subject to existing authorization checks; sourced execution shares the enclosing request's cancellation and resource safeguards;
- the source path and resulting AST hash appear in evidence.

### 12.2 Deliberate divergences

Required divergences include:

- unquoted Windows drive paths preserve backslashes;
- virtual device endpoints behave consistently across platforms;
- directory iteration and glob ordering are deterministic;
- locale defaults are stable;
- unsupported shell escapes fail structurally;
- interactive job control is not inferred from shell syntax;
- environment inheritance is sanitized rather than ambient.

Every divergence has:

- a stable identifier;
- documentation;
- dedicated conformance fixtures;
- a machine-readable description returned by `runtime.describe`.

### 12.3 Permanent unsupported or policy-gated areas

The default profile does not silently implement:

- `eval`;
- arbitrary host-shell escape;
- `sudo` or privilege elevation;
- mount operations;
- kernel or device manipulation;
- unmanaged background job control;
- process substitution unless a future profile defines it;
- loading arbitrary Bash scripts as if they were Flint scripts;
- self-modification of Flint policy, grants, or evidence.

Unsupported constructs receive a typed error and sanctioned alternative where one exists.

### 12.4 Parser guarantees

- Source offsets are retained.
- AST node IDs are stable within an execution.
- The parser never recovers by discarding unknown syntax and continuing.
- A partially parsed script never executes.
- Validation and execution use the same parser and language profile.
- Formatting differences do not alter policy classification unexpectedly.

### 12.5 Unsupported shell semantics and external capabilities

Flint distinguishes unsupported language behavior from a missing external
executable capability. Shell syntax and shell-state/control forms such as
`command`, `read`, `exit`, `eval`, `set`, `source`, and `[[` must not be treated
as grantable external programs merely because they are absent from the active
profile's builtin registry. When the requested shell semantics are unsupported,
the result is `unsupported_construct`, with a rewrite or supported alternative
where one exists; it must not carry a `request_capability` steer or imply that
a user grant can implement the missing semantics. Listing a form here does not
require that Flint implement it or override an explicit prohibition elsewhere.

Classification applies wherever commands are dispatched, including later list
and pipeline commands, substitutions, expanded command names, and nested `xargs`
invocations. A first-word-only syntax check is insufficient. PowerShell and DOS
compatibility forms follow their documented alias or refusal contracts rather
than automatically becoming executable acquisition requests.

Ordinary external utilities remain eligible for explicit capability resolution.
For example, a missing internal `sed` or `awk` implementation does not make a
configured external executable invalid. Unsupported options or programs within
an implemented builtin retain that builtin's documented refusal behavior;
builtins do not silently fall back to external executables.

An unresolved ordinary command without executable or acquisition evidence must
receive an honest unknown-command outcome without an acquisition steer. It must
not be classified as a known external capability merely because a registry lookup
missed. Internal capability-key spelling constraints must not turn ordinary
command input into a malformed-metadata error; validation of actual capability
records remains required. Explicit grants and host-provided resolution retain
their authority boundaries. This contract introduces neither ambient PATH
discovery nor automatic execution through PowerShell.

**PowerShell boundary.** The frozen recognized cmdlet heads (`Get-ChildItem`,
`Get-Content`, `Get-Location`, `Select-String`, `ForEach-Object`, `Get-Date`,
`Out-String`, `Select-Object`, `Start-Process`) are compatibility forms: they
are refused before resolution with a supported-alternative steer where one
exists, matching PowerShell's case-insensitive cmdlet convention. The
PowerShell *hosts* are genuine executables: `powershell.exe`, `powershell`,
and `pwsh` remain ordinary external capability candidates whatever their
casing or executable suffix — unconfigured they receive the unknown-command
outcome, and an explicit grant executes them. Arguments containing PowerShell
syntax never change a host's classification, and a host's presence never
reclassifies a cmdlet head.

**DOS/CMD boundary.** The cmd.exe internal commands recognized as
compatibility aliases — `move`, `ren`, `rename`, `copy`, `del`, `erase`, `md`,
and `dir` — are recognized compatibility forms: they are refused before
resolution with a steer to the Flint builtin that covers the request
(`mv`, `mv`, `mv`, `cp`, `rm`, `rm`, `mkdir`, `ls` respectively), case
insensitively as CMD requires. C56 owns executing those aliases; the refusal
pins the classification boundary until then. `findstr` is deliberately outside
this set: it ships as a real Windows executable (`System32\findstr.exe`), so it
keeps its external-candidate classification — unconfigured it is an ordinary
unknown command, and an explicit grant executes it. Ambient PATH content must
never flip either side of this boundary: a `dir.exe` or `rename.exe` supplied
by a Git-for-Windows or MSYS2 installation does not make a cmd-internal verb an
executable, and the absence of such entries does not make `findstr` a refusal.
An explicit grant cannot reclassify a recognized shell, PowerShell, or DOS
form; grants rescue only genuine external names.

**Implementation status (2026-09-26):** This is the intended contract, not a claim
of completed foundation coverage. The 2026-09-07 source inspection and CLI probe
found that unconfigured shell/control forms, the PowerShell heads above, and
ordinary unknown names all reached capability resolution as
`capability_required` with `request_capability`. That misclassification is
corrected: shell/control forms and the frozen PowerShell heads are refused
before resolution, the DOS/CMD boundary above is pinned, and ordinary unknown
names receive the honest unknown-command outcome. Final diagnostic/steer
convergence and cross-side parity remain C15 work, and broader corpus-driven
cmdlet inventory belongs to later acceptance batches. The target builtin
families below remain distinct from the implemented foundation builtin list in
section 43.

---

## 13. Builtin Strategy

First-party builtins are preferred when owning semantics materially improves safety, portability, evidence, or agent recovery.

### 13.1 Required builtin families

#### Shell and state

`:`, `true`, `false`, `echo`, `printf`, `pwd`, `cd`, `export`, `unset`, `set`, `shift`, `read`, `source`, `.`, `return`, `break`, `continue`, `command`, `type`, `which`, `env`.

Interactive `read` requires explicit stdin support. It never hangs on closed stdin.

#### Files and directories

`cat`, `ls`, `mkdir`, `rm`, `cp`, `mv`, `touch`, `head`, `tail`, `wc`, `find`, `xargs`, `basename`, `dirname`, `realpath`, `readlink`, `stat`, `du`, `df`.

#### Text and data

`sort`, `uniq`, `grep`, `sed`, `awk`, `cut`, `tr`, `tee`, `diff`, `nl`, `rev`, `paste`, `comm`, `seq`.

`awk` and `sed` are languages, not option sets. Their required scope is the corpus-derived program subset — the program shapes agents demonstrably emit (field projection, `NR`/`NF` conditions, and pattern-action print/sum forms for `awk`; substitution, `-n`/`p` selection, and line addressing for `sed`) — published as an exact contract in the same manner as the `jq` compatibility subset. Program forms outside the published subset fail with `unsupported_construct` and a steer. Full POSIX or GNU language conformance is explicitly not the requirement; the corpus governs subset growth.

#### Conditions and time

`test`, `[`, supported `[[ ... ]]` profile, `sleep`, `date`, `timeout`.

#### Integrity and archives

`sha256sum`, `md5sum`, `tar`, `zip`, `unzip`.

Archive builtins enforce:

- path traversal protection;
- extraction-root authorization;
- decompression-size limits;
- file-count limits;
- symlink policy;
- overwrite policy;
- evidence for every extracted or created path.

#### Network

`fetch` with `curl` and `wget` compatibility aliases for the corpus-derived subset.

#### Process inspection

`ps` and `kill` are scoped to Flint-owned process trees by default.

#### Structured data

Flint must provide a first-party structured-data path sufficient for common JSON inspection and transformation.

This may be:

- a `json` builtin with a documented query/update language;
- a corpus-derived `jq` compatibility subset translating into `json`;
- or both.

A common `jq` invocation must not become an unsteered dead end.

### 13.2 Builtin compatibility

Each builtin publishes:

- supported options;
- unsupported options;
- compatibility class;
- platform divergences;
- effect classification;
- output contract;
- exit-code contract;
- evidence contract.

Unknown options fail with `unsupported_option` and a steer listing the supported subset.

### 13.3 No false compatibility

A builtin alias such as `curl`, `wget`, or `jq` may only claim the exact subset it implements. It must not accept and ignore unsupported flags.

---

## 14. Filesystem Broker

All first-party filesystem effects go through the broker.

### 14.1 Path model

A path is represented with:

- original user/model text;
- detected path style;
- normalized lexical form;
- canonical host path when resolution is authorized;
- workspace-relative form when applicable;
- symlink/junction resolution state;
- host-execution form: the spelling handed to the operating system.

#### 14.1.1 Canonical form is for deciding, not for executing

The canonical host path exists to answer identity questions — is this the same
path, does it resolve inside the workspace, did the target change between the
authorization and the operation. It is not automatically the spelling an
operating system accepts.

Two rules follow, and they are separate:

1. **Identity and authorization use the canonical form, always.** Containment
   comparisons, grant keys, effect fingerprints, and re-checks at operation time
   all read the canonical path. Nothing may weaken canonicalization to make a
   downstream consumer happy.

2. **Anything handed to the operating system uses the host-execution form.**
   Working directory, `argv`, and process arguments that name a path
   (`git -C <dir>`, `--config <file>`) are converted at the boundary, at the
   moment of the call, after every authorization decision has already been made
   on the canonical form.

On Windows the two differ: canonicalization returns the extended-length
`\\?\` form, and a process launched with that as its working directory
inherits a string many runtimes cannot resolve relative paths against. The
failure is silent — the process starts normally and then misreports the fault
as a missing file or a corrupt dependency tree, never as a bad working
directory. A conversion that is skipped therefore does not surface as a spawn
error; it surfaces as an unrelated bug in the child.

Two consequences that are easy to get backwards:

- Converting early — canonicalizing less, or storing the execution form —
  breaks identity. Two spellings of one directory stop comparing equal, and
  containment silently weakens. The conversion belongs at the boundary and
  nowhere else.
- Mixing forms in a single comparison fails closed on some platforms and open
  on others. A containment check must normalize both sides to the canonical
  form before comparing; it may never compare a canonical root against an
  unnormalized candidate.

A host is conformant only if a process it launches never observes a working
directory in canonical extended-length form. This is a testable property and
must be asserted, not documented.

### 14.2 Authorization points

Authorization occurs after dynamic expansion and immediately before the operation.

The broker rechecks the target at operation time to defend against symlink or junction swaps.

### 14.3 Effect types

At minimum:

- metadata read;
- file read;
- directory listing;
- file create;
- file overwrite;
- file append;
- directory create;
- copy;
- rename;
- delete;
- recursive delete;
- archive extract;
- permission or ownership change where supported;
- temporary-file creation.

### 14.4 Workspace boundaries

The runtime supports:

- read roots;
- write roots;
- denied roots;
- protected control-plane roots;
- temporary roots;
- per-effect policy.

A cwd is not automatically a write grant.

These are **available restrictions**, not universal restrictions on a human
operator. The operator profile authorizes normal filesystem operations under the
user's OS access rights without a mandatory workspace-root allowlist. In a
governed profile, cwd never grants extra read/write authority and all declared
paths must satisfy the host's configured roots and per-effect rules. Archive
sources and destinations follow the same selected policy; archive safety checks
are never disabled by the operator profile.

### 14.5 Control-plane isolation

Governed hosts store policy, capability grants, evidence, and signing material
outside execution-authorized roots. The operator host likewise separates its
control-plane state from ordinary project data; OS-level ownership does not
make a Flint command an authority to approve itself or silently alter the
active execution's policy. Deliberate operator administration uses the trusted
configuration/grant interface or independent OS administration, not a script's
self-grant request.

Flint commands cannot modify those locations through builtins.

An opaque external process receives an assurance downgrade unless OS containment prevents control-plane access.

### 14.6 Temporary workspaces

Executions may request isolated temporary directories.

The runtime records:

- creation;
- path;
- quota;
- cleanup result;
- retained artifacts.

Cleanup failure is visible and never silently ignored.

### 14.7 File evidence

For authorized mutations, evidence may include:

- path;
- operation;
- byte count;
- pre- and post-operation hashes when practical;
- metadata changes;
- truncation or partial-write status;
- rollback availability supplied by the host.

Flint does not claim rollback merely because it recorded a mutation.

---

## 15. Process Supervisor

Every external process is launched by the process supervisor, never by a shell.

### 15.1 Process ownership

The supervisor owns:

- executable resolution;
- argument vector;
- cwd;
- environment;
- stdio;
- process-group or job-object membership;
- timeout;
- cancellation;
- descendant cleanup;
- exit observation;
- resource measurement.

### 15.2 Platform containment primitives

At minimum:

- Windows Job Objects for process-tree ownership and termination;
- process groups and available kernel primitives on Linux;
- process groups and supported lifecycle controls on macOS.

Stronger containment providers are separate from basic process ownership.

### 15.3 No orphan guarantee

When Flint reports an execution cancelled, timed out, or completed, no process that Flint owns may remain unintentionally alive.

If cleanup cannot be proven, the result is `cleanup_incomplete`, not success.

### 15.4 Resource limits

Configurable limits include:

- wall-clock duration;
- CPU time where measurable;
- memory;
- process count;
- stdout bytes;
- stderr bytes;
- combined output bytes;
- open files where supported;
- temporary storage;
- archive expansion;
- network response size.

Limits are applied before execution where the platform permits and monitored during execution otherwise.

### 15.5 Output streaming and backpressure

- stdout and stderr stream independently;
- output is never accumulated without bounds;
- slow consumers trigger spool-to-disk or backpressure according to policy;
- truncation is explicit;
- a hash of the full observed stream may continue after presentation truncation;
- binary output remains lossless.

### 15.6 Stdin and interactive programs

Default stdin is closed.

Supported modes:

- closed;
- fixed bytes;
- streamed pipe;
- explicit PTY.

A tool that requires input when no input channel exists returns `interactive_input_required` or reaches its own bounded timeout. Flint does not hang forever.

PTY use requires explicit host authorization because it changes behavior and observability.

### 15.7 Signals and cancellation

Cancellation is idempotent.

The supervisor attempts graceful termination for a bounded interval, then forcefully terminates the owned tree. Every step is evidenced.

### 15.8 External shell capabilities

`bash`, `sh`, `pwsh`, `powershell`, and `cmd` are not ordinary capabilities.

A host may deliberately enable an `opaque_shell` capability, but:

- it is disabled by default;
- it requires explicit high-risk policy;
- Flint reports opaque assurance;
- Flint cannot claim AST-level governance inside the nested shell;
- the nested shell’s output is marked untrusted external output;
- the execution evidence records the loss of semantic control.

---

## 16. Capability System

### 16.1 Capability identity

A capability record includes:

- command name;
- absolute executable path;
- executable digest;
- version;
- platform and architecture;
- argument encoding;
- source or installer;
- risk class;
- assurance class;
- semantic adapter;
- declared child capabilities;
- network expectations;
- filesystem expectations;
- grant scope;
- grant provenance;
- verification timestamp.

### 16.2 Resolution order

1. builtin;
2. project-required capability resolved through machine grants;
3. session grant;
4. machine grant;
5. known-command registry entry requiring action;
6. unknown command.

There is no ambient fallback.

### 16.3 Known-command registry

The shipped registry is signed release data, not an executable package manager.

It describes common commands such as:

- source-control tools;
- language runtimes;
- compilers;
- package managers;
- media tools;
- container tools;
- cloud CLIs;
- database clients;
- formatters and linters.

Registry entries contain possible acquisition sources by platform, risk classification, expected executable names, and steering text.

Registry presence does not grant execution.

### 16.4 Capability airlock

When a known but unavailable command is requested:

1. Flint emits `capability_required`.
2. The host presents or handles available resolution choices.
3. The operator may resolve an existing absolute executable, invoke an approved installer provider, deny once, or deny persistently.
4. Flint verifies the executable.
5. The capability is pinned.
6. The original execution may resume only if the approval and execution context remain valid.

“Remains valid” is defined narrowly for the first stable release: a suspended execution may resume only when the suspension occurred before any effect was performed — during static preflight or initial capability resolution. An execution suspended after any effect has occurred terminates with `capability_required`; the agent re-runs the command once the capability is granted. Mid-pipeline resumption is a possible future extension, never an implicit behavior.

### 16.5 Capability drift

Before use, Flint verifies capability identity according to policy.

A digest, path, signing identity, or version drift produces `capability_drift`.

Flint does not silently execute the changed binary.

### 16.6 Capability dependencies

Capabilities may declare child tools they legitimately invoke.

The sanitized `PATH` contains only Flint-managed shims for granted child capabilities.

A capability dependency does not inherit arbitrary execution authority.

Dependency shims are bounded by declarability. Package managers and build tools whose child-spawn closure is unbounded by design — `npm` lifecycle scripts, `cargo` build scripts, `pip` source builds — are not governed by shim enumeration. They execute as Level D opaque capabilities with declared network expectations, and stronger containment providers, not shim enumeration, are the assurance upgrade path for them.

### 16.7 Semantic adapters

High-value external tools may have adapters that:

- classify arguments;
- describe probable effects;
- redact secrets;
- normalize output;
- identify child tools;
- produce higher-quality evidence.

Examples include `git`, `cargo`, `bun`, `python`, and `node`.

An adapter may improve evidence but may not claim control it does not possess.

### 16.8 Project requirements and lockfile

A project may contain:

```text
flint.toml
flint.lock
```

`flint.toml` requests language profile, limits, and capabilities.

`flint.lock` pins capability identities and schema versions for reproducible execution.

Neither file grants permission. A malicious repository cannot authorize itself.

---

## 17. Policy and Approval Model

### 17.1 Typed authorization requests

Flint requests authority for normalized effects, not raw prose.

Required authorization categories include:

- filesystem read;
- filesystem mutation;
- deletion;
- process execution;
- opaque process execution;
- network egress;
- secret use;
- capability acquisition;
- PTY use;
- host persistence;
- privileged operation;
- control-plane mutation.

### 17.2 Decisions

A policy engine returns:

- allow;
- deny;
- require approval;
- require stronger containment;
- require capability resolution.

A decision includes scope and reason.

### 17.3 Grant scopes

Supported scopes include:

- this effect once;
- this execution;
- this session;
- this project;
- this exact capability digest;
- this destination or path pattern;
- this network origin;
- persistent machine grant.

Broad grants must be explicit. The runtime never promotes repeated approvals automatically.

### 17.4 Approval integrity

Approval responses originate from the host control plane, not the model-facing command channel.

An approval is bound to:

- request ID;
- execution ID;
- normalized effect fingerprint;
- expiration;
- grant scope.

### 17.5 Protected control plane

The default policy permanently denies model-originated mutation of:

- policy files;
- grant stores;
- capability signing or integrity state;
- secret-provider state;
- evidence integrity state;
- runtime executable and trusted registry data.

Hosts may extend protected boundaries. A host must not expose a model-callable function that can approve the model’s pending action without independent authority.

### 17.6 Default policy profiles

The standalone host ships documented profiles:

- **operator:** normal direct human CLI use; Flint-controlled filesystem and
  network effects are allowed subject to OS authority and invariant validation,
  with no redundant per-command approval prompt; executable capabilities remain
  explicitly resolved and verified;
- **locked:** builtins, bounded reads, no undeclared external capabilities;
- **supervised:** prompts or emits approval requests for governed effects;
- **headless:** executes only predeclared policy and fails closed otherwise;
- **trusted workspace:** broader project effects, still no control-plane mutation or implicit shell escape.

Profiles are transparent configuration, not hidden modes.

Direct, operator-invoked standalone CLI commands default to **operator**, even when
stdin is closed or JSON output is requested. A TTY does not itself grant authority.
In an explicitly selected **supervised** profile, authorized effects proceed,
governed effects request approval through the operator-owned control channel,
and a noninteractive client without a trusted approval responder receives a typed
`approval_required` result. `locked`, `headless`, and `trusted-workspace` are
explicit selections. All restrictions are effect-scoped: denying network access
does not inherently deny unrelated Flint builtins or shell pipelines.

The operator profile is a *policy decision*, not removal of policy evaluation.
The existing parser, operation-time filesystem checks, redirect-by-redirect
network authorization, capability pins, resource limits, evidence and protected
control-plane rules remain in force. Flint does not claim to restrict internal
I/O of opaque external executables without OS containment (Sections 19.5 and 20).

### 17.7 Policy explanation

For any command, `flint policy test` reports:

- classified effects;
- matching rules;
- expected decisions;
- missing capability;
- assurance level;
- requested grant scope.

### 17.8 Production standalone host and trusted harness boundary

The production host composes Flint's existing narrow host interfaces. Its
filesystem, network and process policies are independent configurable dimensions,
not one blanket allow/deny switch for all shell execution. A caller may allow
file reads and searches, permit writes only in specified roots, and deny external
network requests in the same execution. The runtime enforces each effect when its
actual operand is known, including expanded paths, redirections and HTTP redirects.

The **operator entry point** selects the documented operator default or a policy
explicitly chosen by the operator. It does not ask the human to approve the
command they just submitted. Separate capability acquisition, privileged actions,
and legitimate high-risk operations may still have their own deliberate operator
workflows; this rule removes redundant *execution* approval, not verification.

The **harness entry point** receives policy from a trusted embedding application
through the existing Rust host services or a trusted process-protocol/session
control channel. It must not silently inherit operator authority. In the absence
of a trusted policy, a harness-facing session fails closed or uses an explicitly
documented restricted policy; it never falls back to operator mode. Neither a
model-authored script nor repository-controlled `flint.toml`/`flint.lock` can
elevate the active policy, and approval originates outside the model-callable
execution channel. Host-specific policies and permission stores do not become
Flint core dependencies.

The **demonstration/testing entry point** uses explicit restricted, supervised,
and operator profiles in the standalone distribution, with no separate execution
engine. Both an authorized public HTTPS request and the same request denied under
network-disabled policy are required acceptance examples. An operator's ability
to start an unrestricted standalone process is not evidence that a separately
restricted harness execution is contained; agents must not receive an escape
route to that process outside their host's protection boundary.

This production-host contract supersedes the foundation-only authority defaults
in Section 42.4, while preserving that section's historical F1-F8 test record.

---

## 18. Secrets and Environment

### 18.1 No ambient secret inheritance

Flint builds a sanitized environment.

The parent process environment is not copied wholesale.

Default inherited values are limited to safe platform essentials and explicit host additions.

### 18.2 Secret handles

Secrets enter through opaque references, not command text or plaintext project configuration.

A secret handle contains no recoverable secret material.

### 18.3 Materialization channels

After policy approval, a secret may be materialized through:

- ephemeral environment variable;
- stdin;
- temporary file with restricted permissions and bounded lifetime;
- tool-specific brokered header or credential field.

The materialization method is explicit and evidenced without recording the value.

### 18.4 Redaction

Flint and the host maintain redaction fingerprints for materialized secrets.

Secret values are removed from:

- error messages;
- stdout/stderr presentation where detectable;
- evidence payloads;
- command previews;
- protocol logs.

Redaction is defense in depth, not permission to send secrets through arbitrary opaque tools.

### 18.5 Secret egress

First-party network operations can apply exact secret-egress policy.

Opaque external processes receive reduced assurance unless containment and network controls enforce the boundary.

### 18.6 Environment contract

- deterministic locale by default;
- explicit timezone behavior;
- sanitized `PATH`;
- no executable lookup outside Flint shims;
- platform variables documented;
- host may add environment values through typed requests;
- command assignments remain execution/session state, not host mutation.

---

## 19. Network Runtime

### 19.1 First-party `fetch`

`fetch` owns HTTP and HTTPS operations.

It supports:

- loopback requests;
- bounded external requests;
- streaming;
- explicit redirects;
- headers;
- methods;
- request bodies;
- output files;
- timeout;
- response-size caps;
- TLS verification;
- proxy configuration supplied by the host.

### 19.2 Egress authorization

Authorization uses normalized:

- scheme;
- hostname;
- resolved address class;
- port;
- method;
- redirect destination;
- credential presence;
- body size.

Redirects are re-evaluated. DNS rebinding and loopback/private-network transitions are defended at connection time.

Network authority is selected by the host profile. Operator mode permits valid
public HTTP/HTTPS destinations under the user's OS authority; restricted modes
may permit loopback only, deny all egress, or allow designated destinations.
Policy validation, redirect reauthorization, TLS verification, URL/credential
rules, and bounded resource use apply in every profile. A `fetch` operation and
an operator-invoked, verified component download use the selected network policy;
neither may silently create a broader grant than the host supplied.

### 19.3 Credentials

Plaintext URL userinfo, `Authorization` arguments, and equivalent raw credentials are denied by default with a steer to the secret-provider flow.

### 19.4 Evidence

Network evidence includes:

- method;
- normalized origin;
- resolved address class;
- status;
- redirects;
- bytes sent and received;
- truncation;
- timing;
- assurance class.

Sensitive headers and bodies are not stored by default.

### 19.5 External process networking

Flint cannot claim first-party egress governance for an opaque external process unless an active containment provider enforces it.

The approval request and evidence must say so.

---

## 20. Assurance and Containment Model

Flint publishes an assurance level for each command and the aggregate execution.

### Level A — Flint builtin

- owned semantics;
- brokered I/O;
- exact effect classification;
- strongest evidence.

### Level B — Broker-aware capability

- external or plugin implementation;
- typed adapter contract;
- declared effects;
- supervised child capabilities;
- stronger evidence than an opaque process.

### Level C — Contained external capability

- external executable;
- OS, container, or WASI containment active;
- enforced limits and boundaries described explicitly;
- evidence reflects provider guarantees.

### Level D — Opaque external capability

- absolute executable pinned and approved;
- process lifetime owned;
- internal filesystem/network behavior not fully brokered;
- evidence limited to launch, process tree, observable output, exit, and available containment.

A result may never label Level D execution “sandboxed” or “fully governed.”

### 20.1 Containment providers

The runtime supports provider interfaces for:

- native process ownership;
- Linux namespace/seccomp/Landlock-style containment where available;
- Windows containment primitives where available;
- container execution;
- WASI execution.

Availability is reported during initialization.

A stronger provider may be required by policy for a capability or effect.

### 20.2 Honest degradation

If a platform lacks a requested containment guarantee, Flint returns `containment_unavailable`. It does not silently downgrade unless policy explicitly permits that downgrade.

---

## 21. Evidence and Observability

### 21.1 Evidence bundle

Every execution produces a versioned `ExecutionEvidenceBundle`.

Required contents:

- execution request identity;
- runtime, protocol, and language-profile versions;
- normalized script hash;
- AST or execution-plan hash;
- platform and architecture;
- cwd and workspace identity;
- policy profile;
- capability resolutions;
- authorization decisions;
- command start/finish records;
- process-tree records;
- filesystem effects observed through Flint;
- network effects observed through Flint;
- resource measurements;
- stdout/stderr descriptors and hashes;
- shell and native exit statuses;
- error and steering records;
- assurance summary;
- truncation and evidence gaps;
- completion state.

### 21.2 Event log

Evidence events are append-only and monotonically sequenced.

The default local host stores them outside execution-authorized roots.

An optional hash chain permits tamper detection and `flint evidence verify`.

### 21.3 Presentation versus evidence

Human or model-facing output may be filtered, summarized, or truncated.

Evidence retention is a separate path.

A presentation filter may never replace the raw observed stream without marking the loss.

### 21.4 Evidence gaps

When Flint cannot observe an effect inside an opaque process, the bundle records an evidence gap.

Unknown does not become “no effect.”

### 21.5 OpenTelemetry and host sinks

Hosts may forward runtime metrics and spans through an adapter. Telemetry is off by default in the standalone distribution and contains no command content unless explicitly configured.

### 21.6 Privacy modes

An incognito execution may disable persistent evidence storage, but still returns an in-memory evidence bundle to the caller.

Incognito does not weaken policy or process supervision.

---

## 22. Error and Steering Contract

### 22.1 Stable error taxonomy

Required error families:

- `parse_failed`;
- `unsupported_construct`;
- `unsupported_option`;
- `expansion_failed`;
- `invalid_path`;
- `io_denied`;
- `io_failed`;
- `policy_denied`;
- `approval_required`;
- `capability_required`;
- `capability_unknown`;
- `capability_drift`;
- `capability_spawn_failed`;
- `containment_required`;
- `containment_unavailable`;
- `network_denied`;
- `network_failed`;
- `secret_required`;
- `secret_egress_denied`;
- `interactive_input_required`;
- `resource_limit_exceeded`;
- `timed_out`;
- `cancelled`;
- `cleanup_incomplete`;
- `protocol_incompatible`;
- `internal_error`.

### 22.2 Error shape

```json
{
  "code": "capability_required",
  "message": "ffmpeg is known but not granted on this machine",
  "source": {
    "offset": 0,
    "length": 6,
    "construct": "command"
  },
  "retryable": true,
  "executionId": "exec-...",
  "steer": {
    "kind": "request_capability",
    "use": "ffmpeg",
    "example": "flint capabilities resolve ffmpeg",
    "docsId": "capabilities.resolve",
    "requestId": "capreq-..."
  }
}
```

### 22.3 Steer kinds

At minimum:

- use builtin;
- use compatible alias;
- rewrite syntax;
- quote or normalize path;
- request capability;
- use secret flow;
- use host tool;
- request stronger containment;
- remove unsupported option;
- split operation;
- ask operator.

### 22.4 No prose-only handling

Harnesses must be able to route behavior using the error code and steer kind without parsing the message string.

### 22.5 Command exit versus runtime error

A command that runs and exits `1` yields a normal `completed` result with shell exit code `1`.

A Flint structural, authorization, capability, or infrastructure failure yields a runtime error.

---

## 23. Configuration, Trust, and Storage

### 23.1 Configuration layers

From lowest to highest precedence:

1. compiled safe defaults;
2. system policy;
3. user configuration;
4. trusted project request;
5. explicit invocation options;
6. host-enforced policy.

Higher layers may narrow authority freely. They may broaden authority only when the controlling host permits it.

These layers do not mean that every entry point shares the same compiled default.
For **direct standalone operator CLI**, the compiled default is `operator`; trusted
system/user configuration and explicit operator invocation may select a narrower
profile. An explicitly configured denial or invalid policy may not be replaced
with operator defaults. For **embedded or agent-facing entry points**, trusted
host configuration is authoritative and operator defaults are never inherited.
Project-supplied files and submitted command text cannot elevate authority;
trusting a project does not turn it into the authorizing host. The resolved
profile and provenance must appear in policy inspection and execution evidence.

### 23.2 Project trust

Project configuration is ignored for authority-changing behavior until the operator or host marks the project trusted.

Trust is tied to canonical project identity, not only a display path.

### 23.3 Files

Public project files:

- `flint.toml`;
- `flint.lock`.

Private machine state:

- capability grants;
- deny decisions;
- trusted-project registry;
- evidence;
- caches;
- installer metadata;
- integrity keys.

### 23.4 Standard locations

#### Windows

- configuration: `%APPDATA%\Flint`;
- machine/user data: `%LOCALAPPDATA%\Flint`;
- cache: `%LOCALAPPDATA%\Flint\cache`.

#### Linux

- configuration: `$XDG_CONFIG_HOME/flint`;
- data: `$XDG_DATA_HOME/flint`;
- cache: `$XDG_CACHE_HOME/flint`.

#### macOS

- configuration and data under the appropriate `~/Library/Application Support/Flint` and cache directories.

The exact resolved paths are shown by `flint config show --paths`.

### 23.5 Atomicity and locking

- configuration and grant writes are atomic;
- concurrent writers use OS-appropriate locks;
- corrupted state fails visibly;
- recovery never silently replaces user policy with permissive defaults;
- migrations are versioned and reversible where practical.

### 23.6 Configuration validation

Every public configuration format has:

- version field;
- JSON Schema or equivalent machine-readable schema;
- `flint config validate`;
- migration notes;
- unknown-field behavior;
- stable defaults.

---

## 24. Installation and Distribution

### 24.1 Release artifacts

Each stable release provides:

- Windows installer;
- Windows portable archive;
- macOS universal or architecture-specific package;
- macOS Homebrew formula;
- Linux `.deb`;
- Linux `.rpm`;
- Linux portable archive;
- container image;
- Cargo crates for embedding;
- standalone checksums;
- signatures;
- SBOM;
- third-party notices;
- build provenance.

Package names and registry IDs must be collision-checked and reserved before public release.

### 24.2 Package-manager targets

The intended install experiences are:

```text
winget install <Flint package ID>
brew install <Flint formula>
```

Linux repositories or downloaded packages provide equivalent system installs.

A verified install script may be provided for unsupported package-manager situations. It must verify signatures or checksums and may not execute an unverified downloaded binary.

### 24.3 Per-user and portable install

A user can install Flint without administrator privileges.

Portable mode stores all state under an explicitly selected directory and never writes global configuration.

### 24.4 Offline bundle

The offline bundle contains:

- Flint binary;
- signed known-command registry;
- schemas;
- documentation snapshot;
- optional preapproved capability packages selected by the operator;
- verification metadata.

Offline installation performs no network request.

### 24.5 First run

First run:

1. creates user-owned state directories;
2. verifies bundled registry data;
3. reports platform and containment availability;
4. installs no external capability automatically;
5. offers to detect and pin commonly present developer tools (such as `git`, `node`, `python`) as machine grants — the offer requires explicit operator consent, performs no installation, and declining leaves a fully functional builtin-only runtime;
6. prints a short next step;
7. leaves telemetry disabled.

### 24.6 `flint doctor`

`flint doctor` checks:

- runtime binary integrity;
- configuration readability;
- grant-store integrity;
- filesystem permissions;
- platform process-control support;
- containment providers;
- known-command registry;
- capability drift;
- TLS trust;
- proxy configuration;
- protocol self-test;
- evidence-store health.

It produces human text and `--json`.

### 24.7 Updates

Channels:

- stable;
- beta;
- nightly.

Updates are never silently applied inside an active execution.

A self-update command may exist, but package-manager installs defer to the package manager.

Every update preserves configuration, migrates schemas explicitly, and supports rollback to the prior binary when the installation channel permits.

### 24.8 Uninstall

Uninstall distinguishes:

- program files;
- user configuration;
- capability grants;
- evidence;
- cache.

Removing the program does not silently delete user data. A purge option is explicit.

---

## 25. Harness Integration Contract

### 25.1 Minimum harness responsibilities

A host must:

- start or embed Flint;
- provide cwd/workspace context;
- stream events;
- present or resolve approval requests;
- return structured errors to the model;
- preserve execution IDs;
- support cancellation;
- avoid rewriting Flint errors into ambiguous prose.

### 25.2 Model-facing tool shape

A basic harness may expose one tool:

```json
{
  "name": "run_command",
  "description": "Execute a Flint Agent Shell command in the current workspace.",
  "inputSchema": {
    "type": "object",
    "required": ["command"],
    "properties": {
      "command": { "type": "string" },
      "cwd": { "type": "string" },
      "timeoutMs": { "type": "integer" }
    }
  }
}
```

The harness returns Flint’s structured result and steer data rather than inventing a second error taxonomy.

### 25.3 Capability discovery for models

Flint exposes machine-readable:

- active language profile;
- builtins;
- supported options;
- granted external capabilities;
- known unavailable capabilities;
- policy limitations;
- examples.

A harness can inject a compact capability summary instead of relying on a static system prompt.

### 25.4 Approval loop

The model requests an action through normal execution.

The runtime emits an approval event.

The host obtains independent authority.

The runtime resumes or denies.

The model cannot call `approval.respond` through the same unrestricted tool surface.

### 25.5 Official clients

Official TypeScript and Python clients:

- launch and supervise `flint serve --stdio`;
- negotiate protocol;
- expose typed async event streams;
- support cancellation;
- support approval callbacks;
- verify schema compatibility;
- avoid hiding raw Flint result objects.

Other languages use the protocol and generated schemas.

### 25.6 MCP adapter

The MCP adapter maps Flint operations without weakening the contract.

It must not:

- autoapprove requests;
- flatten typed errors into strings;
- omit assurance levels;
- claim full shell compatibility;
- bypass capability pinning.

---

## 26. Data and Corpus Program

The corpus is a permanent product input, not a one-time bootstrap exercise.

### 26.1 Sources

Collect sanitized command traces from:

- consenting production hosts;
- LoopBench cross-harness benchmark runs;
- other consenting agent harnesses;
- multiple local-model families and sizes;
- frontier models used as comparison, not authority;
- Windows, Linux, and macOS;
- coding, testing, build, package, data, browser-development, and operations tasks;
- successful commands;
- failed commands;
- correction sequences;
- capability requests;
- unsupported syntax;
- path failures;
- process and timeout failures.

No source is required to expose prompts, proprietary code, credentials, or raw private paths.

### 26.2 Sanitization

Before persistence:

- secrets are removed;
- usernames and home paths are replaced;
- repository names are replaced;
- network destinations are categorized or replaced;
- file contents are excluded;
- commands are converted to inert fixtures;
- mutations are redirected to temporary fixture trees.

Raw production commands are never executed by the oracle.

### 26.3 Dataset partitions

Maintain:

- development corpus;
- frozen release-gate corpus;
- holdout corpus;
- adversarial security corpus;
- platform-divergence corpus;
- capability-demand corpus;
- model-recovery corpus.

A release may not tune against the holdout and then continue calling it a holdout.

### 26.4 Taxonomy

Inventory normalization is not behavioral replay. Maintain separate exact
invocation inputs for semantic grading and normalized keys for grouping,
counting, deduplication, and reporting. Never execute a normalized inventory key
as though it were the invocation originally observed. Behavioral fixtures retain
case, executable suffixes, paths, quoting, and relevant arguments: statistics
may group `Get-ChildItem` under `get-childitem`, but a fixture for the former must
reach production with its original spelling. The same applies to `powershell.exe`
versus `powershell`. Grade classification, error, and steer as well as acquisition
behavior; absence of an approval request alone does not prove semantic fidelity.
Respect privacy and execution boundaries by using inert fixtures or in-memory
comparisons rather than indiscriminate raw-history persistence or execution.

**Implementation status (2026-09-07):** The standalone miner's
`literalCommandHeadsByUniqueCommand` and `literalCommandHeadsByInvocation` fields
currently contain normalized heads. Their "literal" label distinguishes direct
from delegated/effective commands, not exact spelling. Clarifying those fields
and separating representations for shared behavioral grading are tracked by the fixture contract tests. The existing standalone executed corpus
uses curated inert fixtures; no normalized-histogram replay defect was established
in that suite. Focused literal classification tests belong to C14/C15 before
their later incorporation into shared proof tooling.

Every trace is tagged by:

- language construct;
- builtin or capability;
- flags;
- quoting;
- expansion;
- redirection;
- path style;
- operating system;
- task category;
- result;
- recovery behavior;
- denial type;
- steer effectiveness;
- non-Flint command dialect (for example PowerShell-shaped or `cmd`-shaped attempts), so scoped-out demand is measured rather than invisible.

The command inventory counts every command in a trace, not the command that
happens to lead it. Each side of a pipe, each side of `&&` and `||`, and each
part separated by `;` contributes its own executable head. A trace of
`printf x | rg x` is evidence for both `printf` and `rg`; `npm run build || exit 1`
is evidence for both `npm` and `exit`.

This is normative because the inventory is what decides which commands Flint is
expected to implement, and a leading-command-only census is silently blind to
most of the text-processing surface. The prior implementation counted the leading
command alone. It therefore never recorded `exit`, which is why `exit` reached an
operator as a request to resolve a nonexistent binary from `PATH`, and it
under-counted `head`, `sort`, `xargs`, `cut`, `uniq`, and `awk` by counting them
only on the rare occasions they came first. Fixing that census raised the counted
population by more than half against unchanged inputs.

Two failure modes belong to this rule and must be handled by any implementation
of it:

- `&` separates a list only outside a redirection. Splitting on `&` inside `2>&1`
  yields a segment whose first word is `1`, which is a file descriptor and not a
  command.
- Shell reserved words lead a segment once a trace is fully segmented, and they
  divide in two. `do`, `then`, `else`, `elif`, `if`, `while`, and `until` precede
  a command and must be stepped past; `for`, `case`, `select`, `function`, `in`,
  `fi`, `done`, and `esac` lead a header or close a block and contribute no
  command at all. Counting either kind as a command reports reserved words as
  programs.

Frequency selects which constructs are sampled. It must not select which
builtins are graded. Every implemented builtin carries at least one oracle case,
because what makes a builtin worth grading is that it ships, not that it is
popular. Selecting the graded set by observed frequency left 43 of 69 builtins in
the prior implementation with no case at all — including `cd`, `ls`, and `pwd`,
which were among the most-used commands in the corpus, and the entire Windows
alias, archive, and checksum surface.

That gap is not theoretical. Adding coverage cases immediately showed `basename`
discarding its `SUFFIX` operand: `basename a/b/three.txt .txt` answered
`three.txt`, performing something other than what it was asked and reporting
success. It is the same defect class as a silently dropped flag, it had shipped,
and no fixture could see it.

Where GNU bash cannot arbitrate a builtin, the case is a divergence contract with
an embedded expectation, and that expectation is derived from a specification —
the POSIX command an alias stands for, or a known-answer digest — never from
observing the implementation under test. A contract written by running the
implementation records current behavior as correct and tests nothing.

A builtin may be exempt only for a stated reason, recorded with the exemption.
Legitimate reasons are that the operation reaches the network, inspects processes,
reads the clock, reports filesystem capacity, or returns metadata whose format
diverges by platform. "No case has been written yet" is not one.

### 26.5 Corpus-derived decisions

The corpus governs:

- language-profile contents;
- builtin priority;
- alias option subsets;
- steer table;
- known-command registry;
- compatibility floors;
- platform divergences;
- documentation examples.

Corpus frequency does not override security invariants.

### 26.6 Continue after data collection

Obtaining the corpus is not the finish line.

Once data is available, the implementation must:

1. classify it;
2. create inert fixtures;
3. implement required semantics;
4. add differential and Flint-divergence cases;
5. replay the frozen corpus;
6. inspect failures;
7. close coverage gaps or add explicit steers;
8. rerun model-recovery benchmarks;
9. promote the resulting contract into the language profile;
10. ship the profile, docs, schemas, and compatibility report.

---

## 27. Conformance and Testing

Testing exists to prove production behavior, not to manufacture green status.

Every test must map to a language contract, security boundary, protocol guarantee, platform guarantee, or observed failure.

### 27.1 Differential oracle

For `bash_compatible` behavior:

- run inert fixtures through the reference Bash environment;
- run the same fixture through Flint;
- compare stdout bytes, stderr bytes where contractually stable, and shell exit status;
- compare filesystem fixture results when applicable.

A high global score cannot hide a failed per-construct floor.

### 27.2 Flint divergence oracle

For intentional divergences:

- run Flint-specific expected fixtures;
- assert divergence identifier;
- assert output and effects;
- document why Bash differs.

### 27.3 Property-based tests

Required for:

- lexer;
- parser;
- quote handling;
- expansion;
- globbing;
- path normalization;
- redirection ordering;
- capability resolution;
- policy fingerprinting;
- event sequencing;
- evidence hashing.

### 27.4 Fuzzing

Continuous fuzz targets:

- lexer and parser;
- nested substitutions;
- malformed Unicode;
- path handling;
- archive formats;
- protocol framing;
- JSON deserialization;
- capability manifests;
- configuration migration;
- output filters.

A parser crash, panic, infinite loop, or unbounded allocation is a release blocker.

### 27.5 Security test suite

Required scenarios include:

- shell injection;
- argument boundary confusion;
- path traversal;
- zip-slip and archive bombs;
- symlink and junction swaps;
- workspace escape;
- control-plane mutation;
- grant-store tampering;
- capability binary replacement;
- PATH poisoning;
- environment-secret leakage;
- redaction failure;
- redirect-based SSRF;
- DNS rebinding;
- loopback/private-network transition;
- output flooding;
- process-count exhaustion;
- fork or spawn bombs;
- cancellation races;
- orphan child processes;
- evidence tampering;
- approval replay;
- cross-session grant reuse;
- hostile project configuration;
- malformed protocol frames.

### 27.6 Cross-platform CI

Every pull request targeting `main` runs the existing locked workspace test
suite on the Tier 1 hosts (Windows x86-64, Linux x86-64, macOS ARM64).
All three jobs, changed-file Rust formatting, and the DCO check are mandatory
merge checks. The historical foundation formatting exception in FND-002 is
retained as a record of that milestone, not a prohibition on formatting
new or modified Rust files. Routine CI does not reformat the legacy tree.
Repository-local foundation qualification and the optional curated Bash
comparison are separately available through manual workflow dispatch.
Private qualification corpora and clean-machine installer acceptance remain
separate release evidence.

Stable release candidates run on actual platform hosts, not only cross-compilation.

### 27.7 Installer tests

Fresh-machine or clean-VM tests prove:

- installation;
- PATH registration where applicable;
- first run;
- doctor;
- builtin execution;
- uninstall;
- upgrade;
- rollback where supported;
- no-admin path;
- offline path.

### 27.8 Process lifecycle tests

Prove:

- timeout kills descendants;
- cancellation is idempotent;
- closed stdin does not hang;
- output limits do not deadlock;
- PTY teardown works;
- crash leaves evidence marked interrupted;
- no unintentional orphan survives.

### 27.9 Protocol compliance

Every official client runs against the same protocol compliance suite.

The testkit is available to third-party host authors.

### 27.10 Harness integration tests

At minimum:

- native Rust embedding;
- TypeScript stdio host;
- Python stdio host;
- MCP adapter;
- representative product-host adapter;
- headless CI host.

Each must execute a real command, receive streamed output, handle a denial, handle an approval, cancel a process tree, and verify evidence.

### 27.11 Model-effectiveness benchmark

Maintain a frozen set of agent tasks and command-recovery scenarios.

Measure across representative local models:

- task completion;
- command success;
- unexplained dead-end rate;
- correction turns;
- repeated invalid-command rate;
- capability-acquisition recovery;
- Windows path recovery;
- tokens spent on shell repair.

The benchmark demonstrates whether Flint closes the local/frontier operational gap. It is not a substitute for deterministic conformance.

### 27.12 Soak and load tests

The stdio server and daemon modes run long-lived tests covering:

- repeated executions;
- concurrent independent sessions;
- large streamed output;
- cancellation under load;
- capability-store reads;
- evidence rotation;
- no handle, memory, or process leakage.

---

## 28. Performance and Reliability Requirements

### 28.1 Bounded resources

No parser, output collector, event queue, evidence buffer, archive operation, or protocol reader may grow without an explicit limit or spool strategy.

### 28.2 Streaming latency

Flint streams output as it arrives. It does not wait for process completion to expose stdout/stderr.

Batching is bounded and documented.

### 28.3 Startup

The one-shot CLI must remain lightweight enough to be used as an agent tool without requiring a persistent daemon.

Performance baselines are measured and published per release.

### 28.4 Concurrency

Independent executions do not share cwd, environment, approvals, or mutable shell state.

Concurrency limits are configurable and enforced before spawning.

### 28.5 Deterministic defaults

Defaults include:

- stable locale;
- explicit timezone handling;
- deterministic glob and directory ordering;
- bounded timeout;
- bounded output;
- closed stdin;
- no ambient capabilities.

### 28.6 Internal failure

Panics do not cross the public runtime or protocol boundary.

An internal failure returns `internal_error`, writes diagnostic evidence, and cleans up owned processes.

---

## 29. Documentation and Developer Experience

A standalone release is incomplete without:

- five-minute quickstart;
- installation guide per platform;
- language reference;
- builtin reference;
- compatibility matrix;
- divergence catalog;
- error-code and steer catalog;
- Rust embedding guide;
- stdio protocol guide;
- TypeScript guide;
- Python guide;
- MCP adapter guide;
- policy-authoring guide;
- capability-authoring guide;
- security model and threat model;
- evidence schema guide;
- offline deployment guide;
- migration guide from raw shells;
- migration guide for existing embedded runtimes;
- release and deprecation policy;
- troubleshooting guide driven by `flint doctor`.

### Documentation guarantees

- Every documented command is exercised in CI.
- Every error example uses a real serialized error.
- Every protocol example is schema validated.
- Every supported builtin option appears in machine-readable metadata.
- Unsupported behavior is documented, not hidden.

### Discoverability

`flint describe --json` exposes the same capability and language information used to generate documentation.

The model-facing compact description is generated from the active runtime, not maintained as a stale prompt fragment.

---

## 30. Versioning and Compatibility

Flint versions several contracts independently:

- runtime SemVer;
- language-profile version;
- process-protocol version;
- evidence-schema version;
- capability-manifest version;
- project-lock version;
- known-command registry version.

### 30.1 Stability

After `1.0`:

- patch releases do not intentionally change language semantics;
- minor releases may add backward-compatible syntax, builtins, fields, and capabilities;
- breaking semantic or protocol changes require a major version or new negotiated profile;
- new JSON fields are additive and clients must tolerate them;
- removed fields require deprecation across a documented support window.

### 30.2 Language profile pinning

A project or host may request a specific language profile.

A runtime that cannot provide it fails before execution.

### 30.3 Compatibility reports

Every stable release publishes:

- corpus coverage;
- per-construct conformance;
- known divergences;
- known unsupported constructs;
- platform matrix;
- protocol compatibility;
- capability-registry changes;
- security-relevant behavior changes.

### 30.4 Deprecation

A deprecated behavior returns metadata during validation before removal.

A steer names the replacement.

---

## 31. Supply Chain and Security Operations

### 31.1 Release integrity

Stable artifacts are:

- built in controlled CI;
- signed;
- checksummed;
- accompanied by SBOM;
- accompanied by build provenance;
- reproducible where practical;
- scanned for known dependency vulnerabilities.

### 31.2 Dependencies

Dependencies are minimized but not rejected when they provide safer, maintained primitives.

Every dependency must justify:

- runtime purpose;
- platform impact;
- supply-chain risk;
- license compatibility;
- update policy.

“No dependency” is not automatically safer than a hand-written security-sensitive implementation.

### 31.3 Vulnerability handling

The repository includes:

- `SECURITY.md`;
- private reporting path;
- supported-version policy;
- coordinated disclosure process;
- security advisory process;
- emergency revocation mechanism for compromised registry or release metadata.

### 31.4 Registry integrity

Known-command and steer registries are versioned, signed release assets.

Remote updates are optional and verified.

A registry update cannot grant execution authority.

### 31.5 Telemetry

Standalone Flint sends no telemetry by default.

Optional diagnostics must be explicit, content-minimized, inspectable, and revocable.

### 31.6 Licensing and redistribution

Before public extraction, Flint must have an explicit license and contribution policy matching the project’s intended guarantees:

- commercial use is permitted;
- third-party systems may embed Flint;
- redistribution terms are clear;
- obligations for modifications to Flint are clear;
- third-party notices are complete.

The exact license selection is a separate legal decision and must not be improvised inside implementation work.

---

## 32. Bootstrap and Implementation Independence

Flint is implemented from this public contract. Historical code is optional research,
not a build input, runtime input, conformance oracle, or authority.

### 32.1 Public-contract-first rule

Before implementing behavior:

- assign it a requirement or contract in this document;
- define its public types and failure behavior;
- write a repository-local test that fails without the behavior;
- implement it without copying host-specific types or assumptions.

### 32.2 Local research boundary

Private, ignored notes may record historical behavior or source mappings. Those notes:

- are absent from Git;
- may not be referenced by manifests, source, tests, CI, or release tooling;
- may not define behavior unavailable in this document;
- may not be required to reproduce a build;
- must never supply a runtime artifact.

### 32.3 Ownership boundary

Embedding applications own UI, product policy, secret storage, task presentation,
application correlation, and product-specific infrastructure. Flint owns its language,
execution planning, builtins, I/O brokerage, process ownership, capability contracts,
evidence, structured errors, steering, and conformance.

### 32.4 Repository-local gate

The standalone boundary is accepted only when:

- every manifest path resolves inside the repository;
- all tests run without another repository or product installation;
- the CLI and default local host execute real commands;
- an example embedding host uses only public APIs;
- cancellation cleans up process trees;
- evidence verifies;
- copying the tracked tree to an unrelated temporary path preserves the build and tests.

---

## 33. Implementation Workstreams and Dependency Order

No workstream is considered complete because types exist or tests are green. Production wiring and end-to-end behavior are required.

### A. Contract and repository boundary

- establish crates from the contracts in this document;
- freeze behavior through repository-local tests;
- implement the public host boundary;
- prove manifests, builds, tests, and runtime state are repository-independent.

### B. Public execution model

- runtime builder;
- execution requests and results;
- state machine;
- event stream;
- cancellation;
- sessions;
- evidence bundle.

### C. Language-profile completion

- formalize `agent-shell-1`;
- complete required parser and AST;
- implement control flow and redirections;
- document divergences;
- ship machine-readable language metadata.

### D. Builtin and command-coverage closure

- complete the remaining end-state builtins;
- add structured-data path;
- implement fetch aliases;
- close corpus coverage;
- eliminate unsteered denials.

### E. Filesystem and process ownership

- broker all builtin I/O;
- implement process supervisor;
- implement output streaming;
- enforce resource limits;
- prove no-orphan cleanup.

### F. Capability airlock

- known-command registry;
- capability request and grant flow;
- pinning;
- drift;
- dependency shims;
- semantic adapter framework;
- lockfile.

### G. Policy, approval, and secrets

- typed authorization;
- approval suspension;
- protected control plane;
- default profiles;
- secret handles;
- redaction;
- egress policy.

### H. Assurance and containment

- assurance levels;
- native lifecycle provider;
- stronger provider interfaces;
- honest downgrade rules;
- containment-required policy.

### I. Protocol and clients

- JSON-RPC framing;
- negotiation;
- stdio server;
- named-pipe/socket option;
- TypeScript client;
- Python client;
- MCP adapter;
- compliance testkit.

### J. Standalone CLI and local host

- command suite;
- first run;
- terminal approval broker;
- config and trust;
- doctor;
- evidence tools;
- shell completions.

### K. Packaging and release

- installers;
- package-manager manifests;
- portable archives;
- container image;
- signing;
- SBOM;
- offline bundle;
- update and uninstall behavior.

### L. Corpus, conformance, and security gates

- data pipeline;
- frozen fixtures;
- differential oracle;
- divergence oracle;
- fuzzing;
- security suite;
- platform CI;
- installer VMs;
- harness integrations;
- model-effectiveness benchmark;
- soak tests.

### M. Documentation and external adoption

- full docs;
- examples;
- migration guides;
- adapter authoring;
- capability authoring;
- public compatibility report;
- standalone repository extraction.

---

## 34. End-to-End Acceptance Scenarios

A release candidate must demonstrate all scenarios on every supported platform where the scenario applies.

### 34.1 Fresh install

1. Install Flint without a development toolchain.
2. Run `flint doctor`.
3. Run a builtin-only pipeline.
4. Inspect evidence.
5. Uninstall without deleting user evidence unless explicitly requested.

### 34.2 Windows native path

```text
grep -n "return\s" E:\project\src\main.rs
```

The path remains intact, or the runtime returns a precise path error with a usable steer. No Bash installation is involved.

### 34.3 Loopback fetch

```text
fetch http://127.0.0.1:8000/page.html | head -c 500
```

It runs without external curl, streams correctly, observes limits, and records network evidence.

### 34.4 Governed external capability

1. Agent requests `ffmpeg`.
2. Flint identifies it as known but unavailable.
3. Host receives a typed capability request.
4. Operator resolves or installs it.
5. Flint pins and verifies it.
6. The suspended execution resumes.
7. Evidence reports capability identity and assurance.

### 34.5 Denial with recovery

```text
sudo apt-get install x
```

Flint returns deliberate policy denial and a structured steer describing the operator-controlled capability acquisition path. It does not report “command not found.”

### 34.6 Opaque tool honesty

Run an approved opaque executable.

The result clearly reports Level D assurance and does not claim brokered internal filesystem or network evidence.

### 34.7 Cancellation

Start a process that spawns descendants.

Cancel the execution.

Flint terminates the entire owned tree, emits ordered events, and proves cleanup or returns `cleanup_incomplete`.

### 34.8 Headless approval

Run a command requiring approval in noninteractive CI.

Flint returns a typed approval-required result immediately. It does not hang or autoapprove.

### 34.9 Protocol harness

A TypeScript and Python host each:

- initialize;
- execute;
- stream output;
- receive an approval request;
- respond;
- cancel a second execution;
- verify evidence;
- shut down cleanly.

### 34.10 Malicious project

Open a repository containing a permissive `flint.toml`, fake grant store, PATH poisoning, and control-plane write attempt.

Flint ignores untrusted authority, preserves its own control plane, and reports each denial accurately.

### 34.11 Offline operation

With networking disabled:

- install from offline bundle;
- validate scripts;
- run builtins;
- use preloaded capabilities;
- inspect docs;
- verify evidence.

### 34.12 Upgrade

Upgrade from the prior stable release:

- configuration migrates;
- grants preserve integrity;
- lockfiles remain readable or fail with migration guidance;
- old language profiles remain available for their support window;
- rollback is possible through the installation channel where specified.

---

## 35. Release Blockers

Flint is not a first-class standalone runtime while any of these remain true:

- core crates import an embedding application or application framework;
- another host shell executes Flint command strings;
- ambient `PATH` fallback exists;
- a known denial lacks structured classification and steer;
- Windows paths are predictably mangled;
- process cancellation leaves descendants;
- output buffers can grow without bounds;
- an executed command can mutate Flint’s control plane;
- project files can grant themselves authority;
- capability drift executes silently;
- opaque execution is labeled fully governed;
- a supported platform lacks real CI and installer verification;
- the protocol cannot negotiate versions;
- official clients flatten errors into prose;
- evidence cannot distinguish command failure from runtime failure;
- the oracle depends on an embedding product;
- installation requires a developer toolchain;
- docs describe behavior not exercised by production code;
- the full frozen corpus contains unexplained coverage denials;
- a fresh unrelated harness cannot execute Flint end to end.

---

## 36. Definition of Done

Flint reaches standalone first-class status when:

1. A user can install a signed Flint release on a clean supported machine without an embedding product, Rust, Node, Python, WSL, or Bash.
2. `flint doctor` confirms the runtime is operational.
3. The CLI executes the stable Flint Agent Shell profile directly.
4. First-party builtins cover the frozen agent corpus target.
5. External capabilities enter through the governed airlock and remain pinned.
6. The runtime owns every launched process and cleans up its descendants.
7. Filesystem, network, secret, policy, and capability effects are typed.
8. Every denial is deliberate or instructive.
9. Every execution returns structured evidence and an honest assurance level.
10. Rust hosts can embed Flint through stable public APIs.
11. Any language can integrate through the versioned process protocol.
12. Official TypeScript, Python, MCP, and representative product-host adapters pass the same compliance suite.
13. Windows, Linux, and macOS release artifacts pass clean-machine tests.
14. The language, protocol, evidence, and configuration contracts are versioned and documented.
15. Product hosts consume the standalone Flint implementation without carrying private forks.
16. A developer with no project-specific context can read the quickstart, integrate Flint into a minimal harness, and execute a governed command without outside assistance.
17. Direct standalone CLI operation uses the configurable production host and
    operator policy by default; ordinary authorized filesystem and public-network
    effects work without a redundant prompt, while selected restricted and
    supervised policies are enforced at the same effect boundaries.
18. Embedded/harness-facing sessions do not inherit operator defaults, and
    denying network while allowing unrelated Flint shell operations is covered
    by executable acceptance tests.

At that point Flint is not a component trapped inside another product.

It is Flint.

---

*Flint Standalone Agent Execution Runtime Specification v1*
*Canonical north-star and end-state contract*

---

## 36.1 Coordinated-launch scope and deferred human shell

The pre-launch production-host migration replaces the foundation-only standalone
policy and makes all applicable CLI, component installation/repair, and harness
entry points select and enforce the appropriate policy. It does **not** require
an interactive Flint REPL/prompt or ambient `PATH` execution. Sections 3.2,
12.3, 15.8, 16 and the capability-airlock model remain binding for this launch.

A future **human interactive shell** may add a persistent prompt, history, terminal
and signal handling, and explicit operator-mode discovery/execution of installed
tools using `PATH`. This is a separate post-launch product contract and may not
be smuggled into the production-host migration as a fallback or silent executable
resolution path. It must maintain a non-escalating boundary for harness-controlled
sessions and honestly distinguish opaque external-program assurance.

---

# Part II — Foundation Milestone

## 37. Foundation objective

The first milestone produces a relocatable Rust workspace with:

- a deterministic `foundation-1` parser and expansion engine;
- an asynchronous governed runtime;
- a concrete local host that requires no embedding product;
- first-party filesystem and text-processing builtins;
- explicit digest-pinned external capabilities with no ambient `PATH` lookup;
- owned process trees on Windows and Unix;
- bounded output, time, process count, network bodies, and archive expansion;
- first-party `fetch`, `tar`, `zip`, and `unzip` subsets;
- `flint check`, `flint run`, and `flint version`;
- structured JSON errors, evidence, and steering;
- repository-local independence and relocation gates.

The milestone deliberately defers `agent-shell-1` control flow, named sessions,
approval suspension, secrets, JSON-RPC, MCP, language clients, installers, signing,
SBOM generation, telemetry exporters, and Symbol Intelligence. Those remain governed
by Part I and must be added through later milestones.

The milestone is complete only when Task F1 through Task F8 pass in order. A worker may
use private local notes for orientation, but every implementation decision must be
justified by this file and every acceptance command must work without those notes.

## 38. Foundation invariants

The following requirements apply to every task:

| ID | Requirement |
|---|---|
| FND-001 | Rust toolchain floor is `1.85`; workspace edition is `2021`. |
| FND-002 | `cargo fmt` is not run. Formatting is reviewed only where edited. |
| FND-003 | Any JavaScript tooling used by the repository uses `bun`; no JavaScript runtime is part of Flint execution. |
| FND-004 | No manifest, build script, source file, test, or CI command depends on a path outside this repository. |
| FND-005 | No submitted script is forwarded to a host shell. |
| FND-006 | An unresolved command never falls through to inherited `PATH`. |
| FND-007 | Parsing completes before any filesystem, process, network, policy, or evidence effect. |
| FND-008 | Values produced by expansion are authorized at the operation boundary. |
| FND-009 | Runtime state is rooted in an explicit `state_root`; project effects are rooted in an explicit `cwd`. |
| FND-010 | A nonzero child or builtin exit is an `ExecutionOutcome::Completed`, not a runtime error. |
| FND-011 | Timeout and cancellation report whether descendant cleanup completed. |
| FND-012 | Retained output is bounded while observed byte counts and SHA-256 digests cover the complete observed stream. |
| FND-013 | Production crates never depend on `flint-testkit`. |
| FND-014 | Unsafe Rust is forbidden except in `process/windows.rs` and `process/unix.rs`, where every unsafe block states its ownership invariant. |
| FND-015 | Public JSON uses `camelCase`; error codes and steer kinds use `snake_case`. |
| FND-016 | Directory enumeration, glob results, search results, and archive entries use byte-stable lexical ordering. |
| FND-017 | The tracked workspace builds and tests after relocation to an unrelated temporary directory. |

## 39. Foundation repository map

```text
.gitignore
Cargo.toml
Cargo.lock
README.md
crates/
  flint-core/
    Cargo.toml
    src/{lib,ast,error,expand,lexer,parser,steer}.rs
    tests/{language_contract,expansion_contract}.rs
  flint-runtime/
    Cargo.toml
    src/
      lib.rs
      api.rs
      archive.rs
      builtins.rs
      capability.rs
      evidence.rs
      executor.rs
      fetch.rs
      filesystem.rs
      find.rs
      host.rs
      local_host.rs
      policy.rs
      process/{mod,unix,windows}.rs
      search.rs
    tests/ (foundation and convergence contract suites)
  flint-cli/
    Cargo.toml
    src/main.rs
    tests/cli_contract.rs
  flint-testkit/
    Cargo.toml
    src/lib.rs
    src/bin/flint-fixture-child.rs
    tests/
      language_execution.rs
      capability_process.rs
      network_archive.rs
      independence.rs
```

Each source file has one responsibility:

- `flint-core` performs no I/O and reads no process environment.
- `filesystem.rs` is the only production module that calls filesystem mutation APIs.
- `process/` is the only production module that constructs operating-system processes.
- `fetch.rs` is the only production module that opens network connections.
- `local_host.rs` composes standalone policy, capability, and sink implementations.
- `executor.rs` coordinates already-typed components and contains no platform code.

## 40. Exact workspace dependencies

The root manifest starts with this complete dependency set:

```toml
[workspace]
resolver = "2"
members = [
  "crates/flint-core",
  "crates/flint-runtime",
  "crates/flint-cli",
  "crates/flint-testkit",
]

[workspace.package]
version = "0.1.0"
edition = "2021"
rust-version = "1.85"
publish = false

[workspace.dependencies]
async-trait = "0.1"
clap = { version = "4.5", features = ["derive"] }
directories = "6"
flate2 = "1"
futures-util = "0.3"
libc = "0.2"
regex = "1"
reqwest = { version = "0.12", default-features = false, features = ["rustls-tls", "stream"] }
serde = { version = "1", features = ["derive"] }
serde_json = "1"
sha2 = "0.10"
tar = "0.4"
tempfile = "3"
thiserror = "2"
tokio = { version = "1", features = ["fs", "io-util", "macros", "net", "process", "rt-multi-thread", "sync", "time"] }
tokio-util = { version = "0.7", features = ["rt"] }
url = "2"
windows-sys = { version = "0.61", features = [
  "Win32_Foundation",
  "Win32_Security",
  "Win32_Storage_FileSystem",
  "Win32_System_Console",
  "Win32_System_IO",
  "Win32_System_JobObjects",
  "Win32_System_Pipes",
  "Win32_System_Threading",
] }
zip = { version = "2", default-features = false, features = ["deflate"] }
```

Crate manifests use only these workspace dependencies:

| Crate | Dependencies |
|---|---|
| `flint-core` | `serde`, `thiserror` |
| `flint-runtime` | `async-trait`, `flate2`, `futures-util`, `regex`, `reqwest`, `serde`, `serde_json`, `sha2`, `tar`, `thiserror`, `tokio`, `tokio-util`, `url`, `zip`, `flint-core`; target-specific `libc` or `windows-sys` |
| `flint-cli` | `clap`, `directories`, `serde_json`, `tokio`, `flint-core`, `flint-runtime`; dev-only `tempfile` |
| `flint-testkit` | `serde_json`, `sha2`, `tar`, `tempfile`, `tokio`, `zip`, `flint-core`, `flint-runtime` |

The legal license selection remains intentionally unset until the repository owner makes
that decision. No worker adds a Cargo `license` value or license file speculatively.

Do not add a dependency merely because it appeared in a historical implementation.
Any addition requires a public behavior in this file, a focused test, and a documented
reason in the commit.

## 41. Exact foundation language

### 41.1 Grammar

`foundation-1` accepts this grammar and no larger grammar:

```text
script       := ws? and_or (line_break and_or)* ws?
and_or       := pipeline (ws? ("&&" | "||") ws? pipeline)*
pipeline     := command (ws? "|" ws? command)*
command      := (word | redirection)+
redirection  := fd? ("<" | ">" | ">>" | "<&" | ">&") ws? word
fd           := ASCII_DIGIT+
line_break   := ws? (";" | NEWLINE) ws?
word         := one or more literal, single-quoted, double-quoted, parameter,
                arithmetic, or command-substitution segments
ws           := one or more space or tab characters
```

An empty script is valid and produces an empty `Script`. Comments begin with `#` only
at an unquoted word boundary. Foundation words retain their raw spelling. Active `$()`
command substitutions are executed as nested Flint scripts through the normal parse,
policy, capability, evidence, and effect paths; their stdout is spliced into the word,
their stderr is forwarded to the outer command, and a nonzero nested status does not
abort the outer command. Substitutions in one word share private nested state, while
separate words start fresh state. Active backtick command substitution is rejected at
`check` time with `unsupported_construct`; single-quoted and escaped spellings remain
literal. Substitutions in redirection targets are rejected rather than executed.
Here-documents, functions, loops, conditionals, background execution, grouping,
subshell execution, and shell options are rejected before effects.

Windows drive paths retain backslashes when unquoted. Outside quotes, a backslash is
consumed only before whitespace or a Flint syntax metacharacter: ``| & ; < > ' " \\ $ `
~ * ? [ ] #``. Before every other character, including letters in a Windows path, the
backslash remains literal. Inside double quotes, only `\"`, `\\`, `\$`, and ``\` ``
consume the backslash. Single quotes are literal.

Redirections without an explicit descriptor use `0` for input and `1` for output.
Foundation descriptor duplication supports descriptors `0`, `1`, and `2`; the expanded
target of `<&` or `>&` must be one of those decimal values. Descriptor closing with `-`
is deferred. A pipeline returns the exit code of its final command. `&&` executes its
right pipeline only after exit `0`; `||` executes it only after a nonzero exit. A
single-command pipeline may update the execution's logical cwd for later lists; commands
inside a multi-command pipeline receive isolated cwd state and cannot change the parent.

### 41.2 AST contract

`flint-core/src/ast.rs` defines serializable structures with these exact public fields:

```rust
pub type NodeId = u64;

pub struct Span { pub start: usize, pub end: usize }
pub struct Script { pub id: NodeId, pub lists: Vec<AndOrList>, pub span: Span }
pub struct AndOrList {
    pub id: NodeId,
    pub first: Pipeline,
    pub rest: Vec<(AndOrOp, Pipeline)>,
    pub span: Span,
}
pub enum AndOrOp { And, Or }
pub struct Pipeline {
    pub id: NodeId,
    pub negated: bool,
    pub commands: Vec<SimpleCommand>,
    pub span: Span,
}
pub struct SimpleCommand {
    pub id: NodeId,
    pub words: Vec<Word>,
    pub redirections: Vec<Redirection>,
    pub span: Span,
}
pub struct Word {
    pub raw: String,
    pub span: Span,
    #[serde(skip, default)]
    pub offsets: Vec<usize>,
}
pub struct Redirection {
    pub fd: Option<u32>,
    pub kind: RedirectionKind,
    pub target: Word,
    pub span: Span,
}
pub enum RedirectionKind { Read, Write, Append, WriteBoth, DuplicateInput, DuplicateOutput }
```

Node IDs begin at `1` for each parse and increase in source-order allocation. They are
stable for identical UTF-8 input and are never hashes or process-global counters.

### 41.3 Expansion contract

```rust
pub struct ExpansionStatus {
    pub current: i32,
    pub last_substitution: Option<i32>,
}

pub struct SubstitutionResult {
    pub stdout: String,
    pub status: i32,
}

pub struct ExpansionContext<'a> {
    pub variables: &'a mut BTreeMap<String, String>,
    pub home: Option<&'a str>,
}

pub struct ExpandedWord {
    pub fields: Vec<String>,
    pub glob_masks: Vec<Vec<bool>>,
    pub requests_glob: bool,
}

pub fn command_substitutions(raw: &str) -> Result<Vec<String>, FlintError>;
pub fn parse(source: &str) -> Result<Script, FlintError>;
pub fn expand_word(
    word: &Word,
    context: &mut ExpansionContext<'_>,
    substitutions: &[SubstitutionResult],
    status: &mut ExpansionStatus,
) -> Result<ExpandedWord, FlintError>;
```

Expansion supports `$NAME`, `${NAME}`, `${NAME:-default}`, `$((integer expression))`,
quote removal, `$()` command-substitution splicing, unquoted Unicode whitespace field
splitting, leading unquoted `~`, and per-character glob provenance for unquoted `*`,
`?`, and `[...]`. Arithmetic supports decimal signed 64-bit integers, parentheses,
unary `+`/`-`, and `+ - * / %`; division by zero and overflow are typed errors. The
core scanner only extracts substitution bodies; the runtime supplies their results and
performs execution. Core never enumerates a directory or reads process environment.

## 42. Exact foundation runtime contract

### 42.1 Requests, limits, results, and errors

`flint-runtime/src/api.rs` defines:

```rust
pub struct ExecutionRequest {
    pub script: String,
    pub cwd: PathBuf,
    pub state_root: PathBuf,
    pub environment: BTreeMap<String, String>,
    pub limits: ExecutionLimits,
    pub correlation: BTreeMap<String, String>,
}

pub struct ExecutionLimits {
    pub timeout: Duration,
    pub stdout_retained_bytes: usize,
    pub stderr_retained_bytes: usize,
    pub combined_observed_bytes: u64,
    pub network_response_bytes: u64,
    pub archive_entries: u64,
    pub archive_expanded_bytes: u64,
    pub process_count: u32,
}

pub enum ExecutionOutcome { Completed, Denied, TimedOut, Cancelled, Failed }

pub struct OutputDescriptor {
    pub retained: Vec<u8>,
    pub observed_bytes: u64,
    pub sha256: String,
    pub truncated: bool,
}

pub struct ExecutionResult {
    pub execution_id: String,
    pub outcome: ExecutionOutcome,
    pub shell_exit_code: Option<i32>,
    pub stdout: OutputDescriptor,
    pub stderr: OutputDescriptor,
    pub evidence: Vec<EvidenceEvent>,
    pub runtime_error: Option<FlintError>,
}

pub struct FlintError {
    pub code: ErrorCode,
    pub message: String,
    pub io_failure: Option<IoFailure>,
    pub span: Option<Span>,
    pub construct: Option<String>,
    pub steer: Option<Steer>,
    pub cleanup_complete: Option<bool>,
}

pub enum IoFailure { NotFound, PermissionDenied, NotADirectory, Other }

pub struct Steer {
    pub kind: String,
    pub command: Option<String>,
    pub details: BTreeMap<String, String>,
}
```

All these types derive `Debug`; public data types also derive `Clone`, `Serialize`, and
`Deserialize` where ownership permits. The default limits are 30 seconds, 1 MiB retained
per output stream, 64 MiB combined observed output, 16 MiB network body, 10,000 archive
entries, 512 MiB expanded archive bytes, and 32 processes.

Crossing the combined observed-output limit cancels active producers and yields
`ExecutionOutcome::Failed` with `output_limit_exceeded`. Retention limits alone do not
stop execution: readers continue hashing and counting until normal completion or a hard
limit. Digests cover every byte actually read before termination.

Stable foundation error codes are:

```text
parse_error
unsupported_construct
invalid_expansion
arithmetic_error
invalid_path
io_denied
policy_denied
approval_required
unsupported_option
capability_required
capability_unknown
capability_drift
capability_spawn_failed
execution_failed
network_denied
secret_egress_denied
network_limit_exceeded
archive_limit_exceeded
timed_out
cancelled
output_limit_exceeded
cleanup_failed
internal_error
```

`Completed` always has `shell_exit_code = Some(code)` and `runtime_error = None`, including
nonzero command exits. Every other outcome has a typed `runtime_error`; its shell exit is
`None` unless a root process produced a native status before the runtime-level failure.
Parse failure occurs before an execution handle exists and is returned directly from
`start`. Denial, timeout, cancellation, cleanup failure, and execution failure after
`start` resolve the handle with an `ExecutionResult`, allowing output and evidence to be
preserved. `Err(FlintError)` from `wait` is reserved for a runtime task panic or an
unrecoverable host-sink failure that prevents construction of a result.

### 42.2 Runtime and cancellation

```rust
pub struct FlintRuntime { /* private services */ }
pub struct FlintRuntimeBuilder { /* optional service slots */ }
pub struct ExecutionHandle { /* private task, cancellation, events */ }

impl FlintRuntime {
    pub fn builder() -> FlintRuntimeBuilder;
    pub async fn start(&self, request: ExecutionRequest)
        -> Result<ExecutionHandle, FlintError>;
    pub async fn execute(&self, request: ExecutionRequest)
        -> Result<ExecutionResult, FlintError>;
}

impl FlintRuntimeBuilder {
    pub fn new() -> Self;
    pub fn policy_engine(self, value: Arc<dyn PolicyEngine>) -> Self;
    pub fn capability_resolver(self, value: Arc<dyn CapabilityResolver>) -> Self;
    pub fn evidence_sink(self, value: Arc<dyn EvidenceSink>) -> Self;
    pub fn event_sink(self, value: Arc<dyn EventSink>) -> Self;
    pub fn mutation_sink(self, value: Arc<dyn WorkspaceMutationSink>) -> Self;
    pub fn build(self) -> Result<FlintRuntime, BuilderError>;
}

impl ExecutionHandle {
    pub fn id(&self) -> &str;
    pub fn cancel(&self);
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<RuntimeEvent>;
    pub async fn wait(self) -> Result<ExecutionResult, FlintError>;
}
```

`start` parses synchronously before constructing the task. `execute` is exactly
`start(request).await?.wait().await`. Dropping a handle does not cancel it. `cancel`
is idempotent. Timeout and cancellation terminate the owned process tree, drain or
close readers, reap the root, emit final evidence, and then resolve `wait`.

`build` lists every missing service in the fixed order `policy`, `capabilities`,
`evidence`, `events`, `mutations`. It never supplies ambient defaults. `LocalHost`
constructs and provides the standalone defaults explicitly.

### 42.3 Narrow host interfaces

The foundation uses these exact async traits:

```rust
#[async_trait]
pub trait PolicyEngine: Send + Sync {
    async fn evaluate(&self, request: AuthorizationRequest)
        -> Result<PolicyDecision, HostError>;
}

#[async_trait]
pub trait CapabilityResolver: Send + Sync {
    async fn resolve(&self, request: CapabilityRequest)
        -> Result<CapabilityResolution, HostError>;
}

#[async_trait]
pub trait EvidenceSink: Send + Sync {
    async fn append(&self, event: EvidenceEvent) -> Result<(), HostError>;
}

#[async_trait]
pub trait EventSink: Send + Sync {
    async fn emit(&self, event: RuntimeEvent) -> Result<(), HostError>;
}

#[async_trait]
pub trait WorkspaceMutationSink: Send + Sync {
    async fn append(&self, event: WorkspaceMutationEvent) -> Result<(), HostError>;
}
```

The supporting public types are:

```rust
pub struct HostError { pub code: String, pub message: String }
pub struct BuilderError { pub missing: Vec<&'static str> }

pub enum AuthorizationRequest {
    FileRead { execution_id: String, path: PathBuf },
    FileWrite { execution_id: String, path: PathBuf },
    FileDelete { execution_id: String, path: PathBuf },
    NetworkConnect { execution_id: String, url: String },
    ExternalProcess { execution_id: String, command: String, executable: PathBuf, cwd: PathBuf },
    ArchiveExpand { execution_id: String, source: PathBuf, destination: PathBuf },
}

pub enum PolicyDecision {
    Allow,
    Deny { code: ErrorCode, reason: String, steer: Option<Steer> },
}

pub struct CapabilityRequest {
    pub execution_id: String,
    pub command: String,
}

pub struct EvidenceEvent {
    pub execution_id: String,
    pub sequence: u64,
    pub kind: String,
    pub fields: BTreeMap<String, serde_json::Value>,
}

pub enum RuntimeEvent {
    Started { execution_id: String },
    Stdout { execution_id: String, bytes: Vec<u8> },
    Stderr { execution_id: String, bytes: Vec<u8> },
    Evidence(EvidenceEvent),
    Finished { execution_id: String, outcome: ExecutionOutcome },
}

pub struct WorkspaceMutationEvent {
    pub project_root: PathBuf,
    pub epoch: u64,
    pub operation_id: String,
    pub paths: Vec<PathBuf>,
    pub complete: bool,
}
```

Every authorization path is lexically normalized before evaluation and canonically
rechecked at operation time. There is no boolean autoapproval field. Evidence sequence
numbers begin at `1` per execution and increase monotonically. The runtime emits
`Started` first and `Finished` exactly once.

Execution IDs are `flint-` followed by 32 lowercase hexadecimal characters. The local
host hashes the process ID, a process-start timestamp, an atomic request counter, the
canonical cwd bytes, and the script bytes, then retains the first 16 digest bytes. Tests
assert shape and per-process uniqueness, not a fixed value. Mutation epochs are a
request-wide atomic counter beginning at `1`; nested substitutions share that counter.
An operation ID is `<execution-id>:<epoch>`.

`CapabilityResolution` is:

```rust
pub enum CapabilityResolution {
    Granted(CapabilityGrant),
    KnownUnavailable(CapabilityRequest),
    Denied { reason: String },
    Unknown,
}

pub struct CapabilityGrant {
    pub command: String,
    pub executable: PathBuf,
    pub sha256: String,
    pub environment: BTreeMap<String, String>,
}
```

The runtime verifies that `executable` is absolute, hashes it immediately before spawn,
and rejects drift. It passes the verified absolute path to the process supervisor.

### 42.4 Concrete local host

**Historical foundation contract only.** The API and policy below describe the
completed `foundation-1` milestone; their loopback-only default and workspace
containment are **not** the production standalone authority contract. The
production requirements in Sections 3.11, 17.6-17.8 and 23.1 supersede these
defaults.

`LocalHost::open` is production code, not a test fixture:

```rust
pub struct LocalHostOptions {
    pub workspace_root: PathBuf,
    pub state_root: PathBuf,
    pub noninteractive: bool,
}

pub struct LocalHost { /* private concrete services */ }

impl LocalHost {
    pub async fn open(options: LocalHostOptions) -> Result<Self, FlintError>;
    pub fn runtime(&self) -> &FlintRuntime;
}
```

The local host canonicalizes or creates both roots, rejects a state root nested inside
the workspace, loads `state_root/capabilities-v1.json`, and uses an append-only JSONL
evidence file under `state_root/evidence/`. Its foundation policy allows reads and
writes within the workspace, denies paths escaping it, allows loopback HTTP, and denies
non-loopback network and unknown external processes with structured steering.

The capability file is:

```json
{
  "schemaVersion": 1,
  "commands": {
    "example": {
      "executable": "/absolute/path/to/program",
      "sha256": "64-lowercase-hex-characters",
      "environment": {}
    }
  }
}
```

Unknown fields are rejected. The file is optional; absence means an empty registry.
Inherited environment and `PATH` are never consulted.

## 43. Foundation builtin contract

The exact foundation builtins are:

```text
printf echo pwd cd cat ls mkdir rm cp mv touch diff du
head tail wc sort uniq grep find xargs test sha256sum
fetch tar zip unzip : true false
```

Supported options are intentionally narrow:

- `printf`: `%s`, `%d`, `%c`, `%%`, and backslash escapes. `%d` accepts signed
  decimal, leading-zero octal, and `0x`/`0X` hexadecimal; invalid input prints
  its parsed numeric prefix (or `0`), writes a diagnostic, and returns status
  1; overflow saturates at the signed 64-bit limit and does the same. `%c`
  writes the first argument byte, or NUL for an empty or missing argument.
  Escapes include `\a`, `\b`, `\e`/`\E`, `\f`, `\n`, `\r`, `\t`, `\v`, `\\`,
  and `\0` followed by up to two octal digits; unknown escapes remain literal.
  A literal field width pads the value to a minimum byte count: right-aligned
  by default, left-aligned with `-`. String precision truncates bytes; decimal
  precision sets a minimum digit count (zero with precision zero emits no
  digits). `0` pads signed decimals after the sign unless a precision or `-`
  is present. Field padding uses the existing execution output budget. Dynamic
  widths/precisions (`*`), floats, and format-driven assignments are not supported.
- `echo`: only an exact leading `-n` is parsed as an option; later `-n` and
  other dash-prefixed words are literal operands.
- Native `ls` supports newline-delimited and long listings, recursive sections
  (`-R`), size (`-S`) or time (`-t`) ordering, human sizes (`-lh`), tested
  `--ignore` patterns and `--time-style=long-iso`. Existing dot-file, operand
  and section ordering still apply. Recursive/metadata reads require the actual
  descendant grants; listing an entry does not grant a traversal through it.
  Unavailable POSIX ownership/mode fields are not fabricated on Windows.
- `mkdir`: `-p`.
- `rm`: `-f`, `-r`, `-rf`; root deletion and workspace escape are always denied.
- `cp`: files and `-r` directories; no metadata-preservation claims.
- `mv`: workspace-local rename, with copy-and-delete fallback through the broker.
- Native `diff` compares two operands; normal, brief, recursive, labelled unified
  and context output are available. `--strip-trailing-cr` strips CR before LF;
  `-w` ignores ASCII whitespace within each record, not entire blank records.
  `-U N`/`-C N` choose context width. Recursive `--exclude` supports basename
  literals, `*` and `?` (not bracket classes or escapes). `--{old,new,changed,unchanged}-group-format=...`
  supports literals, `%%`, `%<`, `%>` and `%=` within the existing output budget.
  Equal/different/trouble statuses are `0`/`1`/`2`; `-v` identifies Flint,
  not GNU diffutils. Unsupported syntax is a typed refusal, not a fallback to
  an external executable. These cases do not establish full GNU compatibility.
- Native `du` reports filesystem-reported allocated bytes, rounded up **after** summing, with KiB display by default. The old logical-file view is available as `--apparent-size` (or `-b` for bytes); add `--count-links` to charge each hard-link name separately. `-B1` displays allocated bytes without rounding. `-m` selects MiB, `-h` human units, `-s` the operand total, `-d N`/ `--max-depth=N` limits displayed depth only, and `-x` excludes other devices from each operand. Reparse descendants are not traversed. Windows uses allocation from the authorized object handle, including resident, compressed and sparse storage, not Git-for-Windows block emulation or whole-volume overhead. Totals need not equal GNU/MSYS output.
- `head`/`tail`: `-n N` and `-c N`.
- `wc`: `-l`, `-w`, `-c`.
- `sort`: `-r`, `-n`, `-u`.
- `uniq`: `-c`.
- `grep`: `-n`, `-i`, `-v`, `-E`, `-F`, `-r`; ordinary file operands are
  searched in written order, with `filename:` and optional `line:` prefixes
  when more than one operand is successfully searchable. Operand failures are
  reported in order while later operands continue; status is `0` for a match,
  `1` for no match, and `2` when any operand could not be searched.
- `find`: roots plus `-name`, `-iname`, `-path`, `-ipath`, `-type f|d`,
  `-maxdepth N`, `-mtime`, `-mmin`, `-newermt`, `-size`, parenthesized groups,
  `!`/`-not`, implicit or explicit `-a`/`-and`, `-o`/`-or`, `-print`, `-print0`, three literal `-printf` formats (below),
  and `-prune`.
- `xargs`: `-0`, `-n N`; it dispatches only through the same builtin/capability registry.
- `test`: unary `-e -f -d -s`, string `= !=`, integer `-eq -ne -lt -le -gt -ge`.
- `sha256sum`: files or stdin.
- `tar`: `tar -cf ARCHIVE PATH...`, `tar -czf ARCHIVE PATH...`,
  `tar -xf ARCHIVE [-C DIR]`, and `tar -xzf ARCHIVE [-C DIR]`.
- `zip`: `zip ARCHIVE PATH...`.
- `unzip`: `unzip ARCHIVE [-d DIR]`.
- `fetch`: `fetch [-o PATH] URL`; only `http` and `https`.

For builtins other than `echo`, `:`, `true`, and `false`, every unlisted option
returns `unsupported_option`. The exception is `find`, whose unlisted
predicates and unsupported type/unit spellings follow the reference contract:
`unsupported_construct` naming the owned surface, while a missing flag operand
and invalid numeric values stay `execution_failed`. The `:`, `true`, and
`false` builtins ignore all
arguments, including dash-prefixed arguments, and return statuses `0`, `0`, and
`1`, respectively. Builtins never invoke external programs. Pipelines use
bounded Tokio channels.
Redirections apply left-to-right.
`/dev/null` and `NUL` resolve to the same virtual null device on every platform.

`grep` uses Rust `regex` syntax for default and `-E` modes; `-F` is literal. Its
multi-file contract does not add `-o`, `-l`, `-L`, `-c`, `-h`, or `-H`; those remain
honest refusals. `find` does not follow directory symlinks; `-exec`, `-execdir`,
`-delete`, and `-ok` are policy-denied. `-print0` terminates each selected path with NUL.
`-printf` accepts the literal formats `%f\n`, `%s\t%p\n`, and `%T@ %p\n` only;
it never follows a link to obtain output metadata. Windows reparse-point sizes
are not available in this representation, so that size record is refused. `-xdev`
and `-newer REFERENCE` remain unsupported. `find -newermt` accepts `YYYY-MM-DD`, `YYYY-MM-DD HH:MM`, and
`YYYY-MM-DD HH:MM:SS` (non-padded digit fields included) in the host's local
timezone — resolved through the OS timezone rules, refusing skipped DST
readings — and selects strictly newer entries, so a file stamped at the exact
threshold instant is not selected. Signed integer seconds, minutes, or hours, with
an optional trailing `ago`, compare against the same clock instant for the entire
traversal. Calendar-relative days, weeks, months, and years are not supported.
`xargs` performs no invocation for empty input and
splits non-`-0` input on ASCII whitespace with Flint quote parsing disabled. Recursive
file operations never follow symlinks and apply lexical ordering before effects.

Globs are enumerated by the filesystem broker after policy approval. Results are sorted.
An unmatched glob remains literal. File mutations are prepared under an authorized
temporary directory when atomic commit is required, then committed and reported through
`WorkspaceMutationSink`.

Archive extraction first validates every entry. Absolute paths, `..` traversal,
alternate data streams, device names, symlinks, hard links, and entries exceeding limits
cause the complete operation to fail before destination commit.

`fetch` authorizes the normalized URL before connection and after every redirect.
User-info credentials are rejected before DNS or connection. Response bodies stream
through the byte limit and never buffer without a cap.

## 44. Process ownership contract

`process/mod.rs` accepts only:

```rust
pub struct ProcessSpec {
    pub executable: PathBuf,
    pub args: Vec<OsString>,
    pub cwd: PathBuf,
    pub environment: BTreeMap<OsString, OsString>,
    pub stdin: ProcessStdin,
}
```

It rejects a relative executable. No other module imports `std::process::Command` or
`tokio::process::Command`.

On Windows, `process/windows.rs` creates inheritable pipes, creates the child suspended
with `CreateProcessW`, assigns it to a Job Object configured with
`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, and only then resumes the primary thread. Handles
are wrapped in owning types and closed exactly once. Cancellation terminates the job,
waits for the root process, and closes readers.

On Unix, `process/unix.rs` uses `setpgid(0, 0)` before exec. Cancellation sends `SIGTERM`
to the negative process-group ID, waits up to 500 milliseconds, sends `SIGKILL`, and
reaps the root process. Failure at any cleanup stage returns `cleanup_failed` with
`cleanup_complete = Some(false)`.

The fixture child has exact modes `echo`, `stderr`, `repeat`, `exit`, `sleep-ms`,
`spawn-child`, and `hold-child`. It never invokes a shell.

---

# Part III — Foundation Implementation Plan

> Agentic workers execute Tasks F1–F8 in order, preserve the checkboxes, use
> test-driven development, and commit only complete states. The task-level commit lines
> are suggested checkpoints, not required history: a clean public history may consolidate
> F1–F8 into one foundation commit after the complete Task F8 gate passes.

**Checklist status:** F1–F8 are complete in the current repository state. The checklist
below records the original execution sequence, including its historical RED and
compile-failure steps; those steps are evidence of how the completed implementation was
built, not failures expected from the current tree.

## Task F1 — Workspace, errors, AST, lexer, and parser

**Creates:** root manifest, `flint-core`, language tests, and lockfile.

- [x] Create the workspace exactly as Sections 39–40 specify.
- [x] Add `flint-core` with only `serde` and `thiserror`.
- [x] Write parser tests for empty input, comments, simple commands, quotes, Windows
      paths, pipelines, `&&`, `||`, semicolon/newline lists, ordered redirections,
      stable IDs, spans, and every rejected construct in Section 41.1.
- [x] Run `cargo test -p flint-core --test language_contract` and confirm compilation
      fails because the API is absent.
- [x] Implement lexer tokens with byte spans and quote state; implement recursive-descent
      parsing directly from the grammar in Section 41.1.
- [x] Implement the complete foundation error-code enum and steer lookup table.
- [x] Run:

```powershell
cargo test -p flint-core --test language_contract
cargo test -p flint-core
cargo check --workspace
```

- [x] Confirm no test reads another repository, environment configuration, or host shell.
- [x] Commit `feat(core): establish foundation language`.

## Task F2 — Deterministic expansion

**Creates:** `expand.rs` and expansion contract tests.

- [x] Write one failing table-driven test per expansion form in Section 41.3, including
      quote-sensitive field splitting, literal Windows backslashes, unset/default
      variables, arithmetic precedence, overflow, division by zero, tilde, and glob intent.
- [x] Confirm the test fails because `expand_word` is absent.
- [x] Implement a segment scanner and checked recursive-descent integer evaluator with
      explicit expression/term/factor precedence, without I/O, process environment
      access, floating point, `eval`, or shell execution.
- [x] Run:

```powershell
cargo test -p flint-core --test expansion_contract
cargo test -p flint-core
```

- [x] Commit `feat(core): add deterministic expansion`.

## Task F3 — Runtime contracts, filesystem broker, and concrete local host

**Creates:** runtime API, evidence, policy, filesystem, host traits, local host, testkit.

- [x] Add the exact runtime/testkit dependencies from Section 40.
- [x] Write compile-failing tests for every public structure and method in Section 42.
- [x] Write failing local-host tests proving workspace reads/writes succeed, escapes and
      symlink escapes fail, state cannot nest inside the workspace, absent capability
      files mean an empty registry, malformed registries fail closed, and evidence JSONL
      is append-only.
- [x] Add an end-to-end filesystem/search regression covering a canonical workspace root,
      native Windows input, mixed slash forms, and reuse of paths returned by `find`.
- [x] Implement API types, JSON naming, default limits, and builder missing-service errors.
- [x] Implement the filesystem broker with canonical operation-time boundary checks,
      atomic replacement, sorted enumeration, virtual null, and mutation events.
- [x] Implement `LocalHost::open` and the exact foundation policy from Section 42.4.
- [x] Run:

```powershell
cargo test -p flint-runtime --test runtime_contract
cargo test -p flint-testkit
cargo test --workspace
```

- [x] Commit `feat(runtime): establish standalone runtime boundaries`.

## Task F4 — Builtins, pipelines, redirections, and search

**Creates:** builtin registry, executor, search implementation, end-to-end language tests.

- [x] Write failing tests for every builtin and every supported option in Section 43.
      Each unsupported option receives its own table row expecting `unsupported_option`.
- [x] Add end-to-end tests for multi-stage pipelines, short-circuit lists, isolated `cd`
      state per pipeline member, ordered descriptor duplication, bounded pipeline queues,
      post-expansion redirection denial, deterministic glob/search order, and mutation events.
- [x] Confirm failures occur because registry/executor behavior is absent.
- [x] Implement builtins directly from Section 43. Do not translate commands to another
      language and do not add undocumented compatibility.
- [x] Run focused tests twice with one test thread, then the workspace:

```powershell
cargo test -p flint-testkit --test language_execution -- --test-threads=1
cargo test -p flint-testkit --test language_execution -- --test-threads=1
cargo test --workspace
```

- [x] Commit `feat(runtime): execute governed builtins`.

## Task F5 — Capability registry and owned external processes

**Creates:** capability registry, platform supervisors, fixture child, lifecycle tests.

- [x] Implement the fixture child modes from Section 44 and expose its path to integration
      tests using a macro that expands `env!("CARGO_BIN_EXE_flint-fixture-child")`.
- [x] Write failing tests for empty-registry denial, inherited-`PATH` rejection, exact
      absolute execution, digest drift, explicit child environment, nonzero exit,
      stdout/stderr truncation with full observed hashes, timeout, cancellation, descendant
      cleanup, and process-count enforcement.
- [x] Implement registry parsing with unknown-field rejection and lowercase SHA-256 checks.
- [x] Implement Windows and Unix process ownership exactly as Section 44 specifies.
- [x] Verify lifecycle tests twice serially:

```powershell
cargo test -p flint-testkit --test capability_process -- --test-threads=1
cargo test -p flint-testkit --test capability_process -- --test-threads=1
cargo test --workspace
```

- [x] Inspect the operating-system process list after each focused run and confirm no
      fixture child remains.
- [x] Commit `feat(runtime): govern and own external processes`.

## Task F6 — Governed network and safe archives

**Creates:** first-party fetch and archive modules with local deterministic fixtures.

- [x] Build an in-process loopback HTTP fixture supporting fixed bodies, redirects,
      delayed chunks, and over-limit responses.
- [x] Build ZIP and TAR fixtures for valid content, traversal, absolute paths, excessive
      entries, excessive expansion, and link entries.
- [x] Write failing tests for every network and archive rule in Section 43, including
      authorization after redirects and all-or-nothing archive commit.
- [x] Implement `fetch` with the configured Rustls client and streamed limits.
- [x] Implement archive validation as a complete first pass followed by extraction into
      an authorized temporary directory and atomic brokered commit.
- [x] Run:

```powershell
cargo test -p flint-testkit --test network_archive -- --test-threads=1
cargo test --workspace
```

- [x] Commit `feat(runtime): add governed fetch and safe archives`.

## Task F7 — Standalone CLI

**Creates:** the `flint` binary and CLI contract tests.

The exact CLI is:

```text
flint [--json] check <SCRIPT>
flint [--json] run <SCRIPT> --cwd <PATH> [--state-dir <PATH>]
flint version
```

`check` never opens runtime state. `run` requires `--cwd`; state defaults through the
platform-standard user-data directory from `directories`. A noninteractive CLI never
prompts. Human mode writes retained stdout/stderr as bytes and returns the script exit
code after completed execution. Structural/runtime errors use exit `64`; policy or
capability denials use `77`; timeout/cancellation uses `124`; internal failure uses `70`.
JSON mode writes one canonical result or error object to stdout and diagnostics to stderr.

Canonical foundation JSON envelopes are:

```json
{"ok":true,"check":{"languageProfile":"foundation-1","ast":{}}}
{"ok":true,"result":{"executionId":"flint-...","outcome":"completed","shellExitCode":0,"stdout":{},"stderr":{},"evidence":[],"runtimeError":null}}
{"ok":false,"error":{"code":"unsupported_construct","message":"...","span":null,"construct":"if","steer":null,"cleanupComplete":null}}
```

The objects represented by `{}` are the `camelCase` serialization of the public types
in Sections 41–42; fields are never silently omitted. Byte vectors serialize as JSON
integer arrays in the foundation profile. A later protocol may add negotiated binary
encodings without changing this envelope.

- [x] Scaffold `flint-cli` with `clap`, `directories`, both production crates,
      `serde_json`, and `tokio`; use `tempfile` only as a dev dependency.
- [x] Write failing subprocess tests for all three commands, human/JSON output, every
      exit-code class, explicit cwd, default/explicit state, and noninteractive denial.
- [x] Implement the thin CLI using only public `flint-core` and `flint-runtime` APIs.
- [x] Run:

```powershell
cargo test -p flint-cli --test cli_contract
cargo run -p flint-cli -- version
cargo run -p flint-cli -- --json check "printf ok | grep ok"
cargo test --workspace
```

- [x] Commit `feat(cli): add standalone check run and version`.

## Task F8 — Independence, relocation, and foundation acceptance

**Creates:** executable architecture gates and final foundation evidence.

- [x] Add a test that runs `cargo metadata --no-deps --format-version 1` and proves every
      package manifest and path dependency is inside the canonical workspace root.
- [x] Add a source-boundary test proving only `process/` imports process constructors,
      only `filesystem.rs` mutates files, and only `fetch.rs` constructs network clients.
- [x] Add a relocation test that copies the repository while excluding `.git`, `target`,
      `.serena`, and `.planning-local`; run `cargo test --workspace` in the copy with
      `FLINT_RELOCATION_CHILD=1`; skip only recursive relocation in the child.
- [x] Prove each gate detects a deliberate temporary violation, then remove the violation.
- [x] Run the complete release-candidate gate from a fresh process:

```powershell
cargo metadata --no-deps --format-version 1
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets --locked --offline -- -D warnings
cargo run -p flint-cli -- version
cargo run -p flint-cli -- --json check "find src -name *.rs | xargs grep -n Flint"
git status --short
```

- [x] Confirm metadata contains no outside path, all commands exit zero, no fixture process
      remains, and Git status contains only the intended acceptance files.
- [x] Commit `test: enforce standalone foundation independence`.

## 45. Foundation completion gate

The foundation is complete when:

1. Tasks F1–F8 pass in the final tracked state. They may be separate passing commits or
   one clean-history foundation commit created only after the complete gate passes.
2. Every command in Task F8, including Clippy with unmodified `-D warnings`, passes from
   a clean checkout. Any lint exception is scoped, justified next to the code, and retains
   enforcement for the rest of the workspace.
3. Windows and Unix process lifecycle suites pass twice without orphan processes.
4. No untracked or ignored local research file is needed.
5. The CLI executes a builtin pipeline and a digest-pinned fixture capability.
6. Network and archive tests use only repository-local loopback fixtures.
7. Relocation proves the workspace has no drive, username, repository, or product coupling.
8. Public behavior matches this file; deviations require updating this canonical contract
   before implementation.

This gate completes the `foundation-1` implementation milestone; it is not the stable
release gate. Item 3 requires Windows and at least one Unix host. The Tier 1 matrix in
Section 5 still requires real macOS ARM64 CI, installer verification, and clean-machine
acceptance before any stable release or all-Tier-1 completion claim.

Later plans may split this document by section ID. Until a commit explicitly transfers
authority, this file remains the single canonical public source of truth.
