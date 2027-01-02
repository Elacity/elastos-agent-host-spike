// The apps inside the windows. The view says which window has which app; this
// file starts the app, puts its page or its screen there and speaks the few
// messages that Home has with an app: where the person is, what to show next,
// how a window closes. The view hears only what became of it.
import "../words.js";
import { chatGoes, chatPlace, chatHandoff, clearChatHandoff } from "../chat-place.js";
import { isHomesOwnPage, pageQuery, refusalIn, signInRefused } from "../shell-system.js?v=home-20261224s";
import { restorableQuery, newBrowserInstance } from "./starts.js";

const OPAQUE = "null";
const CONNECTOR = "wallet-walletconnect";
const NAVIGATES = new Set(["library", "archive-manager", "gba-emulator", "chat-room"]);
const RENEWS = new Set(["system", "inbox", "chat-room", "people", "assistant", "library", "marketplace"]);
const SANDBOX = ["allow-downloads", "allow-forms", "allow-modals", "allow-pointer-lock", "allow-scripts"];
const SYSTEM_SANDBOX = ["allow-top-navigation-by-user-activation", "allow-top-navigation-to-custom-protocols"];
export const ALLOW = "autoplay; fullscreen *";
const REVEAL_MS = 1500;
// After this time an app that is still opening says so. It can take minutes.
const SLOW_MS = 5_000;
const REQUEST_MS = 15_000;
// Four attempts of the Runtime with their pauses. The Browser says "pending"
// while it works on it, up to its own limit for opening a page.
const CLOSE_MS = 50_000;
const CLOSE_MOST_MS = 360_000;
const RENEW_MS = 30_000;

// Said when they are needed: the person may choose another language meanwhile.
const REFUSALS = {
  runtime_launch_deadline: "home-gui.the_app_did_not_start_home_ran_out_of_time",
  runtime_unavailable: "home-gui.home_could_not_reach_runtime_open_home_again",
  runtime_attach_failed: "home-gui.home_could_not_connect_to_the_running_runtime",
  "managed local runtime could not start": "home-gui.home_could_not_start_runtime_open_home_again",
  access_not_held: "home-gui.you_need_the_pass_for_this_app",
  access_no_copy: "home-gui.you_have_no_copy_of_this_app_that_you_can",
  access_no_wallet: "home-gui.you_need_the_pass_for_this_app_add_the_wallet",
  access_wallet_yes: "home-gui.your_wallet_has_to_say_yes_to_this_app",
  access_contract_wallet: "home-gui.a_contract_wallet_holds_the_pass_for_this_app",
  access_sign_in: "home-gui.sign_in_to_open_this_app",
  access_unchecked: "home-gui.home_could_not_check_your_pass_right_now_try",
  access_web: "home-gui.home_may_not_ask_for_your_pass_yet_an_owner",
  access_not_supported: "home-gui.this_home_cannot_check_the_pass_for_this_app_3",
};
const RAIL_COMMANDS = {
  refresh: "refresh",
  activity: "open-activity",
  settings: "open-settings",
  hide_balances: "toggle-privacy",
  close_overlays: "close-overlays",
};
// Home wrote these sentences for the person.
const FOR_THE_PERSON = new Set([
  "publisher_changed", "closed_to_visitors", "runtime_left_running", "bundle_missing", "part_refused",
]);

export function hasKeys(value, keys) {
  if (!value || typeof value !== "object" || Array.isArray(value)) return false;
  const actual = Object.keys(value).sort();
  const expected = [...keys].sort();
  return actual.length === expected.length && actual.every((key, at) => key === expected[at]);
}

export function tokenOf(route) {
  try {
    return new URLSearchParams(new URL(route, "http://home.invalid").hash.slice(1)).get("home_token") || "";
  } catch {
    return "";
  }
}

function browserInstanceOf(route) {
  try {
    return new URL(route, "http://home.invalid").searchParams.get("browser_instance") || "";
  } catch {
    return "";
  }
}

// Where Home's page says that a window shows the larger screen of an app
// (docs/UI_V03.md, home-screen-frames.js).
const SCREEN = "/home/screen";

/** The launch of an app with the larger screen, or null. */
export function screenOf(route) {
  try {
    const url = new URL(route, "http://home.invalid");
    const of = (name) => url.searchParams.get(name) || "";
    return url.pathname === SCREEN && of("app")
      ? { app: of("app"), run: of("run"), title: of("title"), token: tokenOf(route) } : null;
  } catch {
    return null;
  }
}

/** What a page of Home was told by its names, as the app of the same name that
    Home draws hears it: one start value. */
export function drawnQuery(app, { start, browser_instance: _instance, browser_restore: _restore, ...query }) {
  const { run, ...names } = query;
  if (app === "wallet" && !start && Object.keys(names).length > 0) return { start: JSON.stringify(names) };
  if (app === "browser" && typeof query.url === "string") {
    return query.url ? { start: JSON.stringify({ address: query.url }) } : run ? { run } : {};
  }
  return start ? { ...query, start } : query;
}

export function sandboxFor(target) {
  return (target === "system" ? [...SANDBOX, ...SYSTEM_SANDBOX] : SANDBOX).join(" ");
}

