// Shared by the five top-level pages. See home-tab.js for the 5a contract.
import "./words-client.js";

const ASK_MS = 5 * 60_000;
export const tabReference = value => typeof value === "string" && /^[a-zA-Z0-9_-]+$/.test(value);

// Home's page speaks with its own launch. A tab has no origin and no session:
// it names its opening wherever another page has its launch (gateway_home_tab.rs).
let homeToken = () => "";
export const tabsOfHome = token => { homeToken = token; };
const inTab = () => globalThis.origin === "null";

export async function tabOperation(opening, action, fields = {}) {
  const authority = inTab() ? opening : homeToken();
  const response = await fetch("/api/apps/home/tab", {
    method: "POST", headers: { "Content-Type": "application/json", ...(authority && { "x-elastos-home-token": authority }) },
    body: JSON.stringify({ opening, action, ...fields }),
    keepalive: action === "leave" || action === "cancel",
    signal: AbortSignal.timeout(5000),
  });
  if (!response.ok) {
    const error = new Error(say("home.tab_unavailable"));
    error.status = response.status;
    throw error;
  }
  const state = await response.json();
  if (state.opening !== opening || !["pending", "ready", "failed", "ended"].includes(state.status)
    || typeof state.acknowledged !== "boolean") throw new Error(say("home.tab_unavailable"));
  return state;
}

function explain(message) {
  const dialog = document.createElement("dialog");
  const note = document.createElement("p");
  note.textContent = message;
  const link = document.createElement("a");
  link.href = "/home/";
  link.textContent = say("home.open_home");
  Object.assign(link.style, { display: "flex", minHeight: "44px", alignItems: "center" });
  dialog.append(note, link);
  dialog.oncancel = event => event.preventDefault();
  document.body.replaceChildren(dialog);
  document.body.hidden = false;
  dialog.showModal();
}

// Shown over the app, whose draft stays below it.
function sheetOver(message, label, press, escape = press) {
  const dialog = document.createElement("dialog");
  dialog.setAttribute("aria-label", message);
  const note = document.createElement("p");
  note.setAttribute("role", "status");
  note.textContent = message;
  const button = document.createElement("button");
  button.type = "button";
  button.textContent = label;
  Object.assign(button.style, { minHeight: "44px", minWidth: "44px" });
  button.onclick = press;
  dialog.oncancel = event => { event.preventDefault(); escape(); };
  dialog.append(note, button);
  document.body.append(dialog);
  dialog.showModal();
  return { say(text) { note.textContent = text; }, close() { dialog.close(); dialog.remove(); } };
}

