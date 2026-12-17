# Selecting Flint's shell language

The CLI defaults to `agent-shell-1`. Pass `--language-profile foundation-1` to pin the narrower grammar. Language selection is independent of `--policy-profile` and grants no additional permissions.

From PowerShell:

```powershell
flint --language-profile agent-shell-1 version
flint --language-profile agent-shell-1 check 'for v in one two; do echo "$v"; done'
flint --language-profile agent-shell-1 run 'for v in one two; do echo "$v"; done' --cwd .
```

The Rust APIs `check`, `start` and `execute` default to `agent-shell-1`. To pin the narrower grammar, pass `flint_core::LanguageProfile::Foundation` to `flint_core::check_profile`, `FlintRuntime::start_profile` or `FlintRuntime::execute_profile`. Nested commands and inclusions use the originating profile.

## Semantics

- Conditions, `for`, `while`, `until`, `case`, groups, subshells and functions are statements in the interpreter. The parser recognizes reserved words in grammatical positions. Only a selected branch runs. There is no host-shell fallback.
- A brace group shares the shell frame. A subshell and each multi-command pipeline stage isolate shell variables, logical directory, functions and options, not authorized filesystem effects. `break` and `continue` may target an outer loop using a positive count. `return` completes the active function or sourced script; `exit` exits its shell.
- Functions receive positional arguments. Quoted `"$@"` preserves argument boundaries, including empty arguments. `shift`, `set --`, `local` and nested calls operate on the active context. Quoted `"$*"` joins on the first IFS character. Integer arithmetic uses checked signed 64-bit operations rather than a host interpreter.
- All here-documents on one command line are collected in source order. Quoting any delimiter component makes the body literal. `<<-` strips leading tabs, not spaces. An unquoted body expands variables, arithmetic and command substitutions without file globbing or ordinary field splitting. Here-strings supply a scalar and one final newline. `read` consumes the active input; closed input produces a nonzero status without prompting.
- Each `source` or `.` invocation uses the normal policy and verified filesystem read, even when re-entering an active file. The bytes read for that invocation are parsed as Flint before its body runs. Its receipt includes the path, source digest and serialized AST digest. A `return` exits the current inclusion; supplied positional arguments are restored when it finishes. Includes share the request deadline, cancellation, observed-output and process accounting. There is no second shell or independent authority for includes.
- `set -o pipefail` uses the rightmost failing stage. `set -u` reports an unset variable as a structured failure. `set -x` sends a trace through stderr; it is output, not an additional source of command authority. Use `+` instead of `-` to disable an option.

## Deliberate differences and qualification

`flint-unconsumed-errexit`: with `set -e`, a failing command not consumed by an explicit conditional aborts the shell. A direct predicate of `if`, `while`, `until`, pipeline negation or the tested side of a logical list consumes the status. Calling a function in a conditional does not turn off fail-fast throughout its body. A failed selected substitution cannot be silently masked by an assignment, `export` or `local`. For example, `set -e; f(){ local x=$(false); echo wrong; }; f` stops with status 1 and no stdout. `set -e; if false; then echo wrong; else echo ok; fi` prints `ok`. These are Flint contracts, not claims of exact Bash errexit compatibility.

Diagnostics identify the executing interpreter. For example, an unbound variable uses `flint: NAME: unbound variable` on stderr rather than a Bash executable and line prefix. Preserve these bytes as distinct in comparisons. Native same-file redirection and superseded-target visibility also retain Flint's transaction guarantees rather than exposing partially produced redirected output. This is not a claim that an entire script is one rollback transaction.

This profile does not imply all Bash extensions or the full GNU option surface. Native executable resolution, approved effects, command-specific option validation, unmanaged job restrictions, process ownership and existing broker policies remain in force. Performance, portability and compatibility should be assessed using production entry points and the same controlled fixtures; accepting syntax or returning a structured refusal is not evidence of a successful run.
