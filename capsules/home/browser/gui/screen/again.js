// Home's own apps speak English. This page says their sentences in the language
// of the person. Such an app puts each name, and each text that somebody else
// wrote, between the marks U+2068 and U+2069: what is marked stays as it is.
// System identifies its controls separately in system.js.
import "../words.js";
import { systemInTheirLanguage } from "./system.js";

// Each app with the area of its sentences.
const OWN_APPS = new Map([["inbox", "inbox"], ["people", "people"], ["wallet-walletconnect", "wallet-walletconnect"], ["browser", "browser-app"]]);
const [FROM, TO] = ["\u2068", "\u2069"];
// A part of a sentence that is no word of it, by its number. No text of an app
// has these two signs: they are taken out before.
const [OPEN, CLOSE] = ["\ue000", "\ue001"];
const PART = new RegExp(`${OPEN}(\\d+)${CLOSE}`, "g");
const plain = (text) => text.replace(/[\ue000\ue001]/g, "");

/** What stands in the language of the person, in pieces: a text of Home, or the
    number of the part that stands there. */
function pieces(text, parts, asked = false) {
  const held = text.replace(/\u2068([^\u2069]*)\u2069?/g, (_, name) => `${OPEN}${parts.push(name) - 1}${CLOSE}`);
  return cut(whole(held, asked));
}
const cut = (text) => text.split(PART).map((piece, at) => (at % 2 ? Number(piece) : piece)).filter((piece) => piece !== "");

// The shapes in which an app puts sentences together: "Owner:", "All (5)" and
// "Ann wants to add you: Added."
const SHAPES = [/^([^:.]+)(:\s*)()$/, /^([\s\S]*\S)( \(\d+\))()$/, /^([^:.]+)(: )(\p{Lu}[\s\S]*\.)$/u];
function whole(text, asked = false) {
  const request = asked === true ? say.request(text) : text;
  if (request !== text) return request;
  // What the app itself says goes before the same words elsewhere.
  if (typeof asked === "string") {
    // A short sentence of sizes goes first: a longer one could take its end
    // alone, as "{count} bytes" would in "200 bytes of 500 bytes".
    const short = say.short(text, asked);
    if (short !== text) return short;
    const own = say.marked(text, asked);
    if (own !== text) return own;
  }
  const said = say.marked(text);
  if (said !== text) return said;
  for (const shape of SHAPES) {
    const [, first, between, last] = shape.exec(text) || [];
    if (first) return `${whole(first, asked)}${between}${last && whole(last, asked)}`;
  }
  return text;
}

/** A text of Home with the words in it that somebody else wrote, as the pieces
    that a sheet of Home takes. */
export function partsAgain(own) {
  const names = [];
  const held = own.map((part) => (typeof part === "string" ? plain(part) : `${FROM}${plain(part.name)}${TO}`)).join("");
  return pieces(held, names, true).map((piece) => (typeof piece === "number" ? { name: names[piece] } : piece));
}

/** One text of an app, such as a label. */
export function saidAgain(text, asked = false) {
  const parts = [];
  return pieces(plain(text), parts, asked).map((piece) => (typeof piece === "number" ? parts[piece] : piece)).join("");
}

/** A text of a request of Inbox. */
export const requestAgain = (text) => saidAgain(text, true);

