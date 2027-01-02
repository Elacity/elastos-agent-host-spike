// Run the shipped script with in-memory controls. No browser or HTTP server.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { runInNewContext } from "node:vm";

const page = new URL("../../elastos/crates/elastos-home-icon/page/", import.meta.url);
const source = readFileSync(new URL("page.js", page), "utf8");
const html = readFileSync(new URL("index.html", page), "utf8");

function tab() {
  const posts = [], opened = [], acknowledgements = [];
  const location = { hash: "", replace: (url) => opened.push(url) };
  const history = { replaceState() { location.hash = ""; } };
  const control = () => ({
    value: "", hidden: true, dataset: {}, classList: { toggle() {} },
    firstElementChild: { style: {} }, replaceChildren() {}, removeAttribute() {},
    focus() {}, addEventListener(name, fn) { this[name] = fn; },
  });
  const elements = Object.fromEntries(Array.from(html.matchAll(/id="([^"]+)"/g), ([, id]) => [id, control()]));
  const buttons = Array.from(html.matchAll(/data-do="([^"]+)" data-in="([^"]+)"/g),
    ([, action, phases]) => ({ ...control(), dataset: { do: action, in: phases } }));
  const button = (action) => buttons.find((item) => item.dataset.do === action);
  const choice = { value: "keep" };
  elements.remove.reset = () => { choice.value = "keep"; elements.typed.value = ""; };
  const document = {
    getElementById: (id) => elements[id],
    querySelector: () => choice,
    querySelectorAll: () => buttons,
  };
  const fetch = (path, options) => {
    if (!options) return new Promise(() => {});
    if (path === "opened") acknowledgements.push([JSON.parse(options.body), options.keepalive]);
    else posts.push(JSON.parse(options.body));
    return Promise.resolve({ ok: true });
  };
  const window = control();
  const show = runInNewContext(source + "\nnext => { seen += 1; show(next); }", { document, location, history, window, fetch });
  const display = (phase, more = {}) => show({ phase, home: "/home/", left: [], ...more });
  return { elements, display, button, choice, location, window, posts, opened, acknowledgements };
}

test("Keep Home cancels the choice and the typed confirmation", () => {
  const { elements, display, choice, location, window } = tab();
  const ask = () => { location.hash = "#remove"; window.hashchange(); };
  display("running");
  ask();
  choice.value = "all";
  elements.typed.value = "delete everything";
  elements.remove.input();
  display("running");
  assert.equal(elements.yes.disabled, false);
  assert.equal(choice.value, "all");
  elements.keep.click();
  ask();
  assert.equal(choice.value, "keep");
  assert.equal(elements.typed.value, "");
  choice.value = "all";
  elements.remove.input();
  assert.equal(elements.yes.disabled, true);
});

test("a page that stays at starting offers Stop Home", () => {
  const { button, display, posts } = tab();
  for (let i = 0; i < 5; i++) display("starting");
  const stop = button("stop");
  assert.equal(stop.hidden, false);
  assert.equal(stop.disabled, false);
  stop.click();
  assert.deepEqual(posts, [{ do: "stop" }]);
});

test("a fresh page retries with the requested startup setting", () => {
  for (const start_with of [false, true]) {
    const { display, elements, posts } = tab();
    display("trouble", { again: "install", install_start: start_with, start_with: !start_with });
    elements.again.click();
    assert.deepEqual(posts, [{ do: "install", start_with }]);
  }
});

test("only the page that requested installation moves to Home", () => {
  const first = tab(), second = tab();
  first.display("new");
  second.display("new");
  first.button("install").click();
  for (const current of [second, first]) {
    current.display("installing");
    current.display("starting");
    current.display("running");
    if (current === second) assert.deepEqual(second.acknowledgements, []);
  }
  assert.deepEqual(first.acknowledgements, [[4, true]]);
  assert.deepEqual(first.opened, ["/home/"]);
  assert.deepEqual(second.opened, []);
});

test("a paused removal offers Open Home and Stop Home beside Try again", () => {
  const { button, display, elements, posts } = tab();
  display("trouble", { again: "remove", removal_paused: true });
  assert.equal(elements.again.hidden, false);
  assert.equal(button("open").hidden, false);
  assert.equal(button("stop").hidden, false);
  button("stop").click();
  assert.deepEqual(posts, [{ do: "stop" }]);
  display("trouble", { again: "remove" });
  assert.equal(button("open").hidden, true);
  assert.equal(button("stop").hidden, true);
});
