#!/usr/bin/env bun
// ---------------------------------------------------------------------------
// flint-mine-corpus — the real corpus miner the Flint design always called for
// (Flint's shell-design document, "the corpus is the spec").
//
// Provider-neutral corpus ingestion. Code Dweller remains the default provider
// and preserves its historical two-root behavior. Optional mini-SWE-agent/
// SWE-bench trajectories can be supplied explicitly and are analyzed by the
// same Flint classifier and command-head census.
//
// SAFETY (never-run-raw invariant, verified in this session): it reads the
// backend's already-sanitized `targetView.commandPreview` (secrets pre-redacted,
// capped). Raw commands are NEVER persisted or executed. The miner emits only
// (a) aggregate counts + a construct histogram, and (b) inert, tempdir-confined
// bash fixtures selected from a curated bank, weighted to the observed
// distribution. No mined command string is written to disk or run against bash.
//
// Usage:
//   bun scripts/flint-mine-corpus.mjs --report   # print distribution only
//   bun scripts/flint-mine-corpus.mjs --report --swebench <file-or-dir>
//   bun scripts/flint-mine-corpus.mjs --report --claude-code <root>
//   bun scripts/flint-mine-corpus.mjs --report --codex <root>
//   bun scripts/flint-mine-corpus.mjs --report --antigravity <root>
//   bun scripts/flint-mine-corpus.mjs --demand-report --claude-code <root>
//   bun scripts/flint-mine-corpus.mjs --capability-demand-report --claude-code <root>
//   bun scripts/flint-mine-corpus.mjs --write    # regenerate corpus + cases
//   bun scripts/flint-mine-corpus.mjs --write --swebench <file-or-dir>
//   --rtk-history <history.db> is optional validation-only ledger inspection
//   --capabilities <capabilities-v1.json> optionally supplies grant names
//   --flint-check <flint-cli> optionally verifies candidate syntax with flint check
//   FLINT_CODE_DWELLER_LOG_ROOTS optionally supplies additional log roots, separated
//   by the platform path delimiter; no private drive is assumed by default.
// ---------------------------------------------------------------------------

import { createReadStream } from "node:fs";
import { readdir, readFile, stat, writeFile, mkdir, mkdtemp, rm } from "node:fs/promises";
import { createInterface } from "node:readline";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import path from "node:path";
import os from "node:os";
import { Database } from "bun:sqlite";
import {
  MAX_PUBLIC_SNIPPET_LENGTH,
  sanitizePublicationText,
  sanitizePublicLabel,
} from "./publication-sanitize.mjs";

const configuredCodeDwellerRoots = (process.env.FLINT_CODE_DWELLER_LOG_ROOTS ?? "")
  .split(path.delimiter)
  .map((value) => value.trim())
  .filter(Boolean)
  .map((dir, index) => ({ label: `configured-${index + 1}`, dir: path.resolve(dir) }));
const CODE_DWELLER_ROOTS = [
  { label: "default", dir: path.join(os.homedir(), ".codedweller", "logs") },
  ...configuredCodeDwellerRoots,
];

const REPO_ROOT = path.resolve(process.argv[1], "..", "..");
const FROZEN_DIR = path.join(REPO_ROOT, "corpus", "frozen");
const FIXTURES_DIR = path.join(REPO_ROOT, "corpus", "fixtures");

function parseArgs(argv) {
  const options = {
    write: false,
    selfTest: false,
    swebench: [],
    claudeCode: [],
    codex: [],
    antigravity: [],
    rtkHistory: null,
    demandReport: false,
    capabilityDemandReport: false,
    capabilities: [],
    flintCheck: null,
  };
  for (let index = 2; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === "--write") options.write = true;
    else if (arg === "--report") continue;
    else if (arg === "--demand-report") options.demandReport = true;
    else if (arg === "--capability-demand-report") options.capabilityDemandReport = true;
    else if (arg === "--self-test") options.selfTest = true;
    else if (["--swebench", "--claude-code", "--codex", "--antigravity"].includes(arg)) {
      const input = argv[index + 1];
      const optionName = {
        "--swebench": "swebench",
        "--claude-code": "claudeCode",
        "--codex": "codex",
        "--antigravity": "antigravity",
      }[arg];
      if (!input || input.startsWith("--")) throw new Error(`${arg} requires an input root or file`);
      options[optionName].push(path.resolve(input));
      index += 1;
    } else if (arg === "--rtk-history") {
      const input = argv[index + 1];
      if (!input || input.startsWith("--")) throw new Error("--rtk-history requires a SQLite database file");
      options.rtkHistory = path.resolve(input);
      index += 1;
    } else if (arg === "--capabilities") {
      const input = argv[index + 1];
      if (!input || input.startsWith("--")) throw new Error("--capabilities requires a capability registry file");
      options.capabilities.push(path.resolve(input));
      index += 1;
    } else if (arg === "--flint-check") {
      const input = argv[index + 1];
      if (!input || input.startsWith("--")) throw new Error("--flint-check requires a flint CLI executable");
      options.flintCheck = path.resolve(input);
      index += 1;
    } else {
      throw new Error(`unknown argument: ${arg}`);
    }
  }
  if ((options.demandReport || options.capabilityDemandReport) && options.write) {
    throw new Error("report-only demand modes cannot be combined with --write");
  }
  if (options.demandReport && options.capabilityDemandReport) {
    throw new Error("choose one demand report mode");
  }
  return options;
}

function sha256Id(value) {
  return createHash("sha256").update(value).digest("hex").slice(0, 16);
}

// Privacy boundary for raw-provider commands. This is deliberately not a shell
// parser and is never used for Flint classification. It produces only an
// in-memory shape key so raw SWE-bench commands, heredoc bodies, private paths,
// URLs, credentials, and file contents never need to become persistent corpus
// data. The real classifier/census below still receives the original command.
function sanitizeCommandShape(command) {
  return sanitizePublicationText(command, { maxLength: MAX_PUBLIC_SNIPPET_LENGTH });
}

