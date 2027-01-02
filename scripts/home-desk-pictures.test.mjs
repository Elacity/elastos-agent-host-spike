// Home's page only. Drive the same messages as the desktop receives, with
// distinct URLs so a count of one cannot hide the wrong picture.
import assert from "node:assert/strict";
import test from "node:test";
import { createHomeBackgroundImage } from "../capsules/home/browser/home-background-image.js";

const key = (version, scope = "ann") => `/api/apps/home/appearance/background-image?scope=${scope}&v=${version}`;

function desktop(t) {
  const before = globalThis.window;
  const loading = [];
  class Image {
    set src(url) { loading.push({ url, load: () => this.onload(), refuse: () => this.onerror() }); }
  }
  globalThis.window = Object.assign(new EventTarget(), { crypto: globalThis.crypto, Image });
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const live = new Map(), gone = [], shown = [], asked = [];
  let receive, errors = 0, serial = 0;
  t.mock.method(URL, "createObjectURL", (blob) => {
    const address = `blob:${++serial}`;
    live.set(address, blob);
    return address;
  });
  t.mock.method(URL, "revokeObjectURL", (url) => {
    assert.ok(live.delete(url), `released once: ${url}`);
    gone.push(url);
  });
  const picture = createHomeBackgroundImage({
    homeOrigin: "https://home.test", homeToken: "t",
    home: { post: (message) => asked.push(message.requestId), hear: (act) => { receive = act; } },
    apply: (url) => shown.push(url), onError: () => errors++,
  });
  t.after(() => { picture.dispose(); globalThis.window = before; });
  const deliver = (blob, requestId = asked.at(-1)) => receive({ type: "home:background-image-result", requestId, blob });
  const answer = (...args) => {
    deliver(...args);
    loading.shift()?.load();
  };
  const check = (url, blob) => {
    assert.equal(shown.at(-1) || "", url);
    assert.deepEqual([...live.keys()], url ? [url] : []);
    if (url) assert.equal(live.get(url), blob);
  };
  return { ...picture, answer, deliver, loading, check, asked, shown, gone, errors: () => errors };
}

const red = new Blob(["red"], { type: "image/png" });
const blue = new Blob(["blue"], { type: "image/png" });

test("closing a pending change leaves the original desktop picture in place, even after a late answer", (t) => {
  const desk = desktop(t);
  desk.update(key(1));
  desk.answer(red);
  desk.check("blob:1", red);
  const before = desk.shown.length;
  desk.update(key(2));
  desk.update(key(1));
  desk.answer(blue, desk.asked[1]);
  t.mock.timers.tick(15_000);
  assert.equal(desk.shown.length, before, "no flash of the standard picture");
  assert.equal(desk.asked.length, 2, "the first picture is still available");
  desk.check("blob:1", red);
  assert.deepEqual(desk.gone, []);
});

test("a refused or timed out replacement keeps exactly the previous picture until a successful retry", (t) => {
  const desk = desktop(t);
  desk.update(key(1));
  desk.answer(red);
  for (const refusal of [null, new Blob([], { type: "image/png" }), new Blob(["x"], { type: "text/plain" }), "timeout"]) {
    desk.update(key(2));
    if (refusal === "timeout") t.mock.timers.tick(15_000);
    else desk.answer(refusal);
    desk.check("blob:1", red);
  }
  assert.equal(desk.errors(), 4);
  desk.update(key(2));
  desk.update(key(2));
  assert.equal(desk.asked.length, 6);
  desk.answer(red, desk.asked[4]);
  desk.check("blob:1", red);
  desk.answer(blue);
  desk.check("blob:2", blue);
  assert.deepEqual(desk.gone, ["blob:1"]);
});

test("a broken image and a cancelled load leave the previous picture intact", (t) => {
  const desk = desktop(t);
  desk.update(key(1));
  desk.answer(red);
  desk.update(key(2));
  desk.deliver(new Blob(["broken"], { type: "image/png" }));
  assert.equal(desk.shown.at(-1), "blob:1", "keep the previous picture until the image loads");
  desk.loading.shift().refuse();
  desk.check("blob:1", red);
  assert.equal(desk.errors(), 1);
  desk.update(key(3));
  desk.deliver(blue);
  const late = desk.loading.shift();
  desk.update(key(1));
  desk.check("blob:1", red);
  late.load();
  desk.check("blob:1", red);
  assert.deepEqual(desk.gone, ["blob:2", "blob:3"]);
});

test("another scope, reset and page exit each release the picture and cancel late replies", (t) => {
  const desk = desktop(t);
  desk.update(key(1));
  desk.answer(red);
  desk.update(key(2));
  desk.update(key(1, "bo"));
  desk.check("");
  desk.answer(red, desk.asked[1]);
  desk.answer(null);
  desk.check("");
  desk.update(key(1, "bo"));
  desk.answer(blue);
  desk.check("blob:2", blue);
  desk.update(key(2, "bo"));
  desk.update(null);
  desk.answer(red);
  desk.check("");
  desk.update(key(3, "bo"));
  desk.answer(blue);
  desk.update(key(4, "bo"));
  window.dispatchEvent(new Event("pagehide"));
  desk.answer(red);
  desk.check("");
  assert.deepEqual(desk.gone, ["blob:1", "blob:2", "blob:3"]);
});
