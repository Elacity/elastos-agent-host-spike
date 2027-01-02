import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";

const source = readFileSync(new URL("../elastos/crates/elastos-home-icon/page/page.js", import.meta.url), "utf8");
const home = "http://localhost:8090/home/";

function page(answer = () => ({ ok: true }), what = "keep") {
  const opened = [], presses = [], acknowledgements = [], elements = {};
  const location = { hash: "", replace: url => opened.push(url) };
  const window = { addEventListener(name, handler) { this[name] = handler; } };
  const document = {
    getElementById(id) {
      return elements[id] ??= {
        value: "", focus() {}, reset() { document.getElementById("typed").value = ""; },
        addEventListener(name, handler) { this[name] = handler; },
        classList: { toggle() {} }, firstElementChild: { style: {} },
        removeAttribute() {}, replaceChildren() {},
      };
    },
    querySelectorAll: () => [],
    querySelector: () => ({ value: what }),
  };
  const { show, send } = vm.runInNewContext(source + "\n({ show, send })", {
    document, window, location,
    history: { replaceState() { location.hash = ""; } },
    async fetch(path, options) {
      if (path === "opened") {
        acknowledgements.push({ method: options.method, keepalive: options.keepalive, navigated: opened.length > 0 });
        return { ok: true };
      }
      if (path === "do") {
        presses.push(JSON.parse(options.body).do);
        return answer();
      }
      return new Promise(() => {}); // The test supplies each report below.
    },
  });
  return { opened, presses, acknowledgements, elements, send, retry: () => elements.again.click(),
    navigate(hash) { location.hash = hash; window.hashchange(); },
    report: (phase, fields) => show({ phase, left: [], home, ...fields }) };
}

test("a failed removal offers a retry on the form and clears it on Keep Home or Back", async () => {
  const html = readFileSync(new URL("../elastos/crates/elastos-home-icon/page/index.html", import.meta.url), "utf8");
  const form = html.match(/<form id="remove"[^>]*>(.*?)<\/form>/s)[1];
  assert.match(form, /<p id="remove-status" role="status">/);
  for (const what of ["keep", "all"]) {
    const fail = what === "keep" ? () => ({ ok: false }) : () => Promise.reject(new TypeError());
    const { report, navigate, elements, presses } = page(fail, what);
    report("running", { text: "Home is running." });
    navigate("#remove");
    if (what === "all") {
      assert.equal(elements.yes.disabled, true);
      elements.typed.value = "delete everything";
      elements.remove.input();
    }
    elements.remove.submit({ preventDefault() {} });
    await new Promise(setImmediate);
    assert.deepEqual(presses, ["remove"]);
    assert.equal(elements.remove.hidden, false);
    assert.equal(elements.now.hidden, true);
    assert.equal(elements.yes.disabled, false);
    assert.equal(elements["remove-status"].textContent, "Home could not confirm your request. Please try again.");
    assert.equal(elements.text.textContent, "Home is running.");
    if (what === "keep") elements.keep.click();
    else navigate("");
    assert.equal(elements.now.hidden, false);
    assert.equal(elements.text.textContent, "Home is running.");
    navigate("#remove");
    assert.equal(elements["remove-status"].textContent, "");
  }
});

test("a late answer to another button leaves the removal question open", async () => {
  const { report, navigate, send, elements } = page();
  report("running");
  const sent = send({ do: "start-with", on: true });
  navigate("#remove");
  await sent;
  assert.equal(elements.remove.hidden, false);
  assert.equal(elements.now.hidden, true);
  assert.equal(elements.yes.disabled, false);
});

test("a late failure after leaving Remove stays off the main view", async () => {
  const { report, navigate, send, elements } = page(() => ({ ok: false }));
  report("stopped", { text: "Home is stopped." });
  navigate("#remove");
  const sent = send({ do: "remove" });
  navigate("");
  await sent;
  assert.equal(elements.text.textContent, "Home is stopped.");
});

