import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

import {
  applyHomeLinkStatus,
  HOME_LINK_RECONNECTING,
  HOME_LINK_STOPPED,
  HOME_START_TEXT,
  homeStartText,
} from "../capsules/home/browser/gui/shell-link-status.js";
import {
  createHomeLinkStatus,
  isGatewayUnreachable,
  LINK_RETRY_MS,
  LINK_STATUS_MESSAGE,
  LINK_STOPPED_MS,
} from "../capsules/home/browser/home-link-status.js";

function httpError(status) {
  const error = new Error(`request failed: ${status}`);
  error.status = status;
  return error;
}

function harness() {
  const posted = [];
  const timers = new Map();
  let nextTimer = 1;
  let retries = 0;
  let clock = 5;
  const link = createHomeLinkStatus({
    post: (message) => posted.push(message),
    retry: () => {
      retries += 1;
    },
    setTimer: (callback, ms) => {
      const id = nextTimer;
      nextTimer += 1;
      timers.set(id, { callback, ms, due: clock + ms });
      return id;
    },
    clearTimer: (id) => timers.delete(id),
    now: () => clock,
  });
  const fireTimers = () => {
    const pending = [...timers.values()];
    timers.clear();
    pending.forEach(({ callback }) => callback());
  };
  return { link, posted, timers, fireTimers, retries: () => retries, pass: (ms) => { clock += ms; } };
}

test("only a request that never reached the gateway, or a proxy saying it is gone, counts", () => {
  assert.equal(isGatewayUnreachable(new TypeError("Failed to fetch")), true);
  assert.equal(isGatewayUnreachable(new TypeError("Load failed")), true);
  for (const status of [502, 503, 504]) {
    assert.equal(isGatewayUnreachable(httpError(status)), true, String(status));
  }
  for (const status of [400, 401, 403, 404, 409, 500]) {
    assert.equal(isGatewayUnreachable(httpError(status)), false, String(status));
  }
  assert.equal(isGatewayUnreachable(new SyntaxError("bad json")), false);
  assert.equal(isGatewayUnreachable(null), false);
  // A request that got no answer before its deadline counts; a cancelled one does not.
  const timeout = new Error("Home event request timed out.");
  timeout.name = "TimeoutError";
  assert.equal(isGatewayUnreachable(timeout), true);
  const cancelled = new Error("Home event request was cancelled.");
  cancelled.name = "AbortError";
  assert.equal(isGatewayUnreachable(cancelled), false);
});

test("the first unreachable failure tells the shell once and schedules a retry", () => {
  const { link, posted, timers } = harness();
  assert.equal(link.reportFailure(new TypeError("Failed to fetch")), true);
  assert.equal(link.reportFailure(new TypeError("Failed to fetch")), true);
  assert.deepEqual(posted, [{ type: LINK_STATUS_MESSAGE, reachable: false }]);
  assert.equal(link.reachable(), false);
  assert.equal(timers.size, 1, "a repeat failure keeps one retry");
  assert.equal([...timers.values()][0].ms, LINK_RETRY_MS);
});

test("another failed request just before a retry cannot postpone it", () => {
  const { link, timers, pass, fireTimers, retries } = harness();
  link.reportFailure(httpError(503));
  const first = [...timers.values()][0].due;
  pass(LINK_RETRY_MS - 1);
  link.reportFailure(new TypeError("offline"));
  assert.equal(timers.size, 1);
  assert.equal([...timers.values()][0].due, first);
  pass(1);
  fireTimers();
  assert.equal(retries(), 1);
  link.reportFailure(httpError(503));
  assert.equal([...timers.values()][0].due, first + LINK_RETRY_MS);
});

test("the retry asks the gateway again until an answer clears the state", () => {
  const { link, posted, timers, fireTimers, retries } = harness();
  link.reportFailure(httpError(503));
  fireTimers();
  assert.equal(retries(), 1);
  link.reportFailure(new TypeError("Failed to fetch"));
  link.reportSuccess();
  assert.equal(timers.size, 0, "an answer cancels the pending retry");
  assert.deepEqual(posted.at(-1), { type: LINK_STATUS_MESSAGE, reachable: true });
  assert.equal(link.reachable(), true);
});

test("an ordinary HTTP answer after an outage clears the state and leaves the error to the caller", () => {
  for (const status of [500, 401, 404]) {
    const { link, posted, timers } = harness();
    link.reportFailure(httpError(503));
    assert.equal(link.reportFailure(httpError(status)), false, String(status));
    assert.equal(link.reachable(), true, String(status));
    assert.deepEqual(posted, [
      { type: LINK_STATUS_MESSAGE, reachable: false },
      { type: LINK_STATUS_MESSAGE, reachable: true },
    ]);
    assert.equal(timers.size, 0, "the answer cancels the pending retry");
  }
});

test("answers and ordinary refusals while reachable say nothing", () => {
  const { link, posted, timers } = harness();
  link.reportSuccess();
  assert.equal(link.reportFailure(httpError(401)), false);
  assert.equal(link.reportFailure(httpError(500)), false);
  assert.deepEqual(posted, []);
  assert.equal(timers.size, 0);
});

