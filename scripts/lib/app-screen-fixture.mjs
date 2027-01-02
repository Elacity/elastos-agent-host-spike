// An app with the larger screen and a small Home behind it, for the tests of
// Home's page (docs/UI_V03.md). It answers the same questions in the same words
// as the real one, and notes what the page said.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { createServer } from "node:http";
import { extname, join, normalize } from "node:path";
import { fileURLToPath } from "node:url";
import { difference, moved } from "../../capsules/home/browser/gui/screen/editor.js";
import { screenPageFile } from "./screen-page.mjs";

const PAGES = fileURLToPath(new URL("../../capsules/home/browser/", import.meta.url));
const TYPES = { ".html": "text/html; charset=utf-8", ".js": "text/javascript", ".css": "text/css", ".woff2": "font/woff2", ".svg": "image/svg+xml", ".webp": "image/webp", ".png": "image/png" };
export const words = (text, more = {}) => [{ text, style: 0, link: null, when: null, ...more }];

export const element = (id, kind, body, more = {}) =>
  ({ id, parent: null, shown_on: "every_width", body: body ? { [kind]: body } : kind, ...more });
export const button = (label, more = {}) => ({
  label, icon: null, look: "plain", enabled: true, menu: null, copies: null, badge: null, ...more,
});
export const field = (label, more = {}) => ({
  label, kind: "line", value: "", hint: "", max_bytes: 1000, enabled: true, required: false,
  problem: "", tells: "on_send", ...more,
});
export const rowOf = (key, cells, more = {}) => ({
  key, cells: cells.map((cell) => words(cell)), picture: null, picture_alt: "", icon: null, badges: [],
  buttons: [], own: false, level: 0, unfolded: null, enabled: true, ...more,
});
export const rowsOf = (label, look, total, more = {}) => ({
  label, look, columns: [], version: 1, total, choose: "one", chosen: [], sort: null, opens: true,
  drags: false, accepts: 0, menu: null, empty: "Nothing here", show: null, ...more,
});
export const item = (id, label, more = {}) => ({
  id, label, icon: null, enabled: true, checked: null, danger: false, copies: null, menu: null, ...more,
});
export const option = (key, label, detail = "") => ({ key, label, detail, icon: null });
export const group = (arrangement, label = "", more = {}) => ({ label, arrangement, accepts: 0, scrolls: false, ...more });

/** One screen of an app, for a test that needs any app: its name and `more`. */
export const plain = (title, more = []) => [element("title", "text", { role: { heading: 1 }, spans: words(title) }), ...more];