test("a failed Install press gives a visible next step until the report changes", async () => {
  for (const fail of [() => ({ ok: false }), () => Promise.reject(new TypeError())]) {
    const { report, send, elements, opened } = page(fail);
    const before = { text: "Install Home on this computer." };
    report("new", before);
    elements.with.checked = false;
    await send({ do: "install", start_with: false });
    for (let count = 0; count < 2; count++) {
      assert.match(elements.text.textContent, /try again/i);
      assert.equal(elements.with.checked, false);
      report("new", before);
    }
    report("installing", { text: "Getting Home." });
    assert.equal(elements.text.textContent, "Getting Home.");
    report("running");
    assert.deepEqual(opened, [home]);
  }
});

test("Open Home after a startup warning leaves opening to the icon", async () => {
  const { report, send, opened, presses, acknowledgements } = page();
  report("new");
  await send({ do: "install", start_with: true });
  report("installing");
  report("running", { start_failed: true });
  assert.deepEqual(acknowledgements, []);
  await send({ do: "open" });
  report("running", { start_failed: false });
  assert.deepEqual(presses, ["install", "open"]);
  assert.deepEqual(opened, [], "the page must not also open Home");
  assert.deepEqual(acknowledgements, [{ method: "POST", keepalive: true, navigated: false }]);
});

test("a lost reply keeps the original reason and a later report clears the retry advice", async () => {
  const { report, send, elements } = page(() => ({ ok: false }));
  report("trouble", { text: "Make room on this computer." });
  await send({ do: "install", start_with: true });
  assert.match(elements.text.textContent, /Make room on this computer\..*try again/i);
  report("trouble", { text: "Get Home from its website." });
  assert.equal(elements.text.textContent, "Get Home from its website.");
});

test("the startup switch cannot change while its choice is on the way", async () => {
  const { report, send, elements } = page();
  report("new");
  const sent = send({ do: "install", start_with: true });
  assert.equal(elements.with.disabled, true);
  await sent;
  assert.equal(elements.with.disabled, false);
});

test("the last report before handover opens Home after a failed first start", async () => {
  const { report, send, retry, opened, presses, acknowledgements } = page();
  report("new");
  await send({ do: "install", start_with: true });
  report("installing");
  report("starting");
  report("trouble", { again: "start" });
  retry();
  assert.deepEqual(presses, ["install", "start"]);
  report("starting");
  report("running", { start_failed: true });
  assert.deepEqual(opened, []);
  assert.deepEqual(acknowledgements, []);
  report("running", { start_failed: false });
  assert.deepEqual(acknowledgements, [{ method: "POST", keepalive: true, navigated: false }]);
  assert.deepEqual(opened, [home]);
});

test("retrying just the icon opens Home even without another setup report", () => {
  const { report, retry, opened, presses } = page();
  report("installing");
  report("trouble", { again: "install", version: "3.1.0" });
  retry();
  assert.deepEqual(presses, ["install"]);
  report("starting");
  assert.deepEqual(opened, []);
  report("running");
  assert.deepEqual(opened, [home]);
});

test("retrying an ordinary start keeps the controls open", () => {
  const { report, retry, opened, presses } = page();
  report("stopped");
  report("starting");
  report("trouble", { again: "start" });
  retry();
  report("running");
  assert.deepEqual(presses, ["start"]);
  assert.deepEqual(opened, []);
});

test("a quick update refusal shows the next step even if the page missed Removing", async () => {
  const { navigate, elements, report, send } = page();
  report("running");
  navigate("#remove");
  await send({ do: "remove", everything: false });
  const text = "You approved a Home update.";
  report("trouble", { again: "remove", text });
  assert.equal(elements.remove.hidden, true);
  assert.equal(elements.now.hidden, false);
  assert.equal(elements.text.textContent, text);
  assert.equal(elements.again.hidden, false);
});
