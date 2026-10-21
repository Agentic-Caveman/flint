<p align="center">
  <img src="./assets/flint-logo.png" alt="Flint" width="720">
</p>

**An agent-native command language and governed execution runtime.**

Flint gives coding agents familiar, shell-like command ergonomics without handing their
scripts to Bash, PowerShell, `cmd.exe`, or another ambient host shell.

> **Project status:** The standalone `foundation-1` milestone is implemented and tested on Windows and Linux. macOS Tier 1 verification is still required before a stable release.
> Flint is still early software: there are no supported release artifacts yet, and it is not ready for production use.

## What is Flint?

Flint is a command language and runtime designed for software agents. It parses scripts,
expands values, runs first-party builtins, resolves external tools through explicit
capabilities, asks policy for authority at typed effect boundaries, owns launched process
trees, and records structured evidence about execution.

It can run as a standalone CLI or be embedded behind public Rust host interfaces. Flint
itself has no dependency on a particular agent framework or embedding product.

## What problem does it solve?

Traditional shells combine syntax, ambient executable discovery, process launching,
filesystem access, and user authority behind a string. That makes an agent command hard
to inspect, govern, reproduce, and explain.

Flint separates those responsibilities. A submitted command becomes a deterministic
execution plan whose capabilities and concrete effects are checked before use.

## What does using it look like?

Flint intentionally starts with familiar syntax:

```text
find src -name '*.rs' | xargs grep -n TODO
```

The standalone CLI separates validation from execution:

```text
flint check "echo ready && printf '%s\n' Flint"
flint run "grep -n TODO src/main.rs | head -n 5" --cwd .
```

External commands never fall through to `PATH`. A host or local capability registry must
identify and SHA-256-pin an executable before policy can authorize it.

## Why is it different from Bash or PowerShell?

Flint does not wrap or sanitize another shell. It owns its lexer, parser, expansion,
builtins, filesystem and network brokers, capability resolution, process supervision,
errors, mutation events, and evidence model.

That provides one explicit execution contract across platforms and embedding hosts,
instead of changing behavior with the installed shell, profile, aliases, or `PATH`.

## Core guarantees

- Submitted scripts are never forwarded to an ambient shell.
- Unknown commands never fall through to inherited `PATH`.
- Scripts are parsed and statically checked before runtime effects begin.
- Filesystem paths and redirected targets are authorized after expansion and rechecked at use.
- External executables require explicit, digest-pinned capability grants.
- Windows Job Objects and Unix process groups own launched descendant trees.
- Output, time, process count, network bodies, and archive expansion are bounded.
- Denials and failures return stable codes, structured steering, and ordered evidence.
- The workspace builds and tests after relocation without another repository or product.

## What currently works?

The foundation includes deterministic parsing and expansion, including `$()` command
substitution; pipelines, redirections, globs, `&&` / `||`, and the documented builtin
set; brokered filesystem mutations;
host-configured HTTP(S) fetch; validated ZIP, TAR, and gzip-TAR operations; explicit
external capabilities; cross-platform process-tree cancellation; JSON results; and
`flint check`, `flint run`, and `flint version`.

The full `agent-shell-1` profile is not implemented: active backtick compatibility,
control flow, named sessions, and the other later language features remain outside the
current language profile. Signed release artifacts, stable packaging, secrets and
generalized approval suspension remain outstanding.

The optional Symbol Intelligence and stdio/MCP implementation exists on this integration
branch. Component delivery is published and byte-verified, and the Windows x86_64
real-server semantic, lifecycle, soak and warm-project latency gates pass. Linux
x86_64/aarch64 runtime certification and macOS verification remain outstanding, so
Symbol Intelligence is not yet a supported release feature on any platform.

## Production host selection

One Flint runtime, different host configurations, the same effect enforcement.
Direct `run`, operator symbol commands and doctor use `operator` by default,
including JSON and non-TTY invocation. Filesystem and valid HTTP(S) effects use
normal OS authority; control-plane records, safe archive validation, capability
pins, bounded resources and process ownership remain enforced.

```text
flint --json policy show
flint --policy-profile locked run "printf ready | grep ready" --cwd .
flint --policy-file <ABSOLUTE_PATH_TO_NETWORK_OFF_TOML> run "printf ready; fetch https://example.org/" --cwd .
```

The final example intentionally permits the local builtin and denies networking.
See [policy v1](docs/policy/host-policy-v1.md) and the checked-in
[network-off example](docs/policy/examples/network-off.toml). Invalid selected files
fail explicitly: no permissive fallback or implicit project authority. `supervised`
returns typed `approval_required` until a trusted generalized responder exists.
Stdio/MCP default to a documented restricted policy; trusted launchers select their
bootstrap configuration before protocol input. Rust embedders retain their supplied
policy services unchanged. An uncontained agent must not receive an escape route to
a separate operator executable; Flint does not claim OS-wide opaque-process control.
Interactive REPL and ambient PATH execution remain post-launch work.

## Can I install or try it?

There are no supported binaries or installers yet. Developers can build the current
foundation with Rust 1.85 or newer:

```text
git clone https://github.com/Agentic-Caveman/flint.git
cd flint
cargo test --workspace
cargo run -p flint-cli -- version
cargo run -p flint-cli -- run "echo hello" --cwd .
```

## Optional Bash differential audit

The comparison against a real Bash executable is intentionally ignored during
ordinary `cargo test --workspace` runs. Run it explicitly when collecting
release-readiness evidence:

```text
cargo test -p flint-testkit --test false_success_audit real_corpus_false_success_audit -- --ignored --exact --nocapture
```

This audit **fails** if Bash cannot be found or cannot execute its verification
command; it does not silently skip. On Windows, install Git for Windows or set
`FLINT_GIT_BASH` to the full path to `bash.exe`. On other platforms, `bash` must
be available on `PATH`, or `FLINT_GIT_BASH` may specify an explicit executable.
An invalid explicit path is an error, never a reason to select another Bash.

The audit currently *reports* known compatibility mismatches; a successful
test run confirms the audit executed, not that Flint has zero mismatches. A
separate release policy must assess its JSON findings before certifying parity.

## Specification and contributing

[FLINT_STANDALONE.md](./FLINT_STANDALONE.md) is the canonical product contract,
architecture, security model, public API definition, and foundation plan. Contributors
should treat it as the source of truth and preserve the executable independence,
relocation, and cross-platform contract tests in this repository.
