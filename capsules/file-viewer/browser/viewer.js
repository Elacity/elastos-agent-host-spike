// Viewer: one file, opened to read, look or listen.
//
// Home binds this app to the one file that the person opened. The app does not
// name a file anywhere; it asks for "the file", and Home knows which one. This
// page fetches it and hands it to a frame without any rights (`reading/`),
// which takes it apart and draws it. Whatever that frame says comes back here
// and is checked before it is used.

import "./words.js";
import { extensionOf, isReadingView, kindInWords, kindOf } from "./kinds.js?v=file-viewer-1";

const OPEN = "elastos.file-viewer.open/v1";
const FILE = "/api/viewers/file-viewer/opened-file";
const MAX_LINK = 2048;
const COUNT = 1_000_000;

const byId = (id) => document.getElementById(id);
const query = new URLSearchParams(location.search);
const fragment = new URLSearchParams(location.hash.slice(1));
const homeToken = fragment.get("home_token") || "";
const homeOrigin = query.get("home_origin") || "";
const inHome = Boolean(homeToken && homeOrigin && window.top !== window);
const opening = window.top === window ? fragment.get("opening") : null;
// A finger means a phone or a tablet, where another app opens the file.
const byFinger = matchMedia("(pointer: coarse)").matches;
const OUTSIDE = byFinger ? say("file-viewer.open_in_another_app") : say("file-viewer.open_in_another_program");

const FAILED = {
  damaged: [say("file-viewer.this_file_could_not_be_opened"), say("file-viewer.it_may_be_damaged_or_of_another_kind_than_its")],
  locked: [say("file-viewer.this_file_is_locked"), say("file-viewer.it_has_a_password_that_only_its_own_program")],
  "picture-kind": [say("file-viewer.this_browser_cannot_show_this_picture"), say("file-viewer.the_file_is_fine_another_browser_or_a_program")],
  "media-kind": [say("file-viewer.this_browser_cannot_play_this_file"), say("file-viewer.the_file_is_fine_a_program_for_films_and")],
};
const NOTES = {
  cut: say("file-viewer.this_file_is_very_long_only_its_first_part_is"),
  hidden: say("file-viewer.this_file_has_hidden_rows_or_sheets_they_are"),
};

let file = null;
let blob = null;
let port = null;
let opened = null;
let current = 0;
let findRun = 0;
let ownNote = "";
let tab;
let tabSignal;
let tabReady = false;
const actions = {};
let requesting = false;

if (inHome) window.top.postMessage({ type: "home:app-ready", homeToken }, homeOrigin);

function showActions() {
  for (const [id, show] of Object.entries(actions)) {
    byId(id).hidden = !show || Boolean(tab && !tabReady);
  }
}

function told({ title, words = "", again = false, outside = false, library = false, sign = "" }) {
  byId("told-title").textContent = title;
  byId("told-words").textContent = words;
  byId("told-sign").textContent = sign;
  byId("told-progress").hidden = true;
  byId("told-again").hidden = !again;
  actions["told-outside"] = outside && Boolean(tab || blob);
  actions.library = library && Boolean(tab);
  showActions();
  byId("password").hidden = true;
  byId("told").hidden = false;
}

// ---------------------------------------------------------------------------
// The file
// ---------------------------------------------------------------------------

class Refused extends Error {
  constructor(status) {
    super("refused");
    this.status = status;
  }
}

async function ask(path) {
  const response = await fetch(path, {
    cache: "no-store", signal: tabSignal, headers: { "x-elastos-home-token": opening || homeToken },
  });
  if (!response.ok) throw new Refused(response.status);
  return response;
}

async function fetchBytes(size) {
  const response = await ask(`${FILE}/content`);
  if (!response.body?.getReader || !(size > 2_000_000)) return response.arrayBuffer();
  const progress = byId("told-progress");
  const reader = response.body.getReader();
  const parts = [];
  let at = 0;
  progress.hidden = false;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    parts.push(value);
    at += value.length;
    progress.value = Math.min(at / size, 1);
  }
  progress.hidden = true;
  return new Blob(parts).arrayBuffer();
}

