// The page for somebody who has the link to a conversation and no Home: it
// asks, waits, reads and writes with the answers that Home gives.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { meaning, open, runs, sizeWords, start, WORDS } from "../capsules/chat-room/app/guest/guest.js";

const markup = readFileSync(new URL("../capsules/chat-room/app/guest/index.html", import.meta.url), "utf8");

class Node {
  constructor(tag) {
    Object.assign(this, { tag, children: [], dataset: {}, listeners: {}, hidden: false, value: "",
      className: "", textContent: "", scrollHeight: 0, clientHeight: 0, scrollTop: 0, disabled: false });
  }
  append(...nodes) { this.children.push(...nodes); }
  insertBefore(item, next) {
    const index = this.children.indexOf(next);
    assert.notEqual(index, -1);
    this.children.splice(index, 0, item);
  }
  replaceChildren(...nodes) { this.children = nodes; }
  addEventListener(name, act) { this.listeners[name] = act; }
  focus() {}
  replaceWith(other) { Object.assign(this, { tag: other.tag, replaced: other, textContent: "" }); }
  click() { return this.listeners.click?.({ preventDefault() {} }); }
  get words() {
    const own = this.children.map((child) => (typeof child === "string" ? child : child.words));
    return [this.textContent, ...own].join("");
  }
}

function visit(answers, kept = []) {
  const nodes = new Map([...markup.matchAll(/ id="([^"]+)"/g)].map(([, id]) => [id, new Node(id)]));
  nodes.get("page").dataset.step = markup.match(/id="page" data-step="([^"]+)"/)[1];
  const calls = [];
  const timers = [];
  const stored = new Map(kept);
  const keeps = () => { if (!kept) throw new Error("no storage"); };
  const document = {
    getElementById: (id) => nodes.get(id) ?? assert.fail(`the page has no ${id}`),
    createElement: (tag) => {
      const node = new Node(tag);
      if (tag === "a") node.addEventListener("click", () => page.saved.push(node.href));
      return node;
    },
  };
  const fetch = async (path, options) => {
    calls.push({ path, method: options.method, body: options.body, headers: options.headers });
    const [status, body, named] = await answers(path, options, calls.length);
    if (status === 0) throw new TypeError("no connection");
    const text = typeof body === "string" ? body : JSON.stringify(body);
    const headers = { get: (name) => (name === "x-elastos-guest-session" && named) || null };
    return { ok: status < 300, status, headers, text: async () => text, json: async () => JSON.parse(text), blob: async () => text };
  };
  const storage = {
    getItem: (key) => { keeps(); return stored.get(key) ?? null; },
    setItem: (key, value) => { keeps(); stored.set(key, value); },
    removeItem: (key) => { keeps(); stored.delete(key); },
  };
  const made = [];
  const page = { nodes, calls, timers, stored, made, saved: [], node: (id) => nodes.get(id) };
  page.opened = start({ document, fetch, storage, setTimer: (act, ms) => timers.push([act, ms]),
    urls: { createObjectURL: () => { made.push("blob:x"); return "blob:x"; }, revokeObjectURL() {} } });
  page.later = () => timers.shift()[0]();
  page.step = () => nodes.get("page").dataset.step;
  page.submit = (id) => nodes.get(id).listeners.submit({ preventDefault() {} });
  return page;
}

const real = { fetch: globalThis.fetch, setTimeout: globalThis.setTimeout };
const refusedAtTheDoor = [403, "Gateway request requires an admitted host and caller"];
const row = (seq, body, more = {}) => ({ seq, kind: "text", sender: "Ben", body, created_at: 1766600000, ...more });
const poll = (objects) => [200, { latest_seq: objects.at(-1)?.seq ?? 0, objects, participants: [{ display_name: "Ben" }] }];

test("every part that the program names is on the page, and nothing runs inline", () => {
  assert.doesNotMatch(markup, /<script(?![^>]*src=)/);
  assert.doesNotMatch(markup, / on[a-z]+=| style=/);
  for (const [, address] of markup.matchAll(/(?:src|href)="([^"]+)"/g)) assert.match(address, /^\/(apps\/chat-room\/guest|home)\//);
  const words = markup + Object.values(WORDS).join();
  assert.doesNotMatch(words, /\b(internet|network|carrier)\b/i);
  assert.doesNotMatch(words, /\bDID\b/);
});

test("a guest asks, waits, is let in, reads and writes", async () => {
  let answered = "pending";
  const page = visit((path, options) => {
    if (path.endsWith("/session/request")) return [200, { request_id: "r1", status: "pending" }];
    if (path.endsWith("/request/r1")) return [200, { status: answered }];
    if (path.endsWith("/poll") && answered !== "approved") return refusedAtTheDoor;
    if (path.endsWith("/poll")) return poll([row(1, "hello <b>you</b>")]);
    if (path.endsWith("/objects/send")) return [200, row(2, JSON.parse(options.body).body, { from_current_session: true })];
    return assert.fail(path);
  });
  await page.opened;
  assert.equal(page.step(), "ask");
  page.node("name").value = " Ann ";
  await page.submit("ask");
  assert.equal(JSON.parse(page.calls[1].body).display_name, "Ann");
  assert.equal(page.step(), "waiting");
  await new Promise(setImmediate);
  answered = "approved";
  await page.later();
  await new Promise(setImmediate);
  assert.equal(page.step(), "room");
  assert.equal(page.stored.size, 0);
  const messages = page.node("messages");
  assert.match(messages.words, /hello <b>you<\/b>/, "text, never markup");
  assert.equal(page.node("people").textContent, "Here: Ben");
  page.node("text").value = " hi there ";
  await page.submit("write");
  assert.equal(page.node("text").value, "");
  assert.equal(messages.children.at(-1).className, "own");
  await page.submit("write");
  assert.equal(page.calls.filter((call) => call.path.endsWith("/send")).length, 1, "nothing to send");
  await page.later();
  assert.equal(messages.children.length, 2, "a message is shown once");
});

