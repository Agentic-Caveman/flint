/**
 * Split a command shape into the regions a POSIX shell would actually expand,
 * and the regions that are inert text handed to another program.
 *
 * Why this exists
 * ---------------
 * A raw text search is not a demand census. Shell syntax appears constantly as
 * inert payload inside embedded languages, and counting those inflates a
 * capability gap with usage that never asked for the feature. Measured against
 * a raw search, `$1` looked like ~2,479 invocations of demand for positional
 * parameters and was almost entirely `$1` inside Python heredocs.
 *
 *   shell position            expanded
 *   "double quotes"           expanded
 *   'single quotes'           inert
 *   <<'D' … D   heredoc       inert   (quoted delimiter suppresses expansion)
 *   <<D   … D   heredoc       expanded
 *
 * Conservation
 * ------------
 * The first attempt at this silently dropped ~2,300 occurrences and its output
 * was unusable. Every character of the input therefore lands in exactly one of
 * `expanded`, `inert`, or `syntax` (the quotes and heredoc markers themselves),
 * and `assertConserved` proves it. A splitter that can lose data quietly is
 * worse than no splitter, because its numbers look authoritative.
 */

export function shellRegions(source) {
  const src = String(source ?? "");
  let expanded = "";
  let inert = "";
  let syntax = "";

  let i = 0;
  let quote = null;               // null | "'" | '"'
  const pending = [];             // heredocs announced on the current line
  let heredoc = null;             // { delim, expand, buffer }

  while (i < src.length) {
    const c = src[i];

    // Inside a heredoc body: consume whole lines until the delimiter line.
    if (heredoc) {
      let end = src.indexOf("\n", i);
      if (end === -1) end = src.length;
      const line = src.slice(i, end);
      if (line.trim() === heredoc.delim) {
        syntax += line;
        heredoc = null;
      } else {
        (heredoc.expand ? (expanded += line) : (inert += line));
      }
      if (end < src.length) { syntax += "\n"; }
      i = end + 1;
      continue;
    }

    if (quote === "'") {
      if (c === "'") { quote = null; syntax += c; } else { inert += c; }
      i++;
      continue;
    }
    if (quote === '"') {
      if (c === '"') { quote = null; syntax += c; } else { expanded += c; }
      i++;
      continue;
    }

    if (c === "'") { quote = "'"; syntax += c; i++; continue; }
    if (c === '"') { quote = '"'; syntax += c; i++; continue; }

    // Heredoc announcement: << or <<- then an optionally quoted delimiter.
    if (c === "<" && src[i + 1] === "<") {
      const m = src.slice(i + 2).match(
        /^-?[ \t]*(?:'([A-Za-z_][A-Za-z0-9_]*)'|"([A-Za-z_][A-Za-z0-9_]*)"|([A-Za-z_][A-Za-z0-9_]*))/,
      );
      if (m) {
        const quoted = m[1] !== undefined || m[2] !== undefined;
        pending.push({ delim: m[1] ?? m[2] ?? m[3], expand: !quoted });
        syntax += src.slice(i, i + 2 + m[0].length);
        i += 2 + m[0].length;
        continue;
      }
    }

    if (c === "\n" && pending.length) {
      syntax += c;
      heredoc = pending.shift();
      i++;
      continue;
    }

    expanded += c;
    i++;
  }

  return { expanded, inert, syntax };
}

/** Every input character lands in exactly one region. */
export function assertConserved(source) {
  const src = String(source ?? "");
  const { expanded, inert, syntax } = shellRegions(src);
  const total = expanded.length + inert.length + syntax.length;
  if (total !== src.length) {
    throw new Error(
      `shellRegions lost ${src.length - total} character(s): ` +
        `expanded=${expanded.length} inert=${inert.length} syntax=${syntax.length} input=${src.length}`,
    );
  }
  return { expanded, inert, syntax };
}

/**
 * Does `needle` appear where the shell would interpret it?
 * `needle` may be a string or a RegExp.
 */
export function inShellPosition(source, needle) {
  const { expanded } = shellRegions(source);
  return needle instanceof RegExp ? needle.test(expanded) : expanded.includes(needle);
}