test("a reloaded shell hears the state again only while the link is down", () => {
  const { link, posted } = harness();
  link.replay();
  assert.deepEqual(posted, []);
  link.reportFailure(new TypeError("Failed to fetch"));
  link.replay();
  assert.deepEqual(posted, [
    { type: LINK_STATUS_MESSAGE, reachable: false },
    { type: LINK_STATUS_MESSAGE, reachable: false },
  ]);
});

test("a Home that stays silent for 30 seconds is called stopped, once, until it answers", () => {
  const { link, posted, timers, pass } = harness();
  const silent = () => link.reportFailure(new TypeError("Failed to fetch"));
  assert.equal(LINK_STOPPED_MS, 30_000);
  silent();
  pass(LINK_STOPPED_MS - 1);
  silent();
  assert.equal(posted.length, 1, "a restart of Home is not called a stop");
  pass(1);
  silent();
  silent();
  const stopped = { type: LINK_STATUS_MESSAGE, reachable: false, stopped: true };
  assert.deepEqual(posted.slice(1), [stopped]);
  assert.equal(timers.size, 1, "Home is still asked");
  link.replay();
  assert.deepEqual(posted.at(-1), stopped, "a reloaded shell hears it too");
  link.reportSuccess();
  assert.deepEqual(posted.at(-1), { type: LINK_STATUS_MESSAGE, reachable: true });
  silent();
  assert.deepEqual(posted.at(-1), { type: LINK_STATUS_MESSAGE, reachable: false }, "the next outage starts anew");
});

function fakeShellDocument() {
  const bar = { textContent: "" };
  const start = { textContent: "" };
  return {
    body: { dataset: {} },
    querySelector: (selector) => ({ "#toolbar-link-status-text": bar, "#notification-center-link-start": start })[selector] || null,
    bar,
    start,
  };
}

test("the shell keys the bar and Notification Centre on body[data-home-link]", () => {
  const doc = fakeShellDocument();
  applyHomeLinkStatus({ reachable: false }, doc);
  assert.equal(doc.body.dataset.homeLink, HOME_LINK_RECONNECTING);
  assert.equal(doc.bar.textContent, "Reconnecting…");
  applyHomeLinkStatus({ reachable: true }, doc);
  assert.equal(doc.body.dataset.homeLink, undefined);
  assert.equal(doc.bar.textContent, "");
});

test("a stopped Home is named with the command that starts it", () => {
  const doc = fakeShellDocument();
  applyHomeLinkStatus({ reachable: false }, doc);
  assert.equal(doc.start.textContent, "");
  applyHomeLinkStatus({ reachable: false, stopped: true }, doc);
  assert.equal(doc.body.dataset.homeLink, HOME_LINK_STOPPED);
  for (const node of [doc.bar, doc.start]) assert.equal(node.textContent, HOME_START_TEXT);
  assert.match(HOME_START_TEXT, /open a terminal there and run: elastos home --browser$/);
  applyHomeLinkStatus({ reachable: true, stopped: true }, doc);
  assert.equal(doc.body.dataset.homeLink, undefined);
  for (const node of [doc.bar, doc.start]) assert.equal(node.textContent, "");
});

test("a stopped Home with an icon explains how to open it with either startup setting", () => {
  for (const on of [true, false]) {
    const doc = fakeShellDocument();
    applyHomeLinkStatus({ reachable: false, stopped: true }, doc, on);
    for (const node of [doc.bar, doc.start]) {
      assert.match(node.textContent, /ElastOS Home icon/);
      assert.match(node.textContent, on ? /Home starts with/ : /Automatic startup is off/);
      assert.doesNotMatch(node.textContent, /terminal/);
    }
    // The panel that opens later says the same, and nothing once Home is back.
    assert.equal(homeStartText(doc), doc.start.textContent);
    applyHomeLinkStatus({ reachable: true }, doc, on);
    assert.equal(homeStartText(doc), "");
  }
});

test("the desktop passes on how this Home starts, and its panel says the same", () => {
  const desk = (file) => readFileSync(new URL(`../capsules/home/browser/gui/desk/${file}`, import.meta.url), "utf8");
  assert.match(desk("mount.js"), /applyHomeLinkStatus\(message, document, summary\?\.runtime\?\.start_with_computer\);/);
  assert.match(desk("paint.js"), /"notification-center-link-detail", homeStartText\(doc\)\)/);
  // Two addresses of the module would be two memories.
  const address = /from "(\.\.\/shell-link-status\.js[^"]*)"/;
  assert.equal(desk("mount.js").match(address)[1], desk("paint.js").match(address)[1]);
});

test("the shell ignores anything but a boolean reachable", () => {
  const doc = fakeShellDocument();
  applyHomeLinkStatus({ reachable: false }, doc);
  applyHomeLinkStatus({ reachable: "false" }, doc);
  applyHomeLinkStatus({}, doc);
  applyHomeLinkStatus(null, doc);
  assert.equal(doc.body.dataset.homeLink, HOME_LINK_RECONNECTING);
  assert.equal(doc.bar.textContent, "Reconnecting…");
});
