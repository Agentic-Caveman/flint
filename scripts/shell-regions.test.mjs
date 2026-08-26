import { shellRegions, assertConserved, inShellPosition, shellWords } from "./shell-regions.mjs";

let failures = 0;
const check = (name, got, want) => {
  const ok = JSON.stringify(got) === JSON.stringify(want);
  if (!ok) { failures++; console.log(`FAIL ${name}\n  got  ${JSON.stringify(got)}\n  want ${JSON.stringify(want)}`); }
  else console.log(`ok   ${name}`);
};

const D = "$";            // kept out of literals so no escaping layer can eat it
const BS = String.fromCharCode(92);
const SQ = "'";
const DQ = '"';

// --- classification: which region does each construct land in? -------------
//
// Conservation proves nothing was dropped. It does NOT prove anything was filed
// correctly. These fixtures test the second claim, one construct at a time, for
// every context that changes expansion.

check("bare shell position is expanded",
  inShellPosition(`echo ${D}?`, `${D}?`), true);

check("single quotes are inert",
  inShellPosition(`echo ${SQ}${D}?${SQ}`, `${D}?`), false);

check("double quotes are expanded",
  inShellPosition(`echo ${DQ}${D}?${DQ}`, `${D}?`), true);

check("quoted heredoc delimiter suppresses expansion",
  inShellPosition(`python - <<${SQ}PY${SQ}\nprint(${D}1)\nPY\n`, `${D}1`), false);

check("bare heredoc delimiter expands",
  inShellPosition(`cat <<EOF\nvalue ${D}1\nEOF\n`, `${D}1`), true);

check("awk program body is inert",
  inShellPosition(`awk ${SQ}{print ${D}0}${SQ} f.txt`, `${D}0`), false);

check("shell position after a heredoc block",
  inShellPosition(`python - <<${SQ}PY${SQ}\nx=1\nPY\necho ${D}?`, `${D}?`), true);

check("single quote inside double quotes is ordinary",
  inShellPosition(`echo ${DQ}it${SQ}s ${D}?${DQ}`, `${D}?`), true);

check("double quote inside single quotes is ordinary",
  inShellPosition(`echo ${SQ}say ${DQ}${D}?${DQ}${SQ}`, `${D}?`), false);

check("command substitution body is shell position",
  inShellPosition(`echo ${D}(basename ${D}0)`, `${D}0`), true);

check("expansion after a pipeline boundary",
  inShellPosition(`false | true; echo ${D}?`, `${D}?`), true);

check("expansion after an && boundary",
  inShellPosition(`true && echo ${D}?`, `${D}?`), true);

check("inert payload does not leak across a pipe",
  inShellPosition(`awk ${SQ}{print ${D}1}${SQ} f | grep ${D}?`, `${D}?`), true);

check("two heredocs on one line keep their own expansion rules",
  (() => {
    const r = shellRegions(`cmd <<${SQ}A${SQ} <<B\nliteral ${D}1\nA\nexpanded ${D}2\nB\n`);
    return [r.inert.includes(`${D}1`), r.expanded.includes(`${D}2`)];
  })(), [true, true]);

// Malformed input still has to be classified, not crash or silently vanish.
check("unterminated single quote leaves the tail inert",
  inShellPosition(`echo ${SQ}oops ${D}?`, `${D}?`), false);

check("unterminated heredoc body follows its delimiter's rule",
  inShellPosition(`cat <<${SQ}X${SQ}\nbody ${D}?\n`, `${D}?`), false);

// KNOWN LIMIT, asserted so it cannot be mistaken for correct.
//
// The splitter does not track backslash escaping, so an escaped `$` is reported
// as shell position where the shell would treat it as a literal. This
// over-counts demand rather than under-counting it -- the safe direction for a
// capability census, since it can only make a gap look larger, never hide one.
//
// Measured impact, not assumed: 168 invocations across 149 shapes contain an
// escaped `$` somewhere in their shell-position region, but only TWO of those
// are a parameter this census counts -- one escaped `$?` and one escaped `$1`.
// So `$?` is 161 with an over-count of 1, and `$1`-`$9` is 3 with an over-count
// of 1. Recorded rather than fixed, because the correction is smaller than the
// rounding on every other row.
check("KNOWN LIMIT: escaped $ is still reported as shell position",
  inShellPosition(`echo ${BS}${D}?`, `${D}?`), true);

// --- conservation ----------------------------------------------------------
// The defect that made the first attempt unusable: it dropped characters and
// reported confident, wrong totals.

const corpus = [
  `echo ${D}?`,
  `echo ${SQ}${D}?${SQ} ${DQ}${D}?${DQ}`,
  `python - <<${SQ}PY${SQ}\nimport io\np=${SQ}x${SQ}\nprint(${D}1)\nPY\necho done`,
  `cat <<EOF\n${D}HOME\nEOF`,
  `awk ${SQ}{print ${D}1, ${D}NF}${SQ} a.txt | sort -rn | head -20`,
  `sed -n ${SQ}1,80p${SQ} file.rs`,
  `grep -rn ${DQ}needle${DQ} . && echo found || echo missing`,
  `x=1; y=${SQ}two${SQ}; echo ${DQ}${D}x ${D}y${DQ} > out.txt`,
  `<<${SQ}A${SQ}\nunterminated heredoc body\n`,
  `unbalanced ${SQ} quote`,
  `unbalanced ${DQ} quote`,
  "",
];
let conserved = 0;
for (const sample of corpus) {
  try { assertConserved(sample); conserved++; }
  catch (error) { failures++; console.log(`FAIL conservation: ${JSON.stringify(sample.slice(0, 40))}\n  ${error.message}`); }
}
check("conservation across the sample corpus", conserved, corpus.length);

