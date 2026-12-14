# Contributing to Flint

Flint is licensed under [Apache-2.0](./LICENSE). Contributions are welcome from
individuals and organizations, including those using AI-assisted development.
Contributors retain copyright to their own original work. Flint does **not**
require a Contributor License Agreement (CLA) or copyright assignment.

## Developer Certificate of Origin (DCO)

Every non-merge commit in a pull request must be signed off under the
[Developer Certificate of Origin 1.1](./DCO). The sign-off certifies that
you have the right to submit your contribution under Apache-2.0; it is not
a copyright transfer or a cryptographic Git signature.

When committing, run:

```sh
git commit -s -m "Describe your change"
```

Git adds a trailer to the commit message:

```text
Signed-off-by: Your Name <you@example.com>
```

Use a name and email you are authorized to certify with. Set `user.name`
and `user.email` in Git before committing. The sign-off must match the
commit author identity; GitHub's no-reply email is acceptable when it is
also the author email. If you forgot the sign-off, amend your commit with
`git commit --amend --signoff` and update the pull request. The DCO check
runs automatically on pull requests and must pass before merging into `main`.
Existing commits in the repository
are not retroactively subject to this check.

## Pull request workflow

All changes to `main`, including maintainer changes, must go through a pull
request. Direct pushes to `main`, force pushes, and branch deletion are not
permitted. Maintainers may merge their own pull requests without a separate
reviewer approval.

1. Create a feature, fix, or release branch from the current `main`.
2. Commit your changes with the required DCO sign-off.
3. Push the branch to the repository (or your fork if you lack write access).
4. Open a pull request targeting `main`. Describe what changed, why, the
   verification performed and its results, and any known limitations or
   outstanding work. Use the pull request template.
5. Review the changes and verification results. The DCO, changed-file Rust
   formatting, and all three Tier 1 workspace test jobs must pass before
   merging. No separate reviewer approval is required for maintainers.

## Continuous integration

Every pull request targeting `main` runs the existing Rust workspace tests
with `cargo test --workspace --locked` on Windows x64, Linux x64, and macOS
ARM64. These jobs also compile the workspace. They use the same pinned Rust
toolchain, and any platform failure blocks merging. The tests include the
existing independence and relocation checks; intentionally ignored manual
probes retain their existing behavior.

Rust formatting is checked on new or modified `.rs` files, not the entire
legacy workspace. Format affected files with `rustfmt --edition 2021 --config
skip_children=true <file>` using the CI toolchain. This avoids a blanket
rewrite of the historical foundation while requiring formatted changes.

The separate **Standalone qualification** workflow is manually dispatched
from GitHub Actions. It runs the repository-local foundation build, test,
Clippy and CLI checks plus the curated Bash differential audit. Review the
reported differential findings; a successful audit process alone does not
establish parity. The larger private Phase 1 qualification corpus and
clean-machine installer acceptance are not part of this hosted workflow.
Neither the optional audit nor installer qualification is a routine PR gate.

## What to submit

- Follow [FLINT_STANDALONE.md](./FLINT_STANDALONE.md), the canonical public
  specification. Propose a spec change alongside changes to execution behavior.
- Include focused regression tests for new behavior and bug fixes. Preserve
  host independence, relocatability, and cross-platform guarantees.
- Run `cargo test --workspace` where practical and disclose skipped or
  failing tests in the pull request.
- Identify third-party material and preserve its original license and
  attribution requirements. Do not submit code you cannot legally license.
- AI-assisted contributions are permitted. The human submitter is responsible
  for verifying behavior, originality, provenance, and license compatibility;
  AI involvement does not waive the DCO requirement.

Intentional submissions for inclusion in Flint are licensed under Apache-2.0
as provided by Section 5 of that license, unless explicitly stated otherwise.
Flint is founder-led; see [GOVERNANCE.md](./GOVERNANCE.md). Contributors
receive recognition without automatic governance rights. The founder retains
final authority over contribution acceptance; a sign-off does not require
a pull request to be merged.
