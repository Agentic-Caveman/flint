import os from "node:os";

export const MAX_PUBLIC_SNIPPET_LENGTH = 240;
export const MAX_PUBLIC_LABEL_LENGTH = 120;

const SECRET_NAME =
  "(?:api[_-]?key|access[_-]?token|refresh[_-]?token|id[_-]?token|client[_-]?secret|secret|password|passwd|credential|authorization)";

function escapeRegExp(value) {
  return value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

function currentIdentityPatterns() {
  const values = new Set();
  try {
    values.add(os.userInfo().username);
  } catch {
    // Some restricted CI environments do not expose userInfo().
  }
  for (const value of [process.env.USERNAME, process.env.USER, os.homedir().split(/[\\/]/).pop()]) {
    if (value) values.add(value);
  }
  return [...values]
    .filter((value) => value.length >= 3)
    .sort((left, right) => right.length - left.length)
    .map((value) => new RegExp(`(?<![A-Za-z0-9_-])${escapeRegExp(value)}(?![A-Za-z0-9_-])`, "gi"));
}

function collapseHeredocBodies(value) {
  const lines = String(value ?? "").split(/\r?\n/);
  const result = [];
  let terminator = null;
  for (const line of lines) {
    if (terminator !== null) {
      if (line.trim() === terminator) {
        result.push(terminator);
        terminator = null;
      }
      continue;
    }
    result.push(line);
    const match = /<<-?\s*['"]?([A-Za-z_][A-Za-z0-9_]*)['"]?/.exec(line);
    if (match) {
      result.push("<HEREDOC>");
      terminator = match[1];
    }
  }
  return result.join("\n");
}

function redactSecretAssignments(value) {
  let result = value;
  const assignment = new RegExp(
    `(\\b${SECRET_NAME}\\b\\s*[:=]\\s*)(?:"[^"\\r\\n]*"|'[^'\\r\\n]*'|[^\\s,;&|}]+)`,
    "gi",
  );
  result = result.replace(assignment, "$1<TOKEN>");

  const environmentAssignment =
    /((?:\$env:|export\s+|set\s+)?[A-Z][A-Z0-9_]*(?:TOKEN|SECRET|KEY|PASSWORD|PASSWD|CREDENTIAL)[A-Z0-9_]*\s*=\s*)(?:"[^"\r\n]*"|'[^'\r\n]*'|[^\s,;&|}]+)/gi;
  return result.replace(environmentAssignment, "$1<TOKEN>");
}

function redactKnownTokens(value) {
  return value
    .replace(/-----BEGIN [^-]+PRIVATE KEY-----[\s\S]*?-----END [^-]+PRIVATE KEY-----/gi, "<PRIVATE_KEY>")
    .replace(/\b(?:AKIA|ASIA)[0-9A-Z]{16}\b/g, "<TOKEN>")
    .replace(/\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}\b/gi, "<TOKEN>")
    .replace(/\bgithub_pat_[A-Za-z0-9_]{20,}\b/gi, "<TOKEN>")
    .replace(/\b(?:glpat|gldt|glrt|glcbt|glptt)-[A-Za-z0-9_-]{16,}\b/gi, "<TOKEN>")
    .replace(/\b(?:sk|pk|rk)_(?:live|test)_[A-Za-z0-9_-]{8,}\b/gi, "<TOKEN>")
    .replace(/\bsk-(?:proj-|ant-)?[A-Za-z0-9_-]{16,}\b/gi, "<TOKEN>")
    .replace(/\b(?:xox[baprs])-[A-Za-z0-9-]{16,}\b/gi, "<TOKEN>")
    .replace(/\b(?:npm|pypi)_[A-Za-z0-9_-]{16,}\b/gi, "<TOKEN>")
    .replace(/\bAIza[0-9A-Za-z_-]{20,}\b/g, "<TOKEN>")
    .replace(/\beyJ[A-Za-z0-9_-]+\.[A-Za-z0-9._-]+\.[A-Za-z0-9._-]+\b/g, "<TOKEN>")
    .replace(/\b(?:Bearer|Basic)\s+[A-Za-z0-9._~+/=-]{12,}\b/gi, "$1 <TOKEN>");
}

function redactPrivateLocations(value) {
  return value
    .replace(/\b(?:jdbc:)?(?:postgres(?:ql)?|mysql|mariadb|mongodb(?:\+srv)?|redis|amqps?|sqlserver):\/\/[^\s"'<>|]+/gi, "<PRIVATE_URL>")
    .replace(/\b(?:https?|ssh|wss?):\/\/[^\s"'<>|]+/gi, "<PRIVATE_URL>")
    .replace(/(?:[A-Za-z]:[\\/]|\\\\)[^\s"'<>|;&]+/g, "<LOCAL_PATH>")
    .replace(/(^|[\s"'(=])(?:\$env:|\$)?%?(?:USERPROFILE|HOME|TEMP)%?[\\/][^\s"'<>|;&]+/gi, "$1<USER_HOME>")
    .replace(/~[\\/][^\s"'<>|;&]+/g, "<USER_HOME>")
    .replace(/(^|[\s"'(=])\/(?!\/)[^\s"'<>|;&]+/g, "$1<LOCAL_PATH>")
    .replace(/\b(?:localhost|127\.0\.0\.1|0\.0\.0\.0)(?::\d+)?\b/gi, "<LOCAL_HOST>");
}

export function truncatePublicText(value, maxLength = MAX_PUBLIC_SNIPPET_LENGTH) {
  const text = String(value ?? "").replace(/[\u0000-\u0008\u000B\u000C\u000E-\u001F]/g, " ");
  if (text.length <= maxLength) return text;
  const suffix = "…<TRUNCATED>";
  return `${text.slice(0, Math.max(0, maxLength - suffix.length))}${suffix}`;
}

export function sanitizePublicationText(value, { maxLength = MAX_PUBLIC_SNIPPET_LENGTH } = {}) {
  let result = collapseHeredocBodies(value).replace(/\r?\n/g, " ");
  result = redactKnownTokens(result);
  result = redactSecretAssignments(result);
  result = redactPrivateLocations(result);
  result = result.replace(/[\w.+-]+@[\w.-]+\.[A-Za-z]{2,}/g, "<PRIVATE_EMAIL>");
  for (const pattern of currentIdentityPatterns()) result = result.replace(pattern, "<USER>");
  return truncatePublicText(result.replace(/[ \t]+/g, " ").trim(), maxLength);
}

export function sanitizePublicLabel(value) {
  return sanitizePublicationText(value, { maxLength: MAX_PUBLIC_LABEL_LENGTH });
}

export function publicationSecretPatterns() {
  return [
    /-----BEGIN [^-]+PRIVATE KEY-----/i,
    /\b(?:AKIA|ASIA)[0-9A-Z]{16}\b/i,
    /\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}\b/i,
    /\bgithub_pat_[A-Za-z0-9_]{20,}\b/i,
    /\b(?:glpat|gldt|glrt|glcbt|glptt)-[A-Za-z0-9_-]{16,}\b/i,
    /\b(?:sk|pk|rk)_(?:live|test)_[A-Za-z0-9_-]{8,}\b/i,
    /\bsk-(?:proj-|ant-)?[A-Za-z0-9_-]{16,}\b/i,
    /\b(?:xox[baprs])-[A-Za-z0-9-]{16,}\b/i,
    /\b(?:npm|pypi)_[A-Za-z0-9_-]{16,}\b/i,
    /\bAIza[0-9A-Za-z_-]{20,}\b/i,
    /\beyJ[A-Za-z0-9_-]+\.[A-Za-z0-9._-]+\.[A-Za-z0-9._-]+\b/i,
    /\b(?:Bearer|Basic)\s+[A-Za-z0-9._~+/=-]{12,}\b/i,
  ];
}
