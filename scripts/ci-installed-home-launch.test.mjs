import assert from "node:assert/strict";
import test from "node:test";
import { openInstalledApp, openInstalledAssistant, readyInstalledDesktop } from "./ci-installed-home-navigation.mjs";
import { publicJourneyFailure } from "./ci-installed-home-failure.mjs";

// A visible desktop can precede the signed summary. That summary can put the
// setup sheet over the dock, and the mounted app can still be loading.
// Every control has a name on the New Desktop and one on the earlier desktop.
const LATER = '#setup-sheet-close, [data-id="wish.around"]';
const CONTROLS = { marketplace: ['.taskbar-item[data-target="marketplace"]', "dock.app.marketplace"],
  assistant: ["#assistant-toggle", "dock.assistant"] };
function launch(target, blocked) {
  const calls = [];
  let sheet = false, opened = false, handler;
  const duringClick = ["late", "stuck", "reopened"].includes(blocked);
  const timeout = (message = "fixture deadline") => { throw Object.assign(new Error(message), { name: "TimeoutError" }); };
  // An older Home draws the screen of the app in a frame. home-desk-journeys-smoke.mjs has the parts of today's page.
  const drawn = `https://home.invalid/apps/home/gui/screen.html?app=${blocked === "other" ? "wallet" : target}&run=one`;
  const seen = (name, stuck) => ({ first() { return this; }, waitFor: async ({ timeout: limit }) => {
    assert(limit > 0 && limit <= 500);
    if (stuck) timeout();
    calls.push(name);
  } });
  const frame = {
    waitForURL: async (match, options) => {
      assert(!match(new URL("about:blank")), "nothing is loaded yet");
      assert(match(new URL(drawn)));
      assert(options.timeout > 0 && options.timeout <= 500);
      calls.push("route");
    },
    url: () => drawn,
    locator: selector => {
      assert.equal(selector, 'html[data-screen="shown"]');
      return seen("shown", blocked === "undrawn");
    },
    getByRole: (role, { name }) => {
      assert(role === "textbox" && name.test("Your question") && name.test("Your next question"));
      return seen("room", blocked === "room");
    },
  };
  function locator(selector) {
    return {
      selector,
      last() { return this; },
      first() { return this; },
      isVisible: async () => selector === LATER ? sheet : opened,
      click: async ({ timeout: limit }) => {
        assert(limit > 0 && limit <= 500);
        if (selector === LATER) {
          calls.push("dismiss");
          if (blocked === "stuck") {
            assert(limit <= 250);
            timeout("setup close deadline");
          }
          sheet = blocked === "reopened";
        } else {
          const [earlier, now] = CONTROLS[target];
          assert([`${earlier}, [data-id="${now}"]`, "open-assistant"].includes(selector), selector);
          if (duringClick) {
            sheet = true;
            await handler?.();
            if (sheet) timeout();
          }
          calls.push(sheet ? "covered" : "launch");
          opened = !sheet;
        }
      },
      waitFor: async ({ state, timeout: limit }) => {
        assert(limit > 0 && limit <= 500);
        if (selector.startsWith("body")) {
          assert.match(selector, /data-home-status="ready".*data-home-authority="signed"/);
          calls.push("summary");
          sheet = !duringClick;
          if (blocked === "shell" || (blocked === "reset" && selector.includes(":not([data-stage-reset])"))) timeout();
        } else if (selector === LATER && state === "visible") {
          if (blocked === "no question") timeout();
          calls.push("asked");
          sheet = true;
        } else if (selector === LATER) {
          assert.equal(state, "hidden");
          assert.equal(sheet, false);
          calls.push("hidden");
          if (blocked === "sheet") timeout();
        } else if (selector === "#desktop") {
          assert.equal(state, "visible");
        } else {
          if (!opened) timeout();
          if (selector.includes("data-frame-visible")) {
            assert.match(selector, /window-active/);
            assert(selector.includes('data-frame-visible-cause="load"') && selector.includes('[data-ready="true"] .window-frame'));
            if (blocked === "window") timeout();
            calls.push("window");
          }
        }
      },
      elementHandle: async () => ({ contentFrame: async () => frame }),
    };
  }
  const desktop = { locator };
  const page = {
    locator: () => ({ first() { return this; }, waitFor: async ({ timeout: limit }) => assert(limit > 0 && limit <= 500), count: async () => 0 }),
    mainFrame: () => desktop,
    addLocatorHandler: async (sheet, callback, options) => {
      assert.equal(sheet.selector, LATER);
      assert.equal(options.times, 1);
      handler = callback;
    },
    removeLocatorHandler: async () => { handler = undefined; },
  };
  return { calls, frame, page, button: locator("open-assistant"),
    open: () => openInstalledApp(page, target, 500), registered: () => Boolean(handler) };
}

for (const target of ["marketplace", "assistant"]) {
  test(`${target} dismisses setup during the dock click and rejects a stuck sheet`, async () => {
    for (const mode of ["late", "stuck", "reopened"]) {
      const app = launch(target, mode);
      if (mode === "late") assert.equal(await app.open(), app.frame);
      else await assert.rejects(app.open, { name: "TimeoutError",
        message: mode === "stuck" ? "setup close deadline" : "fixture deadline" });
      assert.equal(app.calls.filter(call => call === "dismiss").length, 1);
      assert.equal(app.calls.filter(call => call === "launch").length, mode === "late" ? 1 : 0);
      assert.equal(app.registered(), false);
    }
  });
  test(`${target} waits for late setup and the active app before returning`, async () => {
    const app = launch(target);
    const result = await app.open().catch(error => error.name);
    assert.deepEqual(app.calls, ["summary", "dismiss", "hidden", "launch",
      ...(target === "assistant" ? ["route", "shown", "room"] : ["window", "route", "shown"])]);
    assert.equal(result, app.frame);
  });
}

