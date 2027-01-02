import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import { topQuestion } from "../capsules/home/browser/home-top-question.js";
import { asWindow } from "../capsules/home/browser/home-screen-frames.js";
import { refusalOf } from "../capsules/home/browser/gui/desk/contents.js";
import { signInRefused } from "../capsules/home/browser/gui/shell-system.js";
import { spoken } from "./words.mjs";

const hostSource = spoken(readFileSync(new URL("../capsules/home/browser/home-shell-host.js", import.meta.url), "utf8"));
const desk = spoken(readFileSync(new URL("../capsules/home/browser/gui/desk/mount.js", import.meta.url), "utf8"));

function sourceFunction(name) {
  const start = hostSource.indexOf(`function ${name}(`);
  assert.ok(start >= 0, name);
  return hostSource.slice(start, hostSource.indexOf("\n}", start) + 2);
}

function sourceConst(name) {
  const start = hostSource.indexOf(`const ${name} =`);
  assert.ok(start >= 0, name);
  return hostSource.slice(start, hostSource.indexOf(";\n", start) + 2);
}

function control(tag) {
  const listeners = new Map();
  return {
    tag,
    children: [],
    dataset: {},
    hidden: false,
    textContent: "",
    type: "",
    focused: false,
    addEventListener(type, fn) {
      if (!listeners.has(type)) listeners.set(type, []);
      listeners.get(type).push(fn);
    },
    appendChild(child) {
      this.children.push(child);
      return child;
    },
    focus() {
      this.focused = true;
    },
    click() {
      for (const fn of listeners.get("click") || []) fn({ type: "click" });
    },
    keydown(event) {
      for (const fn of listeners.get("keydown") || []) fn(event);
    },
  };
}

function host(frame = control("section")) {
  frame.hidden = true;
  const close = control("button");
  close.type = "button";
  close.dataset.framePart = "close";
  close.textContent = "Close";
  frame.appendChild(close);
  const windowListeners = new Map();
  const told = [];
  const context = vm.createContext({
    topQuestion,
    postToActiveShell: ({ command, covered }) => told.push([command, covered]),
    homeV2Frame: frame,
    homeV2FrameStatus: { textContent: "" }, homeGuiActive: () => true,
    window: {
      addEventListener(type, fn) {
        if (!windowListeners.has(type)) windowListeners.set(type, []);
        windowListeners.get(type).push(fn);
      },
    },
  });
  vm.runInContext('let shownV2App = ""; let shownV2Query = {}; let refreshV2Frame = null;', context);
  const count = hostSource.match(/^(?:let v2(?:Openings|Newest|Closings|StepsBack|LaunchTurn)|const V2_LAUNCH_DEADLINE_MS) = .*;$/gm);
  assert.equal(count.length, 6);
  vm.runInContext(count.join("\n"), context);
  vm.runInContext(
    ["showV2App", "v2FrameInFront", "tellDesktopOfPanel", "stepHomeV2FrameBack", "bringHomeV2FrameBack", "revokeHomeV2FrameUrls", "clearHomeV2FrameDocument", "homeV2CloseButton", "dismissHomeV2Frame", "acceptDesktopEscape", "onHomeV2FrameEscape", "bindHomeV2FrameDismiss"]
      .map(sourceFunction)
      .join("\n"),
    context,
  );
  context.bindHomeV2FrameDismiss();
  return { context, frame, close, windowListeners, told };
}

function openDocuments(hostFrame) {
  hostFrame.context.showV2App("documents");
  assert.equal(hostFrame.frame.hidden, false);
  assert.equal(hostFrame.frame.dataset.app, "documents");
  assert.equal(vm.runInContext("shownV2App", hostFrame.context), "documents");
}

test("Home's Close button on the Documents frame calls showV2App(\"\")", () => {
  const opened = host();
  openDocuments(opened);
  assert.equal(opened.close.textContent, "Close");
  assert.equal(opened.close.focused, true);
  opened.close.click();
  assert.equal(vm.runInContext("shownV2App", opened.context), "");
  assert.equal(opened.frame.hidden, true);
  assert.equal(opened.frame.dataset.app, undefined);
  // The desktop below cannot see the panel. Chat there calls nothing read meanwhile.
  assert.deepEqual(opened.told, [["covered", true], ["covered", false]]);
});