async function start() {
  told({ title: say("file-viewer.opening_the_file") });
  if (!tab && !homeToken) {
    told({ title: say("file-viewer.open_a_file_from_library"), words: say("file-viewer.viewer_shows_the_file_that_you_press_there") });
    return;
  }
  let bytes;
  try {
    file = await (await ask(FILE)).json();
    document.title = say("file-viewer.elastos_sheet_elastos", { elastosSheet: elastosSheet.clean(file.name) });
    bytes = await fetchBytes(Number(file.size) || 0);
  } catch (error) {
    if (tabSignal?.aborted) return;
    if (error instanceof Refused && error.status === 404) {
      told({ title: say("file-viewer.this_file_is_not_there_any_more"), words: say("file-viewer.it_may_have_been_moved_or_deleted_look_for_it"), library: true });
    } else if (tab && error.status === 409) {
      told({ title: say("file-viewer.changed"), library: true });
    } else if (error instanceof Refused && (error.status === 401 || error.status === 403)) {
      told({ title: say("file-viewer.open_the_file_again_from_library"), words: say("file-viewer.home_gave_this_window_the_file_for_one") });
    } else {
      told({ title: say("file-viewer.your_home_did_not_answer"), words: say("file-viewer.the_file_is_safe_try_again_in_a_moment"), again: true });
    }
    return;
  }
  if (tabSignal?.aborted) return;
  if (inHome) blob = new Blob([bytes], { type: file.media_type || "application/octet-stream" });
  actions.outside = inHome || Boolean(tab);
  showActions();
  const kind = kindOf(file.name);
  if (!kind) {
    told({ title: say("file-viewer.viewer_does_not_open_this_kind_of_file"), words: say("file-viewer.a_program_of_its_own_can"), outside: true });
    return;
  }
  if (bytes.byteLength === 0) {
    told({ title: say("file-viewer.this_file_is_empty"), words: say("file-viewer.there_is_nothing_in_it_to_show") });
    return;
  }
  ownNote = isReadingView(file.name)
    ? say("file-viewer.reading_view_words_tables_and_pictures_in_its") : "";
  note("");
  read(kind, bytes);
}

function note(what) {
  const words = [Object.hasOwn(NOTES, what) ? NOTES[what] : "", ownNote].filter(Boolean).join(" ");
  byId("note").textContent = words;
  byId("note").hidden = !words;
}

// ---------------------------------------------------------------------------
// The frame that reads
// ---------------------------------------------------------------------------

const isDark = () => document.documentElement.dataset.elTheme !== "light";
const announce = (message) => port?.postMessage(message);

function read(kind, bytes) {
  const frame = document.createElement("iframe");
  // Scripts run, and that is all: no origin, no download, no window, no form.
  frame.setAttribute("sandbox", "allow-scripts");
  frame.setAttribute("allow", "fullscreen");
  frame.referrerPolicy = "no-referrer";
  frame.title = `${kindInWords(file.name)}: ${elastosSheet.clean(file.name)}`;
  frame.src = "./reading/index.html?v=file-viewer-1";
  frame.addEventListener("load", () => {
    // The first page alone gets the file. Should the frame ever show another
    // page, that one gets nothing.
    if (port || tabSignal?.aborted) return;
    const line = new MessageChannel();
    port = line.port1;
    port.onmessage = (event) => { hear(event.data); };
    frame.contentWindow.postMessage({
      type: OPEN, kind, extension: extensionOf(file.name), dark: isDark(), bytes,
    }, "*", [line.port2, bytes]);
  });
  byId("room").replaceChildren(frame);
}

const isCount = (value, most = COUNT) => Number.isSafeInteger(value) && value >= 0 && value <= most;

function hear(message) {
  if (!message || typeof message !== "object") return;
  if (message.is === "opened" && !opened) show(message);
  else if (message.is === "failed" && !opened) {
    const [title, words] = Object.hasOwn(FAILED, message.why) ? FAILED[message.why] : FAILED.damaged;
    byId("room").replaceChildren();
    byId("note").hidden = true;
    told({ title, words, outside: true });
  } else if (message.is === "password" && !opened) askPassword(message.again === true);
  else if (message.is === "note") note(message.what);
  else if (message.is === "at" && isCount(message.index)) at(message.index);
  else if (message.is === "zoom" && isCount(message.percent, 100_000)) {
    byId("size-fit").textContent = `${message.percent}%`;
  } else if (message.is === "found" && isCount(message.at) && isCount(message.of) && message.id === findRun) {
    byId("find-count").textContent = message.of ? say("file-viewer.at_of_of", { at: message.at, of: message.of }) : say("file-viewer.not_found");
  } else if (message.is === "link") openLink(message.url);
  else if (message.is === "key" && message.key === "find") openFind();
  else if (message.is === "key" && message.key === "escape") closeFind();
}

