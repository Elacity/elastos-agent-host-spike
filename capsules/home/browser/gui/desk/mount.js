// Draws Home's sealed desktop and takes a person's input
// (docs/HOME_DESK.md). It stands between Home's own page, which has the
// session, and the apps in the windows. The view decides, this page draws,
// Home does what needs a right.
import "../words.js";
import { wantsHomesOwnPage } from "../shell-system.js?v=home-20261224s";
import { createContents, hasKeys, screenOf, tokenOf } from "./contents.js";
import { createAreas } from "./areas.js";
import { createEdges } from "./edges.js";
import { appName, factsOf, keptName, layoutOf, line, sessionOf, visibleTargets } from "./facts.js";
import { createFinder } from "./finder.js";
import { createInput } from "./input.js";
import { createPainter } from "./paint.js";
import { createPictures } from "./pictures.js";
import { createQuestions } from "./questions.js";
import { createSaves } from "./saves.js";
import { createScreens } from "./screens.js";
import { frameOf } from "./frames.js";
import { createStarts, isFileChoice, plainQuery } from "./starts.js";
import { createTurns } from "./turns.js";
import { bindCapsuleLayout, postShellLayout, shellLayout } from "../shell-capsule-layout.js?v=home-20261101d";
import { FORM_FACTOR_EVENT, bindFormFactor, formFactor, isCoarsePointer, isPhone, relayKeyboardInset }
  from "../shell-form-factor.js?v=home-20261101d";
import { applyHomeLinkStatus } from "../shell-link-status.js?v=home-20261101d";
import { playUiSound, setUiSoundsEnabled } from "../shell-sounds.js?v=home-20261101d";
import { STAGE_HISTORY_STATE, createStageHistory, isStageHistoryState } from "../shell-phone-stage-history.js";
import { normalizeHomeAgentBrowserUrl, normalizeHomeAgentViewerPayload } from "../home-agent-message-contract.js?v=home-20261101d";
import { refuseDocumentsAttachment } from "../../documents-open-refusal.js";
import { showField } from "/apps/home/home-keyboard-inset.js?v=home-20261231a";
import { createHomeBackgroundImage } from "/apps/home/home-background-image.js?v=home-20261101d";

const REQUEST_MS = 30_000;
// Home's own limit for a start, and the time for its answer.
const LAUNCH_MS = 315_000;
const CONNECTORS = { "wallet-walletconnect": "WalletConnect" };
const ATTACHMENT = "elastos.home.authorized-target-attachment/v1";
const RENEWED = "elastos.home.browser-authority-renew.result/v1";
const MOST_MENUS = 6;
const MOST_ITEMS = 20;
const COLOUR_MS = 120;
// Home says which browser this is right before it says who is here. One without
// a memory of its own gets an empty desktop, which is not written down.
const CONTEXT_MS = 1_500;

/** Draws the desktop into `root` until `life` ends. `document` and `window` are
    the ones it may use, and `home` is the way to Home's own page: post(message)
    and hear(act). Home's server takes the launch of a page from that page alone,
    so `authority()` gives what counts where this stands, and `frameFor()` makes
    what stands for the frame of an app that Home draws.
    `writesIn()` is the one in which the person writes just now, or null. */