/**
 * Tokenize the shell-position text into words, recording how each was quoted.
 *
 * `shellRegions` answers "would the shell expand this text", which is enough to
 * census syntax. It is not enough to recover an *argument*: concatenating the
 * regions loses position, and a command's operands may be single-quoted (inert)
 * while the command name is not.
 *
 * Heredoc bodies are skipped entirely — they are input, not arguments.
 *
 * This is a shell tokenizer only. It says where a word starts and ends and how
 * it was quoted; it does not parse the language inside that word. An awk
 * program recovered here still needs an awk census of its own.
 */
const BACKSLASH = String.fromCharCode(92);
const DOUBLE_QUOTE_ESCAPABLE = ['"', BACKSLASH, "$", "`"];

export function shellWords(source) {
  const src = String(source ?? "");
  const words = [];
  let current = null;                 // { text, quote }
  let i = 0;
  let quote = null;
  const pending = [];
  let heredoc = null;

  const push = () => { if (current) { words.push(current); current = null; } };
  // Depth of `$( … )` and backtick substitution. A newline inside one separates
  // commands *within* the substitution, but the substitution as a whole is a
  // single word of the enclosing command, so it must not end that command.
  let substitution = 0;
  let backtick = false;
  const lastWord = () => words[words.length - 1];
  // Whether a newline here would be redundant rather than separating.
  //
  // `&&` and `||` arrive as two single-character tokens, so the test has to read
  // the pair. And after a pipe no separator may be emitted at all: consumers
  // detect "reads a pipe" by looking at the immediately preceding word, and a
  // newline token between `|` and the next command would hide it.
  const continuedLine = () => {
    const previous = lastWord();
    if (current || !previous?.operator) return false;
    if (previous.text === "|") return true;              // `|` or the tail of `||`
    if (previous.text === ";") return true;              // already separated
    if (previous.text === "&") {
      const before = words[words.length - 2];
      // `&&` continues; a bare `&` backgrounds a command that is already whole.
      return Boolean(before?.operator) && before.text === "&";
    }
    return false;
  };
  const add = (ch, q) => {
    if (!current) current = { text: "", active: "", bare: "", quote: q };
    else if (q && !current.quote) current.quote = q;
    current.text += ch;
    // Two different projections, because the shell applies two different sets
    // of rules and a single "is it quoted" flag cannot answer both:
    //
    //   active  what parameter and command substitution still see.
    //           Single-quoted characters are inert; double-quoted are not.
    //   bare    what pathname expansion still sees. Globbing happens only
    //           outside quotes of either kind, so `"*.rs"` matches nothing
    //           while `*.rs` matches files.
    if (q !== "single") current.active += ch;
    if (!q) current.bare += ch;
  };
  // A character whose special meaning an unquoted backslash removed. It belongs
  // to the word's TEXT but to neither projection: it can no longer expand and
  // it can no longer glob.
  const addEscaped = (ch) => {
    if (!current) current = { text: "", active: "", bare: "", quote: null };
    current.text += ch;
  };

  while (i < src.length) {
    const c = src[i];

    if (heredoc) {
      let end = src.indexOf("\n", i);
      if (end === -1) end = src.length;
      if (src.slice(i, end).trim() === heredoc.delim) {
        heredoc = null;
        // The terminator's own newline ends the command that opened the
        // heredoc. Without this the line after `EOF` merged into it, so
        // `cat > f <<EOF … EOF` followed by `python f` read as one command.
        // Another pending heredoc means the command is not finished yet.
        if (!pending.length && end < src.length) {
          push();
          if (!continuedLine()) {
            words.push({ text: "\n", active: "\n", bare: "\n", quote: null, operator: true });
          }
        }
      }
      i = end + 1;
      continue;
    }
    if (quote === "'") {
      if (c === "'") quote = null; else add(c, "single");
      i++; continue;
    }
    if (quote === '"') {
      // Inside double quotes bash honours a backslash before `"`, `\`, `$` and
      // a backtick. Without this the splitter reads `grep "role\\": \\"tool\\""`
      // as closing its string at the first escaped quote, and every word after
      // it lands in the wrong segment -- which is how a `:` that never began a
      // command turned up as a builtin invocation.
      if (c === BACKSLASH && DOUBLE_QUOTE_ESCAPABLE.includes(src[i + 1])) {
        add(c, "double");
        add(src[i + 1], "double");
        i += 2; continue;
      }
      if (c === '"') quote = null; else add(c, "double");
      i++; continue;
    }
    if (c === "'") { quote = "'"; if (!current) current = { text: "", active: "", bare: "", quote: "single" }; i++; continue; }
    if (c === '"') { quote = '"'; if (!current) current = { text: "", active: "", bare: "", quote: "double" }; i++; continue; }

    if (c === "<" && src[i + 1] === "<") {
      const m = src.slice(i + 2).match(
        /^-?[ \t]*(?:'([A-Za-z_][A-Za-z0-9_]*)'|"([A-Za-z_][A-Za-z0-9_]*)"|([A-Za-z_][A-Za-z0-9_]*))/,
      );
      if (m) {
        pending.push({ delim: m[1] ?? m[2] ?? m[3] });
        push();
        i += 2 + m[0].length;
        continue;
      }
    }
    // A heredoc body begins at the newline after `<<WORD`, so that newline
    // belongs to the heredoc rather than to the command.
    if (c === "\n" && pending.length) { push(); heredoc = pending.shift(); i++; continue; }

    // Line continuation: an unquoted backslash immediately before a newline
    // removes both and the command carries on.
    if (c === BACKSLASH && src[i + 1] === "\n") { i += 2; continue; }

    // Substitution depth, tracked ONLY so the newline rule below can tell
    // whether it is inside `$( … )` or backticks. Deliberately does not touch
    // word splitting: how these characters group into words is unchanged from
    // before this correction, because that is not what is being corrected.
    if (c === "$" && src[i + 1] === "(") substitution++;
    else if (c === ")" && substitution) substitution--;
    else if (c === "`") backtick = !backtick;

    // A newline IS a command separator in the shell grammar, exactly like `;`.
    //
    // Treating it as ordinary whitespace merged consecutive commands:
    //
    //   printf 'a' > f
    //   cat f            ->  printf ["a", ">", "f", "cat", "f"]
    //
    // which lost the `cat` invocation and inflated `printf`'s argv. It does not
    // separate inside a quote or heredoc body (handled above), inside a command
    // substitution, or where the command is syntactically incomplete.
    if (c === "\n" && !substitution && !backtick) {
      push();
      if (!continuedLine()) {
        words.push({ text: "\n", active: "\n", bare: "\n", quote: null, operator: true });
      }
      i++; continue;
    }
    if (c === " " || c === "\t" || c === "\n") { push(); i++; continue; }

    if (c === "|" || c === ";" || c === "&") { push(); words.push({ text: c, active: c, bare: c, quote: null, operator: true }); i++; continue; }

    // Unquoted, a backslash escapes the next character, so `\\"` is a literal
    // quote and must not open a quoted region.
    // REV 3 REOPENING, criterion 3. Both characters used to be added with
    // `add(c, null)`, which put them in EVERY projection -- so an escaped star
    // left a star in `bare` and the mechanism scanner read it as pathname
    // expansion. In the shell an unquoted backslash REMOVES the special meaning
    // of the next character: an escaped star is a literal star, an escaped
    // dollar is not an expansion, an escaped bracket is not a bracket
    // expression.
    //
    // So the escaped character is inert for both projections, exactly as a
    // single-quoted character is. `text` is deliberately unchanged -- it is the
    // argv projection, and altering it would move proof keys and operand forms
    // far beyond this correction.
    if (c === BACKSLASH && i + 1 < src.length) {
      addEscaped(c);
      addEscaped(src[i + 1]);
      i += 2; continue;
    }
    add(c, null);
    i++;
  }
  push();
  return words;
}

/** Every `awk` invocation's program argument, with how it was quoted. */
export function awkPrograms(source) {
  const words = shellWords(source);
  const found = [];
  for (let i = 0; i < words.length; i++) {
    const w = words[i];
    if (w.operator) continue;
    const head = w.text.replace(/^.*[\/]/, "");
    if (head !== "awk") continue;
    // Skip flags and their values; the first remaining word is the program.
    let j = i + 1;
    while (j < words.length && !words[j].operator) {
      const t = words[j].text;
      if (t === "-F" || t === "-v" || t === "-f") { j += 2; continue; }
      if (t.startsWith("-") && t.length > 1) { j++; continue; }
      break;
    }
    if (j < words.length && !words[j].operator) found.push(words[j]);
  }
  return found;
}
