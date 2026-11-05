# Symbol component operations

Flint stores verified components in its local state directory. To select another
directory, pass `--state-dir` outside the project directory.

Install and activate a language server from an operator session:

```text
flint --json symbols <PROJECT> --state-dir <STATE> install go --download
flint --json symbols <PROJECT> --state-dir <STATE> enable --language go
flint --json symbols <PROJECT> --state-dir <STATE> overview main.go
flint --json symbols <PROJECT> --state-dir <STATE> disable
```

The supported language selections are `go`, `typescript`, `python`, and `rust`.
For a damaged installation, use `repair <language> --download`. Use
`--catalog-dir` with a trusted local catalog and `--source-cache` when preparing
an offline install. The installer verifies manifests and component digests.
Embedding hosts control filesystem and network permissions through their policy.

See the [component matrix](../specs/flint-symbol-intelligence-v1-component-matrix.md)
for supported targets and the [host handoff example](../embedding/host-handoff.md)
for integrating Symbol Intelligence into a host.
