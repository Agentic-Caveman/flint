import assert from "node:assert/strict";
import { FLINT_BUILTIN_HEADS } from "./flint-mine-corpus.mjs";
import { nativeGaps } from "./flint-observed-unsupported-report.mjs";

for (const [head, ...args] of [
  ["head", "a.txt", "b.txt"],
  ["tail", "a.txt", "b.txt"],
  ["sort", "a.txt", "b.txt"],
  ["cut", "-d", ":", "-f2", "a.txt", "b.txt"],
  ["cut", "-c2", "--", "-name", "b.txt"],
  ["cut", "-d", "--", "-f2", "a.txt", "b.txt"],
  ["uniq", "input.txt", "output.txt"],
  ["sed", "s/foo/bar/", "a.txt", "b.txt"],
  ["awk", "{print $1}", "a.txt", "b.txt"],
  ["uniq", "--count", "-", "out"],
  ["sort", "-rn", "-k2", "a", "b"],
  ["head", "-c2", "--", "-a", "b"],
  ["tail", "-n", "+2", "a", "-"],
  ["sed", "-i.bak", "2d", "a", "b"],
]) {
  assert.ok(FLINT_BUILTIN_HEADS.has(head), head);
  assert.deepEqual(nativeGaps(head, args), [], [head, ...args].join(" "));
}

for (const head of ["head", "tail", "sort", "uniq", "sed", "cut"]) {
  assert.ok(nativeGaps(head, ["--bad", "a", "b"]).length, head);
}