test("Escape from Desktop dismisses the frame and leaves the resident running", () => {
  const opened = host();
  openDocuments(opened);
  assert.equal(opened.context.acceptDesktopEscape(
    { kind: "shell-frame", targetId: "home-gui" },
    { type: "home:dismiss-v2-frame", homeToken: "token" },
  ), true);
  assert.equal(vm.runInContext("shownV2App", opened.context), "");
  assert.equal(opened.frame.hidden, true);
  assert.equal(opened.context.acceptDesktopEscape(
    { kind: "app-frame", targetId: "home-gui" },
    { type: "home:dismiss-v2-frame", homeToken: "token" },
  ), false);
  assert.equal(opened.context.acceptDesktopEscape(
    { kind: "shell-frame", targetId: "home-gui" },
    { type: "home:dismiss-v2-frame", homeToken: "token", extra: true },
  ), false);
  assert.match(desk, /toHome\(\{ type: "home:dismiss-v2-frame" \}\)/);
  assert.match(hostSource, /function dismissHomeV2Frame\(\) \{\n  showV2App\(""\);\n\}/);
});

test("a Documents launch refusal names Library, and only an ended sign-in asks for a new one", () => {
  const without = "runtime launch failed (400 Bad Request): documents launch requires a selected document";
  assert.equal(refusalOf({ launchStatus: "failed", launchDetail: without }).words, "Open a file from Library.");
  assert.equal(refusalOf({ launchStatus: "failed", launchDetail: "library did not start" }).words, "The app did not start. Try again.");
  const refused = (status, answer) => Object.assign(new Error(`request failed: ${status} ${answer}`), { status });
  const denied = refused(400, 'Bad Request {"error":"document_launch_uri_unauthorized"}');
  assert.equal(refusalOf(denied).words, "document_launch_uri_unauthorized");
  assert.equal(signInRefused(denied), false);
  assert.equal(signInRefused(refused(401, "")), true);
  assert.equal(signInRefused(refused(403, '{"error":"home_page_only"}')), true);
  assert.equal(signInRefused(refused(403, '{"code":"no_screen","error":"This app has no screen."}')), false);
});

test("Escape on the Documents frame calls showV2App(\"\")", () => {
  const opened = host();
  openDocuments(opened);
  let prevented = false;
  opened.frame.keydown({ key: "Tab", preventDefault() { prevented = true; } });
  assert.equal(prevented, false);
  assert.equal(vm.runInContext("shownV2App", opened.context), "documents");
  opened.frame.keydown({ key: "Escape", preventDefault() { prevented = true; } });
  assert.equal(prevented, true);
  assert.equal(vm.runInContext("shownV2App", opened.context), "");
  assert.equal(opened.frame.hidden, true);
  assert.equal(opened.frame.dataset.app, undefined);
});