// The words for a start that did not work, and whether to try again helps.
export function refusalOf(error, title) {
  const detail = typeof error?.launchDetail === "string" ? error.launchDetail.trim() : "";
  if (error?.launchUnconfirmed) {
    return { words: say("home-gui.title_may_still_be_opening_if_it_does_not", { title }), again: true };
  }
  if (FOR_THE_PERSON.has(error?.launchStatus) && detail) return { words: say.again(detail), again: false };
  if (Object.hasOwn(REFUSALS, detail)) return { words: say(REFUSALS[detail]), again: !detail.startsWith("access_not") };
  if (detail.includes("documents launch requires a selected document")) {
    return { words: say("home-gui.open_a_file_from_library"), again: false };
  }
  if (detail.includes("app_too_large:") || /component (file )?is larger than the \d+ byte limit/.test(detail)) {
    return { words: say("home-gui.this_app_is_too_large_to_open"), again: false };
  }
  if (detail.includes("v2 resident cap")) {
    return { words: say("home-gui.too_many_apps_are_open_close_one_that_you_do"), again: true };
  }
  if (detail.includes("v2 places are busy")) {
    return { words: say("home-gui.home_could_not_make_room_for_this_app_in_time"), again: true };
  }
  if (detail.includes("v2 person share")) {
    return { words: say("home-gui.you_have_as_many_apps_open_as_this_home_keeps"), again: true };
  }
  if (detail.includes("app_not_prepared:")) {
    return { words: say("home-gui.this_app_could_not_be_prepared_open_it_again"), again: true };
  }
  if (detail.includes("app_worker_unavailable:")) {
    return { words: say("home-gui.home_could_not_start_the_program_that_runs"), again: true };
  }
  if (detail.startsWith("runtime launch failed (")) {
    return { words: say("home-gui.runtime_refused_to_open_this_app"), again: true };
  }
  const { code, message, error: words } = refusalIn(error);
  // Files that are not the signed ones: Home's sentence about them, and never the technical cause.
  if (code === "capsule_admission_refused") {
    const told = typeof message === "string" ? message.trim() : "";
    return { words: told ? say.again(told) : say("home-gui.runtime_refused_to_open_this_app"), again: true };
  }
  if (typeof words === "string" && words.trim()) return { words: say.again(words.trim()), again: true };
  return { words: say("home-gui.the_app_did_not_start_try_again"), again: true };
}

function failed(launched) {
  const status = typeof launched.launch_status === "string" ? launched.launch_status.trim() : "";
  if (status === "" || status === "launched") return null;
  const error = new Error(say.english("home-gui.the_app_did_not_start"));
  error.launchStatus = status;
  error.launchDetail = launched.launch_detail;
  if (status === "unconfirmed") error.launchUnconfirmed = true;
  return error;
}

