# Flint regression corpus

- [Bash comparison fixtures](./fixtures/cases-v1.json) contain curated commands for
  the optional differential audit. The audit compares outcomes, output, and
  workspace effects in temporary directories.
- [Runtime regression fixtures](./convergence/README.md) describe concrete
  invocations and expected behavior for Flint's standalone tests.

See the [test instructions](../README.md#optional-timing-and-bash-checks) for
running the audit with a real Bash executable.