function show(message) {
  const count = isCount(message.count) ? message.count : 0;
  const can = Array.isArray(message.can) ? message.can : [];
  opened = { count, unit: message.unit === "slide" ? say("file-viewer.slide") : say("file-viewer.page") };
  byId("told").hidden = true;
  byId("page-tools").hidden = count < 2;
  byId("page-word").textContent = opened.unit;
  byId("page-tools").setAttribute("aria-label", `${opened.unit}s`);
  for (const [id, words] of [["page-back", say("file-viewer.previous")], ["page-next", say("file-viewer.next")]]) {
    byId(id).title = `${words} ${opened.unit.toLowerCase()}`;
    byId(id).setAttribute("aria-label", byId(id).title);
  }
  byId("page-all").textContent = say("file-viewer.of_count", { count });
  byId("size-tools").hidden = !can.includes("zoom");
  byId("turn").hidden = !can.includes("turn");
  byId("find-open").hidden = !can.includes("find");
  at(current);
  if (document.activeElement === document.body) {
    byId("room").firstElementChild?.focus({ preventScroll: true });
    announce({ do: "focus" });
  }
}

function at(index) {
  current = index;
  const field = byId("page-now");
  if (document.activeElement !== field) field.value = String(index + 1);
  field.size = Math.max(String(opened?.count || 1).length, 2);
  byId("page-back").disabled = index <= 0;
  byId("page-next").disabled = !opened || index >= opened.count - 1;
}

function askPassword(again) {
  told({
    title: again ? say("file-viewer.that_is_not_the_password") : say("file-viewer.this_pdf_has_a_password"),
    words: again ? say("file-viewer.look_at_capital_letters_and_try_again") : say("file-viewer.type_it_to_read_the_file_home_does_not_keep"),
  });
  byId("password").hidden = false;
  byId("password-words").value = "";
  byId("password-words").focus();
}

// A link in a file is a stranger's. Only a press opens it, and Home then shows
// the address and asks.
function openLink(address) {
  if ((!inHome && !tab) || typeof address !== "string" || address.length > MAX_LINK) return;
  if (navigator.userActivation && !navigator.userActivation.isActive) return;
  let link;
  try {
    link = new URL(address);
  } catch {
    return;
  }
  if (link.protocol !== "https:" && link.protocol !== "http:") return;
  if (tab) return askHome("home:open-external", { url: link.href });
  window.top.postMessage({ type: "home:open-external", url: link.href, homeToken }, homeOrigin);
}

// ---------------------------------------------------------------------------
// The way out: Home asks, and then a program of the device gets a copy
// ---------------------------------------------------------------------------

function openOutside() {
  if (tab && file) return askHome("home:open-outside");
  if (!inHome || !blob || !file) return;
  window.top.postMessage({
    type: "home:open-outside", homeToken, name: file.name, blob,
  }, homeOrigin);
}

// Keep the reader in place. Home gets the revision through the opening,
// never a second file selection or a copy supplied by this tab.
async function askHome(operation, fields = {}) {
  const dialog = byId("handoff");
  if (!tabReady || requesting || dialog.open || tabSignal.aborted) return;
  requesting = true;
  const words = byId("handoff-words");
  const back = byId("handoff-back");
  back.textContent = say("file-viewer.close");
  back.onclick = () => dialog.close();
  try {
    const state = await tab.request({ operation, ...fields });
    if (tabSignal.aborted) return;
    if (state.status === "ready") {
      words.textContent = say("file-viewer.switch_to_home");
      const resume = () => { if (!document.hidden) dialog.close(); };
      document.addEventListener("visibilitychange", resume, { signal: tabSignal });
      dialog.addEventListener("close", () => document.removeEventListener("visibilitychange", resume), { once: true });
    } else {
      words.textContent = say("file-viewer.open_the_file_again_from_library");
    }
  } catch (error) {
    if (tabSignal.aborted) return;
    if (error.status === 409 || error.status === 404) {
      words.textContent = error.status === 409 ? say("file-viewer.changed") : say("file-viewer.this_file_is_not_there_any_more");
      back.textContent = say("file-viewer.back_to_library");
      back.onclick = () => tab.done({ target: "library" });
    } else {
      words.textContent = say("file-viewer.your_home_did_not_answer");
    }
  } finally {
    requesting = false;
  }
  if (!tabSignal.aborted) dialog.showModal();
}

