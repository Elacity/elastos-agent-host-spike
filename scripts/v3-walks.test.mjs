// Run just the named walk functions with stand-in screens. The entry points and imports never run.
import assert from "node:assert/strict";
import { createHash, randomUUID } from "node:crypto";
import { readFileSync } from "node:fs";
import test from "node:test";
import { runInNewContext } from "node:vm";

function walk(file, name, context) {
  const source = readFileSync(new URL(file, import.meta.url), "utf8");
  const body = source.match(new RegExp(`^async function ${name}\\([^]*?^}`, "m"));
  assert(body, name);
  return runInNewContext(`(${body[0]})`, { assert, wait: { timeout: 120_000 }, ...context });
}

const assistant = "./sealed-assistant-installed-home-browser.mjs";
const visible = { first() { return this; }, waitFor() {}, click() {}, count: () => 1 };

test("a long interrupted answer still fails after reopening Assistant", async () => {
  const log = { hover() {}, getByText: () => visible, getByRole: () => ({
    last: () => ({ innerText: () => "A story about a lighthouse that is already over forty letters long." }),
  }) };
  let interrupted = false;
  const window = { locator(selector) {
    assert.equal(selector, '[data-id="turn"]');
    return { count: () => Number(interrupted) };
  } };
  const reopen = walk(assistant, "goesOnWhenClosed", {
    assistant: () => window, newChat() {}, send() {}, button: () => visible, pressIcon() {},
    screensOf: () => visible, row: () => visible, messages: () => log, idle() {}, page: { mouse: { wheel() {} } },
  });
  const shell = { locator: () => visible };
  await reopen(shell);
  interrupted = true;
  await assert.rejects(reopen(shell), /answer was cut off/);
});

test("each Enter needs its own reply before checking the question", async () => {
  async function run(loses) {
    let note = false, value = "", pending = false, size;
    const window = { getByText(text) {
      assert.match(text, /Your question is still here/);
      return { ...visible, waitFor({ state }) {
        if (state === "hidden") note = false;
        else if (!note && pending) {
          note = true;
          pending = false;
          if (size === loses) value = "";
        }
      } };
    } };
    const check = walk(assistant, "anEmptyHome", {
      DESK: "desktop", PHONE: "phone", page: {}, modelsHere: false, firstModel() {},
      resizeInstalledHome(_, next) { size = next; }, assistant: () => window, says() {}, button: () => visible,
      send(_, words) { value = words; pending = true; },
      question: () => ({ inputValue: () => value, fill(words) { value = words; } }),
      noTechnicalWords() {}, shot() {},
    });
    await check({});
  }
  await run();
  for (const size of ["desktop", "phone"]) await assert.rejects(run(size), /words stay in the field/, size);
});

test("a refusal on the previous picture cannot hide a displayed oversized picture", async () => {
  async function run(fault) {
    let file, words = "", picture = false;
    const box = () => ({ x: 0, y: 0, width: 10, height: 10 });
    const control = { ...visible, boundingBox: box, scrollIntoViewIfNeeded() {}, isDisabled: () => true };
    const dialog = {
      ...control, or() { return this; }, getByText: () => control,
      getByRole: (role, { name }) => ({ ...control, click() { if (role === "option") file = name; } }),
    };
    const place = { ...control, count: () => Number(picture), async evaluate(read, args) {
      if (args) return true;
      return read({ decode: async () => {}, naturalWidth: file === "wide.png" ? 1600 : 24, naturalHeight: 600,
        getBoundingClientRect: () => ({ width: 16, height: 6 }) });
    } };
    const page = { getByRole: () => dialog, keyboard: { press() {} }, waitForResponse: async () => {} };
    const screen = {
      getByRole: role => role === "img" ? place : control, locator: () => ({ count: () => 0 }), evaluate: () => 0,
      getByText: text => ({ waitFor() {
        // The dialog can close before the app redraws. Identical words resolve on the old screen.
        if (typeof text !== "string" && text.test(words)) return;
        words = typeof text === "string" ? text : "Home refused: more than 12288 bytes";
        picture = file === fault || words === "The file is a picture.";
      } }),
    };
    const share = walk("./app-files-browser.mjs", "shareFiles", {
      smallScreen: () => screen, desktopOf() {}, app: "files-demo", title: "Files Demo",
      files: "", join: (_, name) => name, readFileSync: () => Buffer.alloc(0), gives: walk("./app-files-browser.mjs", "gives", { URL }),
    });
    await share({ page, name: "Owner" }, { width: 390, height: 844 });
  }
  await run();
  for (const file of ["over.png", "large.png"]) await assert.rejects(run(file), new RegExp(file + " is over the limit"));
});

