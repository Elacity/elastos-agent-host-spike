// The part of Viewer that takes a file apart and draws it.
//
// It runs in a frame of its own that has no rights: no sign-in, no address to
// ask, no storage, no other window (`index.html` here, and the page rules of
// Home for `/apps/file-viewer/reading/`). It gets the bytes of one file once,
// from the page around it, through a port that only the two of them hold. What
// it says back is a few words from the list below, and the page around it
// checks each of them.

import "../words.js";
import { readCsv } from "./csv.js";
import { readDocument } from "./documents.js";
import { add, createFlow } from "./flow.js";
import { createGrid } from "./grid.js";
import { decodeText, looksLikeText } from "./letters.js";
import { MAX_TEXT } from "./limits.js";
import { showMedia, showPicture } from "./media.js";
import { LockedFile } from "./package.js";
import { showPdf } from "./pages.js";
import { readSheets } from "./sheets.js";
import { readSlides } from "./slides.js";

const OPEN = "elastos.file-viewer.open/v1";
const KINDS = ["pdf", "picture", "film", "sound", "table", "words", "slides", "text"];
const stage = document.getElementById("stage");

let port = null;
let view = null;
let password = null;

const tell = (message) => port?.postMessage(message);

function look(dark) {
  document.documentElement.dataset.look = dark ? "dark" : "light";
}

function waiting() {
  stage.replaceChildren();
}

// ---------------------------------------------------------------------------
// Tables
// ---------------------------------------------------------------------------

async function showTable({ bytes, extension }) {
  const isPlain = extension === "csv" || extension === "tsv";
  let book;
  if (isPlain) {
    const text = decodeText(bytes);
    if (!looksLikeText(text)) throw Object.assign(new Error("damaged"), { why: "damaged" });
    const { rows, cut } = readCsv(text, extension);
    const first = rows[0] || [];
    const firstIsHeading = rows.length > 1 && first.length > 1
      && first.every((cell) => cell.trim() && !/^[-+\d.,%\s]+$/.test(cell));
    book = { hidden: false, sheets: [{ name: "", read: async () => ({ rows, cut, firstIsHeading }) }] };
  } else book = await readSheets(bytes);

  const box = add(stage, "div", "book");
  const place = add(box, "div", "book-sheet");
  const tabs = add(box, "div", "book-tabs");
  tabs.setAttribute("role", "tablist");
  tabs.setAttribute("aria-label", say("file-viewer.sheets"));
  tabs.hidden = book.sheets.length < 2;
  let grid = null;
  let run = 0;
  const known = new Map();
  let focusWanted = false;

  async function open(index) {
    run += 1;
    const mine = run;
    [...tabs.children].forEach((tab, at) => {
      tab.setAttribute("aria-selected", String(at === index));
      tab.tabIndex = at === index ? 0 : -1;
    });
    grid?.release();
    grid = null;
    place.replaceChildren();
    try {
      if (!known.has(index)) known.set(index, await book.sheets[index].read());
      if (run !== mine) return;
      const sheet = known.get(index);
      if (!sheet.rows.length) {
        add(place, "p", "empty", say("file-viewer.this_sheet_is_empty"));
        return;
      }
      grid = createGrid(place, { ...sheet, name: book.sheets[index].name });
      if (focusWanted) grid.focus();
      if (sheet.cut) tell({ is: "note", what: "cut" });
      else if (sheet.hidden || book.hidden) tell({ is: "note", what: "hidden" });
      else tell({ is: "note", what: "" });
    } catch {
      if (run === mine) add(place, "p", "empty", say("file-viewer.this_sheet_could_not_be_read"));
    }
  }

  book.sheets.forEach((sheet, index) => {
    const tab = add(tabs, "button", "", sheet.name.slice(0, 100) || say("file-viewer.sheet_index", { index: index + 1 }));
    tab.type = "button";
    tab.dir = "auto";
    tab.setAttribute("role", "tab");
    tab.addEventListener("click", () => open(index));
  });
  tabs.addEventListener("keydown", (event) => {
    const now = [...tabs.children].indexOf(document.activeElement);
    const next = { ArrowRight: now + 1, ArrowLeft: now - 1, Home: 0, End: tabs.children.length - 1 }[event.key];
    if (next === undefined || !tabs.children[next]) return;
    event.preventDefault();
    tabs.children[next].focus();
    open(next);
  });
  await open(0);
  return {
    find: (words, back) => grid?.find(words, back) || { at: 0, of: 0 },
    focus() {
      focusWanted = true;
      grid?.focus();
    },
    release() {
      grid?.release();
      box.remove();
    },
  };
}

