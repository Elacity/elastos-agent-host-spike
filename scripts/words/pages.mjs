// Finds the sentences in the files of a page, and moves them into words/.
// Used by scripts/words.mjs. It reads JavaScript with the parser that Node
// itself carries, so nothing has to be installed.
import { createRequire } from "node:module";

const internal = createRequire(import.meta.url);
let parser = null;
let walk = null;
function tools() {
  if (!parser) {
    // Needs `node --expose-internals`; scripts/words.mjs starts itself so.
    parser = internal("internal/deps/acorn/acorn/dist/acorn");
    walk = internal("internal/deps/acorn/acorn-walk/dist/walk");
  }
  return { parser, walk };
}

export const SEEN_ATTRIBUTES = [
  "title", "aria-label", "aria-description", "aria-valuetext", "aria-roledescription", "placeholder", "alt",
];
const SEEN = new Set(SEEN_ATTRIBUTES);
// Properties and arguments that only the program reads.
const QUIET_CALLS = new Set([
  "querySelector", "querySelectorAll", "closest", "matches", "getElementById", "getElementsByClassName",
  "getElementsByTagName", "createElement", "createElementNS", "addEventListener", "removeEventListener",
  "getAttribute", "hasAttribute", "removeAttribute", "toggleAttribute", "getPropertyValue", "setProperty",
  "removeProperty", "matchMedia", "getItem", "setItem", "removeItem", "RegExp", "Symbol", "supports",
  "importKey", "getContext", "canPlayType", "require", "import", "CustomEvent", "Event", "KeyboardEvent", "DOMException",
  "execCommand", "setRequestHeader", "getResponseHeader", "warn", "debug", "info", "assert", "postMessage",
  "requestIdleCallback", "TextDecoder", "DateTimeFormat", "NumberFormat", "Segmenter", "define", "mark", "measure",
  "canParse", "requireValue", "getModifierState",
]);
const QUIET_OBJECTS = new Set(["console", "classList", "searchParams", "headers", "localStorage", "sessionStorage", "Reflect", "JSON"]);
const QUIET_PROPERTIES = new Set([
  "className", "id", "type", "src", "href", "role", "cssText", "rel", "target", "schema", "code", "kind", "method",
  "transition", "transform", "font", "fontFamily", "gridTemplateColumns", "animation", "sandbox", "allow",
  "filter", "backdropFilter", "background", "border", "boxShadow", "maskImage", "clipPath", "padding", "margin", "inset",
]);
const SEEN_PROPERTIES = new Set([
  "textContent", "innerText", "title", "placeholder", "ariaLabel", "alt", "label", "message", "text", "detail",
  "heading", "body", "note", "hint", "copy", "description", "caption", "summary", "subtitle", "eyebrow",
  "confirmLabel", "cancelLabel", "notice", "help", "actionLabel", "emptyText", "footerNote", "lead",
]);

