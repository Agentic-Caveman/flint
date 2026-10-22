# Production host policy v1

Authority: canonical `FLINT_STANDALONE.md` §§3.11, 17.6–17.8, 23.1 and `PRODUCTION_HOST_MIGRATION_PLAN.md` P1. This file defines the implemented v1 policy contract. It does not grant execution authority.

## Selection and provenance

Direct operator CLI defaults to `operator`, independent of JSON, stdin or TTY. The trusted invocation accepts `--policy-profile operator|locked|headless|trusted-workspace|supervised` and `--policy-file ABSOLUTE_PATH`. No environment or project-file auto-selection grants authority. `supervised` is unavailable until the generalized trusted approval responder is implemented: return typed `approval_required`, never operator fallback.

Embedding hosts retain their injected `PolicyEngine`; they do not inherit standalone operator defaults. This checkout has no stdio/MCP entrypoints. When those services are added, their trusted launchers must explicitly select a restricted policy, with no operator fallback from protocol/model requests. An uncontained agent invoking a separate operator executable is an OS containment concern, not a claimed runtime guarantee.

Missing, unreadable, malformed, unsupported-version or unknown-field explicit policy files fail before command effects. Relative policy filenames are invalid. The canonical selected file and runtime control-plane records are protected from script mutation. Policy inspection and execution evidence expose effective profile, authority provenance, normalized rules and honest containment status without secrets.

## TOML format

```toml
schema_version = 1
[filesystem]
mode = "os"
[network]
mode = "deny"
[process]
mode = "granted-only"
```

All three sections are required in a selected file. Unknown fields are rejected at every level. No selected file is silently persisted or rewritten.

Filesystem `mode` is `os` or `roots`. `os` uses normal OS permissions without a cwd grant, but never disables control-plane or archive safety. `roots` has independent `read_roots`, `write_roots`, `delete_roots`, and `temporary_roots` arrays of absolute paths. Omitted arrays mean empty, not ambient authority. Roots are canonically normalized; actual operands remain operation-time checked through the broker, including missing destinations and symlink/junction parents. `os` rejects nonempty root arrays. Archive source follows read policy, destination follows write/temporary policy; process cwd follows read policy. Process executable identity remains independently granted and digest-checked.

Network `mode` is `allow`, `deny`, `loopback`, or `origins`. `origins` accepts only canonical exact HTTP(S) scheme://host[:port] entries without credentials, non-root path, query or fragment. Default ports normalize. Trailing root slash may normalize to the same origin. Other modes reject nonempty origins. Every initial request and redirect is reauthorized; intrinsic URL/credential/TLS/response bounds remain in force.

Process `mode` accepts only `granted-only`. No ambient PATH, opaque shell fallback or permission promotion exists.

## Profile bounds and files

`operator`: OS filesystem authority and valid HTTP(S) allow, granted processes only. A file may narrow those dimensions.

`locked`: workspace reads, no ordinary writes/deletes, deny network, granted processes only. `headless`: same fail-closed defaults unless trusted explicit rules predeclare narrower effects. `trusted-workspace`: workspace reads/writes/deletes/temporary effects, deny network by default. A file never widens a restricted profile: effective rules are intersections (or explicit rejection of a widening request), never replacement with `os`/`allow`. Command-channel mutation of runtime state remains forbidden even in operator mode.

Approval is not synthesized from a file. Harness hard denial is final; a command, project file or protocol request cannot select a higher profile.

## Inspection

`flint --json policy show` returns `ok`, `policy`, effective `profile`, `authoritySource`, filesystem/network/process rules and `strongerContainment: false` unless a real stronger provider is active. Every production-host execution records the same metadata in an `effective_policy` evidence event. Opaque external capabilities remain Level D without containment; allowed builtins do not prove opaque-process sandboxing.

For example, save the TOML above outside the project as an operator-owned absolute path,
then run `flint --policy-file ABSOLUTE_PATH run 'printf ready; fetch https://example.com/' --cwd .`.
The local builtin succeeds and the fetch returns `network_denied`. Without the file,
operator mode allows that HTTP(S) request. `flint --policy-profile locked run 'printf ready' --cwd .`
demonstrates the restricted profile without requiring any network access.
