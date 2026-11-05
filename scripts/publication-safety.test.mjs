import assert from "node:assert/strict";
import { readdir, readFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import {
  MAX_PUBLIC_LABEL_LENGTH,
  MAX_PUBLIC_SNIPPET_LENGTH,
  publicationSecretPatterns,
  sanitizePublicationText,
} from "./publication-sanitize.mjs";

const REPO_ROOT = path.resolve(import.meta.dir, "..");
const PUBLIC_ARTIFACT_ROOTS = [
  "corpus/convergence",
  "corpus/fixtures",
];
const SOURCE_FILES = [
  "crates/flint-runtime/src/api.rs",
  "crates/flint-runtime/src/builtins.rs",
  "crates/flint-runtime/tests/filesystem_execution_contract.rs",
  "crates/flint-runtime/tests/network_archive_contract.rs",
  "crates/flint-testkit/tests/capability_process.rs",
  "crates/flint-testkit/tests/false_success_audit.rs",
  "scripts/flint-accepted-flags.mjs",
  "scripts/flint-mine-corpus.mjs",
  "scripts/flint-mine-gaps.mjs",
  "scripts/flint-observed-unsupported-report.mjs",
  "scripts/publication-sanitize.mjs",
  "scripts/publication-safety.test.mjs",
  "scripts/shell-regions.mjs",
  "scripts/shell-regions.test.mjs",
];

async function existingFiles(root) {
  const absolute = path.join(REPO_ROOT, root);
  const files = [];
  async function walk(current) {
    let entries;
    try {
      entries = await readdir(current, { withFileTypes: true });
    } catch {
      return;
    }
    for (const entry of entries) {
      const child = path.join(current, entry.name);
      if (entry.isDirectory()) await walk(child);
      else if (entry.isFile()) files.push(child);
    }
  }
  await walk(absolute);
  return files;
}

function escapeRegExp(value) {
  return value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

function currentIdentityPatterns() {
  const values = new Set();
  try {
    values.add(os.userInfo().username);
  } catch {
    // Restricted CI may not expose userInfo().
  }
  for (const value of [process.env.USERNAME, process.env.USER, path.basename(os.homedir())]) {
    if (value) values.add(value);
  }
  return [...values]
    .filter((value) => value.length >= 3)
    .map((value) => new RegExp(`(?<![A-Za-z0-9_-])${escapeRegExp(value)}(?![A-Za-z0-9_-])`, "i"));
}

function machinePathPatterns(artifact) {
  const patterns = [
    /[A-Za-z]:[\\/]AI[\\/]/i,
    /[A-Za-z]:[\\/](?:code_dweller|\.codedweller)[\\/]/i,
  ];
  if (artifact) {
    patterns.push(
      /[A-Za-z]:[\\/]Users[\\/]/i,
      /(?:^|[\\/])(?:Users|home|private)[\\/][^\s"'<>|;&]+/i,
    );
  }
  return patterns;
}

function urlIsNeutral(url) {
  return /https?:\/\/(?:example\.invalid|localhost|127\.0\.0\.1)(?::\d+)?(?:[/?#]|$)/i.test(url);
}

function inspectJson(value, file, location, errors) {
  if (typeof value === "string") {
    if (location.endsWith(".sanitizedShape") || location.endsWith(".command") || location.endsWith(".example")) {
      if (value.length > MAX_PUBLIC_SNIPPET_LENGTH) {
        errors.push(`${file}:${location} exceeds ${MAX_PUBLIC_SNIPPET_LENGTH} characters`);
      }
    }
    if (location.endsWith(".sanitizedShape") && !/^(?:<sanitized-shape-[0-9a-f]{16}>|[a-z0-9._+-]+ <sanitized-arguments>)$/i.test(value)) {
      errors.push(`${file}:${location} is not a bounded normalized command shape`);
    }
    if (location.endsWith(".construct") || location.endsWith(".steer")) {
      if (value.length > MAX_PUBLIC_LABEL_LENGTH) {
        errors.push(`${file}:${location} exceeds ${MAX_PUBLIC_LABEL_LENGTH} characters`);
      }
    }
    return;
  }
  if (Array.isArray(value)) {
    value.forEach((entry, index) => inspectJson(entry, file, `${location}[${index}]`, errors));
    return;
  }
  if (value && typeof value === "object") {
    Object.entries(value).forEach(([key, entry]) => inspectJson(entry, file, `${location}.${key}`, errors));
  }
}

async function testSanitizerCoverage() {
  const cases = [
    ["API key assignment", `API_KEY=${"x".repeat(32)}`, "<TOKEN>"],
    ["authorization header", `Authorization: Bearer ${"y".repeat(32)}`, "<TOKEN>"],
    ["AWS access key", `AKIA${"A".repeat(16)}`, "<TOKEN>"],
    ["Stripe key", `sk_live_${"b".repeat(24)}`, "<TOKEN>"],
    ["GitHub token", `ghp_${"c".repeat(24)}`, "<TOKEN>"],
    ["GitLab token", `glpat-${"f".repeat(24)}`, "<TOKEN>"],
    ["refresh token", `refresh_token=${"d".repeat(24)}`, "<TOKEN>"],
    ["environment secret", `$env:API_TOKEN=${"e".repeat(24)}`, "<TOKEN>"],
    ["home-relative path", "%USERPROFILE%\\private-repo", "<USER_HOME>"],
    ["private URL", "https://private.example.invalid/secret", "<PRIVATE_URL>"],
    ["connection string", "jdbc:postgresql://db.internal.invalid:5432/app", "<PRIVATE_URL>"],
    ["Windows user path", "C:\\Users\\synthetic-user\\private-repo", "<LOCAL_PATH>"],
    ["generic POSIX path", "/opt/synthetic-private/project", "<LOCAL_PATH>"],
    ["email address", "synthetic-user@private.example.invalid", "<PRIVATE_EMAIL>"],
  ];
  for (const [name, raw, expected] of cases) {
    const sanitized = sanitizePublicationText(raw);
    assert(sanitized.includes(expected), `${name} was not redacted as ${expected}: ${sanitized}`);
    assert(!publicationSecretPatterns().some((pattern) => pattern.test(sanitized)), `${name} retained a credential-shaped value`);
    assert(sanitized.length <= MAX_PUBLIC_SNIPPET_LENGTH);
  }
}

async function main() {
  await testSanitizerCoverage();
  const artifactFiles = (await Promise.all(PUBLIC_ARTIFACT_ROOTS.map(existingFiles))).flat();
  const sourceFiles = SOURCE_FILES.map((file) => path.join(REPO_ROOT, file));
  const errors = [];

  for (const file of [...artifactFiles, ...sourceFiles]) {
    let text;
    try {
      text = await readFile(file, "utf8");
    } catch {
      continue;
    }
    const relative = path.relative(REPO_ROOT, file).replaceAll("\\", "/");
    for (const pattern of currentIdentityPatterns()) {
      if (pattern.test(text)) errors.push(`${relative} contains the current user identity`);
    }
    for (const pattern of machinePathPatterns(artifactFiles.includes(file))) {
      if (pattern.test(text)) errors.push(`${relative} contains a machine-specific path`);
    }
    if (artifactFiles.includes(file)) {
      for (const pattern of publicationSecretPatterns()) {
        if (pattern.test(text)) errors.push(`${relative} contains a credential-shaped value`);
      }
      for (const match of text.matchAll(/\bhttps?:\/\/[^\s"'<>|]+/gi)) {
        if (!urlIsNeutral(match[0])) errors.push(`${relative} contains a non-neutral URL`);
      }
      for (const match of text.matchAll(/\bAuthorization\s*[:=][^\r\n]+/gi)) {
        if (!/Authorization\s*[:=]\s*<TOKEN>/i.test(match[0])) {
          errors.push(`${relative} contains an Authorization value`);
        }
      }
      if (/\b(?:Bearer|Basic)\s+[A-Za-z0-9._~+/=-]{12,}\b/i.test(text)) {
        errors.push(`${relative} contains a bearer/basic credential value`);
      }
    }
    if (/\.json$/i.test(file)) {
      try {
        inspectJson(JSON.parse(text), relative, "$", errors);
      } catch (error) {
        errors.push(`${relative} is not valid JSON: ${error.message}`);
      }
    }
  }

  assert.deepEqual(errors, [], errors.join("\n"));
  console.log(`publication safety passed for ${artifactFiles.length} artifact file(s)`);
}

if (import.meta.main) await main();