export function createContents({
  home, starts, tell, launch, screens, doc = document, view = window, log = console,
  uuid = () => view.crypto.randomUUID(), homeOrigin = "", frameFor = () => null, preferences = () => ({}),
}) {
  const entries = new Map();
  // Window ids already closed here while the view has not removed them yet.
  const closed = new Set();
  let serial = 0;
  // The window that has the focus, and how often that changed.
  let front = null;
  let went = 0;

  // One that waits for the view to call it by its new name has its window still.
  const live = (entry) => entries.get(entry.id) === entry || [...adopted.values()].includes(entry);
  const post = (entry, message) => {
    const target = entry.frame?.contentWindow;
    if (!target) return false;
    // The page has no origin of its own to name. The frame itself is the address.
    target.postMessage(message, "*");
    return true;
  };
  function announce(entry, now) {
    if (now === "opening" || now === "home_page" || now.open) [entry.refused, entry.ended] = [null, false];
    if (now.refused) entry.refused = now;
    tell([{ content: { id: entry.id, now } }]);
    return true;
  }

  const body = (id) => entries.get(id)?.body || null;
  // What the window starts with the next time, or null for one that does not
  // come back.
  function kept(id) {
    const entry = entries.get(id);
    if (!entry || entry.app === CONNECTOR || entry.first) return null;
    // A talk that Home refused does not come back. One that still opens does.
    if (entry.app === "chat-room" && !entry.route && entry.refused) return null;
    const query = restorableQuery(entry.app, entry.query, newBrowserInstance);
    if (entry.app === "system" && isHomesOwnPage(entry.route)) return { ...query, view: "page" };
    if (!query || !entry.run) return query;
    // Its run knows what it was opened with, and does not hear it twice.
    const { start: _start, browser_instance: _instance, ...place } = query;
    return { ...place, run: entry.run };
  }

  /** `act` puts the body of this window to another place. A browser that cannot
      move a frame loads its page anew, and Home takes nothing from a second page
      with the launch of the first. So the window goes on with a new launch. */
  function moves(id, act) {
    const entry = entries.get(id);
    if (entry?.frame?.moves) return entry.frame.moves(act);
    const query = entry?.frame && entry.body.isConnected ? kept(id) : null;
    if (query) clear(entry);
    act();
    if (query) void begin(entry, { target: entry.app, query, restored: true });
    return undefined;
  }

  // -- starting --------------------------------------------------------------

  // What is asked of an app waits until its window has it, or has none.
  function begin(entry, start) {
    entry.starting = opens(entry, start);
    return entry.starting;
  }

  async function opens(entry, start) {
    const turn = (entry.turn += 1);
    const current = () => live(entry) && entry.turn === turn;
    announce(entry, "opening");
    let note = null;
    const slow = view.setTimeout(() => {
      if (!current()) return;
      note = doc.createElement("p");
      note.className = "desk-opening";
      note.setAttribute("role", "status");
      note.textContent = say("home-gui.target_title_is_still_opening", { targetTitle: entry.title || home.titleOf(entry.app) });
      entry.body.append(note);
    }, SLOW_MS);
    try {
      if (!start) throw Object.assign(new Error("gone"), { launchDetail: "", launchStatus: "gone" });
      entry.app = start.target;
      entry.query = { ...start.query };
      entry.first = start.further?.first || null;
      entry.number = start.further?.number || 0;
      if (home.draws(entry.app)) entry.query = drawnQuery(entry.app, entry.query);
      else if (entry.app === "browser") entry.query.browser_instance ||= newBrowserInstance();
      const query = entry.app === "browser" && !home.draws("browser")
        ? { ...entry.query, browser_restore: start.restored ? "1" : "0" } : entry.query;
      const launched = start.launched || await launch(entry.app, query);
      if (!current()) return void unseen(entry, launched);
      const refusal = failed(launched);
      if (launched.attach_kind === "component") {
        if (refusal) throw refusal;
        mountScreen(entry, launched);
      } else if (launched.attach_kind === "iframe") {
        if (entry.app === "system" && isHomesOwnPage(launched.route)
          && [...entries.values()].some(other => other !== entry && isHomesOwnPage(other.route))) {
          announce(entry, { refused: { words: say("home-gui.this_page_is_shown_in_another_window"), again: false } });
          return false;
        }
        // System opens even then: it has the way to repair what is wrong.
        if (refusal && entry.app !== "system") throw refusal;
        mountPage(entry, launched);
      } else {
        throw new Error(say.english("home-gui.unsupported_attach_kind_attach_kind", { attach_kind: launched.attach_kind || "unknown" }));
      }
      // The next time it shows the same run, while that goes on.
      const run = screenOf(entry.route)?.run || "";
      if (entry.app === "chat-room") entry.query = chatPlace(query);
      if (entry.run !== run) home.placesChanged();
      entry.run = run;
      const named = entry.first?.names.get(entry.number) || (launched.title && home.titleOf(entry.app, launched.title));
      const title = typeof named === "string" ? named.trim().slice(0, 200) : "";
      // Home can return the page even when the app was requested.
      const page = entry.app === "system" && isHomesOwnPage(entry.route);
      announce(entry, page ? "home_page" : { open: { title } });
      return true;
    } catch (error) {
      if (!current()) return;
      if (signInRefused(error)) home.unlock();
      log.error(say("home-gui.failed_to_open_app", { app: entry.app }), error);
      announce(entry, { refused: refusalOf(error, entry.title || entry.app) });
      return false;
    } finally {
      view.clearTimeout(slow);
      note?.remove();
    }
  }

  // An app that Home draws has opened, and the window that asked for it shows
  // something else or is gone. Another one may show the same run by now, or be on
  // its way to it. If none does, the app would go on where nobody sees it.
  async function unseen(entry, launched) {
    if (failed(launched)) return;
    if (launched.attach_kind === "component") {
      if (launched.opening) screens.unused(launched.opening);
      return;
    }
    const screen = screenOf(launched.route || "");
    if (!screen) return;
    const others = [...entries.values()].filter((other) => other === entry || other.app === entry.app);
    await Promise.all(others.map((other) => other.starting));
    if ([...entries.values()].some((other) => screenOf(other.route)?.run === screen.run)) home.launchUnused(screen.token);
    else home.screenClosed(screen.token, 0);
  }

  function clear(entry) {
    clearChatHandoff(entry);
    for (const end of entry.ends.splice(0)) end();
    entry.frame = null;
    entry.route = "";
    entry.navigation = null;
    entry.body.replaceChildren();
    delete entry.body.dataset.ready;
  }

  function mountPage(entry, launched) {
    clear(entry);
    // What Home draws needs no page in Home's own one: an app, and Home's page for System.
    const drawn = (screenOf(launched.route) || isHomesOwnPage(launched.route)) && frameFor(launched.route);
    const frame = drawn || doc.createElement("iframe");
    frame.className = "window-frame";
    if (drawn) entry.ends.push(() => drawn.close());
    else {
      frame.title = home.titleOf(entry.app, launched.title);
      frame.setAttribute("allow", ALLOW);
      frame.setAttribute("sandbox", sandboxFor(launched.target));
    }
    entry.frame = frame;
    if (frame.asks) {
      entry.writing = 0;
      frame.addEventListener("input", () => { entry.writing += 1; }, true);
    }
    entry.loaded = false;
    // Wallet and Inbox have a narrow form for the place beside the windows.
    const route = new URL(launched.route, homeOrigin);
    if (entry.presentation) route.searchParams.set("presentation", entry.presentation);
    entry.route = route.href;
    frame.dataset.route = route.href;
    // The app paints first and is shown then. A slow one is shown all the same.
    const reveal = () => {
      frame.classList.add("is-ready");
      entry.body.dataset.ready = "true";
    };
    const timer = view.setTimeout(reveal, REVEAL_MS);
    entry.ends.push(() => view.clearTimeout(timer));
    frame.addEventListener("load", () => {
      if (!live(entry) || entry.frame !== frame) return;
      entry.loaded = true;
      post(entry, { type: "elastos:ui-preference", preferences: preferences() });
      probe(entry, true);
      reveal();
      home.loaded?.(entry);
      entry.raised = false;
      raise(entry);
      for (const message of entry.waiting.splice(0)) post(entry, message);
    });
    if (drawn) {
      // It is drawn where it stands.
      entry.body.append(frame);
      frame.src = route.href;
      return;
    }
    frame.src = elastosWords.addressed(route.href);
    entry.body.append(frame);
  }

  // The page of the Assistant shows its room when it hears that the desktop does,
  // and its box for writing with it. It holds both until it can (home-agent-gate.js).
  function raise(entry) {
    if (entry.app !== "assistant" || !entry.loaded || screenOf(entry.route) || entry.raised === entry.shown) return;
    entry.raised = entry.shown;
    if (!entry.shown) return void post(entry, { type: "home-agent:close" });
    post(entry, { type: "home-agent:open", query: {} });
    post(entry, { type: "home-agent:shelf-handover", on: true });
  }

  // An app without a page: Home reads its screen and draws it here.
  function mountScreen(entry, launched) {
    clear(entry);
    const app = launched.capsule_id || launched.target || entry.app;
    const opening = launched.opening || app;
    entry.capsule = opening;
    entry.ends.push(screens.mount(entry.body, app, opening, {
      title: home.titleOf(entry.app, launched.title), openedAs: entry.app,
      // The window says that it has ended, once, with the way to open it again.
      // Beside that stands the cause, when Home has one.
      ended(why) {
        if (!live(entry) || entry.capsule !== opening) return;
        entry.ended = true;
        const words = why === say.english("cli.the_app_ended") ? "" : say.again(why);
        announce(entry, { refused: { words, again: true } });
      },
    }));
    entry.body.dataset.ready = "true";
  }

  // -- what an app shows next ------------------------------------------------

  // The person is somewhere else in the app. Home remembers it for the window.
  function probe(entry, again = false) {
    if (!NAVIGATES.has(entry.app) || !live(entry) || !entry.frame?.contentWindow
      || restorableQuery(entry.app, entry.query, newBrowserInstance) === null) return false;
    const token = tokenOf(entry.route);
    if (!token) return false;
    const source = entry.frame.contentWindow;
    if (again || entry.navigation?.source !== source || entry.navigation.route !== entry.route) {
      entry.navigation = { source, route: entry.route, token, requestId: uuid(), nonce: "", sequence: -1 };
    }
    return post(entry, {
      type: "elastos.home.navigation.request/v1", homeToken: token, requestId: entry.navigation.requestId,
    });
  }

  function navigated(entry, data) {
    const record = entry.navigation;
    if (!record || !live(entry) || entry.frame?.contentWindow !== record.source || entry.route !== record.route
      || !hasKeys(data, ["type", "homeToken", "requestId", "documentNonce", "sequence", "phase", "query"])
      || data.type !== "home:navigation-hint" || data.homeToken !== record.token
      || data.requestId !== record.requestId || typeof data.documentNonce !== "string"
      || !/^[A-Za-z0-9-]{1,64}$/.test(data.documentNonce)
      || (record.nonce && record.nonce !== data.documentNonce)
      || !Number.isSafeInteger(data.sequence) || data.sequence < 0 || data.sequence <= record.sequence
      || !["state", "unloading"].includes(data.phase)
      || (data.query !== null && !validPlace(entry.app, data.query))) return false;
    if (data.phase === "unloading") {
      if (data.query !== null || !record.nonce) return false;
      entry.navigation = null;
      return true;
    }
    record.nonce = data.documentNonce;
    record.sequence = data.sequence;
    // Null means that this page is still loading, not that nothing is chosen.
    if (data.query !== null && JSON.stringify(data.query) !== JSON.stringify(entry.query)) {
      entry.query = { ...data.query };
      home.placesChanged();
    }
    return true;
  }

  // One after the other: two askings on their way at once can arrive the other
  // way round, and the app would show what was asked for first. An app that is
  // still opening hears it when it is there.
  function show(entry, start) {
    // The windows of one run are one app.
    const first = entry.first || entry;
    const before = first.turning;
    const number = first.asked = (first.asked || 0) + 1;
    const then = went;
    // An earlier request brings no window of Chat forward any more.
    if (entry.app === "chat-room") clearChatHandoff(first);
    const shown = first.turning = (async () => {
      await before?.catch(() => {});
      for (let starting; starting !== entry.starting;) await (starting = entry.starting);
      // The latest one counts, and only while the person has not gone on.
      return shows(entry, start, () => first.asked === number && went === then);
    })();
    // Whoever asked waits to hear whether it is there.
    if (start?.complete) shown.then(start.complete, () => start.complete(false));
    return shown;
  }

  // The page of an app hears it when it has loaded.
  function hearsPage(entry, message) {
    if (entry.loaded) return post(entry, message);
    entry.waiting.push(message);
    return true;
  }

  // An app that is open shows what somebody asked for.
  async function shows(entry, start, newest) {
    if (!start || !live(entry)) return false;
    const query = start.query;
    const named = Object.keys(query).length > 0;
    const token = () => tokenOf(entry.route);
    if (!named) return true;
    // Nothing opened in this window, or its app has ended: it starts with this,
    // and what the window said about that goes.
    if (entry.refused || (!entry.frame && !entry.capsule)) return begin(entry, start);
    if (screenOf(entry.route)) return hears(entry, start, newest);
    switch (entry.app) {
      case "browser":
        return typeof query.url === "string" && query.url !== ""
          && hearsPage(entry, { type: "elastos.browser.navigate/v1", homeToken: token(), url: query.url });
      case "chat-room":
        return hearsPage(entry, {
          type: "elastos.chat.navigate/v1", homeToken: token(),
          query: typeof query.find === "string" ? { find: query.find } : chatPlace(query),
        });
      case "people": {
        if (entry.frame) return hearsPage(entry, { type: "elastos.people.navigate/v1", homeToken: token(), query });
        // A single running component receives the selector through Home's launch.
        const turn = entry.turn += 1;
        const launched = await launch(entry.app, query);
        if (!live(entry) || turn !== entry.turn) {
          void unseen(entry, launched);
          return false;
        }
        const refusal = failed(launched);
        if (refusal) throw refusal;
        if (launched.attach_kind !== "component") return false;
        if ((launched.opening || launched.capsule_id) !== entry.capsule) {
          mountScreen(entry, launched);
          // The one before can have ended meanwhile, and the window said so.
          if (entry.refused) announce(entry, { open: { title: "" } });
        }
        entry.query = { ...query };
        home.placesChanged();
        return true;
      }
      case "marketplace":
        return hearsPage(entry, { type: "elastos.marketplace.navigate/v1", homeToken: token(), query });
      case "system":
        return ask(entry, "system", { action: "navigate", query: pageQuery(query) });
      case "inbox":
      case "wallet":
        return select(entry, query);
      case "assistant":
        return hearsPage(entry, { type: "home-agent:open", query });
      default: {
        // This app has no word for it. It starts again with the new value.
        return begin(entry, start);
      }
    }
  }

  const bringsWindow = (first) => (number) => {
    const chosen = number ? [...entries.values()].find((other) => other.first === first && other.number === number) : first;
    if (chosen && live(chosen) && front !== chosen) tell([{ did: { into: { id: chosen.id } } }]);
  };

  // The person pressed "Go to that window" in this window of Chat. The press may
  // bring this one forward first; that is no step to something else.
  function chatWindowGoes(entry, talk) {
    const first = entry.first || entry;
    chatGoes(first, entry, talk, bringsWindow(first));
  }

  // An app that Home draws goes on with its run and hears the start value there,
  // so what the person has not sent stays. Home answers with another run only
  // when that one is over; its window shows the new one then.
  async function hears(entry, start, newest) {
    const { run: _run, ...query } = drawnQuery(entry.app, start.query);
    const first = entry.first || entry;
    // Home answers null here when the running app has the start value.
    async function launchStart() {
      const open = live(first) && screenOf(first.route);
      if (!open) return false;
      const launched = await launch(first.app, { ...query, open_run: open.run });
      const refusal = failed(launched);
      if (refusal) throw refusal;
      if (!live(first) || first.run !== open.run) {
        void unseen(first, launched);
        return false;
      }
      const now = screenOf(launched.route);
      if (now?.run !== open.run) return launched;
      if (now.token !== open.token) home.launchUnused(now.token);
      return null;
    }
    const save = (place) => {
      first.query = place;
      home.placesChanged();
    };
    let fresh;
    if (first.app === "chat-room" && newest()) {
      fresh = await chatHandoff(first, query, {
        launch: launchStart, timers: view, save,
        multiple: () => [...entries.values()].some((other) => other.first === first),
        raise: bringsWindow(first),
      });
    } else {
      // Somebody asked for something else since, so this one brings nothing forward.
      fresh = await launchStart();
      const place = first.app === "chat-room" ? chatPlace(query) : {};
      if (fresh === null && place.conversation_id) save(place);
    }
    return fresh ? begin(first, { ...start, launched: fresh }) : fresh === null;
  }

  function select(entry, query) {
    const field = entry.app === "inbox" ? "notification_id"
      : Object.hasOwn(query, "wallet_entry") ? "wallet_entry" : "wallet_request";
    if (!hasKeys(query, [field]) || !/^[a-zA-Z0-9:._-]{1,256}$/.test(query[field])) return false;
    const cmd = entry.app === "inbox" ? "select-notification"
      : field === "wallet_entry" ? "open-entry" : "review-request";
    return ask(entry, entry.app, { cmd, query: { [field]: query[field] } });
  }

  // A request to the page of an app, in three steps: it says that it is ready,
  // it gets the request, it answers. One at a time.
  async function ask(entry, name, request) {
    // A scene can ask the page to do something in the same turn that opens it.
    await entry.starting;
    while (entry.request) await entry.request;
    if (!live(entry)) return false;
    const frame = entry.frame;
    const source = frame?.contentWindow;
    const homeToken = tokenOf(entry.route);
    if (!source || !homeToken) return false;
    const requestId = uuid();
    entry.sequence = (entry.sequence || 0) + 1;
    // The computer's clock can be put back while an app opens, so waits are
    // measured without it. The app compares with the clock, and gets what is left.
    const endsAt = view.performance.now() + REQUEST_MS;
    let finish;
    const answer = new Promise((resolve) => { finish = resolve; });
    let nonce = "";
    let timer = view.setTimeout(() => finish(false), REQUEST_MS);
    const ready = () => source.postMessage({
      type: `elastos.${name}.window-ready.request/v1`, homeToken, requestId,
    }, "*");
    const listen = (event) => {
      const data = event.data;
      if (event.source !== source || event.origin !== OPAQUE || !data || data.homeToken !== homeToken) return;
      if (entry.frame?.contentWindow !== source) return finish(false);
      if (data.type === "home:app-unloading" && hasKeys(data, ["type", "homeToken", "documentNonce"])
        && (!nonce || data.documentNonce === nonce)) finish(false);
      else if (data.type === "home:app-ready" && hasKeys(data, ["type", "homeToken", "documentNonce"])) {
        if (nonce && data.documentNonce !== nonce) finish(false);
        else if (!nonce && entry.loaded) ready();
      } else if (data.type === `elastos.${name}.window-ready.result/v1`
        && hasKeys(data, ["type", "homeToken", "requestId", "documentNonce"]) && data.requestId === requestId
        && /^[a-zA-Z0-9-]{1,64}$/.test(String(data.documentNonce))) {
        if (nonce) {
          if (data.documentNonce !== nonce) finish(false);
          return;
        }
        nonce = data.documentNonce;
        const shared = { homeToken, requestId, documentNonce: nonce, sequence: entry.sequence };
        if (name === "system") {
          // The person's own decision has no limit in time.
          if (request.action === "save") view.clearTimeout(timer);
          source.postMessage({
            type: "elastos.system.window.request/v1", ...shared, action: request.action, query: request.query || {},
          }, "*");
        } else {
          source.postMessage({
            type: `elastos:${name}-chrome-command`, cmd: request.cmd, ...shared,
            expiresAt: Date.now() + Math.floor(endsAt - view.performance.now()), query: request.query,
          }, "*");
        }
      } else if (nonce && data.type === `elastos.${name}.window.result/v1`
        && hasKeys(data, ["type", "homeToken", "requestId", "documentNonce", "ok"])
        && data.requestId === requestId && data.documentNonce === nonce && typeof data.ok === "boolean") {
        finish(data.ok);
      }
    };
    entry.request = answer;
    entry.ends.push(() => finish(false));
    view.addEventListener("message", listen);
    if (entry.loaded) ready();
    else frame.addEventListener("load", ready, { once: true });
    const ok = await answer;
    frame.removeEventListener("load", ready);
    view.clearTimeout(timer);
    view.removeEventListener("message", listen);
    if (entry.request === answer) entry.request = null;
    return ok;
  }

  // -- the end of a window ---------------------------------------------------

  // An app with the larger screen hears that a window of it is closed. The
  // first one takes the others with it.
  function leave(entry) {
    const screen = screenOf((entry.first || entry).route);
    if (screen && !entry.gameClosing) home.screenClosed(screen.token, entry.number);
    // Home learns that its own page of System is closed too.
    const page = !screen && isHomesOwnPage(entry.route) ? tokenOf(entry.route) : "";
    if (page) home.screenClosed(page, 0);
    if (!screen || entry.first) return;
    for (const other of [...entries.values()]) {
      if (other.first === entry) tell([{ content: { id: other.id, now: "gone" } }]);
    }
  }

  function end(entry) {
    if (!live(entry)) return;
    entries.delete(entry.id);
    leave(entry);
    clear(entry);
    home.placesChanged();
  }

  // The Browser has a live page in Home's machine. It ends that first.
  function closeBrowser(entry) {
    if (entry.closing) return entry.closing;
    const source = entry.frame?.contentWindow;
    const homeToken = tokenOf(entry.route);
    const browserInstance = entry.query.browser_instance || "";
    if (!source || !homeToken || !browserInstance) return Promise.resolve(!source);
    const requestId = uuid();
    const began = view.performance.now();
    let bound = null;
    entry.closing = new Promise((resolve) => {
      let timer = 0;
      const finish = (closed) => {
        view.clearTimeout(timer);
        view.removeEventListener("message", listen);
        entry.closing = null;
        resolve(closed);
      };
      const wait = () => {
        view.clearTimeout(timer);
        timer = view.setTimeout(() => finish(false), Math.max(0, Math.min(CLOSE_MS, began + CLOSE_MOST_MS - view.performance.now())));
      };
      const listen = (event) => {
        const data = event.data;
        if (event.origin !== OPAQUE || event.source !== source || !hasKeys(data, ["type", "requestId", "homeToken",
          "browserInstance", "state", "pageId", "generation", "cleanupId", "terminalKind", "reason"])
          || data.type !== "elastos.browser.window-close.result/v1" || data.requestId !== requestId
          || data.homeToken !== homeToken || data.browserInstance !== browserInstance
          || ["pageId", "cleanupId", "terminalKind", "reason"].some((key) => typeof data[key] !== "string")
          || !Number.isSafeInteger(data.generation) || data.generation < 0) return;
        const cycle = { pageId: data.pageId, generation: data.generation, cleanupId: data.cleanupId };
        const same = !bound || JSON.stringify(bound) === JSON.stringify(cycle);
        const named = Boolean(data.pageId && data.cleanupId);
        if (data.state === "pending") {
          if (data.terminalKind || !data.reason || !same || named !== Boolean(data.pageId || data.cleanupId)
            || (!named && data.generation !== 0)) return;
          if (named) bound ||= cycle;
          wait();
        } else if (data.state === "error") {
          if (!data.terminalKind && data.reason) finish(false);
        } else if (data.state === "terminal" && data.reason === "") {
          const closed = ["closed", "already_absent"].includes(data.terminalKind) && named && bound && same;
          const none = data.terminalKind === "no_page" && !bound && !data.pageId && !data.cleanupId && data.generation === 0;
          if (closed || none) finish(true);
        }
      };
      view.addEventListener("message", listen);
      entry.ends.push(() => finish(false));
      wait();
      source.postMessage({ type: "elastos.browser.window-close.request/v1", requestId, homeToken, browserInstance }, "*");
    });
    return entry.closing;
  }

  async function close(id) {
    const entry = entries.get(id);
    if (!entry) {
      closed.add(id);
      return tell([{ content: { id, now: "gone" } }]);
    }
    const screen = screenOf(entry.route);
    if (screen?.app === "gba-emulator" && !entry.first) {
      if (entry.gameClosing) return entry.gameClosing;
      entry.gameClosing = home.screenClosed(screen.token, 0, true);
      if (!await entry.gameClosing) {
        entry.gameClosing = null;
        if (live(entry)) announce(entry, "stays");
        return undefined;
      }
    }
    if (entry.app === "browser" && entry.frame && !screen && !await closeBrowser(entry)) {
      if (live(entry)) announce(entry, "stays");
      return undefined;
    }
    // A close covers only the frames and words that each window checked.
    const group = () => [entry, ...[...entries.values()].filter(other => other.first === entry)];
    const checked = new Map();
    const refuse = (other) => {
      if (live(entry)) announce(entry, "unsaved");
      if (other !== entry && live(other)) announce(other, "unsaved");
    };
    for (const member of group()) {
      const { frame, writing } = member;
      if (!frame?.asks) continue;
      checked.set(member, { frame, writing });
      if (!await frame.asks()) return refuse(member);
    }
    if (!live(entry)) return undefined;
    // Nobody can type between this last check and taking the group away.
    const members = group();
    for (const member of members) {
      const saved = checked.get(member);
      if (member.frame?.asks && (saved?.frame !== member.frame || saved.writing !== member.writing)) return refuse(member);
    }
    for (const member of members.reverse()) {
      end(member);
      closed.add(member.id);
      tell([{ content: { id: member.id, now: "gone" } }]);
    }
    return undefined;
  }

  // -- a right that Home renews ----------------------------------------------

  // The page keeps what the person wrote. Only its launch is a new one.
  function renew(token, launched, apply) {
    const entry = byToken(token);
    const fresh = tokenOf(launched?.route || "");
    let route;
    try { route = new URL(launched?.route, homeOrigin); } catch { return false; }
    // An app with the larger screen goes on with the run that its window shows.
    // A game runs in its viewer, which the window shows already.
    const screen = screenOf(route.href);
    const shown = screenOf(entry?.route || "");
    // A page takes no launch of the app of the same name, and gives back none.
    const known = screen ? Boolean(shown) && [entry.app, shown.app].includes(screen.app)
      : !shown && RENEWS.has(entry?.app) && route.pathname === `/apps/${entry.app}/`;
    // An answer to Home that is still open names the launch it was asked with.
    if (!entry || entry.request || entry.app !== launched?.target || !entry.frame?.contentWindow || !known
      || launched.attach_kind !== "iframe" || failed(launched) || route.origin !== homeOrigin
      || route.username || route.password || !fresh || fresh === token) return false;
    if (!apply) return true;
    entry.route = route.href;
    entry.frame.dataset.route = route.href;
    entry.navigation = null;
    probe(entry, true);
    return true;
  }

  function renewBrowser(token, browserInstance, timeoutMs = RENEW_MS) {
    const entry = byToken(token);
    if (!entry || entry.app !== "browser" || !browserInstance || entry.query.browser_instance !== browserInstance
      || browserInstanceOf(entry.route) !== browserInstance) return Promise.resolve(null);
    entry.renewal ||= renewBrowserOnce(entry, token, browserInstance, timeoutMs)
      .finally(() => { entry.renewal = null; });
    return entry.renewal;
  }

  async function renewBrowserOnce(entry, homeToken, browserInstance, timeoutMs) {
    const launched = await launch("browser", { ...entry.query, browser_restore: "1" },
      { renewHomeToken: homeToken, timeoutMs });
    if (!live(entry)) return null;
    const fresh = tokenOf(launched?.route || "");
    if (launched?.target !== "browser" || launched.attach_kind !== "iframe" || failed(launched)
      || browserInstanceOf(launched.route) !== browserInstance || !fresh || fresh === homeToken) {
      throw new Error(say.english("home-gui.browser_authority_renewal_returned_an_invalid"));
    }
    const frame = entry.frame;
    const requestId = uuid();
    await new Promise((resolve, reject) => {
      const finish = (error) => {
        view.clearTimeout(timer);
        view.removeEventListener("message", listen);
        frame.removeEventListener("load", unloaded);
        if (error) reject(error); else resolve();
      };
      const unloaded = () => finish(new Error(say.english("home-gui.browser_reloaded_during_session_renewal")));
      const listen = (event) => {
        const data = event.data;
        if (event.source !== frame.contentWindow || event.origin !== OPAQUE || !live(entry)
          || !hasKeys(data, ["type", "requestId", "homeToken", "browserInstance", "freshHomeToken", "ok"])
          || data.type !== "elastos.browser.authority-committed/v1" || data.requestId !== requestId
          || data.homeToken !== homeToken || data.freshHomeToken !== fresh
          || data.browserInstance !== browserInstance || typeof data.ok !== "boolean") return;
        finish(data.ok ? null : new Error(say.english("home-gui.browser_could_not_renew_its_page_authority")));
      };
      const timer = view.setTimeout(() => finish(new Error(say.english("home-gui.browser_session_renewal_timed_out"))), timeoutMs);
      view.addEventListener("message", listen);
      frame.addEventListener("load", unloaded, { once: true });
      frame.contentWindow.postMessage({
        type: "elastos.browser.authority-commit/v1", requestId, homeToken, freshHomeToken: fresh, browserInstance,
      }, "*");
    });
    if (!live(entry)) return null;
    entry.route = new URL(launched.route, homeOrigin).href;
    frame.dataset.route = entry.route;
    return { browserInstance, freshHomeToken: fresh };
  }

  // -- the outside -----------------------------------------------------------

  function byToken(token) {
    if (!token) return null;
    return [...entries.values()].find((entry) => !entry.first && tokenOf(entry.route) === token) || null;
  }

  // What an app with the larger screen asks for its windows. Home checked it.
  function screenAsks(command, { homeToken, window: number, title, count }) {
    const first = byToken(homeToken);
    if (!first || !screenOf(first.route)) return false;
    const entry = number === 0 ? first
      : [...entries.values()].find((other) => other.first === first && other.number === number);
    if (command === "badge-screen") return Boolean(announce(first, { counts: count }));
    if (command === "close-screen-window") {
      return number > 0 && Boolean(entry) && Boolean(tell([{ content: { id: entry.id, now: "gone" } }]));
    }
    // The name of the app stays beside the name of the window.
    const app = screenOf(first.route).title || home.titleOf(first.app);
    const named = (title && title !== app ? `${title} — ${app}` : app).slice(0, 200);
    first.names.set(number, named);
    if (entry) return command === "name-screen-window" && Boolean(announce(entry, { open: { title: named } }));
    if (command !== "open-screen-window") return false;
    const route = new URL(first.route);
    route.searchParams.set("window", String(number));
    const launched = { target: first.app, title: named, attach_kind: "iframe", route: route.href };
    const ticket = starts.ticket({}, launched, { first, number });
    tell([{ asked: { app: first.app, title: named, start: { ticket }, own_window: true } }]);
    return true;
  }

  // Which window a message or the keyboard came from.
  function bySource(source) {
    return [...entries.values()].find((entry) => entry.frame?.contentWindow === source) || null;
  }

  // Every window and rail of the scene has its app; what is no longer there ends.
  function sync(scene) {
    const wanted = [
      ...scene.windows.map((window) => ({ ...window, presentation: "", beside: false })),
      ...scene.rails.map((rail) => ({ ...rail, presentation: rail.kind === "side" ? "rail" : "", beside: true })),
    ];
    const names = new Set(wanted.map((item) => item.id));
    for (const id of [...closed]) if (!names.has(id)) closed.delete(id);
    for (const entry of [...entries.values()]) {
      if (names.has(entry.id)) continue;
      // Moving a sealed rail keeps its screen. Closing window zero ends the run.
      let link;
      const next = entry.beside && entry.run && scene.windows.find((item) => {
        if (item.app !== entry.app || entries.has(item.id)) return false;
        if (item.start === "nothing") return true;
        // A Wallet link moves the first window. A second window has its own launch.
        if (entry.app !== "wallet" || !item.start?.ticket) return false;
        const start = starts.of(item.app, item.start);
        if (start?.launched) return false;
        link = start;
        return true;
      });
      if (!next) {
        end(entry);
        continue;
      }
      entries.delete(entry.id);
      entry.id = next.id;
      entry.beside = false;
      entry.presentation = "";
      entries.set(entry.id, entry);
      announce(entry, { open: { title: next.title } });
      home.placesChanged();
      if (link) void show(entry, link).catch((error) => log.warn("Wallet could not open the item", error));
    }
    for (const item of wanted) {
      if (closed.has(item.id)) continue;
      const known = entries.get(item.id);
      if (known) {
        known.title = item.title;
        known.shown = item.shown;
        raise(known);
        continue;
      }
      // A view that was started again calls the same window by another name.
      const name = item.beside ? `live-${item.id}` : item.start?.kept;
      const before = adopted.get(name);
      if (before?.app === item.app && before.beside === item.beside) {
        adopted.delete(name);
        before.shown = item.shown;
        before.id = item.id;
        before.title = item.title;
        entries.set(item.id, before);
        const { refused, ended } = before;
        announce(before, refused && !ended ? "opening" : { open: { title: "" } });
        // What did not open, or has ended, is told by the new view too.
        if (refused) {
          before.ended = ended;
          announce(before, refused);
        }
        continue;
      }
      const holder = doc.createElement("div");
      holder.className = "window-body window-body-frame";
      const entry = {
        id: item.id, app: item.app, title: item.title, shown: item.shown, query: {}, presentation: item.presentation,
        body: holder, frame: null, route: "", capsule: "", ends: [], turn: 0, serial: (serial += 1),
        request: null, closing: null, renewal: null, navigation: null, sequence: 0,
        loaded: false, waiting: [], starting: null, turning: null, beside: item.beside, run: "", first: null, number: 0, names: new Map(),
      };
      entries.set(item.id, entry);
      const start = starts.of(item.app, item.start);
      const opened = begin(entry, start);
      if (start?.complete) opened.then(start.complete, () => start.complete(false));
    }
    // Whoever went on to something else is not brought back to Chat.
    const now = entries.get(wanted.find(item => item.focused)?.id) || null;
    if (now !== front) {
      went += 1;
      for (const entry of entries.values()) if (!now || entry.chatWindow?.from !== now) clearChatHandoff(entry);
    }
    front = now;
    // What the new view did not take back is over.
    for (const [name, entry] of adopted) {
      adopted.delete(name);
      leave(entry);
      clear(entry);
    }
  }

  // Windows whose names the view has forgotten, by the name of their start.
  const adopted = new Map();
  function forgotten() {
    const kept = [...entries.values()].map((entry) => {
      const name = `live-${entry.id}`;
      adopted.set(name, entry);
      return { name, entry };
    });
    entries.clear();
    closed.clear();
    return kept;
  }

  return {
    sync, body, moves, kept, byToken, bySource, close, navigated, probe, renew, renewBrowser, post, forgotten, screenAsks,
    chatWindowChosen: (first, number, talk) => first.chatWindow?.(number, talk), chatWindowGoes,
    all: () => [...entries.values()],
    get: (id) => entries.get(id) || null,
    /** Whether Home draws the app in this window. Such an app leaves no room for
        the buttons of its window, also when it has the name of a page that did. */
    drawn: (id) => screenOf(entries.get(id)?.route || "") !== null,
    // The view wants the same app to start once more.
    again(id) {
      const entry = entries.get(id);
      // The run that it showed is over.
      const { run: _run, ...query } = entry?.query || {};
      if (entry) void begin(entry, { target: entry.app, query, restored: true });
      return Boolean(entry);
    },
    show(id, start) {
      const entry = entries.get(id);
      const next = starts.of(entry?.app || "", start);
      if (entry) return show(entry, next);
      next?.complete?.(false);
      return Promise.resolve(false);
    },
    // One of the buttons that Home has beside Wallet and Inbox.
    rail(id, asked) {
      const entry = entries.get(id);
      const cmd = RAIL_COMMANDS[asked];
      if (!entry || !cmd || !["wallet", "inbox"].includes(entry.app)) return false;
      const message = entry.app === "wallet" && cmd === "refresh"
        ? { type: "elastos:wallet-refresh", schema: "elastos.home.wallet-refresh/v1" }
        : { type: `elastos:${entry.app}-chrome-command`, cmd };
      if (!entry.loaded) {
        entry.waiting.push(message);
        return true;
      }
      return post(entry, message);
    },
    saveRecoveryKit(id) {
      const entry = entries.get(id);
      return entry?.app === "system" ? ask(entry, "system", { action: "save" }) : Promise.resolve(false);
    },
    end() {
      for (const entry of [...entries.values()]) end(entry);
      closed.clear();
    },
    /** The desktop goes and the apps go on: only what is held here ends. */
    leave() {
      for (const entry of [...entries.values(), ...adopted.values()]) for (const over of entry.ends.splice(0)) over();
    },
  };
}

