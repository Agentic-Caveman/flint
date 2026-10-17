# Flint Symbol Intelligence v1 Component Matrix

**Status:** Normative prerequisite for implementation planning and catalog generation.

**Recorded:** 2026-08-12.

**S16 machine input:** `packaging/symbols/component-selection-v1.json`, SHA-256
`5cb724002a0d143f0e905c608e9088b7539bfeec5ac3a7928ccb0265adcb8461`.
The input retains all eight components and three targets from this matrix. Its
strict parser does not admit artifacts; materialization must still verify actual
source bytes, extracted files, reviewed notices, and real-server conformance.
The fixed gopls build epoch is `1783464814`, taken from the official module's
`v0.23.0.info` time (`2026-07-07T18:53:34Z`). Node archive roots are stripped;
the npm and Go roots remain part of their installed paths; Rust payload selection
and the source-built gopls layout are explicit input fields.

**Scope:** Exact v1 component identities, approved target artifacts, verification,
entrypoints, licenses, offline behavior, and update gates for standalone Flint Symbol
Intelligence. This document is provider-neutral: it specifies bytes and verification,
not a required storage service or host application.

**Related contract:** `flint-symbol-intelligence-spec.md`. The catalog implementation
must encode these selections or a later explicitly approved replacement. It must not
resolve a current `latest` release, a `PATH` program, a workspace package, or a global
package-manager installation.

---

## 1. Target and provider policy

The v1 target keys are:

| Flint target | Upstream names used in this matrix |
|---|---|
| `windows-x86_64` | `win-x64`, `x86_64-pc-windows-msvc`, `windows-amd64` |
| `linux-glibc-x86_64` | `linux-x64`, `x86_64-unknown-linux-gnu`, `linux-amd64` |
| `linux-glibc-aarch64` | `linux-arm64`, `aarch64-unknown-linux-gnu`, `linux-arm64` |

macOS is not a v1 Symbol Intelligence target. A package named `linux` in this matrix
means the upstream glibc/GNU artifact, not musl, Alpine, or another libc variant.

Every selected component is acquired through one of these equivalent provider forms:

1. An immutable, catalog-trusted HTTPS object containing the exact upstream or
   Flint-produced artifact.
2. A verified local/offline bundle containing byte-identical catalog manifests/artifacts.
3. A content-addressed host provider allowed by Flint policy that returns those same
   manifest bytes.

The default standalone distribution may mirror a verified object but must not change its
identity, artifact bytes, notices, or manifest. No default needs another product's
service, repository, account, release schedule, or UI.

### 1.1 Manifest admission rule

The catalog pins a lowercase SHA-256 of a Flint component manifest. The manifest pins the
selected source URI, upstream version, source verification record, archive/file SHA-256
where an upstream source publishes one, every extracted file SHA-256, entrypoint SHA-256,
archive layout, SPDX/notice data, and target. The installer verifies source identity then
the manifest and unpacked files before activation.

For sources that publish an SRI or Go checksum rather than SHA-256, the release pipeline
must first verify the published mechanism, then calculate SHA-256 of the received artifact
and put that calculated value in a versioned Flint manifest. The calculated value is not
treated as an upstream assertion. A fresh provider verifies it through the signed/catalog
pinned manifest. No checksum below is guessed.

### 1.2 Explicit no-ambient rule

The language servers, Node, Cargo/rustc, Go, and gopls are exact capabilities. They may
be installed through Flint's provider contract or explicitly granted as already-present
absolute capabilities only when the grant records the expected version, target, and
entrypoint digest. The symbol runtime never discovers any of them from `PATH`, a project,
an editor extension, an nvm/fnm/Volta/rustup install, or a global package package manager.

---

## 2. Pinned component summary

