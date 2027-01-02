import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import { createHomeNavigationClient } from "../capsules/home/browser/home-navigation-client.js";
import { spoken } from "./words.mjs";

const homeOrigin = "https://home.fixture";
const read = path => spoken(readFileSync(new URL(`../${path}`, import.meta.url), "utf8"));
const launched = token => ({ target: "chat-room", attach_kind: "iframe", launch_status: "launched",
  route: `/apps/chat-room/?home_origin=${encodeURIComponent(homeOrigin)}#home_token=${token}` });

test("Community status stays outside the access panel hidden by active Chat", () => {
  const html = read("scripts/fixtures/former-pages/chat-room/browser/index.html");
  const accessPanel = html.match(/<section\b[^>]*id="browser-access-stage"[^>]*>[\s\S]*?<\/section>/);
  assert.ok(accessPanel);
  assert.match(html, /<p id="community-status"[^>]*role="status"[^>]*hidden>Community unreachable<\/p>/);
  assert.doesNotMatch(accessPanel[0], /id="community-status"/);
});

function chatFixture() {
  const listeners = new Map(), timers = new Map(), messages = [], clipboard = [];
  let sequence = 0;
  const top = { postMessage: (data, origin) => messages.push({ data, origin }) };
  const parent = {};
  const window = { top, parent, location: { search: `?home_origin=${encodeURIComponent(homeOrigin)}`, hash: "#home_token=old" },
    crypto: { randomUUID: () => `request-${++sequence}` },
    addEventListener(type, fn) { if (!listeners.has(type)) listeners.set(type, new Set()); listeners.get(type).add(fn); },
    removeEventListener(type, fn) { listeners.get(type)?.delete(fn); },
    dispatchEvent(event) { for (const fn of listeners.get(event.type) || []) fn(event); },
    setTimeout(fn) { const id = ++sequence; timers.set(id, fn); return id; },
    clearTimeout(id) { timers.delete(id); },
  };
  const context = vm.createContext({ window, URL, URLSearchParams, Event, init() {},
    createHomeNavigationClient: options => createHomeNavigationClient({ ...options, windowRef: window }),
    createHomeClipboardClient(options) { const client = { token: options.homeToken, started: false, retired: false,
      start() { this.started = true; }, setHomeToken(token) { this.token = token; }, teardown() { this.retired = true; },
      writes: [], writeText(text, options) { this.writes.push({ text, purpose: options.purpose }); return Promise.resolve(); } };
      clipboard.push(client); return client; },
  });
  const source = read("scripts/fixtures/former-pages/chat-room/browser/chat-room.js")
    .replace(/^\s*import[\s\S]*?;/gm, "").replaceAll("import.meta.url", JSON.stringify("https://home.fixture/apps/chat-room/chat-room.js"));
  vm.runInContext(source, context);
  const respond = (requestId, result, extra = {}, source = top, origin = homeOrigin) =>
    window.dispatchEvent({ type: "message", source, origin,
      data: { type: "home:shell-response", requestId, result, ...extra } });
  return { context, window, top, parent, timers, messages, clipboard, respond };
}