// ---------------------------------------------------------------------------
// Documents, slides and text
// ---------------------------------------------------------------------------

// Finding in a page that stands there as a whole: the browser's own marks. A
// long file is on the page part by part, so finding waits for its last part.
function finder(scroller, drawn) {
  let state = { words: "", ranges: [], at: -1 };
  const canMark = typeof Highlight === "function" && globalThis.CSS?.highlights;
  return async function find(raw, back = false) {
    await drawn;
    const words = raw.trim().toLowerCase();
    if (words !== state.words) {
      state = { words, ranges: [], at: back ? 0 : -1 };
      const walker = document.createTreeWalker(scroller, NodeFilter.SHOW_TEXT);
      while (words && walker.nextNode() && state.ranges.length < 10_000) {
        const node = walker.currentNode;
        const text = node.data.toLowerCase();
        if (text.length !== node.data.length) continue;
        for (let at = text.indexOf(words); at >= 0; at = text.indexOf(words, at + words.length)) {
          const range = document.createRange();
          range.setStart(node, at);
          range.setEnd(node, at + words.length);
          state.ranges.push(range);
        }
      }
    }
    if (canMark) CSS.highlights.set("found", new Highlight(...state.ranges));
    if (!state.ranges.length) {
      if (canMark) CSS.highlights.delete("found-now");
      return { at: 0, of: 0 };
    }
    state.at = (state.at + (back ? -1 : 1) + state.ranges.length) % state.ranges.length;
    const now = state.ranges[state.at];
    if (canMark) CSS.highlights.set("found-now", new Highlight(now));
    const box = now.getBoundingClientRect();
    const around = scroller.getBoundingClientRect();
    if (box.top < around.top + 20 || box.bottom > around.bottom - 20) {
      scroller.scrollTop += box.top - around.top - around.height / 3;
    }
    return { at: state.at + 1, of: state.ranges.length };
  };
}

function sized(element) {
  let size = 1;
  return (by) => {
    if (by === "in") size = Math.min(size * 1.15, 3);
    else if (by === "out") size = Math.max(size / 1.15, 0.6);
    else size = 1;
    element.style.setProperty("--size", String(size));
    tell({ is: "zoom", percent: Math.round(size * 100) });
  };
}

async function showWords({ bytes }) {
  const found = await readDocument(bytes);
  const scroller = add(stage, "div", "reading");
  scroller.tabIndex = 0;
  const sheet = add(scroller, "article", "sheet");
  const flow = createFlow({ picture: found.picture, onLink: (url) => tell({ is: "link", url }) });
  if (!found.blocks.length) add(sheet, "p", "empty", say("file-viewer.this_document_has_no_words"));
  if (found.cut) tell({ is: "note", what: "cut" });
  const drawn = flow.draw(sheet, found.blocks);
  return {
    zoom: sized(sheet),
    find: finder(scroller, drawn),
    focus: () => scroller.focus({ preventScroll: true }),
    release() {
      flow.release();
      scroller.remove();
    },
  };
}

async function showSlides({ bytes }) {
  const found = await readSlides(bytes);
  const scroller = add(stage, "div", "reading");
  scroller.tabIndex = 0;
  const flow = createFlow({ picture: found.picture, onLink: (url) => tell({ is: "link", url }) });
  const drawing = [];
  const places = found.slides.map((blocks, index) => {
    const slide = add(scroller, "section", "sheet slide");
    slide.setAttribute("aria-label", say("file-viewer.slide_index", { index: index + 1 }));
    add(slide, "span", "slide-number", String(index + 1));
    if (!blocks.length) add(slide, "p", "empty", say("file-viewer.this_slide_has_no_words_and_no_picture"));
    drawing.push(flow.draw(slide, blocks));
    return slide;
  });
  if (found.cut) tell({ is: "note", what: "cut" });
  let current = -1;
  let chosen = null;
  function where() {
    if (chosen && Math.abs(chosen.at - scroller.scrollTop) > 2) chosen = null;
    const middle = scroller.scrollTop + scroller.clientHeight / 3;
    let index = 0;
    while (index + 1 < places.length && places[index + 1].offsetTop <= middle) index += 1;
    if (scroller.scrollTop < 2) index = 0;
    if (chosen) index = chosen.index;
    if (index !== current) {
      current = index;
      tell({ is: "at", index });
    }
  }
  scroller.addEventListener("scroll", where, { passive: true });
  requestAnimationFrame(where);
  return {
    count: places.length,
    unit: "slide",
    go(index) {
      const wanted = Math.min(Math.max(index, 0), places.length - 1);
      scroller.scrollTop = places[wanted].offsetTop - 14;
      // A last slide that is too short to come to the top is chosen anyway.
      chosen = { at: scroller.scrollTop, index: wanted };
      where();
    },
    zoom: sized(scroller),
    find: finder(scroller, Promise.all(drawing)),
    focus: () => scroller.focus({ preventScroll: true }),
    release() {
      flow.release();
      scroller.remove();
    },
  };
}

