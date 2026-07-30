<p align="center">
  <img src="./assets/flint-logo.png" alt="Flint" width="720">
</p>

# Flint

Flint is an agent-native command language and governed execution runtime.

It provides Bash-like command ergonomics without forwarding submitted scripts to Bash,
PowerShell, `cmd.exe`, or another host shell. Flint parses commands itself, evaluates
policy at typed effect boundaries, owns launched process trees, and produces structured
evidence about what actually happened.

> **Project status:** The canonical product contract and standalone foundation plan are
> complete. Runtime implementation has not started.

## Canonical source of truth

[FLINT_STANDALONE.md](./FLINT_STANDALONE.md) is the canonical specification,
architecture, public contract, and foundation implementation plan.

The canonical document contains:

- the complete standalone product contract;
- supported-platform and language-profile requirements;
- runtime, policy, capability, process, filesystem, network, and evidence contracts;
- the exact `foundation-1` API and dependency choices;
- Tasks F1–F8 with test commands and completion gates;
- the end-state roadmap beyond the foundation milestone.

When this README, an implementation note, historical behavior, or source code conflicts
with the canonical document, `FLINT_STANDALONE.md` wins.

## Core guarantees

- **No ambient shell:** Flint never forwards a submitted script to a host shell.
- **No ambient `PATH`:** External commands require explicit, digest-pinned capabilities.
- **Parse before effects:** Complete parsing and static validation precede execution.
- **Dynamic re-gating:** Expanded paths, commands, URLs, and redirections are authorized
  at their operation boundaries.
- **Process ownership:** Flint owns launched process trees and cleans up descendants after
  cancellation or timeout.
- **Bounded execution:** Time, output, process count, network bodies, archive expansion,
  queues, and scans have explicit limits.
- **Structured denials:** Policy and capability failures use stable codes with recovery
  steering where a sanctioned next step exists.
- **Honest evidence:** Flint distinguishes completed command failures from runtime failures
  and never claims assurance it cannot prove.
- **Host independence:** Embedding applications depend on public Flint APIs; Flint does
  not depend on an embedding product.

## Foundation milestone

The first implementation milestone builds:

- `flint-core`: deterministic parsing, ASTs, errors, steering, and expansion;
- `flint-runtime`: governed effects, builtins, capabilities, process ownership, networking,
  archives, evidence, and a concrete standalone local host;
- `flint-cli`: `flint check`, `flint run`, and `flint version`;
- `flint-testkit`: deterministic fixtures and independence, lifecycle, and relocation gates.

The foundation intentionally defers the full agent-shell profile, named sessions,
cross-process protocols, language clients, MCP, installers, signing, and Symbol
Intelligence. Those remain defined by the canonical end-state contract.

## Implementation order

The foundation plan is organized into eight reviewable tasks:

1. Workspace, errors, AST, lexer, and parser
2. Deterministic expansion
3. Runtime contracts, filesystem broker, and concrete local host
4. Builtins, pipelines, redirections, and search
5. Capability registry and owned external processes
6. Governed network and safe archives
7. Standalone CLI
8. Independence, relocation, and foundation acceptance

Start with [Part III of the canonical plan](./FLINT_STANDALONE.md#part-iii--foundation-implementation-plan)
and execute the tasks in order.

## Repository principles

- Public builds, tests, and documentation must stand alone.
- Private extraction notes are optional implementation aids, never dependencies.
- New behavior is added to the canonical contract before implementation.
- Production crates never depend on the testkit.
- Repository relocation is an executable release gate.
- Unsupported behavior fails explicitly instead of approximating compatibility.

## Current repository contents

At this stage the repository intentionally contains only:

- this landing page;
- the canonical standalone document;
- repository ignore rules.

Implementation commits will add the Rust workspace task by task after the foundation plan
is accepted for execution.