test("a browser that does not keep what a guest writes says so while it stands there", async () => {
  const page = visit(() => poll([row(1, "hello")]), null);
  await page.opened;
  const writes = (text) => {
    page.node("text").value = text;
    page.node("text").listeners.input();
    return page.node("state").textContent;
  };
  assert.equal(writes("half a thought"), WORDS.notKept);
  await page.later();
  assert.equal(page.node("state").textContent, WORDS.notKept, "the next look leaves it there");
  assert.equal(writes(" "), "");
  const keeps = visit(() => poll([row(1, "hello")]));
  await keeps.opened;
  keeps.node("text").value = "half a thought";
  keeps.node("text").listeners.input();
  assert.notEqual(keeps.node("state").textContent, WORDS.notKept);
  assert.equal(keeps.stored.get("elastos.chat.guest-text"), "half a thought");
});

test("a late poll fills the gap before a confirmed send exactly once", async () => {
  const mine = row(3, "mine", { from_current_session: true });
  let sent = false;
  const page = visit((path) => {
    if (path.endsWith("/objects/send")) {
      sent = true;
      return [200, mine];
    }
    return poll(sent ? [row(2, "second"), mine] : [row(1, "first")]);
  });
  await page.opened;
  page.node("text").value = "mine";
  await page.submit("write");
  const rows = page.node("messages").children;
  const own = rows[1];
  for (let i = 0; i < 2; i++) {
    await page.later();
    assert.deepEqual(rows.map((item) => item.children[1].words), ["first", "second", "mine"]);
    assert.equal(rows[2], own);
  }
});

test("each no says what it is", async () => {
  for (const [answer, step, words] of [
    [refusedAtTheDoor, "ask", ""],
    [[409, "Configured collaboration Chat is available only through its signed Home projection."], "closed", WORDS.community],
    [[423, "{}"], "closed", WORDS.locked],
    [[0, ""], "ask", WORDS.silent],
  ]) {
    const page = visit(() => answer);
    await page.opened;
    assert.equal(page.step(), step);
    assert.equal(page.node("state").textContent, words);
  }
  assert.equal(meaning(...refusedAtTheDoor), WORDS.closed);
  assert.equal(meaning(429, "Too many people wait for an answer."), "Too many people wait for an answer.");
  assert.equal(meaning(500, "stack"), WORDS.silent);
});

test("a no from the owner, no answer in time and a removal lead back to the question", async () => {
  for (const [answer, words] of [
    [[200, { status: "denied" }], WORDS.denied],
    [[200, { status: "expired" }], WORDS.expired],
    [[404, "web guest request not found"], WORDS.expired],
  ]) {
    const page = visit((path) => (path.endsWith("/request/r1") ? answer
      : path.endsWith("/session/request") ? [200, { request_id: "r1" }] : refusedAtTheDoor));
    await page.opened;
    page.node("name").value = "Ann";
    await page.submit("ask");
    await new Promise(setImmediate);
    assert.equal(page.step(), "ask");
    assert.equal(page.node("state").textContent, words);
  }
  let removed = false;
  const page = visit(() => (removed ? refusedAtTheDoor : poll([row(1, "a")])));
  await page.opened;
  assert.equal(page.step(), "room");
  removed = true;
  await page.later();
  assert.equal(page.step(), "ask");
  assert.equal(page.node("messages").children.length, 0);
  assert.equal(page.node("state").textContent, WORDS.over);
});

/** A guest in the room. `held` keeps the answers to `path` back until the test gives them. */
async function guestInTheRoom(path, late) {
  const held = [];
  let holds = false;
  let refused = false;
  let now = "s1";
  const page = visit((asked, options) => {
    if (holds && asked.endsWith(path)) {
      const what = typeof late === "function" ? late() : late;
      return new Promise((answer) => held.push(() => answer(what)));
    }
    if (asked.endsWith("/session/request")) return [200, { request_id: "r2", status: "pending" }];
    if (asked.endsWith("/request/r2")) return [200, { status: "approved" }, now = "s2"];
    if (asked.endsWith("/session/leave")) return [200, "{}"];
    if (asked.endsWith("/upload/start")) return [200, { upload_id: "u1", chunk_size_bytes: 2 }];
    if (asked.endsWith("/chunk")) return [200, "{}"];
    if (refused) return [401, "no session"];
    const since = JSON.parse(options.body || "{}").since || 0;
    return [...poll([row(1, "first"), row(2, "second")].filter((it) => it.seq > since)), now];
  });
  await page.opened;
  assert.equal(page.step(), "room");
  return Object.assign(page, { held, hold: (on) => { holds = on; }, refuse: (on) => { refused = on; } });
}
const settled = () => new Promise(setImmediate);

test("whoever left reads that they left, whatever comes late", async () => {
  const left = "You left the conversation.";
  const text = (page) => { page.node("text").value = "bye"; };
  const attach = (page) => {
    page.node("file").files = [{ name: "a.txt", type: "text/plain", size: 3, slice: () => new Blob(["a"]) }];
    return page.node("file").listeners.change();
  };
  const sent = row(3, "bye", { from_current_session: true });
  for (const [what, path, begin, late] of [
    ["news, refused", "/poll", (page) => page.later(), [401, "no session"]],
    ["news, without an answer", "/poll", (page) => page.later(), [0, ""]],
    ["news", "/poll", (page) => page.later(), poll([row(3, "third")])],
    ["a message, refused", "/objects/send", (page) => { text(page); return page.submit("write"); }, [403, "no"]],
    ["a message, without an answer", "/objects/send", (page) => { text(page); return page.submit("write"); }, [0, ""]],
    ["a message", "/objects/send", (page) => { text(page); return page.submit("write"); }, [200, sent]],
    ["a file, refused", "/upload/start", attach, [401, "no session"]],
    ["a file, begun", "/upload/start", attach, [200, { upload_id: "u1", chunk_size_bytes: 2 }]],
    ["a file, without an answer", "/chunk", attach, [0, ""]],
    ["a file, its last part", "/chunk", (page) => { const under = attach(page); page.node("file").files[0].size = 2; return under; }, [200, "{}"]],
    ["a file, sent", "/finish", attach, [200, sent]],
  ]) {
    const page = await guestInTheRoom(path, late);
    page.hold(true);
    page.node("file").value = "a.txt";
    const under = begin(page);
    await settled();
    assert.equal(page.held.length, 1, what);
    await page.node("leave").click();
    assert.equal(page.node("state").textContent, left, what);
    const asked = page.calls.length;
    page.held[0]();
    await under;
    assert.equal(page.calls.length, asked, `${what}: the page goes on with it`);
    await settled();
    assert.equal(page.node("state").textContent, left, what);
    assert.equal(page.step(), "ask", what);
    assert.equal(page.node("messages").children.length, 0, what);
    assert.equal(page.node("send").disabled || page.node("attach").disabled, false, what);
    assert.equal(page.node("people").textContent, "", what);
    assert.equal(page.node("file").value, "", what);

    // They come back: the whole conversation is there, and one timer asks for news.
    page.hold(false);
    page.node("name").value = "Ann";
    await page.submit("ask");
    await settled();
    assert.equal(page.step(), "room", what);
    assert.deepEqual(page.node("messages").children.map((item) => item.children[1].words), ["first", "second"], what);
    const before = page.calls.length;
    for (let old = page.timers.length - 1; old > 0; old--) await page.later();
    assert.equal(page.calls.length, before, `${what}: two timers ask for news`);
    await page.later();
    assert.equal(page.timers.length, 1, what);
  }
});

