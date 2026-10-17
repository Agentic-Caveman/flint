import { readFileSync } from "node:fs";
import path from "node:path";

/**
 * Read each builtin's accepted-flag set out of the Flint source, rather than
 * restating it here.
 *
 * A census parser that keeps its own copy of "what Flint accepts" is a second,
 * independent definition of Flint's semantics, and it drifts the moment the
 * real one changes. Flint gains `-n1`, the miner still believes only `-n 1`
 * exists, and the roadmap quietly reports demand for a capability that already
 * shipped.
 *
 * So the lists come from the `reject_unknown_flags(...)` call sites themselves.
 * If a call site is edited, the census follows. If a builtin has no guard, that
 * is reported rather than assumed — an absent guard means Flint accepts
 * everything and discards what it does not read, which is FLINT-FLAG-001 and a
 * defect, not an empty list.
 */
export function acceptedFlags(flintSrcDir) {
  const sources = ["builtins.rs", "coreutils.rs", "archive.rs", "fetch.rs"]
    .map((name) => {
      try { return readFileSync(`${flintSrcDir}/${name}`, "utf8"); }
      catch { return ""; }
    })
    .join("\n");

  const table = new Map();
  // reject_unknown_flags("name", args, &["-a", "--all", ...])  — and the
  // *_for / *_allowing_counts variants.
  // The second argument is usually `args`, but a call site may pass a
  // normalised copy (sed rewrites `-i.bak` to `-i` before checking). Matching
  // only `args` silently dropped sed from this table -- the exact drift this
  // module exists to prevent, occurring inside the drift detector.
  const call = /reject_unknown_flags(?:_for|_allowing_counts)?\(\s*(?:"([a-z\[\]]+)"|([^,]+?))\s*,\s*&?([A-Za-z_][A-Za-z0-9_]*)\s*,\s*&\[([^\]]*)\]/gs;
  let m;
  while ((m = call.exec(sources)) !== null) {
    const literal = m[1];
    const expression = m[2];
    const flags = [...m[4].matchAll(/"([^"]+)"/g)].map((f) => f[1]);
    if (literal) {
      table.set(literal, flags);
    } else if (expression && /head.*tail|tail.*head/.test(expression)) {
      // `if head { "head" } else { "tail" }`
      table.set("head", flags);
      table.set("tail", flags);
    } else {
      table.set(`<expr:${expression.trim().slice(0, 40)}>`, flags);
    }
  }
  return table;
}

if (import.meta.main) {
  const input = process.argv[2];
  if (!input) {
    console.error("usage: bun scripts/flint-accepted-flags.mjs <flint-source-dir>");
    process.exit(2);
  }
  const dir = path.resolve(input);
  const table = acceptedFlags(dir);
  console.log(`accepted-flag sets read from ${dir}\n`);
  for (const [name, flags] of [...table].sort()) {
    console.log(`  ${name.padEnd(10)} ${flags.join(" ") || "(none — accepts operands only)"}`);
  }
  console.log(`\n  ${table.size} builtin(s) carry an explicit reject_unknown_flags guard.`);
  console.log("");
  console.log("  Absent from this list does NOT mean unvalidated. Several builtins reject");
  console.log("  unknown forms through their own argument match arm instead: `find` errors on");
  console.log("  an unrecognised predicate, `xargs` on an unrecognised flag, `timeout` on an");
  console.log("  unparseable duration, `awk` on an unsupported program shape.");
  console.log("");
  console.log("  That is exactly why a census needs per-tool grammars. 'What does this");
  console.log("  builtin accept' is answered in a different place, and a different way, for");
  console.log("  almost every tool -- and a generic reader of this table would mistake a");
  console.log("  match-arm validator for an unguarded builtin.");
}