// What Home's page gives its panel to read with.
function panelRead(context) {
  const read = /startHomeFrame\(homeV2Frame, (\(signal, after\) => \{[^]*?\n  \}), 2000/.exec(hostSource);
  assert.ok(read, "the panel's read");
  context.watchAppQuestions = () => {};
  return vm.runInContext(`(${read[1]})`, context);
}

// The real launch, the real frame request and the real renderer, against a Home
// that starts a new app for every document and answers only by that app's id.
async function openings() {
  const { startHomeFrame } = await import("../capsules/home/browser/home-frame.js");
  const doc = { body: {}, activeElement: null, createElement: (tag) => node(tag) };
  function node(tag) {
    const made = control(tag);
    return Object.assign(made, {
      ownerDocument: doc,
      style: {},
      setAttribute(name, value) { if (name === "hidden") made.hidden = true; else made[name] = value; },
      removeAttribute(name) { if (name === "hidden") made.hidden = false; else delete made[name]; },
      getAttribute: (name) => made[name] ?? null,
      replaceChildren(...next) { made.children = next; },
      remove() {},
      append(...next) { made.children.push(...next); },
      insertBefore(child) { made.children.unshift(child); },
      contains: () => false,
      querySelector: () => null,
      querySelectorAll: () => [],
      removeEventListener() {},
    });
  }
  const panel = node("section");
  const { context, close } = host(panel);
  // A browser gives the focus to a control only while it is shown.
  close.focus = () => { if (!panel.hidden) doc.activeElement = close; };
  const settle = () => new Promise((resolve) => setTimeout(resolve, 2));
  const words = (item) => (item.textContent || "") + (item.children || []).map(words).join(" ");
  const page = { context, panel, doc, close, targets: [{ target: "library", attach_kind: "iframe" }], launches: [], asked: [], pressed: [], status: { textContent: "" }, deadlines: [], person: "ann" };
  Object.assign(context, {
    launchedAppContexts: new Map(),
    HOME_GUI_SHELL_ID: "home-gui",
    HOME_CLI_SHELL_ID: "home-cli",
    HOME_DESK_SHELL_ID: "home-desk",
    homeDesk: { hide() {} },
    SYSTEM_APP_ID: "system",
    clearPendingBrowserAuthorityRenewals() {},
    homeExternalLinkPrompt: { clear() {} }, homeOutsideCopy: { close() {} }, homeShareSheet: { close() {} }, homeSettings: null,
    retireReview() {}, endWalletQuestions() {},
    createHomeBackgroundImageReader: () => null,
    AbortSignal: { timeout(ms) {
      const deadline = { ms, throwIfAborted() { if (deadline.over) throw new Error("too late"); } };
      page.deadlines.push(deadline);
      return deadline;
    } },
    homeLockSignal: () => undefined,
    homeHostLocked: false,
    homeAuthorityToken: "token",
    fetch: async (url, init) => {
      page.pressed.push({ url, body: JSON.parse(init.body) });
      return page.pressAnswer || { ok: true, status: 204 };
    },
    // Documents may not be in the list yet; Library opens a window.
    shellState: { currentSummary: { targets: page.targets } },
    targetById: (summary, id) => summary.targets.find((entry) => entry.target === id) || null,
    asWindow, createHomeAuthorityCheck: () => {
      const person = page.person;
      return () => page.person === person;
    },
    rememberLaunchedAppContext() {},
    fetchJson(url, init = {}) {
      return new Promise((resolve, reject) => {
        if (url === "/api/apps/home/launch") {
          page.launches.push({ body: JSON.parse(init.body), signal: init.signal, resolve, reject });
        } else {
          const asks = new URL(url, "http://home").searchParams;
          assert.ok(url.startsWith("/api/apps/home/frame?"), url);
          page.asked.push({ id: asks.get("app"), url, inFront: asks.get("in_front") === "true", resolve });
        }
      });
    },
  });
  context.window.location = { origin: "http://home" };
  const windows = ["WALLET_CONNECTOR", "WALLET_CONNECTIONS", "UNLISTED_WINDOW_TARGETS"];
  vm.runInContext(`${windows.map(sourceConst).join("")}async ${sourceFunction("launchHomeTarget")}\n${sourceFunction("shownHomeV2App")}\n${sourceFunction("readHomeFrame")}\n${sourceFunction("peopleOpens")}\nasync ${sourceFunction("openForHomeV2Frame")}\nasync ${sourceFunction("pressHomeV2Frame")}\nasync ${sourceFunction("openHomeV2FrameAgain")}\n${sourceFunction("clearLaunchedAppContexts")}`, context);

  // The browser's own tab events, as startHomeFrame listens to them.
  const tab = { hidden: false, listeners: [] };
  const before = Object.getOwnPropertyDescriptor(globalThis, "document");
  globalThis.document = {
    get hidden() { return tab.hidden; },
    addEventListener: (type, fn) => { if (type === "visibilitychange") tab.listeners.push(fn); },
  };
  page.done = () => {
    if (before) Object.defineProperty(globalThis, "document", before);
    else delete globalThis.document;
  };
  // The desktop hears which app to open, and asks for it as after a press on its icon.
  page.opened = [];
  context.openTargetFromHomeGui = async (target, { query }) => {
    if (page.desktopGone) return false;
    page.opened.push({ target, query: { ...query }, covered: !panel.hidden });
    return true;
  };
  startHomeFrame(panel, panelRead(context), 2000, {
    openAgain: () => context.openHomeV2FrameAgain(),
    press: (sent) => context.pressHomeV2Frame({ ...sent, app: context.shownHomeV2App() || sent.app }),
    status: page.status,
    checkAuthority: context.createHomeAuthorityCheck,
    setInterval: (tick) => { page.poll = tick; return 0; },
    setTimeout: () => 0,
    clearTimeout: () => {},
    onRefresh: (repoll) => { context.repoll = repoll; vm.runInContext("refreshV2Frame = repoll", context); },
  });
  page.background = async (hidden) => {
    tab.hidden = hidden;
    for (const fn of tab.listeners) fn();
    await settle();
  };
  // What a person can see, hear or use in the panel.
  page.shows = () => {
    assert.equal(panel.style.opacity === "0", panel.inert === true, "covered for eyes and for keys alike");
    return panel.inert ? "" : words(panel);
  };
  // Another person signs in: the page first clears what the last one had.
  page.enter = async (person) => { context.clearLaunchedAppContexts(); page.person = person; await settle(); };
  page.request = async (uri, target = "documents", more = {}) => {
    context.launchHomeTarget(target, { uri, ...more }).catch((error) => { page.refused = error.message; });
    await settle();
  };
  page.started = async (index, id) => {
    page.launches[index].resolve({
      target: "documents", attach_kind: "component", capsule_id: "documents",
      launch_status: "launched", opening: id, route: "",
    });
    await settle();
  };
  page.answer = async (index, text) => {
    page.asked[index].resolve(text === ""
      ? { revision: 0, nodes: [] }
      : { revision: index + 1, nodes: [{ kind: "paragraph", spans: [{ style: "plain", text }] }] });
    await settle();
  };
  page.open = async (id) => {
    await page.request(`localhost://Users/self/${id}.md`);
    await page.started(page.launches.length - 1, id);
  };
  page.stepBack = () => context.stepHomeV2FrameBack();
  page.shut = async () => { context.showV2App(""); await settle(); };
  page.tick = async () => { page.poll(); await settle(); };
  page.escape = () => context.onHomeV2FrameEscape({ key: "Escape", preventDefault() {} });
  await settle();
  await page.open("one");
  assert.equal(page.asked[0].id, "one", "the page asks for the app that this launch opened");
  await page.answer(0, "first document");
  assert.match(page.shows(), /first document/);
  return page;
}

function opening(name, proof) {
  test(name, async () => {
    const page = await openings();
    try {
      await proof(page);
    } finally {
      page.done();
    }
  });
}

async function returnToPeople(page) {
  page.context.showV2App("people", "people-1", "People");
  await page.answer(1, "People");
  page.context.stepHomeV2FrameBack();
  const returning = page.context.launchHomeTarget("people");
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(page.panel.dataset.behind, "true", "the old panel waits for its worker");
  assert.equal(page.asked[2].url, "/api/apps/home/frame?app=people-1&watch_run=true");
  return { returning, check: page.asked[2] };
}

opening("selecting People after its worker ended starts a new run before showing it", async (page) => {
  const { returning, check } = await returnToPeople(page);
  check.resolve({ revision: 0, nodes: [], ended: "The app ended." });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(page.launches[1].body.target, "people");
  assert.equal(page.panel.dataset.behind, "true");
  page.launches[1].resolve({ target: "people", capsule_id: "people", opening: "people-2",
    title: "People", attach_kind: "component", launch_status: "launched" });
  assert.equal((await returning).opening, "people-2");
  assert.equal(page.panel.dataset.behind, undefined);
  assert.equal(page.asked.at(-1).id, "people-2");
  await page.answer(3, "People again");
  assert.match(page.shows(), /People again/);
});

opening("selecting People with a live worker keeps the same panel", async (page) => {
  const { returning } = await returnToPeople(page);
  const epoch = page.panel.dataset.frameEpoch;
  await page.answer(2, "People");
  assert.equal((await returning).opening, "people-1");
  assert.equal(page.launches.length, 1, "only the initial document was launched");
  assert.equal(page.panel.dataset.frameEpoch, epoch);
  assert.equal(page.panel.dataset.behind, undefined);
  assert.match(page.shows(), /People/);
});

opening("closing while checking People cancels the replacement launch", async (page) => {
  const { returning, check } = await returnToPeople(page);
  await page.shut();
  check.resolve({ revision: 0, nodes: [], ended: "The app ended." });
  await assert.rejects(returning, /closed/i);
  assert.equal(page.launches.length, 1);
  assert.equal(page.panel.hidden, true);
});

// Home forgets an ended app after a minute. A browser that was hidden for longer has not heard the reason.
const forgotten = (check) => (check.url.endsWith("&watch_run=true")
  ? { revision: 0, nodes: [], ended: "The app ended." } : { revision: 0, nodes: [] });

async function awayWhileItEnded(page) {
  await page.background(true);
  await page.background(false);
  const check = page.asked.at(-1);
  assert.equal(check.id, "one");
  check.resolve(forgotten(check));
  await new Promise((resolve) => setTimeout(resolve, 5));
}

function buttonIn(item, text) {
  if (item.tag === "button" && item.dataset.action !== undefined
      && item.children.some((part) => part.textContent === text)) return item;
  return (item.children || []).map((child) => buttonIn(child, text)).find(Boolean);
}

opening("an app that ended while the browser was hidden for long says so, and opens again with its file", async (page) => {
  await awayWhileItEnded(page);
  assert.equal(page.panel.hidden, false, "the panel does not vanish without a word");
  assert.match(page.shows(), /The app ended\./);
  assert.doesNotMatch(page.shows(), /first document/);
  buttonIn(page.panel, "Open again").click();
  await new Promise((resolve) => setTimeout(resolve, 5));
  assert.deepEqual(page.opened, [{ target: "documents", query: { uri: "localhost://Users/self/one.md" }, covered: true }]);
  // The desktop shows how it opens, and says why when it does not.
  assert.equal(page.panel.hidden, true, "the ended app stands over the desktop that opens the new one");
  assert.deepEqual(page.pressed, [], "the ended app was asked to press its own button");
  await page.open("two");
  await page.answer(page.asked.length - 1, "first document again");
  assert.match(page.shows(), /first document again/);
});

opening("Open again keeps the ended app and says it when no desktop is there to open it", async (page) => {
  await awayWhileItEnded(page);
  page.desktopGone = true;
  buttonIn(page.panel, "Open again").click();
  await new Promise((resolve) => setTimeout(resolve, 5));
  assert.equal(page.panel.hidden, false);
  assert.match(page.shows(), /The app ended\./);
  assert.match(page.status.textContent, /Try again/);
  assert.equal(buttonIn(page.panel, "Open again").disabled, false);
});

opening("Open again closes nothing that was opened in the meantime", async (page) => {
  await awayWhileItEnded(page);
  let listed;
  page.context.openTargetFromHomeGui = () => new Promise((resolve) => { listed = resolve; });
  buttonIn(page.panel, "Open again").click();
  await page.open("two");
  await page.answer(page.asked.length - 1, "second document");
  listed(true);
  await new Promise((resolve) => setTimeout(resolve, 5));
  assert.equal(page.panel.dataset.opening, "two");
  assert.match(page.shows(), /second document/);
});

opening("an app whose run Home did not name is not called ended while it starts", async (page) => {
  page.context.showV2App("documents");
  await new Promise((resolve) => setTimeout(resolve, 5));
  const check = page.asked.at(-1);
  assert.equal(check.id, "documents");
  check.resolve(forgotten(check));
  await new Promise((resolve) => setTimeout(resolve, 5));
  assert.doesNotMatch(page.shows(), /ended/);
});

opening("a closed document is gone at once and never greets the next opening", async (page) => {
  await page.shut();
  assert.doesNotMatch(page.shows(), /first document/);
  await page.open("two");
  assert.doesNotMatch(page.shows(), /first document/);
  assert.equal(page.asked[1].id, "two");
  await page.answer(1, "second document");
  assert.match(page.shows(), /second document/);
});

// A sender hears "shown" only of what the person had in front of them.
opening("the panel says that it is in front, and no longer when it goes on behind", async (page) => {
  // The first question comes before anything stands there.
  assert.equal(page.asked[0].inFront, false);
  await page.tick();
  assert.equal(page.asked[1].inFront, true);
  await page.answer(1, "first document");
  page.stepBack();
  await page.tick();
  assert.deepEqual([page.asked[2].id, page.asked[2].inFront], ["one", false]);
});

opening("no answer asked for by an earlier opening is painted, however it is late", async (page) => {
  // Still out when the next document opens.
  await page.tick();
  await page.open("two");
  await page.answer(1, "first document");
  assert.doesNotMatch(page.shows(), /first document/);

  // In hand in the very moment the next one opens.
  await page.request("localhost://Users/self/three.md");
  page.asked[2].resolve({ revision: 9, nodes: [{ kind: "paragraph", spans: [{ style: "plain", text: "second document" }] }] });
  page.launches[2].resolve({
    target: "documents", attach_kind: "component", capsule_id: "documents", launch_status: "launched", opening: "three",
  });
  await new Promise((resolve) => setTimeout(resolve, 2));
  assert.doesNotMatch(page.shows(), /second document/);
  assert.equal(page.asked.at(-1).id, "three");
});

opening("only the last document asked for opens, and Home gets them in that order", async (page) => {
  await page.request("localhost://Users/self/two.md");
  await page.request("localhost://Users/self/three.md");
  assert.equal(page.launches.length, 2, "the third waits for Home to answer the second");
  await page.started(1, "two");
  assert.equal(page.panel.dataset.opening, "one", "a later opening was asked for");
  assert.equal(page.launches[2].body.query.uri, "localhost://Users/self/three.md");
  await page.started(2, "three");
  assert.equal(page.panel.dataset.opening, "three");

  // A refused one does not hold up the next, and leaves what is shown.
  await page.request("localhost://Users/self/four.md");
  page.launches[3].reject(new Error("refused"));
  await page.open("five");
  assert.equal(page.panel.dataset.opening, "five");
});

opening("a window opened meanwhile does not cancel a document", async (page) => {
  await page.request("localhost://Users/self/two.md");
  await page.request("", "library");
  assert.equal(page.launches.length, 3, "and does not wait for it");
  await page.started(1, "two");
  assert.equal(page.panel.dataset.opening, "two");
});

opening("a launch of a person who left opens nothing for the next person", async (page) => {
  await page.request("localhost://Users/self/two.md");
  await page.request("localhost://Users/self/three.md");
  await page.enter("ben");
  await page.request("localhost://Users/self/ben.md");
  assert.equal(page.launches[2].body.query.uri, "localhost://Users/self/ben.md", "ben does not wait for ann");
  await page.started(2, "ben");
  await page.started(1, "two");
  assert.equal(page.panel.dataset.opening, "ben");
  assert.equal(page.refused, "Home session changed");
  assert.equal(page.launches.length, 3, "ann's third was never sent");

  // Also when the next person has opened nothing.
  await page.request("localhost://Users/self/four.md");
  await page.enter("cat");
  await page.started(3, "four");
  assert.equal(page.panel.hidden, true);
  assert.equal(page.panel.dataset.opening, undefined);

  // A session that changed without that clearing: the answer is still no.
  await page.request("localhost://Users/self/five.md");
  page.person = "dan";
  await page.started(4, "five");
  assert.equal(page.panel.dataset.opening, undefined);
});

for (const [how, act] of [
  ["Close", (page) => page.close.click()],
  ["Escape", (page) => page.escape()],
]) {
  opening(`${how} ends an opening that Home has not answered yet`, async (page) => {
    await page.request("localhost://Users/self/two.md");
    act(page);
    await page.started(1, "two");
    assert.equal(page.panel.hidden, true);
    assert.equal(page.panel.dataset.opening, undefined);
  });
}

opening("an opening without an answer holds up the next only until its deadline", async (page) => {
  await page.request("localhost://Users/self/two.md");
  await page.request("localhost://Users/self/three.md");
  // A slow computer's first open is not given up before the desktop gives it up.
  const desktop = desk.match(/^const LAUNCH_MS = ([\d_]+);$/m)[1];
  assert.equal(page.launches[1].signal.ms, Number(desktop.replaceAll("_", "")));
  assert.ok(page.launches[1].signal.ms > 300_000, "Home's own time for a launch");
  page.launches[1].reject(new Error("signal timed out"));
  await page.started(1, "too late");
  await page.started(2, "three");
  assert.equal(page.panel.dataset.opening, "three");
});

opening("a launch that waits for its turn is not sent after Close or its own deadline", async (page) => {
  await page.request("localhost://Users/self/two.md");
  await page.request("localhost://Users/self/three.md");
  page.close.click();
  await page.started(1, "two");
  assert.equal(page.launches.length, 2, "closed: Home never hears of the third");
  assert.equal(page.refused, "Closed before it opened");

  // Its time runs from the click, not from its turn.
  await page.request("localhost://Users/self/four.md");
  const made = page.deadlines.length;
  await page.request("localhost://Users/self/five.md");
  assert.equal(page.deadlines.length, made + 1);
  page.deadlines.at(-1).over = true;
  await page.started(2, "four");
  assert.equal(page.launches.length, 3);
  assert.equal(page.refused, "too late");
});

opening("what a person presses goes to the document on screen, by its own id", async (page) => {
  await page.open("two");
  page.asked[1].resolve({ revision: 1, nodes: [
    { kind: "button", action: "view.outline", spans: [{ style: "plain", text: "Outline" }], disabled: false },
  ] });
  await new Promise((resolve) => setTimeout(resolve, 2));
  const buttons = (item) => [item, ...(item.children || []).flatMap(buttons)];
  buttons(page.panel).find((item) => item.dataset?.action === "view.outline").click();
  await new Promise((resolve) => setTimeout(resolve, 2));
  assert.deepEqual(page.pressed.map(({ body }) => body), [{ app: "two", revision: 1, action: "view.outline" }]);
});

opening("a late refusal of a press is not shown under the next document", async (page) => {
  await page.open("two");
  page.asked[1].resolve({ revision: 1, nodes: [
    { kind: "button", action: "view.outline", spans: [{ style: "plain", text: "Outline" }], disabled: false },
  ] });
  await new Promise((resolve) => setTimeout(resolve, 2));
  let answer;
  page.pressAnswer = new Promise((resolve) => { answer = resolve; });
  const buttons = (item) => [item, ...(item.children || []).flatMap(buttons)];
  buttons(page.panel).find((item) => item.dataset?.action === "view.outline").click();
  await page.open("three");
  await page.answer(2, "third document");
  answer({ ok: false, status: 409, text: async () => "the app is not running" });
  await new Promise((resolve) => setTimeout(resolve, 2));
  assert.equal(page.status.textContent, "");
  assert.match(page.shows(), /third document/);
});

opening("a late refusal is not shown when the same running app was closed and opened again", async (page) => {
  const withButton = { revision: 1, nodes: [
    { kind: "button", action: "view.outline", spans: [{ style: "plain", text: "Outline" }], disabled: false },
  ] };
  await page.open("two");
  page.asked[1].resolve(withButton);
  await new Promise((resolve) => setTimeout(resolve, 2));
  let answer;
  page.pressAnswer = new Promise((resolve) => { answer = resolve; });
  const buttons = (item) => [item, ...(item.children || []).flatMap(buttons)];
  buttons(page.panel).find((item) => item.dataset?.action === "view.outline").click();
  await page.shut();
  await page.open("two");
  page.asked[2].resolve(withButton);
  await new Promise((resolve) => setTimeout(resolve, 2));
  answer({ ok: false, status: 409, text: async () => "the app is not running" });
  await new Promise((resolve) => setTimeout(resolve, 2));
  assert.equal(page.status.textContent, "");
});

opening("an app that Home still listed as a window opens no closed or older panel", async (page) => {
  // It became a panel app after the page read its list.
  page.targets.push({ target: "documents", attach_kind: "iframe" });
  await page.request("localhost://Users/self/two.md");
  await page.started(1, "two");
  assert.equal(page.panel.dataset.opening, "two", "nothing else happened: it opens");
  await page.request("localhost://Users/self/three.md");
  page.close.click();
  await page.started(2, "three");
  assert.equal(page.panel.hidden, true);
  assert.equal(page.panel.dataset.opening, undefined);

  await page.request("localhost://Users/self/four.md");
  await page.request("localhost://Users/self/five.md");
  await page.started(4, "five");
  await page.started(3, "four");
  assert.equal(page.panel.dataset.opening, "five", "both were listed as windows");

  await page.request("localhost://Users/self/six.md");
  page.targets.length = 1;
  await page.open("seven");
  await page.started(5, "six");
  assert.equal(page.panel.dataset.opening, "seven");
});

opening("an app that Home never lists is a window: it takes no turn and ends no document", async (page) => {
  // The same names as Home's own list of what it leaves out, but for the apps that Home draws in the panel.
  const server = (path) => spoken(readFileSync(new URL(`../elastos/crates/elastos-server/src/api/${path}`, import.meta.url), "utf8"));
  const rule = server("gateway_home_runtime.rs").match(/fn is_home_visible_target\(name: &str\) -> bool \{([^}]*)\}/)[1];
  const names = rule.match(/[A-Z_]+_CAPSULE_ID|"[a-z-]+"/g).map((name) => name.startsWith('"')
    ? JSON.parse(name)
    : server("gateway.rs").match(new RegExp(`const ${name}: &str = "([a-z-]+)"`))[1])
    // Archive opens in the panel, and a viewer with a browser tab of its own is no window.
    .filter((name) => !["archive-manager", "elacity-player", "elacity-reader"].includes(name));
  assert.equal(names.length, 2);
  assert.deepEqual([...vm.runInContext("UNLISTED_WINDOW_TARGETS", page.context)].sort(), names.sort());

  await page.request("localhost://Users/self/two.md");
  for (const name of names) await page.request("", name);
  assert.equal(page.launches.length, 4, "none waits for the document");
  await page.started(1, "two");
  assert.equal(page.panel.dataset.opening, "two");

  // Closing the panel ends no window that is still on its way.
  await page.request("", "home-agent");
  page.close.click();
  assert.equal(page.launches.length, 5);
  assert.equal(page.refused, undefined);
});