// --- Construct classification ------------------------------------------------
// This is a quote-aware feature scanner, not a shell parser. It only answers
// aggregate questions such as "does this preview contain an unquoted pipe?".
// Bash semantics remain owned by Flint and the differential oracle.
function classify(cmd) {
  const families = new Set();
  if (hasBacktickSubstitution(cmd)) {
    families.add("commandSubstitution");
    families.add("backtickSubstitution");
  }
  let quote = null;
  let escaped = false;

  for (let index = 0; index < cmd.length; index += 1) {
    const ch = cmd[index];
    const next = cmd[index + 1];
    const next2 = cmd[index + 2];

    if (escaped) {
      escaped = false;
      continue;
    }
    if (ch === "\\" && quote !== "'") {
      escaped = true;
      continue;
    }
    if (quote === "'") {
      if (ch === "'") quote = null;
      continue;
    }
    if (ch === "'") {
      families.add("quoting");
      quote = "'";
      continue;
    }
    if (ch === '"') {
      families.add("quoting");
      quote = quote === '"' ? null : '"';
      continue;
    }

    if (ch === "`") continue;
    if (ch === "$" && next === "(") {
      if (next2 === "(") families.add("arithmetic");
      else families.add("commandSubstitution");
      continue;
    }
    if (ch === "$" && (next === "{" || /[A-Za-z_]/.test(next ?? ""))) {
      families.add("variableExpansion");
      const tail = cmd.slice(index);
      if (/^\$\{[A-Za-z_][A-Za-z0-9_]*(?:%%?|##?|\/)/.test(tail)) {
        families.add("advancedParameterPattern");
      }
      continue;
    }

    // Operators and globs are syntax only outside quotes.
    if (quote !== null) continue;
    if (ch === "&" && next === "&") {
      families.add("andOr");
      index += 1;
    } else if (ch === "|" && next === "|") {
      families.add("andOr");
      index += 1;
    } else if (ch === "|") {
      families.add("pipeline");
    } else if (ch === ";") {
      families.add("semicolon");
    } else if (ch === ">" || ch === "<") {
      families.add("redirection");
    } else if (ch === "*" || ch === "?") {
      families.add("glob");
    } else if (ch === "[" && cmd.slice(index + 1).match(/^[A-Za-z0-9!^_-]+\]/)) {
      families.add("glob");
    }
  }

  const powershellSpecific = POWERSHELL_SIGNALS.some((rx) => rx.test(cmd));
  const dosVerb = dosLeadingVerb(cmd);
  return { families: [...families], powershellSpecific, dosVerb };
}

// Return the first executable head from the first command segment. This is
// deliberately a small, quote-aware tokenizer rather than a shell parser: the
// corpus needs a privacy-safe inventory key, not execution semantics. Safe
// wrappers and leading assignments are unwrapped so `env FOO=bar timeout 5s
// bun test` is counted as `bun`, while arguments, paths, and secrets never
// enter the generated artifact.
// Every top-level segment's words, split on the same separators the old
// first-segment-only tokenizer stopped at.
//
// The head census used to read the first segment and stop, so `printf x | rg x`
// was recorded as `printf` alone and `npm run build || exit 1` as `npm` alone.
// The right-hand side of a pipe or a list is where `grep`, `head`, `wc` and
// `exit` actually live, and the corpus is what decides which of those Flint
// implements — so half of what the agents ran was invisible to the thing
// choosing the work. `exit` reaching a capability prompt (there is no `exit`
// binary to resolve) is what surfaced it. The construct histogram already
// recorded hundreds of pipes and `&&`/`||` lists, which is the same evidence
// read from the other side.
function segmentWordLists(command) {
  const segments = [];
  let words = [];
  let word = "";
  let started = false;
  let quote = null;
  let escaped = false;
  // Tracks the previous non-whitespace character so `&` can tell a list
  // separator from the tail of a `>&` / `<&` redirection.
  let lastNonSpace = "";
  const endWord = () => {
    if (started) {
      words.push(word);
      word = "";
      started = false;
    }
  };
  const endSegment = () => {
    endWord();
    if (words.length) segments.push(words);
    words = [];
  };
  for (const ch of String(command ?? "")) {
    if (escaped) {
      word += ch;
      started = true;
      escaped = false;
      continue;
    }
    if (ch === "\\" && quote !== "'") {
      escaped = true;
      started = true;
      continue;
    }
    if (quote) {
      if (ch === quote) quote = null;
      else word += ch;
      started = true;
      continue;
    }
    if (ch === "'" || ch === '"') {
      quote = ch;
      started = true;
      continue;
    }
    // Repeated separators (`&&`, `||`, `;;`) just close an already-closed
    // segment, which `endSegment` drops as empty rather than counting twice.
    //
    // `&` is only a separator when it is not part of a redirection. Splitting
    // `2>&1` produced a segment whose first word was `1`, and the census
    // dutifully recorded 63 commands named "1". The first-segment tokenizer had
    // the same flaw and never showed it, because it had already found its head
    // before reaching the redirection.
    if (ch === "&" && (lastNonSpace === ">" || lastNonSpace === "<")) {
      word += ch;
      started = true;
      lastNonSpace = ch;
      continue;
    }
    if (ch === "|" || ch === ";" || ch === "&") {
      endSegment();
      lastNonSpace = ch;
      continue;
    }
    if (/\s/.test(ch)) {
      endWord();
      continue;
    }
    word += ch;
    started = true;
    lastNonSpace = ch;
  }
  // An unterminated quote or trailing escape means the preview was truncated;
  // the tokenizer cannot honestly segment it, so it yields nothing rather than
  // guessing. Unchanged from the first-segment behaviour.
  if (escaped || quote) return null;
  endSegment();
  return segments;
}

function firstSegmentWords(command) {
  const segments = segmentWordLists(command);
  if (segments == null) return null;
  return segments[0] ?? [];
}

function isAssignment(word) {
  return /^[A-Za-z_][A-Za-z0-9_]*=/.test(word);
}

// Reserved words, not commands. Once the full line is segmented these lead a
// segment, and would otherwise be reported as programs the corpus says Flint
// should run. They fall into two kinds, and conflating them loses real data.
//
// A command follows these, so step past and keep looking: `do rg TODO` runs rg,
// `if grep -q x f` runs grep, `while read line` runs read.
const SHELL_KEYWORDS_BEFORE_COMMAND = new Set([
  "do", "then", "else", "elif", "if", "while", "until", "time",
]);
// These lead a header or close a block, and the segment contains no command at
// all: `for f in *.rs` names a loop variable, `done` closes one.
const SHELL_KEYWORDS_WITHOUT_COMMAND = new Set([
  "for", "case", "esac", "select", "function", "in", "fi", "done", "coproc",
]);

function normalizedExecutableHead(command) {
  return normalizedHeadFromWords(firstSegmentWords(command));
}

/// Every distinct executable head in a command, in first-seen order.
///
/// Deduped within one command: `grep a | grep b` is one command that reached for
/// `grep`, not two, which keeps the count comparable with the by-unique-command
/// figures it feeds.
function allExecutableHeads(command) {
  const segments = segmentWordLists(command);
  if (segments == null) return [];
  const heads = [];
  for (const words of segments) {
    const head = normalizedHeadFromWords(words);
    if (head && !heads.includes(head)) heads.push(head);
  }
  return heads;
}

function normalizedHeadFromWords(words) {
  if (!words?.length) return null;
  let index = 0;
  for (;;) {
    while (index < words.length && isAssignment(words[index])) index += 1;
    if (index >= words.length) return null;
    const wrapper = words[index].toLowerCase();
    if (SHELL_KEYWORDS_WITHOUT_COMMAND.has(wrapper)) return null;
    if (SHELL_KEYWORDS_BEFORE_COMMAND.has(wrapper)) {
      index += 1;
      continue;
    }
    if (wrapper === "env") {
      index += 1;
      while (index < words.length) {
        const option = words[index].toLowerCase();
        if (option === "--") {
          index += 1;
          break;
        }
        if (option === "-u" || option === "--unset") {
          index += 2;
          continue;
        }
        if (option.startsWith("-")) {
          index += 1;
          continue;
        }
        if (isAssignment(words[index])) index += 1;
        else break;
      }
      continue;
    }
    if (wrapper === "timeout") {
      index += 1;
      while (index < words.length && words[index].startsWith("-")) {
        index += words[index].includes("=") ? 1 : 2;
      }
      if (index < words.length) index += 1; // duration, e.g. 30s
      continue;
    }
    const rawHead = words[index];
    if (!rawHead) return null;
    const basename = rawHead.replace(/\\/g, "/").split("/").pop() ?? rawHead;
    // Keep only executable-like basenames. This drops PowerShell variables,
    // drive fragments, prose, and other preview artefacts without retaining
    // their contents in the corpus.
    if (!/^[A-Za-z0-9][A-Za-z0-9._+\-]*$/.test(basename)) return null;
    // A bare number is a file descriptor or an exit code, never a command.
    if (/^\d+$/.test(basename)) return null;
    // Keywords are handled above, where the two kinds can be told apart.
    return basename.toLowerCase().replace(/\.(?:exe|cmd|bat)$/i, "");
  }
}

// Windows CMD/DOS verbs. `aliased` are now served by Flint (move→mv etc., see
// docs/specs/flint-dos-verb-aliasing.md); `unsupported` are counted so a future
// alias/steer decision has evidence instead of laundering them into the bash
// histogram. `type` is intentionally omitted — it collides with bash `type`.
const DOS_ALIASED_VERBS = ["move", "ren", "rename", "copy", "del", "erase", "md", "dir", "findstr"];
// Permanent by design: cmd is shell delegation (bypasses the AST gate, denied
// like sh -c); cls is a live-screen op with no meaning in a batch runtime.
const DOS_PERMANENT_VERBS = ["cmd", "cls"];
// Not built and currently zero-demand, but doable: rd/rmdir map to rm(-r),
// xcopy/robocopy to cp -r (with a flag shim). The occurrence counter resurfaces
// them automatically if usage appears — self-tracking, not a parked TODO.
const DOS_UNBUILT_VERBS = ["rd", "rmdir", "xcopy", "robocopy"];
const DOS_UNSUPPORTED_VERBS = [...DOS_PERMANENT_VERBS, ...DOS_UNBUILT_VERBS];
const DOS_LEADING_VERBS = new Set([...DOS_ALIASED_VERBS, ...DOS_UNSUPPORTED_VERBS]);

// A command is DOS-specific when the first word of any top-level segment is a
// DOS-only verb. This is a crude segment split (a signal scanner, not a shell
// parser) — enough to answer "did the model reach for CMD here?".
function dosLeadingVerb(cmd) {
  for (const segment of cmd.split(/\|\||&&|[;|&]/)) {
    const match = segment.trim().match(/^["']?([A-Za-z][A-Za-z0-9_.-]*)/);
    if (match && DOS_LEADING_VERBS.has(match[1].toLowerCase())) return match[1].toLowerCase();
  }
  return null;
}

function hasBacktickSubstitution(cmd) {
  let quote = null;
  let escaped = false;
  let open = false;
  for (const ch of cmd) {
    if (escaped) {
      escaped = false;
      continue;
    }
    if (ch === "\\" && quote !== "'") {
      escaped = true;
      continue;
    }
    if (open) {
      if (ch === "`") return true;
      continue;
    }
    if (quote === "'") {
      if (ch === "'") quote = null;
      continue;
    }
    if (ch === "'") {
      quote = "'";
      continue;
    }
    if (ch === '"') {
      quote = quote === '"' ? null : '"';
      continue;
    }
    if (ch === "`") open = true;
  }
  return false;
}

// PowerShell-only signals: cmdlet Verb-Noun, PS variables/operators, .NET calls.
const POWERSHELL_SIGNALS = [
  /\b(Get|Set|New|Remove|Start|Stop|Select|Where|ForEach|Invoke|Test|Add|Out|Write|Read|Import|Export|ConvertTo|ConvertFrom|Measure|Sort|Group|Copy|Move|Rename)-[A-Z][A-Za-z]+/,
  /\$env:|\$_|\$PSItem|\$Matches|-eq\b|-ne\b|-match\b|-Path\b|-Recurse\b|-Filter\b/,
  /\[[A-Za-z.]+\]::/,
  /\|\s*(Select|Where|ForEach|Measure|Sort|Group|Out)-/,
];

const OBSERVED_FORM_MATCHERS = {
  advancedParameterPattern: (cmd) => /\$\{[A-Za-z_][A-Za-z0-9_]*(?:%%?|##?|\/)[^}]*\}/.test(cmd),
  backtickSubstitution: hasBacktickSubstitution,
  dollarCommandSubstitution: (cmd) => /\$\((?!\()/.test(cmd),
  shellDelegationShC: (cmd) => /(^|[;&|]\s*|\s)sh\s+-c(?:\s|$)/i.test(cmd),
  grepCount: (cmd) => /(^|[;&|]\s*|\s)grep\s+(?:-[A-Za-z]*c[A-Za-z]*|--count)(?:\s|$)/.test(cmd),
};

const UTILITY_MATCHERS = Object.fromEntries(
  ["grep", "sed", "awk", "head", "tail", "wc", "sort", "uniq"].map((name) => [
    name,
    new RegExp(`(^|[;&|]\\s*|\\s)${name}(?:\\s|$)`),
  ]),
);

// Heavyweight capability closure: the builtins (and fetch aliases) whose flag
// usage is mined so Tier priorities and alias flag-subsets stay
// evidence-driven rather than man-page-driven.
const FLAG_MINED_UTILITIES = [
  "curl", "wget", "fetch", "find", "xargs", "diff", "cut", "tr", "tee", "which", "env", "sleep",
  "date", "seq", "tar", "zip", "unzip", "sha256sum", "md5sum", "nl", "rev", "paste", "comm",
  "du", "df", "realpath", "readlink", "stat", "timeout", "ps", "kill",
  // findstr is aliased to grep; mine its flag usage so the "build a slash-flag
  // shim?" decision is evidence-driven (see flint-dos-verb-aliasing.md).
  "findstr",
];

/** Flags (`-x` / `--long`) observed after a utility name, per utility. */
function mineFlagUsage(cmd, flagUsage) {
  for (const utility of FLAG_MINED_UTILITIES) {
    const matcher = new RegExp(
      `(?:^|[;&|]\\s*|\\s)${utility}((?:\\s+(?:-{1,2}[A-Za-z0-9@=-]+|[^-|;&\\s][^|;&\\s]*))*)`,
    );
    const match = matcher.exec(cmd);
    if (!match) continue;
    const bucket = (flagUsage[utility] ??= {});
    for (const token of (match[1] ?? "").trim().split(/\s+/)) {
      if (/^-{1,2}[A-Za-z0-9@=-]+$/.test(token)) {
        bucket[token] = (bucket[token] ?? 0) + 1;
      } else if (utility === "findstr" && /^\/[A-Za-z](:.*)?$/i.test(token)) {
        // findstr uses DOS slash-flags (/I /S /R /C:"..."). Capture them so the
        // decision to build a slash-flag translation shim stays evidence-driven.
        bucket[token.slice(0, 2).toUpperCase()] = (bucket[token.slice(0, 2).toUpperCase()] ?? 0) + 1;
      }
    }
  }
}

async function listExecutionLogs(dir) {
  let entries;
  try {
    entries = await readdir(dir);
  } catch {
    return [];
  }
  return entries
    .filter((name) => /^execution-.*\.log$/.test(name))
    .map((name) => path.join(dir, name));
}

async function listProviderFiles(inputs, matches, label) {
  const files = [];
  const walk = async (dir) => {
    const entries = await readdir(dir, { withFileTypes: true });
    entries.sort((left, right) => left.name.localeCompare(right.name));
    for (const entry of entries) {
      const child = path.join(dir, entry.name);
      if (entry.isDirectory()) await walk(child);
      else if (entry.isFile() && matches(entry.name, child)) files.push(child);
    }
  };

  for (const input of inputs) {
    let info;
    try {
      info = await stat(input);
    } catch {
      throw new Error(`${label} input does not exist: ${input}`);
    }
    if (info.isFile()) {
      if (!matches(path.basename(input), input)) {
        throw new Error(`${label} input has an unsupported filename: ${input}`);
      }
      files.push(input);
    } else if (info.isDirectory()) {
      await walk(input);
    } else {
      throw new Error(`${label} input is neither a file nor directory: ${input}`);
    }
  }
  return [...new Set(files.map((file) => path.resolve(file)))].sort((left, right) => left.localeCompare(right));
}

async function readJsonLines(file, onEntry) {
  const stream = createReadStream(file, { encoding: "utf8" });
  const rl = createInterface({ input: stream, crlfDelay: Infinity });
  let malformed = 0;
  for await (const line of rl) {
    if (!line.trim()) continue;
    let entry;
    try {
      entry = JSON.parse(line);
    } catch {
      malformed += 1;
      continue;
    }
    await onEntry(entry);
  }
  return malformed;
}

function exactExitCode(value) {
  const candidates = [];
  const collect = (candidate) => {
    if (Number.isInteger(candidate)) candidates.push(candidate);
  };

  if (value && typeof value === "object") {
    for (const key of ["exit_code", "exitCode", "returncode", "returnCode"]) collect(value[key]);
    if (Array.isArray(value)) for (const item of value) collect(item?.exit_code ?? item?.exitCode ?? item?.returncode);
  }

  const textParts = [];
  const collectText = (candidate) => {
    if (typeof candidate === "string") textParts.push(candidate);
    else if (Array.isArray(candidate)) for (const item of candidate) collectText(item);
    else if (candidate && typeof candidate === "object") {
      collectText(candidate.text);
      collectText(candidate.output);
      collectText(candidate.content);
    }
  };
  collectText(value?.content ?? value?.output ?? value);
  for (const text of textParts) {
    for (const match of text.matchAll(/\bProcess exited with code\s+(-?\d+)\b/gi)) collect(Number(match[1]));
    for (const match of text.matchAll(/\bExit code:\s*(-?\d+)\b/gi)) collect(Number(match[1]));
  }

  const unique = [...new Set(candidates)];
  return unique.length === 1 ? unique[0] : null;
}

function resultStatus(value) {
  if (typeof value?.is_error === "boolean") return value.is_error ? "error" : "ok";
  if (typeof value?.status === "string" && value.status.trim()) return value.status.trim().toLowerCase();
  return null;
}

function emptyResultStats(supported = true) {
  return {
    supported,
    sessions: 0,
    commandInvocations: 0,
    joinedResults: 0,
    unmatchedResults: 0,
    exactExitCodes: 0,
    resultErrors: 0,
    resultStatusByInvocation: {},
    orphanResultRecords: 0,
  };
}

function noteResultStatus(stats, status) {
  if (!status) return;
  stats.resultStatusByInvocation[status] = (stats.resultStatusByInvocation[status] ?? 0) + 1;
  if (status === "error") stats.resultErrors += 1;
}

const SAFE_RAW_PROVIDER_HEADS = new Set([
  "awk", "bash", "bun", "bunx", "cargo", "cat", "cd", "chmod", "comm", "cp", "curl", "cut", "date", "df",
  "diff", "du", "echo", "env", "exit", "false", "fetch", "find", "git", "grep", "head", "ls", "md5sum", "mkdir",
  "mv", "node", "nl", "npm", "npx", "paste", "printf", "ps", "pwd", "pytest", "python", "python3", "readlink", "realpath",
  "rev", "rg", "rm", "rmdir", "sed", "seq", "sha256sum", "sh", "sleep", "sort", "stat", "tail", "tar", "tee", "test",
  "timeout", "touch", "tr", "true", "uniq", "unzip", "wc", "wget", "which", "xargs", "zip",
]);

const FLINT_BUILTIN_HEADS = new Set([
  "printf", "echo", "pwd", "cd", "cat", "ls", "mkdir", "rm", "cp", "mv", "touch", "head", "tail", "wc",
  "diff", "du", "sort", "uniq", "cut", "sed", "awk", "grep", "find", "xargs", "test", "sha256sum", "fetch", "tar", "zip",
  "unzip", "true", "false",
]);

const CORPUS_PROVIDER_NAMES = ["codedweller", "swebench", "claude-code", "codex", "antigravity"];

function privacySafeRawProviderHead(head) {
  return SAFE_RAW_PROVIDER_HEADS.has(head) ? head : `private-head-${sha256Id(head)}`;
}

function classifyDemandCapability(effectiveHead, literalHead, externalCapabilities) {
  if (literalHead === "rtk" && effectiveHead === "rtk") return "RTK-native utility";
  if (RTK_NATIVE_UTILITIES.has(effectiveHead)) return "RTK-native utility";
  if (effectiveHead === "unknown") return "unknown/private executable";
  if (FLINT_BUILTIN_HEADS.has(effectiveHead)) return "Flint builtin";
  if (externalCapabilities.has(effectiveHead)) return "existing external capability";
  if (effectiveHead.startsWith("private-head-") || !/^[a-z0-9][a-z0-9._+\-]*$/.test(effectiveHead)) {
    return "unknown/private executable";
  }
  return "unsupported/missing capability";
}

function addObservedCommand(entries, analysisCommand, safeShape, occurrences = 1, rawProvider = false) {
  const current = entries.get(safeShape);
  if (current) {
    current.occurrences += occurrences;
    return;
  }
  entries.set(safeShape, {
    analysisCommand,
    // Raw providers use the redacted shape for the executable-head census so
    // repository-local executable basenames cannot leak into artifacts. The
    // exact same allExecutableHeads() scanner still owns the census.
    headCommand: safeShape,
    rawProvider,
    occurrences,
  });
}

// Stream a Code Dweller JSONL log, yielding each already-sanitized
// targetView.commandPreview once per unique toolCallId so
// started/executed/permission events don't triple. This is intentionally the
// legacy behavior, only moved behind an explicit provider boundary.
async function mineCodeDwellerFile(file, rootLabel, seenCallIds, entries, perFileStats, invocationMetadata) {
  const stream = createReadStream(file, { encoding: "utf8" });
  const rl = createInterface({ input: stream, crlfDelay: Infinity });
  for await (const line of rl) {
    if (!line.includes("run_command")) continue;
    let obj;
    try {
      obj = JSON.parse(line);
    } catch {
      continue;
    }
    if (obj.toolName !== "run_command") continue;
    const preview = obj.targetView?.commandPreview;
    if (typeof preview !== "string" || !preview.trim()) continue;
    const id = obj.toolCallId ?? `${file}:${preview}`;
    if (seenCallIds.has(id)) continue;
    seenCallIds.add(id);
    perFileStats.invocations += 1;
     addObservedCommand(entries, preview, sanitizeCommandShape(preview));
    invocationMetadata.push({
      source: "codedweller",
      model: null,
      taskId: typeof obj.taskId === "string" && obj.taskId ? sha256Id(obj.taskId) : null,
      trajectoryId: null,
       runStatus: typeof obj.status === "string" ? safeMetadataValue(obj.status) : null,
      root: rootLabel,
    });
  }
}

const RTK_MODIFIERS = new Set(["proxy", "err", "test", "summary", "run"]);
const RTK_NATIVE_UTILITIES = new Set(["gain", "telemetry", "init", "config", "session", "discover"]);

function parseRtkCommand(command) {
  const words = firstSegmentWords(command);
  if (!words?.length || words[0].toLowerCase() !== "rtk") {
    return { outerHead: normalizedExecutableHead(command), delegatedHead: null, modifier: null };
  }

  let index = 1;
  let modifier = null;
  if (RTK_MODIFIERS.has(words[index]?.toLowerCase())) {
    modifier = words[index].toLowerCase();
    index += 1;
  }
  if (words[index] === "--") index += 1;
  if (index >= words.length) return { outerHead: "rtk", delegatedHead: null, modifier };

  let delegatedHead = /\s/.test(words[index])
    ? normalizedExecutableHead(words[index])
    : normalizedHeadFromWords(words.slice(index));
  if (delegatedHead && RTK_NATIVE_UTILITIES.has(delegatedHead)) delegatedHead = null;
  return { outerHead: "rtk", delegatedHead, modifier };
}

function effectiveExecutableHeads(command) {
  const literalHeads = allExecutableHeads(command);
  const rtk = parseRtkCommand(command);
  if (rtk.outerHead !== "rtk" || !rtk.delegatedHead) return literalHeads;
  const effective = [...literalHeads];
  const outerIndex = effective.indexOf("rtk");
  if (outerIndex >= 0) effective.splice(outerIndex, 1);
  if (!effective.includes(rtk.delegatedHead)) effective.unshift(rtk.delegatedHead);
  return effective;
}

async function collectCodeDwellerProvider() {
  const seenCallIds = new Set();
  const entries = new Map(); // commandPreview -> aggregate occurrence record
  const rootStats = [];
  const invocationMetadata = [];
  for (const root of CODE_DWELLER_ROOTS) {
    const files = await listExecutionLogs(root.dir);
    const perFileStats = { invocations: 0 };
    for (const file of files) {
      await mineCodeDwellerFile(file, root.label, seenCallIds, entries, perFileStats, invocationMetadata);
    }
    rootStats.push({ label: root.label, dir: root.dir, logs: files.length, invocations: perFileStats.invocations });
  }

  return {
    name: "codedweller",
    entries,
    rootStats,
    invocationMetadata,
    resultStats: {
      ...emptyResultStats(false),
      sessions: null,
      commandInvocations: invocationMetadata.length,
      joinedResults: null,
      unmatchedResults: null,
      exactExitCodes: null,
      resultErrors: null,
    },
    inputSummary: {
      roots: CODE_DWELLER_ROOTS.map((root) => root.label),
      logsScanned: rootStats.reduce((sum, root) => sum + root.logs, 0),
    },
  };
}

async function listSwebenchTrajectories(input) {
  let info;
  try {
    info = await stat(input);
  } catch {
    throw new Error(`SWE-bench input does not exist: ${input}`);
  }
  if (info.isFile()) {
    if (!input.endsWith(".traj.json")) throw new Error(`SWE-bench input is not a .traj.json file: ${input}`);
    return [input];
  }
  if (!info.isDirectory()) throw new Error(`SWE-bench input is neither a file nor directory: ${input}`);

  const files = [];
  const walk = async (dir) => {
    const entries = await readdir(dir, { withFileTypes: true });
    entries.sort((left, right) => left.name.localeCompare(right.name));
    for (const entry of entries) {
      const child = path.join(dir, entry.name);
      if (entry.isDirectory()) await walk(child);
      else if (entry.isFile() && entry.name.endsWith(".traj.json")) files.push(child);
    }
  };
  await walk(input);
  return files;
}

function safeMetadataValue(value) {
  if (typeof value !== "string") return null;
  const trimmed = sanitizePublicLabel(value);
  if (!trimmed) return null;
  return trimmed;
}

function extractSwebenchTrajectory(parsed, trajectorySeed) {
  if (!parsed || typeof parsed !== "object" || !Array.isArray(parsed.messages)) {
    throw new Error("invalid mini-SWE-agent trajectory: messages[] is required");
  }

  const entries = new Map();
  const invocationMetadata = [];
  const trajectoryId = sha256Id(String(trajectorySeed));
  const model = safeMetadataValue(parsed.info?.config?.model?.model_name);
  const runStatus = safeMetadataValue(parsed.info?.exit_status);
  const taskSeed =
    parsed.info?.instance_id ??
    parsed.info?.task_id ??
    parsed.info?.config?.environment?.image ??
    trajectorySeed;
  const taskId = sha256Id(String(taskSeed));

  const toolResults = new Map();
  for (let index = 0; index < parsed.messages.length; index += 1) {
    const message = parsed.messages[index];
    if (message?.role !== "tool" || typeof message.tool_call_id !== "string") continue;
    const bucket = toolResults.get(message.tool_call_id) ?? [];
    bucket.push({ index, message });
    toolResults.set(message.tool_call_id, bucket);
  }

  let actionCount = 0;
  let matchedResults = 0;
  let resultsWithReturncode = 0;
  for (let messageIndex = 0; messageIndex < parsed.messages.length; messageIndex += 1) {
    const message = parsed.messages[messageIndex];
    if (message?.role !== "assistant" || !Array.isArray(message.extra?.actions)) continue;
    for (let actionIndex = 0; actionIndex < message.extra.actions.length; actionIndex += 1) {
      const action = message.extra.actions[actionIndex];
      const command = action?.command;
      if (typeof command !== "string" || !command.trim()) continue;
      actionCount += 1;
      const safeShape = sanitizeCommandShape(command);
      if (!safeShape) continue;
      addObservedCommand(entries, command, safeShape, 1, true);

      const toolCallId = typeof action.tool_call_id === "string" ? action.tool_call_id : null;
      const matchingResult = toolCallId
        ? (toolResults.get(toolCallId) ?? []).find((candidate) => candidate.index > messageIndex)?.message ?? null
        : null;
      if (matchingResult) matchedResults += 1;
      if (matchingResult && Object.hasOwn(matchingResult.extra ?? {}, "returncode")) resultsWithReturncode += 1;
      invocationMetadata.push({
        source: "swebench",
        model,
        taskId,
        trajectoryId,
        runStatus,
        toolCallId: toolCallId ? sha256Id(`${trajectoryId}:${toolCallId}`) : sha256Id(`${trajectoryId}:${messageIndex}:${actionIndex}`),
        resultMatched: Boolean(matchingResult),
        returncode: Number.isInteger(matchingResult?.extra?.returncode) ? matchingResult.extra.returncode : null,
      });
    }
  }

  return {
    entries,
    invocationMetadata,
    trajectory: {
      trajectoryId,
      taskId,
      model,
      runStatus,
      format: safeMetadataValue(parsed.trajectory_format),
      actions: actionCount,
      matchedResults,
      resultsWithReturncode,
    },
  };
}

async function collectSwebenchProvider(inputs) {
  const files = [];
  for (const input of inputs) files.push(...(await listSwebenchTrajectories(input)));
  const uniqueFiles = [...new Set(files.map((file) => path.resolve(file)))];
  const entries = new Map();
  const invocationMetadata = [];
  const trajectories = [];
  const resultStats = emptyResultStats(true);

  for (const file of uniqueFiles) {
    const raw = await readFile(file, "utf8");
    let parsed;
    try {
      parsed = JSON.parse(raw);
    } catch (error) {
      throw new Error(`invalid JSON in SWE-bench trajectory ${file}: ${error.message}`);
    }
    // Content-derived trajectory identity is stable across moves and never
    // reveals the private source path.
    const extracted = extractSwebenchTrajectory(parsed, createHash("sha256").update(raw).digest("hex"));
    trajectories.push(extracted.trajectory);
    invocationMetadata.push(...extracted.invocationMetadata);
    resultStats.sessions += 1;
    resultStats.commandInvocations += extracted.invocationMetadata.length;
    resultStats.joinedResults += extracted.trajectory.matchedResults;
    resultStats.unmatchedResults += extracted.trajectory.actions - extracted.trajectory.matchedResults;
    resultStats.exactExitCodes += extracted.trajectory.resultsWithReturncode;
    for (const [safeShape, observed] of extracted.entries) {
      const current = entries.get(safeShape);
      if (current) current.occurrences += observed.occurrences;
      else entries.set(safeShape, { ...observed });
    }
  }

  return {
    name: "swebench",
    entries,
    rootStats: [],
    invocationMetadata,
    resultStats,
    trajectories,
    inputSummary: {
      trajectories: trajectories.length,
      actions: trajectories.reduce((sum, trajectory) => sum + trajectory.actions, 0),
      matchedResults: trajectories.reduce((sum, trajectory) => sum + trajectory.matchedResults, 0),
      resultsWithReturncode: trajectories.reduce((sum, trajectory) => sum + trajectory.resultsWithReturncode, 0),
    },
  };
}

function mergeResultStats(target, source) {
  for (const key of [
    "commandInvocations",
    "joinedResults",
    "unmatchedResults",
    "exactExitCodes",
    "resultErrors",
    "orphanResultRecords",
  ]) {
    target[key] += source[key] ?? 0;
  }
  for (const [status, count] of Object.entries(source.resultStatusByInvocation ?? {})) {
    target.resultStatusByInvocation[status] = (target.resultStatusByInvocation[status] ?? 0) + count;
  }
}

function safeRawShape(command) {
  return sanitizeCommandShape(command) || `private-command-${sha256Id(command)}`;
}

async function extractClaudeCodeSession(file, seenInvocationKeys, entries, invocationMetadata, sessionIds) {
  const fallbackSessionId = path.basename(file, path.extname(file));
  let sessionId = fallbackSessionId;
  let model = null;
  let runStatus = null;
  const commands = [];
  const toolResults = new Map();
  let executionToolUsesSeen = 0;
  let executionToolUsesSkipped = 0;
  let malformedJsonLines = 0;

  malformedJsonLines = await readJsonLines(file, (entry) => {
    if (typeof entry.sessionId === "string" && entry.sessionId.trim()) sessionId = entry.sessionId;
    if (typeof entry.status === "string") runStatus = safeMetadataValue(entry.status);
    const message = entry.message;
    if (!message || !Array.isArray(message.content)) return;
    if (message.role === "assistant" && typeof message.model === "string") model = safeMetadataValue(message.model);
    for (const [contentIndex, item] of message.content.entries()) {
      if (message.role === "user" && item?.type === "tool_result" && typeof item.tool_use_id === "string") {
        if (!toolResults.has(item.tool_use_id)) toolResults.set(item.tool_use_id, item);
      }
      if (message.role === "assistant" && item?.type === "tool_use" && ["PowerShell", "Bash"].includes(item.name)) {
        executionToolUsesSeen += 1;
        if (typeof item.input?.command !== "string" || !item.input.command.trim()) {
          executionToolUsesSkipped += 1;
          continue;
        }
        commands.push({
          command: item.input.command,
          callId: typeof item.id === "string" ? item.id : null,
          contentIndex,
          model: typeof message.model === "string" ? safeMetadataValue(message.model) : model,
          timestamp: entry.timestamp,
          cwd: typeof entry.cwd === "string" ? entry.cwd : null,
        });
      }
    }
  });

  const stats = emptyResultStats(true);
  const commandIds = new Set();
  sessionIds.add(sessionId);
  stats.sessions = 1;
  const trajectoryId = sha256Id(sessionId);
  for (const [commandIndex, observed] of commands.entries()) {
    const callKey = `${sessionId}:${observed.callId ?? `missing:${commandIndex}`}`;
    if (seenInvocationKeys.has(callKey)) continue;
    seenInvocationKeys.add(callKey);
    if (observed.callId) commandIds.add(observed.callId);

    const safeShape = safeRawShape(observed.command);
    addObservedCommand(entries, observed.command, safeShape, 1, true);
    const result = observed.callId ? toolResults.get(observed.callId) ?? null : null;
    const joined = result !== null;
    const exitCode = joined ? exactExitCode(result) : null;
    const status = joined ? resultStatus(result) : null;
    stats.commandInvocations += 1;
    if (joined) stats.joinedResults += 1;
    else stats.unmatchedResults += 1;
    if (exitCode !== null) stats.exactExitCodes += 1;
    noteResultStatus(stats, status);
    invocationMetadata.push({
      source: "claude-code",
      model: observed.model ?? model,
      taskId: null,
      trajectoryId,
      runStatus,
      resultMatched: joined,
      resultStatus: status,
      exactExitCode: exitCode,
    });
  }
  stats.orphanResultRecords = [...toolResults.keys()].filter((id) => !commandIds.has(id)).length;
  return { stats, sessionId, malformedJsonLines, executionToolUsesSeen, executionToolUsesSkipped };
}

async function collectClaudeCodeProvider(inputs) {
  const files = await listProviderFiles(inputs, (name) => name.endsWith(".jsonl"), "Claude Code");
  const entries = new Map();
  const invocationMetadata = [];
  const seenInvocationKeys = new Set();
  const sessionIds = new Set();
  const resultStats = emptyResultStats(true);
  let malformedJsonLines = 0;
  let executionToolUsesSeen = 0;
  let executionToolUsesSkipped = 0;

  for (const file of files) {
    const extracted = await extractClaudeCodeSession(
      file,
      seenInvocationKeys,
      entries,
      invocationMetadata,
      sessionIds,
    );
    mergeResultStats(resultStats, extracted.stats);
    malformedJsonLines += extracted.malformedJsonLines;
    executionToolUsesSeen += extracted.executionToolUsesSeen;
    executionToolUsesSkipped += extracted.executionToolUsesSkipped;
  }
  resultStats.sessions = sessionIds.size;
  return {
    name: "claude-code",
    entries,
    rootStats: [{ label: "claude-code", logs: files.length, invocations: resultStats.commandInvocations }],
    invocationMetadata,
    resultStats,
    inputSummary: {
      roots: inputs.length,
      files: files.length,
      sessions: sessionIds.size,
      executionToolUsesSeen,
      executionToolUsesSkipped,
      malformedJsonLines,
    },
  };
}

async function extractCodexSession(file, seenInvocationKeys, entries, invocationMetadata, sessionIds) {
  const fallbackSessionId = path.basename(file, path.extname(file));
  let threadId = null;
  let model = null;
  let malformedJsonLines = 0;
  let compactedRecordsSkipped = 0;
  let replacementHistoryRecordsSkipped = 0;
  let relevantFunctionCallsSeen = 0;
  let relevantFunctionCallsSkipped = 0;
  const functionCalls = [];
  const functionOutputs = new Map();

  malformedJsonLines = await readJsonLines(file, (entry) => {
    if (entry.type === "session_meta") {
      if (typeof entry.payload?.thread_id === "string" && entry.payload.thread_id.trim()) {
        threadId = entry.payload.thread_id;
      }
      if (typeof entry.payload?.model === "string") model = safeMetadataValue(entry.payload.model);
    }
    if (entry.type === "turn_context" && typeof entry.payload?.model === "string") {
      model = safeMetadataValue(entry.payload.model);
    }
    if (entry.type === "compacted") {
      compactedRecordsSkipped += 1;
      replacementHistoryRecordsSkipped += Array.isArray(entry.payload?.replacement_history)
        ? entry.payload.replacement_history.length
        : 0;
      return;
    }
    if (entry.type !== "response_item") return;
    const payload = entry.payload;
    if (payload?.type === "function_call_output" && typeof payload.call_id === "string") {
      if (!functionOutputs.has(payload.call_id)) functionOutputs.set(payload.call_id, payload.output);
      return;
    }
    if (payload?.type !== "function_call" || !["shell_command", "exec_command"].includes(payload.name)) return;
    relevantFunctionCallsSeen += 1;
    let args;
    try {
      args = typeof payload.arguments === "string" ? JSON.parse(payload.arguments) : payload.arguments;
    } catch {
      relevantFunctionCallsSkipped += 1;
      return;
    }
    const command = payload.name === "shell_command" ? args?.command : args?.cmd;
    if (typeof command !== "string" || !command.trim()) {
      relevantFunctionCallsSkipped += 1;
      return;
    }
    functionCalls.push({
      command,
      callId: typeof payload.call_id === "string" ? payload.call_id : null,
      entryIndex: functionCalls.length,
      timestamp: entry.timestamp,
      workdir: typeof args?.workdir === "string" ? args.workdir : null,
    });
  });

  const stats = emptyResultStats(true);
  const sessionKey = threadId ?? fallbackSessionId;
  const trajectoryId = sha256Id(sessionKey);
  sessionIds.add(sessionKey);
  stats.sessions = 1;
  const commandIds = new Set();
  for (const [callIndex, observed] of functionCalls.entries()) {
    const callKey = `${sessionKey}:${observed.callId ?? `missing:${callIndex}`}`;
    if (seenInvocationKeys.has(callKey)) continue;
    seenInvocationKeys.add(callKey);
    if (observed.callId) commandIds.add(observed.callId);

    const safeShape = safeRawShape(observed.command);
    addObservedCommand(entries, observed.command, safeShape, 1, true);
    const joined = observed.callId ? functionOutputs.has(observed.callId) : false;
    const exitCode = joined ? exactExitCode(functionOutputs.get(observed.callId)) : null;
    stats.commandInvocations += 1;
    if (joined) stats.joinedResults += 1;
    else stats.unmatchedResults += 1;
    if (exitCode !== null) stats.exactExitCodes += 1;
    invocationMetadata.push({
      source: "codex",
      model,
      taskId: null,
      trajectoryId,
      runStatus: null,
      resultMatched: joined,
      resultStatus: joined ? "joined" : null,
      exactExitCode: exitCode,
    });
  }
  stats.orphanResultRecords = [...functionOutputs.keys()].filter((id) => !commandIds.has(id)).length;
  return {
    stats,
    malformedJsonLines,
    compactedRecordsSkipped,
    replacementHistoryRecordsSkipped,
    relevantFunctionCallsSeen,
    relevantFunctionCallsSkipped,
  };
}

async function collectCodexProvider(inputs) {
  const files = await listProviderFiles(inputs, (name) => /^rollout-.*\.jsonl$/.test(name), "Codex");
  const entries = new Map();
  const invocationMetadata = [];
  const seenInvocationKeys = new Set();
  const sessionIds = new Set();
  const resultStats = emptyResultStats(true);
  let malformedJsonLines = 0;
  let compactedRecordsSkipped = 0;
  let replacementHistoryRecordsSkipped = 0;
  let relevantFunctionCallsSeen = 0;
  let relevantFunctionCallsSkipped = 0;

  for (const file of files) {
    const extracted = await extractCodexSession(
      file,
      seenInvocationKeys,
      entries,
      invocationMetadata,
      sessionIds,
    );
    mergeResultStats(resultStats, extracted.stats);
    malformedJsonLines += extracted.malformedJsonLines;
    compactedRecordsSkipped += extracted.compactedRecordsSkipped;
    replacementHistoryRecordsSkipped += extracted.replacementHistoryRecordsSkipped;
    relevantFunctionCallsSeen += extracted.relevantFunctionCallsSeen;
    relevantFunctionCallsSkipped += extracted.relevantFunctionCallsSkipped;
  }
  resultStats.sessions = sessionIds.size;
  return {
    name: "codex",
    entries,
    rootStats: [{ label: "codex", logs: files.length, invocations: resultStats.commandInvocations }],
    invocationMetadata,
    resultStats,
    inputSummary: {
      roots: inputs.length,
      files: files.length,
      sessions: sessionIds.size,
      malformedJsonLines,
      compactedRecordsSkipped,
      replacementHistoryRecordsSkipped,
      relevantFunctionCallsSeen,
      relevantFunctionCallsSkipped,
    },
  };
}

function antigravityConversationId(file) {
  const parts = path.normalize(file).split(path.sep);
  const marker = parts.lastIndexOf(".system_generated");
  return marker > 0 ? parts[marker - 1] : path.basename(file, path.extname(file));
}

function antigravityResultText(content) {
  if (typeof content === "string") return content;
  if (content && typeof content === "object") {
    return [content.text, content.output, content.content].filter((part) => typeof part === "string").join("\n");
  }
  return "";
}

async function extractAntigravityTranscript(
  file,
  seenInvocationKeys,
  entries,
  invocationMetadata,
  sessionIds,
) {
  const conversationId = antigravityConversationId(file);
  const records = [];
  let runCommandCallsSeen = 0;
  let runCommandCallsSkipped = 0;
  let malformedJsonLines = 0;
  malformedJsonLines = await readJsonLines(file, (entry) => {
    if (entry.type === "PLANNER_RESPONSE") {
      const calls = [];
      for (const [callIndex, toolCall] of (Array.isArray(entry.tool_calls) ? entry.tool_calls : []).entries()) {
        if (toolCall?.name !== "run_command") continue;
        runCommandCallsSeen += 1;
        if (typeof toolCall.args?.CommandLine !== "string" || !toolCall.args.CommandLine.trim()) {
          runCommandCallsSkipped += 1;
          continue;
        }
        {
          calls.push({
            command: toolCall.args.CommandLine,
            callIndex,
            cwd: typeof toolCall.args.Cwd === "string" ? toolCall.args.Cwd : null,
          });
        }
      }
      records.push({ kind: "planner", stepIndex: entry.step_index, status: entry.status, calls });
      return;
    }
    if (["RUN_COMMAND", "TOOL_OUTPUT"].includes(entry.type)) {
      records.push({
        kind: "result",
        type: entry.type,
        stepIndex: entry.step_index,
        status: entry.status,
        content: entry.content,
      });
      return;
    }
    records.push({ kind: "other", type: entry.type });
  });

  const stats = emptyResultStats(true);
  const resultRecordIndexes = new Set();
  const trajectoryId = sha256Id(conversationId);
  sessionIds.add(conversationId);
  stats.sessions = 1;
  for (let recordIndex = 0; recordIndex < records.length; recordIndex += 1) {
    const planner = records[recordIndex];
    if (planner.kind !== "planner" || !planner.calls.length) continue;

    const following = [];
    for (let nextIndex = recordIndex + 1; nextIndex < records.length; nextIndex += 1) {
      const next = records[nextIndex];
      if (next.kind === "planner") break;
      if (next.kind === "result") following.push({ next, nextIndex });
    }
    const resultSteps = following.map(({ next }) => Number(next.stepIndex));
    const structurallySafe =
      following.length === planner.calls.length &&
      resultSteps[0] === Number(planner.stepIndex) + 1 &&
      resultSteps.every((step, index) => Number.isFinite(step) && (index === 0 || step > resultSteps[index - 1]));
    const joinedResults = structurallySafe;
    if (joinedResults) for (const item of following) resultRecordIndexes.add(item.nextIndex);

    for (const [callOrder, observed] of planner.calls.entries()) {
      const callKey = `${conversationId}:${planner.stepIndex}:${observed.callIndex}`;
      if (seenInvocationKeys.has(callKey)) continue;
      seenInvocationKeys.add(callKey);
      const result = joinedResults ? following[callOrder].next : null;
      const joined = result !== null;
      const exitCode = joined ? exactExitCode(result.content) : null;
      const status = joined ? resultStatus(result) : null;
      const safeShape = safeRawShape(observed.command);
      addObservedCommand(entries, observed.command, safeShape, 1, true);
      stats.commandInvocations += 1;
      if (joined) stats.joinedResults += 1;
      else stats.unmatchedResults += 1;
      if (exitCode !== null) stats.exactExitCodes += 1;
      noteResultStatus(stats, status);
      invocationMetadata.push({
        source: "antigravity",
        model: null,
        taskId: null,
        trajectoryId,
        runStatus: safeMetadataValue(planner.status),
        resultMatched: joined,
        resultStatus: status,
        exactExitCode: exitCode,
      });
    }
  }
  stats.orphanResultRecords = records.filter((record, index) => record.kind === "result" && !resultRecordIndexes.has(index)).length;
  return { stats, malformedJsonLines, runCommandCallsSeen, runCommandCallsSkipped };
}

async function collectAntigravityProvider(inputs) {
  const files = await listProviderFiles(
    inputs,
    (name) => name === "transcript_full.jsonl",
    "Antigravity",
  );
  const entries = new Map();
  const invocationMetadata = [];
  const seenInvocationKeys = new Set();
  const sessionIds = new Set();
  const resultStats = emptyResultStats(true);
  let malformedJsonLines = 0;
  let runCommandCallsSeen = 0;
  let runCommandCallsSkipped = 0;

  for (const file of files) {
    const extracted = await extractAntigravityTranscript(
      file,
      seenInvocationKeys,
      entries,
      invocationMetadata,
      sessionIds,
    );
    mergeResultStats(resultStats, extracted.stats);
    malformedJsonLines += extracted.malformedJsonLines;
    runCommandCallsSeen += extracted.runCommandCallsSeen;
    runCommandCallsSkipped += extracted.runCommandCallsSkipped;
  }
  resultStats.sessions = sessionIds.size;
  return {
    name: "antigravity",
    entries,
    rootStats: [{ label: "antigravity", logs: files.length, invocations: resultStats.commandInvocations }],
    invocationMetadata,
    resultStats,
    inputSummary: {
      roots: inputs.length,
      transcripts: files.length,
      sessions: sessionIds.size,
      runCommandCallsSeen,
      runCommandCallsSkipped,
      malformedJsonLines,
      transcriptPolicy: "transcript_full.jsonl only",
    },
  };
}

function mergeProviderEntries(providers) {
  const combined = new Map();
  for (const provider of providers) {
    for (const [safeShape, observed] of provider.entries) {
      const current = combined.get(safeShape);
      if (current) current.occurrences += observed.occurrences;
      else combined.set(safeShape, { ...observed });
    }
  }
  return combined;
}

function analyzeEntries(entries, rootStats = []) {

  // Classify both the deduplicated surface and the real invocation-weighted
  // distribution. Neither view alone is enough: unique counts prevent one noisy
  // session from dominating, while invocation counts show what agents do most.
  const uniqueHistogram = {};
  const invocationHistogram = {};
  const candidateUniqueHistogram = {};
  const candidateInvocationHistogram = {};
  const zeroCounts = (keys) => Object.fromEntries(keys.map((key) => [key, 0]));
  const observedFormsByUniqueCommand = zeroCounts(Object.keys(OBSERVED_FORM_MATCHERS));
  const observedFormsByInvocation = zeroCounts(Object.keys(OBSERVED_FORM_MATCHERS));
  const candidateFormsByUniqueCommand = zeroCounts(Object.keys(OBSERVED_FORM_MATCHERS));
  const candidateFormsByInvocation = zeroCounts(Object.keys(OBSERVED_FORM_MATCHERS));
  const utilityMentionsByUniqueCommand = zeroCounts(Object.keys(UTILITY_MATCHERS));
  const utilityMentionsByInvocation = zeroCounts(Object.keys(UTILITY_MATCHERS));
  const candidateUtilityMentionsByUniqueCommand = zeroCounts(Object.keys(UTILITY_MATCHERS));
  const candidateUtilityMentionsByInvocation = zeroCounts(Object.keys(UTILITY_MATCHERS));
  let powershellSpecific = 0;
  let dosSpecific = 0;
  let bashExpressible = 0;
  const dosVerbsByUniqueCommand = {};
  const dosVerbsByInvocation = {};
  const commandHeadsByUniqueCommand = {};
  const commandHeadsByInvocation = {};
  const effectiveCommandHeadsByUniqueCommand = {};
  const effectiveCommandHeadsByInvocation = {};
  const delegatedHeadsByUniqueCommand = {};
  const delegatedHeadsByInvocation = {};
  const flagUsageByUtility = {};
  let rtkUniqueCommands = 0;
  let rtkInvocations = 0;
  let delegatedHeadsRecovered = 0;
  let rtkInvocationsWithUnknownDelegatedTarget = 0;
  for (const observed of entries.values()) {
    const cmd = observed.analysisCommand;
    const occurrences = observed.occurrences;
    // Every segment's head, not just the first. See segmentWordLists: counting
    // the first alone hid whatever ran after a pipe or an `&&`, which is most
    // of the text-processing surface and all of `exit`.
    const literalHeads = allExecutableHeads(observed.headCommand ?? cmd);
    for (const rawHead of literalHeads) {
      const commandHead = observed.rawProvider ? privacySafeRawProviderHead(rawHead) : rawHead;
      commandHeadsByUniqueCommand[commandHead] = (commandHeadsByUniqueCommand[commandHead] ?? 0) + 1;
      commandHeadsByInvocation[commandHead] = (commandHeadsByInvocation[commandHead] ?? 0) + occurrences;
    }
    for (const rawHead of effectiveExecutableHeads(observed.headCommand ?? cmd)) {
      const commandHead = observed.rawProvider ? privacySafeRawProviderHead(rawHead) : rawHead;
      effectiveCommandHeadsByUniqueCommand[commandHead] =
        (effectiveCommandHeadsByUniqueCommand[commandHead] ?? 0) + 1;
      effectiveCommandHeadsByInvocation[commandHead] =
        (effectiveCommandHeadsByInvocation[commandHead] ?? 0) + occurrences;
    }
    const rtk = parseRtkCommand(observed.headCommand ?? cmd);
    if (rtk.outerHead === "rtk") {
      rtkUniqueCommands += 1;
      rtkInvocations += occurrences;
      if (rtk.delegatedHead) {
        const delegatedHead = observed.rawProvider
          ? privacySafeRawProviderHead(rtk.delegatedHead)
          : rtk.delegatedHead;
        delegatedHeadsByUniqueCommand[delegatedHead] =
          (delegatedHeadsByUniqueCommand[delegatedHead] ?? 0) + 1;
        delegatedHeadsByInvocation[delegatedHead] =
          (delegatedHeadsByInvocation[delegatedHead] ?? 0) + occurrences;
        delegatedHeadsRecovered += occurrences;
      } else {
        rtkInvocationsWithUnknownDelegatedTarget += occurrences;
      }
    }
    mineFlagUsage(observed.rawProvider ? observed.headCommand : cmd, flagUsageByUtility);
    const { families, powershellSpecific: ps, dosVerb } = classify(cmd);
    const dos = dosVerb != null;
    // A DOS-led command is not bash. Exclude it from bash candidates exactly as
    // a PowerShell-specific one is, and count it in its own class so it can
    // never again be laundered into the bash histogram.
    const foreign = ps || dos;
    if (dos) {
      dosSpecific += 1;
      dosVerbsByUniqueCommand[dosVerb] = (dosVerbsByUniqueCommand[dosVerb] ?? 0) + 1;
      dosVerbsByInvocation[dosVerb] = (dosVerbsByInvocation[dosVerb] ?? 0) + occurrences;
    } else if (ps) {
      powershellSpecific += 1;
    } else {
      bashExpressible += 1;
    }
    for (const family of families) {
      uniqueHistogram[family] = (uniqueHistogram[family] ?? 0) + 1;
      invocationHistogram[family] = (invocationHistogram[family] ?? 0) + occurrences;
      if (!foreign) {
        candidateUniqueHistogram[family] = (candidateUniqueHistogram[family] ?? 0) + 1;
        candidateInvocationHistogram[family] = (candidateInvocationHistogram[family] ?? 0) + occurrences;
      }
    }
    for (const [form, matches] of Object.entries(OBSERVED_FORM_MATCHERS)) {
      if (!matches(cmd)) continue;
      observedFormsByUniqueCommand[form] = (observedFormsByUniqueCommand[form] ?? 0) + 1;
      observedFormsByInvocation[form] = (observedFormsByInvocation[form] ?? 0) + occurrences;
      if (!foreign) {
        candidateFormsByUniqueCommand[form] = (candidateFormsByUniqueCommand[form] ?? 0) + 1;
        candidateFormsByInvocation[form] = (candidateFormsByInvocation[form] ?? 0) + occurrences;
      }
    }
    let mentionsTextProcessing = false;
    for (const [utility, matcher] of Object.entries(UTILITY_MATCHERS)) {
      if (!matcher.test(cmd)) continue;
      mentionsTextProcessing = true;
      utilityMentionsByUniqueCommand[utility] = (utilityMentionsByUniqueCommand[utility] ?? 0) + 1;
      utilityMentionsByInvocation[utility] = (utilityMentionsByInvocation[utility] ?? 0) + occurrences;
      if (!foreign) {
        candidateUtilityMentionsByUniqueCommand[utility] =
          (candidateUtilityMentionsByUniqueCommand[utility] ?? 0) + 1;
        candidateUtilityMentionsByInvocation[utility] =
          (candidateUtilityMentionsByInvocation[utility] ?? 0) + occurrences;
      }
    }
    if (mentionsTextProcessing) {
      uniqueHistogram.textProcessing = (uniqueHistogram.textProcessing ?? 0) + 1;
      invocationHistogram.textProcessing = (invocationHistogram.textProcessing ?? 0) + occurrences;
      if (!foreign) {
        candidateUniqueHistogram.textProcessing = (candidateUniqueHistogram.textProcessing ?? 0) + 1;
        candidateInvocationHistogram.textProcessing =
          (candidateInvocationHistogram.textProcessing ?? 0) + occurrences;
      }
    }
  }

  return {
    rootStats,
    uniqueCommands: entries.size,
    totalInvocations: [...entries.values()].reduce((sum, observed) => sum + observed.occurrences, 0),
    uniqueHistogram,
    invocationHistogram,
    candidateUniqueHistogram,
    candidateInvocationHistogram,
    observedFormsByUniqueCommand,
    observedFormsByInvocation,
    candidateFormsByUniqueCommand,
    candidateFormsByInvocation,
    utilityMentionsByUniqueCommand,
    utilityMentionsByInvocation,
    candidateUtilityMentionsByUniqueCommand,
    candidateUtilityMentionsByInvocation,
    flagUsageByUtility,
    powershellSpecific,
    dosSpecific,
    dosVerbsByUniqueCommand,
    dosVerbsByInvocation,
    commandHeadsByUniqueCommand: Object.fromEntries(
      Object.entries(commandHeadsByUniqueCommand).sort(([left], [right]) => left.localeCompare(right)),
    ),
    literalCommandHeadsByUniqueCommand: Object.fromEntries(
      Object.entries(commandHeadsByUniqueCommand).sort(([left], [right]) => left.localeCompare(right)),
    ),
    literalCommandHeadsByInvocation: Object.fromEntries(
      Object.entries(commandHeadsByInvocation).sort(([left], [right]) => left.localeCompare(right)),
    ),
    effectiveCommandHeadsByUniqueCommand: Object.fromEntries(
      Object.entries(effectiveCommandHeadsByUniqueCommand).sort(([left], [right]) => left.localeCompare(right)),
    ),
    effectiveCommandHeadsByInvocation: Object.fromEntries(
      Object.entries(effectiveCommandHeadsByInvocation).sort(([left], [right]) => left.localeCompare(right)),
    ),
    delegatedHeadsByUniqueCommand: Object.fromEntries(
      Object.entries(delegatedHeadsByUniqueCommand).sort(([left], [right]) => left.localeCompare(right)),
    ),
    delegatedHeadsByInvocation: Object.fromEntries(
      Object.entries(delegatedHeadsByInvocation).sort(([left], [right]) => left.localeCompare(right)),
    ),
    rtkUniqueCommands,
    rtkInvocations,
    rtkPercentage: entries.size ? (rtkInvocations / [...entries.values()].reduce((sum, item) => sum + item.occurrences, 0)) * 100 : 0,
    delegatedHeadsRecovered,
    rtkInvocationsWithUnknownDelegatedTarget,
    bashExpressible,
  };
}

function summarizeProviderMetadata(provider) {
  const values = (key) => [
    ...new Set(provider.invocationMetadata.map((metadata) => metadata[key]).filter((value) => value != null)),
  ];
  return {
    source: provider.name,
    models: values("model"),
    taskIds: values("taskId"),
    trajectoryIds: values("trajectoryId"),
    runStatuses: values("runStatus"),
  };
}

async function inspectRtkLedger(file) {
  let info;
  try {
    info = await stat(file);
  } catch {
    throw new Error(`RTK history database does not exist: ${file}`);
  }
  if (!info || !info.isFile()) throw new Error(`RTK history input is not a file: ${file}`);
  const db = new Database(file, { readonly: true });
  try {
    const row = db.query("select count(*) as count from commands").get();
    return { rows: Number(row?.count ?? 0), importedAsProvider: false };
  } finally {
    db.close();
  }
}

async function readCapabilityRegistries(files) {
  const names = new Set();
  for (const file of files) {
    let info;
    try {
      info = await stat(file);
    } catch {
      throw new Error(`capability registry does not exist: ${file}`);
    }
    if (!info.isFile()) throw new Error(`capability registry is not a file: ${file}`);
    let parsed;
    try {
      parsed = JSON.parse(await readFile(file, "utf8"));
    } catch (error) {
      throw new Error(`invalid capability registry ${file}: ${error.message}`);
    }
    for (const name of Object.keys(parsed?.commands ?? {})) names.add(name.toLowerCase());
  }
  return { names, files: files.length };
}

function combineResultStats(providers) {
  const combined = emptyResultStats(true);
  for (const provider of providers) {
    if (!provider.resultStats?.supported) continue;
    combined.sessions += provider.resultStats.sessions ?? 0;
    mergeResultStats(combined, provider.resultStats);
  }
  return combined;
}

async function mine(options) {
  // Provider contract: collect() returns a named source with privacy-safe
  // unique-shape entries plus command-free invocation metadata. Adding a future
  // provider should only require another descriptor here; analysis remains
  // shared below.
  const configuredProviders = [
    { name: "codedweller", collect: collectCodeDwellerProvider },
    ...(options.swebench.length
      ? [{ name: "swebench", collect: () => collectSwebenchProvider(options.swebench) }]
      : []),
    ...(options.claudeCode.length
      ? [{ name: "claude-code", collect: () => collectClaudeCodeProvider(options.claudeCode) }]
      : []),
    ...(options.codex.length
      ? [{ name: "codex", collect: () => collectCodexProvider(options.codex) }]
      : []),
    ...(options.antigravity.length
      ? [{ name: "antigravity", collect: () => collectAntigravityProvider(options.antigravity) }]
      : []),
  ];
  const providers = [];
  for (const configured of configuredProviders) {
    const provider = await configured.collect();
    assert.equal(provider.name, configured.name);
    providers.push(provider);
  }

  for (const provider of providers) {
    provider.mined = analyzeEntries(provider.entries, provider.rootStats);
    provider.metadata = summarizeProviderMetadata(provider);
  }

  const combinedEntries = mergeProviderEntries(providers);
  const combined = analyzeEntries(combinedEntries, providers[0].rootStats);
  return {
    combined,
    providers,
    combinedResultStats: combineResultStats(providers),
    historicalProviderEnabled: Boolean(options.claudeCode.length || options.codex.length || options.antigravity.length),
    rtkLedger: options.rtkHistory ? await inspectRtkLedger(options.rtkHistory) : null,
    capabilityRegistry: options.capabilities.length ? await readCapabilityRegistries(options.capabilities) : { names: new Set(), files: 0 },
    flintCheck: options.flintCheck,
  };
}

// --- Inert fixture bank ------------------------------------------------------
// Curated, tempdir-safe bash cases per construct family. The miner SELECTS from
// this bank weighted to the observed histogram (with a per-family floor), so the
// executed corpus is shaped by real usage without ever running a mined command.
const FIXTURE_BANK = {
  quoting: [
    { id: "quote-plain", command: "echo hello" },
    { id: "quote-single-space", command: "printf '%s\\n' 'a b'" },
    { id: "quote-operator-literal", command: "printf '%s\\n' 'a|b;c'" },
    { id: "quote-escaped-double", command: "printf '%s\\n' \"a\\\"b\"" },
    { id: "quote-mixed-adjacent", command: "printf '%s\\n' 'a'\"b\"'c'" },
    { id: "quote-empty-string", command: "printf '[%s]\\n' ''" },
    { id: "quote-dollar-in-single", command: "printf '%s\\n' '$X'" },
  ],
  expansion: [
    { id: "expansion-unquoted-split", command: "X='a b'; printf '<%s>\\n' $X" },
    { id: "expansion-quoted-nosplit", command: "X='a b'; printf '<%s>\\n' \"$X\"" },
    { id: "parameter-default", command: "echo ${MISSING:-fallback}" },
    { id: "parameter-alt", command: "X=set; echo ${X:+present}" },
    { id: "parameter-length", command: "X=abcd; echo ${#X}" },
    { id: "glob-unquoted", command: "touch alpha.txt beta.rs; printf '%s\\n' *.txt" },
    { id: "glob-question", command: "touch a1 a2 b1; printf '%s\\n' a?" },
    { id: "glob-no-match-literal", command: "printf '%s\\n' zzz*.none" },
  ],
  pipeline: [
    { id: "pipeline-grep", command: "printf '%s\\n' alpha beta | grep beta" },
    { id: "pipeline-two-stage", command: "printf '%s\\n' c b a | sort | head -n 1" },
    { id: "pipeline-wc", command: "printf 'a\\nb\\nc\\n' | wc -l" },
    { id: "and-or-recover", command: "false || echo recovered" },
    { id: "and-or-success", command: "true && echo ok" },
    { id: "and-or-chain", command: "true && echo one && echo two" },
    { id: "semicolon-sequence", command: "echo first; echo second" },
    { id: "pipeline-grep-count", command: "printf 'x\\ny\\nx\\n' | grep -c x" },
  ],
  redirection: [
    { id: "redirection-write-read", command: "printf '%s\\n' redirection > result.txt; cat result.txt" },
    { id: "redirection-stdin", command: "printf '%s\\n' input > input.txt; cat < input.txt" },
    { id: "redirection-append", command: "printf a > append.txt; printf b >> append.txt; cat append.txt" },
    { id: "redirection-stderr-file", command: "printf 'kept\\n' 2> errors.txt; cat errors.txt" },
    { id: "redirection-stderr-merge", command: "printf 'merged\\n' 2>&1" },
    { id: "redirection-discard-stderr", command: "printf 'kept\\n' 2>/dev/null" },
  ],
  substitution: [
    { id: "command-substitution", command: "echo $(printf nested)" },
    { id: "command-substitution-backtick", command: "echo `printf back`" },
    { id: "arithmetic-substitution", command: "X=7; echo $((X+5))" },
    { id: "arithmetic-precedence", command: "echo $((2 + 3 * 4))" },
    { id: "command-sub-in-arg", command: "touch $(printf gen).txt; printf '%s\\n' gen.txt" },
  ],
  textProcessing: [
    { id: "sed-substitute", command: "printf 'one one\\n' | sed 's/one/two/'" },
    { id: "sed-substitute-global", command: "printf 'one one\\n' | sed 's/one/two/g'" },
    { id: "sed-print-line", command: "printf 'a\\nb\\nc\\n' | sed -n '2p'" },
    { id: "sed-delete-line", command: "printf 'a\\nb\\nc\\n' | sed '2d'" },
    { id: "awk-field", command: "printf 'a b\\nc d\\n' | awk '{print $2}'" },
    { id: "awk-separator", command: "printf 'a:b\\nc:d\\n' | awk -F: '{print $2}'" },
    { id: "grep-insensitive", command: "printf 'Alpha\\nbeta\\n' | grep -i alpha" },
    { id: "grep-invert", command: "printf 'keep\\ndrop\\n' | grep -v drop" },
    { id: "grep-numbered", command: "printf 'x\\ny\\n' | grep -n y" },
  ],
  // WS-B: the coreutils closure lands with oracle cases. `alwaysAll` because
  // these assert coverage of brand-new builtins, not frequency weighting.
  coreutils: [
    { id: "seq-basic", command: "seq 3" },
    { id: "seq-range", command: "seq 2 5" },
    { id: "cut-fields", command: "printf 'a,b,c\\n' | cut -d, -f2" },
    { id: "cut-chars", command: "printf 'abcdef\\n' | cut -c2-4" },
    { id: "tr-translate", command: "printf 'abc\\n' | tr 'a-c' 'x-z'" },
    { id: "tr-delete", command: "printf 'banana\\n' | tr -d 'a'" },
    { id: "tee-through", command: "printf 'copy\\n' | tee out.txt; cat out.txt" },
    { id: "xargs-batch", command: "printf '1 2 3' | xargs -n 1 echo" },
    { id: "xargs-replace", command: "printf 'a\\nb\\n' | xargs -I {} echo item {}" },
    { id: "find-name", command: "mkdir -p sub; touch sub/keep.txt sub/skip.rs; find . -name '*.txt'" },
    { id: "find-type-dir", command: "mkdir -p d1; touch f1; find . -maxdepth 1 -type d | sort" },
    {
      id: "diff-unified",
      command:
        "printf 'a\\nb\\n' > f1; printf 'a\\nc\\n' > f2; diff -u --label f1 --label f2 f1 f2",
    },
    { id: "nl-number", command: "printf 'x\\ny\\n' | nl" },
    // rev is absent from Git Bash; it is covered by the Rust executor tests.
    { id: "paste-two", command: "printf '1\\n2\\n' > c1; printf 'a\\nb\\n' > c2; paste c1 c2" },
    { id: "comm-both", command: "printf 'a\\nb\\n' > s1; printf 'b\\nc\\n' > s2; comm s1 s2" },
    { id: "head-bytes", command: "printf 'hello' | head -c 3" },
    { id: "sleep-zero", command: "sleep 0" },
  ],
  // WS-B Tier 2: archives and integrity, each system using its own tar/gzip.
  archive: [
    {
      id: "tar-roundtrip",
      command:
        "mkdir pack; printf hello > pack/a.txt; tar -czf out.tgz pack; rm -r pack; tar -xzf out.tgz; cat pack/a.txt",
    },
    {
      id: "tar-list",
      command: "mkdir pack; touch pack/a.txt; tar -cf out.tar pack; tar -tf out.tar",
    },
    // sha256sum/md5sum print binary-mode `*file` markers under Git Bash on
    // Windows; hashing is asserted by the Rust executor tests instead.
  ],
  // WS-E: spec'd divergence class — bash is not the referee; the embedded
  // expectation is the versioned Flint contract (unquoted drive-prefix words
  // keep literal backslashes).
  windowsPaths: [
    {
      id: "winpath-echo-unquoted",
      command: "echo C:\\workspace\\one\\two.html",
      divergence: "windows-paths",
      expect: { stdout: "C:\\workspace\\one\\two.html\n", exitCode: 0 },
    },
    {
      id: "winpath-printf-unquoted",
      command: "printf '%s\\n' C:\\workspace\\data\\file.txt",
      divergence: "windows-paths",
      expect: { stdout: "C:\\workspace\\data\\file.txt\n", exitCode: 0 },
    },
  ],
  // Implemented builtins that frequency-weighted selection never reached. Every
  // case is bash-arbitrated and tempdir-confined. Absolute paths are reduced to
  // a basename so the two temp roots compare equal.
  builtinCoverage: [
    { id: "colon-noop", command: ": && echo ok" },
    { id: "pwd-basename", command: "mkdir -p work; cd work; basename \"$(pwd)\"" },
    { id: "cd-nested", command: "mkdir -p a/b; cd a/b; basename \"$(pwd)\"" },
    { id: "export-then-unset", command: "export X=1; echo \"$X\"; unset X; echo \"[${X:-gone}]\"" },
    { id: "ls-sorted", command: "touch b.txt a.txt; ls" },
    { id: "cp-copies-content", command: "printf 'x\\n' > a; cp a b; cat b" },
    { id: "mv-renames-and-removes", command: "printf 'x\\n' > a; mv a b; cat b; [ -e a ] || echo gone" },
    { id: "tail-last-two", command: "printf '1\\n2\\n3\\n' | tail -n 2" },
    { id: "uniq-adjacent", command: "printf 'a\\na\\nb\\n' | uniq" },
    { id: "test-file-exists", command: "touch f; test -f f && echo yes" },
    { id: "bracket-string-equal", command: "[ abc = abc ] && echo eq" },
    { id: "basename-path", command: "basename /one/two/three.txt" },
    { id: "basename-strip-suffix", command: "basename /one/two/three.txt .txt" },
    { id: "dirname-path", command: "dirname /one/two/three.txt" },
    { id: "env-wrapper", command: "env FOO=bar printf '%s\\n' ok" },
    { id: "realpath-basename", command: "mkdir -p r; basename \"$(realpath r)\"" },
    { id: "timeout-completes", command: "timeout 5 echo ok" },
    // `exit` is why this coverage family exists: it was never implemented, so it
    // reached operators as a request to resolve a nonexistent binary from PATH.
    { id: "exit-stops-script", command: "echo a; exit 0; echo b" },
    { id: "exit-status", command: "exit 3" },
    { id: "exit-after-or", command: "false || exit 7" },
    { id: "exit-truncates-to-low-byte", command: "exit 300" },
    { id: "exit-halts-remaining-chain", command: "false || exit 1 && echo unreachable" },
  ],
  // Known-answer digests. The hash is a property of the algorithm, but the
  // separator is not portable: GNU coreutils writes two spaces in text mode
  // while Git Bash on Windows writes " *" for binary mode. bash therefore
  // cannot arbitrate the line, so the contract embeds the GNU text-mode form
  // and pins the digest at the same time — a stronger check than comparing
  // against whichever local tool happens to answer.
  digests: [
    {
      id: "sha256sum-known-answer",
      command: "printf 'abc' | sha256sum",
      divergence: "digest-separator",
      expect: {
        stdout: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad  -\n",
        exitCode: 0,
      },
    },
    {
      id: "md5sum-known-answer",
      command: "printf 'abc' | md5sum",
      divergence: "digest-separator",
      expect: { stdout: "900150983cd24fb0d6963f7d28e17f72  -\n", exitCode: 0 },
    },
  ],
  // Windows verbs Flint aliases onto POSIX builtins. bash cannot arbitrate
  // these — `ren`, `del`, `md` and `findstr` do not exist there — so each case
  // is a divergence contract whose expectation comes from the POSIX command it
  // aliases, not from observing Flint.
  dosAliases: [
    {
      id: "dos-copy-content",
      command: "printf 'x\\n' > a; copy a b; cat b",
      divergence: "dos-verb-alias",
      expect: { stdout: "x\n", exitCode: 0 },
    },
    {
      id: "dos-move-content",
      command: "printf 'x\\n' > a; move a b; cat b",
      divergence: "dos-verb-alias",
      expect: { stdout: "x\n", exitCode: 0 },
    },
    {
      id: "dos-ren-content",
      command: "printf 'x\\n' > a; ren a b; cat b",
      divergence: "dos-verb-alias",
      expect: { stdout: "x\n", exitCode: 0 },
    },
    {
      id: "dos-rename-content",
      command: "printf 'x\\n' > a; rename a b; cat b",
      divergence: "dos-verb-alias",
      expect: { stdout: "x\n", exitCode: 0 },
    },
    {
      id: "dos-del-removes",
      command: "printf 'x\\n' > a; del a; [ -e a ] || printf '%s\\n' gone",
      divergence: "dos-verb-alias",
      expect: { stdout: "gone\n", exitCode: 0 },
    },
    {
      id: "dos-erase-removes",
      command: "printf 'x\\n' > a; erase a; [ -e a ] || printf '%s\\n' gone",
      divergence: "dos-verb-alias",
      expect: { stdout: "gone\n", exitCode: 0 },
    },
    {
      id: "dos-md-creates",
      command: "md sub; cd sub; basename \"$(pwd)\"",
      divergence: "dos-verb-alias",
      expect: { stdout: "sub\n", exitCode: 0 },
    },
    {
      id: "dos-dir-lists",
      command: "touch a.txt b.txt; dir",
      divergence: "dos-verb-alias",
      expect: { stdout: "a.txt\nb.txt\n", exitCode: 0 },
    },
    {
      id: "dos-findstr-matches",
      command: "printf 'hay\\nneedle\\n' > f; findstr needle f",
      divergence: "dos-verb-alias",
      expect: { stdout: "needle\n", exitCode: 0 },
    },
  ],
};

// Families included in full regardless of observed weight: new-builtin
// coverage and divergence contracts are gates, not frequency samples.
const ALWAYS_ALL_FAMILIES = new Set([
  "coreutils",
  "archive",
  "windowsPaths",
  // Coverage families are never frequency-weighted. Selecting them by observed
  // frequency is what left 43 of 69 builtins ungraded: a builtin that is
  // implemented but unpopular was never compared against bash at all, so `mv`
  // could stop honouring a flag and no fixture would notice. What decides
  // whether a builtin is graded is that it exists, not how often it is used.
  "builtinCoverage",
  "dosAliases",
  "digests",
]);

// Families in the bank that are bash-expressible construct scores. The oracle's
// per-construct floors key off these names.
const SCORED_FAMILIES = Object.keys(FIXTURE_BANK);

// Map the mined histogram (which uses finer family names) onto the scored
// bank families so weighting reflects real observed frequency.
function bankWeight(histogram, family) {
  switch (family) {
    case "quoting":
      return histogram.quoting ?? 0;
    case "expansion":
      return (histogram.variableExpansion ?? 0) + (histogram.advancedParameterPattern ?? 0) + (histogram.glob ?? 0);
    case "pipeline":
      return (histogram.pipeline ?? 0) + (histogram.andOr ?? 0) + (histogram.semicolon ?? 0);
    case "redirection":
      return histogram.redirection ?? 0;
    case "substitution":
      return (histogram.commandSubstitution ?? 0) + (histogram.arithmetic ?? 0);
    case "textProcessing":
      return histogram.textProcessing ?? 0;
    default:
      return 0;
  }
}

function selectCases(histogram) {
  const FLOOR = 3; // every family gets at least this many, even if rarely observed
  const cases = [];
  for (const family of SCORED_FAMILIES) {
    const bank = FIXTURE_BANK[family];
    const weight = bankWeight(histogram, family);
    // Proportional-ish: floor + one extra case per (weight/2), capped at bank
    // size. Coverage/divergence families always ship whole.
    const target = ALWAYS_ALL_FAMILIES.has(family)
      ? bank.length
      : Math.min(bank.length, Math.max(FLOOR, FLOOR + Math.floor(weight / 2)));
    for (const fixture of bank.slice(0, target)) {
      if (fixture.divergence) {
        // Divergence contracts score only their own family.
        cases.push({
          id: fixture.id,
          families: [family],
          command: fixture.command,
          divergence: fixture.divergence,
          expect: fixture.expect,
        });
        continue;
      }
      // Attach every scored family this fixture legitimately belongs to.
      const { families } = classify(fixture.command);
      const scored = SCORED_FAMILIES.filter((f) => f === family || mapsToScored(families, f));
      cases.push({ id: fixture.id, families: scored.length ? scored : [family], command: fixture.command });
    }
  }
  // Dedup by id (a fixture may match multiple families).
  const byId = new Map();
  for (const c of cases) {
    if (byId.has(c.id)) {
      const existing = byId.get(c.id);
      existing.families = [...new Set([...existing.families, ...c.families])];
    } else {
      byId.set(c.id, c);
    }
  }
  return [...byId.values()];
}

function mapsToScored(fineFamilies, scored) {
  const map = {
    quoting: ["quoting"],
    expansion: ["variableExpansion", "advancedParameterPattern", "glob"],
    pipeline: ["pipeline", "andOr", "semicolon"],
    redirection: ["redirection"],
    substitution: ["commandSubstitution", "arithmetic"],
    textProcessing: ["textProcessing"],
  };
  return fineFamilies.some((f) => map[scored]?.includes(f));
}

function fmt(mined, historicalProviderEnabled = false) {
  const lines = [];
  lines.push(
    historicalProviderEnabled ? "Flint corpus mining — combined providers" : "Flint corpus mining — both data roots",
  );
  for (const r of mined.rootStats) {
    lines.push(`  ${r.label.padEnd(9)} ${r.logs} logs, ${r.invocations} run_command invocations`);
  }
  lines.push(`  total invocations: ${mined.totalInvocations}`);
  lines.push(`  unique commands:   ${mined.uniqueCommands}`);
  lines.push(`  bash-expressible (no PowerShell/DOS): ${mined.bashExpressible}`);
  lines.push(`  PowerShell-specific:                  ${mined.powershellSpecific}`);
  lines.push(`  DOS/CMD-specific:                     ${mined.dosSpecific}`);
  const dosVerbs = Object.entries(mined.dosVerbsByUniqueCommand).sort((a, b) => b[1] - a[1]);
  if (dosVerbs.length) {
    lines.push("  DOS verbs (unique / invocation-weighted):");
    for (const [verb, count] of dosVerbs) {
      const served = DOS_ALIASED_VERBS.includes(verb) ? "aliased" : "unsupported";
      lines.push(
        `    ${verb.padEnd(12)} ${String(count).padStart(3)} / ${mined.dosVerbsByInvocation[verb] ?? 0}  (${served})`,
      );
    }
  }
  lines.push("  construct histogram (unique / invocation-weighted):");
  for (const [family, count] of Object.entries(mined.uniqueHistogram).sort((a, b) => b[1] - a[1])) {
    lines.push(`    ${family.padEnd(24)} ${String(count).padStart(3)} / ${mined.invocationHistogram[family] ?? 0}`);
  }
  lines.push("  non-PowerShell candidate constructs (unique / invocation-weighted):");
  for (const [family, count] of Object.entries(mined.candidateUniqueHistogram).sort((a, b) => b[1] - a[1])) {
    lines.push(
      `    ${family.padEnd(24)} ${String(count).padStart(3)} / ${mined.candidateInvocationHistogram[family] ?? 0}`,
    );
  }
  lines.push("  observed forms (unique / invocation-weighted):");
  for (const form of Object.keys(OBSERVED_FORM_MATCHERS)) {
    lines.push(
      `    ${form.padEnd(24)} ${String(mined.observedFormsByUniqueCommand[form] ?? 0).padStart(3)} / ${mined.observedFormsByInvocation[form] ?? 0}` +
        `  (candidate ${mined.candidateFormsByUniqueCommand[form] ?? 0} / ${mined.candidateFormsByInvocation[form] ?? 0})`,
    );
  }
  lines.push("  text utility mentions (unique / invocation-weighted):");
  for (const utility of Object.keys(UTILITY_MATCHERS)) {
    lines.push(
      `    ${utility.padEnd(24)} ${String(mined.utilityMentionsByUniqueCommand[utility] ?? 0).padStart(3)} / ${mined.utilityMentionsByInvocation[utility] ?? 0}` +
        `  (candidate ${mined.candidateUtilityMentionsByUniqueCommand[utility] ?? 0} / ${mined.candidateUtilityMentionsByInvocation[utility] ?? 0})`,
    );
  }
  return lines.join("\n");
}

function formatHeadMap(map) {
  return Object.entries(map ?? {})
    .map(([head, count]) => `${head}:${count}`)
    .join(", ");
}

function fmtProviderMeasurement(lines, provider) {
  const stats = provider.resultStats ?? emptyResultStats(false);
  const mined = provider.mined;
  const input = provider.inputSummary ?? {};
  lines.push(`    sessions: ${stats.supported ? stats.sessions : "n/a"}`);
  lines.push(`    command invocations: ${mined.totalInvocations}`);
  lines.push(`    joined results: ${stats.supported ? stats.joinedResults : "n/a"}`);
  lines.push(`    commands with exact exit codes: ${stats.supported ? stats.exactExitCodes : "n/a"}`);
  lines.push(`    commands without joined result: ${stats.supported ? stats.unmatchedResults : "n/a"}`);
  lines.push(`    RTK-headed invocations: ${mined.rtkInvocations} (${mined.rtkPercentage.toFixed(2)}%)`);
  lines.push(`    RTK invocations with unknown delegated target: ${mined.rtkInvocationsWithUnknownDelegatedTarget}`);
  lines.push(`    delegated heads recovered: ${mined.delegatedHeadsRecovered}`);
  lines.push(
    `    delegated heads (unique / invocation-weighted): ${formatHeadMap(mined.delegatedHeadsByUniqueCommand)} / ${formatHeadMap(mined.delegatedHeadsByInvocation)}`,
  );
  lines.push(
    `    literal command heads (${Object.keys(mined.literalCommandHeadsByUniqueCommand).length}, unique): ${formatHeadMap(mined.literalCommandHeadsByUniqueCommand)}`,
  );
  lines.push(
    `    effective command heads (${Object.keys(mined.effectiveCommandHeadsByUniqueCommand).length}, unique): ${formatHeadMap(mined.effectiveCommandHeadsByUniqueCommand)}`,
  );
  if (stats.supported) {
    lines.push(`    result statuses: ${JSON.stringify(stats.resultStatusByInvocation)}`);
    lines.push(`    orphan result records: ${stats.orphanResultRecords}`);
  }
  if (provider.name === "claude-code") {
    lines.push(
      `    source files: ${input.files}; execution tool uses seen/skipped: ${input.executionToolUsesSeen}/${input.executionToolUsesSkipped}; malformed JSONL lines: ${input.malformedJsonLines}`,
    );
  } else if (provider.name === "codex") {
    lines.push(
      `    source files: ${input.files}; relevant calls seen/skipped: ${input.relevantFunctionCallsSeen}/${input.relevantFunctionCallsSkipped}; compacted records skipped: ${input.compactedRecordsSkipped}; replacement-history records skipped: ${input.replacementHistoryRecordsSkipped}; malformed JSONL lines: ${input.malformedJsonLines}`,
    );
  } else if (provider.name === "antigravity") {
    lines.push(
      `    transcript files: ${input.transcripts}; run_command seen/skipped: ${input.runCommandCallsSeen}/${input.runCommandCallsSkipped}; policy: ${input.transcriptPolicy}; malformed JSONL lines: ${input.malformedJsonLines}`,
    );
  }
}

function fmtProviderCohorts(providers, combined, enhanced = false, combinedResultStats = null, rtkLedger = null) {
  const lines = ["", "provider cohorts:"];
  for (const provider of providers) {
    const mined = provider.mined;
    lines.push(`  ${provider.name}: ${mined.totalInvocations} invocations, ${mined.uniqueCommands} unique command shapes`);
    if (provider.name === "swebench") {
      lines.push(
        `    trajectories: ${provider.inputSummary.trajectories}; matched tool results: ${provider.inputSummary.matchedResults}/${provider.inputSummary.actions}; with returncode: ${provider.inputSummary.resultsWithReturncode}`,
      );
    }
    lines.push("    constructs (unique / invocation-weighted):");
    for (const [family, count] of Object.entries(mined.uniqueHistogram).sort((a, b) => b[1] - a[1])) {
      lines.push(`      ${family.padEnd(24)} ${String(count).padStart(3)} / ${mined.invocationHistogram[family] ?? 0}`);
    }
    const heads = Object.entries(mined.commandHeadsByUniqueCommand);
    lines.push(`    command heads (${heads.length}): ${heads.map(([head, count]) => `${head}:${count}`).join(", ")}`);
    if (provider.metadata.models.length) lines.push(`    models: ${provider.metadata.models.join(", ")}`);
    if (provider.metadata.runStatuses.length) lines.push(`    run statuses: ${provider.metadata.runStatuses.join(", ")}`);
    if (provider.metadata.trajectoryIds.length) lines.push(`    trajectory ids (hashed): ${provider.metadata.trajectoryIds.join(", ")}`);
    if (provider.metadata.taskIds.length) lines.push(`    task ids (hashed): ${provider.metadata.taskIds.length}`);
    if (enhanced) fmtProviderMeasurement(lines, provider);
  }
  const combinedHeads = Object.entries(combined.commandHeadsByUniqueCommand);
  lines.push(
    `  combined command heads (${combinedHeads.length}): ${combinedHeads.map(([head, count]) => `${head}:${count}`).join(", ")}`,
  );
  if (enhanced) {
    const stats = combinedResultStats ?? emptyResultStats(true);
    lines.push("  combined corpus:");
    lines.push(`    command invocations: ${combined.totalInvocations}`);
    lines.push(`    unique sanitized shapes: ${combined.uniqueCommands}`);
    lines.push(`    joined results: ${stats.joinedResults}`);
    lines.push(`    commands with exact exit codes: ${stats.exactExitCodes}`);
    lines.push(
      `    literal command heads (${Object.keys(combined.literalCommandHeadsByUniqueCommand).length}, unique): ${formatHeadMap(combined.literalCommandHeadsByUniqueCommand)}`,
    );
    lines.push(
      `    effective command heads (${Object.keys(combined.effectiveCommandHeadsByUniqueCommand).length}, unique): ${formatHeadMap(combined.effectiveCommandHeadsByUniqueCommand)}`,
    );
    lines.push(`    RTK-headed invocations: ${combined.rtkInvocations} (${combined.rtkPercentage.toFixed(2)}%)`);
    lines.push(`    delegated heads recovered: ${combined.delegatedHeadsRecovered}`);
    lines.push(`    RTK invocations with unknown delegated target: ${combined.rtkInvocationsWithUnknownDelegatedTarget}`);
    if (rtkLedger) {
      lines.push(`    RTK ledger rows observed for validation: ${rtkLedger.rows} (not imported as invocations)`);
    }
  }
  return lines.join("\n");
}

function providerCorpusView(provider, enhanced = false) {
  const view = {
    invocations: provider.mined.totalInvocations,
    uniqueCommandShapes: provider.mined.uniqueCommands,
    constructsByUniqueCommand: provider.mined.uniqueHistogram,
    constructsByInvocation: provider.mined.invocationHistogram,
    commandHeadsByUniqueCommand: provider.mined.commandHeadsByUniqueCommand,
    metadata: provider.metadata,
    inputSummary: provider.inputSummary,
  };
  if (enhanced) {
    const stats = provider.resultStats ?? emptyResultStats(false);
    view.results = {
      supported: stats.supported,
      sessions: stats.sessions,
      joinedResults: stats.joinedResults,
      unmatchedResults: stats.unmatchedResults,
      exactExitCodes: stats.exactExitCodes,
      resultErrors: stats.resultErrors,
      orphanResultRecords: stats.orphanResultRecords,
      resultStatusByInvocation: stats.resultStatusByInvocation,
    };
    view.rtk = {
      headedInvocations: provider.mined.rtkInvocations,
      percentage: provider.mined.rtkPercentage,
      delegatedHeadsRecovered: provider.mined.delegatedHeadsRecovered,
      invocationsWithUnknownDelegatedTarget: provider.mined.rtkInvocationsWithUnknownDelegatedTarget,
      delegatedHeadsByUniqueCommand: provider.mined.delegatedHeadsByUniqueCommand,
      delegatedHeadsByInvocation: provider.mined.delegatedHeadsByInvocation,
    };
    view.literalCommandHeadsByUniqueCommand = provider.mined.literalCommandHeadsByUniqueCommand;
    view.literalCommandHeadsByInvocation = provider.mined.literalCommandHeadsByInvocation;
    view.effectiveCommandHeadsByUniqueCommand = provider.mined.effectiveCommandHeadsByUniqueCommand;
    view.effectiveCommandHeadsByInvocation = provider.mined.effectiveCommandHeadsByInvocation;
  }
  return view;
}

function demandSafeHead(head) {
  if (!head) return "unknown";
  if (head === "rtk" || RTK_NATIVE_UTILITIES.has(head) || SAFE_RAW_PROVIDER_HEADS.has(head)) return head;
  return `private-head-${sha256Id(head)}`;
}

function demandHeadPair(observed) {
  const command = observed.headCommand ?? observed.analysisCommand;
  const literalRaw = normalizedExecutableHead(command);
  const rtk = parseRtkCommand(command);
  const effectiveRaw = rtk.outerHead === "rtk" && rtk.delegatedHead ? rtk.delegatedHead : literalRaw;
  return {
    literalRaw,
    effectiveRaw,
    literalHead: demandSafeHead(literalRaw),
    effectiveHead: demandSafeHead(effectiveRaw),
    rtk,
  };
}

function demandRow(literalHead, effectiveHead) {
  return {
    literalHead,
    effectiveHead,
    invocations: 0,
    uniqueShapes: 0,
    providers: {},
  };
}

function addDemandProvider(row, providerName, invocations, uniqueShapes) {
  row.invocations += invocations;
  row.uniqueShapes += uniqueShapes;
  const provider = (row.providers[providerName] ??= { invocations: 0, uniqueShapes: 0 });
  provider.invocations += invocations;
  provider.uniqueShapes += uniqueShapes;
}

function buildDemandHeadFrequency(providers) {
  const combinedEntries = mergeProviderEntries(providers);
  const rows = new Map();
  for (const observed of combinedEntries.values()) {
    const pair = demandHeadPair(observed);
    const key = `${pair.literalHead}\u0000${pair.effectiveHead}`;
    const row = rows.get(key) ?? demandRow(pair.literalHead, pair.effectiveHead);
    addDemandProvider(row, "combined", observed.occurrences, 1);
    rows.set(key, row);
  }
  for (const provider of providers) {
    for (const observed of provider.entries.values()) {
      const pair = demandHeadPair(observed);
      const key = `${pair.literalHead}\u0000${pair.effectiveHead}`;
      const row = rows.get(key) ?? demandRow(pair.literalHead, pair.effectiveHead);
      const providerStats = (row.providers[provider.name] ??= { invocations: 0, uniqueShapes: 0 });
      providerStats.invocations += observed.occurrences;
      providerStats.uniqueShapes += 1;
      rows.set(key, row);
    }
  }
  return [...rows.values()].sort((left, right) => right.invocations - left.invocations || left.effectiveHead.localeCompare(right.effectiveHead));
}

function classifyEffectiveHeads(rows, externalCapabilities) {
  const classified = new Map();
  for (const row of rows) {
    const category = classifyDemandCapability(row.effectiveHead, row.literalHead, externalCapabilities);
    const current = classified.get(row.effectiveHead) ?? {
      effectiveHead: row.effectiveHead,
      category,
      invocations: 0,
      uniqueShapes: 0,
      providers: {},
    };
    current.invocations += row.invocations;
    current.uniqueShapes += row.uniqueShapes;
    for (const [provider, stats] of Object.entries(row.providers)) {
      const target = (current.providers[provider] ??= { invocations: 0, uniqueShapes: 0 });
      target.invocations += stats.invocations;
      target.uniqueShapes += stats.uniqueShapes;
    }
    classified.set(row.effectiveHead, current);
  }
  return [...classified.values()].sort((left, right) => right.invocations - left.invocations || left.effectiveHead.localeCompare(right.effectiveHead));
}

function hasProcessSubstitution(command) {
  let quote = null;
  let escaped = false;
  for (let index = 0; index < command.length; index += 1) {
    const ch = command[index];
    if (escaped) {
      escaped = false;
      continue;
    }
    if (ch === "\\" && quote !== "'") {
      escaped = true;
      continue;
    }
    if (quote) {
      if (ch === quote) quote = null;
      continue;
    }
    if (ch === "'" || ch === '"') {
      quote = ch;
      continue;
    }
    if ((ch === "<" || ch === ">") && command[index + 1] === "(") return true;
  }
  return false;
}

function demandFamilies(command) {
  const families = new Set(classify(command).families);
  if (hasProcessSubstitution(command)) families.add("processSubstitution");
  return [...families];
}

async function readFalseSuccessAuditCoverage() {
  const auditPath = path.join(REPO_ROOT, "crates", "flint-testkit", "tests", "false_success_audit.rs");
  const fixturePath = path.join(FIXTURES_DIR, "cases-v1.json");
  const source = await readFile(auditPath, "utf8");
  const cases = JSON.parse(await readFile(fixturePath, "utf8"));
  const caseById = new Map(cases.map((item) => [item.id, item]));
  const layerBlock = source.match(/fn false_success_layer[\s\S]*?fn false_success_severity/)?.[0] ?? "";
  const ids = [...layerBlock.matchAll(/"([a-z0-9][a-z0-9-]+)"/g)]
    .map((match) => match[1])
    .filter((id) => caseById.has(id));
  const signatures = ids.map((id) => {
    const item = caseById.get(id);
    return {
      id,
      command: item.command,
      heads: new Set(allExecutableHeads(item.command)),
      families: new Set(demandFamilies(item.command)),
    };
  });
  if (source.includes('"swebench-process-substitution-control"')) {
    signatures.push({
      id: "swebench-process-substitution-control",
      command: "diff <(printf a) <(printf b)",
      heads: new Set(["diff"]),
      families: new Set(["processSubstitution", "redirection"]),
    });
  }
  return { ids, signatures };
}

function auditCoverageForCommand(command, coverage) {
  const heads = new Set(allExecutableHeads(command));
  const families = new Set(demandFamilies(command));
  return coverage.signatures.find((signature) => {
    const sharedHead = [...heads].some((head) => signature.heads.has(head));
    const sharedFamily = [...families].some((family) => signature.families.has(family));
    return sharedHead && sharedFamily;
  })?.id ?? null;
}

function falseSuccessRiskSignals(command) {
  const families = new Set(demandFamilies(command));
  const heads = new Set(allExecutableHeads(command));
  const signals = [];
  const semanticBuiltins = [
    "grep", "find", "wc", "sort", "uniq", "head", "tail", "diff", "xargs", "test", "ls", "cp", "mv", "rm",
    "mkdir", "tar", "zip", "unzip", "fetch", "du", "sha256sum",
  ];
  if (families.has("processSubstitution")) signals.push("processSubstitution");
  if (families.has("advancedParameterPattern")) signals.push("advancedParameterPattern");
  if (families.has("arithmetic")) signals.push("arithmetic");
  if (families.has("backtickSubstitution")) signals.push("backtickSubstitution");
  if (heads.has("awk")) signals.push("awk-semantic-surface");
  if (heads.has("wc") && families.has("pipeline")) signals.push("pipeline-wc");
  if (heads.has("find") && /(?:^|\s)-(?:name|type|maxdepth)(?:\s|$)/.test(command)) signals.push("find-option-semantics");
  if (heads.has("ls") && (families.has("pipeline") || families.has("semicolon"))) signals.push("ls-output-semantics");
  if (families.has("commandSubstitution") && (heads.has("cd") || heads.has("realpath"))) signals.push("command-substitution-cwd");
  for (const head of semanticBuiltins) {
    if (
      heads.has(head) &&
      (families.size > 0 || /(?:^|\s)-{1,2}[A-Za-z]/.test(command))
    ) {
      signals.push(`${head}-semantic-surface`);
    }
  }
  return signals;
}

function providerShapeDistribution(providers, safeShape) {
  const distribution = {};
  for (const provider of providers) {
    const observed = provider.entries.get(safeShape);
    if (!observed) continue;
    distribution[provider.name] = { invocations: observed.occurrences, uniqueShapes: 1 };
  }
  return distribution;
}

function buildFalseSuccessCandidates(providers, coverage, options = {}) {
  const combinedEntries = mergeProviderEntries(providers);
  const totalInvocations = [...combinedEntries.values()].reduce((sum, observed) => sum + observed.occurrences, 0);
  const threshold = options.threshold ?? Math.max(5, Math.floor(totalInvocations / 10000));
  const limit = options.limit ?? 50;
  const candidates = [];
  let acceptedRiskShapes = 0;
  let coveredRiskShapes = 0;
  for (const [safeShape, observed] of combinedEntries) {
    const command = observed.analysisCommand;
    const signals = falseSuccessRiskSignals(command);
    if (!signals.length) continue;
    const checkAccepted = segmentWordLists(command) !== null && allExecutableHeads(command).length > 0;
    if (!checkAccepted) continue;
    acceptedRiskShapes += 1;
    const coveredBy = auditCoverageForCommand(command, coverage);
    if (coveredBy) {
      coveredRiskShapes += 1;
      continue;
    }
    if (observed.occurrences < threshold) continue;
    const pair = demandHeadPair(observed);
    candidates.push({
      shapeId: sha256Id(safeShape),
      literalHead: pair.literalHead,
      effectiveHead: pair.effectiveHead,
      invocations: observed.occurrences,
      uniqueShapes: 1,
      providers: providerShapeDistribution(providers, safeShape),
      constructs: demandFamilies(command),
      riskSignals: signals,
      checkAcceptance: "likely-accepted-by-flint-check",
      auditCoverage: "not-represented-in-false_success_audit.rs",
      _safeShape: safeShape,
    });
  }
  candidates.sort((left, right) => right.invocations - left.invocations || left.effectiveHead.localeCompare(right.effectiveHead));
  return {
    threshold,
    acceptedRiskShapes,
    coveredRiskShapes,
    checkBasis: "static-shape-proxy",
    candidates: candidates.slice(0, limit),
  };
}

async function verifyFalseSuccessCandidatesWithFlint(result, falseSuccess) {
  if (!result.flintCheck) return falseSuccess;
  let info;
  try {
    info = await stat(result.flintCheck);
  } catch {
    throw new Error(`--flint-check executable does not exist: ${result.flintCheck}`);
  }
  if (!info.isFile()) throw new Error(`--flint-check is not a file: ${result.flintCheck}`);
  const accepted = [];
  let rejectedByCheck = 0;
  for (const candidate of falseSuccess.candidates) {
    const process = Bun.spawnSync([result.flintCheck, "--json", "check", candidate._safeShape], {
      stdout: "pipe",
      stderr: "pipe",
    });
    if (process.exitCode === 0) {
      candidate.checkAcceptance = "accepted-by-flint-check";
      accepted.push(candidate);
    } else {
      candidate.checkAcceptance = "rejected-by-flint-check";
      rejectedByCheck += 1;
    }
    delete candidate._safeShape;
  }
  return {
    ...falseSuccess,
    checkBasis: "flint check over sanitized candidate shapes",
    checkedCandidates: falseSuccess.candidates.length,
    rejectedByCheck,
    candidates: accepted,
  };
}

function summarizeRtkDemand(rows, providers, combined, rtkLedger) {
  const rtkRows = rows.filter((row) => row.literalHead === "rtk");
  const literalInvocations = rtkRows.reduce((sum, row) => sum + row.invocations, 0);
  const delegatedInvocations = rtkRows
    .filter((row) => row.effectiveHead !== "rtk")
    .reduce((sum, row) => sum + row.invocations, 0);
  const unknownInvocations = literalInvocations - delegatedInvocations;
  const providerInvocationTotal = providers.reduce((sum, provider) => sum + provider.mined.totalInvocations, 0);
  return {
    literalInvocations,
    delegatedInvocations,
    unknownInvocations,
    delta: delegatedInvocations - literalInvocations,
    noDoubleCounting: providerInvocationTotal === combined.totalInvocations,
    providerInvocationTotal,
    combinedInvocationTotal: combined.totalInvocations,
    ledgerRows: rtkLedger?.rows ?? null,
    ledgerImportedAsInvocations: false,
    deltas: rtkRows.map((row) => ({
      literalHead: row.literalHead,
      effectiveHead: row.effectiveHead,
      invocations: row.invocations,
      uniqueShapes: row.uniqueShapes,
      providers: row.providers,
    })),
  };
}

function capabilityHandling(category) {
  switch (category) {
    case "Flint builtin":
      return "native path exists; option/semantic subset still needs demand audit";
    case "existing external capability":
      return "capability resolver path; keep external";
    case "unsupported/missing capability":
      return "no current grant observed; keep external until explicitly provisioned";
    case "RTK-native utility":
      return "RTK wrapper/native utility; delegated view is analytical only";
    default:
      return "do not infer or implement from demand alone";
  }
}

function capabilityGapCategory(demand) {
  const head = demand.effectiveHead;
  const shellCompatibility = new Set(["bash", "sh", "powershell", "pwsh", "cmd", "cmd.exe", ...DOS_LEADING_VERBS]);
  const universalTooling = new Set(["git", "cargo", "rustc", "rustfmt", "node", "npm", "npx", "bun", "bunx", "python", "python3", "pytest", "rg", "curl", "wget"]);
  const ecosystemTooling = new Set(["cargo", "rustc", "rustfmt", "node", "npm", "npx", "bun", "bunx", "python", "python3", "pytest"]);
  if (shellCompatibility.has(head)) return "shell compatibility helper";
  if (universalTooling.has(head) || demand.providerBreadth >= 4) return "universal tooling";
  if (ecosystemTooling.has(head) || demand.providerBreadth >= 2) return "ecosystem tooling";
  return "project-specific";
}

function unknownDemandCategory(demand) {
  if (demand.effectiveHead === "unknown") return "generated commands";
  if (demand.examples.some((example) => /<(?:path|LOCAL_PATH)>|\.ps1|\.cmd|\.bat|\.sh\b/i.test(example))) return "project scripts";
  if (demand.providerBreadth === 1) return "user aliases / environment-specific tools";
  return "generated or environment-specific tools";
}

function safeDemandExample(value) {
  const sanitized = sanitizeCommandShape(value).replace(/\r?\n/g, "<newline>");
  return sanitized.length <= 180 ? sanitized : `${sanitized.slice(0, 177)}...`;
}

function formatAllProviderDistribution(stats) {
  return CORPUS_PROVIDER_NAMES
    .map((name) => {
      const value = stats[name] ?? { invocations: 0, uniqueShapes: 0 };
      return `${name}:${value.invocations}/${value.uniqueShapes}`;
    })
    .join(", ");
}

function formatLiteralHeadMappings(literalHeads) {
  return Object.entries(literalHeads)
    .sort((left, right) => right[1] - left[1] || left[0].localeCompare(right[0]))
    .map(([head, count]) => `${head}:${count}`)
    .join(", ");
}

function formatConstructComplexity(constructs) {
  return Object.entries(constructs)
    .sort((left, right) => right[1].invocations - left[1].invocations || left[0].localeCompare(right[0]))
    .slice(0, 6)
    .map(([family, stats]) => `${family}:${stats.invocations}/${stats.uniqueShapes}`)
    .join(", ");
}

function buildCapabilityDemandRanking(result, headRows, classifiedHeads) {
  const byEffectiveHead = new Map();
  for (const row of classifiedHeads) {
    byEffectiveHead.set(row.effectiveHead, {
      ...row,
      literalHeads: {},
      rtkDelegatedCount: 0,
      constructs: {},
      examples: [],
    });
  }
  for (const row of headRows) {
    const demand = byEffectiveHead.get(row.effectiveHead);
    if (!demand) continue;
    demand.literalHeads[row.literalHead] = (demand.literalHeads[row.literalHead] ?? 0) + row.invocations;
    if (row.literalHead === "rtk" && row.effectiveHead !== "rtk") demand.rtkDelegatedCount += row.invocations;
  }
  const combinedEntries = mergeProviderEntries(result.providers);
  for (const observed of combinedEntries.values()) {
    const pair = demandHeadPair(observed);
    const demand = byEffectiveHead.get(pair.effectiveHead);
    if (!demand) continue;
    for (const family of demandFamilies(observed.analysisCommand)) {
      const stats = (demand.constructs[family] ??= { invocations: 0, uniqueShapes: 0 });
      stats.invocations += observed.occurrences;
      stats.uniqueShapes += 1;
    }
    if (demand.examples.length < 3) demand.examples.push(safeDemandExample(observed.headCommand ?? observed.analysisCommand));
  }
  const demands = [...byEffectiveHead.values()].map((demand) => {
    demand.providerBreadth = CORPUS_PROVIDER_NAMES.filter((name) => (demand.providers[name]?.invocations ?? 0) > 0).length;
    demand.currentHandling = capabilityHandling(demand.category);
    if (demand.category === "unsupported/missing capability") demand.gapCategory = capabilityGapCategory(demand);
    if (demand.category === "unknown/private executable") demand.unknownCategory = unknownDemandCategory(demand);
    return demand;
  });
  const rank = (left, right) => right.invocations - left.invocations || right.providerBreadth - left.providerBreadth || right.uniqueShapes - left.uniqueShapes || left.effectiveHead.localeCompare(right.effectiveHead);
  demands.sort(rank);
  return {
    all: demands,
    builtin: demands.filter((demand) => demand.category === "Flint builtin"),
    external: demands.filter((demand) => ["existing external capability", "unsupported/missing capability"].includes(demand.category)),
    unknown: demands.filter((demand) => demand.category === "unknown/private executable"),
    missing: demands.filter((demand) => demand.category === "unsupported/missing capability"),
  };
}

function fmtCapabilityDemandRows(lines, rows, options = {}) {
  const includeExamples = options.includeExamples ?? false;
  lines.push("  effective-head\tliteral-heads\tinvocations\tprovider-breadth\tunique-shapes\trtk-delegated\tclassification\tconstruct-complexity\tcurrent-handling");
  for (const demand of rows) {
    lines.push(
      `  ${demand.effectiveHead}\t${formatLiteralHeadMappings(demand.literalHeads)}\t${demand.invocations}\t${demand.providerBreadth}\t${demand.uniqueShapes}\t${demand.rtkDelegatedCount}\t${demand.category}\t${formatConstructComplexity(demand.constructs)}\t${demand.currentHandling}`,
    );
    lines.push(`    providers: ${formatAllProviderDistribution(demand.providers)}`);
    if (includeExamples) {
      lines.push(`    examples (${demand.gapCategory ?? demand.unknownCategory ?? "sanitized"}): ${demand.examples.join(" | ")}`);
    }
  }
}

function formatDemandProviders(providers) {
  return Object.entries(providers ?? {})
    .filter(([name]) => name !== "combined")
    .sort(([left], [right]) => left.localeCompare(right))
    .map(([name, stats]) => `${name}:${stats.invocations}/${stats.uniqueShapes}`)
    .join(", ");
}

function appendDemandHistogram(lines, label, mined) {
  lines.push(`  ${label} construct demand (unique / invocation-weighted):`);
  for (const [family, count] of Object.entries(mined.uniqueHistogram).sort((left, right) => right[1] - left[1])) {
    lines.push(`    ${family.padEnd(28)} ${String(count).padStart(5)} / ${mined.invocationHistogram[family] ?? 0}`);
  }
}

function fmtCapabilityDemandReport(result, analysis) {
  const lines = ["", "Flint capability demand ranking (report-only; no corpus artifacts written)"];
  lines.push(
    `capability registry: ${analysis.capabilityRegistry.files ? `${analysis.capabilityRegistry.files} supplied` : "none supplied"}; ranking order: invocations, provider breadth, unique shapes`,
  );
  lines.push("", "==================================================", "A. BUILTIN PRESSURE", "==================================================");
  lines.push("Commands already on Flint's native path; pressure is demand evidence, not an implementation decision.");
  fmtCapabilityDemandRows(lines, analysis.ranking.builtin);

  lines.push("", "==================================================", "B. EXTERNAL CAPABILITY PRESSURE", "==================================================");
  lines.push("These heads should generally remain external capabilities rather than become Flint builtins.");
  fmtCapabilityDemandRows(lines, analysis.ranking.external);

  lines.push("", "==================================================", "C. UNKNOWN / PRIVATE COMMANDS", "==================================================");
  lines.push("Top unknown/private heads; do not recommend implementation from demand alone.");
  fmtCapabilityDemandRows(lines, analysis.ranking.unknown.slice(0, 50), { includeExamples: true });

  lines.push("", "==================================================", "D. MISSING COMMAND GAP ANALYSIS", "==================================================");
  lines.push("Unsupported/missing heads with sanitized examples and a heuristic gap category.");
  fmtCapabilityDemandRows(lines, analysis.ranking.missing, { includeExamples: true });

  lines.push("", "==================================================", "E. FALSE SUCCESS TARGETS", "==================================================");
  lines.push("Ranked candidates are check-accepted sanitized shapes and are not semantic fixes.");
  lines.push(
    `threshold: ${analysis.falseSuccess.threshold}; risky accepted shapes: ${analysis.falseSuccess.acceptedRiskShapes}; audit-covered shapes: ${analysis.falseSuccess.coveredRiskShapes}; checked/rejected: ${analysis.falseSuccess.checkedCandidates ?? 0}/${analysis.falseSuccess.rejectedByCheck ?? 0}; reported: ${analysis.falseSuccess.candidates.length}`,
  );
  lines.push("  rank\tshape-id\teffective-head\tcheck-status\tinvocations\tproviders\tconstructs\trisk-signals");
  analysis.falseSuccess.candidates.forEach((candidate, index) => {
    lines.push(
      `  ${index + 1}\t${candidate.shapeId}\t${candidate.effectiveHead}\t${candidate.checkAcceptance}\t${candidate.invocations}\t${formatDemandProviders(candidate.providers)}\t${candidate.constructs.join(",")}\t${candidate.riskSignals.join(",")}`,
    );
  });

  lines.push("", "==================================================", "RTK LITERAL / EFFECTIVE VIEWS", "==================================================");
  lines.push(
    `RTK-headed commands: ${analysis.rtk.literalInvocations}; recovered delegated commands: ${analysis.rtk.delegatedInvocations}; unknown delegation: ${analysis.rtk.unknownInvocations}; delta: ${analysis.rtk.delta}`,
  );
  lines.push(
    `invocation total: ${analysis.rtk.combinedInvocationTotal}; provider sum: ${analysis.rtk.providerInvocationTotal}; no double counting: ${analysis.rtk.noDoubleCounting}; ledger rows: ${analysis.rtk.ledgerRows ?? "not supplied"}; ledger imported: ${analysis.rtk.ledgerImportedAsInvocations}`,
  );
  lines.push("  literal-head\teffective-head\tinvocations\tunique-shapes\tproviders");
  analysis.rtk.deltas.forEach((delta) => {
    lines.push(`  ${delta.literalHead}\t${delta.effectiveHead}\t${delta.invocations}\t${delta.uniqueShapes}\t${formatDemandProviders(delta.providers)}`);
  });
  lines.push("", "Decision lens: builtin pressure is the only native implementation queue; external pressure stays behind capabilities; unknown/private demand is ignored; missing gaps require explicit capability review; false-success targets require Bash differential audit before freezing.");
  return lines.join("\n");
}


function fmtDemandReport(result, analysis) {
  const lines = ["", "Flint demand analysis (report-only; no corpus artifacts written)"];
  lines.push(
    `capability registry: ${analysis.capabilityRegistry.files ? `${analysis.capabilityRegistry.files} supplied` : "none supplied"}; public non-builtins are classified unsupported/missing unless explicitly granted`,
  );
  const categoryCounts = {};
  for (const row of analysis.classifiedHeads) categoryCounts[row.category] = (categoryCounts[row.category] ?? 0) + 1;
  lines.push(`capability category counts: ${JSON.stringify(categoryCounts)}`);
  lines.push("", "effective command-head frequency (invocations / unique shapes; provider invocations / unique shapes):");
  lines.push("  literal-head\teffective-head\tcapability\tinvocations\tunique-shapes\tproviders");
  for (const row of analysis.headRows) {
    lines.push(
      `  ${row.literalHead}\t${row.effectiveHead}\t${row.category}\t${row.invocations}\t${row.uniqueShapes}\t${formatDemandProviders(row.providers)}`,
    );
  }
  lines.push("", "capability classification by effective head (invocations / unique shapes):");
  lines.push("  effective-head\tcapability\tinvocations\tunique-shapes\tproviders");
  for (const row of analysis.classifiedHeads) {
    lines.push(
      `  ${row.effectiveHead}\t${row.category}\t${row.invocations}\t${row.uniqueShapes}\t${formatDemandProviders(row.providers)}`,
    );
  }
  appendDemandHistogram(lines, "combined", result.combined);
  for (const provider of result.providers) appendDemandHistogram(lines, provider.name, provider.mined);

  lines.push(
    "",
    `false-success candidate inventory (high-frequency, ${analysis.falseSuccess.checkBasis}, not currently represented in false_success_audit.rs):`,
  );
  lines.push(
    `  threshold: ${analysis.falseSuccess.threshold} invocations; accepted risky shapes: ${analysis.falseSuccess.acceptedRiskShapes}; already-covered risky shapes: ${analysis.falseSuccess.coveredRiskShapes}; checked/rejected: ${analysis.falseSuccess.checkedCandidates ?? 0}/${analysis.falseSuccess.rejectedByCheck ?? 0}; reported candidates: ${analysis.falseSuccess.candidates.length}`,
  );
  lines.push("  shape-id\tliteral-head\teffective-head\tcheck-status\tinvocations\tconstructs\trisk-signals\tproviders");
  for (const candidate of analysis.falseSuccess.candidates) {
    lines.push(
      `  ${candidate.shapeId}\t${candidate.literalHead}\t${candidate.effectiveHead}\t${candidate.checkAcceptance}\t${candidate.invocations}\t${candidate.constructs.join(",")}\t${candidate.riskSignals.join(",")}\t${formatDemandProviders(candidate.providers)}`,
    );
  }

  lines.push("", "RTK literal/effective analysis:");
  lines.push(
    `  literal rtk-headed invocations: ${analysis.rtk.literalInvocations}; effective delegated invocations: ${analysis.rtk.delegatedInvocations}; unknown delegated target: ${analysis.rtk.unknownInvocations}; delta: ${analysis.rtk.delta}`,
  );
  lines.push(
    `  combined invocation total: ${analysis.rtk.combinedInvocationTotal}; provider invocation sum: ${analysis.rtk.providerInvocationTotal}; no double counting: ${analysis.rtk.noDoubleCounting}; RTK ledger rows observed: ${analysis.rtk.ledgerRows ?? "not supplied"}; ledger imported as invocations: ${analysis.rtk.ledgerImportedAsInvocations}`,
  );
  lines.push("  literal-head\teffective-head\tinvocations\tunique-shapes\tproviders");
  for (const delta of analysis.rtk.deltas) {
    lines.push(
      `  ${delta.literalHead}\t${delta.effectiveHead}\t${delta.invocations}\t${delta.uniqueShapes}\t${formatDemandProviders(delta.providers)}`,
    );
  }
  lines.push("", "false-success acceptance basis: report-only static shape check; no historical command or output was replayed.");
  return lines.join("\n");
}

async function buildDemandAnalysis(result, falseSuccessOptions = {}) {
  const capabilityRegistry = result.capabilityRegistry ?? { names: new Set(), files: 0 };
  const rows = buildDemandHeadFrequency(result.providers);
  const classifiedHeads = classifyEffectiveHeads(rows, capabilityRegistry.names);
  const categories = new Map(classifiedHeads.map((row) => [row.effectiveHead, row.category]));
  for (const row of rows) row.category = categories.get(row.effectiveHead);
  const coverage = await readFalseSuccessAuditCoverage();
  const falseSuccess = await verifyFalseSuccessCandidatesWithFlint(
    result,
    buildFalseSuccessCandidates(result.providers, coverage, falseSuccessOptions),
  );
  return {
    headRows: rows,
    classifiedHeads,
    capabilityRegistry: { files: capabilityRegistry.files, names: [...capabilityRegistry.names].sort() },
    falseSuccess,
    rtk: summarizeRtkDemand(rows, result.providers, result.combined, result.rtkLedger),
    falseSuccessAuditIds: coverage.ids,
  };
}

async function selfTest() {
  assert.deepEqual(parseArgs(["bun", "script", "--report"]), {
    write: false,
    selfTest: false,
    swebench: [],
    claudeCode: [],
    codex: [],
    antigravity: [],
    rtkHistory: null,
    demandReport: false,
    capabilityDemandReport: false,
    capabilities: [],
    flintCheck: null,
  });
  assert.equal(parseArgs(["bun", "script", "--write", "--swebench", "sample.traj.json"]).write, true);
  assert.throws(() => parseArgs(["bun", "script", "--swebench"]), /requires an input root or file/);
  assert.equal(parseArgs(["bun", "script", "--claude-code", "logs"]).claudeCode.length, 1);
  assert.equal(parseArgs(["bun", "script", "--codex", "logs", "--antigravity", "brain"]).antigravity.length, 1);
  assert.equal(parseArgs(["bun", "script", "--rtk-history", "history.db"]).rtkHistory.endsWith("history.db"), true);
  assert.equal(parseArgs(["bun", "script", "--demand-report"]).demandReport, true);
  assert.equal(parseArgs(["bun", "script", "--capability-demand-report"]).capabilityDemandReport, true);
  assert.equal(parseArgs(["bun", "script", "--flint-check", "flint-cli.exe"]).flintCheck.endsWith("flint-cli.exe"), true);
  assert.throws(
    () => parseArgs(["bun", "script", "--demand-report", "--write"]),
    /report-only demand modes cannot be combined/,
  );

  assert.deepEqual(classify("printf '%s\\n' 'a|b;c'").families, ["quoting"]);
  assert(!classify("printf '%s\\n' '*.txt'").families.includes("glob"));
  assert(classify("printf '%s\\n' *.txt").families.includes("glob"));
  assert(classify("echo ${X%.txt}").families.includes("advancedParameterPattern"));
  assert(!classify("printf '%s\\n' '`literal`'").families.includes("backtickSubstitution"));
  assert(classify("echo `printf nested`").families.includes("backtickSubstitution"));
  assert(classify("Get-ChildItem | Select-Object Name").powershellSpecific);

  // Command-head inventory is quote-aware, unwraps only safe wrappers, and
  // never retains arguments or filesystem paths.
  assert.equal(normalizedExecutableHead("printf '%s\\n' hello"), "printf");
  assert.equal(normalizedExecutableHead("FOO=bar bun test"), "bun");
  assert.equal(normalizedExecutableHead("env FOO=bar timeout 5s bun test"), "bun");
  assert.equal(normalizedExecutableHead("printf hello | rg hello"), "printf");
  assert.equal(normalizedExecutableHead('"C:\\\\workspace\\\\Tool.EXE" --secret value'), "tool");
  assert.equal(normalizedExecutableHead("Get-ChildItem | Select-Object Name"), "get-childitem");
  assert.equal(normalizedExecutableHead("$env:LIBCLANG_PATH=foo"), null);
  assert.equal(normalizedExecutableHead(""), null);
  assert.equal(normalizedExecutableHead("echo 'unterminated"), null);

  // Full-line head census. `normalizedExecutableHead` still answers "what led
  // this command"; `allExecutableHeads` answers "what did this command run",
  // which is the question the corpus is actually asked.
  assert.deepEqual(allExecutableHeads("printf hello | rg hello"), ["printf", "rg"]);
  assert.deepEqual(allExecutableHeads("npm run build || exit 1"), ["npm", "exit"]);
  assert.deepEqual(allExecutableHeads("cd src && cargo test; echo done"), ["cd", "cargo", "echo"]);
  // Deduped within a command: one command reached for grep, not two.
  assert.deepEqual(allExecutableHeads("grep a f | grep b"), ["grep"]);
  // Wrapper unwrapping and basename normalization apply per segment, not just
  // to the first one.
  assert.deepEqual(allExecutableHeads("echo x | env FOO=bar timeout 5s bun test"), ["echo", "bun"]);
  // Non-executable segments drop out without taking the rest of the line down.
  assert.deepEqual(allExecutableHeads("git log | $env:FOO | wc -l"), ["git", "wc"]);
  // A truncated preview still yields nothing rather than a guess.
  assert.deepEqual(allExecutableHeads("echo 'unterminated"), []);
  assert.deepEqual(allExecutableHeads(""), []);
  // `&` in a redirection is not a list separator. Splitting here reported 63
  // commands named "1" on the first honest run of this census.
  assert.deepEqual(allExecutableHeads("cargo test 2>&1 | rg fail"), ["cargo", "rg"]);
  assert.deepEqual(allExecutableHeads("node build.js >&2"), ["node"]);
  // A real background/list `&` still separates.
  assert.deepEqual(allExecutableHeads("bun dev & sleep 2"), ["bun", "sleep"]);
  assert.deepEqual(allExecutableHeads("cargo build && cargo test"), ["cargo"]);
  // Bare numbers are descriptors or exit codes, never commands.
  assert.deepEqual(allExecutableHeads("npm run build || exit 1"), ["npm", "exit"]);
  // Shell keywords lead segments without being programs.
  assert.deepEqual(allExecutableHeads("for f in *.rs; do rg TODO $f; done"), ["rg"]);
  assert.equal(normalizedExecutableHead("done"), null);

  // DOS-verb detection: leading verb of any top-level segment, and DOS-led
  // commands must not count as bash candidates.
  assert.equal(classify('move "a" "b"').dosVerb, "move");
  assert.equal(classify("dir C:\\workspace\\x").dosVerb, "dir");
  assert.equal(classify("cd /d C:\\workspace\\x && ren a.txt b.txt").dosVerb, "ren");
  assert.equal(classify("echo hello").dosVerb, null);
  assert.equal(classify("git commit -m 'move stuff'").dosVerb, null); // 'move' not leading
  assert(DOS_ALIASED_VERBS.includes("move"));
  assert(DOS_ALIASED_VERBS.includes("findstr")); // aliased to grep
  assert(!DOS_UNSUPPORTED_VERBS.includes("findstr"));
  assert(!DOS_LEADING_VERBS.has("type")); // reserved for bash `type`

  // RTK is one literal invocation with an optional analytical delegated view.
  assert.deepEqual(parseRtkCommand("rtk cargo test"), {
    outerHead: "rtk",
    delegatedHead: "cargo",
    modifier: null,
  });
  assert.equal(parseRtkCommand("rtk proxy cargo test").delegatedHead, "cargo");
  assert.equal(parseRtkCommand("rtk err \"cargo test\"").delegatedHead, "cargo");
  assert.equal(parseRtkCommand('rtk "cargo test --no-run"').delegatedHead, "cargo");
  assert.equal(parseRtkCommand("rtk gain").delegatedHead, null);
  assert.equal(parseRtkCommand("rtk test").delegatedHead, null);
  assert.equal(parseRtkCommand("rtk proxy").delegatedHead, null);
  const rtkEntries = new Map();
  for (const command of [
    "rtk cargo test",
    "rtk proxy cargo test",
    "rtk err \"cargo test\"",
    'rtk "cargo test --no-run"',
    "rtk gain",
    "rtk test",
    "rtk proxy",
  ]) addObservedCommand(rtkEntries, command, command);
  const rtkMined = analyzeEntries(rtkEntries);
  assert.equal(rtkMined.totalInvocations, 7);
  assert.equal(rtkMined.rtkInvocations, 7);
  assert.equal(rtkMined.delegatedHeadsRecovered, 4);
  assert.equal(rtkMined.rtkInvocationsWithUnknownDelegatedTarget, 3);
  assert.deepEqual(allExecutableHeads("rtk proxy cargo test"), ["rtk"]);
  assert.deepEqual(effectiveExecutableHeads("rtk proxy cargo test"), ["cargo"]);

  const demandEntriesA = new Map();
  addObservedCommand(demandEntriesA, "rtk proxy cargo test", "rtk proxy cargo test", 2);
  addObservedCommand(demandEntriesA, "echo $((2 + 3 * 4))", "echo $((2 + 3 * 4))", 6);
  const demandEntriesB = new Map();
  addObservedCommand(demandEntriesB, "git status", "git status", 3);
  addObservedCommand(demandEntriesB, "find . -maxdepth 2 -type f", "find . -maxdepth 2 -type f", 6);
  const demandProviders = [
    { name: "fixture-a", entries: demandEntriesA, mined: analyzeEntries(demandEntriesA) },
    { name: "fixture-b", entries: demandEntriesB, mined: analyzeEntries(demandEntriesB) },
  ];
  const demandRows = buildDemandHeadFrequency(demandProviders);
  const delegatedRow = demandRows.find((row) => row.literalHead === "rtk" && row.effectiveHead === "cargo");
  assert.equal(delegatedRow.invocations, 2);
  assert.equal(delegatedRow.uniqueShapes, 1);
  assert.equal(delegatedRow.providers["fixture-a"].invocations, 2);
  assert.equal(classifyDemandCapability("echo", "echo", new Set()), "Flint builtin");
  assert.equal(classifyDemandCapability("git", "git", new Set()), "unsupported/missing capability");
  assert.equal(classifyDemandCapability("git", "git", new Set(["git"])), "existing external capability");
  assert.equal(classifyDemandCapability("rtk", "rtk", new Set()), "RTK-native utility");
  assert.equal(hasProcessSubstitution("diff <(printf a) <(printf b)"), true);
  const falseSuccessCoverage = await readFalseSuccessAuditCoverage();
  assert(falseSuccessCoverage.ids.includes("pipeline-wc"));
  const falseSuccessCandidates = buildFalseSuccessCandidates(demandProviders, falseSuccessCoverage);
  assert(falseSuccessCandidates.candidates.some((candidate) => candidate.effectiveHead === "find"));
  assert(falseSuccessCandidates.candidates.every((candidate) => !candidate.shapeId.includes("find .")));
  const demandCombined = analyzeEntries(mergeProviderEntries(demandProviders));
  const rtkDemand = summarizeRtkDemand(demandRows, demandProviders, demandCombined, null);
  assert.equal(rtkDemand.noDoubleCounting, true);
  assert.equal(rtkDemand.literalInvocations, 2);
  assert.equal(rtkDemand.delegatedInvocations, 2);
  const demandReport = fmtDemandReport(
    { providers: demandProviders, combined: demandCombined, rtkLedger: null },
    {
      headRows: demandRows.map((row) => ({ ...row, category: "test" })),
      classifiedHeads: classifyEffectiveHeads(demandRows, new Set()),
      capabilityRegistry: { files: 0, names: [] },
      falseSuccess: falseSuccessCandidates,
      rtk: rtkDemand,
    },
  );
  assert(demandReport.includes("Flint demand analysis (report-only"));
  assert(!demandReport.includes("find . -maxdepth"));
  const capabilityRanking = buildCapabilityDemandRanking(
    { providers: demandProviders },
    demandRows,
    classifyEffectiveHeads(demandRows, new Set()),
  );
  const capabilityReport = fmtCapabilityDemandReport(
    { providers: demandProviders, combined: demandCombined, rtkLedger: null },
    {
      capabilityRegistry: { files: 0, names: [] },
      ranking: capabilityRanking,
      falseSuccess: falseSuccessCandidates,
      rtk: rtkDemand,
    },
  );
  assert(capabilityReport.includes("A. BUILTIN PRESSURE"));
  assert(capabilityReport.includes("D. MISSING COMMAND GAP ANALYSIS"));
  assert(!capabilityReport.includes("find . -maxdepth"));

  // findstr slash-flags are mined so the flag-shim decision has evidence.
  const findstrFlags = {};
  mineFlagUsage('findstr /I /S "foo" *.c', findstrFlags);
  assert.equal(findstrFlags.findstr["/I"], 1);
  assert.equal(findstrFlags.findstr["/S"], 1);

  const cases = selectCases({
    quoting: 10,
    variableExpansion: 10,
    pipeline: 10,
    redirection: 10,
    commandSubstitution: 10,
    textProcessing: 10,
  });
  assert.equal(new Set(cases.map((item) => item.id)).size, cases.length);
  assert(cases.some((item) => item.id === "command-substitution-backtick"));
  assert(cases.some((item) => item.id === "sed-substitute"));
  assert(cases.every((item) => !item.command.includes("sh -c")));
  assert(cases.every((item) => !OBSERVED_FORM_MATCHERS.advancedParameterPattern(item.command)));

  // Heavyweight closure: coverage families always ship whole, divergence
  // contracts carry their embedded expectation, and flag mining sees flags.
  assert.equal(
    cases.filter((item) => item.families.includes("coreutils")).length >= FIXTURE_BANK.coreutils.length,
    true,
  );
  const divergent = cases.filter((item) => item.divergence === "windows-paths");
  assert.equal(divergent.length, FIXTURE_BANK.windowsPaths.length);
  assert(divergent.every((item) => typeof item.expect?.stdout === "string"));
  const flagUsage = {};
  mineFlagUsage("curl -s -o out.html http://127.0.0.1:8000/x | xargs -n 1 echo", flagUsage);
  assert.equal(flagUsage.curl["-s"], 1);
  assert.equal(flagUsage.curl["-o"], 1);
  assert.equal(flagUsage.xargs["-n"], 1);

  // Raw-provider privacy boundary: preserve shell structure, remove data that
  // must never enter generated corpus artifacts.
  const syntheticGithubToken = `ghp_${"x".repeat(24)}`;
  const privateShape = sanitizeCommandShape(
    `cd /home/synthetic-user/private-repo && curl https://internal.example/token?key=abc -H token=${syntheticGithubToken} && cat <<'EOF'\nPRIVATE FILE CONTENT\nEOF`,
  );
  assert(!privateShape.includes("synthetic-user"));
  assert(!privateShape.includes("private-repo"));
  assert(!privateShape.includes("internal.example"));
  assert(!privateShape.includes(syntheticGithubToken));
  assert(!privateShape.includes("PRIVATE FILE CONTENT"));
  assert(privateShape.includes("<LOCAL_PATH>"));
  assert(privateShape.includes("<PRIVATE_URL>"));
  assert(privateShape.includes("<TOKEN>"));
  assert(privateShape.includes("<HEREDOC>"));
  assert(privateShape.length <= MAX_PUBLIC_SNIPPET_LENGTH);
  assert.equal(privacySafeRawProviderHead("git"), "git");
  assert.match(privacySafeRawProviderHead("private-repo-build-tool"), /^private-head-[0-9a-f]{16}$/);
  assert(!privacySafeRawProviderHead("private-repo-build-tool").includes("private-repo"));
  const privacyEntries = new Map();
  addObservedCommand(
    privacyEntries,
    "cd /home/synthetic-user/private-repo && ./private-build-tool --token=secret-value",
    safeRawShape("cd /home/synthetic-user/private-repo && ./private-build-tool --token=secret-value"),
    1,
    true,
  );
  const privacyProviderView = providerCorpusView(
    {
      name: "private-fixture",
      mined: analyzeEntries(privacyEntries),
      resultStats: emptyResultStats(true),
      metadata: { models: [], taskIds: [], trajectoryIds: [], runStatuses: [] },
      inputSummary: { roots: 1 },
    },
    true,
  );
  const serializedPrivacyView = JSON.stringify(privacyProviderView);
  assert(!serializedPrivacyView.includes("synthetic-user"));
  assert(!serializedPrivacyView.includes("private-repo"));
  assert(!serializedPrivacyView.includes("secret-value"));
  assert(!serializedPrivacyView.includes("private-build-tool"));

  // Provider adapters: tiny schema fixtures exercise joins and dedupe without
  // becoming semantic replay fixtures or entering the corpus artifacts.
  const selfTestRoot = await mkdtemp(path.join(os.tmpdir(), "flint-mine-corpus-"));
  const writeJsonl = async (file, rows) => {
    await mkdir(path.dirname(file), { recursive: true });
    await writeFile(file, rows.map((row) => JSON.stringify(row)).join("\n") + "\n");
  };
  try {
    const claudeRoot = path.join(selfTestRoot, "claude");
    const claudeFile = path.join(claudeRoot, "project-slug", "claude-session.jsonl");
    await writeJsonl(claudeFile, [
      {
        type: "assistant",
        sessionId: "claude-session",
        timestamp: "2026-01-01T00:00:00Z",
        message: {
          role: "assistant",
          model: "claude-test",
          content: [{ type: "tool_use", name: "Bash", id: "c1", input: { command: "rtk cargo test" } }],
        },
      },
      {
        type: "user",
        sessionId: "claude-session",
        message: {
          role: "user",
          content: [{ type: "tool_result", tool_use_id: "c1", is_error: false, content: "Exit code: 0" }],
        },
      },
      {
        type: "assistant",
        sessionId: "claude-session",
        message: {
          role: "assistant",
          model: "claude-test",
          content: [{ type: "tool_use", name: "Bash", id: "c1", input: { command: "rtk cargo test" } }],
        },
      },
      {
        type: "assistant",
        sessionId: "claude-session",
        message: {
          role: "assistant",
          model: "claude-test",
          content: [{ type: "tool_use", name: "PowerShell", id: "c2", input: { command: "Get-ChildItem" } }],
        },
      },
      {
        type: "user",
        sessionId: "claude-session",
        message: {
          role: "user",
          content: [{ type: "tool_result", tool_use_id: "c2", is_error: true, content: "failed without code" }],
        },
      },
      {
        type: "assistant",
        sessionId: "claude-session",
        message: { role: "assistant", content: [{ type: "tool_use", name: "Read", id: "ignored", input: { command: "cat secret" } }] },
      },
    ]);
    const claude = await collectClaudeCodeProvider([claudeRoot]);
    assert.equal(claude.inputSummary.sessions, 1);
    assert.equal(claude.resultStats.commandInvocations, 2);
    assert.equal(claude.resultStats.joinedResults, 2);
    assert.equal(claude.resultStats.exactExitCodes, 1);
    assert.equal(claude.resultStats.resultErrors, 1);
    assert.equal(claude.resultStats.unmatchedResults, 0);
    assert(claude.invocationMetadata.some((metadata) => metadata.resultStatus === "error" && metadata.exactExitCode === null));
    assert.equal(claude.entries.size, 2);

    const codexRoot = path.join(selfTestRoot, "codex");
    const codexFile = path.join(codexRoot, "rollout-test.jsonl");
    await writeJsonl(codexFile, [
      { type: "session_meta", payload: { thread_id: "codex-thread", model: "codex-test" } },
      {
        type: "response_item",
        payload: {
          type: "function_call",
          name: "shell_command",
          call_id: "x1",
           arguments: JSON.stringify({ command: "rtk proxy cargo test", workdir: path.join(selfTestRoot, "private") }),
        },
      },
      { type: "response_item", payload: { type: "function_call_output", call_id: "x1", output: "Process exited with code 7" } },
      {
        type: "response_item",
        payload: {
          type: "function_call",
          name: "shell_command",
          call_id: "x1",
          arguments: JSON.stringify({ command: "rtk proxy cargo test" }),
        },
      },
      {
        type: "response_item",
        payload: {
          type: "function_call",
          name: "exec_command",
          call_id: "x2",
          arguments: JSON.stringify({ cmd: "echo no exact code" }),
        },
      },
      { type: "compacted", payload: { message: "replacement", replacement_history: [{ type: "function_call", name: "shell_command" }] } },
      { type: "response_item", payload: { type: "function_call_output", call_id: "unrelated", output: "Exit code: 1" } },
    ]);
    const codex = await collectCodexProvider([codexRoot]);
    assert.equal(codex.inputSummary.sessions, 1);
    assert.equal(codex.resultStats.commandInvocations, 2);
    assert.equal(codex.resultStats.joinedResults, 1);
    assert.equal(codex.resultStats.exactExitCodes, 1);
    assert.equal(codex.resultStats.unmatchedResults, 1);
    assert.equal(codex.inputSummary.compactedRecordsSkipped, 1);
    assert(codex.invocationMetadata.some((metadata) => metadata.resultMatched === false && metadata.exactExitCode === null));
    assert.equal(codex.entries.size, 2);

    const antigravityRoot = path.join(selfTestRoot, "antigravity");
    const transcript = path.join(
      antigravityRoot,
      "conversation-session",
      ".system_generated",
      "logs",
      "transcript_full.jsonl",
    );
    await writeJsonl(transcript, [
      {
        type: "PLANNER_RESPONSE",
        step_index: 10,
        status: "DONE",
         tool_calls: [{ name: "run_command", args: { CommandLine: "rtk err cargo test", Cwd: path.join(selfTestRoot, "private") } }],
      },
      { type: "RUN_COMMAND", step_index: 11, status: "DONE", content: "Process exited with code 3" },
      {
        type: "PLANNER_RESPONSE",
        step_index: 20,
        status: "DONE",
         tool_calls: [{ name: "run_command", args: { CommandLine: "echo async", Cwd: path.join(selfTestRoot, "private") } }],
      },
    ]);
    await writeJsonl(path.join(antigravityRoot, "conversation-session", ".system_generated", "logs", "transcript.jsonl"), [
      { type: "PLANNER_RESPONSE", step_index: 1, tool_calls: [{ name: "run_command", args: { CommandLine: "ignored" } }] },
    ]);
    const antigravity = await collectAntigravityProvider([antigravityRoot]);
    assert.equal(antigravity.inputSummary.transcripts, 1);
    assert.equal(antigravity.inputSummary.sessions, 1);
    assert.equal(antigravity.resultStats.commandInvocations, 2);
    assert.equal(antigravity.resultStats.joinedResults, 1);
    assert.equal(antigravity.resultStats.exactExitCodes, 1);
    assert.equal(antigravity.resultStats.unmatchedResults, 1);
    assert.equal(antigravity.entries.size, 2);
    assert(antigravity.invocationMetadata.some((metadata) => metadata.resultMatched === false && metadata.exactExitCode === null));
    assert([...antigravity.entries.values()].some((entry) => entry.analysisCommand === "echo async"));

    const swebenchFile = path.join(selfTestRoot, "sample.traj.json");
    await writeJsonl(swebenchFile, [
      {
        trajectory_format: "mini-swe-agent-1.1",
        info: { exit_status: "Submitted", config: { model: { model_name: "swebench-test" } } },
        messages: [
          { role: "assistant", extra: { actions: [{ command: "printf ok", tool_call_id: "s1" }] } },
          { role: "tool", tool_call_id: "s1", extra: { returncode: 0 } },
        ],
      },
    ]);
    const swebench = await collectSwebenchProvider([swebenchFile]);
    assert.equal(swebench.resultStats.commandInvocations, 1);
    assert.equal(swebench.resultStats.joinedResults, 1);
    assert.equal(swebench.resultStats.exactExitCodes, 1);
  } finally {
    await rm(selfTestRoot, { recursive: true, force: true });
  }

  // mini-SWE-agent's executed-action record is authoritative. A malformed or
  // contradictory tool_calls payload must never override extra.actions[].
  const extracted = extractSwebenchTrajectory(
    {
      trajectory_format: "mini-swe-agent-1.1",
      info: {
        exit_status: "Submitted",
         config: { model: { model_name: "test/model" }, environment: { image: "example.invalid/task" } },
      },
      messages: [
        {
          role: "assistant",
          tool_calls: [{ function: { arguments: '{"command":"rm -rf /wrong","command":"echo duplicate"}' } }],
          extra: { actions: [{ command: "cd src && printf x | grep x", tool_call_id: "call-1" }] },
        },
        { role: "tool", tool_call_id: "call-1", extra: { returncode: 0, raw_output: "x", exception_info: null } },
      ],
    },
    "trajectory-seed",
  );
  assert.equal(extracted.trajectory.actions, 1);
  assert.equal(extracted.trajectory.matchedResults, 1);
  assert.equal(extracted.trajectory.resultsWithReturncode, 1);
  assert.equal([...extracted.entries.values()][0].analysisCommand, "cd src && printf x | grep x");
  assert.deepEqual(allExecutableHeads([...extracted.entries.values()][0].analysisCommand), ["cd", "printf", "grep"]);
  assert.deepEqual(classify([...extracted.entries.values()][0].analysisCommand).families.sort(), ["andOr", "pipeline"]);
}

async function main() {
  const options = parseArgs(process.argv);
  if (options.selfTest) {
    await selfTest();
    console.log("flint-mine-corpus self-test passed");
    return;
  }
  const result = await mine(options);
  if (options.capabilityDemandReport) {
    const demandAnalysis = await buildDemandAnalysis(result, { threshold: 1, limit: 250 });
    demandAnalysis.ranking = buildCapabilityDemandRanking(result, demandAnalysis.headRows, demandAnalysis.classifiedHeads);
    console.log(fmtCapabilityDemandReport(result, demandAnalysis));
    return;
  }
  const mined = result.combined;
  console.log(fmt(mined, result.historicalProviderEnabled));
  if (result.providers.length > 1) {
    console.log(
      fmtProviderCohorts(
        result.providers,
        mined,
        result.historicalProviderEnabled,
        result.combinedResultStats,
        result.rtkLedger,
      ),
    );
  }

  if (options.demandReport) {
    const demandAnalysis = await buildDemandAnalysis(result);
    console.log(fmtDemandReport(result, demandAnalysis));
    return;
  }

  if (!options.write) {
    console.log("\n(report only — pass --write to regenerate corpus-v1.json + cases-v1.json)");
    return;
  }

  const cases = selectCases(mined.candidateInvocationHistogram);
  const familyCounts = {};
  for (const c of cases) for (const f of c.families) familyCounts[f] = (familyCounts[f] ?? 0) + 1;

  const corpus = {
    version: 1,
    frozenAt: new Date().toISOString().slice(0, 10),
    source: {
      dataRootsInspected: mined.rootStats.map((r) => r.label),
      rootStats: mined.rootStats.map(({ label, logs, invocations }) => ({ label, logs, invocations })),
      logsScanned: mined.rootStats.reduce((s, r) => s + r.logs, 0),
      totalRunCommandInvocations: mined.totalInvocations,
      uniqueCommands: mined.uniqueCommands,
      commandsWithoutPowerShellSpecificSignals: mined.bashExpressible,
      commandsWithPowerShellSpecificSignals: mined.powershellSpecific,
      commandsWithDosSpecificSignals: mined.dosSpecific,
      previewField: "targetView.commandPreview",
      dedupeKey: "toolCallId for invocations; commandPreview for unique commands",
      rawCommandsPersisted: false,
      minedBy: "scripts/flint-mine-corpus.mjs",
      notes:
        "Distribution mined from the backend's pre-sanitized commandPreview across BOTH data roots. " +
        "Raw command strings are never persisted or executed. Executed fixtures are inert, " +
        "tempdir-confined bash cases selected from a curated bank and weighted to the observed " +
        "invocation histogram (per-family floor applied). PowerShell signals are classification " +
        "evidence, not a claim that every remaining preview is valid bash.",
    },
    observed: {
      constructsByUniqueCommand: mined.uniqueHistogram,
      constructsByInvocation: mined.invocationHistogram,
      nonPowerShellCandidateConstructsByUniqueCommand: mined.candidateUniqueHistogram,
      nonPowerShellCandidateConstructsByInvocation: mined.candidateInvocationHistogram,
      formsByUniqueCommand: mined.observedFormsByUniqueCommand,
      formsByInvocation: mined.observedFormsByInvocation,
      nonPowerShellCandidateFormsByUniqueCommand: mined.candidateFormsByUniqueCommand,
      nonPowerShellCandidateFormsByInvocation: mined.candidateFormsByInvocation,
      textUtilityMentionsByUniqueCommand: mined.utilityMentionsByUniqueCommand,
      textUtilityMentionsByInvocation: mined.utilityMentionsByInvocation,
      nonPowerShellCandidateTextUtilityMentionsByUniqueCommand:
        mined.candidateUtilityMentionsByUniqueCommand,
      nonPowerShellCandidateTextUtilityMentionsByInvocation:
        mined.candidateUtilityMentionsByInvocation,
      // Heavyweight closure: observed flag usage per new builtin/alias so the
      // supported flag subsets stay evidence-driven.
      flagUsageByUtility: mined.flagUsageByUtility,
      // DOS-verb-led commands, split from the bash histogram (a DOS verb is not
      // bash). Counted so the alias/steer decision stays evidence-driven.
      dosVerbsByUniqueCommand: mined.dosVerbsByUniqueCommand,
      dosVerbsByInvocation: mined.dosVerbsByInvocation,
      commandHeadsByUniqueCommand: mined.commandHeadsByUniqueCommand,
    },
    oracleFixtures: {
      count: cases.length,
      familyCounts,
      provenance:
        "Inert hand-audited rewrites selected from a fixture bank using the observed invocation distribution; no mined preview is executed.",
      scopeDecisions: {
        advancedParameterPattern: {
          observedUniqueCommands: mined.observedFormsByUniqueCommand.advancedParameterPattern ?? 0,
          nonPowerShellCandidateUniqueCommands:
            mined.candidateFormsByUniqueCommand.advancedParameterPattern ?? 0,
          fixtures: 0,
          disposition: "deferred until corpus or feedback-loop evidence demands pattern semantics",
        },
        backtickSubstitution: {
          observedUniqueCommands: mined.observedFormsByUniqueCommand.backtickSubstitution ?? 0,
          nonPowerShellCandidateUniqueCommands:
            mined.candidateFormsByUniqueCommand.backtickSubstitution ?? 0,
          fixtures: cases.filter((item) => item.id === "command-substitution-backtick").length,
          disposition:
            "seeded design-surface case normalized to dollar-parenthesis command substitution by Flint",
        },
        shellDelegationShC: {
          observedUniqueCommands: mined.observedFormsByUniqueCommand.shellDelegationShC ?? 0,
          nonPowerShellCandidateUniqueCommands:
            mined.candidateFormsByUniqueCommand.shellDelegationShC ?? 0,
          fixtures: 0,
          disposition: "excluded because delegating to a host shell bypasses Flint's AST and broker boundary",
        },
        grepCount: {
          observedUniqueCommands: mined.observedFormsByUniqueCommand.grepCount,
          nonPowerShellCandidateUniqueCommands: mined.candidateFormsByUniqueCommand.grepCount,
          fixtures: cases.filter((item) => item.id === "pipeline-grep-count").length,
          disposition: "seeded common-option case supported by Flint's first-party grep subset",
        },
        powerShellSpecificSignals: {
          observedUniqueCommands: mined.powershellSpecific,
          fixtures: 0,
          disposition: "reported as migration demand, not scored as bash-language compatibility",
        },
        dosShellSignals: {
          observedUniqueCommands: mined.dosSpecific,
          byVerb: mined.dosVerbsByUniqueCommand,
          aliasedVerbs: DOS_ALIASED_VERBS,
          permanentlyOutOfScopeVerbs: DOS_PERMANENT_VERBS,
          unbuiltZeroDemandVerbs: DOS_UNBUILT_VERBS,
          fixtures: 0,
          disposition:
            "Aliased to coreutils by Flint (move/ren/rename/copy/del/erase/md/dir → " +
            "mv/cp/rm/mkdir/ls, findstr → grep with an /I,/N shim); see " +
            "docs/specs/flint-dos-verb-aliasing.md. Two tiers remain, neither a user TODO: " +
            "(1) PERMANENT by design — cmd/cmd.exe is shell delegation (denied like sh -c, would " +
            "bypass the AST gate) and cls is a live-screen op with no batch meaning; " +
            "(2) NOT BUILT, currently zero demand — rd/rmdir (→ rm -r) and xcopy/robocopy " +
            "(→ cp -r with a flag shim) are doable but unbuilt. The occurrence counter resurfaces " +
            "tier 2 automatically if usage appears, so it self-tracks rather than sitting on a " +
            "list. A DOS verb is a foreign shell, not deferred bash.",
        },
      },
    },
    compatibilityTarget: {
      global: 0.95,
      perConstructFloors: {
        quoting: 0.98,
        pipeline: 0.95,
        redirection: 0.95,
        substitution: 0.9,
        expansion: 0.9,
        textProcessing: 0.9,
        coreutils: 0.95,
        archive: 0.9,
        // Divergence contracts are exact: the case embeds the expectation.
        windowsPaths: 1.0,
        dosAliases: 1.0,
        digests: 1.0,
        // Coverage, not a sample: a builtin that ships must match bash.
        builtinCoverage: 0.95,
      },
    },
    authority: {
      languageSemantics: "GNU bash on Linux CI",
      windowsBoundarySemantics: "Git Bash on Windows CI or a versioned Flint contract fixture",
      divergences: {
        "windows-paths":
          "In an unquoted word, a token matching [A-Za-z]:\\ at word start is a Windows drive path; backslashes within that word are literal separators, not escapes. Quoted words keep exact POSIX semantics.",
      },
    },
  };

  // Keep the legacy Code Dweller-only artifact byte-for-byte meaningful. The
  // provider/cohort extension is emitted only when another provider is supplied,
  // so default --write remains the historical parity baseline.
  if (result.providers.length > 1) {
    corpus.source.previewField = "provider-specific; codedweller uses targetView.commandPreview; raw providers are sanitized in memory";
    corpus.source.dedupeKey =
      "provider-specific; codedweller uses toolCallId/commandPreview, raw providers use sanitized command shape";
    corpus.source.providers = Object.fromEntries(
      result.providers.map((provider) => [provider.name, providerCorpusView(provider, result.historicalProviderEnabled)]),
    );
    corpus.source.notes =
      "Provider-neutral corpus ingestion. Code Dweller contributes pre-sanitized targetView.commandPreview values. " +
      "Raw providers such as mini-SWE-agent/SWE-bench are inspected only in memory; persistent corpus data contains " +
      "aggregate construct/head statistics, hashed cohort identities, and privacy-safe unique shape counts, never raw " +
      "commands, outputs, paths, credentials, arbitrary file contents, or network destinations. The existing Flint " +
      "classifier, command-head census, fixture bank, and weighting logic remain unchanged.";
    if (result.historicalProviderEnabled) {
      corpus.source.combinedResults = result.combinedResultStats;
      corpus.source.literalCommandHeadsByUniqueCommand = mined.literalCommandHeadsByUniqueCommand;
      corpus.source.literalCommandHeadsByInvocation = mined.literalCommandHeadsByInvocation;
      corpus.source.effectiveCommandHeadsByUniqueCommand = mined.effectiveCommandHeadsByUniqueCommand;
      corpus.source.effectiveCommandHeadsByInvocation = mined.effectiveCommandHeadsByInvocation;
      corpus.source.rtk = {
        headedInvocations: mined.rtkInvocations,
        percentage: mined.rtkPercentage,
        delegatedHeadsRecovered: mined.delegatedHeadsRecovered,
        invocationsWithUnknownDelegatedTarget: mined.rtkInvocationsWithUnknownDelegatedTarget,
        delegatedHeadsByUniqueCommand: mined.delegatedHeadsByUniqueCommand,
        delegatedHeadsByInvocation: mined.delegatedHeadsByInvocation,
        ledgerRowsObservedForValidation: result.rtkLedger?.rows ?? null,
        ledgerImportedAsInvocations: false,
      };
    }
  }

  await mkdir(FROZEN_DIR, { recursive: true });
  await mkdir(FIXTURES_DIR, { recursive: true });
  await writeFile(path.join(FROZEN_DIR, "corpus-v1.json"), JSON.stringify(corpus, null, 2) + "\n");
  await writeFile(path.join(FIXTURES_DIR, "cases-v1.json"), JSON.stringify(cases, null, 2) + "\n");
  console.log(`\nwrote ${cases.length} inert cases and regenerated corpus-v1.json`);
  console.log("case family coverage:", JSON.stringify(familyCounts));
}

if (import.meta.main) {
  main().catch((error) => {
    console.error(error);
    process.exit(1);
  });
}

export {
  SAFE_RAW_PROVIDER_HEADS,
  FLINT_BUILTIN_HEADS,
  OBSERVED_FORM_MATCHERS,
  RTK_MODIFIERS,
  RTK_NATIVE_UTILITIES,
  allExecutableHeads,
  classify,
  effectiveExecutableHeads,
  mine,
  normalizedHeadFromWords,
  parseRtkCommand,
  privacySafeRawProviderHead,
  sanitizeCommandShape,
  segmentWordLists,
};