byId("outside-words").textContent = OUTSIDE;
byId("outside").title = OUTSIDE;
byId("outside").setAttribute("aria-label", OUTSIDE);
byId("told-outside").textContent = OUTSIDE;
byId("outside").addEventListener("click", openOutside);
byId("told-outside").addEventListener("click", openOutside);

// ---------------------------------------------------------------------------
// The bar
// ---------------------------------------------------------------------------

byId("told-again").addEventListener("click", start);
byId("password").addEventListener("submit", (event) => {
  event.preventDefault();
  const words = byId("password-words").value;
  if (!words) return;
  told({ title: say("file-viewer.opening_the_file") });
  announce({ do: "password", words });
});
byId("page-back").addEventListener("click", () => announce({ do: "go", index: current - 1 }));
byId("page-next").addEventListener("click", () => announce({ do: "go", index: current + 1 }));
byId("page-now").addEventListener("focus", (event) => event.target.select());
byId("page-now").addEventListener("change", (event) => {
  const wanted = Number(event.target.value);
  if (Number.isSafeInteger(wanted) && wanted >= 1 && wanted <= opened.count) announce({ do: "go", index: wanted - 1 });
  else event.target.value = String(current + 1);
});
byId("size-in").addEventListener("click", () => announce({ do: "zoom", by: "in" }));
byId("size-out").addEventListener("click", () => announce({ do: "zoom", by: "out" }));
byId("size-fit").addEventListener("click", () => announce({ do: "zoom", by: "width" }));
byId("turn").addEventListener("click", () => announce({ do: "turn" }));

function openFind() {
  if (byId("find-open").hidden && byId("find").hidden) return;
  byId("find").hidden = false;
  byId("find-open").hidden = true;
  byId("bar").dataset.finding = "true";
  byId("find-words").focus();
  byId("find-words").select();
}

function closeFind() {
  if (byId("find").hidden) return;
  byId("find").hidden = true;
  byId("find-open").hidden = false;
  delete byId("bar").dataset.finding;
  byId("find-count").textContent = "";
  findRun += 1;
  announce({ do: "find", words: "", id: findRun });
  byId("room").firstElementChild?.focus({ preventScroll: true });
  announce({ do: "focus" });
}

function find(back = false) {
  const words = byId("find-words").value;
  findRun += 1;
  byId("find-count").textContent = words.trim() ? "…" : "";
  announce({ do: "find", words, back, id: findRun });
}

byId("find-open").addEventListener("click", openFind);
byId("find-close").addEventListener("click", closeFind);
byId("find-back").addEventListener("click", () => find(true));
byId("find").addEventListener("submit", (event) => {
  event.preventDefault();
  find(false);
});
byId("find-words").addEventListener("keydown", (event) => {
  if (event.key === "Escape") {
    event.preventDefault();
    closeFind();
  } else if (event.key === "Enter" && event.shiftKey) {
    event.preventDefault();
    find(true);
  }
});
addEventListener("keydown", (event) => {
  if (!(event.ctrlKey || event.metaKey) || event.altKey || !opened) return;
  if (event.key.toLowerCase() === "f" && !(byId("find-open").hidden && byId("find").hidden)) {
    event.preventDefault();
    openFind();
  }
});

new MutationObserver(() => announce({ do: "look", dark: isDark() }))
  .observe(document.documentElement, { attributes: true, attributeFilter: ["data-el-theme"] });

async function startTab() {
  const { createTabClient } = await import("/apps/home/tab-client.js");
  tab = createTabClient({
    target: "file-viewer",
    keeps: () => Boolean(file),
    stop() {
      port?.close();
      port = null;
      file = null;
      byId("room").replaceChildren();
    },
  });
  const ready = await tab.open(async (fixed, signal) => {
    if (typeof fixed.file !== "string" || !fixed.file.trim()) throw new Error(say("file-viewer.open_a_file_from_library"));
    tabSignal = signal;
    await start();
  });
  if (!ready) return;
  byId("back").hidden = false;
  byId("back").onclick = () => tab.done();
  byId("library").onclick = () => tab.done({ target: "library" });
  tabReady = true;
  showActions();
}

if (opening !== null) startTab().catch(() => {
  told({ title: say("file-viewer.your_home_did_not_answer"), again: true });
  byId("told-again").removeEventListener("click", start);
  byId("told-again").onclick = () => location.reload();
});
else start();
