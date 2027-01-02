import assert from "node:assert/strict";
import test from "node:test";
import { ownerBrowserInput } from "./browser-selkies-control-service.mjs";
import { inputSurfaceFixture } from "./lib/browser-input-surface-fixture.mjs";

// Only the wire to the website is a stand-in. Record every input, including
// any second insertion or release. The real page tests cover default actions.
function engine(onInput = () => {}) {
  const calls = [];
  const client = {
    untilPageAsks() { return this; },
    close() { this.closed = true; },
    fileChooserInterceptionInstalled: true,
    async request(method, params) {
      if (method.startsWith("Input.")) {
        calls.push({ method, ...params });
        onInput(params);
      }
    },
  };
  const page = {
    _cdp: client,
    get debugger_url() {
      assert.ok(!client.closed, "a lost reply must not reconnect and replay the press");
      return "fixture";
    },
  };
  return { calls, send: event => ownerBrowserInput({}, page, JSON.parse(JSON.stringify(event))) };
}

function press(panel, key, code, extra = {}) {
  let canceled = false;
  panel.emit("keydown", { key, code, ...extra, preventDefault() { canceled = true; } });
  assert.equal(canceled, true, "the host field must not write the same character");
}

for (const [name, key, code, vk, shiftKey] of [
  ["Space on a button", " ", "Space", 32, false],
  ["a letter heard by the page", "k", "KeyK", 75, false],
  ["one shifted character in a field", "!", "Digit1", 49, true],
  ["AZERTY keeps the physical position and the written letter", "a", "KeyQ", 65, false],
  ["AZERTY comma is not M", ",", "KeyM", 188, false],
  ["AZERTY period keeps its shift", ".", "Comma", 190, true],
  ["German minus is not slash", "-", "Slash", 189, false],
  ["German plus is not a bracket", "+", "BracketRight", 187, false],
  ["AZERTY M keeps its letter number", "m", "Semicolon", 77, false],
  ["a Cyrillic letter keeps its physical position", "ф", "KeyA", 65, false],
]) {
  test(name, async () => {
    const { panel, sent } = inputSurfaceFixture();
    press(panel, key, code, { shiftKey });
    assert.equal(sent.length, 1);
    assert.deepEqual(sent[0], { type: "paste_text", text: key, press: { code, shift: shiftKey, repeat: false } });
    const { calls, send } = engine();
    assert.equal((await send(sent[0])).accepted, true);
    const base = { method: "Input.dispatchKeyEvent", key, code, windowsVirtualKeyCode: vk, modifiers: shiftKey ? 8 : 0 };
    assert.deepEqual(calls, [
      { ...base, type: "keyDown", text: key, autoRepeat: false },
      { ...base, type: "keyUp" },
    ]);
  });
}

test("punctuation and number pad keys carry their own numbers on press and release", async () => {
  const { calls, send } = engine();
  for (const [code, text, number] of [
    ["Semicolon", ";", 186], ["Equal", "=", 187], ["Comma", ",", 188], ["Minus", "-", 189],
    ["Period", ".", 190], ["Slash", "/", 191], ["Backquote", "`", 192], ["BracketLeft", "[", 219],
    ["Backslash", "\\", 220], ["BracketRight", "]", 221], ["Quote", "'", 222],
    ["IntlBackslash", "<", 226], ["IntlRo", "_", 193], ["IntlYen", "¥", 220],
    ["NumpadMultiply", "*", 106], ["NumpadAdd", "+", 107], ["NumpadComma", ",", 108],
    ["NumpadSubtract", "-", 109], ["NumpadDecimal", ".", 110], ["NumpadDivide", "/", 111],
    ["NumpadEqual", "=", 187], ...Array.from("0123456789", n => ["Numpad" + n, n, 96 + Number(n)]),
  ]) {
    await send({ type: "paste_text", text, press: { code, shift: false, repeat: false } });
    assert.deepEqual(calls.splice(0).map(c => [c.type, c.code, c.windowsVirtualKeyCode, c.isKeypad]),
      ["keyDown", "keyUp"].map(type => [type, code, number, code.startsWith("Numpad") || undefined]), code);
  }
});

