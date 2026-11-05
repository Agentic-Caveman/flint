# Runtime regression fixtures

- `cases-v1.json` records exact Flint invocations, temporary workspace inputs,
  expected results, and the vocabulary for reporting mismatches.
- `c44-cases-v1.json` records observed behavior for `nl`, `paste`, `comm`,
  and `rev`, including the reference utility versions.

The standalone test suite loads these JSON files directly. Use synthetic input
and relative fixture paths when adding a case.