async function showText({ bytes }) {
  const text = decodeText(bytes);
  if (!looksLikeText(text)) throw Object.assign(new Error("damaged"), { why: "damaged" });
  const scroller = add(stage, "div", "reading plain");
  scroller.tabIndex = 0;
  const body = add(scroller, "pre", "", text.slice(0, MAX_TEXT));
  if (text.length > MAX_TEXT) tell({ is: "note", what: "cut" });
  return {
    zoom: sized(body),
    find: finder(scroller),
    focus: () => scroller.focus({ preventScroll: true }),
    release: () => scroller.remove(),
  };
}

// ---------------------------------------------------------------------------
// The port
// ---------------------------------------------------------------------------

function askPassword(again) {
  tell({ is: "password", again });
  return new Promise((answer) => { password = answer; });
}

async function open({ kind, extension, bytes }) {
  waiting();
  const know = { stage, bytes, extension, kind, tell, askPassword };
  const show = {
    pdf: showPdf, picture: showPicture, film: showMedia, sound: showMedia, table: showTable,
    words: showWords, slides: showSlides, text: showText,
  }[kind];
  try {
    view = await show(know);
    tell({
      is: "opened",
      count: view.count || 0,
      unit: view.unit || "",
      can: ["zoom", "find", "turn"].filter((name) => typeof view[name] === "function"),
    });
  } catch (error) {
    waiting();
    tell({ is: "failed", why: error instanceof LockedFile ? "locked" : error?.why || "damaged" });
  }
}

async function order(message) {
  if (!message || typeof message !== "object") return;
  if (message.do === "look") look(message.dark === true);
  else if (message.do === "password" && password) {
    const answer = password;
    password = null;
    answer(String(message.words || ""));
  } else if (!view) return;
  else if (message.do === "go" && view.go) view.go(Number(message.index) || 0);
  else if (message.do === "zoom" && view.zoom) view.zoom(message.by);
  else if (message.do === "turn" && view.turn) view.turn();
  else if (message.do === "focus") view.focus();
  else if (message.do === "find" && view.find) {
    const found = await view.find(String(message.words || "").slice(0, 200), message.back === true);
    if (found) tell({ is: "found", at: found.at, of: found.of, id: Number(message.id) || 0 });
  }
}

addEventListener("message", (event) => {
  const message = event.data;
  if (port || event.source !== parent || !message || message.type !== OPEN || event.ports.length !== 1
    || !KINDS.includes(message.kind) || !(message.bytes instanceof ArrayBuffer)) return;
  port = event.ports[0];
  port.onmessage = (part) => { order(part.data); };
  look(message.dark === true);
  open({
    kind: message.kind,
    extension: String(message.extension || ""),
    bytes: new Uint8Array(message.bytes),
  });
});

// Keys that belong to the page around: it holds the field for words to find.
addEventListener("keydown", (event) => {
  if (event.key === "Tab") document.documentElement.dataset.keys = "true";
  const command = (event.ctrlKey || event.metaKey) && !event.altKey;
  const key = event.key.toLowerCase();
  if (command && key === "f" && view?.find) {
    event.preventDefault();
    tell({ is: "key", key: "find" });
  } else if (command && view?.zoom && ["+", "=", "-", "0"].includes(key)) {
    event.preventDefault();
    view.zoom(key === "-" ? "out" : key === "0" ? "width" : "in");
  } else if (key === "escape") tell({ is: "key", key: "escape" });
});
addEventListener("wheel", (event) => {
  if (!event.ctrlKey || !view?.zoom) return;
  event.preventDefault();
  view.zoom(event.deltaY < 0 ? "in" : "out");
}, { passive: false });