/** A screen with every element that there is. */
export function kit() {
  const under = (parent) => ({ parent });
  return [
    element("title", "text", { role: { heading: 1 }, spans: words("The kit") }),
    element("text", "text", { role: "paragraph", spans: [
      ...words("<img src=x onerror=alert(1)> is text. ", { style: 1 }),
      ...words("Read more", { link: "https://example.org/a" }),
      ...words("", { when: { at_ms: Date.now() - 180_000, look: "ago" } }),
    ] }),
    element("code", "text", { role: "code", spans: words("let answer = 42; ".repeat(20)) }),
    element("bar", "group", group("toolbar", "Tools")),
    element("save", "button", button("Save", { icon: "save", look: "primary" }), under("bar")),
    element("off", "button", button("Not now", { enabled: false }), under("bar")),
    element("more", "button", button("More", { menu: "menu" }), under("bar")),
    element("copy", "button", button("Copy the id", { copies: "id-1" }), under("bar")),
    element("menu", "menu", { label: "More", items: [
      item("rename", "Rename"), item("gone", "Gone", { enabled: false }),
      item("star", "Star", { checked: true }), item("sub", "Send to", { menu: "below" }),
      item("drop", "Delete", { danger: true }),
    ] }),
    element("below", "menu", { label: "Send to", items: [item("to-ann", "Ann")] }),
    element("points", "group", group("bullets")),
    element("p1", "text", { role: "paragraph", spans: words("One") }, under("points")),
    element("badge", "badge", { label: "Late", tone: "bad" }),
    element("rule", "rule"),
    element("photo", "image", { source: { own: "photo" }, alt: "A red square", size: "small" }),
    element("form", "form", { label: "A note", send_label: "Send", enabled: true }),
    element("name", "field", field("Name", { required: true, hint: "As on the door" }), under("form")),
    element("agree", "toggle", { label: "Agree", on: false, enabled: true }, under("form")),
    element("size", "choice", { label: "Size", look: "radio", many: false, enabled: true, chosen: ["s"],
      options: [option("s", "Small"), option("l", "Large")] }, under("form")),
    element("find", "field", field("Find", { kind: "search", tells: "while_typing" })),
    element("wrong", "field", field("Number", { kind: "number", value: "x", problem: "This is no number." })),
    element("country", "choice", { label: "Country", look: "menu", many: false, enabled: true, chosen: ["c3"],
      options: Array.from({ length: 40 }, (_, at) => option(`c${at}`, `Country ${at}`, at === 3 ? "warm" : "")) }),
    element("loud", "slider", { label: "Volume", value: 40, least: 0, most: 100, step: 10, enabled: true }),
    element("draft", "editor", { label: "Draft", read_only: false, wraps: true, fixed_width: false }),
    element("tabs", "tabs", { label: "Views", chosen: "page-a" }),
    element("page-a", "page", { label: "Files", icon: null, badge: null }, under("tabs")),
    element("files", "rows", rowsOf("Files", "table", 50_000, {
      columns: [
        { key: "name", label: "Name", width: "wide", sorts: true, at_end: false, on_phone: true },
        { key: "size", label: "Size", width: "narrow", sorts: true, at_end: true, on_phone: false },
      ],
      sort: { column: "name", down: false }, choose: "many", menu: "menu", drags: true,
    }), under("page-a")),
    element("bin", "group", group("card", "Bin", { accepts: 3 }), under("page-a")),
    element("bin-text", "text", { role: "caption", spans: words("Drop here") }, under("bin")),
    element("page-b", "page", { label: "Chat", icon: null, badge: { label: "2", tone: "accent" } }, under("tabs")),
    element("chat", "rows", rowsOf("Messages", "messages", 2, { choose: "none", opens: false }), under("page-b")),
    element("load", "progress", { label: "Copying", done: 30, of: 100, cancel: true }),
    element("state", "status", { text: "Ready", tone: "good" }),
    element("open", "file_button", { label: "Add a file", icon: null, pick: "one_file", accepts: [".txt"], may_change: false, enabled: true }),
    element("game", "surface", { label: "Game", width: 4, height: 2, inputs: 5, sound: false }),
    element("only-wide", "text", { role: "caption", spans: words("Wide only") }, { shown_on: "wide_only" }),
    element("only-phone", "text", { role: "caption", spans: words("Phone only") }, { shown_on: "phone_only" }),
  ];
}

const fileRow = (at) => rowOf(`f${at}`, [`File ${at}`, `${at} KB`], at === 1 ? {
  badges: [{ label: "New", tone: "accent" }], buttons: [{ id: "share", label: "Share", icon: "share" }],
} : {});

/** A text with one letter for each byte: places in it are places in bytes. */
const byBytes = (text) => Buffer.from(text).toString("latin1");

// Publish all changes of one input together. A view already on its way
// keeps the old elements, even if the app uses the same fixture again.
function followInput(home, { window, what }) {
  const screen = window ? home.more.get(window) : home;
  const changes = new Map();
  const set = (id, key, value) => changes.set(id, { key, value });
  const control = what.typed || what.slid || what.toggled || what.chosen || what.page_shown || what.rows_chosen;
  if (control) {
    const key = what.toggled ? "on" : what.typed || what.slid ? "value" : "chosen";
    set(control[0], key, control[1]);
  } else if (what.form_sent) {
    for (const { id, value } of what.form_sent[1]) {
      const [kind, next] = Object.entries(value)[0];
      set(id, kind === "text" || kind === "number" ? "value" : kind, next);
    }
  } else if (what.sorted) {
    const [id, column, down] = what.sorted;
    set(id, "sort", { column, down });
  } else if (what.left) set(what.left, "main_shown", false);
  else return {};
  let changed = false;
  if (screen) screen.elements = screen.elements.map(it => {
    const change = changes.get(it.id);
    if (!change) return it;
    const [kind, body] = Object.entries(it.body)[0];
    const { key, value } = change;
    if (!(key in body) || JSON.stringify(body[key]) === JSON.stringify(value)) return it;
    changed = true;
    screen.since.set(it.id, home.revision + 1);
    return { ...it, body: { [kind]: { ...body, [key]: value } } };
  });
  if (changed) home.newer();
  return control || what.form_sent ? { revision: home.revision } : {};
}