const CAPITAL = /^[A-Z][a-z]+(?:[’'][a-z]+)?(?:-[A-Za-z]+)*(?:[.!?:…]|\.\.\.)?$/;

// Whether a person would read this text. `place` says where it stands.
export function isSentence(text, place, technical) {
  const plain = text.replace(/\{\}/g, " ").trim();
  if (!/\p{L}{2}/u.test(plain)) return false;
  if (technical.has(text) || technical.has(plain)) return false;
  if (/^(?:https?|elastos|localhost|data|blob|wss?|mailto):/.test(plain) || /^<\{\}/.test(text)) return false;
  if (!/\s/.test(text.trim())) {
    // One word, or an address with values in it.
    if (place === "class" || /[/_=]/.test(plain)) return false;
    if (CAPITAL.test(plain)) return true;
    return place === "seen" && /^[a-z]+(?:[.!?:…]|\.\.\.)?$/.test(plain) && !/\{\}/.test(text.trim());
  }
  if (place === "class") return false;
  const parts = plain.split(/\s+/);
  // Lists of class names, keys and roles.
  if (parts.every((part) => /^[a-z0-9]+(?:[-_:][a-z0-9]+)+$/.test(part) || /^[.#[>+~*]/.test(part))) return false;
  if (/^(?:[a-z0-9_-]+ )*[a-z0-9]+(?:--?[a-z0-9]+)+$/.test(plain) && parts.filter((part) => /[-_]/.test(part)).length * 2 >= parts.length) return false;
  if (/^[\d.\s%a-z-]*(?:\d(?:px|ms|s|fr|em|vh|vw|deg|%))/.test(plain) && !/[.!?]$/.test(plain)) return false;
  if (/^(?:var|calc|min|max|clamp|rgba?|hsla?|translate\w*|scale|linear-gradient|repeat|minmax|url|env)\(/.test(plain)) return false;
  // The path of a drawing. One plain look: nested repeats never ended for "…zM…".
  if (/^[MmLlHhVvCcSsQqTtAaZz\d\s.,-]+$/.test(plain) && /\d/.test(plain) && !/[a-y]{2}/i.test(plain)) return false;
  if (/^[.#[:]/.test(plain) && !/^\.\.\./.test(plain)) return false;
  return true;
}

// Keys of a keyboard, when a program asks which one was pressed.
const KEY_NAME = /^(?:Escape|Enter|Tab|Home|End|Backspace|Delete|Space|Alt|Shift|Control|Meta|Arrow\w*|Page\w*)$/;
// Attributes that a program puts into a tag it writes.
const ATTRIBUTES_ONLY = /^\s*(?:[a-zA-Z][\w:-]*(?:="[^"]*"|='[^']*'|(?=\s|$))\s*)+$/;

const MARKUP = /<\/?[a-zA-Z][^<>]*>|<\/?[a-z][a-z0-9-]*(?:\s|$)|\/>/;
const slot = (index) => String.fromCodePoint(0xe000 + index);
const SLOT = /[\ue000-\uefff]/g;
const isSlot = (sign) => sign >= "\ue000" && sign <= "\uefff";

// Tags that stand inside a sentence. Their place in it differs from language
// to language, so the sentence keeps them.
const INLINE = /^<\/?(?:strong|b|em|i|code|kbd|bdi|small|mark)(?:\s[^<>]*)?\/?>/;

// Joins the texts of one sentence that such tags divide.
function joinedPieces(html, pieces) {
  const made = [];
  for (const piece of pieces) {
    const last = made[made.length - 1];
    if (piece.place === "text" && last?.place === "text") {
      let between = html.slice(last.end, piece.start);
      let tags = 0;
      for (let tag = INLINE.exec(between.trimStart())?.[0]; tag; tag = INLINE.exec(between.trimStart())?.[0]) {
        between = between.trimStart().slice(tag.length);
        tags += 1;
      }
      if (tags && !between.trim()) { last.end = piece.end; continue; }
    }
    made.push({ ...piece });
  }
  return made.map((piece) => {
    if (piece.place !== "text") return piece;
    // A tag that opens or closes inside the piece belongs to it as a whole.
    let { start, end } = piece;
    const inside = html.slice(start, end);
    const opened = (inside.match(/<[a-z][^<>]*>/g) || []).filter((tag) => INLINE.test(tag)).length;
    const closed = (inside.match(/<\/[a-z][^<>]*>/g) || []).length;
    if (closed > opened) {
      const before = /(<[a-z]+(?:\s[^<>]*)?>\s*)$/.exec(html.slice(0, start));
      if (before && INLINE.test(before[1])) start -= before[1].length;
    } else if (opened > closed) {
      const after = /^\s*<\/[a-z]+>/.exec(html.slice(end));
      if (after && INLINE.test(after[0].trim())) end += after[0].length;
    }
    return { ...piece, start, end };
  });
}

// Cuts markup into the pieces a person sees: texts, and some attributes.
// Returns [{ start, end, place }] in `html`.
export function seenInMarkup(html, whole = true) {
  const pieces = piecesOf(html);
  return whole ? joinedPieces(html, pieces) : pieces;
}

function piecesOf(html) {
  const found = [];
  let at = 0;
  let skip = "";
  while (at < html.length) {
    if (html.startsWith("<!--", at)) {
      const end = html.indexOf("-->", at);
      at = end < 0 ? html.length : end + 3;
      continue;
    }
    if (html[at] === "<" && /[a-zA-Z/!]/.test(html[at + 1] || "")) {
      let index = at + 1;
      let quote = "";
      while (index < html.length && (quote || html[index] !== ">")) {
        if (quote) { if (html[index] === quote) quote = ""; }
        else if (html[index] === "\"" || html[index] === "'") quote = html[index];
        index += 1;
      }
      const tag = html.slice(at, index + 1);
      const name = /^<\/?([a-zA-Z][a-zA-Z0-9-]*)/.exec(tag)?.[1]?.toLowerCase() || "";
      const attribute = /\s([a-zA-Z][a-zA-Z0-9:-]*)\s*=\s*("([^"]*)"|'([^']*)')/g;
      for (let match = attribute.exec(tag); match; match = attribute.exec(tag)) {
        const value = match[3] ?? match[4];
        const from = at + match.index + match[0].length - 1 - value.length;
        const seen = SEEN.has(match[1].toLowerCase())
          || (match[1] === "label" && /^(?:option|optgroup|track)$/.test(name))
          || (match[1] === "content" && name === "meta" && /name=["'](?:description|application-name|apple-mobile-web-app-title)["']/.test(tag));
        if (seen) found.push({ start: from, end: from + value.length, place: match[1].toLowerCase(), tag: at });
      }
      if (/^(?:script|style|svg)$/.test(name)) {
        if (tag.startsWith("</")) skip = "";
        else if (!tag.endsWith("/>")) skip = name;
      }
      at = index + 1;
      continue;
    }
    let end = html.indexOf("<", at + 1);
    while (end >= 0 && !/[a-zA-Z/!]/.test(html[end + 1] || "")) end = html.indexOf("<", end + 1);
    if (end < 0) end = html.length;
    if (!skip) {
      const text = html.slice(at, end);
      const lead = /^\s*/.exec(text)[0].length;
      const tail = /\s*$/.exec(text)[0].length;
      if (lead < text.length) found.push({ start: at + lead, end: end - tail, place: "text" });
    }
    at = end;
  }
  return found;
}

const NAMED_AFTER_ARGUMENT = /^(?:escape\w*|esc|html|String|Number|shown\w*|safe\w*|read\w*|clean\w*|format\w*|trim|toString|text|quote|encode\w*|decode\w*|human\w*|short\w*|toLocaleString|again)$/;
export function nameOf(node) {
  if (!node) return "value";
  switch (node.type) {
    case "Identifier":
      if (node.name === "undefined") return "value";
      return /^[A-Z][A-Z0-9_]+$/.test(node.name) ? node.name.toLowerCase() : node.name;
    case "MemberExpression":
      if (node.computed) return nameOf(node.object);
      if (node.property.name === "length" || node.property.name === "size") return "count";
      return node.property.name;
    case "CallExpression": {
      const callee = node.callee;
      const own = callee.type === "MemberExpression" ? callee.property.name : callee.name;
      if (own === "again" && node.arguments[0]) return nameOf(node.arguments[0]);
      if (callee.type === "MemberExpression" && (NAMED_AFTER_ARGUMENT.test(own) || /^(?:slice|replace|replaceAll|toUpperCase|toLowerCase|toFixed|padStart|get|join|map|filter|charAt)$/.test(own))) {
        if (/^(?:shown|escape|format)/.test(own) && node.arguments[0]) return nameOf(node.arguments[0]);
        return nameOf(callee.object);
      }
      if (own && NAMED_AFTER_ARGUMENT.test(own) && node.arguments[0]) return nameOf(node.arguments[0]);
      return (own || "value").replace(/^(?:get|format|describe|current)(?=[A-Z])/, "").replace(/^./, (sign) => sign.toLowerCase());
    }
    case "LogicalExpression": return nameOf(node.left);
    case "ConditionalExpression": return nameOf(node.consequent.type === "Literal" ? node.alternate : node.consequent);
    case "AwaitExpression": case "UnaryExpression": return nameOf(node.argument);
    case "ChainExpression": return nameOf(node.expression);
    case "BinaryExpression": return nameOf(node.left.type === "Literal" ? node.right : node.left);
    default: return "value";
  }
}

const isText = (node) => (node.type === "Literal" && typeof node.value === "string") || node.type === "TemplateLiteral"
  || (node.type === "BinaryExpression" && node.operator === "+" && (isText(node.left) || isText(node.right)));

// A text as parts: { text } or { node }. A sum joins its parts.
function partsOf(node) {
  if (node.type === "Literal" && typeof node.value === "string") return [{ text: node.value }];
  if (node.type === "TemplateLiteral") {
    const parts = [];
    node.quasis.forEach((quasi, index) => {
      if (quasi.value.cooked) parts.push({ text: quasi.value.cooked });
      if (node.expressions[index]) parts.push({ node: node.expressions[index] });
    });
    return parts;
  }
  if (isText(node)) return [...partsOf(node.left), ...partsOf(node.right)];
  return [{ node }];
}
const joined = (parts) => parts.map((part) => part.text ?? "{}").join("");

export function parse(source) {
  const { parser: acorn } = tools();
  const options = { ecmaVersion: "latest", allowHashBang: true, allowReturnOutsideFunction: true };
  try {
    return acorn.parse(source, { ...options, sourceType: "module" });
  } catch {
    return acorn.parse(source, { ...options, sourceType: "script" });
  }
}

function placeOf(node, chain) {
  let child = node;
  for (let index = chain.length - 1; index >= 0; index -= 1) {
    const parent = chain[index];
    switch (parent.type) {
      case "ImportDeclaration": case "ExportNamedDeclaration": case "ExportAllDeclaration": case "ImportExpression": return "quiet";
      case "ExpressionStatement": return parent.directive ? "quiet" : "open";
      case "Property":
        if (parent.key === child && !parent.computed) return "quiet";
        if (parent.key.type === "Identifier" || parent.key.type === "Literal") {
          const name = String(parent.key.name ?? parent.key.value);
          if (QUIET_PROPERTIES.has(name)) return "quiet";
          if (SEEN_PROPERTIES.has(name) || SEEN.has(name)) return "seen";
        }
        return "open";
      case "MemberExpression": if (parent.property === child) return "quiet"; child = parent; continue;
      case "BinaryExpression":
        if (/^[!=]==?$/.test(parent.operator)) return "compared";
        if (parent.operator === "in") return "quiet";
        child = parent; continue;
      case "SwitchCase": return parent.test === child ? "compared" : "open";
      case "ArrayExpression": {
        // ["Home", "End"].includes(event.key) asks which key was pressed.
        const asks = chain[index - 1]?.object === parent && chain[index - 1].property.name === "includes" ? chain[index - 2] : null;
        return /^(?:key|code)$/.test(asks?.arguments?.[0]?.property?.name || "") ? "compared" : "open";
      }
      case "AssignmentExpression": {
        const target = parent.left.type === "MemberExpression" ? parent.left.property.name || parent.left.property.value : "";
        if (parent.left.type === "MemberExpression" && (parent.left.object.property?.name === "style" || parent.left.object.property?.name === "dataset")) return "quiet";
        if (QUIET_PROPERTIES.has(target)) return "quiet";
        return SEEN_PROPERTIES.has(target) ? "seen" : "open";
      }
      case "CallExpression": case "NewExpression": {
        if (parent.callee === child) { child = parent; continue; }
        const callee = parent.callee;
        const name = callee.type === "MemberExpression" ? callee.property.name : callee.name;
        const owner = callee.type === "MemberExpression" ? callee.object.property?.name || callee.object.name : "";
        const position = parent.arguments.indexOf(child);
        if (name === "again" && owner === "say") return "open";
        if (name === "say" || (owner === "say" && /^(?:parts|english)$/.test(name))) return position === 0 ? "key" : "open";
        if (QUIET_OBJECTS.has(owner) || QUIET_CALLS.has(name)) return "quiet";
        if (/^(?:includes|startsWith|endsWith|indexOf|has|test|split|replaceAll|replace)$/.test(name || "") && position === 0) return "compared";
        if (name === "setAttribute") {
          if (position === 0) return "quiet";
          const attribute = parent.arguments[0];
          if (attribute.type === "Literal") return SEEN.has(attribute.value) ? "seen" : "quiet";
        }
        if (name === "fetch" && position === 0) return "quiet";
        return "open";
      }
      case "TaggedTemplateExpression": return "quiet";
      case "ConditionalExpression": if (parent.test === child) return "open"; child = parent; continue;
      case "LogicalExpression": case "TemplateLiteral": case "ChainExpression": case "AwaitExpression": child = parent; continue;
      default: return "open";
    }
  }
  return "open";
}

const KEY = /^[a-z][a-z0-9-]*\.[a-z0-9_]+$/;
const isSay = (callee) => (callee.type === "Identifier" && callee.name === "say")
  || (callee.type === "MemberExpression" && callee.object.name === "words" && callee.property.name === "say")
  || (callee.type === "MemberExpression" && callee.object.name === "say" && /^(?:parts|english)$/.test(callee.property.name));

// The text of an error stays English until a person reads it, because the
// program compares such texts. So does a part between two such comments:
//   /* words: english */  ...  /* words: person */
const MAKES_AN_ERROR = /(?:Error|Fail|Failure|Fault|Refusal)$|^(?:fail|fault|refuse|reject|refused|invalid)$/;
function staysEnglish(source, node, chain) {
  const mark = Math.max(source.lastIndexOf("/* words: english */", node.start), source.lastIndexOf("// words: english\n", node.start));
  if (mark >= 0 && mark > source.lastIndexOf("/* words: person */", node.start)) return true;
  // A text that is held against a message is held against its English.
  const ofAMessage = (other) => /\b(?:message|detail|error)\b/.test(source.slice(other.start, other.end)) && !/textContent/.test(source.slice(other.start, other.end));
  let child = node;
  for (let index = chain.length - 1; index >= 0; index -= 1) {
    const parent = chain[index];
    if (parent.type === "BinaryExpression" && /^[!=]==?$/.test(parent.operator)) return ofAMessage(parent.left === child ? parent.right : parent.left);
    if (parent.type === "CallExpression" && /^(?:includes|startsWith|endsWith)$/.test(parent.callee.property?.name || "")) {
      return ofAMessage(parent.callee.object === child || parent.callee === child ? parent.arguments[0] : parent.callee.object);
    }
    if (parent.type === "ArrayExpression" && chain[index - 1]?.type === "MemberExpression") { child = parent; continue; }
    if (parent.type === "NewExpression" || parent.type === "CallExpression") {
      if (parent.callee === child) return false;
      const name = parent.callee.property?.name || parent.callee.name || "";
      return MAKES_AN_ERROR.test(name) && !/^(?:show|public|set|render)/.test(name);
    }
    if (!/^(?:ConditionalExpression|LogicalExpression|TemplateLiteral|BinaryExpression|ChainExpression|MemberExpression)$/.test(parent.type)) return false;
    child = parent;
  }
  return false;
}

// Every text of a script that a person would read, outermost first.
export function sentencesOf(source, technical) {
  const { walk: walker } = tools();
  const ast = parse(source);
  const roots = [];
  const drafts = [];
  const uses = [];
  // A name of the page's own would hide the function of the same name.
  const hidden = [];
  const named = (target) => { if (target?.type === "Identifier" && /^(?:say|elastosWords)$/.test(target.name)) hidden.push(target.name); };
  // A page can have a short function of its own around `say`: const text = (key) => words.say(key)…
  const wrappers = new Set();
  walker.fullAncestor(ast, (node, _state, ancestors) => {
    if (node.type === "VariableDeclarator") {
      named(node.id);
      const [key, more] = /Function/.test(node.init?.type || "") ? node.init.params : [];
      if (key?.type === "Identifier" && !more && node.id.type === "Identifier"
        && new RegExp(`\\bsay\\(${key.name}\\)`).test(source.slice(node.init.start, node.init.end))) wrappers.add(node.id.name);
      if (node.id.type === "ObjectPattern") node.id.properties.forEach((entry) => named(entry.value));
    }
    if (/Function/.test(node.type)) [node.id, ...node.params].forEach((target) => {
      named(target);
      if (target?.type === "ObjectPattern") target.properties.forEach((entry) => named(entry.value?.left || entry.value));
    });
    if (node.type === "CallExpression" && wrappers.has(node.callee.name) && KEY.test(node.arguments[0]?.value)) {
      uses.push({ key: node.arguments[0].value, node });
    }
    if (node.type === "CallExpression" && isSay(node.callee)) {
      const collect = (argument) => {
        // say("New sentence for {name}") is a draft: `take` gives it its key.
        if (argument?.type === "Literal" && typeof argument.value === "string" && !KEY.test(argument.value)) {
          drafts.push({ node: argument, place: "draft", text: argument.value, value: argument.value });
        } else if (argument?.type === "ObjectExpression") {
          const value = Object.fromEntries(argument.properties.map((entry) => [entry.key.name ?? entry.key.value, entry.value.value]));
          drafts.push({ node: argument, place: "draft", text: value.other || "", value });
        } else if (argument?.type === "Literal" && typeof argument.value === "string") uses.push({ key: argument.value, node });
        else if (argument?.type === "ConditionalExpression") { collect(argument.consequent); collect(argument.alternate); }
        else uses.push({ key: null, node });
      };
      collect(node.arguments[0]);
    }
    // "1 item" or "{count} items": one sentence with two forms.
    const forms = node.type === "ConditionalExpression" && plural(node.test, source) && isText(node.consequent) && isText(node.alternate);
    if (!forms && !isText(node)) return;
    const chain = ancestors[ancestors.length - 1] === node ? ancestors.slice(0, -1) : ancestors.slice();
    const parent = chain[chain.length - 1];
    if (parent && parent.type === "BinaryExpression" && isText(parent)) return;
    roots.push({ node, chain });
  });
  const found = [];
  for (const { node, chain } of roots) {
    const place = placeOf(node, chain);
    if (place === "quiet" || place === "key") continue;
    if (node.type === "ConditionalExpression") {
      const both = [node.consequent, node.alternate].map((branch) => joined(partsOf(branch)));
      if (both.every((text) => isSentence(text, place === "compared" ? "open" : place, technical) && !MARKUP.test(text))) {
        found.push({ node, place: place === "compared" ? "open" : place, parts: [{ node }], text: both[1], english: staysEnglish(source, node, chain) });
      }
      continue;
    }
    const parts = partsOf(node);
    const text = joined(parts);
    if (place === "compared" && KEY_NAME.test(text)) continue;
    const attributes = /="/.test(text) && ATTRIBUTES_ONLY.test(text);
    if (attributes || MARKUP.test(text)) {
      const nodes = [];
      const html = parts.map((part) => part.text ?? (nodes.push(part.node), slot(nodes.length - 1))).join("");
      const pieces = (attributes ? seenInMarkup(`<x ${html}>`).map((piece) => ({ ...piece, start: piece.start - 3, end: piece.end - 3 })) : seenInMarkup(html))
        .map((piece) => ({ ...piece, text: html.slice(piece.start, piece.end) }))
        .filter((piece) => isSentence(piece.text.replace(SLOT, "{}"), piece.place === "text" ? "seen" : "seen", technical));
      if (pieces.length) found.push({ node, place: "markup", html, nodes, pieces, text });
      continue;
    }
    if (isSentence(text, place, technical)) found.push({ node, place, parts, text, english: staysEnglish(source, node, chain) });
  }
  return { ast, found: [...drafts, ...found], uses, hidden };
}

const plural = (test, source) => {
  if (test.type !== "BinaryExpression" || !/^[!=]==?$/.test(test.operator)) return null;
  const right = test.right;
  const one = right.type === "Literal" && (right.value === 1 || right.value === "1" || right.bigint === "1");
  if (!one) return null;
  return { amount: test.left, source: source.slice(test.left.start, test.left.end), one: test.operator[0] === "=" };
};

export function slug(text) {
  const words = text.replace(/\{([A-Za-z0-9_]+)\}/g, (whole, name) => ` ${name.replace(/([a-z])([A-Z])/g, "$1_$2")} `).replace(/<[^>]*>/g, " ").replace(/&[a-z#0-9]+;/gi, " ")
    .replace(/[’']/g, "")
    .toLowerCase().split(/[^a-z0-9]+/).filter(Boolean);
  let made = "";
  for (const word of words) {
    if (made && made.length + word.length > 44) break;
    made += made ? `_${word}` : word;
  }
  return made || "text";
}

// Rewrites a script: every sentence becomes say("key", { … }). `keep` stores a
// sentence and gives back its key.
export function takeScript(source, { technical, keep, doubt }) {
  const { found } = sentencesOf(source, technical);
  const byNode = new Map(found.map((entry) => [entry.node, entry]));
  const outer = [...found].sort((left, right) => left.node.start - right.node.start || right.node.end - left.node.end);
  const within = (start, end) => {
    let made = "";
    let at = start;
    for (const entry of outer) {
      if (entry.node.start < at || entry.node.end > end || (entry.node.start === start && entry.node.end === end && active.has(entry))) continue;
      made += source.slice(at, entry.node.start) + render(entry);
      at = entry.node.end;
    }
    return made + source.slice(at, end);
  };
  const active = new Set();
  const codeOf = (node) => within(node.start, node.end);
  const args = (list) => {
    if (!list.length) return "";
    return `, { ${list.map(({ name, code }) => (name === code ? name : `${name}: ${code}`)).join(", ")} }`;
  };

  // One text with its values, without the branches inside.
  function call(parts) {
    const values = [];
    const nameFor = (node, around) => {
      const code = around ? `\`${rawText(around[0])}\${${codeOf(node)}}${around[1]}\`` : codeOf(node);
      const known = values.find((entry) => entry.code === code);
      if (known) return known.name;
      let name = nameOf(node).replace(/[^A-Za-z0-9_]/g, "") || "value";
      if (/^\d/.test(name)) name = "value";
      const first = name;
      for (let index = 2; values.some((entry) => entry.name === name); index += 1) name = `${first}${index}`;
      values.push({ name, code });
      return name;
    };
    return { values, nameFor, text: (list) => list.map((part) => part.text ?? `{${nameFor(part.node, part.around)}}`).join("") };
  }

  function spoken(parts) {
    // A branch inside a sentence makes two whole sentences of it, because
    // another language may put the difference somewhere else.
    const at = parts.findIndex((part) => {
      if (part.node?.type !== "ConditionalExpression") return false;
      const { consequent, alternate } = part.node;
      if (!isText(consequent) && !isText(alternate)) return false;
      return /\p{L}/u.test(joined(isText(consequent) ? partsOf(consequent) : [])) || /\p{L}/u.test(joined(isText(alternate) ? partsOf(alternate) : []));
    });
    if (at >= 0) {
      const { test, consequent, alternate } = parts[at].node;
      const branch = (node) => [...parts.slice(0, at), ...partsOf(node), ...parts.slice(at + 1)];
      const amount = plural(test, source);
      if (amount) {
        const others = [branch(consequent), branch(alternate)];
        const same = (list) => list.some((part) => part.node?.type === "ConditionalExpression" && isText(part.node.consequent) && isText(part.node.alternate)
          && plural(part.node.test, source)?.source !== amount.source);
        if (!others.some(same)) {
          // All branches on the same number become one entry with two forms.
          const settle = (list, singular) => {
            const next = list.findIndex((part) => part.node?.type === "ConditionalExpression" && plural(part.node.test, source)?.source === amount.source);
            if (next < 0) return list;
            const inner = list[next].node;
            const first = plural(inner.test, source).one === singular ? inner.consequent : inner.alternate;
            return settle([...list.slice(0, next), ...partsOf(first), ...list.slice(next + 1)], singular);
          };
          const made = call(parts);
          const by = made.nameFor(amount.amount);
          const one = made.text(settle(amount.one ? others[0] : others[1], true));
          const other = made.text(settle(amount.one ? others[1] : others[0], false));
          return `${sayer}(${JSON.stringify(keep({ by, one, other }))}${args(made.values)})`;
        }
      }
      const speak = (list) => {
        const text = joined(list);
        if (!/\p{L}/u.test(text)) return literal(list);
        return spoken(list);
      };
      return `(${codeOf(test)} ? ${speak(branch(consequent))} : ${speak(branch(alternate))})`;
    }
    const made = call(parts);
    const text = made.text(parts);
    // Spaces at the ends join two texts; they are no part of the sentence.
    const lead = /^\s*/.exec(text)[0];
    const tail = /\s*$/.exec(text)[0];
    const core = text.trim();
    const spokenCall = `${sayer}(${JSON.stringify(keep(core))}${args(made.values)})`;
    if (!lead && !tail) return spokenCall;
    return `\`${lead.replace(/\n/g, "\\n")}\${${spokenCall}}${tail.replace(/\n/g, "\\n")}\``;
  }

  function rawText(text) {
    return text.replace(/[\\`]|\$\{/g, "\\$&").replace(SLOT, (sign) => `\${${codeOf(slots[sign.codePointAt(0) - 0xe000])}}`);
  }
  let slots = [];
  const literal = (parts) => {
    if (!parts.length) return "\"\"";
    if (parts.every((part) => part.text !== undefined)) return JSON.stringify(parts.map((part) => part.text).join(""));
    return `\`${parts.map((part) => (part.text !== undefined ? part.text.replace(/[\\`]|\$\{/g, "\\$&") : `\${${codeOf(part.node)}}`)).join("")}\``;
  };

  let sayer = "say";
  function render(entry) {
    active.add(entry);
    const before = sayer;
    if (entry.english) sayer = "say.english";
    try {
      if (entry.place === "draft") return JSON.stringify(keep(entry.value));
      if (entry.place === "compared") doubt?.({ node: entry.node, why: "compared", text: entry.text });
      if (entry.place !== "markup") return spoken(entry.parts);
      // Markup keeps its shape; only what a person sees in it is replaced.
      let made = "";
      let at = 0;
      const outside = slots;
      slots = entry.nodes;
      const raw = (text) => text.replace(/[\\`]|\$\{/g, "\\$&")
        .replace(SLOT, (sign) => `\${${codeOf(entry.nodes[sign.codePointAt(0) - 0xe000])}}`);
      for (const piece of entry.pieces) {
        const parts = [];
        // A value that stands alone in a tag brings its tag along.
        const cut = /(<([a-z]+)(?:\s[^<>]*)?>)([\ue000-\uefff])(<\/\2>)|([\ue000-\uefff])/g;
        let from = 0;
        for (let match = cut.exec(piece.text); match; match = cut.exec(piece.text)) {
          if (match.index > from) parts.push({ text: piece.text.slice(from, match.index) });
          const node = entry.nodes[(match[3] || match[5]).codePointAt(0) - 0xe000];
          parts.push(match[3] ? { node, around: [match[1], match[4]] } : { node });
          from = cut.lastIndex;
        }
        if (from < piece.text.length) parts.push({ text: piece.text.slice(from) });
        made += raw(entry.html.slice(at, piece.start)) + `\${${spoken(parts.map((part) => (part.text ? { text: part.text.replace(/\s+/g, " ") } : part)))}}`;
        at = piece.end;
      }
      made = `\`${made}${raw(entry.html.slice(at))}\``;
      slots = outside;
      return made;
    } finally {
      sayer = before;
      active.delete(entry);
    }
  }
  if (!byNode.size) return source;
  return within(0, source.length);
}

const ENTITIES = { amp: "&", lt: "<", gt: ">", quot: "\"", apos: "'", nbsp: "\u00a0", hellip: "…", mdash: "—", ndash: "–", middot: "·", rsquo: "’", lsquo: "‘", ldquo: "“", rdquo: "”", times: "×", copy: "©" };
export const decoded = (text) => text.replace(/&(#x?[0-9a-fA-F]+|[a-z]+);/g, (whole, name) => {
  if (name[0] === "#") return String.fromCodePoint(name[1] === "x" ? parseInt(name.slice(2), 16) : Number(name.slice(1)));
  return ENTITIES[name] ?? whole;
});
export const squeezed = (text) => decoded(text).replace(/\s+/g, " ").trim();

// The sentences of an HTML file, each with the element it stands in and the
// key it names. A tag may hold several texts; its keys stand in their order.
export function sentencesOfHtml(html, technical) {
  const pieces = seenInMarkup(html, false);
  const open = [];
  const tags = [];
  const tagAt = /<!--[\s\S]*?-->|<(\/?)([a-zA-Z][a-zA-Z0-9-]*)((?:"[^"]*"|'[^']*'|[^>"'])*)>/g;
  const empty = /^(?:area|base|br|col|embed|hr|img|input|link|meta|source|track|wbr|!doctype)$/i;
  const events = [];
  let raw = "";
  for (let match = tagAt.exec(html); match; match = tagAt.exec(html)) {
    if (!match[2]) continue;
    const name = match[2].toLowerCase();
    if (raw && !(match[1] && name === raw)) continue;
    raw = "";
    const tag = { start: match.index, end: match.index + match[0].length, name, close: Boolean(match[1]), rest: match[3] };
    events.push(tag);
    if (!tag.close && /^(?:script|style)$/.test(name)) raw = name;
  }
  const found = [];
  const texts = new Map();
  let index = 0;
  for (const piece of pieces) {
    while (index < events.length && events[index].start < piece.start && !(piece.place !== "text" && events[index].start > piece.tag)) {
      const tag = events[index];
      if (tag.close) {
        while (open.length && open.pop().name !== tag.name);
      } else {
        tags.push(tag);
        if (!empty.test(tag.name) && !tag.rest.endsWith("/")) open.push(tag);
      }
      index += 1;
    }
    const text = squeezed(html.slice(piece.start, piece.end));
    const seen = isSentence(text, "seen", technical);
    if (piece.place === "text") {
      const tag = open[open.length - 1];
      if (!tag) continue;
      const nth = texts.get(tag) || 0;
      texts.set(tag, nth + 1);
      const keys = (/\sdata-say="([^"]*)"/.exec(tag.rest)?.[1] || "").split(" ").filter(Boolean);
      const key = keys[nth] === "-" ? "" : keys[nth] || "";
      if (seen || key) found.push({ ...piece, text, tag, nth, key });
    } else {
      const tag = events.find((entry) => entry.start === piece.tag);
      const key = new RegExp(`\\sdata-say-${piece.place}="([^"]*)"`).exec(tag.rest)?.[1] || "";
      if (seen || key) found.push({ ...piece, text, tag, key });
    }
  }
  return found;
}

export function takeHtml(html, { technical, keep }) {
  const found = sentencesOfHtml(html, technical);
  const edits = new Map();
  const editOf = (tag) => {
    if (!edits.has(tag)) edits.set(tag, { keys: [], attributes: [] });
    return edits.get(tag);
  };
  for (const entry of found) {
    if (entry.key) {
      if (entry.place === "text") editOf(entry.tag).keys[entry.nth] = entry.key;
      continue;
    }
    if (entry.place === "text") editOf(entry.tag).keys[entry.nth] = keep(entry.text);
    else editOf(entry.tag).attributes.push([entry.place, keep(entry.text)]);
  }
  let made = html;
  for (const [tag, edit] of [...edits].sort((left, right) => right[0].start - left[0].start)) {
    let text = made.slice(tag.start, tag.end);
    let extra = edit.attributes.map(([name, key]) => ` data-say-${name}="${key}"`).join("");
    if (edit.keys.length) {
      const keys = Array.from(edit.keys, (key) => key || "-").join(" ");
      if (/\sdata-say="[^"]*"/.test(text)) text = text.replace(/\sdata-say="[^"]*"/, ` data-say="${keys}"`);
      else extra = ` data-say="${keys}"${extra}`;
    }
    text = text.replace(/\s*\/?>$/, (end) => `${extra}${end}`);
    made = made.slice(0, tag.start) + text + made.slice(tag.end);
  }
  return made;
}