// Behind these labels of Inbox stands a value that Home itself wrote.
const OWN_FACTS = new Map([
  ["server.term", /^\d+ days$/],
  ["server.expires", null],
  ["requests.asks", /^the model "/],
  ["requests.sends_the_model", /^what step \d+ finds$/],
  ["requests.text", /^what step \d+ finds$/],
  ["requests.counts_as", /^\d+ tokens, /],
  ["requests.content", /^\d+ bytes that are no text$/],
  ["requests.writes", /\. A file with this name is replaced\.$/],
  ["requests.new_in_this_version", /^it saves files\.$/],
]);
/** The value behind a label of Inbox: Home's own in the person's language, any other as it is. */
export function factAgain(label, value) {
  for (const [key, shape] of OWN_FACTS) {
    if (say.english(key) !== label) continue;
    if (shape) return shape.test(value) ? requestAgain(value) : value;
    return ["server.unavailable", "server.until_end_or_configuration_change"].some((own) => say.english(own) === value) ? saidAgain(value) : value;
  }
  return value;
}

/** Home's question before it does what an app asked, in the person's language. */
export function questionAgain(question) {
  if (elastosWords.language() === "en") return question;
  const one = (text) => {
    if (typeof text !== "string") return text;
    // What stands in quotes is a name, unless Home names its own channel.
    const own = ["requests.channel_stable", "requests.channel_test"].some((key) => say.english(key) === text);
    if (own) return requestAgain(text);
    const named = plain(text).replace(/“([^”]*)”/g, (_, name) => `“${FROM}${name}${TO}”`);
    return requestAgain(named);
  };
  return { ...question, title: one(question.title), text: one(question.text), yes: one(question.yes) };
}

// Sentences that People puts together from pieces, as whole sentences.
const DAYS = ["people.contact_since_day", "people.asked_on_day", "people.declined_on_day", "people.ended_on_day", "people.blocked_on_day"];
const ASKS = ["people.who_wants_to_be_your_contact", "people.who_want_to_be_your_contact"];
const NAMES = /^\u2068[^\u2069]*\u2069(?:, \u2068[^\u2069]*\u2069)*$/;
function namesAgain(text) {
  const [, shown, last] = /^([\s\S]+) and ([^\u2068]+|\u2068[^\u2069]*\u2069)$/.exec(text) || [];
  if (!shown || !NAMES.test(shown)) return saidAgain(text, "people");
  const plainNames = (names) => names.replace(/[\u2068\u2069]/g, "");
  return say("people.shown_and_last", { shown: plainNames(shown), last: saidAgain(last, "people") });
}
function peopleAgain(spans) {
  const last = spans.at(-1);
  if (!last) return null;
  if (last.when && spans.length <= 2 && (spans.length === 1 || NAMES.test(spans[0].text))) {
    const key = DAYS.find((each) => say.english(each, { day: "" }) === last.text);
    if (!key) return null;
    const before = spans.length === 2 ? spansAgain([spans[0]], "people") : [];
    const day = { ...last, text: "" };
    return [...before, ...say.parts(key, { day }).map((part) => (typeof part === "string" ? { ...last, text: part, when: null } : part))];
  }
  if (spans.length === 2 && spans[0].style !== last.style && !spans[0].when && !last.when) {
    const key = ASKS.find((each) => say.english(each, { who: "" }) === last.text);
    if (!key) return null;
    const who = { ...spans[0], text: namesAgain(spans[0].text) };
    return say.parts(key, { who }).map((part) => (typeof part === "string" ? { ...last, text: part } : part));
  }
  return null;
}

const BETWEEN = " · ";
/** The pieces of one text. Those that look the same are one sentence, and a
    language puts its names and times in an order of its own. A dot between two
    of them ends the sentence. */
export function spansAgain(spans, asked = false) {
  const made = [];
  if (asked === "people" && elastosWords.language() !== "en") {
    const own = peopleAgain(spans);
    if (own) return own;
  }
  const label = asked === true && spans.length === 2 && spans[0].style !== spans[1].style ? /^(.+): $/.exec(spans[0].text)?.[1] : null;
  if (label && spans[1].text.startsWith(FROM)) {
    const value = spans[1].text.replace(/[\u2068\u2069]/g, "");
    const own = factAgain(label, value);
    if (own !== value) return [{ ...spans[0], text: requestAgain(spans[0].text) }, { ...spans[1], text: own }];
  }
  for (let first = 0; first < spans.length;) {
    let end = first + 1;
    const { style, link } = spans[first];
    const alone = (at) => spans[at].link || spans[at].text === BETWEEN;
    while (!alone(first) && end < spans.length && spans[end].style === style && !alone(end)) end += 1;
    const parts = [];
    const whole = spans.slice(first, end).map(({ text, when }) => {
      const words = plain(text);
      return when ? `${words}${OPEN}${parts.push({ when }) - 1}${CLOSE}` : words;
    }).join("");
    for (const piece of pieces(whole, parts, asked)) {
      const part = parts[piece];
      if (typeof piece !== "number") made.push({ text: piece, style, link, when: null });
      else if (part?.when) made.push({ text: "", style, link, when: part.when });
      else made.push({ text: part, style, link, when: null });
    }
    first = end;
  }
  return made;
}

// The names of what a person reads or hears in an element (docs/UI_V03.md).
const READ = new Set(["label", "title", "alt", "hint", "problem", "detail", "empty", "side_label", "main_label",
  "send_label", "confirm", "cancel", "picture_alt"]);
function again(value, name, asked) {
  if (typeof value === "string") return READ.has(name) ? saidAgain(value, asked) : value;
  if (Array.isArray(value)) return name === "spans" ? spansAgain(value, asked) : value.map((entry) => again(entry, name === "cells" ? "spans" : name, asked));
  if (!value || typeof value !== "object") return value;
  // What stands as code is an ID or an address.
  if (name === "text" && value.role === "code") return value;
  if (name === "status") return { ...value, text: saidAgain(value.text, asked) };
  return Object.fromEntries(Object.entries(value).map(([key, entry]) => [key, again(entry, key, asked)]));
}

// Only the Recovery Kit controls of Wallet. An address can have any name.
const kitWords = [
  "wallet.a_recovery_kit_you_saved_before_does_not_hold",
  "wallet.a_recovery_kit_you_saved_before_may_not_hold",
  "wallet.restore_from_kit", "wallet.save_a_new_recovery_kit", "wallet.open_this_home",
];
function walletKit(element) {
  const { id, body } = element;
  const translate = text => {
    const key = kitWords.find(key => say.english(key) === text);
    return key ? say(key) : text;
  };
  if (id === "kit" && body.button) {
    return { ...element, body: { button: { ...body.button, label: translate(body.button.label) } } };
  }
  if (id === "told" && body.dialog) {
    return { ...element, body: { dialog: { ...body.dialog, title: translate(body.dialog.title) } } };
  }
  if ((id === "settings.kit" || /^told\.\d+\.(text|title)$/.test(id)) && body.text) {
    const spans = body.text.spans.map(span => ({ ...span, text: translate(span.text) }));
    return { ...element, body: { text: { ...body.text, spans } } };
  }
  return element;
}

/** A window of an app as Home gave it, in the language of the person. */
export function inTheirLanguage(app, window) {
  if (app === "system") return systemInTheirLanguage(window);
  if (app === "wallet" && elastosWords.language() !== "en") return { ...window, elements: window.elements.map(walletKit) };
  if (!OWN_APPS.has(app)) return window;
  const asked = app === "inbox" || OWN_APPS.get(app);
  const rows = Object.fromEntries(Object.entries(window.rows || {}).map(([id, part]) =>
    [id, { ...part, rows: part.rows.map(([place, row]) => [place, again(row, "", asked)]) }]));
  return { ...window, elements: window.elements.map((element) => ({ ...element, body: again(element.body, "", asked) })), rows };
}

/** The apps whose sentences this page says again, all of them or a few. */
export const isSaidAgain = (app) => OWN_APPS.has(app) || app === "wallet";

/** An app sends changes only. Keep the original words of its current controls
    and lists, so the other language can come later than the first screen. It is
    drawn then without replaying any events. */
export function keptWords(app, events, signal, apply) {
  const elements = new Map();
  const lists = new Map();
  events.addEventListener("elastos:language", () => {
    if (!elements.size) return;
    const rows = Object.fromEntries([...lists].map(([id, list]) =>
      [id, { version: list.version, rows: [...list.rows] }]));
    apply(inTheirLanguage(app, { elements: [...elements.values()], rows }), true);
  }, { signal });
  return (view) => {
    if (!view) {
      elements.clear();
      lists.clear();
      return;
    }
    if (view.order) {
      const kept = new Set(view.order);
      for (const id of elements.keys()) if (!kept.has(id)) {
        elements.delete(id);
        lists.delete(id);
      }
    }
    for (const item of view.elements) {
      elements.set(item.id, item);
      const list = item.body.rows;
      if (!list) lists.delete(item.id);
      else if (lists.get(item.id)?.version !== list.version) {
        lists.set(item.id, { version: list.version, rows: new Map() });
      }
    }
    for (const [id, part] of Object.entries(view.rows || {})) {
      const list = lists.get(id);
      if (list && list.version === part.version) {
        for (const [place, row] of part.rows) list.rows.set(place, row);
      }
    }
    apply(inTheirLanguage(app, view));
  };
}

/** The title of a window of an app in the language of the person. */
export function titleAgain(app, title) {
  if (!OWN_APPS.has(app) || !title) return title;
  return saidAgain(title, app === "inbox" || OWN_APPS.get(app));
}