const late = () => Promise.reject(Object.assign(new Error("30 s"), { name: "TimeoutError" }));
const asking = (tab, whole) => {
  const frame = {
    getByRole: (role) => ({ waitFor: role === "tab" ? tab : whole }),
    locator: () => ({ evaluateAll: () => [] }),
  };
  const run = walk("./browser-large-screen-browser.mjs", "givesAFile", {
    ASKING: [{ address: "one.test/up", title: "One" }, { address: "two.test/up", title: "Two" }], asksForFile() {},
  });
  return run({ keyboard: { press() {} } }, frame, { fill() {} });
};

test("only websites that never came are called silent", async () => {
  await assert.rejects(asking(late, late), /NO WEBSITE OPENED: one\.test\/up two\.test\/up/);
  await assert.rejects(asking(() => Promise.resolve(), late), (error) =>
    /gave its title, and Browser never showed it whole: one\.test\/up two\.test\/up/.test(error.message) && !/NO WEBSITE/.test(error.message));
  const two = () => Promise.reject(new Error("strict mode violation: 2 elements"));
  await assert.rejects(asking(two, late), /strict mode violation/);
  await assert.rejects(asking(() => Promise.resolve(), two), /strict mode violation/);
});

test("Home's window for a file has its five seconds from Home's answer on", async () => {
  let answer, close, over = false;
  const asked = [];
  const response = { url: () => "http://home.test/api/apps/home/frame/picker", request: () => ({ method: () => "POST" }) };
  const page = { waitForResponse: (fits) => new Promise((done) => { answer = () => fits(response) && done(response); }) };
  const gives = walk("./app-files-browser.mjs", "gives", { URL });
  const seen = (what) => ({ state, timeout }) => { asked.push(`${what} ${state} ${timeout}`); };
  const given = gives(page, { click: () => { asked.push("press"); } }, { waitFor: seen("words") },
    { waitFor: (how) => { seen("window")(how); return new Promise((done) => { close = done; }); } }).then(() => { over = true; });
  const soon = () => new Promise((go) => setTimeout(go, 20));
  await soon();
  assert.deepEqual(asked, ["press", "words visible 120000"], "the words have their time from the press on, and the window waits for the answer");
  answer();
  await soon();
  assert.deepEqual(asked.slice(2), ["window hidden 5000"]);
  assert.equal(over, false, "the window is still there");
  close();
  await given;
});

test("the contact of the update goes on after a bad answer, and its answer arrives once", async () => {
  const sent = [];
  let lost = 1;
  const ask = async (path, _token, body) => {
    if (path === "inbox/summary") return {};
    if (path.endsWith("/conversations")) return { conversations: [{ conversation_id: "c" }] };
    if (path.endsWith("/messages")) return { messages: [{ message_id: "m", direction: "incoming", text: "Question 7" }] };
    sent.push(body);
    if (lost-- > 0) throw new Error("the contact's Home answered 500");
    return {};
  };
  const answers = walk("./update-hop-contact.mjs", "answersWhatCame", { requests: () => [], randomUUID, createHash, Buffer, console });
  const given = { ask, received() {}, inbox: "i", chat: "c", done: { accepted: new Set(), answered: new Set(), named: new Map() } };
  await assert.rejects(answers(given), /answered 500/);
  await answers(given);
  await answers(given);
  assert.equal(sent.length, 2, "it goes again, and then no more");
  assert.match(sent[0].request_id, /^contact:.{36}$/);
  assert.equal(sent[0].request_id, sent[1].request_id);
  assert.equal(sent[1].text, "Answer 7");
  assert.match(readFileSync(new URL("./update-hop-contact.mjs", import.meta.url), "utf8"), /answersWhatCame\(\{[^}]*\}\)\.catch\(/);
});