| Component ID | Exact v1 version | Required by | Source form | License expression |
|---|---:|---|---|---|
| `node-runtime` | `v24.19.0` | TypeScript server, Pyright | official Node archive | MIT |
| `typescript-language-server` | `5.3.0` | TypeScript/JavaScript | official npm tarball | Apache-2.0 |
| `typescript` | `5.9.3` | TypeScript/JavaScript | official npm tarball | Apache-2.0 |
| `pyright` | `1.1.411` | Python | official npm tarball | MIT |
| `rust-analyzer` | `2026-08-10.1` | Rust | official GitHub release asset | Apache-2.0 OR MIT |
| `rust-toolchain` | `1.97.1` | Rust child capability when server/project requires it | official Rust release manifest/artifacts | Apache-2.0 OR MIT |
| `go-toolchain` | `1.26.5` | Go child capability and gopls build pipeline | official Go archive | BSD-3-Clause |
| `gopls` | `v0.23.0` | Go | verified official Go module; Flint-produced per-target artifact | BSD-3-Clause plus locked module-graph notices |

The node version is an LTS `Krypton` line release and satisfies the selected
`typescript-language-server` requirement of Node `>=20` and Pyright requirement of Node
`>=14`. This does not waive runtime fixture testing: the release gate must verify all
selected Node-server combinations on each target.

---

## 3. Node runtime: `v24.19.0`