test("a new Home's desktop is ready only once its first question has come and is away", async () => {
  // "late": the question is not there yet when the desktop is.
  const ready = (mode, isNew) => {
    const app = launch("marketplace", mode);
    return [app, readyInstalledDesktop(app.page, () => 500, { isNew })];
  };
  const [asked, done] = ready("late", true);
  await done;
  assert.deepEqual(asked.calls, ["summary", "asked", "dismiss", "hidden"]);
  await assert.rejects(ready("no question", true)[1], { name: "TimeoutError" });
  const [known, back] = ready("late", false);
  await back;
  assert.deepEqual(known.calls, ["summary"], "a person who has answered is not asked again");
});

test("a covered dock, an unrevealed window, a screen that is not drawn or a room without its field never passes", async () => {
  for (const blocked of ["shell", "reset", "sheet", "window", "undrawn", "room"]) {
    const app = launch(blocked === "room" ? "assistant" : "marketplace", blocked);
    await assert.rejects(app.open, { name: "TimeoutError", message: "fixture deadline" });
    assert.equal(app.calls.filter(call => call === "launch").length, ["shell", "reset", "sheet"].includes(blocked) ? 0 : 1);
    assert(!app.calls.includes("covered"));
  }
});

test("a window that shows another app is not Marketplace", async () => {
  await assert.rejects(launch("marketplace", "other").open, { code: "ERR_ASSERTION", message: /the window shows Marketplace/ });
});

test("Marketplace reports a blocked Assistant click separately from a stale room", async () => {
  const { openAssistantFromMarketplace } = await import("./ci-installed-home-navigation.mjs");
  assert.equal(typeof openAssistantFromMarketplace, "function");
  for (const [mode, expected] of [["stuck", "open_assistant"], ["room", "room"], ["late", null]]) {
    const app = launch("assistant", mode);
    let check;
    const open = () => openAssistantFromMarketplace(app.page, app.button, name => { check = name; }, 500);
    if (expected) await assert.rejects(open, error => {
      assert.deepEqual(publicJourneyFailure(error, "installed_runtime_reply", check),
        { failure_stage: "installed_runtime_reply", failure: "timeout", failure_check: expected });
      return true;
    });
    else assert.equal(await open(), app.frame);
    assert.equal(check, expected);
    assert.equal(app.registered(), false);
  }
});

test("admission and engine refusal report only the exact public check", () => {
  for (const [stage, checks] of Object.entries({
    installed_runtime_reply: ["open_assistant", "room"],
    model_package_admission: ["open_marketplace", "catalog", "model_detail", "get", "model_ready"],
    engine_absent_refusal: ["first_refusal", "retry", "retry_refusal", "open_assistant", "composer"],
  })) {
    const error = { name: "TimeoutError", message: "home_token=private" };
    for (const check of checks) {
      assert.deepEqual(publicJourneyFailure(error, stage, check), { failure_stage: stage, failure: "timeout", failure_check: check });
    }
    assert.deepEqual(publicJourneyFailure(error, stage, error.message), { failure_stage: stage, failure: "timeout" });
  }
});

test("the second Home spends one deadline from navigation to Assistant", async t => {
  let now = 0;
  t.mock.method(performance, "now", () => now);
  const page = {
    goto: async () => { now = 200; return { ok: () => true }; },
    waitForFunction: async (_, arg, { timeout }) => { assert.equal(timeout, 500 - now); now += 151; },
    locator: () => ({ isVisible: async () => false }),
    frameLocator: () => ({ locator: () => ({ waitFor: assert.fail }) }),
  };
  await assert.rejects(openInstalledAssistant(page, "https://home.invalid/", 500),
    { name: "TimeoutError", message: "Installed Home launch deadline expired" });
});

test("an expired or invalid launch deadline stops before the dock", async () => {
  for (const limit of [0, -1, Infinity, NaN]) {
    const page = { frameLocator: () => ({ locator: () => ({ waitFor: assert.fail }) }) };
    await assert.rejects(openInstalledApp(page, "marketplace", limit),
      { name: "TimeoutError", message: "Installed Home launch deadline expired" });
  }
});

test("an unsupported app cannot launch Marketplace", async () => {
  for (const target of ["wallet", "MARKETPLACE", "MarketPlace", "assistants", "assistant?", "assistant#",
    "", ".", "..", "[::1]", { assistant: "marketplace" }]) {
    const app = launch(target);
    await assert.rejects(app.open, { code: "ERR_ASSERTION", message: /Unsupported installed Home app/ });
    assert.deepEqual(app.calls, []);
  }
});

test("a slow summary spends the same budget as the dock and frame", async t => {
  let now = 0;
  t.mock.method(performance, "now", () => now);
  const app = launch("marketplace");
  const opening = app.open();
  opening.catch(() => {});
  while (!app.calls.length) await Promise.resolve();
  now = 501;
  await assert.rejects(opening, { name: "TimeoutError", message: "Installed Home launch deadline expired" });
  assert.deepEqual(app.calls, ["summary"]);
});
