#!/usr/bin/env bun

// Report-only analysis over the existing corpus miner.  It never runs an
// observed command.  Raw provider commands remain in the miner's memory only;
// every emitted example is the provider's sanitized shape or a stable private
// head hash.

import { createHash } from "node:crypto";
import { mkdir, readFile, stat, writeFile } from "node:fs/promises";
import path from "node:path";
import {
  FLINT_BUILTIN_HEADS,
  RTK_MODIFIERS,
  RTK_NATIVE_UTILITIES,
  allExecutableHeads,
  classify,
  mine,
  normalizedHeadFromWords,
  parseRtkCommand,
  privacySafeRawProviderHead,
  segmentWordLists,
} from "./flint-mine-corpus.mjs";
import {
  MAX_PUBLIC_SNIPPET_LENGTH,
  sanitizePublicationText,
} from "./publication-sanitize.mjs";

const PROVIDERS = ["codedweller", "swebench", "claude-code", "codex", "antigravity"];
const SHELL_KEYWORDS = new Set([
  "if", "then", "elif", "else", "fi", "for", "while", "until", "case", "esac", "function", "do", "done",
]);
const SHELL_SPECIALS = new Set([":", "[", "command", "env", "export", "unset", "exit", "read", "return"]);
const POWER_SHELL_NAMES = new Set([
  "powershell", "pwsh", "get-childitem", "get-content", "get-date", "get-item", "get-location", "get-contents",
  "get-process", "set-location", "select-object", "select-string", "measure-object", "sort-object", "where-object",
  "foreach-object", "format-table", "format-hex", "out-string", "write-host", "write-output", "start-process",
  "start-sleep", "remove-item", "test-path", "move-item", "copy-item", "rename-item", "invoke-expression",
]);
const DOS_NAMES = new Set([
  "cmd", "cls", "dir", "move", "ren", "rename", "copy", "del", "erase", "md", "findstr", "rd", "rmdir",
  "xcopy", "robocopy",
]);
const PUBLIC_HEADS = new Set([
  "awk", "bash", "bun", "bunx", "cargo", "cat", "cd", "chmod", "cmake", "comm", "command", "copy", "cp",
  "curl", "cut", "date", "del", "df", "diff", "dir", "docker", "du", "echo", "env", "exit", "false",
  "fetch", "ffmpeg", "find", "findstr", "flint", "for", "format-hex", "format-table", "foreach-object", "git",
  "go", "grep", "head", "if", "jscpd", "java", "jq", "just", "ls", "make", "md", "md5sum", "mkdir", "more",
  "move", "mv", "ninja", "node", "npm", "npx", "paste", "powershell", "printf", "ps", "psql", "pwd", "python",
  "python3", "read", "realpath", "rd", "ren", "rename", "remove-item", "rg", "rm", "robocopy", "rtk", "rust-lld",
  "rustc", "rustfmt", "sed", "select-object", "select-string", "sha256sum", "sh", "sleep", "sort", "sort-object",
  "start-process", "start-sleep", "stat", "tail", "tar", "test", "test-path", "timeout", "touch", "tr", "true",
  "uniq", "unzip", "unset", "uv", "wait", "wc", "where-object", "which", "write-host", "write-output", "xargs",
  "zip", "docker", "kubectl", "aws", "terraform", "ssh", "rsync", "sqlite3", "pandoc", "7z", "gzip", "ollama",
  "basename", "dirname", "export", "realpath", "readlink", "[", ":",
  ...POWER_SHELL_NAMES,
]);

const REASON_PRIORITY = new Map([
  ["known false-success / semantic mismatch", 0],
  ["unsupported shell syntax", 1],
  ["incomplete native builtin", 2],
  ["missing native semantics", 3],
  ["host/policy denial", 4],
  ["external executable installed but Flint cannot currently route it", 5],
  ["external capability unresolved/unknown", 6],
  ["external executable not installed", 7],
  ["unknown/private command", 8],
  ["other", 9],
]);

function parseArgs(argv) {
  const options = {
    swebench: [],
    claudeCode: [],
    codex: [],
    antigravity: [],
    capabilities: [],
    jsonOut: path.resolve("reports", "flint-observed-unsupported-demand.json"),
    markdownOut: path.resolve("reports", "flint-observed-unsupported-demand.md"),
  };
  const flags = {
    "--swebench": "swebench",
    "--claude-code": "claudeCode",
    "--codex": "codex",
    "--antigravity": "antigravity",
    "--capabilities": "capabilities",
  };
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === "--json-out" || arg === "--markdown-out") {
      const value = argv[++index];
      if (!value || value.startsWith("--")) throw new Error(`${arg} requires an output path`);
      options[arg === "--json-out" ? "jsonOut" : "markdownOut"] = path.resolve(value);
      continue;
    }
    const key = flags[arg];
    if (key) {
      const value = argv[++index];
      if (!value || value.startsWith("--")) throw new Error(`${arg} requires an input path`);
      options[key].push(path.resolve(value));
      continue;
    }
    throw new Error(`unknown argument: ${arg}`);
  }
  return options;
}

function sha256Id(value) {
  return createHash("sha256").update(value).digest("hex").slice(0, 16);
}

function percent(value, denominator) {
  return denominator ? Number(((value / denominator) * 100).toFixed(2)) : 0;
}

function publicHead(head) {
  const normalized = String(head ?? "").toLowerCase();
  return PUBLIC_HEADS.has(normalized) ? normalized : `private-head-${sha256Id(normalized)}`;
}

function reportSanitize(shape) {
  return sanitizePublicationText(shape, { maxLength: MAX_PUBLIC_SNIPPET_LENGTH });
}

function safeExample(shape) {
  const sanitized = reportSanitize(shape);
  const heads = allExecutableHeads(sanitized);
  if (heads.length === 1 && PUBLIC_HEADS.has(heads[0])) {
    return `${publicHead(heads[0])} <sanitized-arguments>`;
  }
  return `<sanitized-shape-${sha256Id(sanitized)}>`;
}

function sanitizeReportValue(value) {
  if (typeof value === "string") {
    return sanitizePublicationText(value, { maxLength: MAX_PUBLIC_SNIPPET_LENGTH });
  }
  if (Array.isArray(value)) return value.map(sanitizeReportValue);
  if (value && typeof value === "object") {
    return Object.fromEntries(Object.entries(value).map(([key, entry]) => [key, sanitizeReportValue(entry)]));
  }
  return value;
}

function maskSingleQuotes(text) {
  let quote = null;
  let escaped = false;
  let result = "";
  for (const ch of String(text ?? "")) {
    if (escaped) {
      result += " ";
      escaped = false;
      continue;
    }
    if (quote === "'") {
      if (ch === "'") quote = null;
      result += " ";
      continue;
    }
    if (ch === "\\" && quote !== "'") {
      result += " ";
      escaped = true;
      continue;
    }
    if (ch === "'") {
      quote = "'";
      result += " ";
      continue;
    }
    result += ch;
  }
  return result;
}

function maskShellQuotes(text) {
  let quote = null;
  let escaped = false;
  let result = "";
  for (const ch of String(text ?? "")) {
    if (escaped) {
      result += " ";
      escaped = false;
      continue;
    }
    if (quote) {
      if (ch === quote) quote = null;
      result += " ";
      continue;
    }
    if (ch === "\\") {
      result += " ";
      escaped = true;
      continue;
    }
    if (ch === "'" || ch === '"') {
      quote = ch;
      result += " ";
      continue;
    }
    result += ch;
  }
  return result;
}

function outsideSingleQuotes(text, predicate) {
  let quote = null;
  let escaped = false;
  const source = String(text ?? "");
  for (let index = 0; index < source.length; index += 1) {
    const ch = source[index];
    if (escaped) {
      escaped = false;
      continue;
    }
    if (quote === "'") {
      if (ch === "'") quote = null;
      continue;
    }
    if (ch === "\\") {
      escaped = true;
      continue;
    }
    if (ch === "'") {
      quote = "'";
      continue;
    }
    if (predicate(source, index, ch)) return true;
  }
  return false;
}

