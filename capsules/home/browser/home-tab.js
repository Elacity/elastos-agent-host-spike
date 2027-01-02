// Step 5a contract (JSON). POST /api/apps/home/launch supplies, alongside
// today's fields, {destination:"tab", target:"elacity-player", title:"Player",
// opening:"<opaque base64url id>"}. For a content target, viewer names the
// resolved app. The link contains only /apps/<app>/#opening=<id>.
//
// POST /api/apps/home/tab {opening, action} returns
// {opening, status:"pending"|"ready"|"failed"|"ended", acknowledged:boolean}.
// acknowledged stays true after ready, even when Done precedes Home's first
// status read. "status" includes choice on Done ("done" or a destination
// object). Expiry and native close end without a choice.
// "start" adds {target:<resolved app>, start:<fixed object>, source:<display
// name>, visit:<document id>} on pending/ready. Reload renews the visit for
// the same item. "ready", "failed", "leave" and "done" also send visit, and
// "done" sends choice. Only the current visit can change state. Leave starts
// a reload grace period. Runtime expires abandoned visits even without Leave.
// "retry" atomically retires pending/failed and adds next:<new launch answer>
// for the SAME start. Replaying retry returns that same next. If ready won,
// return its state instead. "cancel" ends this attempt and any successor.
// Ended openings stay ended. Stale references answer ended, including on start.
//
// The tab asks Home for something with "request" (operation and its fields, see
// Wish in gateway_home_tab.rs) and gets ask:<id>. "status" gives Home asks:[{id,
// wish}] until "answer" {ask, ok, result} is there; the tab gets answers:[{ask,
// ok, result}] once, with its own "status". "take_back" {ask} ends a question.

import "./words.js";
import "./yes-no-sheet.js?v=yes-no-sheet-1";
import { tabOperation, tabReference } from "./tab-client.js";

const apps = new Set(["creator", "custody", "elacity-player", "elacity-reader", "file-viewer"]);
const active = new Map();
let lastPress;

function destination(answer) {
  const app = answer?.viewer || answer?.target;
  if (answer?.destination !== "tab" || !apps.has(app) || !tabReference(answer.opening)
    || !answer.title?.trim()) throw new Error(say("home.home_returned_an_invalid_app_launch"));
  return app;
}

function sheet(title, cancel) {
  const dialog = document.createElement("dialog");
  dialog.className = "home-sheet";
  dialog.setAttribute("aria-label", title);
  const heading = document.createElement("h1");
  heading.append(elastosSheet.nameNode(title));
  const note = document.createElement("p");
  note.setAttribute("role", "status");
  const actions = document.createElement("div");
  actions.className = "home-sheet-answers";
  const back = document.createElement("button");
  back.className = "home-sheet-button home-sheet-button-plain";
  back.textContent = say("home.cancel");
  back.onclick = cancel;
  dialog.oncancel = event => { event.preventDefault(); cancel(); };
  dialog.onkeydown = event => { if (event.key === "Escape") event.stopPropagation(); };
  dialog.append(heading, note, actions);
  document.body.append(dialog);
  return {
    show(message, action, detail = "") {
      if (dialog.open && message && note.textContent === message) return;
      note.textContent = message;
      if (detail) {
        const shown = document.createElement("p");
        shown.style.overflowWrap = "anywhere";
        shown.append(elastosSheet.nameNode(detail));
        note.after(shown);
      }
      if (action) action.className = "home-sheet-button home-sheet-button-main";
      actions.replaceChildren(...(action ? [action, back] : [back]));
      if (!dialog.open) dialog.showModal();
    },
    close() { dialog.close(); dialog.remove(); },
  };
}

/** One question in Home's own sheet: what a tab wants, or what stands in its way.
    `act` runs in the press itself and gives the result. What fails can be tried
    again; Cancel, Escape and an ended question answer {ok: false}. */
export function askInHome({ title, words, detail = "", yes, act, signal = elastosSheet.personSignal() }) {
  return new Promise(resolve => {
    let busy = false;
    const end = answer => {
      signal.removeEventListener("abort", no);
      ui.close();
      resolve(answer);
    };
    const no = () => end({ ok: false });
    const ui = sheet(title, no);
    const button = document.createElement("button");
    button.textContent = yes;
    button.onclick = async () => {
      if (busy) return;
      busy = true;
      try {
        const result = await act();
        if (!signal.aborted) end({ ok: true, ...(result && { result }) });
      } catch {
        busy = false;
        if (!signal.aborted) ui.show(say("home.tab_did_not_work"), button);
      }
    };
    if (signal.aborted) return no();
    signal.addEventListener("abort", no, { once: true });
    ui.show(words, button, detail);
  });
}