**Primary metadata and checksums:**
[`index.json`](https://nodejs.org/dist/index.json) and
[`SHASUMS256.txt`](https://nodejs.org/dist/v24.19.0/SHASUMS256.txt) in the official Node
distribution. The release pipeline additionally verifies the detached signature where its
trusted Node release-key policy is available; SHA-256 equality is mandatory at install.

| Target | Immutable official URL | Upstream SHA-256 | Archive root | Entrypoint |
|---|---|---|---|---|
| `windows-x86_64` | `https://nodejs.org/dist/v24.19.0/node-v24.19.0-win-x64.zip` | `57f71ab3652e797d84acddc79c81cc9ff1c6ddb2a1974cdb83f00fee9bff4c73` | `node-v24.19.0-win-x64/` | `node-v24.19.0-win-x64/node.exe` |
| `linux-glibc-x86_64` | `https://nodejs.org/dist/v24.19.0/node-v24.19.0-linux-x64.tar.xz` | `14b342e71204f811bde6153be8e04b62aef63c236fef92b55f9c83154b409647` | `node-v24.19.0-linux-x64/` | `node-v24.19.0-linux-x64/bin/node` |
| `linux-glibc-aarch64` | `https://nodejs.org/dist/v24.19.0/node-v24.19.0-linux-arm64.tar.xz` | `01443c1e1a29e531ccad5a46fefa6df490d2189c49f7955904aecdbb0fe86fdc` | `node-v24.19.0-linux-arm64/` | `node-v24.19.0-linux-arm64/bin/node` |

Install the complete archive root beneath Flint component state so Node can locate its
bundled resources. The final manifest may normalize that root away only after recording
every resulting file digest and changing the entrypoint path accordingly. Do not use the
MSI/EXE installer, npm, a system Node, or a `node` shim outside the verified component.

Approved normalization correction, 2026-10-17: the checksum-verified Linux Node
archives contain three symlink shims. Omit only `bin/corepack` targeting
`../lib/node_modules/corepack/dist/corepack.js`, `bin/npm` targeting
`../lib/node_modules/npm/bin/npm-cli.js`, and `bin/npx` targeting
`../lib/node_modules/npm/bin/npx-cli.js` beneath the exact selected archive root.
Retain every regular file and notice; never follow these links. A changed target,
additional link, hardlink, special file, or different component identity refuses
admission. The installed tree contains no links. This exception is restricted to
the pinned Node v24.19.0 Linux artifacts and does not relax ordinary extraction.

**Notices and redistribution:** Install upstream `LICENSE` and all notice/license material
shipped in the selected archive or required by the Node distribution. The Flint release
notice bundle must record Node's source URL/version and any included third-party notices;
the packaging gate compares it to the verified source archive before release. This is a
MIT redistribution record, not a claim that an unreviewed mirror can omit notices.

**Offline fixture:** A valid offline bundle stores the exact selected archive, its
manifest, SHA-256, extracted-file inventory, `LICENSE`, and notices. Fake LSP tests do not
need Node. Real TypeScript/Python fixtures use this installed Node identity only.

---

## 4. TypeScript and JavaScript component set

The TypeScript profile is three components: Node from Section 3,
`typescript-language-server`, and TypeScript. The installer fetches tarballs directly and
safely extracts them; it does not run `npm install`, lifecycle scripts, or package-manager
resolution.

### 4.1 `typescript-language-server` 5.3.0

**Official registry metadata:**
`https://registry.npmjs.org/typescript-language-server/5.3.0`

**Immutable tarball:**
`https://registry.npmjs.org/typescript-language-server/-/typescript-language-server-5.3.0.tgz`

**Published npm integrity (mandatory):**

```text
sha512-5puofxZHgFdAYtfNpmwCAvgtaYgg8wrUnH30m7Ze3QuguId5RNRadKASpOpyDxTyUdAF51FjhTdjntLw/EuWcQ==
```

**Published npm shasum (secondary metadata):**
`0f3e8c9d1ea915d4d74c548803346a157ae29856` (SHA-1; never a replacement
for SRI verification).

The package is target-neutral JavaScript and needs only the target-specific Node runtime.
Its archive layout is `package/`; the entrypoint is `package/lib/cli.mjs`; its CLI name is
`typescript-language-server`; and its fixed launch arguments are `--stdio`. The package
contains `package/LICENSE` (Apache-2.0), which must be installed with the component.
Its metadata declares Node `>=20` and no required runtime dependency. The selected server
must be given an absolute managed `initializationOptions.tsserver.path`; it must not
resolve a workspace TypeScript version.

### 4.2 TypeScript 5.9.3

**Official registry metadata:** `https://registry.npmjs.org/typescript/5.9.3`

**Immutable tarball:**
`https://registry.npmjs.org/typescript/-/typescript-5.9.3.tgz`

**Published npm integrity (mandatory):**

```text
sha512-jl1vZzPDinLr9eUt3J/t7V6FgNEw9QjvBPdysz9KfQDD41fQrC2Y4vKQdiaUpFT4bXlb1RHhLpp8wtm6M5TgSw==
```

**Published npm shasum (secondary metadata):**
`5b4f59e15310ab17a216f5d6cf53ee476ede670f`.

The archive layout is `package/`. The required managed engine path is
`package/lib/tsserver.js`; the package's own `package/bin/tsserver` is not used as a
server process. It contains `package/LICENSE.txt` and
`package/ThirdPartyNoticeText.txt`, both of which must be installed and exposed through
component attribution. TypeScript is Apache-2.0, requires Node `>=14.17`, and declares no
required runtime dependency for this selected release.

### 4.3 Compatibility and fixture gate

The `typescript-language-server` package itself does not publish a TypeScript peer-range
that can replace real compatibility testing. The catalog release is accepted only when a
fixture starts server 5.3.0 with Node v24.19.0 and the absolute TypeScript 5.9.3 path,
then verifies the `$/typescriptVersion` notification reports the managed engine and that
overview/find/references/rename fixtures pass. A server that resolves `workspace` or an
unexpected TypeScript version fails catalog admission.

**Offline fixture:** Store both tarballs, their official SRI records, safe extraction
inventory, generated Flint manifest, and both sets of notices. The deterministic manifest
generator verifies SRI first, calculates SHA-256 for the stored tarball and each extracted
file, and rejects any mismatch on reinstall.

---

## 5. Python component set: Pyright 1.1.411

The Python profile is managed Node from Section 3 plus official Microsoft Pyright.

**Official registry metadata:** `https://registry.npmjs.org/pyright/1.1.411`

**Immutable tarball:**
`https://registry.npmjs.org/pyright/-/pyright-1.1.411.tgz`

**Published npm integrity (mandatory):**

```text
sha512-03S/vmS5lF1S/tVbKc2WNXCMq8JWCwta/qIYjj1jvqbQhoy+N3NgBzHTSmUlbYD6DJwqQ5XHf108QujoqeURvw==
```

**Published npm shasum (secondary metadata):**
`a6158f123d95cc6ea757db92a8635bcf6f8b8642`.

The tarball is target-neutral and has root `package/`. Launch the managed Node binary
with `package/langserver.index.js --stdio`; never run a `pyright-langserver` resolved from
PATH. Its package contains `package/LICENSE.txt` (MIT), which must be installed and shown
in notices. The release declares Node `>=14.0.0` and has only optional `fsevents` for
macOS; the three v1 targets do not install it. The component manifest must make that
target-conditioned optional-dependency decision explicit so a future target does not
silently alter the package tree.

**Compatibility gate:** In addition to fixture operations, catalog admission starts the
managed Node and managed entrypoint with `--stdio`, sends an LSP initialize, verifies
project `pyrightconfig.json`/`[tool.pyright]` are treated as semantic configuration, and
proves no project Node or Python executable becomes the server process.

**Offline fixture:** Store the tarball, official SRI record, safe extraction inventory,
generated Flint manifest, and `LICENSE.txt`. Verification is the same SRI-then-manifest
process described for TypeScript.

---

## 6. Rust component set

### 6.1 `rust-analyzer` 2026-08-10.1

**Official release:**
[`rust-lang/rust-analyzer` release `2026-08-10.1`](https://github.com/rust-lang/rust-analyzer/releases/tag/2026-08-10.1).
GitHub's release asset metadata publishes the SHA-256 values below; installer and manifest
verification use them directly.

| Target | Immutable official URL | Upstream SHA-256 | Archive/layout | Entrypoint |
|---|---|---|---|---|
| `windows-x86_64` | `https://github.com/rust-lang/rust-analyzer/releases/download/2026-08-10.1/rust-analyzer-x86_64-pc-windows-msvc.zip` | `f667620d3af202f480faf9e407374509ebddef3b8611922e463aeaa7e6985fc8` | ZIP root: `rust-analyzer.exe`, `rust_analyzer.pdb` | `rust-analyzer.exe` |
| `linux-glibc-x86_64` | `https://github.com/rust-lang/rust-analyzer/releases/download/2026-08-10.1/rust-analyzer-x86_64-unknown-linux-gnu.gz` | `d42908a7dc7b89250ae881a0919e477296843665c98574ecc8fe16ba60cecefb` | gzip of one raw executable; install as `rust-analyzer` | `rust-analyzer` |
| `linux-glibc-aarch64` | `https://github.com/rust-lang/rust-analyzer/releases/download/2026-08-10.1/rust-analyzer-aarch64-unknown-linux-gnu.gz` | `a7eb3a97865dd189ad4fff526fbe73559bece876fdbd641e0f50f39271043542` | gzip of one raw executable; install as `rust-analyzer` | `rust-analyzer` |

The adapter has no required server argument beyond its fixed stdio invocation behavior;
the catalog owns the precise argv (empty unless an approved adapter revision changes it).
It must never use rustup's bundled rust-analyzer, an editor extension, or PATH.

**Notices and redistribution:** rust-analyzer is dual licensed `Apache-2.0 OR MIT`.
Because the binary assets do not serve as a complete notice package, the Flint component
bundle must include the exact-tag upstream `LICENSE-APACHE` and `LICENSE-MIT` from
`https://github.com/rust-lang/rust-analyzer/tree/2026-08-10.1`, plus a reviewed third-party
notice record for the released binary. The release pipeline must fail if those source
license files or reviewed notice record are absent.

### 6.2 Managed Rust child toolchain 1.97.1

This toolchain is an explicit child capability for rust-analyzer, not an automatic
substitute for a project's toolchain choice. A project selection/lock records it; policy
must approve its installation/activation separately. It supplies managed `cargo`, `rustc`,
and required standard-library contents through controlled shims only.

**Official release manifest:**
`https://static.rust-lang.org/dist/channel-rust-1.97.1.toml` (dated 2026-07-16). The
manifest publishes exact archive URL and SHA-256. Flint uses the `.tar.xz` artifacts:

| Target | Immutable official URL | Upstream SHA-256 | Archive root / selected payload |
|---|---|---|---|
| `windows-x86_64` | `https://static.rust-lang.org/dist/2026-07-16/rust-1.97.1-x86_64-pc-windows-msvc.tar.xz` | `a1cdfcfd1e351ba21823d6bd454a297fa95190abca2f432a372e3c47bef8b863` | `rust-1.97.1-x86_64-pc-windows-msvc/`; `rustc`, `cargo`, `rust-std-x86_64-pc-windows-msvc` |
| `linux-glibc-x86_64` | `https://static.rust-lang.org/dist/2026-07-16/rust-1.97.1-x86_64-unknown-linux-gnu.tar.xz` | `88f28fa9af20594179f85d6df67078dfd6fa93e2f6da5e1e9b0ac4997988ca4f` | `rust-1.97.1-x86_64-unknown-linux-gnu/`; `rustc`, `cargo`, `rust-std-x86_64-unknown-linux-gnu` |
| `linux-glibc-aarch64` | `https://static.rust-lang.org/dist/2026-07-16/rust-1.97.1-aarch64-unknown-linux-gnu.tar.xz` | `9a7a2c336b4787f1b72f6bab7c35d5b7af2fd03cbd39b4fc721466a70d402a7d` | `rust-1.97.1-aarch64-unknown-linux-gnu/`; `rustc`, `cargo`, `rust-std-aarch64-unknown-linux-gnu` |

These are Rust distribution installer archives, not a bare `cargo` ZIP. Each selected
archive root contains `install.sh`, `components`, `LICENSE-APACHE`, `LICENSE-MIT`, and
`COPYRIGHT`; the verified archive's `components` file must contain the target's three
payload names listed above. In a controlled provider build environment, not a project or
an end-user symbol session, install only those payloads from the extracted archive root:

```text
./install.sh --prefix <absolute-clean-staging-prefix> \
  --components "rustc,cargo,rust-std-<rust-target>" --disable-ldconfig
```

For example, the Windows archive uses `rust-std-x86_64-pc-windows-msvc`. The provider may
use an equivalent manifest interpreter only if it produces the same selected payload and
records its implementation/version in the component provenance. The resulting immutable
Flint file manifest exposes `bin/cargo(.exe)` and `bin/rustc(.exe)`; it must not invoke an
ambient rustup. A target manifest is admitted only after installation self-test (`cargo
--version`, `rustc --version`) reports 1.97.1 and all exported entrypoint hashes are
recorded.

Source-bound correction recorded 2026-10-17: the verified Windows archive has
67,251 members and 1,869,458,538 bytes of file data, exceeding the early installer's
20,000-entry/512-MiB server limit. Rust payload installation has a separate bound
of 100,000 source entries and 3 GiB expanded stream data. Every source member is
validated and counted; only the three selected payloads and attribution are
retained in memory/staged. Other components retain their 20,000-entry/512-MiB bound.

Rust's distribution is `Apache-2.0 OR MIT`; package the exact distribution license files,
copyright/notice materials, and a reviewed third-party notice record. This toolchain is
large and is neither bundled in the base Flint installer nor downloaded merely because a
project enables symbols.

---

## 7. Go component set

### 7.1 Managed Go toolchain 1.26.5

**Official metadata/checksums:** [Go downloads JSON and release page](https://go.dev/dl/).
The exact selected archives and official SHA-256 values are:

| Target | Immutable official URL | Upstream SHA-256 | Archive root | Controlled entrypoint |
|---|---|---|---|---|
| `windows-x86_64` | `https://go.dev/dl/go1.26.5.windows-amd64.zip` | `97e6b2a833b6d89f9ff17d25419ac0a7e3b482a044e9ab18cdef834bd834fd38` | `go/` | `go/bin/go.exe` |
| `linux-glibc-x86_64` | `https://go.dev/dl/go1.26.5.linux-amd64.tar.gz` | `5c2c3b16caefa1d968a94c1daca04a7ca301a496d9b086e17ad77bb81393f053` | `go/` | `go/bin/go` |
| `linux-glibc-aarch64` | `https://go.dev/dl/go1.26.5.linux-arm64.tar.gz` | `fe4789e92b1f33358680864bbe8704289e7bb5fc207d80623c308935bd696d49` | `go/` | `go/bin/go` |

Install the complete `go/` root. Bundle the Go `LICENSE` and `PATENTS` files plus any
official notice material in the selected archive. Go source/distribution is BSD-3-Clause;
the release notice bundle must retain the version/source/attribution and any separately
required notices. The adapter exposes this binary only via controlled shims; it does not
invoke a system Go or set a project PATH fallback.

### 7.2 `gopls` v0.23.0: source-only upstream release

The official [`gopls v0.23.0 release`](https://go.dev/gopls/release/v0.23.0) and
[`golang/tools` tag](https://github.com/golang/tools/releases/tag/gopls/v0.23.0) publish
the source/module identity but no per-target executable release assets. Therefore there
is no upstream binary SHA-256 to list, and a v1 catalog must not claim one exists.

The exact source identity is:

| Field | Pinned value |
|---|---|
| module | `golang.org/x/tools/gopls` |
| version | `v0.23.0` |
| official module endpoint | `https://proxy.golang.org/golang.org/x/tools/gopls/@v/v0.23.0.zip` |
| module file | `https://proxy.golang.org/golang.org/x/tools/gopls/@v/v0.23.0.mod` |
| official checksum-db lookup | `https://sum.golang.org/lookup/golang.org/x/tools/gopls@v0.23.0` |
| required module checksum | `h1:Dn6mf9WXu9iLnTftDDMb9wV0c6Se7PjzEMqP0LEe08Y=` |
| required `go.mod` checksum | `h1:Ijg67bAdTicg9IINxII7MV+dQpHEXM4646WpNWVYBP0=` |
| module `go` directive | `1.26.0` |
| builder Go capability | Section 7.1 `go-toolchain` 1.26.5 |
| source license | BSD-3-Clause (`LICENSE` in the exact module) |

The default v1 delivery is a Flint-produced, target-specific binary built in a controlled
release environment and distributed through the normal manifest/provider contract. It is
not built on an end user's machine during symbol enablement. The controlled builder must:

1. Verify Go 1.26.5 archive SHA-256 and use its controlled `go` executable.
2. Use `GOTOOLCHAIN=local`, `GOSUMDB=sum.golang.org`, and a clean, recorded module cache.
3. Download `golang.org/x/tools/gopls@v0.23.0`; require both Go checksum-db values above;
   capture the complete resolved module graph and `go env` relevant to the build.
4. Build for the exact target with `-trimpath`, `-buildvcs=false`, and a cleared Go build
   ID (`-ldflags=-buildid=`), with a fixed `SOURCE_DATE_EPOCH` recorded by the release
   pipeline. The build command and output name are versioned build metadata.
   Source-build correction recorded 2026-10-17: append
   `-X golang.org/x/tools/gopls/internal/version.VersionOverride=v0.23.0` inside
   the linker flags. The exact module exposes this override in
   `internal/version/version.go`; a source-tree build otherwise reports its
   development build-info version. This stamps the existing selected version,
   changes no source dependency/version, and is covered by the version self-test.
5. Run `gopls version`, LSP initialize/shutdown, and the Go real-server fixture on the
   produced executable.
6. Generate an immutable manifest containing the binary SHA-256, all notice files, build
   provenance, module checksum records, Go toolchain digest, target, and exact command.
   Sign or compile the manifest into the catalog. Only that manifest's SHA-256 enters the
   catalog.

The build pipeline must verify reproducibility on a second clean build environment when
its platform supports it. If output hashes differ, it may not silently choose one; it must
record the variance, determine whether it is expected toolchain metadata or a defect, and
admit a binary only through a reviewed, signed manifest. This is the deterministic
verification mechanism for an upstream that does not publish binaries.

Install output as `gopls.exe` on Windows or `gopls` on Linux with the generated manifest
entrypoint digest. Do not run `go install` in a user project or consult `PATH` for a gopls
binary.

**Redistribution and notices:** The gopls module itself is BSD-3-Clause, but a source-built
binary has a resolved module graph. The release pipeline must preserve the exact graph,
collect the license text/attribution for every redistributed dependency, produce a reviewed
notice bundle, and fail catalog admission if the bundle is incomplete. The bundle is part
of the offline artifact and is available through `flint symbols describe`/doctor metadata.

---

## 8. Archive safety and install layouts

All archive formats use Flint's safe extractor: reject absolute paths, `..`, device names,
duplicate normalized paths, symlinks/hardlinks/special files, and decompression/path
limits before destination mutation. The installer stages a clean directory, validates the
full component manifest, and atomically activates it. The source archive itself is never
an executable capability until its installed entrypoint hash matches the manifest.

The stable installed component-relative entrypoints are:

| Component | Windows x86_64 | Linux glibc x86_64/aarch64 |
|---|---|---|
| node runtime | `node.exe` after root normalization | `bin/node` after root normalization |
| TypeScript LSP | `package/lib/cli.mjs` (run by managed Node) | same |
| TypeScript engine | `package/lib/tsserver.js` | same |
| Pyright | `package/langserver.index.js` (run by managed Node) | same |
| rust-analyzer | `rust-analyzer.exe` | `rust-analyzer` |
| Rust child capabilities | `bin/cargo.exe`, `bin/rustc.exe` | `bin/cargo`, `bin/rustc` |
| Go child capability | `go/bin/go.exe` | `go/bin/go` |
| gopls | `gopls.exe` | `gopls` |

Root normalization is a one-time install-manifest operation; it may not use an unverified
path calculated from an archive filename at launch. The manifest records the final exact
relative path and its SHA-256.

---

## 9. Update, compatibility, and release policy

1. A component update is a new matrix revision, a new reviewed catalog entry, new
   immutable provider objects/manifests, and a full real-server fixture matrix. It is not
   a package-manager `latest`, a background self-update, or an in-place replacement of a
   running process.
2. Node, TypeScript LSP, TypeScript, and Pyright update as a compatibility group. Node
   major changes require all TypeScript and Pyright real-server fixtures on every target.
3. Rust analyzer updates require Rust fixtures and child-toolchain resolution tests.
   Rust toolchain updates require a separate component identity/notice review.
4. gopls updates require source checksum-db re-verification, Go builder/toolchain review,
   clean-build provenance, full Go fixtures, notice-bundle review, and new binary
   manifests for each target.
5. A failed upgrade leaves the prior verified component installed and running until
   sessions are deliberately stopped. Repair reinstalls the same identity only. Removal is
   blocked while the component/reference-counted runtime is in use.
6. Production and offline bundles retain the component matrix revision, catalog version,
   manifest SHA-256, source verification record, and notices so a later doctor report can
   explain exactly what ran.

---

## 10. Matrix acceptance checklist

Before a later implementation plan can claim a component is ready to implement, it must
be able to name the exact catalog record/manifest for every target and demonstrate:

- official source URL/release identity and verification as specified above;
- archive safe-extraction layout and exact final entrypoint;
- licenses/notices installed and visible offline;
- no network or ambient resolution in fake tests;
- exact managed runtime and server launch command;
- real-server fixture passing with all four public symbol tools;
- repair, drift, wrong-target, interrupted-install, and offline-bundle tests; and
- a generated provider-neutral manifest accepted by both default and offline providers.

`gopls` has one additional non-negotiable gate: a Flint-produced binary must not be put in
a catalog until the source-module checksum, controlled builder provenance, output manifest
digest, and dependency notice bundle exist for that target. Until then, the Go language is
represented in configuration/detection only and reports `symbol_component_missing`; it is
not silently replaced by a user-installed gopls.

---

## 11. Primary-source record

This matrix was researched from these primary sources on its recorded date:

- Node official distribution index and v24.19.0 `SHASUMS256.txt`;
- npm Registry metadata for `typescript-language-server@5.3.0`,
  `typescript@5.9.3`, and `pyright@1.1.411`;
- rust-analyzer's official GitHub release `2026-08-10.1` and its published asset digest
  metadata;
- Rust's official `channel-rust-1.97.1.toml` manifest;
- Go's official download metadata for Go 1.26.5, gopls v0.23.0 release/module metadata,
  and the official Go checksum database lookup for `golang.org/x/tools/gopls@v0.23.0`.

No source in this record is an embedding-host service or source tree.
