# Host handoff: embedding Flint Symbol Intelligence

Status: the path described here is implemented and executed by
`crates/flint-cli/tests/symbol_host_handoff_example.rs` against the four real
production language servers.

This document is the public integration example required by F05. It shows how an
embedding harness supplies its own authorization policy, how Flint enforces that
policy at its effect boundaries, and how a mutating symbol operation is applied
only after the host approves it.

## The contract in one sentence

**One Flint runtime, different hosts, different configurations, the same
enforcement machinery.** The host chooses the policy; Flint enforces it; an
agent never chooses its own authority.

## What the host supplies

| Input | Meaning |
| --- | --- |
| `workspace_root` | The project the host is exposing. |
| `state_root` | Flint's managed state (components, activation records, evidence). Must be the same root the host runtime was given. |
| `HostPolicyConfig` | The host's own effect rules: filesystem mode and roots, network mode and origins, process mode, and the control-plane exclusions. |
| Approval responder | The host's decision channel for prepared mutations. Flint never approves on its own behalf. |

`HostPolicyConfig::load(profile, policy_file, workspace, state_root)` builds a
validated configuration from a named profile or an explicit policy file. The
profiles are `Operator`, `Locked`, `Headless`, `TrustedWorkspace`, and
`Supervised`. `Supervised` currently fails with `approval_required` because a
generalized trusted approval responder is not part of this release — it does not
silently fall back to `Operator`.

A harness that already owns a configured runtime should use
`open_symbols_context_from_runtime` instead, which reuses that runtime's exact
`PolicyEngine` and approval broker. No operator defaults are consulted on either
path.

## Example

```rust
use flint_cli::open_symbols_context_with_policy;
use flint_runtime::host::{AuthorizationRequest, PolicyDecision};
use flint_runtime::production_host::{HostPolicyConfig, PolicyProfile};
use flint_symbols::{
    RenameSymbolRequest, SymbolApprovalControl, SymbolCancellation, SymbolTarget,
};
use std::path::PathBuf;
use std::sync::Arc;

// 1. The harness chooses the policy. TrustedWorkspace permits workspace writes
//    and denies network egress. This is not the operator profile.
let policy = HostPolicyConfig::load(
    PolicyProfile::TrustedWorkspace,
    None,
    &project,
    &state,
)?;

let context = open_symbols_context_with_policy(
    &project,
    state.clone(),
    false,
    None,
    policy,
).await?;

// 2. Flint enforces the supplied policy at its effect boundaries.
let allowed = context.network_policy.evaluate(AuthorizationRequest::FileWrite {
    execution_id: "handoff".into(),
    path: project.join("main.go"),
}).await?;
assert!(matches!(allowed, PolicyDecision::Allow));

let denied = context.network_policy.evaluate(AuthorizationRequest::NetworkConnect {
    execution_id: "handoff".into(),
    url: "https://example.com/".into(),
}).await?;
assert!(matches!(denied, PolicyDecision::Deny { .. }));

// 3. Activate the servers the host wants.
context.symbols.activate(vec![
    flint_symbols::LanguageKey::Go,
    flint_symbols::LanguageKey::TypeScript,
    flint_symbols::LanguageKey::Python,
    flint_symbols::LanguageKey::Rust,
]).await?;

// 4. Prepare a rename. Preparation never mutates anything.
let plan = context.symbols.prepare_rename(
    RenameSymbolRequest {
        target: SymbolTarget::Position {
            path: PathBuf::from("main.go"),
            line: 3,
            column: 6,
        },
        new_name: "Renamed".into(),
        preview_only: false,
    },
    SymbolCancellation::new(),
).await?;

// 5. The host approves this exact plan through its own broker, then Flint applies it.
let broker = Arc::clone(&context.broker);
let plan_id = plan.plan_id.clone();
let responder = tokio::spawn(async move {
    for _ in 0..600 {
        for pending in broker.pending().await {
            if pending.plan_id == plan_id {
                let _ = broker.respond(&pending.approval_id, true).await;
                return;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
});
let commit = context.symbols.apply_rename(&plan.plan_id).await;
responder.abort();
```

## Rules the host can rely on

- **No self-granted authority.** There is no `--yes`, no environment bypass, and
  no model-callable approval. `symbols.rename.apply` consumes a plan the host
  already authorized.
- **Preparation is inert.** `prepare_rename` and `--preview` produce a complete
  plan and request no authority; the workspace is unchanged.
- **Typed failures.** Policy refusal is a typed error (`policy_denied`,
  `network_denied`, `approval_required`), distinct from a transport failure and
  distinct from a missing release artifact.
- **Positions are one-based Unicode scalars.** A target is
  `<path>:<line>:<column>` in the CLI and `SymbolTarget::Position` in the API.
- **A path identifies the language.** With more than one language selected, a
  read query must name the file so the request identifies exactly one selected
  language; otherwise it fails with `symbol_language_not_selected`.
- **Control-plane separation.** Ordinary commands cannot administer Flint's
  managed state. Install and repair request `FileWrite` on managed component
  paths through the same `PolicyEngine` — the installer has no separate grant
  system.

## Verification

```sh
FLINT_RUN_REAL_SEMANTICS=1 \
FLINT_TEST_SYMBOL_STATE=<prepared state root> \
cargo test -p flint-cli --test symbol_host_handoff_example \
  -- --ignored --nocapture --test-threads=1
```

The test asserts the allowed write, the denied network connect, and a real
rename applied through the host broker for each of Go, TypeScript, Python, and
Rust. It is F05 evidence on the host platform only; it is not F06
cross-platform certification.
