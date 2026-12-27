<p align="center">
  <img src="./assets/flint-logo.png" alt="Flint" width="720">
</p>

**An agent-native command language and governed execution runtime.**

Flint gives coding agents familiar, shell-like command ergonomics without handing their
scripts to Bash, PowerShell, `cmd.exe`, or another ambient host shell.

> **Preview status.** Windows x64 is the first release target, followed by Linux and macOS.
> The standalone `foundation-1` MSI and portable ZIP passed clean Windows 11 tests.
> The MSI also passed install and uninstall from a standard user account.

## Try the Windows x64 preview

The MSI and portable ZIP will be available on [GitHub Releases](https://github.com/Agentic-Caveman/flint/releases).
To try them before publication, follow the [Windows build instructions](./packaging/windows/README.md).

- **MSI:** Install Flint for your account. Open a new PowerShell window and run `flint version`.
  Remove Flint through **Settings → Apps → Installed apps**.
- **Portable ZIP:** Extract the ZIP, open PowerShell in the extracted folder, and run
  `.\flint.exe version`.

The preview packages are unsigned. Windows may show **Unknown Publisher** when
you open the downloaded MSI. Compare the package's SHA-256 hash with the
`SHA256SUMS.txt` published alongside it.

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

Direct CLI use defaults to `operator`: ordinary filesystem and HTTP(S) operations use
your OS permissions. Trusted launchers can narrow them with `--policy-profile` and
`--policy-file`; inspect the effective rules with `flint --json policy show`.
See the [host policy format](./docs/policy/host-policy-v1.md) for examples and limits.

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
policy-governed HTTP(S) fetch; validated ZIP, TAR, and gzip-TAR operations; explicit
external capabilities; cross-platform process-tree cancellation; JSON results; and
`flint check`, `flint run`, `flint policy show`, and `flint version`.

`agent-shell-1` is the default in this source build. It supports native control flow,
functions, here-documents and brokered script inclusion. Pass
`--language-profile foundation-1` to select the narrower grammar. See the
[language profile guide](./docs/agent-shell-1.md) for examples, status rules
and intentional differences from Bash. The language selector does not change
the host's authorization policy. Named sessions and process substitution are
not enabled by this selection.

Symbol Intelligence and its stdio/MCP adapters live on the
[Symbol Intelligence integration branch](https://github.com/Agentic-Caveman/flint/tree/codex/flint-symbol-intelligence-plan).
The Windows x64 preview from `main` ships the standalone CLI.

### Native text operands

The current runtime accepts multiple inputs for `head`, `tail`, `sort`, `cut`, `sed`
and `awk`, plus an explicit output for `uniq`. Counts restart for each head or tail
operand. Sort uses a single ordered set of records. Sed addresses span files
except during in-place editing. AWK keeps variables and NR across the run,
restarts FNR for each file and exposes the operand spelling through FILENAME.

The `command_operands` integration tests exercise the dispatcher, per-path
permissions, mutation results, cancellation and the combined output budget.
The reference executables are Git for Windows GNU coreutils 8.32, sed 4.9 and
GNU Awk 5.4.0 under `LC_ALL=C`. Run `cargo test -p flint-runtime --test
command_operands --test text_coreutils_parity --test c57_c58_parity --test
p207_sort_contract` with an external target directory.

## Continuous integration

[![Standalone CI](https://github.com/Agentic-Caveman/flint/actions/workflows/standalone-ci.yml/badge.svg?event=pull_request)](https://github.com/Agentic-Caveman/flint/actions/workflows/standalone-ci.yml)

Pull requests require DCO sign-off, formatting for changed Rust files, and
successful compilation and workspace tests on Windows x64, Linux x64 and
macOS ARM64. The separate manual qualification workflow runs the public
foundation checks and curated Bash comparison. See
[CONTRIBUTING.md](./CONTRIBUTING.md#continuous-integration) for details.

## Build from source

Build the current foundation with Rust 1.85 or newer.

```text
git clone https://github.com/Agentic-Caveman/flint.git
cd flint
cargo test --workspace
cargo run -p flint-cli -- version
cargo run -p flint-cli -- run "echo hello" --cwd .
```

## Optional timing and Bash checks

Ordinary tests verify sleep deadlines with a controllable clock and check that
overlong requests report the duration limit immediately. Run the latter check directly:

```text
cargo test -p flint-runtime --test c38_c42_c43_parity overlong_sleep_reports_the_limit_without_waiting -- --exact
```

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

The audit reports compatibility mismatches in its JSON output. Review those
findings when assessing parity, even if the test exits successfully.

## Specification and contributing

[FLINT_STANDALONE.md](./FLINT_STANDALONE.md) is the canonical product contract,
architecture, security model, public API definition, and foundation plan. Contributors
should treat it as the source of truth and preserve the executable independence,
relocation, and cross-platform contract tests in this repository.

Flint is licensed under the [Apache License, Version 2.0](./LICENSE).
See [NOTICE](./NOTICE) for project attribution. Contributions follow
[CONTRIBUTING.md](./CONTRIBUTING.md), including mandatory DCO sign-off; no CLA is required.
See [GOVERNANCE.md](./GOVERNANCE.md) for Flint's founder-led governance.
