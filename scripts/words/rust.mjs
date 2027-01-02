// Reads a Rust file far enough to find the sentences in it: where each string
// stands, which call it belongs to, and whether only tests see it.
//
// A sentence is
//   - a text that is a whole sentence (a capital letter first, a stop at the end),
//   - a text that the command line prints,
//   - a text in a place that a person reads, such as a title or a label.
// A lower-case text without a stop is a diagnostic for a log or a test and may
// stand in the code. So may a line that begins with a name in brackets: a log.

const PRINTS = /^(?:print|println|eprint|eprintln)!$/;
// The key is their first argument; a text among their values is still a text.
const SAID = /^(?:say|told|said|tell|tell_error|counted)!$/;
const FORMATS = new Set([
  "format!", "bail!", "anyhow!", "format_args!", "print!", "println!", "eprint!", "eprintln!",
]);
// The format string is the second argument of these.
const FORMATS_SECOND = new Set(["write!", "writeln!", "ensure!"]);
// For developers and logs; nobody else reads these.
const INTERNAL = /^(?:trace|debug|info|warn|error|event|span|\w+_span|log|panic|unreachable|todo|unimplemented|assert|assert_eq|assert_ne|debug_assert|debug_assert_eq|debug_assert_ne|matches|env|option_env|include_str|include_bytes|include|stringify|bindgen|generate|compile_error|expect|expect_err|unwrap_or_else_panic|starts_with|ends_with|contains|strip_prefix|strip_suffix|split|split_once|rsplit_once|find|rfind|replace|replacen|trim_start_matches|trim_end_matches|parse_from_str|from_static|request_grant|matches_line|get|get_mut|pointer|header|insert_header|var|var_os|remove_var|set_var)!?$/;
// Fields and members that a person reads.
const READ = /^(?:title|label|labels|body|message|summary|detail|details|description|hint|copy|notice|subtitle|heading|caption|action_label|button|button_label|confirm_label|cancel_label|status_label|state_label|kind_label|display_name|note|prompt|placeholder|headline|explanation|advice|next_step|why)$/;

export function lexRust(source) {
  const tokens = [];
  let index = 0;
  const size = source.length;
  const push = (kind, start, end, text) => tokens.push({ kind, start, end, text });
  while (index < size) {
    const sign = source[index];
    if (/\s/.test(sign)) { index += 1; continue; }
    if (sign === "/" && source[index + 1] === "/") {
      let end = source.indexOf("\n", index);
      if (end < 0) end = size;
      const text = source.slice(index, end);
      push(/^\/\/[/!](?!\/)/.test(text) ? "doc" : "comment", index, end, text);
      index = end;
      continue;
    }
    if (sign === "/" && source[index + 1] === "*") {
      let depth = 1;
      let end = index + 2;
      while (end < size && depth) {
        if (source.startsWith("/*", end)) { depth += 1; end += 2; } else if (source.startsWith("*/", end)) { depth -= 1; end += 2; } else end += 1;
      }
      push("comment", index, end, source.slice(index, end));
      index = end;
      continue;
    }
    const raw = /^(b|c)?r(#*)"/.exec(source.slice(index, index + 12));
    if (raw) {
      const close = `"${raw[2]}`;
      const from = index + raw[0].length;
      const end = source.indexOf(close, from);
      if (end < 0) throw new Error("a raw string without an end");
      push(raw[1] ? "bytes" : "string", index, end + close.length, source.slice(from, end));
      tokens.at(-1).raw = true;
      index = end + close.length;
      continue;
    }
    if (sign === "\"" || (/[bc]/.test(sign) && source[index + 1] === "\"")) {
      const from = sign === "\"" ? index + 1 : index + 2;
      let end = from;
      while (end < size && source[end] !== "\"") end += source[end] === "\\" ? 2 : 1;
      if (end >= size) throw new Error("a string without an end");
      push(sign === "\"" ? "string" : "bytes", index, end + 1, unescaped(source.slice(from, end)));
      index = end + 1;
      continue;
    }
    if (sign === "'" || (sign === "b" && source[index + 1] === "'")) {
      const char = /^b?'(?:\\(?:u\{[0-9a-fA-F_]*\}|x..|.)|[^\\'])'/u.exec(source.slice(index, index + 16));
      if (char) { push("char", index, index + char[0].length, char[0]); index += char[0].length; continue; }
      const life = /^'\w+/.exec(source.slice(index, index + 64));
      push("life", index, index + (life?.[0].length || 1), life?.[0] || "'");
      index += life?.[0].length || 1;
      continue;
    }
    const word = /^(?:r#)?[A-Za-z_]\w*/.exec(source.slice(index, index + 200));
    if (word) { push("word", index, index + word[0].length, word[0]); index += word[0].length; continue; }
    const number = /^\d[\w]*(?:\.\d[\w]*)?/.exec(source.slice(index, index + 80));
    if (number) { push("number", index, index + number[0].length, number[0]); index += number[0].length; continue; }
    push("sign", index, index + 1, sign);
    index += 1;
  }
  return tokens;
}