test("a sound, a picture or a file that comes after they left does nothing", async () => {
  const file = (seq, mime_type) => row(seq, null, { kind: "attachment",
    attachment: { attachment_id: `f${seq}`, file_name: "x", mime_type, size_bytes: 5 } });
  for (const [seq, mime_type, button] of [[1, "audio/mpeg", 0], [1, "audio/mpeg", 1], [2, "image/png", null]]) {
    for (const late of [[200, "bytes"], [404, "gone"]]) {
      let answer;
      const page = visit((path) => {
        if (path.endsWith("/poll")) return poll([file(seq, mime_type)]);
        if (path.endsWith("/leave")) return [200, "{}"];
        return new Promise((given) => { answer = () => given(late); });
      });
      await page.opened;
      const parts = page.node("messages").children[0].children[1].children;
      const buttons = parts.filter((it) => it.tag === "button");
      const under = button === null ? null : buttons[button].listeners.click();
      await settled();
      await page.node("leave").click();
      const timers = page.timers.length;
      answer();
      await under;
      await settled();
      assert.equal(page.node("state").textContent, "You left the conversation.");
      assert.equal(buttons[0].replaced, undefined, "it plays after they left");
      assert.deepEqual(page.made, [], "it is saved or shown after they left");
      assert.deepEqual(page.saved, [], "it is saved after they left");
      assert.equal(parts.filter((it) => it.tag === "img").length, 0);
      assert.equal(page.timers.length, timers, "it is asked for again");
    }
  }
});

test("a picture that is to be asked for again is not, after they left", async () => {
  const picture = row(1, null, { kind: "attachment",
    attachment: { attachment_id: "f1", file_name: "x", mime_type: "image/png", size_bytes: 5 } });
  const page = visit((path) => {
    if (path.endsWith("/poll")) return poll([picture]);
    return path.endsWith("/leave") ? [200, "{}"] : [404, "not yet"];
  });
  await page.opened;
  await settled();
  await page.node("leave").click();
  const asked = page.calls.length;
  while (page.timers.length) await page.later();
  assert.equal(page.calls.length, asked);
});

test("who comes back writes and sends at once, whatever became of the last visit's message", async () => {
  for (const late of [[200, row(3, "bye", { from_current_session: true })], [0, ""], [400, "no"]]) {
    const page = await guestInTheRoom("/objects/send", late);
    const write = (words) => { page.node("text").value = words; return page.node("text").listeners.input(); };
    page.hold(true);
    write("bye");
    const first = page.submit("write");
    page.node("file").files = [{ name: "a.txt", type: "text/plain", size: 3, slice: () => ({ arrayBuffer: () => new Promise(() => {}) }) }];
    page.node("file").listeners.change();
    await settled();
    assert.ok(page.node("send").disabled && page.node("attach").disabled);
    await page.node("leave").click();
    page.node("name").value = "Ann";
    await page.submit("ask");
    await settled();
    assert.equal(page.step(), "room");
    assert.equal(page.node("send").disabled || page.node("attach").disabled, false);

    // The same words, written anew: what comes late is not about them.
    write("");
    write("bye");
    const second = page.submit("write");
    await settled();
    assert.equal(page.held.length, 2);
    const [one, two] = page.calls.filter((call) => call.path.endsWith("/send")).map((call) => JSON.parse(call.body).request_id);
    assert.notEqual(one, two);
    page.held[0]();
    await first;
    assert.equal(page.node("text").value, "bye");
    assert.equal(JSON.parse(page.stored.get("elastos.chat.guest-tried")).id, two);
    assert.equal(page.node("send").disabled, true, "the second one is under way");
    page.held[1]();
    await second;
    assert.equal(page.node("send").disabled, false);
  }
});

test("a file that is read slowly goes nowhere after they left, and hinders no other", async () => {
  const page = await guestInTheRoom("/upload/start", [200, { upload_id: "u2", chunk_size_bytes: 2 }]);
  let read;
  const slow = { arrayBuffer: () => new Promise((given) => { read = () => given(new ArrayBuffer(2)); }) };
  page.node("file").files = [{ name: "a.txt", type: "text/plain", size: 3, slice: () => slow }];
  const first = page.node("file").listeners.change();
  await settled();
  await page.node("leave").click();
  page.node("name").value = "Ann";
  await page.submit("ask");
  await settled();
  page.hold(true);
  page.node("file").listeners.change();
  await settled();
  const asked = page.calls.length;
  read();
  await first;
  assert.equal(page.calls.length, asked);
  assert.equal(page.node("attach").disabled, true, "the second one is under way");
});

test("a message that arrived after they left is not in the field when they are back", async () => {
  const page = await guestInTheRoom("/objects/send", [200, row(3, "bye", { from_current_session: true })]);
  page.hold(true);
  page.node("text").value = "bye";
  const under = page.submit("write");
  await settled();
  await page.node("leave").click();
  page.held[0]();
  await under;
  assert.equal(page.node("text").value, "");
  assert.equal(page.stored.has("elastos.chat.guest-tried"), false);
});

