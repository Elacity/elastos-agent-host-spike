import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import { readFileSync } from "node:fs";
import test from "node:test";
import { machineAddress, somethingIsDrawn, websiteStands } from "./real-browser-website.mjs";

const FIRST = { actual_url: "https://ela.city/", title: "Example Domain and more" };
const WANTED = { actual_url: "https://example.com/", title: "Example Domain" };
// Browser's own page a moment after Enter: the old website still runs in it.
const SHOWN = { address: WANTED.actual_url, page: "browser:one", picture: 12.5 };

const address = (value) => ({ id: "address", body: { field: { value } } });
const picture = (title) => ({ id: "picture", body: { surface: { label: `Website: ${title}`, shows: "browser:one" } } });
const screen = ({ actual_url, title }) => [address(actual_url), picture(title)];

function window() {
  const page = new EventEmitter();
  let revision = 0;
  const ask = (path = `/api/apps/browser/screen/view?run=r1&after=${revision}&window=0`) => {
    const request = { url: () => `http://localhost:8090${path}` };
    page.emit("request", request);
    return async (elements, { ok = true, order } = {}) => {
      if (ok && request.url().includes("/browser/")) revision += 1;
      const view = { revision, windows: [{ id: 0, elements, ...(order ? { order } : {}) }] };
      page.emit("response", { request: () => request, ok: () => ok, json: async () => view });
      await new Promise(setImmediate);
    };
  };
  const machine = machineAddress(page);
  return { ask, machine, stands: () => websiteStands(SHOWN, machine.told(), WANTED.actual_url, "Example Domain") };
}

test("the website before it does not count as the one that was asked for", async () => {
  const w = window();
  await w.ask()(screen(FIRST), { order: ["address", "picture"] });
  const early = w.ask();
  w.machine.from();
  assert.equal(w.stands(), false, "nobody asked the machine yet");
  assert.equal(w.machine.page(), "browser:one");
  await early(screen(WANTED));
  assert.equal(w.stands(), false, "an answer to an earlier question");
  await w.ask()(screen(FIRST));
  assert.equal(w.stands(), false, "the machine still shows the first website, with the words in its title");
  await w.ask()(screen(WANTED), { ok: false });
  await w.ask("/api/apps/inbox/screen/view?run=r1&after=0")(screen(WANTED));
  assert.equal(w.stands(), false);
  // Only what changed comes: the address first, then the title.
  await w.ask()([address(WANTED.actual_url), picture("Loading")]);
  assert.equal(w.stands(), false);
  await w.ask()([picture(WANTED.title)]);
  assert.equal(w.stands(), true);
  assert.equal(w.machine.told().page, "browser:one");
  await w.ask()([{ id: "failed", body: { status: { text: "example.com did not open." } } }], { order: ["address", "failed", "picture"] });
  assert.equal(w.stands(), false, "a website that went away again");
  const before = w.ask();
  w.machine.from();
  await before(screen(WANTED), { order: ["address", "picture"] });
  assert.equal(w.stands(), false, "an answer from before the test asked again");
  await w.ask()([]);
  assert.equal(w.stands(), true);
});

test("a website that still loads, or a start without a picture, does not stand", async () => {
  const w = window();
  w.machine.from();
  await w.ask()([address(WANTED.actual_url)], { order: ["address"] });
  assert.equal(w.stands(), false);
  await w.ask()([{ id: "stop", body: { button: {} } }, picture(WANTED.title)], { order: ["stop", "address", "picture"] });
  assert.equal(w.stands(), false);
  await w.ask()([], { order: ["address", "picture"] });
  assert.equal(w.stands(), true);
  await w.ask()([{ id: "word-text", body: { status: { text: "Browser could not do this.", tone: "bad" } } }],
    { order: ["address", "word-text", "picture"] });
  assert.equal(w.stands(), false, "Browser says that something went wrong");
  await w.ask()([{ id: "word-text", body: { status: { text: "Choose again.", tone: "warning" } } }]);
  assert.equal(w.stands(), false, "Browser warns");
  await w.ask()([picture("example.com")], { order: ["address", "picture"] });
  assert.equal(w.machine.told().title, "", "a website without a title of its own");
});

test("the screens that Browser draws itself are read", async () => {
  const screens = JSON.parse(readFileSync(new URL("../../capsules/browser/sealed/src/screens.json", import.meta.url), "utf8"));
  const w = window();
  w.machine.from();
  const draw = (name) => w.ask()(screens[name], { order: screens[name].map((element) => element.id) });
  for (const name of ["asked", "opening", "tabs", "choose-again"]) {
    await draw(name);
    assert.equal(w.machine.told(), null, name);
  }
  await draw("open");
  assert.deepEqual(w.machine.told(), { address: "https://news.example/today", title: "The News", page: "browser:0123" });
  const driver = readFileSync(new URL("../v3-acceptance/real_browser.mjs", import.meta.url), "utf8");
  assert.ok(driver.includes(screens.asked.find((element) => element.id === "start-title").body.text.spans.map((span) => span.text).join("")));
});

test("answers are read in the order they came", async () => {
  const page = new EventEmitter();
  const machine = machineAddress(page);
  machine.from();
  const come = (after, revision, elements, body) => {
    const request = { url: () => `http://localhost:8090/api/apps/browser/screen/view?run=r1&after=${after}&window=0` };
    page.emit("request", request);
    page.emit("response", { request: () => request, ok: () => true, json: () => body ?? Promise.resolve({ revision, windows: [{ id: 0, elements }] }) });
  };
  let release;
  come(0, 1, null, new Promise((resolve) => { release = () => resolve({ revision: 1, windows: [{ id: 0, elements: [address(WANTED.actual_url)] }] }); }));
  come(1, 2, [picture(WANTED.title)]);
  await new Promise(setImmediate);
  release();
  await new Promise(setImmediate);
  assert.equal(websiteStands(SHOWN, machine.told(), WANTED.actual_url, "Example Domain"), true);
});

test("the picture, the words and the page have to be there too", () => {
  const told = { address: WANTED.actual_url, title: WANTED.title, page: SHOWN.page };
  assert.equal(websiteStands(SHOWN, told, WANTED.actual_url, "Example Domain"), true);
  for (const missing of [{ picture: 0 }, { page: "" }, { page: "browser:two" }, { address: "https://ela.city/" }]) {
    assert.equal(websiteStands({ ...SHOWN, ...missing }, told, WANTED.actual_url, "Example Domain"), false);
  }
  assert.equal(websiteStands(SHOWN, told, WANTED.actual_url, "Other words"), false);
});

test("a white window is not the picture of a website", () => {
  const white = Array.from({ length: 400 }, () => [255, 255, 255, 255]);
  assert.equal(somethingIsDrawn(white.flat()), false);
  assert.equal(somethingIsDrawn([]), false);
  assert.equal(somethingIsDrawn(white.with(200, [250, 251, 249, 255]).flat()), false, "what the sending of a picture changes");
  assert.equal(somethingIsDrawn(white.with(200, [255, 255, 255, 0]).flat()), false);
  assert.equal(somethingIsDrawn(white.with(200, [20, 20, 20, 255]).flat()), true);
});