function unescaped(text) {
  return text.replace(/\\(?:\r?\n\s*|u\{([0-9a-fA-F_]*)\}|x([0-9a-fA-F]{2})|([\s\S]))/g, (whole, unicode, byte, one) => {
    if (unicode !== undefined) return String.fromCodePoint(parseInt(unicode.replaceAll("_", ""), 16));
    if (byte !== undefined) return String.fromCharCode(parseInt(byte, 16));
    if (one === undefined) return "";
    return { n: "\n", r: "\r", t: "\t", 0: "\0", "\\": "\\", "'": "'", "\"": "\"" }[one] ?? one;
  });
}

const OPEN = { "(": ")", "[": "]", "{": "}" };

// Every string of the file with what stands around it.
export function stringsOf(source) {
  const tokens = lexRust(source).filter((token) => token.kind !== "comment");
  const found = [];
  const stack = [];
  // The end of the item that begins at `index`, attributes before it included.
  const itemEnd = (index) => {
    let depth = 0;
    for (let at = index; at < tokens.length; at += 1) {
      const { kind, text } = tokens[at];
      if (kind !== "sign") continue;
      if (text in OPEN) depth += 1;
      else if (")]}".includes(text)) {
        depth -= 1;
        // `mod x { }` and `fn x() { }` end here; `use {a, b};` goes on.
        if (!depth && text === "}" && !/^[;,)]$/.test(tokens[at + 1]?.text || "")) return at + 1;
        if (depth < 0) return at;
      } else if (!depth && (text === ";" || text === ",")) return at + 1;
    }
    return tokens.length;
  };
  let testUntil = -1;
  for (let at = 0; at < tokens.length; at += 1) {
    const token = tokens[at];
    if (token.kind === "doc") continue;
    if (token.kind === "sign" && token.text === "#") {
      let open = at + 1;
      const inner = tokens[open]?.text === "!";
      if (inner) open += 1;
      if (tokens[open]?.text === "[") {
        let depth = 0;
        let close = open;
        for (; close < tokens.length; close += 1) {
          if (tokens[close].kind !== "sign") continue;
          if (tokens[close].text === "[") depth += 1;
          else if (tokens[close].text === "]" && !(depth -= 1)) break;
        }
        const words = tokens.slice(open + 1, close).map((entry) => entry.text).join(" ");
        const testOnly = /^test$|:: test$|^(?:tokio|rstest)\b.*\btest\b|^should_panic|^ignore\b/.test(words)
          || (/^cfg \(/.test(words) && /\btest\b/.test(words) && !/not \( (?:any \( )?test\b/.test(words) && !/^cfg \( any\b/.test(words));
        if (testOnly && at >= testUntil) {
          if (inner) testUntil = tokens.length;
          else {
            let from = close + 1;
            while (tokens[from]?.text === "#" || tokens[from]?.kind === "doc") {
              if (tokens[from].kind === "doc") { from += 1; continue; }
              let level = 0;
              for (from += 1; from < tokens.length; from += 1) {
                if (tokens[from].text === "[" && tokens[from].kind === "sign") level += 1;
                else if (tokens[from].text === "]" && tokens[from].kind === "sign" && !(level -= 1)) break;
              }
              from += 1;
            }
            testUntil = itemEnd(from);
          }
        }
        for (let inside = open; inside <= close; inside += 1) {
          if (tokens[inside].kind === "string") {
            const before = tokens[inside - 1]?.text === "=" ? tokens[inside - 2]?.text : "";
            found.push({ ...tokens[inside], attribute: words, before, test: at < testUntil, calls: [], place: "attribute" });
          }
        }
        at = close;
        continue;
      }
    }
    if (token.kind === "sign" && token.text in OPEN) {
      let name = "";
      const before = tokens[at - 1];
      if (before?.text === "!" && tokens[at - 2]?.kind === "word") name = `${tokens[at - 2].text}!`;
      else if (token.text === "(" && before?.kind === "word") name = before.text;
      else if (token.text === "(" && before?.text === ">") name = "<>";
      const start = name.endsWith("!") ? pathStart(tokens, at - 2) : pathStart(tokens, at - 1);
      stack.push({ name, sign: token.text, at, start, argument: 0, field: fieldBefore(tokens, name ? start : at) });
      continue;
    }
    if (token.kind === "sign" && ")]}".includes(token.text)) { stack.pop(); continue; }
    if (token.kind === "sign" && token.text === "," && stack.length) { stack.at(-1).argument += 1; continue; }
    if (token.kind !== "string") continue;
    const inner = stack.at(-1);
    found.push({
      ...token,
      at,
      test: at < testUntil,
      calls: stack.filter((entry) => entry.name).map((entry) => entry.name),
      call: inner?.name || "",
      callAt: inner,
      argument: inner?.argument || 0,
      member: tokens[at + 1]?.text === ":" && tokens[at + 2]?.text !== ":",
      field: fieldBefore(tokens, at) || (inner ? stack.findLast((entry) => entry.field)?.field || "" : ""),
      branch: (tokens[at - 1]?.text === "{" && tokens[at + 1]?.text === "}")
        || (tokens[at - 1]?.text === "(" && /^unwrap_or$|^map_or$/.test(tokens[at - 2]?.text || "")) || /^(?:=>)$/.test(`${tokens[at - 2]?.text}${tokens[at - 1]?.text}`)
        || (tokens[at - 1]?.text === ">" && tokens[at - 2]?.text === "="),
    });
  }
  return { tokens, found };
}

function pathStart(tokens, at) {
  let start = at;
  while (tokens[start - 1]?.text === ":" && tokens[start - 2]?.text === ":" && tokens[start - 3]?.kind === "word") start -= 3;
  return start;
}

// `title: "…"`, `"title": "…"`, `title: Some("…")`, `title = "…"`.
function fieldBefore(tokens, at) {
  const before = tokens[at - 1];
  if (before?.text === ":" && tokens[at - 2]?.text !== ":" && (tokens[at - 2]?.kind === "word" || tokens[at - 2]?.kind === "string")) return tokens[at - 2].text;
  if (before?.text === "=" && tokens[at - 2]?.kind === "word" && tokens[at - 3]?.text === "let") return tokens[at - 2].text;
  if ((before?.text === "(" || before?.text === "&") && tokens[at - 2]?.kind === "word" && /^(?:Some|Ok|from|new|String)$/.test(tokens[at - 2].text)) return fieldBefore(tokens, pathStart(tokens, at - 2));
  return "";
}

const HOLE = /\{([A-Za-z_]\w*|\d+)?(:[^{}]*)?\}/g;
const plain = (text) => text.replaceAll("{{", "").replaceAll("}}", "").replace(HOLE, "");
const hasWord = (text) => /\p{L}{2}/u.test(plain(text));
export const isWholeSentence = (text) => {
  const core = text.trim();
  if (!/\s/.test(core) || !/\p{L}{2}/u.test(plain(core))) return false;
  if (!/^(?:["'“„(]?\p{Lu}|\{|[0-9])/u.test(core)) return false;
  return /[.!?…][)"'”“’]?$/u.test(core);
};
// Commands, addresses, JSON, code, markup: nothing to translate.
const isCode = (text) => {
  const core = text.trim();
  if (/^[a-z]+$/.test(core)) return false;
  return /^[<{[]+\s*["<]/.test(core) || /^(?:https?|elastos|did|data|blob):/.test(core) || /^[-\w./:@{}#$%=?&]+$/.test(core)
    || /^(?:SELECT|INSERT|GET|POST|HTTP|Bearer)\b/.test(core) || /<\/\w+>|<!doctype/i.test(core);
};

// `#[error("…")]` of an error type, and `#[command(about = "…")]` of the help.
export const isSaidAttribute = (entry) => !entry.test && entry.place === "attribute"
  && (/^error \(/.test(entry.attribute) ? isWholeSentence(entry.text)
    : /^(?:command|arg|value|clap) \(/.test(entry.attribute) && /^(?:about|help|long_about|long_help|after_help|before_help)$/.test(entry.before) && /\s/.test(entry.text));

const formatAt = (entry) => FORMATS.has(entry.call) ? entry.argument === 0 : FORMATS_SECOND.has(entry.call) && entry.argument === 1;

const PRINTED = /^(?:tell|tell_error|said|print|println|eprint|eprintln)!$/;
// `println!("Running: {}", if on { "yes" } else { "no" })`: the person reads "yes" too.
const isPrintedValue = (entry) => entry.branch && !entry.calls.includes("json!") && entry.calls.some((name) => PRINTED.test(name))
  && !(PRINTED.test(entry.call) && entry.argument === 0) && /\p{L}{2}/u.test(entry.text);

// In an app that draws its own screen every text that begins like one is read.
const drawn = (text) => /^[\s"“„(…·]*(?:\p{Lu}|\{)/u.test(text) || /^ \p{Ll}[^:]*[.?!]$/u.test(text);

// An error of a command that begins with a small letter is for a person when it
// says what to do: a command, an option, a second sentence, "; run …".
const ADVICE = /`[a-z]+ |\belastos [a-z]|(?:^|[\s"'`(])--[a-z]|[.] \p{Lu}|\n|[;,:] (?:add|run|use|retry|restart|choose|remove|start|stop|set|install|open|try|pass|keep|retain|select|check|move|create|give|ask|wait|sign|build|update)\b/u;
const RAISED = /^(?:anyhow!|bail!|ensure!|context|with_context)$/;
const raised = (entry) => (RAISED.test(entry.call) && !(entry.call === "ensure!" && entry.argument === 0))
  || (/^(?:format!|)$/.test(entry.call) && entry.calls.some((name) => RAISED.test(name)));

export function isSentence(entry, { printer = false, app = false, command = false, also = new Set() } = {}) {
  if (!entry.test && isPrintedValue(entry) && !isCode(entry.text)) return true;
  if (app && !entry.test && !entry.member && entry.place !== "attribute" && !SAID.test(entry.call) && !entry.calls.some((name) => INTERNAL.test(name)) && /^\p{Lu}\p{Ll}+$/u.test(entry.text.trim())) return true;
  if (entry.test || entry.member || (SAID.test(entry.call) && entry.argument === 0) || entry.place === "attribute" || !hasWord(entry.text) || isCode(entry.text)) return false;
  if (entry.calls.some((name) => INTERNAL.test(name))) return false;
  if (/^\s*\[[\w -]+\]/.test(entry.text)) return false;
  if (isWholeSentence(entry.text) || also.has(entry.text)) return true;
  if (app && drawn(entry.text)) return true;
  // A command prints its error as it is, also one without a stop.
  if (command && /^["'“„(]?\p{Lu}/u.test(entry.text) && /\S\s+\S/.test(entry.text)) return true;
  if (command && raised(entry) && ADVICE.test(entry.text)) return true;
  // What is printed itself; a name in one of its values is only looked up.
  if (printer && formatAt(entry) && entry.calls.some((name) => PRINTED.test(name))) return true;
  const core = entry.text.trim();
  if (READ.test(entry.field) && /^["'“„(]?\p{Lu}/u.test(core) && /\s/.test(core)) return true;
  return false;
}

// Words of an expression that say nothing about the value.
const SMALL = /^(?:self|crate|super|std|fmt|Some|None|Ok|Err|as|usize|u8|u16|u32|u64|i64|f64|format|format_args|if|else|match|unwrap_or|unwrap_or_else|unwrap_or_default|unwrap|map|map_or|and_then|join|display|as_str|as_ref|as_deref|to_string|to_owned|clone|cloned|copied|len|is_empty|is_some|is_none|trim|to_str|iter|into_iter|count|collect|concat|ref|mut|str|String|Vec|bold|green|dim|yellow|red|style|0|to_string_lossy|into|get|first|last|escape_debug|not|elastos_server|elastos_common|api|sources|keys|values|value|min|max|abs|div_ceil|is_ok|is_err|as_u64|as_i64|as_bool|as_array|as_object|Value|serde_json|json|saturating_sub|saturating_add|entry|item|payload)$/;

// "Could not open {}: {error:#}" with its arguments becomes
// { text: "Could not open {path}: {error}", values: "path = path, error = format_args!(…)" }.
export function namedSentence(text, given) {
  const named = new Map();
  const positional = [];
  for (const code of given) {
    const cut = /^([A-Za-z_]\w*)\s*=(?!=)\s*([\s\S]+)$/.exec(code);
    if (cut) named.set(cut[1], cut[2]); else positional.push(code);
  }
  const values = new Map();
  const nameOf = (code, taken) => {
    // `if status.runtime_running { … }` is about runtime_running.
    const about = (/^(?:if|match)\s+(?:let\s+[^=]+=\s*)?([^{]+)\{/.exec(code)?.[1] || code)
      .replace(/(?:\[|\bget\(|\bpointer\()\s*"\/?(?:[\w/]*\/)?([a-z]\w*)"\s*[\])]/g, " . $1 ").replace(/"(?:\\.|[^"\\])*"/g, "").replace(/\b(?:say|told)!\([^)]*\)/g, "").replace(/\|[^|]*\|/g, "").replace(/\?/g, "");
    const words = (about.match(/[A-Za-z_]\w*/g) || []).filter((word) => !SMALL.test(word) && !/^_+$/.test(word));
    let base = (words.at(-1) || "value").toLowerCase();
    if (/^[a-z]$/.test(base)) base = words.at(-2)?.toLowerCase() || "value";
    if (/^[a-z]$/.test(base)) base = "value";
    if (/^(?:type|match|move|loop|for|fn|in|where|use|mod|let|pub|impl|dyn|self|static|const|crate|by|one|other|ref|as|if|else|true|false|struct|enum|trait|return|while|break|continue|extern|super|unsafe|async|await|mut)$/.test(base)) base = `the_${base}`;
    let name = base;
    for (let index = 2; taken.has(name) && taken.get(name) !== code; index += 1) name = `${base}_${index}`;
    return name;
  };
  let next = 0;
  let broken = false;
  const made = text.replace(HOLE, (whole, name, spec = "") => {
    let code;
    if (name === undefined) { code = positional[next]; next += 1; } else if (/^\d+$/.test(name)) code = positional[Number(name)];
    else code = named.get(name) || name;
    if (code === undefined || /[*$]/.test(spec)) { broken = true; return whole; }
    const label = name && !/^\d+$/.test(name) ? name : nameOf(code, values);
    const full = spec ? `format_args!("{${spec}}", ${code})` : code;
    let said = label;
    for (let index = 2; values.has(said) && values.get(said) !== full; index += 1) said = `${label}_${index}`;
    values.set(said, full);
    return `{${said}}`;
  });
  if (broken) return null;
  return { text: made, values: [...values].map(([name, code]) => `${name} = ${code}`) };
}

function argumentsOf(source, tokens, open) {
  const parts = [];
  let depth = 0;
  let from = tokens[open].end;
  for (let at = open; at < tokens.length; at += 1) {
    const { kind, text, start } = tokens[at];
    if (kind !== "sign") continue;
    if (text in OPEN) depth += 1;
    else if (")]}".includes(text)) {
      depth -= 1;
      if (!depth) {
        const last = source.slice(from, start).trim();
        if (last) parts.push(last);
        return { parts, close: at };
      }
    } else if (text === "," && depth === 1) { parts.push(source.slice(from, start).trim()); from = tokens[at].end; }
  }
  return { parts, close: tokens.length - 1 };
}

// Rewrites a file: every sentence becomes say!("key") or, where the command
// line prints it, tell!("key", …). `keep` stores a sentence and gives its key.
export function takeRust(source, { printer = false, app = false, command = false, keep, doubt, except = new Set(), also = new Set() }) {
  const { tokens, found } = stringsOf(source);
  const edits = [];
  for (const entry of found) {
    if (entry.place === "attribute") {
      if (!isSaidAttribute(entry) || except.has(entry.text)) continue;
      if (/^error /.test(entry.attribute) && /[{}]/.test(entry.text)) { doubt?.({ why: "an error with a value", text: entry.text }); continue; }
      const said = `say!(${JSON.stringify(keep(entry.text))})`;
      edits.push({ start: entry.start, end: entry.end, text: /^error /.test(entry.attribute) ? `"{}", ${said}` : said });
      continue;
    }
    if (!isSentence(entry, { printer, app, command, also }) || except.has(entry.text)) continue;
    const isFormat = formatAt(entry);
    if (/\{\{|\}\}/.test(entry.text) && isFormat) { doubt?.({ why: "a sentence with braces", text: entry.text }); continue; }
    if (!isFormat) {
      // `{name}` may be a template that the code fills in; `{}` has no name to translate by.
      if (/\{\}/.test(entry.text)) { doubt?.({ why: "a template outside a format", text: entry.text }); continue; }
      const shown = entry.calls.some((name) => PRINTED.test(name)) && !SAID.test(entry.call);
      edits.push({ start: entry.start, end: entry.end, text: `${shown ? "told" : "say"}!(${JSON.stringify(keep(entry.text))})` });
      continue;
    }
    const { parts, close } = argumentsOf(source, tokens, entry.callAt.at);
    const first = FORMATS_SECOND.has(entry.call) ? 1 : 0;
    const made = namedSentence(entry.text, parts.slice(first + 1));
    if (!made) { doubt?.({ why: "a format that needs a hand", text: entry.text }); continue; }
    const prints = PRINTS.test(entry.call);
    const key = JSON.stringify(keep(prints ? made.text : made.text));
    const list = [prints ? key : `say!(${key})`, ...made.values].join(", ");
    if (prints) {
      const name = entry.call === "println!" ? "tell!" : entry.call === "eprintln!" ? "tell_error!" : null;
      const text = name ? `${name}(${list})` : `${entry.call}("{}", said!(${list}))`;
      edits.push({ start: tokens[entry.callAt.start].start, end: tokens[close].end, text });
    } else if (entry.call === "format!" && !made.values.length) {
      edits.push({ start: tokens[entry.callAt.start].start, end: tokens[close].end, text: `say!(${key}).to_string()` });
    } else {
      const from = entry.start;
      edits.push({ start: from, end: tokens[close].start, text: list });
    }
  }
  edits.sort((left, right) => left.start - right.start);
  let made = "";
  let at = 0;
  for (const edit of edits) {
    if (edit.start < at) { doubt?.({ why: "a sentence inside a sentence", text: source.slice(edit.start, edit.end).slice(0, 80) }); continue; }
    made += source.slice(at, edit.start) + edit.text;
    at = edit.end;
  }
  return made + source.slice(at);
}

const CALLS = /\b(say|told|said|tell|tell_error|counted)!\(\s*"([a-z][a-z0-9-]*\.[a-z0-9_]+)"/g;
export const rustKeys = (source, which = /./) => [...source.replace(/^\s*\/\/.*$/gm, "").matchAll(CALLS)].filter((match) => which.test(match[1])).map((match) => match[2]);

// The values that each tell!("key", name = value) gives.
export function namesGiven(source) {
  const tokens = lexRust(source).filter((token) => token.kind !== "comment");
  const given = [];
  for (let at = 0; at < tokens.length; at += 1) {
    if (tokens[at].kind !== "word" || !/^(?:tell|tell_error|said|counted)$/.test(tokens[at].text) || tokens[at + 1]?.text !== "!" || tokens[at + 3]?.kind !== "string") continue;
    const { parts } = argumentsOf(source, tokens, at + 2);
    const names = parts.slice(1).map((part) => /^([A-Za-z_]\w*)\s*=(?!=)/.exec(part)?.[1] || part);
    given.push({ key: tokens[at + 3].text, names: [...new Set(names)].sort() });
  }
  return given;
}

// ---- The help of the command line -------------------------------------------

// The doc comments that clap shows as help: { kind, short, long, start, end }.
export function helpOf(source) {
  const tokens = lexRust(source).filter((token) => token.kind !== "comment");
  const found = [];
  const skipAttribute = (at) => {
    let depth = 0;
    let index = at + 1;
    for (; index < tokens.length; index += 1) {
      if (tokens[index].kind !== "sign") continue;
      if (tokens[index].text === "[") depth += 1;
      else if (tokens[index].text === "]" && !(depth -= 1)) return index + 1;
    }
    return index;
  };
  for (let at = 0; at < tokens.length; at += 1) {
    if (tokens[at].text !== "#" || tokens[at + 1]?.text !== "[" || tokens[at + 2]?.text !== "derive") continue;
    const end = skipAttribute(at);
    const derived = tokens.slice(at + 3, end).map((token) => token.text);
    const kind = ["Subcommand", "ValueEnum", "Args", "Parser"].find((name) => derived.includes(name));
    if (!kind) continue;
    // The item begins at its first doc comment or attribute.
    let from = at;
    while (tokens[from - 1]?.kind === "doc") from -= 1;
    let index = from;
    const ownDocs = [];
    while (tokens[index].kind === "doc" || tokens[index].text === "#") {
      if (tokens[index].kind === "doc") { ownDocs.push(tokens[index]); index += 1; } else index = skipAttribute(index);
    }
    while (tokens[index].kind === "sign" ? tokens[index].text !== "{" && tokens[index].text !== ";" : true) index += 1;
    const isEnum = tokens.slice(from, index).some((token) => token.kind === "word" && token.text === "enum");
    if (ownDocs.length && !isEnum) found.push({ kind: "command", ...helpText(ownDocs) });
    if (tokens[index].text !== "{") continue;
    let depth = 0;
    let docs = [];
    let words = "";
    for (; index < tokens.length; index += 1) {
      const token = tokens[index];
      if (token.kind === "doc") { docs.push(token); continue; }
      if (token.text === "#" && token.kind === "sign") {
        const next = skipAttribute(index);
        words += ` ${source.slice(token.start, tokens[next - 1].end)}`;
        index = next - 1;
        continue;
      }
      if (docs.length && token.kind === "word") {
        const variant = isEnum && depth === 1;
        // clap shows nothing for a field that only holds other commands.
        const holds = !variant && /#\[command\([^\]]*\b(?:subcommand|flatten)\b/.test(words);
        const skipped = /#\[(?:arg|value)\([^\]]*\bskip\b/.test(words);
        if (!holds && !skipped) found.push({ kind: variant ? (kind === "ValueEnum" ? "value" : "command") : "arg", ...helpText(docs) });
      }
      docs = [];
      words = "";
      if (token.kind !== "sign") continue;
      if (token.text in OPEN) depth += 1;
      else if (")]}".includes(token.text) && !(depth -= 1)) break;
    }
  }
  return found;
}

// clap joins the lines of a paragraph; the short help is the first paragraph
// without its full stop.
function helpText(docs) {
  const lines = docs.map((token) => token.text.replace(/^\/\/[/!] ?/, "").trim());
  const paragraphs = lines.join("\n").split(/\n{2,}/).map((part) => part.replaceAll("\n", " ").trim()).filter(Boolean);
  const short = (paragraphs[0] || "").replace(/([^.])\.$/, "$1");
  return { short, long: paragraphs.length > 1 ? paragraphs.join("\n\n") : "", start: docs[0].start, end: docs.at(-1).end };
}

export function takeHelp(source, keep) {
  let made = "";
  let at = 0;
  for (const entry of helpOf(source).sort((left, right) => left.start - right.start)) {
    const names = entry.kind === "command" ? ["about", "long_about"] : ["help", "long_help"];
    const list = [`${names[0]} = say!(${JSON.stringify(keep(entry.short))})`];
    if (entry.long) list.push(`${names[1]} = say!(${JSON.stringify(keep(entry.long))})`);
    made += `${source.slice(at, entry.start)}#[${entry.kind}(${list.join(", ")})]`;
    at = entry.end;
  }
  return made + source.slice(at);
}