test("a timer of the question before asks nothing for the new one", async () => {
  let asked = 0;
  const page = visit((path) => {
    if (path.endsWith("/session/request")) return [200, { request_id: `r${asked += 1}`, status: "pending" }];
    return path.includes("/request/r") ? [200, { status: "pending" }] : refusedAtTheDoor;
  });
  await page.opened;
  page.node("name").value = "Ann";
  await page.submit("ask");
  await settled();
  page.node("start-over").click();
  await page.submit("ask");
  await settled();
  const calls = page.calls.length;
  await page.later();
  assert.equal(page.calls.length, calls);
  await page.later();
  assert.ok(page.calls.at(-1).path.endsWith("/request/r2"));
});

test("a question from before a reload is still waited for", async () => {
  const home = (path) => {
    if (path.endsWith("/session/request")) return [200, { request_id: "r1", status: "pending" }];
    return path.endsWith("/request/r1") ? [200, { status: "pending" }] : refusedAtTheDoor;
  };
  const before = visit(home);
  await before.opened;
  before.node("name").value = "Ann";
  await before.submit("ask");
  await settled();
  const page = visit(home, before.stored);
  await page.opened;
  assert.equal(page.step(), "waiting");
  assert.ok(page.calls.at(-1).path.endsWith("/request/r1"));
});

test("a page names the session that it was let into, in each call", async () => {
  const page = await guestInTheRoom("", [200, "{}"]);
  const named = () => page.calls.at(-1).headers["x-elastos-guest-session"];
  assert.equal(named(), "", "it does not know it yet");
  await page.later();
  assert.equal(named(), "s1");
  page.node("text").value = "hi";
  await page.submit("write");
  assert.equal(named(), "s1");
  await page.node("leave").click();
  assert.equal(named(), "s1");
  page.node("name").value = "Bea";
  await page.submit("ask");
  await settled();
  const [asked, answer, first] = page.calls.slice(-3).map((call) => call.headers["x-elastos-guest-session"]);
  assert.deepEqual([asked, answer, first], ["none", "none", "s2"]);
});

test("a page is the same guest after a reload, and nobody once they are out", async () => {
  // Another page of this browser was let in as s9: that is what Home tells a page without a name.
  const home = (path, options) => {
    if (path.endsWith("/leave")) return [200, "{}"];
    const named = options.headers["x-elastos-guest-session"];
    return !named || named === "s1" ? [...poll([row(1, "first")]), named || "s9"] : refusedAtTheDoor;
  };
  const kept = [["elastos.chat.guest-session", "s1"], ["elastos.chat.guest-text", "from Ann"]];
  const page = visit(home, kept);
  await page.opened;
  assert.equal(page.calls[0].headers["x-elastos-guest-session"], "s1");
  assert.equal(page.stored.get("elastos.chat.guest-session"), "s1");
  assert.equal(page.node("text").value, "from Ann");
  await page.node("leave").click();
  const again = visit(home, page.stored);
  await again.opened;
  assert.equal(again.step(), "ask", "it comes in as somebody else");
  const fresh = visit(home);
  await fresh.opened;
  assert.equal(fresh.stored.get("elastos.chat.guest-session"), "s9");
});

test("a page that asks is nobody after a reload, whoever else is in from this browser", async () => {
  // Without a name Home takes the page for Bea, who was let in from another page.
  let bea = false;
  const home = (answer) => (path, options) => {
    if (path.endsWith("/session/request")) return [200, { request_id: "r1", status: "pending" }];
    if (path.endsWith("/request/r1")) return answer;
    return bea && !options.headers["x-elastos-guest-session"] ? [...poll([row(1, "first")]), "bea"] : refusedAtTheDoor;
  };
  for (const [asks, answer, step] of [[true, [200, { status: "pending" }], "waiting"], [true, [200, { status: "denied" }], "ask"], [false, null, "ask"]]) {
    bea = false;
    const page = visit(home(answer));
    await page.opened;
    page.node("name").value = "Ann";
    if (asks) await page.submit("ask");
    await settled();
    bea = true;
    const again = visit(home(answer), page.stored);
    await again.opened;
    assert.equal(again.step(), step);
    assert.equal(again.stored.get("elastos.chat.guest-session"), "none");
  }
  // They ask from a page that opened while Home gave no answer.
  let silent = true;
  const page = visit((path, options) => (silent ? [0, ""] : home([200, { status: "pending" }])(path, options)));
  await page.opened;
  silent = false;
  page.node("name").value = "Ann";
  await page.submit("ask");
  assert.equal(page.stored.get("elastos.chat.guest-session"), "none");
});

test("a page that opens while Home does not answer or is locked stays who it is", async () => {
  for (const no of [[0, ""], [423, "{}"], [500, ""]]) {
    let answer = no;
    const home = (path, options) => answer || [...poll([row(1, "first")]), options.headers["x-elastos-guest-session"]];
    const page = visit(home, [["elastos.chat.guest-session", "s1"]]);
    await page.opened;
    answer = null;
    const again = visit(home, page.stored);
    await again.opened;
    assert.equal(again.step(), "room");
    assert.equal(again.calls[0].headers["x-elastos-guest-session"], "s1");
  }
});

test("a message that may have arrived keeps its name when they come back, and arrives once", async () => {
  for (const second of [[200, row(3, "bye")], [0, ""], [423, "{}"], [403, "no"]]) {
    const late = [[200, row(3, "bye", { from_current_session: true })], second];
    const page = await guestInTheRoom("/objects/send", () => late.shift());
    page.hold(true);
    page.node("text").value = "bye";
    const first = page.submit("write");
    await settled();
    await page.node("leave").click();
    page.node("name").value = "Ann";
    await page.submit("ask");
    await settled();
    const again = page.submit("write");
    await settled();
    const ids = page.calls.filter((call) => call.path.endsWith("/send")).map((call) => JSON.parse(call.body).request_id);
    assert.equal(ids[0], ids[1]);
    assert.equal(ids.length, 2);
    // Now the first one is confirmed: it has arrived, whatever becomes of the second.
    page.held[0]();
    await first;
    assert.equal(page.node("text").value, "");
    page.held[1]();
    await again;
    assert.equal(page.step(), "room");
    assert.equal(page.node("state").textContent, "", JSON.stringify(second));
    assert.equal(page.node("send").disabled, false);
    assert.equal(page.stored.has("elastos.chat.guest-tried"), false);
  }
});

