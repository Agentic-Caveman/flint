# Symbol CI Gates (F06/S18)

This document defines the current workflow contract. Passing receipts and their
tested commits are recorded in `docs/plans/flint-symbol-intelligence-completion.md`;
a workflow definition or skipped job is never evidence of a passing gate.

## Workflows

| Workflow | Trigger | Runner | Gate |
| --- | --- | --- | --- |
| `symbols-unit.yml` | push, pull request, manual | `windows-latest`, `ubuntu-latest` | MSRV unit gate |
| `symbols-linux-aarch64.yml` | push, pull request, manual | `ubuntu-latest` | build-only aarch64 gate |
| `symbols-real-servers.yml` | weekly, manual, explicit `[symbols-real]` push | `ubuntu-latest` | real-server fixtures |
| `symbols-performance.yml` | manual, explicit `[symbols-perf]` push | `ubuntu-latest` | latency collection |

## symbols-unit.yml

```text
cargo fetch --locked
cargo clippy --workspace --all-targets --all-features --locked --offline -- -D warnings
cargo +1.85.0 check --workspace --all-targets --all-features --locked --offline
cargo build --workspace --all-features --locked --offline
cargo test --workspace --all-features --locked --offline
cargo test -p flint-testkit --all-features --test owned_process_contract --locked --offline -- --test-threads=1
cargo test -p flint-testkit --all-features --test owned_process_contract --locked --offline -- --test-threads=1
git -c core.whitespace=blank-at-eol,blank-at-eof,space-before-tab,cr-at-eol show --format= --check HEAD
```

Proves: the workspace compiles, builds, tests, and lints clean at the MSRV on
Windows x86_64 and Linux glibc x86_64, and the owned-process contract and
workspace independence hold on both.

The suite includes fake-server installer/cache/rename/security and soak contracts.
It does not replace published-component installation, real-server semantics or
controlled performance evidence on the executed platform.

`owned_process_contract` lives in `flint-testkit`. Two explicit serial runs provide
the required lifecycle evidence. The workspace suite already runs independence
and one fresh all-feature, locked, offline relocated suite: do not invoke it again.
The workflow fails if `git status --porcelain` is nonempty after testing.

Checkout fetches the commit and its parent before the early whitespace gate. A
one-commit shallow checkout would make `git show --check` treat the entire historical
tree as new, including immutable license notices. The gate recognizes historical
CRLF text while rejecting actual trailing spaces/blank lines and space-before-tab
errors. It runs before compilation; the final dirty-tree check also runs after a
failed test/lint step unless the job was cancelled.

## symbols-linux-aarch64.yml

```text
sudo apt-get update && sudo apt-get install -y gcc-aarch64-linux-gnu
CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc cargo build --workspace --all-features --locked --target aarch64-unknown-linux-gnu
cargo test -p flint-testkit --test symbol_session_contract
```

Proves: the workspace compiles and links for `aarch64-unknown-linux-gnu`, and
the deterministic fake LSP fixture (`flint-fixture-lsp`) still passes.

Does not prove: anything about running aarch64 binaries. The fixture step
executes on the x86_64 runner host. Linux aarch64 is build-plus-fixture only
and must not be marketed as full support until equivalent runtime checks pass.

## symbols-real-servers.yml

```text
cargo build --workspace --all-features --locked
cargo run -p flint-cli --all-features -- symbols target/ci-project --state-dir "$FLINT_TEST_SYMBOL_STATE" install <language> --download   (go, typescript, python, rust)
FLINT_RUN_REAL_SEMANTICS=1 cargo test -p flint-cli --all-features --test symbol_semantic_conformance -- --ignored --nocapture --test-threads=1
FLINT_RUN_REAL_SEMANTICS=1 cargo test -p flint-cli --all-features --test symbol_host_handoff_example -- --ignored --nocapture --test-threads=1
```

`FLINT_TEST_SYMBOL_STATE` is `target/ci-symbol-state` for the install and both
test steps. `--download` without `--catalog-dir` resolves the embedded catalog
against the published pinned manifests; it is the only network step.
`packaging/symbols/artifacts/` is gitignored, so the offline bundle is empty
in CI and cannot be the install source.

Proves: the F05 normalized semantic tools and the documented host handoff path
work against the four real production servers on the host platform.

Does not prove: F06 platform certification. Both fixtures are host-platform
evidence only. The workflow must acquire only pinned manifests, retain
sanitized metadata, and never commit source bodies.

## symbols-performance.yml

```text
cargo build --workspace --all-features --locked
cargo run -p flint-cli --all-features -- symbols target/ci-project --state-dir "$FLINT_TEST_SYMBOL_STATE" install <language> --download   (go, typescript, python, rust)
FLINT_RUN_SYMBOL_PERF=1 FLINT_PERF_LANGUAGE=all cargo test -p flint-cli --all-features --test symbol_performance_gate -- --ignored --nocapture --test-threads=1
```

Proves: the six warm-project p95 latency targets from spec section 24.1 are
measured on a representative project, excluding first install, with
activation/indexing reported separately.

Does not prove: that the targets are met. GitHub-hosted runners are shared, so
this workflow collects p95 data only; enforcement (`FLINT_ENFORCE_SYMBOL_PERF=1`)
belongs on a controlled release runner per spec section 24.1, and is not set here.

## Platform support matrix rule

A platform is supported only after installer, fake-server, real-server,
lifecycle, security, cache, and rename gates pass on it.

- Windows x86_64 and Linux glibc x86_64 require full suites.
- Linux glibc aarch64 requires build plus appropriate fixture coverage.

No workflow in this directory closes a platform row on its own.

## Efficient iteration and receipt reuse

Run the exact workspace/all-target/all-feature Clippy command locally before a
final full test run. A scoped crate check is insufficient. CI fetches locked
dependencies first, then lints before building/testing. Superseded unit and
cross-build runs on one ref are cancelled.

Clean CI builds set `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0` and
`CARGO_INCREMENTAL=0`. This omits large symbol/incremental files, retains debug
assertions and unoptimized test semantics, and still builds relocation from scratch.

The explicit push markers above keep expensive jobs available while manual
dispatch is unavailable on the default branch. Ordinary pushes skip those jobs;
never count that skip as certification. Documentation-only changes to this guide,
the completion ledger or README do not restart unit/cross-build workflows.

The 300-second timing witness is ignored by default, including relocation. Its
shared implementation has deterministic clock coverage. Run real time explicitly:

```text
cargo test -p flint-runtime --test c38_c42_c43_parity ref_c43_06_sleep_clamp_300_executed_for_real -- --ignored --exact
```

The coverage census inventories source files once and excludes generated targets.
The fake LSP locator uses the executing test's Cargo output directory and builds
at most once per process, including custom `CARGO_TARGET_DIR` configurations.
These optimizations preserve the existing coverage and protocol assertions.

Prepared real-server state is supplied with `FLINT_TEST_SYMBOL_STATE`, so semantic,
handoff and performance retries reuse verified components rather than reinstalling
all four languages. Carry a receipt forward only after documenting why the changed
files cannot invalidate it. A local controlled performance run additionally sets
`FLINT_ENFORCE_SYMBOL_PERF=1`; a collect-only success proves no threshold guarantee.
Python workspace-symbol lookup is required. The earlier empty-result classification
as an unsupported capability was incorrect; the initialization/URI defect is fixed.
An empty known-symbol probe now fails the performance gate instead of skipping it.

Runtime-only fixes do not alter published component archives or manifest pins.
Never republish immutable release objects merely to obtain new test receipts.