/** One run of an app, and what Home keeps of it. */
export function createHome() {
  const home = {
    revision: 0, stopped: false, refuse: null, said: [], heard: [], given: [], answers: [], uploads: new Map(), saves: new Map(),
    elements: [], since: new Map(), order: 0, rows: {}, texts: new Map(), notices: [], questions: [], questionsSince: 0,
    waiting: new Set(), more: new Map(), tokens: new Set(["t1"]), badge: null, title: "Kit window", shown: false,
    // The revision that the page has, and a change of a text held on its way.
    seen: 0, held: null, forgets: false,
    // The revision that the person had in front of them at each deed.
    lookedAt: [],
    // The parts of a file that the page asked for, and answers that get lost.
    asked: [], loses: new Set(), ended: [],
    // Pictures of the app that are others now.
    fresh: [],
    repaint(...names) {
      home.fresh.push(...names.map((name) => [home.revision + 1, name]));
      home.newer();
    },
    newer() {
      home.revision += 1;
      for (const wake of home.waiting) wake();
      return home.revision;
    },
    present(elements) {
      const revision = home.revision + 1;
      const before = new Map(home.elements.map((it) => [it.id, JSON.stringify(it)]));
      if (home.elements.map((it) => it.id).join() !== elements.map((it) => it.id).join()) home.order = revision;
      for (const it of elements) if (before.get(it.id) !== JSON.stringify(it)) home.since.set(it.id, revision);
      home.elements = elements;
      for (const it of elements) {
        if (it.body.editor && !home.texts.has(it.id)) home.texts.set(it.id, { revision: 1, text: "Hello world", marks: [], byApp: revision });
        if (it.body.rows) home.rows[it.id] ??= { version: it.body.rows.version, rows: new Map() };
      }
      home.newer();
    },
    change(id, more) {
      home.present(home.elements.map((it) => {
        if (it.id !== id) return it;
        const [kind, body] = Object.entries(it.body)[0];
        return { ...it, body: { [kind]: { ...body, ...more } } };
      }));
    },
    put(id, rows) {
      const revision = home.revision + 1;
      for (const [place, row] of rows) home.rows[id].rows.set(place, [revision, row]);
      home.newer();
    },
    write(id, text, marks = []) {
      home.splice(id, difference(byBytes(home.texts.get(id).text), byBytes(text)));
      Object.assign(home.texts.get(id), { marks, byApp: home.revision + 1 });
      home.newer();
    },
    splice(id, { from, to, text }) {
      const known = home.texts.get(id);
      const revision = known.revision + 1;
      const old = byBytes(known.text);
      home.texts.set(id, {
        ...known, revision, text: Buffer.from(old.slice(0, from) + text + old.slice(to), "latin1").toString(),
        changes: [...known.changes || [], { revision, from, to, text }],
      });
    },
    /** Holds the next change of a text: the "question" before Home has it, or
        the "answer" to it. */
    hold(what) {
      const held = { what, here: false };
      held.gone = new Promise((resolve) => { held.go = resolve; });
      home.held = held;
      return held;
    },
    async pass(what) {
      const { held } = home;
      if (held?.what !== what) return;
      home.held = null;
      held.here = true;
      await held.gone;
    },
    /** For one window of the app, or for the one that asks first. */
    notice(what, window) {
      home.notices.push([home.revision + 1, what, window]);
      home.newer();
    },
    /** One more window of the app, or its new face. */
    openWindow(id, title, elements) {
      const { elements: old = [], since: known } = home.more.get(id) || {};
      const before = new Map(old.map((it) => [it.id, JSON.stringify(it)]));
      const face = home.revision + 1;
      const since = new Map(elements.map((it) =>
        [it.id, before.get(it.id) === JSON.stringify(it) ? known.get(it.id) : face]));
      home.more.set(id, { title, elements, since, face });
      home.newer();
    },
    closeWindow(id) {
      home.more.delete(id);
      home.newer();
    },
    name(title) {
      Object.assign(home, { title, order: home.revision + 1 });
      home.newer();
    },
    count(badge) {
      home.badge = [home.revision + 1, badge];
      home.newer();
    },
    question(question) {
      home.questions = [question];
      home.questionsSince = home.revision + 1;
      home.newer();
    },
    view(after, asks = 0) {
      home.notices = home.notices.filter(([since]) => since > after);
      const rows = {};
      for (const [id, kept] of Object.entries(home.rows)) {
        const fresh = [...kept.rows].filter(([, [since]]) => since > after).map(([place, [, row]]) => [place, row]);
        if (fresh.length > 0) rows[id] = { version: kept.version, rows: fresh };
      }
      const window = {
        id: 0, shown: home.shown, elements: home.elements.filter((it) => home.since.get(it.id) > after), rows,
        texts: [...home.texts].filter(([, it]) => it.byApp > after || after === 0)
          .map(([id, { revision, text, marks }]) => ({ id, revision, text, marks })),
      };
      if (home.order > after || after === 0) {
        Object.assign(window, { title: home.title, width: "wide", order: home.elements.map((it) => it.id) });
      }
      const more = [...home.more].map(([id, { title, elements, since, face }]) => ({
        id, rows: {}, texts: [], elements: elements.filter((it) => since.get(it.id) > after),
        ...(face > after ? { title, width: "compact", order: elements.map((it) => it.id) } : {}),
      }));
      const view = { revision: home.revision, windows: [window, ...more], notices: home.notices.filter(([, , window = asks]) => window === asks).map(([, what]) => what),
        pictures: home.fresh.filter(([since]) => since > after).map(([, name]) => name) };
      if (home.questionsSince > after) view.questions = home.questions;
      if (home.badge?.[0] > after) view.badge = home.badge[1];
      return view;
    },
    hear({ did, repeat, wrote, changed }) {
      if (changed) {
        home.said.push({ changed });
        return { ok: {} };
      }
      if (wrote) {
        home.said.push({ wrote });
        const known = home.texts.get(wrote.id);
        const prior = wrote.edit && known.edits?.get(wrote.edit);
        if (prior !== undefined) {
          const { revision, text } = known;
          return { ok: revision === prior && wrote.seen + 1 === prior ? { revision } : { revision, text } };
        }
        const since = (known.changes || []).filter(({ revision }) => revision > wrote.seen);
        if (home.forgets && since.length > 0) {
          home.forgets = false;
          return { ok: { again: { revision: known.revision, text: known.text } } };
        }
        const [from, to] = [wrote.from, wrote.to].map((place) => since.reduce(moved, place));
        home.splice(wrote.id, { from, to, text: byBytes(wrote.text) });
        const { revision, text } = home.texts.get(wrote.id);
        if (wrote.edit) (home.texts.get(wrote.id).edits ||= new Map()).set(wrote.edit, revision);
        home.texts.get(wrote.id).byApp = home.revision + 1;
        home.newer();
        return { ok: since.length > 0 ? { revision, text } : { revision } };
      }
      if (repeat) {
        const screen = repeat.window ? home.more.get(repeat.window) : home;
        const [id, text] = repeat.what.typed;
        const field = screen?.elements.find(it => it.id === id)?.body.field;
        if (!field || (screen.since.get(id) > repeat.seen && field.value !== text)) {
          return { refused: { why: "conflict" } };
        }
        if (screen.since.get(id) > repeat.seen) return { ok: { revision: home.revision } };
        did = repeat;
      }
      home.said.push(did.what);
      home.heard.push([did.window, did.what]);
      home.lookedAt.push([did.what, did.seen]);
      if (did.what === "window_closed") home.more.delete(did.window);
      if (did.window === 0 && did.what.window_shown) home.shown = true;
      if (did.window === 0 && did.what === "window_hidden" && home.shown) {
        home.shown = false;
        home.newer();
      }
      if (did.what.rows_wanted && home.answersRows !== false) {
        const [id, , first, count] = did.what.rows_wanted;
        const row = id === "files" ? fileRow
          : (at) => id === "chat" ? rowOf(`m${at}`, [`Message ${at}`, "Ann", "12:0" + at], { own: at === 1 }) : rowOf(`r${at}`, [`Room ${at}`, "quiet"]);
        home.put(id, Array.from({ length: count }, (_, at) => [first + at, row(first + at)]));
      }
      const refused = home.refuse?.(did.what);
      return refused ? { refused } : { ok: followInput(home, did) };
    },
    /** What the person did, of one kind. */
    of: (kind) => home.said.filter((what) => what[kind] !== undefined).map((what) => what[kind]),
  };
  return home;
}