test("a no to the second try says nothing about the first", async () => {
  const answers = [[0, ""], [423, "{}"], [429, "wait"], [0, ""]];
  const page = visit((path) => (path.endsWith("/poll") ? poll([]) : answers.shift()));
  await page.opened;
  page.node("text").value = "hello";
  while (answers.length) {
    await page.submit("write");
    assert.equal(page.node("state").textContent, WORDS.notSure);
  }
  const ids = page.calls.filter((call) => call.path.endsWith("/send")).map((call) => JSON.parse(call.body).request_id);
  assert.equal(new Set(ids).size, 1);
});

test("the same words written anew are not taken for those that were sent", async () => {
  const page = await guestInTheRoom("/objects/send", [200, row(3, "hi", { from_current_session: true })]);
  const write = (words) => { page.node("text").value = words; page.node("text").listeners.input(); };
  page.hold(true);
  write("hi");
  const under = page.submit("write");
  await settled();
  write("");
  write("hi");
  page.held[0]();
  await under;
  assert.equal(page.node("text").value, "hi");
  assert.equal(page.stored.get("elastos.chat.guest-text"), "hi");
});

test("Leave stops a file, a sound and a save for good, and is asked for once", async () => {
  // `heard`: Home says that they left. Otherwise they are still there, and what was stopped stays so.
  for (const heard of [true, false]) {
    for (const until of ["/start", "read", "/chunk"]) {
      const file = (seq, mime_type) => row(seq, null, { kind: "attachment",
        attachment: { attachment_id: `f${seq}`, file_name: "x", mime_type, size_bytes: 5 } });
      const held = {};
      const once = (name, answer) => (name in held ? answer : new Promise((given) => { held[name] = () => given(answer); }));
      const page = visit((path) => {
        if (path.endsWith("/leave")) return once("leave", heard ? [200, "{}"] : [0, ""]);
        if (path.endsWith("/poll")) return poll([file(1, "text/plain"), file(2, "audio/mpeg")]);
        if (path.endsWith("/start")) return until === "/start" ? once(until, [200, { upload_id: "u1" }]) : [200, { upload_id: "u1" }];
        if (path.endsWith("/chunk")) return once("/chunk", [200, "{}"]);
        if (path.endsWith("/finish")) return [200, row(9, "sent")];
        return once(path.at(-1), [200, "bytes"]);
      });
      await page.opened;
      const buttons = page.node("messages").children.map((item) => item.children[1].children.filter((it) => it.tag === "button"));
      const under = [buttons[0][0].listeners.click(), buttons[1][0].listeners.click()];
      let reads = 0;
      const read = () => {
        reads += 1;
        return until === "read" ? once("read", new ArrayBuffer(3)) : new ArrayBuffer(3);
      };
      page.node("file").files = [{ name: "a.txt", type: "text/plain", size: 3, slice: () => ({ arrayBuffer: async () => read() }) }];
      under.push(page.node("file").listeners.change());
      await settled();
      const before = reads;
      const leaves = page.node("leave").click();
      page.node("leave").click();
      const asked = page.calls.length;
      assert.equal(page.calls.filter((call) => call.path.endsWith("/leave")).length, 1);
      const rest = async () => {
        for (const name of ["1", "2", until]) held[name]();
        await settled();
      };
      const what = `${until}, ${heard}`;
      if (heard) await rest();
      assert.equal(page.step(), "room", "Home has not said yet that they left");
      held.leave();
      await leaves;
      if (!heard) await rest();
      await settled();
      assert.equal(page.calls.length, asked, `${what}: the file goes on`);
      assert.equal(reads, before, `${what}: the file is read`);
      assert.deepEqual([page.saved, page.made], [[], []], what);
      assert.equal(buttons[1][0].replaced, undefined, `${what}: it plays`);
      assert.equal(page.step(), heard ? "ask" : "room", what);
      assert.equal(page.node("state").textContent, heard ? WORDS.left : WORDS.fileNotSent, what);
      assert.equal(page.node("attach").disabled, false, what);
      await Promise.all(under);
    }
  }
});