// open(read) passes the fixed start to the app once. Resolve read only
// after the app has accepted that item. stop releases the app's resources.
// ask(operation, fields) has Home ask the person, and gives Home's answer:
// {ok, result}. A no, a late answer and an ended tab are all {ok: false}, and
// Cancel in this tab is {ok: false, cancelled: true}.
// keeps() says whether the person has something here: a draft, or an item that
// is open. Such a page stays when a second tab with the same link has the item,
// and can take it back. pause() holds what plays meanwhile.
export function createTabClient({ target, stop, keeps = () => false, pause = () => {} }) {
  const opening = new URLSearchParams(location.hash.slice(1)).get("opening");
  const life = new AbortController();
  let visit;
  let source;
  let loading;
  let ready = false;
  let ended = false;
  let timer;
  let check = 0;
  let beside = null;
  // While the page takes the item back, only that answer says which visit counts.
  let taking = false;
  // The questions that Home has not answered, each with who waits for it.
  const asks = new Map();
  const send = (action, fields) => tabOperation(opening, action, { visit, ...fields });

  function end() {
    ended = true;
    noAnswers();
    life.abort();
    clearTimeout(timer);
    stop();
  }

  function noAnswers() {
    for (const answered of [...asks.values()]) answered({ ok: false });
  }

  function stale() {
    end();
    explain(say("home.tab_stale"));
    return false;
  }

  // Whether the page stays although Home does not count it any more.
  function elsewhere(state) {
    if (!state.elsewhere || !ready || !(beside || keeps())) return false;
    noAnswers();
    document.body.hidden = false;
    if (!beside) {
      pause();
      beside = sheetOver(say("home.tab_elsewhere"), say("home.tab_go_on_here"), takeBack, () => {});
    }
    // The second tab has closed: nobody needs to be asked.
    if (state.elsewhere === "left") takeBack();
    return true;
  }

  async function takeBack() {
    if (taking) return;
    taking = true;
    clearTimeout(timer);
    // What was asked before this is about the old visit.
    check++;
    try {
      const state = await tabOperation(opening, "start");
      if (ended) return;
      if (state.status !== "ready" || typeof state.visit !== "string" || !state.visit.trim()) return stale();
      visit = state.visit;
      beside?.close();
      beside = null;
    } catch (error) {
      if (ended) return;
      if ([401, 403, 423].includes(error.status)) return stale();
      beside?.say(say("home.tab_did_not_work"));
    } finally {
      taking = false;
    }
    // A page that was put aside meanwhile shows itself once Home has answered.
    timer = setTimeout(reconcile, document.body.hidden ? 0 : 5000);
  }

  async function reconcile() {
    clearTimeout(timer);
    if (!visit || ended || taking) return;
    const turn = ++check;
    try {
      const state = await send("status");
      if (ended || turn !== check) return;
      const stays = elsewhere(state);
      if (stays && turn !== check) return;
      if (!stays && (state.status === "ended" || state.status === "failed")) return stale();
      if (state.status === "ready") document.body.hidden = false;
      for (const { ask, ok, result } of state.answers || []) asks.get(ask)?.({ ok: ok === true, result });
    } catch (error) {
      if (ended || turn !== check) return;
      if ([401, 403, 423].includes(error.status)) return stale();
    }
    timer = setTimeout(reconcile, asks.size ? 1000 : 5000);
  }

  async function open(read) {
    if (!tabReference(opening)) return stale();
    try {
      const state = await tabOperation(opening, "start");
      if (ended) return false;
      if (!["pending", "ready"].includes(state.status) || state.target !== target
        || typeof state.visit !== "string" || !state.visit.trim()
        || typeof state.source !== "string" || !state.source.trim()
        || !state.start || typeof state.start !== "object" || Array.isArray(state.start)) return stale();
      visit = state.visit;
      source = state.source;
      // A slow read can still be cancelled by Home.
      timer = setTimeout(reconcile, 5000);
      await read(state.start, life.signal);
      if (ended) return false;
      // Runtime may have recorded readiness before the reply was lost.
      const answer = await send("ready").catch(() => send("status"));
      if (ended) return false;
      if (answer.status === "pending") throw new Error(say("home.tab_unavailable"));
      if (answer.status !== "ready" || !answer.acknowledged) return stale();
      ready = true;
      if (document.body.hidden) await reconcile();
      return !ended;
    } catch {
      if (ended) return false;
      end();
      if (visit) await send("failed").catch(() => null);
      explain(say("home.tab_unavailable"));
      return false;
    }
  }

  async function request(wish) {
    if (!ready || ended) return;
    try {
      const state = await send("request", wish);
      if (ended || elsewhere(state)) return;
      if (state.status === "ended" || state.status === "failed") return stale();
      return state;
    } catch (error) {
      if (!ended && [401, 403, 423].includes(error.status)) return stale();
      throw error;
    }
  }

  async function ask(operation, fields = {}) {
    const state = await request({ operation, ...fields });
    if (!state?.ask || ended) return { ok: false };
    return new Promise(resolve => {
      let late;
      const answered = answer => {
        clearTimeout(late);
        asks.delete(state.ask);
        over.close();
        resolve(answer);
      };
      const withdraw = (cancelled) => {
        answered({ ok: false, ...(cancelled && { cancelled }) });
        send("take_back", { ask: state.ask }).catch(() => null);
      };
      // Home asks the person there meanwhile.
      const over = sheetOver(say("home.tab_ask"), say("home.cancel"), () => withdraw(true));
      asks.set(state.ask, answered);
      // Home keeps it no longer than this either.
      late = setTimeout(withdraw, ASK_MS);
      reconcile();
    });
  }

  async function done(choice = "done") {
    if (!ready || ended) return;
    end();
    try {
      const answer = await send("done", { choice });
      if (answer.status === "ended") window.close();
    } catch {
      // Home may be gone. Keep the way back visible.
    }
    explain(say("home.tab_back", { source }));
  }

  window.addEventListener("pagehide", event => {
    if (event.persisted) {
      check++;
      document.body.hidden = true;
      clearTimeout(timer);
      return;
    }
    end();
    if (visit) send("leave").catch(() => null);
  }, { signal: life.signal });
  window.addEventListener("pageshow", event => {
    if (event.persisted) reconcile();
  }, { signal: life.signal });
  document.addEventListener("visibilitychange", () => {
    if (!document.hidden) reconcile();
  }, { signal: life.signal });

  return { open: read => loading ||= open(read), request, ask, done };
}
