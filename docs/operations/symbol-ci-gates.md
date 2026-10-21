# Symbol CI Gates (F06/S18)

Status: definitions only. These workflows have not been executed. Nothing in
this document is evidence that any gate passes.

## Workflows

| Workflow | Trigger | Runner | Gate |
| --- | --- | --- | --- |
| `symbols-unit.yml` | push, pull request, manual | `windows-latest`, `ubuntu-latest` | MSRV unit gate |
| `symbols-linux-aarch64.yml` | push, pull request, manual | `ubuntu-latest` | build-only aarch64 gate |
| `symbols-real-servers.yml` | weekly schedule, manual | `ubuntu-latest` | real-server fixtures |
| `symbols-performance.yml` | manual only | `ubuntu-latest` | latency collection |

## symbols-unit.yml

```text
cargo +1.85.0 check --workspace --all-targets --all-features --locked
cargo build --workspace --all-features --locked --offline
cargo test --workspace --all-features --locked --offline
cargo clippy --workspace --all-targets --all-features --locked --offline -- -D warnings
cargo test -p flint-testkit --test owned_process_contract -- --test-threads=1
cargo test -p flint-testkit --test independence
git diff --check
git status --short
```

Proves: the workspace compiles, builds, tests, and lints clean at the MSRV on
Windows x86_64 and Linux glibc x86_64, and the owned-process contract and
workspace independence hold on both.

Does not prove: installer, real-server, cache, rename, security, soak, or
performance gates; `cargo test --workspace` is not a substitute for those suites.

`owned_process_contract` lives in `flint-testkit`, not `flint-runtime`
(`crates/flint-testkit/tests/owned_process_contract.rs`); the S18 command list
in the implementation plan still shows the stale `-p flint-runtime` form.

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
