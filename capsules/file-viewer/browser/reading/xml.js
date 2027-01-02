// Reads the XML inside office files. Plain text in, plain objects out: nothing
// here touches a page, and nothing in a file can name another file to load.
//
// A document type declaration is refused. Office files never carry one, and it
// is the only way XML has to define names that grow when they are used.

import "../words.js";
const NAMED = { amp: "&", lt: "<", gt: ">", quot: "\"", apos: "'" };
export const MAX_DEPTH = 256;

export class DamagedFile extends Error {
  constructor(message = say("file-viewer.this_file_is_damaged")) {
    super(message);
    this.name = "DamagedFile";
  }
}

export function decodeEntities(text) {
  if (!text.includes("&")) return text;
  return text.replace(/&(#x[0-9a-fA-F]{1,6}|#[0-9]{1,7}|[a-zA-Z]+);/g, (whole, name) => {
    if (name[0] !== "#") return Object.hasOwn(NAMED, name) ? NAMED[name] : whole;
    const code = name[1] === "x" ? parseInt(name.slice(2), 16) : parseInt(name.slice(1), 10);
    return code > 0 && code <= 0x10ffff && !(code >= 0xd800 && code <= 0xdfff)
      ? String.fromCodePoint(code) : "";
  });
}

/** The name without its prefix: `w:p` is `p`. */
export function localName(name) {
  const at = name.indexOf(":");
  return at < 0 ? name : name.slice(at + 1);
}

// A word without a value is matched as well, and passed over in one step.
const ATTRIBUTE = /([^\s=/]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'))?/g;

function attributesOf(text) {
  const attributes = {};
  if (!text) return attributes;
  ATTRIBUTE.lastIndex = 0;
  for (let found = ATTRIBUTE.exec(text); found; found = ATTRIBUTE.exec(text)) {
    const said = found[2] ?? found[3];
    if (said !== undefined) attributes[found[1]] = decodeEntities(said);
  }
  return attributes;
}

/** The first of the wanted attributes, whatever prefix the file gave it. */
export function attribute(attributes, name) {
  if (Object.hasOwn(attributes, name)) return attributes[name];
  for (const key of Object.keys(attributes)) {
    if (localName(key) === name) return attributes[key];
  }
  return undefined;
}

// The end of a tag, past a ">" that stands inside a quoted value.
function endOfTag(source, from) {
  let quote = "";
  for (let at = from; at < source.length; at += 1) {
    const sign = source[at];
    if (quote) {
      if (sign === quote) quote = "";
    } else if (sign === "\"" || sign === "'") quote = sign;
    else if (sign === ">") return at;
  }
  throw new DamagedFile();
}

/**
 * Walks the text once and calls `open(name, attributes, empty)`, `close(name)`
 * and `text(words)`. `open` may return `false` to pass over everything inside.
 */
export function walk(source, { open = () => {}, close = () => {}, text = () => {} }) {
  const stack = [];
  let skip = 0;
  let at = 0;
  while (at < source.length) {
    const next = source.indexOf("<", at);
    const end = next < 0 ? source.length : next;
    if (end > at && !skip && stack.length) text(decodeEntities(source.slice(at, end)));
    if (next < 0) break;
    if (source.startsWith("<!--", next)) {
      const done = source.indexOf("-->", next + 4);
      if (done < 0) throw new DamagedFile();
      at = done + 3;
      continue;
    }
    if (source.startsWith("<![CDATA[", next)) {
      const done = source.indexOf("]]>", next + 9);
      if (done < 0) throw new DamagedFile();
      if (!skip && stack.length) text(source.slice(next + 9, done));
      at = done + 3;
      continue;
    }
    if (source[next + 1] === "?") {
      const done = source.indexOf("?>", next + 2);
      if (done < 0) throw new DamagedFile();
      at = done + 2;
      continue;
    }
    if (source[next + 1] === "!") throw new DamagedFile();
    const done = endOfTag(source, next + 1);
    if (source[next + 1] === "/") {
      const name = source.slice(next + 2, done).trim();
      if (stack.pop() !== name) throw new DamagedFile();
      if (skip) {
        skip -= 1;
        if (skip === 0) close(name);
      } else close(name);
    } else {
      const empty = source[done - 1] === "/";
      const inside = source.slice(next + 1, empty ? done - 1 : done);
      const gap = inside.search(/\s/);
      const name = gap < 0 ? inside : inside.slice(0, gap);
      if (!name) throw new DamagedFile();
      if (!skip) {
        const wanted = open(name, attributesOf(gap < 0 ? "" : inside.slice(gap)), empty);
        if (empty) close(name);
        else if (wanted === false) skip = 1;
      } else if (!empty) skip += 1;
      if (!empty) {
        stack.push(name);
        if (stack.length > MAX_DEPTH) throw new DamagedFile();
      }
    }
    at = done + 1;
  }
  if (stack.length) throw new DamagedFile();
}

/** The whole text as a tree of `{name, attributes, children}` and strings. */
export function tree(source) {
  const top = { name: "", attributes: {}, children: [] };
  const stack = [top];
  walk(source, {
    open(name, attributes) {
      const node = { name: localName(name), attributes, children: [] };
      stack[stack.length - 1].children.push(node);
      stack.push(node);
    },
    close() { stack.pop(); },
    text(words) { stack[stack.length - 1].children.push(words); },
  });
  return top;
}

export function child(node, name) {
  return node?.children.find((entry) => typeof entry !== "string" && entry.name === name);
}

export function children(node, name) {
  return node ? node.children.filter((entry) => typeof entry !== "string"
    && (name === undefined || entry.name === name)) : [];
}

/** Every node of that name anywhere inside, in the order of the file. */
export function* within(node, name) {
  for (const entry of children(node)) {
    if (entry.name === name) yield entry;
    yield* within(entry, name);
  }
}

/**
 * The nearest nodes of those names inside. What lies inside one of them is its
 * own affair: a box in a box, or a table in a table, comes once.
 */
export function* nearest(node, ...names) {
  for (const entry of children(node)) {
    if (names.includes(entry.name)) yield entry;
    else yield* nearest(entry, ...names);
  }
}

/** The rows of a table of the open format, with those of its heading. */
export function* tableRows(table) {
  for (const entry of children(table)) {
    if (entry.name === "table-row") yield entry;
    else if (["table-header-rows", "table-rows", "table-row-group"].includes(entry.name)) yield* tableRows(entry);
  }
}

export function wordsOf(node) {
  let words = "";
  for (const entry of node?.children || []) {
    words += typeof entry === "string" ? entry : wordsOf(entry);
  }
  return words;
}