test("Reconnect uses one visible action and only the Home response renews the same document", async () => {
  const f = chatFixture();
  assert.equal(f.messages.length, 0, "startup must leave renewal to the user");
  f.context.elastosChatNavigation({ conversation_id: "direct:a" });
  const pending = f.context.elastosChatReconnect();
  assert.equal(f.context.elastosChatReconnect(), pending, "two clicks share one Home launch");
  assert.equal(f.messages.length, 1);
  const request = f.messages[0];
  assert.equal(request.origin, homeOrigin);
  assert.deepEqual(JSON.parse(JSON.stringify(request.data)), { type: "home:launch-target", requestId: request.data.requestId,
    target: "chat-room", query: { conversation_id: "direct:a" }, homeToken: "old" });
  f.respond(request.data.requestId, launched("forged"), {}, {}, homeOrigin);
  f.respond(request.data.requestId, launched("forged"), {}, f.top, "https://evil.fixture");
  f.respond("wrong-request", launched("forged"));
  assert.equal(f.context.elastosChatHomeToken(), "old");
  assert.equal(f.timers.size, 1);
  f.respond(request.data.requestId, launched("fresh"));
  assert.equal(await pending, "fresh");
  assert.equal(f.context.elastosChatHomeToken(), "fresh");
  assert.equal(f.clipboard.length, 1);
  assert.equal(f.clipboard[0].retired, false);
  assert.equal(f.clipboard[0].token, "fresh");
  assert.equal(f.clipboard[0].started, true);
  assert.equal(f.timers.size, 0);
  assert.equal(f.messages.at(-1).data.type, "home:frame-authority-ready");
  assert.equal(f.messages.some(({ data }) => data.type === "home:app-ready"), false);
  // The actual navigation client keeps its selector and document nonce while
  // requiring a new GUI probe under the renewed token.
  f.window.dispatchEvent({ type: "message", source: f.parent, origin: "null",
    data: { type: "elastos.home.navigation.request/v1", requestId: "probe-old", homeToken: "old" } });
  const count = f.messages.length;
  f.window.dispatchEvent({ type: "message", source: f.parent, origin: "null",
    data: { type: "elastos.home.navigation.request/v1", requestId: "probe-fresh", homeToken: "fresh" } });
  assert.equal(f.messages.length, count + 1);
  assert.equal(f.messages.at(-1).data.query.conversation_id, "direct:a");
});

test("Expired Home and refused launches keep the old authority available for a user retry", async () => {
  for (const reply of [{ error: "expired", status: 401 }, { result: { ...launched("fresh"), target: "browser" } },
    { result: { ...launched("fresh"), route: "https://evil.fixture/apps/chat-room/#home_token=fresh" } }]) {
    const f = chatFixture();
    const pending = f.context.elastosChatReconnect();
    const rejection = assert.rejects(pending, /Sign in to Home|invalid app launch/);
    f.respond(f.messages[0].data.requestId, reply.result, reply);
    await rejection;
    assert.equal(f.context.elastosChatHomeToken(), "old");
    assert.equal(f.clipboard.length, 1);
    assert.equal(f.clipboard[0].retired, false);
    assert.equal(f.timers.size, 0);
    const retry = f.context.elastosChatReconnect();
    f.respond(f.messages.at(-1).data.requestId, launched("retry"));
    assert.equal(await retry, "retry");
  }
});

test("A missing Home reply expires one request and permits an explicit retry", async () => {
  const f = chatFixture();
  const pending = f.context.elastosChatReconnect();
  const rejection = assert.rejects(pending, /Home did not answer/);
  const oldRequestId = f.messages[0].data.requestId;
  [...f.timers.values()][0]();
  await rejection;
  assert.equal(f.timers.size, 0);
  assert.equal(f.context.elastosChatHomeToken(), "old");
  f.respond(oldRequestId, launched("late"));
  assert.equal(f.context.elastosChatHomeToken(), "old", "expired request must ignore a late Home reply");
  const retry = f.context.elastosChatReconnect();
  f.respond(f.messages.at(-1).data.requestId, launched("retry"));
  assert.equal(await retry, "retry");
});

test("Copy DID uses its own Home purpose and the renewed launch token", async () => {
  const f = chatFixture();
  assert.equal(typeof f.context.elastosChatCopyProfileId, "function");
  await f.context.elastosChatCopyProfileId("did:key:zProfile");
  assert.deepEqual(f.clipboard[0].writes, [{ text: "did:key:zProfile", purpose: "profile.id" }]);
  const pending = f.context.elastosChatReconnect();
  f.respond(f.messages[0].data.requestId, launched("fresh"));
  await pending;
  await f.context.elastosChatCopyProfileId("did:key:zOther");
  assert.equal(f.clipboard.length, 1);
  assert.equal(f.clipboard[0].token, "fresh");
  assert.deepEqual(f.clipboard[0].writes, [
    { text: "did:key:zProfile", purpose: "profile.id" },
    { text: "did:key:zOther", purpose: "profile.id" },
  ]);
});
