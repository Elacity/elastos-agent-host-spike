import assert from "node:assert/strict";
import test from "node:test";
import { createAssistantFrameReadiness } from "../capsules/home-gui/browser/home-agent-message-contract.js";
import { openInstalledApp, openInstalledAssistant } from "./ci-installed-home-navigation.mjs";
import { publicJourneyFailure } from "./ci-installed-home-failure.mjs";

// A visible desktop can precede the signed summary. That summary can put the
// setup sheet over the dock, and the mounted app can still be loading.
function launch(target, blocked) {
  const calls = [];
  let sheet = false, opened = false, handler;
  const duringClick = ["late", "stuck", "reopened"].includes(blocked);
  const timeout = (message = "fixture deadline") => { throw Object.assign(new Error(message), { name: "TimeoutError" }); };
  const frame = {
    waitForURL: async (match, options) => {
      assert(match(new URL(`https://home.invalid/apps/${target}/`)));
      assert(options.timeout > 0 && options.timeout <= 500);
      calls.push("route");
    },
    locator,
  };
  function locator(selector) {
    return {
      selector,
      last() { return this; },
      isVisible: async () => selector === "#setup-sheet" ? sheet : opened,
      click: async ({ timeout: limit }) => {
        assert(limit > 0 && limit <= 500);
        if (selector === "#setup-sheet-close") {
          calls.push("dismiss");
          if (blocked === "stuck") {
            assert(limit <= 250);
            timeout("setup close deadline");
          }
          sheet = blocked === "reopened";
        } else {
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
        } else if (selector === "#setup-sheet") {
          assert.equal(state, "hidden");
          assert.equal(sheet, false);
          calls.push("hidden");
          if (blocked === "sheet") timeout();
        } else if (selector === "#desktop") {
          assert.equal(state, "visible");
        } else if (selector === '#agent-harness.is-visible[aria-hidden="false"]') {
          const readiness = createAssistantFrameReadiness();
          const docId = "a".repeat(32);
          readiness.receive({ type: "home-agent:hello", docId });
          const change = readiness.receive({ type: "home-agent:ready", docId: blocked === "room" ? "b".repeat(32) : docId });
          if (change !== "show") timeout();
          calls.push("room");
        } else {
          if (!opened) timeout();
          if (selector.includes("data-frame-visible")) {
            assert.match(selector, /window-active/);
            assert(selector.includes('data-frame-visible-cause="load"'));
            if (blocked === "window") timeout();
            calls.push("window");
          }
        }
      },
      elementHandle: async () => ({ contentFrame: async () => frame }),
    };
  }
  const page = {
    frameLocator: () => ({ locator }),
    addLocatorHandler: async (sheet, callback, options) => {
      assert.equal(sheet.selector, "#setup-sheet");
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
      ...(target === "assistant" ? ["route", "room"] : ["window", "route"])]);
    assert.equal(result, app.frame);
  });
}

test("a covered dock, an unrevealed window or a stale Assistant never passes", async () => {
  for (const blocked of ["shell", "reset", "sheet", "window", "room"]) {
    const app = launch(blocked === "room" ? "assistant" : "marketplace", blocked);
    await assert.rejects(app.open, { name: "TimeoutError", message: "fixture deadline" });
    assert.equal(app.calls.filter(call => call === "launch").length, ["shell", "reset", "sheet"].includes(blocked) ? 0 : 1);
    assert(!app.calls.includes("covered"));
  }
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
  now = 501;
  await assert.rejects(opening, { name: "TimeoutError", message: "Installed Home launch deadline expired" });
  assert.deepEqual(app.calls, ["summary"]);
});