const RED = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg==", "base64");

const bodyOf = async (request) => {
  const parts = [];
  for await (const part of request) parts.push(part);
  return Buffer.concat(parts);
};

/** Shows a screen that an app's own tests keep, with the rows of its lists. */
export function presentKept(home, screen) {
  home.present(screen.elements);
  for (const [id, { version, rows }] of Object.entries(screen.rows)) {
    home.rows[id] = { version, rows: new Map() };
    home.put(id, rows.map((row, at) => [at, row]));
  }
}

/** What Home answers for the screens of the apps in `current`: false for another address. */
export async function answerScreens(current, { request, response, url, send }) {
  const home = current.runs?.[url.searchParams.get("run")] || current.home;
  // One question for the news of all windows, as the gateway answers it.
  if (url.pathname === "/api/apps/home/screen-news") {
    const waits = JSON.parse(await bodyOf(request));
    // The windows of a desktop and the apps beside them.
    if (waits.length === 0 || waits.length > 72) return void send(400, "");
    current.asksForNews = (current.asksForNews || 0) + 1;
    current.newsOf = waits;
    const of = ({ run }) => current.runs?.[run] || current.home;
    const newer = () => waits.flatMap((each, at) => {
      const it = of(each);
      // A page that has just gone may still ask for its run.
      return !it || it.stopped || it.revision > each.after || !it.tokens.has(each.app_token) ? [at] : [];
    });
    if (newer().length === 0) {
      await new Promise((resolve) => {
        const homes = new Set(waits.map(of).filter(Boolean));
        const wake = () => { clearTimeout(timer); for (const it of homes) it.waiting.delete(wake); resolve(); };
        const timer = setTimeout(wake, 5_000);
        wake.front = true;
        for (const it of homes) it.waiting.add(wake);
        response.on("close", wake);
      });
    }
    return void send(200, { newer: newer() });
  }
  const part = url.pathname.match(/^\/api\/apps\/[a-z-]+\/screen\/([a-z]+)$/)?.[1];
  if (!part) return false;
  // A page can ask once more while a test closes it, and then nothing runs any more.
  if (!home?.tokens.has(request.headers["x-elastos-home-token"])) return void send(401, {});
  assert.ok(url.searchParams.get("run"), "every request names its run");
  if (home.stopped) return void send(410, { why: "stopped" });
  if (part === "view") {
    const after = Number(url.searchParams.get("after"));
    home.seen = after;
    // As in Home: three looks wait beside the one of the window in use.
    const front = url.searchParams.get("front") === "true";
    const others = Object.values(current.runs || { home }).flatMap((run) => [...run.waiting]).filter((it) => !it.front);
    if (home.revision <= after && (front || others.length < 3)) {
      await new Promise((resolve) => {
        const wake = () => { clearTimeout(timer); home.waiting.delete(wake); resolve(); };
        const timer = setTimeout(wake, 5_000);
        // A test may say whose look this is.
        wake.window = url.searchParams.get("window");
        wake.front = front;
        home.waiting.add(wake);
        // The page went away. A question itself is over as soon as it is read.
        response.on("close", wake);
      });
    }
    return home.stopped ? send(410, { why: "stopped" }) : send(200, home.view(after, Number(url.searchParams.get("window"))));
  }
  if (part === "say") {
    const says = JSON.parse(await bodyOf(request));
    const writes = says.some(({ wrote }) => wrote);
    if (writes) await home.pass("question");
    const answers = says.map((said) => home.hear(said));
    if (writes) await home.pass("answer");
    return void send(200, answers);
  }
  if (part === "picture") return void send(200, RED, "image/png");
  if (part === "upload") {
    const upload = JSON.parse(await bodyOf(request));
    home.uploads.set("up-1", { ...upload, parts: [] });
    return void send(200, { file: "up-1" });
  }
  if (part === "part") {
    const bytes = await bodyOf(request);
    home.uploads.get(url.searchParams.get("file")).parts.push([Number(url.searchParams.get("from")), bytes.length]);
    return void send(200, {});
  }
  if (part === "give") {
    home.given.push(JSON.parse(await bodyOf(request)));
    return void send(200, {});
  }
  // A save for the device stays until the page asks behind its last byte. Of a
  // `{ bytes, lose }` that many parts do not arrive; plain bytes come in parts
  // of eight, below.
  const file = home.saves.get(Number(url.searchParams.get("save")));
  if (part === "download" && file?.bytes) {
    const [save, from] = ["save", "from"].map((name) => Number(url.searchParams.get(name)));
    const bytes = file.bytes.subarray(from, from + 1024 * 1024);
    if (from >= file.bytes.length) home.saves.delete(save);
    else if (from + bytes.length === file.bytes.length && file.lose-- > 0) return response.destroy();
    return void send(200, bytes, "application/octet-stream");
  }
  if (part === "browse") {
    const inside = url.searchParams.get("directory") === "Documents";
    return void send(200, { next: null, entries: inside
      ? [{ name: "a.txt", uri: "Documents/a.txt", directory: false }, { name: "b.pdf", uri: "Documents/b.pdf", directory: false }]
      : [{ name: "Documents", uri: "Documents", directory: true }] });
  }
  if (part === "download") {
    const [save, from] = ["save", "from"].map((name) => Number(url.searchParams.get(name)));
    home.asked.push(from);
    const bytes = home.saves.get(save);
    if (!bytes) return void send(404, { why: "not_found", said: "this file is not there" });
    if (from >= bytes.length) {
      home.saves.delete(save);
      home.ended.push(save);
    }
    if (!home.loses.delete(from)) return void send(200, bytes.subarray(from, from + 8), "application/octet-stream");
    // The line breaks in the middle of the answer.
    response.writeHead(200, { "access-control-allow-origin": "*", "content-length": "9" });
    response.write("a", () => response.destroy());
    return undefined;
  }
  if (part === "answer") {
    home.answers.push(JSON.parse(await bodyOf(request)));
    home.questions = [];
    return void send(200, {});
  }
  if (part === "media") {
    response.writeHead(200, { "content-type": "application/octet-stream", "access-control-allow-origin": "*" });
    // One green picture of 4 by 2 points in two-byte colours.
    const picture = Buffer.alloc(10 + 16);
    picture.set([1, 1, 0, 0, 0, 0, 0, 4, 0, 2]);
    for (let at = 0; at < 8; at += 1) picture.writeUInt16LE(0x07e0, 10 + at * 2);
    const length = Buffer.alloc(4);
    length.writeUInt32BE(picture.length);
    response.write(length);
    response.write(picture.subarray(0, 7));
    setTimeout(() => response.write(picture.subarray(7)), 20);
    return undefined;
  }
  return void send(404, "");
}

