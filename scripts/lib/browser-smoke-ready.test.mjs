import assert from "node:assert/strict";
import { createServer } from "node:http";
import { EventEmitter, once } from "node:events";
import test from "node:test";
import { afterBrowserSignal, closeSmokeServer, waitForBrowserSignal, waitForVisible, whenReady } from "./browser-smoke-ready.mjs";

test("whenReady resolves when the signal makes the state true", async () => {
  let open = true;
  const events = new EventTarget();
  const pending = whenReady(
    () => !open,
    (notify) => {
      const onSignal = () => notify();
      events.addEventListener("settled", onSignal);
      return () => events.removeEventListener("settled", onSignal);
    },
  );
  open = false;
  events.dispatchEvent(new Event("settled"));
  await pending;
});

test("whenReady sees a state that is already true", async () => {
  let subscribed = false;
  await whenReady(() => true, () => {
    subscribed = true;
    return () => {};
  });
  assert.equal(subscribed, false);
});

test("closeSmokeServer finishes while a keep-alive client is still open", async () => {
  const server = createServer((_request, response) => {
    response.end("ok");
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const port = server.address().port;
  const response = await fetch(`http://127.0.0.1:${port}/`);
  assert.equal(await response.text(), "ok");
  await closeSmokeServer(server);
  assert.equal(server.listening, false);
});

test("closeSmokeServer stops accepting connections before dropping open ones", async () => {
  const server = new EventEmitter();
  let accepting = true;
  server.close = () => { accepting = false; };
  server.closeAllConnections = () => {
    assert.equal(accepting, false);
    server.emit("close");
  };
  await closeSmokeServer(server);
  assert.equal(server.listenerCount("close"), 0);
});

test("whenReady unsubscribes after a synchronous notification", async () => {
  let ready = false;
  let stopped = 0;
  await whenReady(() => ready, notify => {
    ready = true;
    notify();
    return () => stopped++;
  });
  assert.equal(stopped, 1);
});

// Match Playwright's Locator.evaluate(element, argument) contract. Run the
// page callback in an isolated document so these checks need no browser or port.
function signalDocument({ setTimeout: pageTimeout = setTimeout, clearTimeout: pageClear = clearTimeout } = {}) {
  let window = {};
  const document = new EventTarget();
  const node = { hidden: true, getClientRects: () => [1] };
  const observers = new Set();
  class MutationObserver {
    constructor(notify) { this.notify = notify; }
    observe() { observers.add(this); }
    disconnect() { observers.delete(this); }
  }
  const evaluateTimeouts = [];
  let armed;
  const installed = new Promise(resolve => { armed = resolve; });
  document.querySelector = selector => selector === "#ready" ? node : null;
  const target = {
    locator(selector) {
      assert.equal(selector, ":root");
      return {
        evaluate(callback, argument, { timeout } = {}) {
          evaluateTimeouts.push(timeout);
          const evaluate = Function("window", "document", "MutationObserver", "getComputedStyle", "element", "argument", "setTimeout", "clearTimeout",
            `return (${callback})(element, argument)`);
          const result = evaluate(window, document, MutationObserver, () => ({ visibility: "visible" }), {}, argument, pageTimeout, pageClear);
          if (argument?.eventName) armed();
          return Promise.resolve(result);
        },
      };
    },
  };
  return {
    target, installed, node, observers, evaluateTimeouts,
    mutate: () => [...observers].forEach(observer => observer.notify()),
    signal: detail => document.dispatchEvent(new CustomEvent("fixture-settled", { detail })),
    navigate: () => { window = {}; },
  };
}

test("waitForBrowserSignal requires the named event and the ready element", async () => {
  const fixture = signalDocument();
  const pending = waitForBrowserSignal(fixture.target, "fixture-settled", "#ready");
  await fixture.installed;
  fixture.signal(); // Still hidden. This event must not release the wait.
  fixture.node.hidden = false;
  fixture.signal();
  await pending;

  const hidden = signalDocument();
  const missing = waitForBrowserSignal(hidden.target, "fixture-settled", "#ready", { timeout: 10 });
  await hidden.installed;
  hidden.signal();
  await assert.rejects(missing, /Timed out waiting for fixture-settled/);
});

test("afterBrowserSignal catches an event dispatched inside the action", async () => {
  const fixture = signalDocument();
  await afterBrowserSignal(fixture.target, "fixture-settled", "#ready", async () => {
    fixture.node.hidden = false;
    fixture.signal();
  });
});

test("afterBrowserSignal cannot pass on an initially ready element or a lost document", async () => {
  const fixture = signalDocument();
  fixture.node.hidden = false;
  await assert.rejects(afterBrowserSignal(fixture.target, "fixture-settled", "#ready", () => {}, { timeout: 10 }),
    /Timed out waiting for fixture-settled/);
  await assert.rejects(afterBrowserSignal(fixture.target, "fixture-settled", "#ready", () => {
    fixture.signal();
    fixture.navigate();
  }), /Lost readiness signal fixture-settled/);
});

test("afterBrowserSignal rejects settlement for the wrong snapshot", async () => {
  const fixture = signalDocument();
  fixture.node.hidden = false;
  await assert.rejects(
    afterBrowserSignal(fixture.target, "fixture-settled", "#ready", () => fixture.signal(1), { detail: 2, timeout: 10 }),
    /Timed out waiting for fixture-settled/,
  );
  await afterBrowserSignal(fixture.target, "fixture-settled", "#ready", () => fixture.signal(2), { detail: 2 });
});

test("waitForVisible starts observing before the action and clears its observer", async () => {
  const fixture = signalDocument();
  const anchor = fixture.target.locator(":root");
  await waitForVisible(anchor, "#ready", "fixture feedback", () => {
    assert.equal(fixture.observers.size, 1);
    fixture.node.hidden = false;
    fixture.mutate();
  });
  assert.equal(fixture.observers.size, 0);
  await assert.rejects(
    waitForVisible(anchor, "#ready", "fixture feedback", () => fixture.mutate(), { timeout: 10 }),
    /Timed out waiting for fixture feedback/,
  );
  assert.equal(fixture.observers.size, 0);
});

test("afterBrowserSignal accepts only the action request ID", async () => {
  const fixture = signalDocument();
  fixture.node.hidden = false;
  await assert.rejects(afterBrowserSignal(fixture.target, "fixture-settled", "#ready", () => {
    fixture.signal({ requestId: "prior", generation: 2 });
    fixture.signal({ requestId: "concurrent", generation: 4 });
  }, { requestId: "requested", timeout: 10 }), /Timed out waiting for fixture-settled/);
  await afterBrowserSignal(fixture.target, "fixture-settled", "#ready", () => {
    fixture.signal({ requestId: "requested", generation: 3 });
  }, { requestId: "requested" });
});

test("the timeout result has more RPC time than the in-page deadline", async () => {
  const fixture = signalDocument();
  const timeout = 10;
  await assert.rejects(afterBrowserSignal(fixture.target, "fixture-settled", "#ready", () => {}, { timeout }),
    /Timed out waiting for fixture-settled/);
  assert.ok(fixture.evaluateTimeouts[1] > timeout);
});

test("a slow action does not spend the in-page readiness timeout", async () => {
  const timers = new Map();
  let nextTimer = 0;
  const fixture = signalDocument({
    setTimeout: callback => { timers.set(++nextTimer, callback); return nextTimer; },
    clearTimeout: id => timers.delete(id),
  });
  await afterBrowserSignal(fixture.target, "fixture-settled", "#ready", () => {
    // Advance the page clock through the readiness budget while the action runs.
    for (const callback of [...timers.values()]) callback();
    setImmediate(() => {
      // Feedback arrives after the action, before the post-action deadline.
      fixture.node.hidden = false;
      fixture.signal();
    });
  }, { timeout: 10 });
  assert.equal(timers.size, 0);
});