export function startDesktop({
  root, document, window, home, homeToken, homeOrigin, life,
  authority = () => homeToken, frameFor, writesIn = () => null,
}) {
  const page = { doc: document, view: window };
  life.ends(bindFormFactor(document, globalThis.window));
  life.ends(bindCapsuleLayout(document, window));
  const backdrop = root.querySelector(".desktop-backdrop");
  let summary = null;
  let browserContext = "";
  let begun = false;
  let keptSession = null;
  // Home's own page shows an app in a panel over this whole desktop.
  let covered = false;
  const requests = new Map();
  const receipts = new Set();
  // The wishes that were begun. Each is done once, however often a scene has it.
  const doing = new Set();

  const toHome = (message) => home.post({ ...message, homeToken });

  function askHome(type, payload = {}, limit = REQUEST_MS) {
    const requestId = window.crypto.randomUUID();
    return new Promise((resolve, reject) => {
      const timer = window.setTimeout(() => {
        requests.delete(requestId);
        reject(Object.assign(new Error(say.english("home-gui.home_did_not_answer")), { launchUnconfirmed: type === "home:launch-target" }));
      }, limit);
      requests.set(requestId, { resolve, reject, timer });
      toHome({ type, requestId, ...payload });
    });
  }

  function settle(message) {
    const request = requests.get(message.requestId);
    if (!request) return;
    requests.delete(message.requestId);
    window.clearTimeout(request.timer);
    if (!message.error) return void request.resolve(message.result);
    request.reject(Object.assign(new Error(String(message.error)), {
      status: Number(message.status || 0),
      launchUnconfirmed: message.launchUnconfirmed === true || Number(message.status) === 504,
    }));
  }

  // -- the parts of the page ---------------------------------------------------

  const starts = createStarts({ summary: () => summary });
  const turns = createTurns({
    send: (turn) => askHome("home:desk-turn", { turn }),
    timers: window,
    lost: () => painter.tellPerson(say("home-gui.home_did_not_take_what_you_did_last_try_again")),
  });
  const { tell } = turns;
  const person = () => String(summary?.browser_state?.principal_id || summary?.authority?.principal_id || "");
  const saves = createSaves({ send: save, person, browser: () => browserContext, timers: window });

  const screens = createScreens({ ask: (kind, body) => askHome("home:frame-call", { kind, body }), ...page });
  const contents = createContents({
    home: {
      unlock: () => askHome("home:request-unlock").catch(() => {}),
      placesChanged: () => writeSession(),
      loaded: (entry) => painter.keyboardInto(entry.id),
      // With `wait` the answer says whether the app has saved what it had.
      screenClosed: (appToken, window, wait) => (wait
        ? askHome("home:screen-window-closed", { appToken, window }).catch(() => false)
        : toHome({ type: "home:screen-window-closed", appToken, window })),
      launchUnused: (appToken) => toHome({ type: "home:screen-launch-unused", appToken }),
      // Whether Home draws this app, so it has no page of its own.
      draws: (app) => screenOf(visibleTargets(summary).find((entry) => entry.target === app)?.route || "") !== null,
      titleOf: (app, given = "") => appName(app, given || visibleTargets(summary).find((entry) => entry.target === app)?.title),
    },
    starts,
    tell,
    launch: (target, query, { renewHomeToken = "", timeoutMs = 0 } = {}) => askHome("home:launch-target", {
      target, query, ...(renewHomeToken ? { renewHomeToken } : { inWindow: true }),
    }, timeoutMs || (renewHomeToken ? REQUEST_MS : LAUNCH_MS)),
    screens,
    homeOrigin, frameFor,
    preferences: () => preferencesOf(summary),
    ...page,
  });

  const questions = createQuestions({
    launch: (target, query) => askHome("home:launch-target", { target, query, inWindow: true }, LAUNCH_MS),
    openInbox: (request) => openTarget("inbox", { notification_id: request }),
    inboxHasPage: () => visibleTargets(summary).some((entry) => entry.target === "inbox" && screenOf(entry.route || "") === null),
    focused: (entry) => painter.scene()?.windows.some((window) => window.id === entry.id && window.focused) === true,
    preferences: () => preferencesOf(summary),
    homeOrigin, ...page,
  });

  // Somebody who wants to be added is answered in the notice itself.
  function noticeShown(node, toast) {
    const news = (summary?.notifications?.entries || []).find((entry) => entry?.id === toast.id);
    if (news?.kind !== "contact_request" || typeof news.action_ref?.action_id !== "string"
      || !visibleTargets(summary).some((entry) => entry.target === "inbox" && screenOf(entry.route || "") === null)) return () => {};
    node.dataset.answers = "here";
    const end = questions.inNotice(node, toast.id, {
      over: () => tell([{ did: { passed: { id: toast.id } } }]),
      // Without the page the notice leads to Inbox, as every other one does.
      failed: () => { delete node.dataset.answers; },
    });
    return () => {
      end();
      delete node.dataset.answers;
    };
  }

  const pictures = createPictures({ summary: () => summary, doc: document });
  let input = null;
  const painter = createPainter({
    ...page,
    root, pictures, contents, noticeShown, held: (id) => input?.held(id) === true, press: (id) => input.press(id),
    // The colour under the finger, while it moves over the picture.
    accent: (hex) => {
      window.clearTimeout(colouring);
      colouring = window.setTimeout(() => tell([{ did: { send: { id: "status.accent-hex", text: hex } } }]), COLOUR_MS);
    },
  });
  let colouring = 0;
  const areas = createAreas({ root, ...page });
  input = createInput({
    root, painter, contents, tell, panel: { over: () => covered, close: () => closePanel() },
    moveArea: (delta) => areas.move(delta), fullScreen: () => void toggleFullScreen(),
    behind: () => turns.newest() > (painter.scene()?.turn ?? 0),
    ...page,
  });
  const edges = createEdges({ root, scene: () => painter.scene(), tell, busy: () => input.dragging(), life, ...page });
  const finder = createFinder({
    tell, summary: () => summary, named: (key, query, app) => starts.named(key, query, app),
    ask: async (question, signal) => {
      const answer = await fetch(new URL("/api/apps/home/search", homeOrigin), {
        method: "POST", signal, body: JSON.stringify(question), credentials: "omit",
        headers: { "content-type": "application/json", "x-elastos-home-token": authority() },
      });
      if (!answer.ok) throw Object.assign(new Error("search"), { status: answer.status });
      return answer.json();
    },
  });

  const backgroundImage = createHomeBackgroundImage({
    homeOrigin, homeToken, home,
    apply: (url) => {
      if (url) backdrop.style.setProperty("--desktop-wallpaper", `url("${url}")`);
      else backdrop.style.removeProperty("--desktop-wallpaper");
    },
  });
  life.ends(() => backgroundImage.dispose());

  // -- what the page knows -----------------------------------------------------

  function screenNow() {
    const box = root.querySelector(".desktop").getBoundingClientRect();
    const today = new Date();
    today.setHours(0, 0, 0, 0);
    return {
      w: Math.max(1, Math.round(window.innerWidth - box.left)),
      h: Math.max(1, Math.round(window.innerHeight - box.top)),
      size: formFactor(),
      coarse: isCoarsePointer(),
      calm: window.matchMedia("(prefers-reduced-motion: reduce)").matches,
      today_ms: today.getTime(),
      now_ms: Date.now(),
      // The start screen as it is, with the bars of the browser and the notch.
      tiles_h: isPhone() ? Math.round(root.querySelector(".desk-home-pages")?.clientHeight || 0) : 0,
    };
  }

  function preferencesOf(from) {
    const look = from?.appearance;
    if (!look) return {};
    return {
      revision: look.revision, theme: look.theme, accent: look.accent, accentCustom: look.accent_custom,
      dockAutoHide: look.dock_auto_hide ? "on" : "off", sounds: look.sounds ? "on" : "off",
      focusMode: look.focus_mode ? "on" : "off", language: look.language,
    };
  }

  function applyLook() {
    const look = preferencesOf(summary);
    if (look.language) elastosWords.set(look.language);
    if (look.theme) window.elastosTheme?.set(look.theme);
    if (look.accentCustom) window.elastosTheme?.setAccentCustom?.(look.accentCustom);
    if (look.accent) window.elastosTheme?.setAccent?.(look.accent);
    setUiSoundsEnabled(look.sounds === "on");
    const dim = Number(summary?.appearance?.background_overlay_opacity);
    backdrop.dataset.overlay = String(summary?.appearance?.background_overlay_enabled === true);
    backdrop.style.setProperty("--desktop-overlay-opacity", String(Number.isFinite(dim) ? Math.min(0.8, Math.max(0, dim)) : 0.55));
    for (const entry of contents.all()) {
      contents.post(entry, { type: "elastos:ui-preference", preferences: look });
    }
    for (const frame of questions.frames()) {
      frame.contentWindow?.postMessage({ type: "elastos:ui-preference", preferences: look }, "*");
    }
  }

  const facts = () => ({ facts: factsOf(summary, (key, query) => starts.named(key, query)) });

  // The first turn: the screen, who is here, and the desktop of the last time.
  function begin(session) {
    const state = summary.browser_state || {};
    doing.clear();
    turns.begin([{ screen: screenNow() }, facts(), {
      kept: {
        layout: layoutOf(state.layout),
        session,
        recent: (Array.isArray(state.recent_targets) ? state.recent_targets : [])
          .filter((id) => typeof id === "string" && id).slice(0, 10),
      },
    }]);
  }

  let waitsForContext = 0;
  function start({ alone = false } = {}) {
    if (begun || !summary || summary.authority?.signed_in !== true) return;
    if (!browserContext && !alone) {
      waitsForContext ||= window.setTimeout(() => start({ alone: true }), CONTEXT_MS);
      return;
    }
    window.clearTimeout(waitsForContext);
    begun = true;
    const state = summary.browser_state || {};
    saves.follow(state);
    keptSession = state.session && typeof state.session === "object" ? state.session : null;
    // Home keeps a list of windows for each browser: `session` is the one that was
    // saved last, wherever that was. A new browser begins with an empty desktop.
    const ours = [state.session, ...(Array.isArray(state.other_sessions) ? state.other_sessions : [])]
      .find((session) => browserContext && session?.browser_context_id === browserContext);
    if (ours) {
      for (const [index, window] of (ours.windows || []).slice(0, 24).entries()) {
        starts.keep(keptName(index), window?.query);
      }
      lastSession = sessionOf(ours);
    }
    begin(lastSession);
  }

  // The view was started again and knows nothing. The apps in the windows go on.
  function beginAgain() {
    const before = lastSession || { windows: [], desktops: [], active_stage: "", space_order: [] };
    const live = new Map(contents.forgotten().map(({ name, entry }) => [entry.id, { name, entry }]));
    // A window that was put away the last time and not wanted since then has no
    // app yet. It is called by what the app will start with.
    const windows = before.windows.filter((window) => live.has(window.id) || starts.kept(window.id))
      .map((window) => ({ ...window, id: live.get(window.id)?.name || window.id }));
    begin({ ...before, windows });
    // A file choice, a connection and a window more of an app are not kept for
    // the next time. Now they go on.
    const back = new Set(windows.map((window) => window.id));
    for (const { name, entry } of live.values()) {
      if (entry.beside) {
        tell([{ content: { id: entry.id, now: { beside: entry.shown } } }]);
        continue;
      }
      if (back.has(name)) continue;
      tell([{ asked: { app: entry.app, title: line(entry.title), start: { kept: name }, own_window: true } }]);
    }
  }

  // -- what is written down ----------------------------------------------------

  let lastSession = null;

  async function save(body, options) {
    const answer = await fetch(new URL("/api/apps/home/state", homeOrigin), {
      ...options, method: "POST", credentials: "omit", headers: { "content-type": "application/json", "x-elastos-home-token": authority() }, body,
      // It often follows a press, and nobody asked for it (elastos-theme.js).
      byItself: true,
    });
    if (!answer.ok) {
      throw Object.assign(new Error(say.english("home-gui.the_desktop_was_not_saved_status", { status: answer.status })), { status: answer.status });
    }
    return answer.json().catch(() => null);
  }

  // The windows with what each of them starts with, in the file's own words.
  function sessionToKeep() {
    if (!lastSession || !browserContext) return null;
    const windows = lastSession.windows
      .map(({ id, systemPage: _page, ...window }) => ({ ...window, query: starts.kept(id) || contents.kept(id) }))
      .filter((window) => window.query !== null);
    return {
      // What another version of Home wrote beside it stays there.
      ...(keptSession && Object.hasOwn(keptSession, "agent") ? { agent: keptSession.agent } : {}),
      ...lastSession, windows, root_shell: "home-gui", browser_context_id: browserContext,
    };
  }

  let writing = 0;
  function writeSession() {
    if (!lastSession || writing) return;
    // An app can say several times in a moment where the person is.
    writing = window.setTimeout(() => {
      writing = 0;
      const session = sessionToKeep();
      if (session) saves.save({ session });
    }, 200);
  }

  function keep({ layout, session, recent }) {
    const patch = {};
    if (layout) patch.layout = { ...(summary.browser_state?.layout || {}), ...layout };
    if (session) {
      lastSession = session;
      patch.session = sessionToKeep();
      if (!patch.session) delete patch.session;
    }
    if (recent) patch.recent_targets = recent;
    if (Object.keys(patch).length > 0) saves.save(patch);
  }

  // -- wishes of the view ------------------------------------------------------

  const LOOKS = {
    theme: "theme", accent: "accent", accent_custom: "accentCustom", dock_auto_hide: "dockAutoHide",
    sounds: "sounds", focus: "focusMode",
  };
  let looks = Promise.resolve();
  const SOUNDS = { notice: "notification", bin: "trash", problem: "error" };
  // These are for a person: the turn that led to them had a press or a key.
  const NEEDS_PERSON = new Set(["lock", "home_keys", "sign_out", "save_recovery_kit", "command", "look", "tab"]);

  async function grant(want) {
    if (typeof want === "string") {
      switch (want) {
        case "lock": return askHome("home:request-unlock", { lock: true });
        case "home_keys": return askHome("home:request-unlock", { vault: true });
        // Home asks about open windows first, and then takes this desktop away.
        case "sign_out": return askHome("home:sign-out", {}, LAUNCH_MS);
        default: throw new Error(say.english("home-gui.the_desktop_asked_for_something_unknown"));
      }
    }
    const [name, value] = Object.entries(want)[0] || [];
    switch (name) {
      case "close": return contents.close(value.id);
      case "again": return contents.again(value.id);
      case "turn": return contents.show(value.id, value.start);
      case "tab": {
        // Home's page opens it, and says what became of it.
        const start = starts.of(value.app, value.start);
        if (start) toHome({ type: "home:open-tab", target: start.target, query: start.query });
        return Boolean(start);
      }
      case "command": {
        const entry = contents.get(value.id);
        return Boolean(entry) && contents.post(entry, { type: "elastos:menu-command", cmd: value.command });
      }
      case "rail": return contents.rail(value.id, value.ask);
      case "keep": return keep(value);
      case "find": return void finder.find(value);
      case "look": {
        const [key, chosen] = Object.entries(value)[0];
        const words = typeof chosen === "boolean" ? (chosen ? "on" : "off") : chosen;
        // One after the other: two on the way at once could arrive in the wrong
        // order, and the switch would go back by itself.
        const written = looks.then(() => askHome("home:ui-preference", { action: "write", key: LOOKS[key], value: words }));
        looks = written.catch(() => {});
        return written;
      }
      case "sound": return playUiSound(SOUNDS[value]);
      case "save_recovery_kit": return contents.saveRecoveryKit(value.id);
      default: throw new Error(say.english("home-gui.the_desktop_asked_for_something_unknown"));
    }
  }

  function needsPerson(want) {
    const name = typeof want === "string" ? want : Object.keys(want)[0];
    return NEEDS_PERSON.has(name) || (name === "turn" && Boolean(want.turn.start?.thing));
  }

  function grantAll(wishes) {
    for (const wish of wishes) {
      if (doing.has(wish.id)) continue;
      doing.add(wish.id);
      const done = needsPerson(wish.want) && !turns.byPerson(wish.because)
        ? Promise.reject(new Error(say.english("home-gui.no_person_asked_for_this")))
        : Promise.resolve().then(() => grant(wish.want));
      done.then((ok) => tell([{ done: { wish: wish.id, ok: ok !== false } }]), (error) => {
        console.warn("home could not do what the desktop asked", error);
        tell([{ done: { wish: wish.id, ok: false } }]);
      });
    }
  }

  async function toggleFullScreen() {
    const page = document.documentElement;
    const [ask, leave] = [page.requestFullscreen || page.webkitRequestFullscreen, document.exitFullscreen || document.webkitExitFullscreen];
    try {
      if (document.fullscreenElement || document.webkitFullscreenElement) await leave?.call(document);
      else await ask?.call(page);
    } catch (error) {
      console.warn("the browser did not change to the full screen", error);
    }
    painter.fullScreenChanged();
  }
  for (const type of ["fullscreenchange", "webkitfullscreenchange"]) document.addEventListener(type, () => painter.fullScreenChanged());

  function show(scene) {
    if (scene.lost) return beginAgain();
    turns.heard(scene.turn);
    // What the person has just brought forward lies over Home's panel too.
    const before = painter.scene();
    if (covered && scene.focus_turn !== before?.focus_turn && turns.byPerson(scene.focus_turn) && comesForward(scene)) stepInFront();
    painter.paint(scene, { passed: (id) => tell([{ did: { passed: { id } } }]), last: input.lastItem(),
      newer: turns.newest() > scene.turn });
    input.shown(scene);
    edges.follow(scene);
    if (!scene.panels.some((panel) => panel.kind === "search")) finder.stop();
    back.sync();
    // The start screen has another height once it is there.
    if (scene.home?.shown && !before?.home?.shown) measure();
    grantAll(scene.wishes);
    if (scene.bar.shown) document.body.dataset.homeStatus = "ready";
    return undefined;
  }

  // -- Home's panel -------------------------------------------------------------

  // Home's page shows an app in a panel over this whole desktop. It cannot see
  // what a person does here, so the desktop says when they bring something else
  // forward. The panel steps back behind it with all that was typed in it.
  const COVERS = new Set(["apps", "switcher", "overview", "search"]);
  const comesForward = (scene) => scene.windows.some((window) => window.id === scene.focus)
    || scene.rails.some((rail) => rail.id === scene.focus && rail.shown) || scene.panels.some((panel) => COVERS.has(panel.kind));

  function setCovered(on) {
    covered = on;
    document.body.dataset.covered = String(on);
    if (on) document.body.dataset.homePanel = "over";
    else delete document.body.dataset.homePanel;
    if (painter.scene()) back.sync();
  }

  function stepInFront() {
    if (!covered) return;
    setCovered(false);
    toHome({ type: "home:step-in-front" });
  }

  const closePanel = () => toHome({ type: "home:dismiss-v2-frame" });

  // The first press on a window below the panel brings that window forward.
  document.addEventListener("pointerdown", (event) => {
    if (covered && event.target?.closest?.(".window")) stepInFront();
  }, true);

  // -- what Home asks ----------------------------------------------------------

  function openTarget(target, query = {}, launched = null, complete = null) {
    stepInFront();
    const plain = plainQuery(query);
    const named = Object.keys(plain).length > 0;
    const ticket = named || launched || complete ? starts.ticket(plain, launched, null, complete) : null;
    const page = target === "system" && wantsHomesOwnPage(plain);
    tell([{
      asked: {
        app: target,
        title: line(launched?.title || CONNECTORS[target] || ""),
        start: page ? { settings: { page: ticket } } : ticket === null ? "nothing" : { ticket },
        own_window: isFileChoice(target, plain),
      },
    }]);
    return true;
  }

  // Home started this connection window itself, for Wallet.
  function attach(descriptor) {
    if (!hasKeys(descriptor, ["schema", "receipt_id", "target", "title", "attach_kind", "route"])
      || descriptor.schema !== ATTACHMENT || !Object.hasOwn(CONNECTORS, descriptor.target)
      || descriptor.title !== CONNECTORS[descriptor.target] || descriptor.attach_kind !== "iframe"
      || typeof descriptor.receipt_id !== "string" || !/^[a-zA-Z0-9-]{1,128}$/.test(descriptor.receipt_id)
      || receipts.has(descriptor.receipt_id) || receipts.size >= 128 || typeof descriptor.route !== "string") {
      throw new Error(say.english("home-gui.the_desktop_refused_a_connection_window"));
    }
    const url = new URL(descriptor.route, homeOrigin);
    const keys = [...url.searchParams.keys()];
    const page = url.pathname === `/apps/${descriptor.target}/` && keys.join() === "home_origin";
    const screen = screenOf(descriptor.route);
    const drawn = screen?.app === descriptor.target && Boolean(screen.run)
      && [...keys].sort().join() === "app,home_origin,run,title";
    if (url.origin !== homeOrigin || url.username || url.password || !(page || drawn)
      || url.searchParams.get("home_origin") !== homeOrigin
      || !tokenOf(url.href)) {
      throw new Error(say.english("home-gui.the_desktop_refused_the_address_of_a"));
    }
    receipts.add(descriptor.receipt_id);
    const { target, title, route: launchRoute } = descriptor;
    return openTarget(target, {}, { target, title, attach_kind: "iframe", route: launchRoute });
  }

  function menusOf(raw) {
    const label = (value) => line(value, 48);
    const menus = [];
    for (const menu of (Array.isArray(raw) ? raw : []).slice(0, MOST_MENUS)) {
      const items = (Array.isArray(menu?.items) ? menu.items : []).slice(0, MOST_ITEMS).map((item) => {
        if (item === "-") return { label: "", command: "", enabled: false };
        const command = /^[a-z0-9:._-]{1,64}$/i.test(String(item?.cmd || "")) ? item.cmd : "";
        return { label: label(item?.label), command, enabled: item?.disabled !== true };
      }).filter((item) => item.label !== "" ? item.command !== "" : item.command === "");
      if (label(menu?.title) && items.some((item) => item.command)) menus.push({ title: label(menu.title), items });
    }
    return menus;
  }

  const focus = (entry) => Boolean(entry) && Boolean(tell([{ did: { into: { id: entry.id } } }]));

  async function command(message) {
    const token = typeof message.homeToken === "string" ? message.homeToken : "";
    const entry = contents.byToken(token);
    switch (message.command) {
      case "focus-window":
        // An app with a question does not come forward under the hands of
        // somebody who writes in another one. It waits there with its no.
        if (message.asks === true && entry && entry.frame !== writesIn() && writesIn()) {
          painter.tellPerson(say("home-gui.asker_asks", { asker: entry.title || appName(entry.app) }));
          return true;
        }
        return focus(entry);
      case "fit-wallet-window":
        return Boolean(entry) && Object.hasOwn(CONNECTORS, entry.app)
          && Boolean(tell([{ content: { id: entry.id, now: { fits: { w: message.width, h: message.height } } } }]));
      case "close-window":
        return Boolean(entry) && Boolean(tell([{ did: { press: { id: `close.${entry.id}`, with: NO_KEYS } } }]));
      case "relaunch-window":
        if (entry?.app === "browser" && !contents.drawn(entry.id)) {
          return contents.renewBrowser(token, entry.query.browser_instance);
        }
        return Boolean(entry) && contents.again(entry.id);
      case "renew-browser-authority": return renewBrowser(message);
      case "renew-frame-authority": return renewFrame(message);
      case "focus-browser": {
        const pages = contents.all().filter((item) => item.app === "browser");
        return focus(message.browserInstance
          ? pages.find((item) => item.query.browser_instance === message.browserInstance) : pages[0]);
      }
      case "open-target": {
        // Library waits to hear whether its file is there.
        const { reply, requestId } = message;
        const complete = reply && ((ok) => {
          reply.postMessage({ requestId, ok: ok === true });
          reply.close();
        });
        return openTarget(message.target, message.query || {}, null, complete);
      }
      case "ask-in-window":
        // Home checked who asks and for what. The place is the app's own word.
        return Boolean(entry) && questions.inWindow(entry, message);
      case "covered": return void setCovered(message.covered === true);
      case "open-wallet-connect-entry": return openWalletForConnect(message.requestId);
      case "attach-authorized-target":
        if (!hasKeys(message, ["type", "command", "descriptor"])) throw new Error(say.english("home-gui.the_desktop_refused_an_attachment"));
        return attach(message.descriptor);
      case "set-menu-manifest":
        return Boolean(entry) && Boolean(tell([{ menus: { id: entry.id, menus: menusOf(message.menus) } }]));
      case "navigation-hint":
        if (!entry) return false;
        return message.navigation === null ? contents.probe(entry) : contents.navigated(entry, message.navigation);
      case "open-screen-window":
      case "name-screen-window":
      case "close-screen-window":
      case "badge-screen":
        return contents.screenAsks(message.command, message);
      case "show-desktop":
        return Boolean(tell([{ did: { press: { id: "home.desktop", with: NO_KEYS } } }]));
      default: return false;
    }
  }

  const NO_KEYS = { shift: false, more: false, touch: false, key: false };

  // Sign-in needs the window of Wallet, and its launch.
  async function openWalletForConnect(requestId) {
    if (typeof requestId !== "string" || !requestId || requestId.length > 128) return false;
    openTarget("wallet");
    let walletToken = "";
    for (let tries = 0; tries < 200 && !walletToken; tries += 1) {
      const entry = contents.all().find((item) => item.app === "wallet" && !item.presentation);
      walletToken = entry ? tokenOf(entry.route) : "";
      if (!walletToken) await new Promise((resolve) => window.setTimeout(resolve, 100));
    }
    toHome({ type: "home:wallet-connect-entry-ready", requestId, walletToken });
    return walletToken !== "";
  }

  function renewFrame(message) {
    if (!hasKeys(message, ["type", "command", "requestId", "homeToken", "launched", "expiresAt", "phase"])
      || !/^[A-Za-z0-9-]{1,64}$/.test(message.requestId) || !Number.isSafeInteger(message.expiresAt)
      || !["prepare", "commit"].includes(message.phase)) return false;
    const commit = message.phase === "commit";
    const ok = (commit || message.expiresAt > Date.now()) && contents.renew(message.homeToken, message.launched, commit);
    toHome({
      type: commit ? "home:frame-authority-committed" : "home:frame-authority-renewed", requestId: message.requestId,
      oldHomeToken: message.homeToken, freshHomeToken: tokenOf(message.launched?.route || ""), ok,
    });
    return ok;
  }

  async function renewBrowser(message) {
    const { requestId, oldHomeToken, browserInstance, expiresAt } = message;
    if (!hasKeys(message, ["type", "command", "requestId", "oldHomeToken", "browserInstance", "expiresAt"])
      || [requestId, oldHomeToken, browserInstance].some((value) => typeof value !== "string" || !value)
      || !Number.isSafeInteger(expiresAt)) throw new Error(say.english("home-gui.the_desktop_refused_a_renewal_of_the_browser"));
    let fresh = "";
    try {
      const left = Math.min(REQUEST_MS, expiresAt - Date.now());
      if (left > 0) fresh = (await contents.renewBrowser(oldHomeToken, browserInstance, left))?.freshHomeToken || "";
    } catch (error) {
      console.warn("the Browser's session was not renewed", error);
    }
    const ok = fresh !== "" && fresh !== oldHomeToken;
    toHome({
      type: RENEWED, requestId, oldHomeToken, browserInstance, ok,
      freshHomeToken: ok ? fresh : "", reason: ok ? "" : "renewal_failed",
    });
    return ok;
  }

  home.hear((message) => {
    if (!message || typeof message !== "object") return undefined;
    switch (message.type) {
      case "home:shell-context":
        if (!browserContext && !begun && /^browser:[0-9a-f]{32}$/.test(String(message.browserContextId))) {
          browserContext = message.browserContextId;
          start();
        }
        return undefined;
      case "home:shell-summary":
        summary = message.summary;
        document.body.dataset.homeAuthority = summary?.authority?.signed_in === true ? "signed" : "unsigned";
        applyLook();
        backgroundImage.update(summary?.authority?.signed_in === true ? summary?.appearance?.background_image_url : "");
        if (begun) tell([facts()]);
        else start();
        return undefined;
      case "home:desk-scene": return void show(message.scene);
      case "home:desk-again": return begun ? beginAgain() : undefined;
      case "home:picker-answered": return screens.pickerAnswered(message);
      case "home:shell-response": return settle(message);
      case "home:keyboard-inset":
        relayKeyboardInset(message.inset);
        painter.placePanels();
        // A sheet or a window that has just become shorter still shows the field that is written in.
        if (message.inset > 0) showField(document);
        return undefined;
      case "home:link-status":
        applyHomeLinkStatus(message, document, summary?.runtime?.start_with_computer);
        // What was changed while Home was silent is written down now.
        if (message.reachable === true) saves.now();
        return undefined;
      case "home:restore-focus": return void restoreKeyboard();
      case "elastos:runtime-events":
        return message.summary_comes === true ? undefined : toHome({ type: "home:refresh-summary" });
      case "home:gui-command":
        return void command(message).catch((error) => console.error("the desktop could not do what Home asked", error));
      default: return undefined;
    }
  });

  // Not every browser says whether a person has just pressed something. There
  // only a real key of this very moment counts, wherever it was pressed.
  let keyAt = -Infinity;
  window.addEventListener("keydown", (event) => { if (event.isTrusted) keyAt = performance.now(); }, true);
  const justPressed = () => navigator.userActivation?.isActive ?? performance.now() - keyAt < 1_000;

  window.addEventListener("message", (event) => {
    const message = event.data;
    if (!message || typeof message !== "object") return;
    // An app beside the windows says how it is.
    const entry = event.origin === "null" ? contents.bySource(event.source) : null;
    if (entry?.app === "chat-room" && !entry.first && message.type === "home-chat:window") {
      contents.chatWindowChosen(entry, message.window, message.talk);
    } else if (entry?.app === "chat-room" && message.type === "home-chat:go") {
      contents.chatWindowGoes(entry, message.talk);
    } else if (entry?.app === "wallet" && message.type === "wallet:privacy-state") {
      tell([{ content: { id: entry.id, now: { hides: message.privacyMode === true } } }]);
    } else if (entry && message.type === "elastos:home-key") {
      // Only the app that has the keyboard may pass a key on, and only right
      // after a person pressed something.
      if (frameOf(document.activeElement) === entry.frame && document.hasFocus() && justPressed()) {
        input.key(String(message.key));
      }
    } else if (entry?.app === "assistant") hearAssistant(entry, message);
  });

  function hearAssistant(entry, message) {
    switch (message.type) {
      case "home-agent:close": return void tell([{ did: { press: { id: "room.close", with: NO_KEYS } } }]);
      case "home-agent:open-viewer": return normalizeHomeAgentViewerPayload(message) ? refuseDocumentsAttachment() : undefined;
      case "home-agent:open-browser": {
        const url = normalizeHomeAgentBrowserUrl(message);
        if (!url) return undefined;
        if (visibleTargets(summary).some(({ target }) => target === "browser")) return openTarget("browser", { url });
        // Without a Browser the app asks Home's own prompt, which shows the
        // address and opens a tab only when the person says so.
        return contents.post(entry, { type: "home-agent:open-link", url: message.url });
      }
      default: return undefined;
    }
  }

  // The element here, or the app, that had the keyboard last. The browser forgets
  // this place when Home's own page takes the keyboard for a question.
  let keyboardPlace = null;
  document.addEventListener("focusin", (event) => { keyboardPlace = event.target; });
  window.addEventListener("blur", () => {
    if (frameOf(document.activeElement)) keyboardPlace = document.activeElement;
  });
  function restoreKeyboard() {
    if (keyboardPlace?.isConnected && document.activeElement !== keyboardPlace) keyboardPlace.focus({ preventScroll: true });
  }

  // -- the screen --------------------------------------------------------------

  let measured = "";
  function measure() {
    const screen = screenNow();
    const key = JSON.stringify([screen.w, screen.h, screen.size, screen.coarse, screen.calm, screen.today_ms, screen.tiles_h]);
    if (key === measured || !begun) return;
    measured = key;
    tell([{ screen }]);
  }
  // The phone Dock grows with the longest name. Keep the last row of apps
  // above it when the language, font or set of pinned apps changes.
  const dock = root.querySelector(".taskbar");
  const dockSize = new ResizeObserver(() => {
    if (isPhone() && dock.offsetHeight) root.style.setProperty("--phone-dock-height", `${dock.offsetHeight}px`);
    else root.style.removeProperty("--phone-dock-height");
    if (painter.scene()?.home?.shown) measure();
  });
  dockSize.observe(dock);
  life.ends(() => dockSize.disconnect());
  window.addEventListener("resize", measure);
  window.addEventListener(FORM_FACTOR_EVENT, () => {
    toHome({ type: "home:form-factor", phone: isPhone() });
    input.letGo();
    for (const entry of contents.all()) {
      if (entry.frame) postShellLayout(entry.frame.contentWindow, shellLayout());
    }
    measure();
  });
  window.setInterval(() => {
    painter.tick();
    // A new day has begun, or the clock was changed.
    measure();
  }, 15_000);
  // The words of Home change with the language. Names stay as they are.
  window.addEventListener("elastos:language", () => {
    const scene = painter.scene();
    if (!scene) return;
    tell([facts()]);
    painter.paint(scene);
  });

  // The way back of a phone goes one step back on the desktop, and leaves Home
  // when there is none left. The scene says whether there is one.
  const back = createStageHistory({
    onOurEntry: () => isStageHistoryState(window.history.state),
    layerCount: () => (isPhone() && (covered || painter.scene()?.back) ? 1 : 0),
    pushState: () => window.history.pushState(STAGE_HISTORY_STATE, ""),
    back: () => window.history.back(),
    // An app in Home's panel lies on top, and closes first.
    onBack: () => {
      if (covered && !input.somethingOpen()) closePanel();
      else tell([{ did: "back" }]);
    },
  });
  window.addEventListener("popstate", () => back.handlePopState());

  // What waits to be written down goes out before this desktop does.
  function writeAll() {
    if (writing) {
      window.clearTimeout(writing);
      writing = 0;
      const session = sessionToKeep();
      if (session) saves.save({ session });
    }
    saves.now({ closing: true });
  }
  window.addEventListener("beforeunload", writeAll);
  // The apps go on: only what drew them here ends.
  life.ends(() => contents.leave());
  life.ends(writeAll);

  toHome({ type: "home:form-factor", phone: isPhone() });
  toHome({ type: "home:shell-ready" });
}