// An escaped quote inside a double-quoted word does not end the word. Missing
// this desynchronised quoting for the rest of the command, and a `:` inside a
// grep pattern was extracted as though it began a command.
{
  const src = `grep -rn "role${BS}": ${BS}"tool${BS}"" src/x.rs | head -30`;
  const w = shellWords(src);
  check("escaped quote does not close a double-quoted word",
    w.filter((x) => !x.operator).map((x) => x.text),
    ["grep", "-rn", `role${BS}": ${BS}"tool${BS}"`, "src/x.rs", "head", "-30"]);
  check("the pipe after it is still an operator",
    w.filter((x) => x.operator).map((x) => x.text), ["|"]);
}

// Taint has to attach to the occurrence, not the word: one word can mix quoting
// styles, and a word-level flag cannot say which half the shell still expands.
{
  const w = shellWords(`echo "${D}?" ${SQ}${D}?${SQ} ${SQ}lit${SQ}"${D}?"`).filter((x) => !x.operator);
  check("word text keeps every character", w.map((x) => x.text),
    ["echo", `${D}?`, `${D}?`, `lit${D}?`]);
  check("word active text drops only single-quoted characters", w.map((x) => x.active),
    ["echo", `${D}?`, "", `${D}?`]);
}

// Globbing and expansion are governed by different quoting rules, so a word
// needs both projections. `"*.rs"` expands nothing and matches nothing;
// `*.rs` matches files; `"${D}X"` expands but never globs.
{
  const w = shellWords(`echo *.rs "*.rs" ${SQ}*.rs${SQ} "${D}X" ${D}X`).filter((x) => !x.operator);
  check("bare text keeps only unquoted characters", w.map((x) => x.bare),
    ["echo", "*.rs", "", "", "", `${D}X`]);
  check("active text keeps double-quoted characters", w.map((x) => x.active),
    ["echo", "*.rs", "*.rs", "", `${D}X`, `${D}X`]);
}


// ---------------------------------------------------------------------------
// Newline as a command separator (Rev 3 reopening, criterion 3)
// ---------------------------------------------------------------------------
//
// A newline ends a command in the shell grammar. Treating it as ordinary
// whitespace merged consecutive commands, which lost the second command's
// invocation entirely and inflated the first command's argv with its words.
{
  const NL = String.fromCharCode(10);
  const heads = (src) => {
    const out = [[]];
    for (const w of shellWords(src)) {
      if (w.operator) out.push([]);
      else out[out.length - 1].push(w.text);
    }
    return out.filter((seg) => seg.length);
  };

  check("a newline separates two commands", heads(`printf 'a' > f${NL}cat f`), [
    ["printf", "a", ">", "f"],
    ["cat", "f"],
  ]);
  check("consecutive commands each keep their own argv", heads(`echo one${NL}echo two`), [
    ["echo", "one"],
    ["echo", "two"],
  ]);

  // A newline inside quotes is data, not syntax.
  check("newline inside double quotes does not separate", heads(`echo "a${NL}b"`), [
    ["echo", `a${NL}b`],
  ]);
  check(
    "newline inside a quoted printf argument does not separate",
    heads(`printf '%s' "x${NL}y"`),
    [["printf", "%s", `x${NL}y`]],
  );

  // A heredoc body is consumed whole, command-looking lines included, and the
  // line after the terminator is a real command again.
  check(
    "heredoc body is not commands, the line after the terminator is",
    heads(`cat > f <<${SQ}EOF${SQ}${NL}echo not-a-command${NL}rm -rf tmp${NL}EOF${NL}python f`),
    [["cat", ">", "f"], ["python", "f"]],
  );

  // Bash continues the command across a newline after these, so no extra
  // separator may be produced.
  check("newline after && continues the command", heads(`echo a &&${NL}echo b`), [
    ["echo", "a"],
    ["echo", "b"],
  ]);
  check(
    "newline after a pipe leaves the pipe adjacent to the next command",
    shellWords(`echo a |${NL}wc -l`)
      .filter((w) => w.operator)
      .map((w) => w.text),
    ["|"],
  );
  check("a backslash before a newline is a line continuation", heads(`echo a ${BS}${NL}b`), [
    ["echo", "a", "b"],
  ]);

  // A newline inside command substitution belongs to the substitution: the
  // whole `$( … )` is one word of the enclosing command.
  // Word grouping inside a substitution is deliberately unchanged by this
  // correction — only the newline's command-separating role is suppressed, so
  // the substitution stays a single command rather than becoming two.
  check(
    "newline inside $( ) does not end the outer command",
    heads(`echo ${D}(printf a${NL}printf b) tail`),
    [["echo", `${D}(printf`, "a", "printf", "b)", "tail"]],
  );
}

console.log(failures ? `\n${failures} FAILURE(S)` : "\nall passed");
process.exit(failures ? 1 : 0);