// Library uses rooted names as they are. The Runtime checks what is behind one
// when the window opens again.
export function validPlace(app, query) {
  if (!query || typeof query !== "object" || Array.isArray(query)) return false;
  const keys = Object.keys(query);
  if (keys.length === 0) return true;
  if (keys.length !== 1) return false;
  if (app === "chat-room") {
    return keys[0] === "conversation_id" && /^[A-Za-z0-9:._-]{1,512}$/.test(String(query.conversation_id));
  }
  if (app === "gba-emulator" && keys[0] === "capsule") {
    return /^[a-z0-9][a-z0-9-]{0,127}$/.test(String(query.capsule));
  }
  const field = app === "library" ? "uri" : "objectUri";
  const uri = query[field];
  if (keys[0] !== field || typeof uri !== "string" || uri.length > 2048 || !uri.startsWith("localhost://")
    || uri !== uri.trim() || /[\u0000-\u001f\u007f\\]/.test(uri)) return false;
  const parts = uri.slice("localhost://".length).split("/");
  if (app === "library" && parts.at(-1) === "") parts.pop();
  return /^[A-Za-z][A-Za-z0-9_-]*$/.test(parts[0]) && (app === "library" || parts.length > 1)
    && parts.every((part) => part !== "" && part !== "." && part !== "..");
}