/** `more(request, response, url, send)` may answer first. */
export async function serve(more = async () => false) {
  const current = { home: null };
  const server = createServer((request, response) => answer(request, response).catch((error) => {
    // The page went away in the middle of its question.
    if (error.code !== "ECONNRESET") throw error;
  }));
  async function answer(request, response) {
    const url = new URL(request.url, "http://localhost");
    const send = (status, body, type = "application/json") => {
      response.writeHead(status, {
        "content-type": type, "access-control-allow-origin": "*", "cache-control": "no-store",
        "access-control-allow-headers": "content-type, x-elastos-home-token", "access-control-allow-methods": "GET, POST",
      });
      response.end(Buffer.isBuffer(body) || typeof body === "string" ? body : JSON.stringify(body));
    };
    // The first page of a new browser also asks for the picture of the site.
    if (request.method === "OPTIONS" || url.pathname === "/favicon.ico") return send(204, "");
    if (await more({ request, response, url, send, bodyOf })) return undefined;
    const alone = screenPageFile(url.pathname);
    if (alone) return send(200, await readFile(alone), TYPES[extname(alone)]);
    if (url.pathname.startsWith("/apps/home/")) {
      const name = normalize(url.pathname.slice("/apps/home/".length) || "index.html");
      if (name.startsWith("..")) return send(404, "");
      try {
        return send(200, await readFile(join(PAGES, name)), TYPES[extname(name)] || "application/octet-stream");
      } catch {
        return send(404, "");
      }
    }
    if (await answerScreens(current, { request, response, url, send }) === false) send(404, "");
    return undefined;
  }
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  return { server, current, origin: `http://localhost:${server.address().port}` };
}

/** The key that the page takes for a command (words.js). Playwright's WebKit calls itself a Mac on Linux as well, and its
 * own "ControlOrMeta" goes by the computer. */
export const commandKey = (page) => page.evaluate(() => (/Mac|iPhone|iPad/.test(navigator.platform) ? "Meta" : "Control"));

/** Waits until `check` is true, or answers something. */
export const soon = async (what, check, limit = 10_000) => {
  let last;
  for (const until = Date.now() + limit; Date.now() < until;) {
    try {
      const found = await check();
      if (found !== false && found !== undefined) return found;
      last = undefined;
    } catch (error) {
      last = error;
    }
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
  throw new Error(`${what}${last ? `: ${last.message}` : ""}`);
};