opening("a field in the request takes no document out of the order", async (page) => {
  await page.request("localhost://Users/self/two.md", "documents", { shell_mode: "root" });
  await page.request("localhost://Users/self/three.md");
  assert.equal(page.launches.length, 2);
  await page.started(1, "two");
  await page.started(2, "three");
  assert.equal(page.panel.dataset.opening, "three");
  // Home's own shell does not wait and does not end what is open.
  await page.request("localhost://Users/self/four.md");
  await page.request("", "home-gui", { shell_mode: "root" });
  assert.equal(page.launches.length, 5);
});

opening("a tab in the background paints nothing and shows nothing until Home answers again", async (page) => {
  await page.tick();
  await page.background(true);
  await page.answer(1, "late words");
  assert.doesNotMatch(page.shows(), /document|late words/);
  await page.background(false);
  assert.doesNotMatch(page.shows(), /first document|late words/);
  // Another tab opened a document meanwhile, so this app has ended.
  await page.answer(2, "");
  assert.doesNotMatch(page.shows(), /first document|late words/);

  // Its app is still there: the same document comes back.
  await page.open("two");
  await page.answer(3, "second document");
  await page.background(true);
  await page.background(false);
  await page.answer(4, "second document");
  assert.match(page.shows(), /second document/);

  // Opened while in the background.
  await page.tick();
  await page.background(true);
  await page.open("three");
  await page.answer(5, "second document");
  await page.background(false);
  assert.doesNotMatch(page.shows(), /second document/);
  assert.equal(page.asked.at(-1).id, "three");
});