// Pass a prepared answer, never a purchase or submit callback. Set direct
// only in the original press. onReturn restores the desktop window and row
// or reveals the chosen result. DOM focus and scroll belong to this opening.
// onAsk(wish, {opening, ask, app, title, signal}) asks the person for what the tab
// wants and gives {ok, result}. Home asks one thing at a time, and only while
// somebody looks at it.
export function openHomeTab(answer, { direct = false, source = {}, onReturn = () => {}, onAsk = null,
  signal = elastosSheet.personSignal() } = {}) {
  const app = destination(answer);
  if (active.has(answer.opening)) return active.get(answer.opening);
  const origin = { ...source, control: source.control || document.activeElement };
  const { control, scroll } = origin;
  const top = scroll?.scrollTop;
  const left = scroll?.scrollLeft;
  const title = elastosSheet.clean(answer.title);
  const ui = sheet(title, () => cancel(true));
  const life = new AbortController();
  let resolve;
  const result = new Promise(done => { resolve = done; });
  active.set(answer.opening, result);
  let opening = answer.opening;
  let acknowledged = false;
  let waiting = false;
  let stopped = false;
  let checking = false;
  let retrying = false;
  let missingReply = false;
  let timer;
  let late;
  let ended;
  let switched = false;
  // The question that the person has in front of them, with what ends it.
  let asking = null;

  function finish() {
    stopped = true;
    asking?.over.abort();
    if (lastPress === origin) lastPress = null;
    active.delete(answer.opening);
    life.abort();
    signal.removeEventListener("abort", retire);
    clearTimeout(timer);
    clearTimeout(late);
    ui.close();
  }

  function focusSource() {
    if (scroll?.isConnected) scroll.scrollTo(left, top);
    if (control?.isConnected) control.focus({ preventScroll: true });
  }

  function restore(choice = "done") {
    if (document.hidden) return;
    finish();
    resolve(acknowledged);
    if (acknowledged) onReturn(choice, origin);
    if (choice === "done") focusSource();
  }

  function cancel(returnHere) {
    if (stopped) return;
    finish();
    tabOperation(opening, "cancel").catch(() => null).finally(() => resolve(false));
    if (returnHere) focusSource();
  }
  const retire = () => cancel(false);

  function recover(message) {
    const button = document.createElement("button");
    button.textContent = say(message === "home.tab_late" ? "home.open_again" : "home.tab_retry");
    button.onclick = () => {
      if (retrying || stopped || acknowledged) return;
      retrying = true;
      clearTimeout(late);
      ui.show(say("home.tab_wait"));
      if (!checking) check();
    };
    ui.show(say(message), button);
  }

  function askFor(asks = []) {
    if (asking && !asks.some(({ id }) => id === asking.id)) {
      asking.over.abort();
      asking = null;
    }
    if (asking || document.hidden || !onAsk || !asks.length) return;
    const { id, wish } = asks[0];
    const over = new AbortController();
    const mine = asking = { id, over };
    const reply = ({ ok, result } = {}) => tabOperation(opening, "answer", { ask: id, ok: ok === true, ...(ok && result && { result }) });
    Promise.resolve(onAsk(wish, { opening, ask: id, app, title, signal: over.signal }))
      .catch(() => ({ ok: false }))
      .then(given => (over.signal.aborted ? null : reply(given)))
      .catch(() => null)
      .finally(() => { if (asking === mine) asking = null; });
  }

  function accept(state) {
    askFor(state.status === "ready" ? state.asks : []);
    if (state.acknowledged && !acknowledged) {
      acknowledged = true;
      clearTimeout(late);
      ui.close();
      resolve(true);
    }
    if (state.status === "ended") {
      ended = state;
      restore(state.choice);
    } else if (state.status === "ready" && switched && !document.hidden && lastPress === origin) {
      // Switching back on a phone keeps the app alive for a later Done.
      lastPress = null;
      focusSource();
    } else if (state.status === "failed") {
      clearTimeout(late);
      recover("home.tab_failed");
    }
  }

  async function check() {
    if (checking || stopped || ended || (missingReply && !retrying)) return;
    clearTimeout(timer);
    checking = true;
    const exchange = retrying;
    try {
      const state = await tabOperation(opening, "status");
      if (stopped) return;
      if (exchange && !state.acknowledged) {
        const replaced = await tabOperation(opening, "retry");
        if (stopped) return;
        missingReply = false;
        if (replaced.next) {
          if (destination(replaced.next) !== app || replaced.next.opening === opening) throw new Error();
          opening = replaced.next.opening;
          present(false);
          return;
        }
        accept(replaced);
      } else {
        accept(state);
      }
    } catch {
      // A lost exchange may have retired the old opening. Its ended state
      // says nothing about the successor. Replay the exchange on Retry.
      if (exchange) missingReply = true;
      if (!stopped && !acknowledged) recover("home.tab_check");
    } finally {
      checking = false;
      if (exchange || acknowledged) retrying = false;
    }
    if (!stopped && !ended) timer = setTimeout(check, retrying ? 0 : acknowledged ? 2000 : 400);
  }

  function present(immediate) {
    waiting = false;
    const link = document.createElement("a");
    link.href = "/apps/" + app + "/#opening=" + opening;
    link.target = "_blank";
    link.rel = "noopener noreferrer";
    link.textContent = say("home.tab_open", { app: title });
    Object.assign(link.style, { display: "grid", alignItems: "center", overflowWrap: "anywhere" });
    let pressed = false;
    link.onclick = event => {
      if (pressed || stopped) return event.preventDefault();
      pressed = true;
      lastPress = origin;
      // Let the browser finish following the real link before replacing it.
      clearTimeout(timer);
      timer = setTimeout(() => {
        if (stopped || acknowledged) return;
        waiting = true;
        ui.show(say("home.tab_wait"));
        late = setTimeout(() => recover("home.tab_late"), 3000);
        check();
      }, 0);
    };
    ui.show("", link);
    if (immediate) link.click();
  }

  function reconcile() {
    if (document.hidden) {
      switched = lastPress === origin;
      return;
    }
    if (ended) restore(ended.choice);
    else if (waiting) check();
  }
  document.addEventListener("visibilitychange", reconcile, { signal: life.signal });
  window.addEventListener("pageshow", reconcile, { signal: life.signal });
  window.addEventListener("pagehide", event => {
    if (!event.persisted && !acknowledged) retire();
  }, { signal: life.signal });
  signal.addEventListener("abort", retire, { once: true });
  if (signal.aborted) retire();
  else present(direct);
  return result;
}