test("held Space activates a button once and keeps every space for a field", async () => {
  const { panel, sent } = inputSurfaceFixture();
  for (const repeat of [false, true, true]) press(panel, " ", "Space", { repeat });
  const { calls, send } = engine();
  for (const event of sent) await send(event);
  assert.deepEqual(calls.map(c => [c.type ?? c.method, c.text]), [
    ["keyDown", " "], ["keyUp", undefined], ["Input.insertText", " "], ["Input.insertText", " "],
  ]);
});

test("a held key uses one request per host repeat and releases each press", async () => {
  const { panel, sent } = inputSurfaceFixture();
  for (const repeat of [false, true, true]) press(panel, "x", "KeyX", { repeat });
  assert.equal(sent.length, 3);
  const { calls, send } = engine();
  for (const event of sent) await send(event);
  assert.deepEqual(calls.map(c => c.type), ["keyDown", "keyUp", "keyDown", "keyUp", "keyDown", "keyUp"]);
  assert.deepEqual(calls.filter(c => c.text).map(c => [c.text, c.autoRepeat]), [["x", false], ["x", true], ["x", true]]);
});

test("the engine sends one character with the press, even when the host is tested separately", async () => {
  const { calls, send } = engine();
  await send({ type: "paste_text", text: " ", press: { code: "Space", shift: false, repeat: false } });
  assert.deepEqual(calls.map(c => [c.type, c.text]), [["keyDown", " "], ["keyUp", undefined]]);
});

test("a lost down reply still sends the release without replaying the press", async () => {
  const { calls, send } = engine(({ type }) => { if (type === "keyDown") throw new Error("WebSocket closed"); });
  await assert.rejects(send({ type: "paste_text", text: "a", press: { code: "KeyA", shift: false, repeat: false } }), /WebSocket closed/);
  assert.deepEqual(calls.map(c => c.type), ["keyDown", "keyUp"]);
});

test("old clients, composed text, emoji and full-size paste still use one insertion", async () => {
  const { calls, send } = engine();
  for (const text of [" ", "a", "日", "中文", "é", "😀", "x".repeat(65536)]) {
    await send({ type: "paste_text", text });
    assert.deepEqual(calls.splice(0), [{ method: "Input.insertText", text }]);
  }
  await assert.rejects(send({ type: "paste_text", text: "x".repeat(65537) }), /too large/);
  await assert.rejects(send({ type: "paste_text", text: "" }), /non-empty/);
  assert.deepEqual(calls, []);
});

test("only a printable character and physical typing code can describe a press", async () => {
  const { calls, send } = engine();
  const press = { code: "KeyA", shift: false, repeat: false };
  for (const [text, more] of [["ab"], ["\n"], ["😀"], ["a", { code: "F6" }], ["a", { code: "a".repeat(100) }],
    ["\u200b"], ["\u2028"], ["\u2029"], ["©"], ["a", { code: "constructor" }], ["a", { code: ["KeyA"] }],
    ["a", { shift: "false" }], ["a", { repeat: 1 }]]) {
    await send({ type: "paste_text", text, press: { ...press, ...more } });
    assert.deepEqual(calls.splice(0), [{ method: "Input.insertText", text }]);
  }
});

for (const [event, kind] of [[{ type: "key", key: "Enter" }, "keyDown"], [{ type: "click", x: 5, y: 5 }, "mousePressed"]]) {
  test(`${event.key || event.type}: a lost reply never sends the press a second time`, async () => {
    const { calls, send } = engine(({ type }) => { if (type === kind) throw new Error("WebSocket closed"); });
    await assert.rejects(send(event), /WebSocket closed/);
    assert.equal(calls.filter(call => call.type === kind).length, 1);
  });
}