opening("the focus comes back with the document after another tab", async (page) => {
  const field = page.panel.children.find((child) => child !== page.close) || page.panel.children[0];
  field.focus = () => { page.doc.activeElement = field; };
  page.panel.contains = (item) => item === field || item === page.close;
  field.focus();
  await page.background(true);
  assert.equal(page.panel.inert, true);
  page.doc.activeElement = page.doc.body;
  await page.background(false);
  assert.equal(page.panel.inert, true, "until Home answers");
  await page.answer(1, "first document");
  assert.equal(page.panel.inert, false);
  assert.equal(page.doc.activeElement, field);
});

opening("a slow document shows nothing until it paints, for as long as that takes", async (page) => {
  await page.open("two");
  for (let index = 1; index <= 5; index += 1) {
    await page.answer(index, "");
    assert.doesNotMatch(page.shows(), /first|second/);
    await page.tick();
    assert.equal(page.asked[index + 1].id, "two");
  }
  await page.answer(6, "second document");
  assert.match(page.shows(), /second document/);
});

opening("opening a document gives Close the keyboard, and leaves someone who moved on", async (page) => {
  const desktop = { tag: "iframe" };
  page.doc.activeElement = desktop;
  await page.open("two");
  assert.equal(page.doc.activeElement, page.close);
  await page.answer(1, "second document");
  assert.equal(page.doc.activeElement, page.close);
  await page.open("three");
  page.doc.activeElement = desktop;
  await page.answer(2, "third document");
  assert.equal(page.doc.activeElement, desktop);
});

opening("opening the same running app again keeps what it shows", async (page) => {
  await page.open("one");
  assert.match(page.shows(), /first document/);
});
