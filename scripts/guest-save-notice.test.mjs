// Every app loads the shared theme script. It must show the gateway's sentence
// when a guest's save is refused, for fetch and for XMLHttpRequest uploads.
import assert from "node:assert/strict";
import { readFileSync, readdirSync, existsSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import { spoken } from "./words.mjs";

const root = new URL("../", import.meta.url);
const read = (path) => spoken(readFileSync(new URL(path, root), "utf8"));
const gateway = read("elastos/crates/elastos-server/src/api/gateway_guest_saves.rs");
const sentence = gateway.match(/const REFUSED: &str = "([^"]+)";/)[1];
const code = gateway.match(/"code": "([^"]+)"/)[1];

// `later` is whether a click is still fresh when the answer arrives.
function page({ active = true, later = active, answer }) {
  const shown = new Map(), activation = { isActive: active };
  const element = () => ({ style: {}, setAttribute(name, value) { this[name] = value; }, remove() { shown.delete(this.id); } });
  const context = {
    clearTimeout() {}, setTimeout: () => 1, console, JSON, Object, String, Number, Math,
    navigator: { userActivation: activation },
    document: {
      documentElement: { ...element(), style: { setProperty() {}, removeProperty() {} }, removeAttribute() {} },
      getElementById: (id) => shown.get(id) ?? null, createElement: element, addEventListener() {},
      body: { append: (node) => shown.set(node.id, node) },
    },
    addEventListener() {},
    fetch: async () => {
      activation.isActive = later;
      return new Response(JSON.stringify(answer.body), { status: answer.status });
    },
    XMLHttpRequest: class extends EventTarget {
      send() {
        activation.isActive = later;
        this.status = answer.status;
        this.responseText = JSON.stringify(answer.body);
        if (answer.status) this.dispatchEvent(new Event("load"));
        this.dispatchEvent(new Event("loadend"));
      }
    },
  };
  context.window = context;
  vm.runInNewContext(read("capsules/_shared/elastos-theme.js"), context);
  return { context, activation, answer, text: () => shown.get("elastos-guest-save")?.textContent };
}
const refusal = { status: 403, body: { code, message: sentence } };
const settle = () => new Promise((done) => setImmediate(done));

test("the page shows the refusal of a guest's save", async () => {
  const saved = page({ answer: refusal });
  const response = await saved.context.fetch("/api/apps/assistant/workspace", { method: "PUT" });
  await settle();
  assert.equal(saved.text(), "Guests cannot save on this Home.");
  assert.equal((await response.json()).code, code, "the app can still read the answer");
  const upload = page({ answer: refusal });
  new upload.context.XMLHttpRequest().send("bytes");
  assert.equal(upload.text(), "Guests cannot save on this Home.");
});

test("a slow answer still belongs to the click that asked for it", async () => {
  for (const [active, later, shown] of [[true, false, true], [false, true, false]]) {
    const slow = page({ active, later, answer: refusal });
    await slow.context.fetch("/api/apps/assistant/workspace", { method: "PUT" });
    await settle();
    assert.equal(Boolean(slow.text()), shown);
    const upload = page({ active, later, answer: refusal });
    new upload.context.XMLHttpRequest().send("bytes");
    assert.equal(Boolean(upload.text()), shown);
  }
});

test("a request object used again asks for each request on its own", () => {
  for (const first of [200, 0]) {
    const current = page({ answer: { ...refusal, status: first } });
    const request = new current.context.XMLHttpRequest();
    request.send("a click that worked, or lost its connection");
    current.answer.status = 403;
    current.activation.isActive = false;
    request.send("a background save");
    assert.equal(current.text(), undefined);
  }
});

test("background saves, other refusals and successes show nothing", async () => {
  const quiet = [
    { active: false, answer: refusal },
    { answer: { status: 403, body: { code: "admin_only", message: "no" } } },
    { answer: { status: 200, body: { code, message: sentence } } },
  ];
  for (const options of quiet) {
    const current = page(options);
    await current.context.fetch("/api/apps/home/state");
    new current.context.XMLHttpRequest().send();
    await settle();
    assert.equal(current.text(), undefined);
  }
});

test("what a page saves by itself right after a press shows nothing", async () => {
  const opened = page({ answer: refusal });
  await opened.context.fetch("/api/apps/home/state", { method: "POST", byItself: true });
  await settle();
  assert.equal(opened.text(), undefined);
  assert.match(read("capsules/home/browser/gui/desk/mount.js"), /fetch\(new URL\("\/api\/apps\/home\/state", homeOrigin\), \{\n(?:[^\n]*\n){1,4}? *byItself: true,/);
});

test("every shipped web app that can save loads the shared script", () => {
  const apps = readdirSync(new URL("capsules/", root)).filter((name) => existsSync(new URL(`capsules/${name}/browser/index.html`, root)));
  const without = apps.filter((name) => !read(`capsules/${name}/browser/index.html`).includes("elastos-theme.js"));
  assert.match(read("capsules/home/browser/settings/index.html"), /elastos-theme\.js/, "Home's own page of System");
  // Two players that save nothing.
  assert.deepEqual(without, ["elacity-player", "elacity-reader"]);
});