test("the page opens in a browser that lets it keep nothing", async () => {
  const nodes = new Map([...markup.matchAll(/ id="([^"]+)"/g)].map(([, id]) => [id, new Node(id)]));
  nodes.get("page").dataset.step = "opening";
  const browser = {
    document: { getElementById: (id) => nodes.get(id), createElement: (tag) => new Node(tag) },
    get sessionStorage() { throw new Error("denied"); },
    setTimeout() {},
    async fetch() {
      assert.equal(this, browser);
      return { ok: false, status: 403, text: async () => "" };
    },
  };
  await open(browser);
  assert.equal(nodes.get("page").dataset.step, "ask");
});

test("the page keeps its words and its session in the browser, and starts by itself", async () => {
  const nodes = new Map([...markup.matchAll(/ id="([^"]+)"/g)].map(([, id]) => [id, new Node(id)]));
  nodes.get("page").dataset.step = "opening";
  const stored = new Map([["elastos.chat.guest-text", "half a thought"]]);
  let whose;
  const browser = {
    document: { getElementById: (id) => nodes.get(id), createElement: (tag) => new Node(tag) },
    sessionStorage: { getItem: (key) => stored.get(key) ?? null, setItem: (key, value) => stored.set(key, value),
      removeItem: (key) => stored.delete(key) },
    setTimeout() {},
    fetch() {
      whose = this;
      return Promise.resolve({ ok: true, status: 200, headers: { get: () => "s1" }, json: async () => poll([])[1] });
    },
  };
  await open(browser);
  assert.equal(whose, browser, "a browser refuses fetch without its window");
  assert.equal(nodes.get("text").value, "half a thought");
  assert.equal(stored.get("elastos.chat.guest-session"), "s1");

  // The page's own start, as the browser loads it.
  for (const [name, value] of Object.entries(browser)) {
    Object.defineProperty(globalThis, name, { value, configurable: true, writable: true });
  }
  try {
    whose = null;
    await import("../capsules/chat-room/app/guest/guest.js?again");
    await settled();
    assert.equal(whose, globalThis);
  } finally {
    for (const name of ["document", "sessionStorage"]) delete globalThis[name];
    Object.assign(globalThis, real);
  }
});

test("only Home's yes to Leave says that they left", async () => {
  // While Leave waits, a refusal of something else waits with it.
  for (const [answer, words] of [[[200, "{}"], WORDS.left], [[401, "no"], WORDS.over], [[403, "no"], WORDS.over], [[0, ""], WORDS.over]]) {
    for (const what of ["/poll", "/objects/send", "/upload/start"]) {
      const page = await guestInTheRoom("/session/leave", answer);
      page.hold(true);
      const leaves = page.node("leave").click();
      page.refuse(true);
      page.node("text").value = "bye";
      page.node("file").files = [{ name: "a.txt", type: "text/plain", size: 3 }];
      if (what === "/poll") await page.later();
      else await (what === "/upload/start" ? page.node("file").listeners.change() : page.submit("write"));
      assert.ok(page.calls.at(-1).path.endsWith(what));
      assert.equal(page.step(), "room", what);
      assert.equal(page.timers.length, 1, "it still asks for news");
      page.held[0]();
      await leaves;
      if (answer[0] === 0) await page.later();
      assert.equal(page.step(), "ask");
      assert.equal(page.node("state").textContent, words, `${what} ${answer[0]}`);
      assert.equal(page.node("text").value, "bye");
    }
  }
});

test("who is removed while they write or send a file reads it at once, and the file stops", async () => {
  for (const status of [401, 403]) {
    for (const what of ["/objects/send", "/upload/start", "read"]) {
      let removed = false;
      const page = visit((path) => {
        if (removed) return [status, "no session"];
        return path.endsWith("/start") ? [200, { upload_id: "u1" }] : poll([row(1, "first")]);
      });
      await page.opened;
      let read;
      const slow = { arrayBuffer: () => new Promise((given) => { read = () => given(new ArrayBuffer(3)); }) };
      page.node("text").value = "hello";
      page.node("file").files = [{ name: "a.txt", type: "text/plain", size: 3, slice: () => slow }];
      let under;
      if (what === "read") under = page.node("file").listeners.change();
      await settled();
      removed = true;
      if (what === "/objects/send") await page.submit("write");
      if (what === "/upload/start") await page.node("file").listeners.change();
      if (what === "read") {
        await page.later();
        const asked = page.calls.length;
        read();
        await under;
        assert.equal(page.calls.length, asked, "the file goes on");
      }
      assert.equal(page.step(), "ask", what);
      assert.equal(page.node("state").textContent, WORDS.over, what);
      assert.equal(page.node("text").value, "hello");
    }
  }
});

test("what comes late from their leaving changes nothing for who is back", async () => {
  for (const late of [[200, "{}"], [401, "no"], [0, ""]]) {
    const held = [];
    let named = "s1";
    const page = visit((path) => {
      if (path.endsWith("/leave")) return new Promise((given) => held.push(() => given(late)));
      if (path.endsWith("/session/request")) return [200, { request_id: "r2", status: "pending" }];
      if (path.endsWith("/request/r2")) return [200, { status: "approved" }, named = "s2"];
      return [...poll([row(1, "first")]), named];
    });
    await page.opened;
    const leaves = page.node("leave").click();
    page.node("start-over").click();
    page.node("name").value = "Bea";
    await page.submit("ask");
    await settled();
    const said = page.node("state").textContent;
    held[0]();
    await leaves;
    assert.equal(page.step(), "room");
    assert.equal(page.node("state").textContent, said);
    assert.equal(page.stored.get("elastos.chat.guest-session"), "s2");
    page.node("leave").click();
    assert.equal(page.calls.at(-1).path, "/api/apps/chat-room/session/leave", "they can leave again");
  }
});

test("Ask to join asks once, and its late answer counts only for whoever still waits", async () => {
  for (const late of [[200, { request_id: "r1", status: "pending" }], [429, "wait"], [0, ""]]) {
    const held = [];
    const page = visit((path) => {
      if (path.endsWith("/session/request")) return new Promise((given) => held.push(() => given(late)));
      return refusedAtTheDoor;
    });
    await page.opened;
    page.node("name").value = "Ann";
    const first = page.submit("ask");
    page.submit("ask");
    await settled();
    assert.equal(held.length, 1, "a double click asks twice");
    page.node("start-over").click();
    held[0]();
    await first;
    assert.equal(page.step(), "ask");
    assert.equal(page.node("state").textContent, "", JSON.stringify(late));
    page.submit("ask");
    assert.equal(held.length, 2, "they can ask again");
    page.node("start-over").click();
    page.submit("ask");
    held[1]();
    await settled();
    page.submit("ask");
    assert.equal(held.length, 3, "the third one is under way");
  }
});

test("a browser that keeps nothing hears the answer too", async () => {
  const page = visit((path) => {
    if (path.endsWith("/session/request")) return [200, { request_id: "r1", status: "pending" }];
    if (path.endsWith("/request/r1")) return [200, { status: "denied" }];
    return refusedAtTheDoor;
  }, null);
  await page.opened;
  page.node("name").value = "Ann";
  await page.submit("ask");
  await settled();
  assert.equal(page.node("state").textContent, WORDS.denied);
});

test("without a word from Home nobody is told that they left", async () => {
  for (const [no, words] of [[[0, ""], WORDS.silent], [[500, "?"], WORDS.silent], [[423, "{}"], WORDS.locked]]) {
    let answer = no;
    const page = visit((path) => (path.endsWith("/leave") ? answer : poll([row(1, "first")])));
    await page.opened;
    page.node("text").value = "";
    await page.node("leave").click();
    assert.equal(page.step(), "room");
    assert.equal(page.node("state").textContent, words);
    assert.equal(page.node("leave").hidden, false);
    // Home answers again, so these words are over, and Leave can be pressed again.
    await page.later();
    assert.equal(page.node("state").textContent, "", "Home is there again");
    answer = [200, "{}"];
    await page.node("leave").click();
    assert.equal(page.node("state").textContent, WORDS.left);
  }
});

test("words about a message stay when Leave was not heard", async () => {
  const page = visit((path) => (path.endsWith("/poll") ? poll([]) : [0, ""]));
  await page.opened;
  page.node("text").value = "hello";
  await page.submit("write");
  assert.equal(page.node("state").textContent, WORDS.notSure);
  await page.node("leave").click();
  assert.equal(page.node("state").textContent, WORDS.silent);
  await page.later();
  assert.equal(page.node("state").textContent, WORDS.notSure);
});

test("a yes that nobody wants is given back until Home says something, and for twelve hours at most", async () => {
  for (const [answer, asked] of [[[409, "no"], 1], [[400, "no"], 1], [[0, ""], 1440], [[500, ""], 1440], [[429, "wait"], 1440], [[423, "{}"], 1440]]) {
    let yes;
    const page = visit((path) => {
      if (path.endsWith("/leave")) return answer;
      if (path.endsWith("/session/request")) return [200, { request_id: "r1", status: "pending" }];
      if (path.endsWith("/request/r1")) return new Promise((given) => { yes = () => given([200, { status: "approved" }, "s1"]); });
      return refusedAtTheDoor;
    });
    await page.opened;
    page.node("name").value = "Ann";
    await page.submit("ask");
    await settled();
    page.node("start-over").click();
    yes();
    await settled();
    for (let tries = 0; page.timers.length && tries < 2000; tries++) {
      page.later();
      await settled();
    }
    assert.equal(page.calls.filter((call) => call.path.endsWith("/leave")).length, asked, `${answer[0]}`);
  }
});

test("a sound or a save that Leave stopped says nothing about itself", async () => {
  const sound = row(1, null, { kind: "attachment", attachment: { attachment_id: "f1", file_name: "x", mime_type: "audio/mpeg", size_bytes: 5 } });
  for (const at of [0, 1]) {
    let no;
    const page = visit((path) => {
      if (path.endsWith("/leave")) return [0, ""];
      return path.endsWith("/poll") ? poll([sound]) : new Promise((given) => { no = () => given([404, "gone"]); });
    });
    await page.opened;
    const under = page.node("messages").children[0].children[1].children.filter((it) => it.tag === "button")[at].listeners.click();
    await settled();
    await page.node("leave").click();
    no();
    await under;
    assert.equal(page.node("state").textContent, WORDS.silent);
  }
});

test("nothing that answers the question before counts for somebody who starts over", async () => {
  for (const late of [[200, { status: "approved" }, "s1"], [200, { status: "approved" }, "s1", 401], [200, { status: "denied" }], [404, ""], [423, "{}"], [0, ""]]) {
    let answer;
    let leaves = [0, ""];
    const page = visit((path) => {
      if (path.endsWith("/leave")) return leaves;
      if (path.endsWith("/session/request")) return [200, { request_id: "r1", status: "pending" }];
      if (path.endsWith("/request/r1")) return new Promise((given) => { answer = () => given(late); });
      return refusedAtTheDoor;
    });
    await page.opened;
    page.node("name").value = "Ann";
    await page.submit("ask");
    await settled();
    page.node("start-over").click();
    answer();
    await settled();
    assert.equal(page.step(), "ask");
    assert.equal(page.node("state").textContent, "", JSON.stringify(late));
    // The yes let this browser in, and nobody wants that any more.
    const gives = () => page.calls.filter((call) => call.path.endsWith("/session/leave"));
    if (late[1].status !== "approved") {
      assert.deepEqual(gives(), [], JSON.stringify(late));
      continue;
    }
    // Home did not hear it: once more, for that session and no other, until Home says something.
    leaves = [423, "{}"];
    const pauses = [];
    for (let tries = 0; tries < 9; tries++) {
      pauses.push(page.timers[0][1]);
      page.later();
      await settled();
    }
    assert.ok(pauses[1] > pauses[0] && Math.max(...pauses) === 30000, `${pauses}`);
    leaves = [late[3] || 403, "no session"];
    page.later();
    await settled();
    assert.deepEqual(gives().map((call) => call.headers["x-elastos-guest-session"]), Array(11).fill("s1"));
    assert.equal(page.timers.length, 0);
  }
});

test("an opening that stops after one attempt tells the guest how to try again", async () => {
  const page = visit(() => [0, ""]);
  await page.opened;
  assert.equal(page.timers.length, 0);
  assert.match(page.node("state").textContent, /check your connection.*reload the page/i);
});

test("without an answer the page waits longer each time and keeps what is written", async () => {
  let silent = false;
  const page = visit((path) => (silent ? [0, ""] : path.endsWith("/poll") ? poll([row(1, "a")]) : [500, ""]));
  await page.opened;
  silent = true;
  await page.later();
  const first = page.timers[0][1];
  await page.later();
  assert.ok(page.timers[0][1] > first);
  page.node("text").value = "stays";
  await page.submit("write");
  assert.equal(page.node("text").value, "stays");
  assert.equal(page.node("state").textContent, WORDS.notSure);
});

test("a message whose answer was lost goes once more under the same name, and another text under its own", async () => {
  let answer = [0, ""];
  const page = visit((path, options) => (path.endsWith("/poll") ? poll([row(1, "a")])
    : answer || [200, row(2, JSON.parse(options.body).body, { from_current_session: true })]));
  await page.opened;
  const send = async (words) => {
    page.node("text").value = words;
    page.node("text").listeners.input();
    await page.submit("write");
    return JSON.parse(page.calls.filter((call) => call.path.endsWith("/send")).at(-1).body).request_id;
  };
  const first = await send("did it arrive?");
  assert.match(page.node("state").textContent, /send it again without changing it/i);
  await page.later();
  assert.equal(page.node("state").textContent, WORDS.notSure, "a look for news does not wipe it away");
  assert.equal(await send("did it arrive?"), first);
  answer = [500, "x"];
  assert.equal(await send("did it arrive?"), first);
  assert.notEqual(await send("something else"), first);
  answer = null;
  assert.notEqual(await send("did it arrive?"), first, "that try was given up");
  assert.equal(page.node("text").value, "");
  assert.equal(page.node("state").textContent, "");
  answer = [429, "Slow down."];
  await send("again");
  assert.equal(page.node("state").textContent, "Slow down.");
});

test("what is written and not sent is there again after a reload", async () => {
  const answers = (path) => (path.endsWith("/poll") ? poll([]) : [0, ""]);
  const page = visit(answers);
  await page.opened;
  page.node("text").value = "half a thought";
  page.node("text").listeners.input();
  const again = visit(answers, page.stored);
  await again.opened;
  assert.equal(again.node("text").value, "half a thought");
});

test("a message that may have arrived goes under the same name after a reload too", async () => {
  let answer = [0, ""];
  const answers = (path, options) => (path.endsWith("/poll") ? poll([])
    : answer || [200, row(2, JSON.parse(options.body).body, { from_current_session: true })]);
  const sent = (page) => JSON.parse(page.calls.filter((call) => call.path.endsWith("/send")).at(-1).body).request_id;
  const write = async (page, words) => {
    page.node("text").value = words;
    page.node("text").listeners.input();
    await page.submit("write");
    return sent(page);
  };
  const page = visit(answers);
  await page.opened;
  const first = await write(page, "did it arrive?");
  const again = visit(answers, page.stored);
  await again.opened;
  assert.equal(again.node("text").value, "did it arrive?");
  await again.submit("write");
  assert.equal(sent(again), first);
  // Other words end the try, also for the page after this one.
  again.node("text").value = "something else";
  again.node("text").listeners.input();
  const other = visit(answers, again.stored);
  await other.opened;
  assert.notEqual(await write(other, "did it arrive?"), first);
  // One that arrived leaves nothing behind.
  answer = null;
  const last = visit(answers, other.stored);
  await last.opened;
  await last.submit("write");
  assert.deepEqual([...last.stored], []);
});

test("a picture that did not come is asked for again", async () => {
  let there = false;
  const cat = row(1, null, { kind: "attachment",
    attachment: { attachment_id: "f1", file_name: "cat.png", mime_type: "image/png", size_bytes: 5 } });
  const page = visit((path) => (path.endsWith("/poll") ? poll([cat]) : there ? [200, "bytes"] : [0, ""]));
  await page.opened;
  await new Promise((resolve) => setTimeout(resolve));
  const images = () => page.node("messages").children[0].children[1].children.filter((node) => node.tag === "img");
  const asked = () => page.calls.filter((call) => call.path.endsWith("/attachments/f1")).length;
  assert.deepEqual([asked(), images().length], [1, 0]);
  there = true;
  while (asked() === 1) await page.later();
  await new Promise((resolve) => setTimeout(resolve));
  assert.deepEqual([asked(), images().length], [2, 1]);
});

test("a sound and a film play on the page", async () => {
  const file = (seq, mime_type) => row(seq, null, { kind: "attachment",
    attachment: { attachment_id: `f${seq}`, file_name: "x", mime_type, size_bytes: 5 } });
  const page = visit((path) => (path.endsWith("/poll")
    ? poll([file(1, "audio/mpeg"), file(2, "video/mp4"), file(3, "text/html")]) : [200, "bytes"]));
  await page.opened;
  const buttons = page.node("messages").children.map((item) => item.children[1].children.filter((node) => node.tag === "button"));
  assert.deepEqual(buttons.map((all) => all.length), [2, 2, 1], "a page is only ever saved");
  for (const [at, kind] of [[0, "audio"], [1, "video"]]) {
    await buttons[at][0].listeners.click();
    assert.equal(buttons[at][0].replaced.tag, kind);
    assert.equal(buttons[at][0].replaced.src, "blob:x");
  }
});

test("a lost final reply sends the guest to the conversation before sending another copy", async () => {
  const objects = [];
  const page = visit((path) => {
    if (path.endsWith("/poll")) return poll(objects);
    if (path.endsWith("/start")) return [200, { upload_id: "u" }];
    if (path.endsWith("/chunk")) return [200, {}];
    if (path.endsWith("/finish")) {
      objects.push(row(1, null, { from_current_session: true,
        attachment: { attachment_id: "f", file_name: "notes.txt", size_bytes: 1, mime_type: "text/plain" } }));
      return [0, ""];
    }
    return assert.fail(path);
  });
  await page.opened;
  page.node("file").files = [Object.assign(new Blob(["a"]), { name: "notes.txt" })];
  await page.node("file").listeners.change();
  await page.later();
  assert.match(page.node("messages").words, /notes\.txt/);
  assert.match(page.node("state").textContent, /check the conversation before sending it again/i);
});

test("a file goes out in parts, in order", async () => {
  const bytes = new Uint8Array(700_000).map((_, at) => at % 251);
  const page = visit((path) => {
    if (path.endsWith("/poll")) return poll([]);
    if (path.endsWith("/start")) return [200, { upload_id: "u1", chunk_size_bytes: 262144 }];
    if (path.endsWith("/chunk")) return [200, {}];
    if (path.endsWith("/finish")) return [200, row(3, null, { kind: "attachment", attachment: { attachment_id: "f", file_name: "a.txt", mime_type: "text/plain", size_bytes: 700000 } })];
    return assert.fail(path);
  });
  await page.opened;
  const file = { name: "a.txt", type: "text/plain", size: bytes.length, slice: (from, to) => ({ arrayBuffer: async () => bytes.slice(from, to).buffer }) };
  page.node("file").files = [file];
  await page.node("file").listeners.change();
  const parts = page.calls.filter((call) => call.path.endsWith("/chunk"));
  assert.deepEqual(parts.map((call) => call.headers["x-elastos-upload-offset"]), ["0", "262144", "524288"]);
  assert.match(page.node("messages").words, /a\.txt · 700\.0 KB/);
  for (const [size, words] of [[0, WORDS.empty], [8 * 1024 * 1024 + 1, WORDS.large]]) {
    page.node("file").files = [{ ...file, size }];
    await page.node("file").listeners.change();
    assert.equal(page.node("state").textContent, words);
  }
});

test("web addresses are links and nothing else is", () => {
  assert.deepEqual(runs("see https://a.example/x. ok"), [
    { text: "see " }, { text: "https://a.example/x", link: "https://a.example/x" }, { text: ". ok" }]);
  for (const plain of ["javascript:alert(1)", "https://a@b.example/", "elastos://x", "a.example"]) {
    assert.deepEqual(runs(plain), [{ text: plain }], plain);
  }
  assert.deepEqual([4, 1000, 3_565_158].map(sizeWords), ["4 B", "1.0 KB", "3.6 MB"]);
});