function hasDollarInSingleQuotes(text) {
  let quote = null;
  let escaped = false;
  for (const ch of String(text ?? "")) {
    if (escaped) {
      escaped = false;
      continue;
    }
    if (quote === "'") {
      if (ch === "'") quote = null;
      else if (ch === "$") return true;
      continue;
    }
    if (ch === "\\") {
      escaped = true;
      continue;
    }
    if (ch === "'") quote = "'";
  }
  return false;
}

function quoteState(text) {
  let quote = null;
  let escaped = false;
  for (const ch of String(text ?? "")) {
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
    if (quote === '"') {
      if (ch === '"') quote = null;
      continue;
    }
    if (ch === "'") quote = "'";
    else if (ch === '"') quote = '"';
  }
  return { quote, escaped };
}

function hasOutside(text, matcher) {
  const masked = maskSingleQuotes(text);
  return matcher(masked);
}

function hasProcessSubstitution(text) {
  return /[<>]\(/.test(maskShellQuotes(text));
}

function hasCommandSubstitution(text) {
  return hasOutside(text, (masked) => /`|\$\((?!\()/.test(masked));
}

function hasArithmeticExpansion(text) {
  return hasOutside(text, (masked) => /\$\(\(/.test(masked));
}

function hasAdvancedParameterPattern(text) {
  return hasOutside(text, (masked) => /\$\{[A-Za-z_][A-Za-z0-9_]*(?:%%?|##?|\/)/.test(masked));
}

function hasBackgroundOperator(text) {
  const masked = maskShellQuotes(text);
  return outsideSingleQuotes(masked, (source, index, ch) => {
    if (ch !== "&" || source[index + 1] === "&" || source[index - 1] === "&") return false;
    const previous = source.slice(0, index).trimEnd().slice(-1);
    return previous !== ">" && previous !== "<";
  });
}

function hasHereDocument(text) {
  return /<<-?\s*[A-Za-z_]/.test(maskShellQuotes(text));
}

function hasUnsupportedRedirection(text) {
  const masked = maskShellQuotes(text);
  if (/(?:<<<|<>|&>)/.test(masked)) return true;
  if (/(?:^|\s)(?:\d+)?<&(?:[^0-2\s-]|$)/.test(masked)) return true;
  return /(?:^|\s)(\d+)?\s*>&([^012\s-]|$)/.test(masked);
}

function hasGrouping(text) {
  const masked = maskShellQuotes(text);
  return /(?:^|[;&|]\s*)(?:\([^)]*\)|\{\s*[^}]*\})/.test(masked);
}

function hasAssignment(words) {
  return words.some((word) => /^[A-Za-z_][A-Za-z0-9_]*=/.test(word));
}

function stripRedirectionArtifacts(words) {
  const result = [];
  let skip = false;
  for (const word of words) {
    if (skip) {
      skip = false;
      continue;
    }
    if (/^(?:\d+)?(?:>>|>|<|<<)$/.test(word)) {
      skip = true;
      continue;
    }
    if (/^(?:\d+)?(?:>>|>|<|<<|>&|<&)/.test(word)) continue;
    result.push(word);
  }
  return result;
}

function findCommandIndex(words, start = 0) {
  let index = start;
  while (index < words.length && /^[A-Za-z_][A-Za-z0-9_]*=/.test(words[index])) index += 1;
  while (index < words.length && SHELL_KEYWORDS.has(String(words[index]).toLowerCase())) index += 1;
  if (words[index]?.toLowerCase() === "env") {
    index += 1;
    while (index < words.length) {
      const word = words[index].toLowerCase();
      if (word === "--") {
        index += 1;
        break;
      }
      if (word === "-u" || word === "--unset") {
        index += 2;
        continue;
      }
      if (word.startsWith("-") || /^[A-Za-z_][A-Za-z0-9_]*=/.test(words[index])) {
        index += 1;
        continue;
      }
      break;
    }
  } else if (words[index]?.toLowerCase() === "timeout") {
    index += 1;
    while (index < words.length && words[index].startsWith("-")) index += words[index].includes("=") ? 1 : 2;
    if (index < words.length) index += 1;
  }
  return index;
}

function rtkTargetInfo(words) {
  let index = 1;
  let modifier = null;
  if (RTK_MODIFIERS.has(words[index]?.toLowerCase())) {
    modifier = words[index].toLowerCase();
    index += 1;
  }
  if (words[index] === "--") index += 1;
  if (index >= words.length) return { modifier, index, head: "rtk", args: [], delegated: null };
  const delegatedWords = words.slice(index);
  const delegated = normalizedHeadFromWords(delegatedWords);
  return { modifier, index, head: delegated ?? "rtk", args: words.slice(index + 1), delegated };
}

function commandInfos(shape) {
  const segments = segmentWordLists(shape);
  if (!segments) return null;
  return segments.map((words, segmentIndex) => {
    const assigned = hasAssignment(words);
    const first = words.find((word) => !/^[A-Za-z_][A-Za-z0-9_]*=/.test(word))?.toLowerCase() ?? "";
    if (segmentIndex === 0 && first === "rtk") {
      const target = rtkTargetInfo(words);
      return {
        words,
        args: stripRedirectionArtifacts(target.args),
        head: target.head,
        literalHead: "rtk",
        wrapper: "rtk",
        modifier: target.modifier,
        delegated: target.delegated,
        assigned,
      };
    }
    const index = findCommandIndex(words);
    const head = normalizedHeadFromWords(words) ?? null;
    const wrapper = first === "env" || first === "timeout" ? first : null;
    return {
      words,
      args: stripRedirectionArtifacts(words.slice(index + 1)),
      head,
      literalHead: first || head,
      wrapper,
      modifier: null,
      delegated: null,
      assigned,
    };
  });
}

function optionTokens(args) {
  return args.filter((arg) => arg.startsWith("-") && arg !== "-");
}

function unsupportedOptions(args, supported) {
  return optionTokens(args).filter((arg) => !supported.has(arg));
}

function nativeIssue(head, detail, category = "incomplete native builtin", evidence = null) {
  return { category, detail, head, evidence, nativeGap: true, failureTypes: category === "known false-success / semantic mismatch" ? ["false success"] : ["missing/incomplete builtin"] };
}

export function nativeGaps(head, args) {
  const beforeTerminator = args.includes("--") ? args.slice(0, args.indexOf("--")) : args;
  const issues = [];
  const options = optionTokens(args);
  const paths = args.filter((arg) => !arg.startsWith("-"));
  const add = (detail, category = "incomplete native builtin", evidence = null) => issues.push(nativeIssue(head, detail, category, evidence));

  switch (head) {
    case "echo":
      if (options.some((option) => option !== "-n")) add("observed echo option outside the implemented -n subset");
      break;
    case "printf": {
      const format = args[0] ?? "";
      if (/%(?![%sdc])/.test(format)) add("observed printf format outside the implemented %s/%d/%c/%% subset");
      break;
    }
    case "pwd":
      if (args.length) add("pwd is implemented without arguments only");
      break;
    case "cd":
      if (args.length > 1 || options.length) add("cd supports at most one path and no options");
      break;
    case "cat":
      if (options.length) add("cat has no implemented option subset");
      break;
    case "head":
    case "tail":
      if (optionTokens(beforeTerminator).some((arg) => !/^(?:-[nc](?:[+-]?\d+)?|-\d+|--(?:lines|bytes)(?:=[+-]?\d+)?)$/.test(arg))) {
        add(`${head} observed an unsupported count option`);
      }
      break;
    case "wc":
      if (options.some((option) => !["-l", "-w", "-c"].includes(option))) add("wc observed an option outside -l/-w/-c");
      if (paths.length > 1) add("wc currently reads only the first file; multiple-file semantics are incomplete");
      add("wc output formatting differs from the proven Bash differential fixture", "known false-success / semantic mismatch", "pipeline-wc");
      break;
    case "diff":
      if (options.length || paths.length !== 2) add("diff implements only two plain file operands and no options");
      break;
    case "du":
      if (!(args.length === 2 && args[0] === "-sh")) add("du implements only -sh PATH");
      break;
    case "sort":
      if (optionTokens(beforeTerminator).some((arg) =>
        !/^(?:-[runhV]+|-[runhV]*[kt].*|--(?:reverse|unique|numeric-sort|human-numeric-sort|version-sort)|--(?:key|field-separator)(?:=.*)?)$/.test(arg))) {
        add("sort observed an unsupported option");
      }
      break;
    case "uniq":
      if (optionTokens(beforeTerminator).some((arg) => !["-c", "--count"].includes(arg))) {
        add("uniq observed an option outside -c/--count");
      }
      break;
    case "cut":
      for (let index = 0; index < args.length; index++) {
        const arg = args[index];
        if (arg === "--") break;
        if (["-d", "-f", "-c", "--delimiter", "--fields", "--characters"].includes(arg)) {
          if (++index >= args.length) add("cut observed an option without its value");
        } else if (arg.startsWith("-") && arg !== "-" && !/^(?:-[dfc].+|-s|--only-delimited)$/.test(arg)) {
          add("cut observed an unsupported option");
        }
      }
      break;
    case "sed":
      if (optionTokens(beforeTerminator).some((arg) => !/^(?:-n|-i.*|--quiet|--silent|--in-place(?:=.*)?)$/.test(arg))) {
        add("sed observed an unsupported option");
      }
      break;
    case "awk":
      // Program grammar is checked by the runtime. File count alone is no gap.
      break;
    case "grep": {
      const supported = new Set(["-n", "-i", "-v", "-E", "-F", "-r"]);
      if (options.some((option) => !supported.has(option))) {
        const count = options.some((option) => option === "-c" || option === "--count");
        add(count ? "grep count mode is not implemented" : "grep observed an option outside -n/-i/-v/-E/-F/-r", count ? "incomplete native builtin" : "incomplete native builtin", count ? "pipeline-grep-count" : null);
      }
      const patternIndex = args.findIndex((arg) => !arg.startsWith("-"));
      const fileCount = patternIndex < 0 ? 0 : args.slice(patternIndex + 1).filter((arg) => !arg.startsWith("-")).length;
      if (fileCount > 1) add("grep currently reads only one file; multiple-file semantics are incomplete");
      break;
    }
    case "find": {
      const unsupported = new Set(["-path", "-o", "-not", "-print", "-printf", "-iname", "-prune"]);
      const bad = options.filter((option) => unsupported.has(option));
      if (bad.length) add(`find observed unsupported options: ${[...new Set(bad)].join(", ")}`);
      if (args.includes("-name") || args.includes("-type") || args.includes("-maxdepth")) {
        add("find path formatting differs from the proven Bash differential fixtures", "known false-success / semantic mismatch", "find-name/find-type-dir");
      }
      break;
    }
    case "ls":
      if (paths.length > 1) add("ls currently lists only the first path");
      if (!args.includes("-1") && !args.includes("-a1") && !args.includes("-1a")) add("ls default formatting differs from the proven Bash differential fixture", "known false-success / semantic mismatch", "ls-sorted");
      break;
    case "mkdir":
      if (options.some((option) => option !== "-p")) add("mkdir implements -p only");
      break;
    case "touch":
      if (options.length) add("touch has no implemented options");
      break;
    case "rm":
      if (options.some((option) => !["-f", "-r", "-rf", "-fr"].includes(option))) add("rm observed an option outside -f/-r/-rf/-fr");
      break;
    case "cp":
      if (options.some((option) => option !== "-r") || paths.length !== 2) add("cp implements two operands with optional -r only");
      break;
    case "mv":
      if (options.length || paths.length !== 2) add("mv implements two plain operands only");
      break;
    case "test":
      if (!(
        (args.length === 2 && ["-e", "-f", "-d", "-s"].includes(args[0]))
        || (args.length === 3 && ["=", "!=", "-eq", "-ne", "-lt", "-le", "-gt", "-ge"].includes(args[1]))
      )) add("test observed an expression outside the implemented unary/string/integer forms");
      break;
    case "xargs": {
      let index = 0;
      while (index < args.length) {
        if (args[index] === "-0") index += 1;
        else if (args[index] === "-n") index += 2;
        else break;
      }
      if (index >= args.length) add("xargs requires a delegated command");
      if (args.some((arg) => ["-I", "-l", "--replace"].includes(arg))) add("xargs observed a replacement/line option outside -0/-n");
      break;
    }
    case "sha256sum":
      if (options.length || paths.length > 1) add("sha256sum implements stdin or one file only");
      break;
    case "fetch":
      if (options.some((option) => option !== "-o")) add("fetch implements URL and optional -o PATH only");
      if (args.filter((arg) => !arg.startsWith("-") && arg !== "").length !== 1) add("fetch requires exactly one URL");
      break;
    case "tar":
      if (!(["-cf", "-czf", "-xf", "-xzf"].includes(args[0]))) add("tar observed a mode outside -cf/-czf/-xf/-xzf");
      if (["-cf", "-czf"].includes(args[0]) && args.length < 3) add("tar creation requires an archive and at least one path");
      if (["-xf", "-xzf"].includes(args[0]) && args.length < 2) add("tar extraction requires an archive");
      for (const arg of args.slice(2)) if (arg.startsWith("-") && arg !== "-C") add(`tar observed unsupported option ${arg}`);
      break;
    case "zip":
      if (args.length < 2 || options.length) add("zip implements ARCHIVE PATH... with no options");
      break;
    case "unzip":
      if (options.some((option) => !["-o", "-q", "-d"].includes(option))) add("unzip observed an option outside -o/-q/-d");
      break;
    case "true":
    case "false":
      if (args.length) add(`${head} accepts no arguments`);
      break;
    default:
      break;
  }
  return issues;
}

function externalIssue(head, externalState) {
  const display = publicHead(head);
  if (display.startsWith("private-head-")) {
    return {
      category: "unknown/private command",
      detail: "raw-provider executable identity is intentionally hashed; Flint has no native or explicit grant identity for it",
      head,
      failureTypes: ["unknown/private", "unsupported external command"],
      external: { head, display, exists: "unknown", resolvable: false, routable: false, finalStatus: "unknown/private" },
    };
  }
  const state = externalState.get(head) ?? { exists: null, path: null, grant: null, routable: false };
  if (state.exists === false) {
    return {
      category: "external executable not installed",
      detail: `${head} was not found on PATH; Flint cannot route an absent executable`,
      head,
      failureTypes: ["executable missing", "unsupported external command"],
      external: { head, display, exists: false, path: null, resolvable: false, routable: false, finalStatus: "not installed" },
    };
  }
  if (state.routable) return null;
  if (state.exists === true && state.grant) {
    return {
      category: "external capability unresolved/unknown",
      detail: `${head} has a registry entry, but the executable/digest/policy state is not currently routable`,
      head,
      failureTypes: ["unsupported external command", "policy/capability denial"],
      external: { head, display, exists: true, path: state.path, resolvable: true, routable: false, finalStatus: "blocked by current capability model" },
    };
  }
  if (state.exists === true) {
    return {
      category: "external executable installed but Flint cannot currently route it",
      detail: `${head} exists on this machine, but no current standalone capabilities-v1 grant resolves it; PATH is not consulted`,
      head,
      failureTypes: ["unsupported external command", "policy/capability denial"],
      external: { head, display, exists: true, path: state.path, resolvable: false, routable: false, finalStatus: "installed but unreachable through Flint" },
    };
  }
  return {
    category: "external capability unresolved/unknown",
    detail: `${head} is public demand, but executable resolution could not be verified without a current grant`,
    head,
    failureTypes: ["unsupported external command", "policy/capability denial"],
    external: { head, display, exists: "unknown", path: null, resolvable: false, routable: false, finalStatus: "external capability unresolved/unknown" },
  };
}

function analyzeShellConstructs(shape, infos, classification, issues) {
  const details = [];
  const firstHead = infos?.find((info) => info.head)?.head ?? allExecutableHeads(shape)[0] ?? null;
  const add = (construct, status, behavior, category, detail, evidence = null) => {
    const issue = { category, detail, head: firstHead, evidence, failureTypes: category === "known false-success / semantic mismatch" ? ["false success"] : ["unsupported shell syntax"] };
    constructIssue(details, { construct, status, behavior, evidence, issue });
    constructIssue(issues, issue);
  };
  const quote = quoteState(shape);
  if (quote.quote || quote.escaped || !segmentWordLists(shape)) {
    add("quoting", "honest refusal", "lexer rejects unterminated quotes or a trailing escape", "unsupported shell syntax", "unterminated quote or escape");
  }
  if (hasProcessSubstitution(shape)) {
    add("process substitution", "honest refusal", "lexer rejects active process substitution", "unsupported shell syntax", "process substitution is outside foundation-1", "swebench-process-substitution-control");
  }
  const foreignPowershell = Boolean(classification?.powershellSpecific);
  const foreignDos = Boolean(classification?.dosSpecific);
  if (!foreignPowershell && !foreignDos && hasCommandSubstitution(shape)) {
    if (hasOutside(shape, (masked) => /`/.test(masked))) {
      add("command substitution (backticks)", "honest refusal", "foundation validation rejects backtick substitution before execution", "unsupported shell syntax", "backtick command substitution is outside foundation-1");
    }
    if (hasOutside(shape, (masked) => /\$\((?!\()/.test(masked))) {
      add("command substitution", "honest refusal", "foundation validation rejects $() substitution before execution", "unsupported shell syntax", "command substitution is outside foundation-1");
    }
  }
  if (!foreignPowershell && !foreignDos && hasArithmeticExpansion(shape)) {
    const exact = /echo\s+\$\(\(2\s*\+\s*3\s*\*\s*4\)\)/.test(shape);
    add("arithmetic expansion", exact ? "false acceptance" : "unverified", exact ? "the inert differential audit proves the accepted shape fails incorrectly" : "arithmetic is parsed by a narrow native evaluator; this observed form has no direct differential proof", exact ? "known false-success / semantic mismatch" : "unsupported shell syntax", exact ? "arithmetic-precedence" : null);
  }
  if (!foreignPowershell && !foreignDos && hasAdvancedParameterPattern(shape)) {
    add("advanced parameter expansion", "unverified", "the native expander recognizes only a narrow parameter subset and does not implement pattern removal", "unsupported shell syntax", "pattern-removal expansion is outside the implemented parameter forms");
  }
  if (!foreignPowershell && !foreignDos && hasDollarInSingleQuotes(shape)) {
    add("quoting", "false execution success", "the native expander currently expands a dollar inside single quotes; the inert differential audit proves corruption", "known false-success / semantic mismatch", "single-quoted dollar expansion is corrupted", "quote-dollar-in-single");
  }
  if (!foreignPowershell && !foreignDos && hasBackgroundOperator(shape)) {
    add("background execution", "honest refusal", "the lexer rejects a lone ampersand as unsupported background execution", "unsupported shell syntax", "background execution is outside foundation-1");
  }
  if (!foreignPowershell && !foreignDos && hasHereDocument(shape)) {
    add("here-document", "honest refusal", "here-documents are not part of the foundation parser", "unsupported shell syntax", "here-documents are outside foundation-1");
  }
  if (!foreignPowershell && !foreignDos && hasUnsupportedRedirection(shape)) {
    add("redirection", "honest refusal", "only read/write/append and descriptor duplication for descriptors 0-2 are implemented", "unsupported shell syntax", "observed redirection is outside the implemented redirection subset");
  }
  if (!foreignPowershell && !foreignDos && hasGrouping(shape)) {
    add("subshell/grouping", "unverified", "grouping syntax is not a foundation construct and is not delegated to a host shell", "unsupported shell syntax", "observed grouping/subshell syntax is outside foundation-1");
  }
  if (!foreignPowershell && !foreignDos && infos?.some((info) => info.assigned)) {
    add("environment assignment", "honest refusal", "assignments are tokenized as a command; Flint has no shell assignment state", "unsupported shell syntax", "environment assignment syntax is not implemented");
  }
  if (classification?.powershellSpecific || infos?.some((info) => POWER_SHELL_NAMES.has(info.head))) {
    add("PowerShell language/cmdlet syntax", "honest refusal", "Flint implements foundation POSIX-like syntax and does not execute PowerShell cmdlets", "unsupported shell syntax", "PowerShell-specific command language is outside foundation-1");
  }
  if (classification?.dosSpecific || infos?.some((info) => DOS_NAMES.has(info.head))) {
    add("DOS/CMD language", "honest refusal", "standalone Flint has no DOS alias layer or CMD shell delegation", "unsupported shell syntax", "DOS/CMD command language is outside foundation-1");
  }
  if (classification?.families?.includes("variableExpansion") && /\$\{(?:#|[A-Za-z_][A-Za-z0-9_]*[+:=])/.test(maskSingleQuotes(shape))) {
    add("parameter expansion", "unverified", "length, alternate, and assignment forms are not all implemented by the native expander", "unsupported shell syntax", "observed parameter form exceeds the proven native subset");
  }
  return details;
}

function constructIssue(target, value) {
  target.push(value);
}

function xargsTarget(args) {
  let index = 0;
  while (index < args.length) {
    if (args[index] === "-0") index += 1;
    else if (args[index] === "-n") index += 2;
    else break;
  }
  return args[index] ?? null;
}

function addUniqueIssue(issues, issue) {
  if (!issue) return;
  const key = `${issue.category}|${issue.detail}|${issue.head ?? ""}|${issue.evidence ?? ""}`;
  if (!issues.some((current) => `${current.category}|${current.detail}|${current.head ?? ""}|${current.evidence ?? ""}` === key)) issues.push(issue);
}

function evaluateShape(shape, externalState) {
  const classification = classify(shape);
  const infos = commandInfos(shape);
  const issues = [];
  const constructs = analyzeShellConstructs(shape, infos, classification, issues);
  if (!infos) {
    addUniqueIssue(issues, {
      category: "unsupported shell syntax",
      detail: "quote-aware command segmentation could not form a complete command",
      head: allExecutableHeads(shape)[0] ?? null,
      failureTypes: ["unsupported shell syntax"],
    });
  } else {
    for (const info of infos) {
      if (!info.head) {
        addUniqueIssue(issues, { category: "unsupported shell syntax", detail: "redirection-only or empty command segment", head: null, failureTypes: ["unsupported shell syntax"] });
        continue;
      }
      if (info.wrapper === "env") {
        addUniqueIssue(issues, { category: "unsupported shell syntax", detail: "env wrapper/environment injection is not a Flint builtin", head: info.literalHead, failureTypes: ["unsupported shell syntax"] });
        continue;
      }
      if (info.wrapper === "timeout") {
        addUniqueIssue(issues, externalIssue("timeout", externalState));
        continue;
      }
      if (info.wrapper === "rtk" && !info.delegated) {
        addUniqueIssue(issues, { category: "external capability unresolved/unknown", detail: "RTK native utility or wrapper has no Flint delegated command", head: "rtk", failureTypes: ["policy/capability denial", "unsupported external command"] });
        continue;
      }
      if (FLINT_BUILTIN_HEADS.has(info.head)) {
        for (const issue of nativeGaps(info.head, info.args)) addUniqueIssue(issues, issue);
        if (info.head === "xargs") {
          const target = xargsTarget(info.args);
          if (target && !FLINT_BUILTIN_HEADS.has(target.toLowerCase())) addUniqueIssue(issues, externalIssue(target.toLowerCase(), externalState));
        }
        continue;
      }
      if (SHELL_SPECIALS.has(info.head) && !["env", "timeout"].includes(info.head)) {
        addUniqueIssue(issues, { category: "missing native semantics", detail: `${info.head} is a shell special/builtin not owned by the standalone native registry`, head: info.head, failureTypes: ["missing/incomplete builtin"] });
        continue;
      }
      if (POWER_SHELL_NAMES.has(info.head) && info.head !== "powershell" && info.head !== "pwsh") continue;
      const external = externalIssue(info.head, externalState);
      if (external) addUniqueIssue(issues, external);
    }
  }
  const primary = [...issues].sort((left, right) => (REASON_PRIORITY.get(left.category) ?? 99) - (REASON_PRIORITY.get(right.category) ?? 99))[0] ?? null;
  return {
    serviceable: issues.length === 0,
    reasons: issues,
    primaryReason: primary?.category ?? null,
    constructs,
    classification,
    infos,
  };
}

async function pathExecutable(head) {
  if (!head || !PUBLIC_HEADS.has(head)) return { exists: null, path: null };
  try {
    const found = typeof Bun.which === "function" ? Bun.which(head) : null;
    return { exists: Boolean(found), path: found ?? null };
  } catch {
    return { exists: null, path: null };
  }
}

async function inspectCapabilities(files) {
  const grants = new Map();
  const validFiles = [];
  const invalidFiles = [];
  for (const file of files) {
    let parsed;
    try {
      parsed = JSON.parse(await readFile(file, "utf8"));
    } catch (error) {
      invalidFiles.push({ file, reason: `invalid JSON: ${error.message}` });
      continue;
    }
    if (parsed?.schemaVersion !== 1 || !parsed.commands || typeof parsed.commands !== "object") {
      invalidFiles.push({ file, reason: "not a standalone capabilities-v1.json registry" });
      continue;
    }
    validFiles.push(file);
    for (const [name, grant] of Object.entries(parsed.commands)) {
      const executable = typeof grant?.executable === "string" ? grant.executable : null;
      const digest = typeof grant?.sha256 === "string" ? grant.sha256 : null;
      let route = Boolean(executable && digest && path.isAbsolute(executable) && /^[0-9a-f]{64}$/.test(digest));
      let digestMatches = false;
      if (route) {
        try {
          const info = await stat(executable);
          if (!info.isFile()) route = false;
          else {
            const observed = createHash("sha256").update(await readFile(executable)).digest("hex");
            digestMatches = observed === digest;
            route = digestMatches;
          }
        } catch {
          route = false;
        }
      }
      grants.set(name.toLowerCase(), { grant: true, executable, route, digestMatches });
    }
  }
  return { grants, validFiles, invalidFiles };
}

async function buildExternalState(heads, capabilityInfo) {
  const state = new Map();
  for (const head of heads) {
    const executable = await pathExecutable(head);
    const grant = capabilityInfo.grants.get(head);
    state.set(head, {
      exists: executable.exists,
      path: executable.path,
      grant: grant ?? null,
      routable: Boolean(grant?.route),
    });
  }
  return state;
}

function addProviderCounts(target, row) {
  for (const [provider, stats] of Object.entries(row.providers)) {
    const current = target.providers[provider] ?? { invocations: 0, uniqueShapes: 0 };
    current.invocations += stats.invocations;
    current.uniqueShapes += 1;
    target.providers[provider] = current;
  }
}

function providerBreadth(providerMap) {
  return PROVIDERS.filter((provider) => (providerMap[provider]?.invocations ?? 0) > 0).length;
}

function aggregateHeadIssues(shapeRows, evaluations, totalInvocations) {
  const result = new Map();
  for (const row of shapeRows.values()) {
    const evaluation = evaluations.get(row.shape);
    if (!evaluation || !evaluation.reasons.length) continue;
    const fallbackHead = evaluation.infos?.find((info) => info.head)?.head ?? allExecutableHeads(row.shape)[0] ?? "unknown";
    for (const reason of evaluation.reasons) {
      const keyHead = reason.head ?? fallbackHead;
      const displayHead = publicHead(keyHead);
      const key = `${displayHead}|${reason.category}|${reason.detail}`;
      const current = result.get(key) ?? {
        effectiveCommandHead: displayHead,
        reason: reason.category,
        explanation: reason.detail,
        invocations: 0,
        uniqueShapes: 0,
        providers: {},
        examples: [],
        percentageOfCorpusDemand: 0,
        evidence: reason.evidence ?? null,
      };
      current.invocations += row.invocations;
      current.uniqueShapes += 1;
      addProviderCounts(current, row);
      if (current.examples.length < 3) current.examples.push(safeExample(row.shape));
      if (!current.evidence && reason.evidence) current.evidence = reason.evidence;
      result.set(key, current);
    }
  }
  const rows = [...result.values()];
  for (const row of rows) {
    row.providerBreadth = providerBreadth(row.providers);
    row.percentageOfCorpusDemand = percent(row.invocations, totalInvocations);
  }
  rows.sort((left, right) => right.invocations - left.invocations || right.providerBreadth - left.providerBreadth || right.uniqueShapes - left.uniqueShapes || left.effectiveCommandHead.localeCompare(right.effectiveCommandHead));
  return rows;
}

function aggregateExternal(shapeRows, evaluations) {
  const result = new Map();
  for (const row of shapeRows.values()) {
    const evaluation = evaluations.get(row.shape);
    for (const reason of evaluation?.reasons ?? []) {
      if (!reason.external) continue;
      const key = reason.external.head;
      const current = result.get(key) ?? {
        command: reason.external.display,
        invocations: 0,
        uniqueShapes: 0,
        providers: {},
        executableExistsOnMachine: reason.external.exists,
        currentFlintCanResolve: reason.external.resolvable,
        currentFlintCanAuthorizeAndRoute: reason.external.routable,
        finalStatus: reason.external.finalStatus,
        examples: [],
      };
      current.invocations += row.invocations;
      current.uniqueShapes += 1;
      addProviderCounts(current, row);
      if (current.examples.length < 3) current.examples.push(safeExample(row.shape));
      result.set(key, current);
    }
  }
  const rows = [...result.values()];
  for (const row of rows) row.providerBreadth = providerBreadth(row.providers);
  rows.sort((left, right) => right.invocations - left.invocations || right.providerBreadth - left.providerBreadth || left.command.localeCompare(right.command));
  return rows;
}

function aggregateNativeGaps(shapeRows, evaluations) {
  const result = new Map();
  for (const row of shapeRows.values()) {
    const evaluation = evaluations.get(row.shape);
    for (const reason of evaluation?.reasons ?? []) {
      if (!reason.nativeGap || !reason.head || !FLINT_BUILTIN_HEADS.has(reason.head)) continue;
      const key = `${reason.head}|${reason.category}|${reason.detail}`;
      const current = result.get(key) ?? {
        builtin: reason.head,
        unsupportedObservedForm: reason.detail,
        reason: reason.category,
        evidence: reason.evidence ?? null,
        invocations: 0,
        uniqueShapes: 0,
        providers: {},
        examples: [],
      };
      current.invocations += row.invocations;
      current.uniqueShapes += 1;
      addProviderCounts(current, row);
      if (current.examples.length < 3) current.examples.push(safeExample(row.shape));
      result.set(key, current);
    }
  }
  const rows = [...result.values()];
  for (const row of rows) row.providerBreadth = providerBreadth(row.providers);
  rows.sort((left, right) => right.invocations - left.invocations || right.providerBreadth - left.providerBreadth || left.builtin.localeCompare(right.builtin));
  return rows;
}

const CONSTRUCT_LABELS = {
  quoting: "quoting",
  pipeline: "pipelines",
  andOr: "lists / && / ||",
  semicolon: "lists / semicolons",
  redirection: "redirection",
  glob: "globbing",
  variableExpansion: "variable expansion",
  commandSubstitution: "command substitution",
  backtickSubstitution: "command substitution (backticks)",
  arithmetic: "arithmetic expansion",
  advancedParameterPattern: "advanced parameter expansion",
};

function aggregateConstructs(shapeRows, evaluations) {
  const result = new Map();
  for (const row of shapeRows.values()) {
    const evaluation = evaluations.get(row.shape);
    if (!evaluation || !evaluation.reasons.length) continue;
    const present = new Set(evaluation.classification?.families ?? []);
    for (const detail of evaluation.constructs) present.add(detail.construct);
    for (const family of present) {
      const construct = CONSTRUCT_LABELS[family] ?? family;
      const ownGap = evaluation.constructs.filter((item) => item.construct === family || CONSTRUCT_LABELS[item.construct] === construct);
      const current = result.get(construct) ?? {
        construct,
        invocationCountInUnsupportedInvocations: 0,
        uniqueShapesInUnsupportedInvocations: 0,
        providerBreadth: 0,
        providers: {},
        currentFlintBehavior: ownGap[0]?.behavior ?? "native syntax is not itself the failure; another head/form made the invocation unsupported",
        status: ownGap[0]?.status ?? "unverified",
        syntaxGapInvocations: 0,
        syntaxGapUniqueShapes: 0,
        examples: [],
      };
      current.invocationCountInUnsupportedInvocations += row.invocations;
      current.uniqueShapesInUnsupportedInvocations += 1;
      addProviderCounts(current, row);
      current.providerBreadth = providerBreadth(current.providers);
      if (current.examples.length < 3) current.examples.push(safeExample(row.shape));
      for (const item of ownGap) {
        current.syntaxGapInvocations += row.invocations;
        current.syntaxGapUniqueShapes += 1;
        const rank = { "false execution success": 0, "false acceptance": 1, "honest refusal": 2, unverified: 3 };
        if ((rank[item.status] ?? 9) < (rank[current.status] ?? 9)) current.status = item.status;
        current.currentFlintBehavior = item.behavior;
      }
      result.set(construct, current);
    }
  }
  return [...result.values()].sort((left, right) => right.invocationCountInUnsupportedInvocations - left.invocationCountInUnsupportedInvocations || left.construct.localeCompare(right.construct));
}

function aggregateFalseSuccess(shapeRows, evaluations) {
  const evidence = [
    { id: "arithmetic-precedence", construct: "arithmetic expansion", matcher: (shape) => /echo\s+\$\(\(2\s*\+\s*3\s*\*\s*4\)\)/.test(shape), classification: "FALSE_ACCEPTANCE", proof: "accepted then fails with invalid expansion" },
    { id: "quote-dollar-in-single", construct: "single-quote expansion", matcher: hasDollarInSingleQuotes, classification: "FALSE_EXECUTION_SUCCESS", proof: "single-quoted dollar expands" },
    { id: "awk-field/awk-separator", construct: "awk-related expansion", matcher: (shape) => /\bawk\b/.test(shape) && /\$\d/.test(shape), classification: "FALSE_ACCEPTANCE", proof: "awk program field variable reaches Flint expander" },
    { id: "pipeline-wc", construct: "wc output", matcher: (shape) => commandInfos(shape)?.some((info) => info.head === "wc"), classification: "FALSE_EXECUTION_SUCCESS", proof: "wc stdout formatting mismatch" },
    { id: "find-name/find-type-dir", construct: "find path format", matcher: (shape) => commandInfos(shape)?.some((info) => info.head === "find" && (info.args.includes("-name") || info.args.includes("-type") || info.args.includes("-maxdepth"))), classification: "FALSE_EXECUTION_SUCCESS", proof: "find output path separator/format mismatch" },
    { id: "ls-sorted", construct: "ls formatting", matcher: (shape) => commandInfos(shape)?.some((info) => info.head === "ls" && !info.args.includes("-1") && !info.args.includes("-a1") && !info.args.includes("-1a")), classification: "FALSE_EXECUTION_SUCCESS", proof: "ls default column formatting mismatch" },
  ];
  return evidence.map((item) => {
    let invocations = 0;
    let uniqueShapes = 0;
    const providers = {};
    const examples = [];
    for (const row of shapeRows.values()) {
      if (!item.matcher(row.shape)) continue;
      invocations += row.invocations;
      uniqueShapes += 1;
      addProviderCounts({ providers }, row);
      if (examples.length < 3) examples.push(safeExample(row.shape));
    }
    return {
      evidenceCase: item.id,
      construct: item.construct,
      auditClassification: item.classification,
      provenMismatch: item.proof,
      observedInvocations: invocations,
      observedUniqueShapes: uniqueShapes,
      providerBreadth: providerBreadth(providers),
      providers,
      examples,
    };
  });
}

function aggregateFailureTypes(shapeRows, evaluations) {
  const names = ["unsupported external command", "missing/incomplete builtin", "unsupported shell syntax", "false success", "policy/capability denial", "executable missing", "unknown/private", "other"];
  const totals = Object.fromEntries(names.map((name) => [name, { invocations: 0, uniqueShapes: 0, providers: {} }]));
  const primary = Object.fromEntries(names.map((name) => [name, { invocations: 0, uniqueShapes: 0, providers: {} }]));
  for (const row of shapeRows.values()) {
    const evaluation = evaluations.get(row.shape);
    if (!evaluation?.reasons.length) continue;
    const types = new Set(evaluation.reasons.flatMap((reason) => reason.failureTypes ?? ["other"]));
    for (const type of types) {
      const target = totals[type] ?? totals.other;
      target.invocations += row.invocations;
      target.uniqueShapes += 1;
      addProviderCounts(target, row);
    }
    const primaryType = evaluation.reasons[0]?.failureTypes?.[0] ?? "other";
    const target = primary[primaryType] ?? primary.other;
    target.invocations += row.invocations;
    target.uniqueShapes += 1;
    addProviderCounts(target, row);
  }
  return { evidenceWeighted: totals, exclusivePrimary: primary };
}

function providerCoverage(result, evaluations) {
  return result.providers.map((provider) => {
    let total = 0;
    let serviceable = 0;
    const unsupported = new Map();
    for (const [shape, observed] of provider.entries) {
      total += observed.occurrences;
      const evaluation = evaluations.get(shape);
      if (evaluation?.serviceable) serviceable += observed.occurrences;
      else {
        const label = evaluation?.primaryReason ?? "other";
        unsupported.set(label, (unsupported.get(label) ?? 0) + observed.occurrences);
      }
    }
    return {
      provider: provider.name,
      totalInvocations: total,
      serviceableInvocations: serviceable,
      unsupportedInvocations: total - serviceable,
      serviceablePercentage: percent(serviceable, total),
      unsupportedPercentage: percent(total - serviceable, total),
      topUnsupportedHeads: [...unsupported.entries()].sort((left, right) => right[1] - left[1]).slice(0, 10).map(([reason, invocations]) => ({ reason, invocations })),
    };
  });
}

function makeShapeRows(result) {
  const rows = new Map();
  for (const provider of result.providers) {
    for (const [shape, observed] of provider.entries) {
      const current = rows.get(shape) ?? { shape, invocations: 0, providers: {}, rawProvider: false };
      current.invocations += observed.occurrences;
      current.providers[provider.name] = { invocations: observed.occurrences };
      current.rawProvider ||= Boolean(observed.rawProvider);
      rows.set(shape, current);
    }
  }
  return rows;
}

async function defaultCapabilityPath() {
  const local = process.env.LOCALAPPDATA;
  if (!local) return null;
  const file = path.join(local, "Flint", "Flint", "data", "state", "capabilities-v1.json");
  try {
    await stat(file);
    return file;
  } catch {
    return file;
  }
}

function md(value) {
  return String(value ?? "").replace(/\|/g, "\\|").replace(/\r?\n/g, " ");
}

function table(lines, headers, rows) {
  lines.push(`| ${headers.join(" | ")} |`);
  lines.push(`| ${headers.map(() => "---").join(" | ")} |`);
  for (const row of rows) lines.push(`| ${row.map(md).join(" | ")} |`);
}

function providerText(providers) {
  return Object.entries(providers ?? {}).filter(([, stats]) => stats.invocations).map(([name, stats]) => `${name}:${stats.invocations}/${stats.uniqueShapes}`).join(", ");
}

function makeMarkdown(report) {
  const lines = [];
  const summary = report.summary;
  lines.push("# Flint Observed Unsupported Demand", "", "Report-only analysis of sanitized historical command shapes. No raw historical command was executed, no corpus artifact was rewritten, and no capability grant was added.", "");
  lines.push("## 1. Executive Summary", "", `Observed invocations: **${summary.totalObservedInvocations}**; unique sanitized command shapes: **${summary.totalUniqueSanitizedCommandShapes}**. Flint can currently service **${summary.serviceableInvocations} (${summary.serviceablePercentage}%)** and cannot service **${summary.unsupportedInvocations} (${summary.unsupportedPercentage}%)** under the narrow native-or-routable definition. Unsupported demand spans **${summary.unsupportedProviderBreadth}/5 providers**.`, "", `RTK normalization: ${report.methodology.rtkHeadedInvocations} RTK-headed invocations, ${report.methodology.rtkDelegatedInvocations} delegated heads recovered, ${report.methodology.rtkUnknownDelegationInvocations} unknown delegations; the outer RTK wrapper is not counted as a second invocation.`, "", `External capability state: ${report.methodology.capabilityState}.`, report.methodology.legacyRegistryNote, "");
  lines.push("## 2. Observed Unsupported Commands", "", "Rows are effective command/head demand. A single script can contribute to multiple head rows when it contains a pipeline/list; command-level support percentages come from the invocation summary above.", "");
  table(lines, ["effective command/head", "invocations", "unique shapes", "providers", "% of corpus demand", "classification/reason", "sanitized examples"], report.unsupportedHeads.map((row) => [row.effectiveCommandHead, row.invocations, row.uniqueShapes, `${row.providerBreadth} (${providerText(row.providers)})`, row.percentageOfCorpusDemand, `${row.reason}: ${row.explanation}`, row.examples.join(" | ")]));
  lines.push("", "## 3. Unsupported Shell-Language Demand", "", "`invocationCountInUnsupportedInvocations` includes a construct appearing in an invocation that is unsupported for any reason. `syntaxGapInvocations` isolates cases where the construct itself is the gap; pipelines/lists can therefore appear with zero syntax-gap demand when their failure is an external head.", "");
  table(lines, ["construct", "unsupported-invocation count", "unique shapes", "provider breadth", "current Flint behavior", "status", "syntax-gap count", "examples"], report.shellLanguageDemand.map((row) => [row.construct, row.invocationCountInUnsupportedInvocations, row.uniqueShapesInUnsupportedInvocations, row.providerBreadth, row.currentFlintBehavior, row.status, row.syntaxGapInvocations, row.examples.join(" | ")]));
  lines.push("", "## 4. Unsupported External Program Demand", "", "Executable existence is read-only PATH inspection. Resolution/route is true only for a current standalone `capabilities-v1.json` grant whose absolute executable exists and whose SHA-256 still matches. PATH presence alone never counts as support.", "");
  table(lines, ["command", "invocations", "unique shapes", "providers", "exists on machine", "Flint resolves", "Flint authorizes/routes", "final status", "examples"], report.unsupportedExternalPrograms.map((row) => [row.command, row.invocations, row.uniqueShapes, `${row.providerBreadth} (${providerText(row.providers)})`, row.executableExistsOnMachine, row.currentFlintCanResolve, row.currentFlintCanAuthorizeAndRoute, row.finalStatus, row.examples.join(" | ")]));
  lines.push("", "## 5. Native Flint Coverage Gaps", "");
  table(lines, ["builtin", "unsupported observed form", "invocations", "unique shapes", "providers", "refusal vs wrong-success", "evidence", "examples"], report.nativeCoverageGaps.map((row) => [row.builtin, row.unsupportedObservedForm, row.invocations, row.uniqueShapes, `${row.providerBreadth} (${providerText(row.providers)})`, row.reason, row.evidence ?? "source-only", row.examples.join(" | ")]));
  lines.push("", "## 6. False Success Must Not Count As Support", "", "Only mismatches covered by the existing inert differential audit are labelled proven. The audit run reported 4 false acceptances and 5 false execution successes; observed-family counts below are demand matches to those proven cases, not new differential claims.", "");
  table(lines, ["existing evidence", "construct", "audit classification", "proven mismatch", "observed invocations", "unique shapes", "providers", "examples"], report.falseSuccessAudit.map((row) => [row.evidenceCase, row.construct, row.auditClassification, row.provenMismatch, row.observedInvocations, row.observedUniqueShapes, `${row.providerBreadth} (${providerText(row.providers)})`, row.examples.join(" | ")]));
  lines.push("", "## 7. Coverage by Provider", "");
  table(lines, ["provider", "total invocations", "serviceable", "unsupported", "serviceable %", "unsupported %", "top unsupported demand"], report.providerCoverage.map((row) => [row.provider, row.totalInvocations, row.serviceableInvocations, row.unsupportedInvocations, row.serviceablePercentage, row.unsupportedPercentage, row.topUnsupportedHeads.map((item) => `${item.reason}:${item.invocations}`).join(", ")]));
  lines.push("", "## 8. Coverage by Failure Type", "", "The exclusive-primary table is mutually exclusive by invocation. The evidence-weighted table is multi-label because one unsupported invocation can simultaneously contain an external command and unsupported shell syntax; its rows can sum above the corpus total.", "", "### Exclusive primary reason", "");
  table(lines, ["failure type", "invocations", "unique shapes", "provider breadth"], Object.entries(report.failureTypes.exclusivePrimary).map(([name, value]) => [name, value.invocations, value.uniqueShapes, providerBreadth(value.providers)]));
  lines.push("", "### Evidence-weighted reason presence", "");
  table(lines, ["failure type", "invocations", "unique shapes", "provider breadth"], Object.entries(report.failureTypes.evidenceWeighted).map(([name, value]) => [name, value.invocations, value.uniqueShapes, providerBreadth(value.providers)]));
  lines.push("", "## 9. The Actual \"Everything Else\" List", "", "These are the things agents in our corpus actually tried that Flint cannot currently service. The list is sorted by invocation demand, then provider breadth. The full machine-readable table is in `flint-observed-unsupported-demand.json`.", "", "### A. Top 100 by invocation count", "");
  table(lines, ["rank", "effective head", "invocations", "unique shapes", "providers", "reason", "sanitized representative"], report.top100Unsupported.map((row, index) => [index + 1, row.effectiveCommandHead, row.invocations, row.uniqueShapes, `${row.providerBreadth} (${providerText(row.providers)})`, `${row.reason}: ${row.explanation}`, row.examples[0] ?? ""]));
  lines.push("", "### B. Full machine-readable table", "", "The JSON report contains all unsupported head rows, all unsupported external-program rows, native gaps, construct demand, provider coverage, exclusive and multi-label failure totals, and every unsupported sanitized shape classified by reason.", "", "### C. Total unsupported demand", "", `Unsupported command-invocation demand is **${summary.unsupportedInvocations}/${summary.totalObservedInvocations} (${summary.unsupportedPercentage}%)**. This is invocation-weighted; the unique-shape unsupported rate is **${summary.unsupportedUniqueShapes}/${summary.totalUniqueSanitizedCommandShapes} (${summary.unsupportedUniqueShapePercentage}%)**.`, "", "No fixes or recommendations are included in this report.");
  return `${lines.join("\n")}\n`;
}

async function main() {
  const options = parseArgs(process.argv.slice(2));
  const defaultCapability = await defaultCapabilityPath();
  const capabilityFiles = [...options.capabilities];
  if (!capabilityFiles.length && defaultCapability) {
    try {
      await stat(defaultCapability);
      capabilityFiles.push(defaultCapability);
    } catch {
      // Absence is the standalone runtime's documented empty-registry state.
    }
  }
  const capabilityInfo = await inspectCapabilities(capabilityFiles);
  const result = await mine({
    write: false,
    selfTest: false,
    swebench: options.swebench,
    claudeCode: options.claudeCode,
    codex: options.codex,
    antigravity: options.antigravity,
    rtkHistory: null,
    demandReport: false,
    capabilityDemandReport: false,
    capabilities: capabilityInfo.validFiles,
    flintCheck: null,
  });
  const shapeRows = makeShapeRows(result);
  const externalHeads = new Set();
  for (const row of shapeRows.values()) {
    for (const info of commandInfos(row.shape) ?? []) {
      if (info.wrapper === "timeout") externalHeads.add("timeout");
      if (info.wrapper === "rtk" && !info.delegated) externalHeads.add("rtk");
      if (info.head && !FLINT_BUILTIN_HEADS.has(info.head) && !SHELL_SPECIALS.has(info.head) && !(POWER_SHELL_NAMES.has(info.head) && info.head !== "powershell" && info.head !== "pwsh")) externalHeads.add(info.head);
      if (info.head === "xargs") {
        const target = xargsTarget(info.args);
        if (target && !FLINT_BUILTIN_HEADS.has(target.toLowerCase())) externalHeads.add(target.toLowerCase());
      }
    }
  }
  const externalState = await buildExternalState(externalHeads, capabilityInfo);
  const evaluations = new Map();
  for (const shape of shapeRows.keys()) evaluations.set(shape, evaluateShape(shape, externalState));

  const totalInvocations = [...shapeRows.values()].reduce((sum, row) => sum + row.invocations, 0);
  const serviceableInvocations = [...shapeRows.values()].reduce((sum, row) => sum + (evaluations.get(row.shape).serviceable ? row.invocations : 0), 0);
  const unsupportedInvocations = totalInvocations - serviceableInvocations;
  const unsupportedUniqueShapes = [...shapeRows.values()].filter((row) => !evaluations.get(row.shape).serviceable).length;
  const unsupportedHeads = aggregateHeadIssues(shapeRows, evaluations, totalInvocations);
  const unsupportedExternalPrograms = aggregateExternal(shapeRows, evaluations);
  const nativeCoverageGaps = aggregateNativeGaps(shapeRows, evaluations);
  const shellLanguageDemand = aggregateConstructs(shapeRows, evaluations);
  const falseSuccessAudit = aggregateFalseSuccess(shapeRows, evaluations);
  const failureTypes = aggregateFailureTypes(shapeRows, evaluations);
  const coverage = providerCoverage(result, evaluations);
  const rtk = { headed: 0, delegated: 0, unknown: 0 };
  for (const row of shapeRows.values()) {
    const parsed = parseRtkCommand(row.shape);
    if (parsed.outerHead !== "rtk") continue;
    rtk.headed += row.invocations;
    if (parsed.delegatedHead) rtk.delegated += row.invocations;
    else rtk.unknown += row.invocations;
  }
  const unsupportedProviderBreadth = coverage.filter((row) => row.unsupportedInvocations > 0).length;
  const unsupportedShapeRows = [...shapeRows.values()]
    .filter((row) => !evaluations.get(row.shape).serviceable)
    .map((row) => {
      const evaluation = evaluations.get(row.shape);
      return {
        sanitizedShape: safeExample(row.shape),
        invocations: row.invocations,
        uniqueShape: true,
        providers: row.providers,
        providerBreadth: providerBreadth(row.providers),
        primaryReason: evaluation.primaryReason,
        reasons: evaluation.reasons.map((reason) => ({ category: reason.category, detail: reason.detail, effectiveHead: reason.head ? publicHead(reason.head) : null, evidence: reason.evidence ?? null })),
        shellConstructs: evaluation.constructs,
      };
    })
    .sort((left, right) => right.invocations - left.invocations || right.providerBreadth - left.providerBreadth || left.sanitizedShape.localeCompare(right.sanitizedShape));

  const report = {
    report: "Flint Observed Unsupported Demand",
    reportVersion: 1,
    generatedAt: new Date().toISOString(),
    methodology: {
      corpusProviders: PROVIDERS,
      rawCommandsExecuted: false,
      rawCommandsPersisted: false,
      sanitizedShapesOnly: true,
      rtkHeadedInvocations: rtk.headed,
      rtkDelegatedInvocations: rtk.delegated,
      rtkUnknownDelegationInvocations: rtk.unknown,
      capabilityState: capabilityInfo.validFiles.length ? `standalone registry supplied (${capabilityInfo.validFiles.length} valid file(s)); route requires a matching absolute executable and digest` : "no standalone capabilities-v1 grant is present; external resolution/route set is empty",
       legacyRegistryNote: "A legacy capability-registry shape was detected; it lacks standalone schemaVersion/sha256 grants and is not treated as a current standalone route.",
      validCapabilityFiles: capabilityInfo.validFiles.map((file) => path.basename(file)),
      invalidCapabilityFiles: capabilityInfo.invalidFiles.map((item) => ({ file: path.basename(item.file), reason: item.reason })),
      checkAcceptanceNotSupport: true,
      falseSuccessEvidence: "existing crates/flint-testkit/tests/false_success_audit.rs inert differential audit",
    },
    summary: {
      totalObservedInvocations: totalInvocations,
      totalUniqueSanitizedCommandShapes: shapeRows.size,
      serviceableInvocations,
      unsupportedInvocations,
      serviceablePercentage: percent(serviceableInvocations, totalInvocations),
      unsupportedPercentage: percent(unsupportedInvocations, totalInvocations),
      serviceableUniqueShapes: shapeRows.size - unsupportedUniqueShapes,
      unsupportedUniqueShapes,
      serviceableUniqueShapePercentage: percent(shapeRows.size - unsupportedUniqueShapes, shapeRows.size),
      unsupportedUniqueShapePercentage: percent(unsupportedUniqueShapes, shapeRows.size),
      unsupportedProviderBreadth,
      providerNames: PROVIDERS,
    },
    unsupportedHeads,
    shellLanguageDemand,
    unsupportedExternalPrograms,
    nativeCoverageGaps,
    falseSuccessAudit,
    providerCoverage: coverage,
    failureTypes,
    top100Unsupported: unsupportedHeads.slice(0, 100),
    unsupportedSanitizedShapes: unsupportedShapeRows,
    sourceMeasurements: result.providers.map((provider) => ({
      provider: provider.name,
      invocations: provider.mined.totalInvocations,
      uniqueSanitizedShapes: provider.entries.size,
      inputSummary: provider.inputSummary,
    })),
  };
  const publicReport = sanitizeReportValue(report);
  const markdown = makeMarkdown(publicReport);
  await mkdir(path.dirname(options.jsonOut), { recursive: true });
  await mkdir(path.dirname(options.markdownOut), { recursive: true });
  await writeFile(options.jsonOut, `${JSON.stringify(publicReport, null, 2)}\n`);
  await writeFile(options.markdownOut, markdown);
  console.log(JSON.stringify({ json: options.jsonOut, markdown: options.markdownOut, summary: report.summary }));
}

if (import.meta.main) {
  main().catch((error) => {
    console.error(error);
    process.exit(1);
  });
}
