import assert from "node:assert/strict";
import test from "node:test";

import {
  between,
  createPhotoSelection,
  isPhotoName,
  layoutOf,
  monthAt,
  monthTitle,
  photoLabel,
  photoTime,
  photoTrouble,
  placeOf,
  step,
  unbundle,
} from "./photo-model.js";
import { createPhotoStore } from "./photo-store.js";
import { photoUploadRows } from "./uploads.js";

const MONTHS = [["2026-12", 12], ["2026-08", 3], ["2025-01", 1]];

test("photos stand by month, five beside each other", () => {
  const layout = layoutOf(MONTHS, 772);
  assert.deepEqual([layout.columns, layout.tile, layout.total], [5, 150, 16]);
  // 12 photos take three rows; the next month begins under them.
  assert.deepEqual(placeOf(layout, 0), { left: 0, top: 46 });
  assert.deepEqual(placeOf(layout, 6), { left: 155, top: 46 + 155 });
  const august = 46 + 3 * 155 + 12;
  assert.deepEqual(placeOf(layout, 12), { left: 0, top: august + 46 });
  assert.equal(monthAt(layout, august - 1).month, "2026-12");
  assert.equal(monthAt(layout, august).month, "2026-08");
  assert.equal(placeOf(layout, 16), null);
  assert.equal(layoutOf(MONTHS, 390, { phone: true }).columns, 3);
  assert.equal(layoutOf([], 390).height, 0);
});

test("only what can be seen is asked for, also among 20,000 photos", () => {
  const months = Array.from({ length: 200 }, (_, nth) => [`${2026 - Math.floor(nth / 12)}-${String(12 - (nth % 12)).padStart(2, "0")}`, 100]);
  const layout = layoutOf(months, 1200);
  assert.equal(layout.total, 20_000);
  for (const top of [0, 12_345, layout.height / 2, layout.height - 900]) {
    const seen = between(layout, top, top + 900);
    assert.ok(seen.to - seen.from < 100, `${seen.to - seen.from} photos for one screen`);
    for (let index = 0; index < layout.total; index += 1) {
      const place = placeOf(layout, index);
      const visible = place.top + layout.tile > top && place.top < top + 900;
      if (visible) assert.ok(index >= seen.from && index < seen.to, `photo ${index} is missing at ${top}`);
    }
  }
  assert.deepEqual(between(layoutOf([], 600), 0, 900), { months: [], from: 0, to: 0 });
});

test("arrow keys go through the months", () => {
  const layout = layoutOf(MONTHS, 772);
  assert.equal(step(layout, 0, "ArrowLeft"), 0);
  assert.equal(step(layout, 2, "ArrowDown"), 7);
  // From the second row, where the third one has only two photos.
  assert.equal(step(layout, 9, "ArrowDown"), 11);
  assert.equal(step(layout, 11, "ArrowDown"), 13);
  assert.equal(step(layout, 14, "ArrowDown"), 15);
  assert.equal(step(layout, 15, "ArrowDown"), 15);
  assert.equal(step(layout, 14, "ArrowUp"), 11);
  assert.equal(step(layout, 12, "ArrowUp"), 10);
  assert.equal(step(layout, 3, "ArrowUp"), 3);
  assert.equal(step(layout, 3, "End"), 15);
  assert.equal(step(layout, 3, "Home"), 0);
  assert.equal(step(layout, 3, "x"), 3);
});

test("a month and a time are written as the camera's clock had them", () => {
  const now = new Date("2026-12-24T12:00:00Z");
  assert.equal(monthTitle("2026-12", now, "en-GB"), "December");
  assert.equal(monthTitle("2025-08", now, "en-GB"), "August 2025");
  const at = Date.UTC(2026, 7, 14, 23, 30) / 1000;
  assert.equal(photoTime({ at, sure: true }, "en-GB"), "14 August 2026 at 23:30");
  assert.equal(photoTime({ at, sure: false }, "en-GB"), "14 August 2026");
  assert.equal(photoTime({ at, sure: true }, "en-GB", true), "14 Aug 2026, 23:30");
  assert.equal(
    photoLabel({ at, sure: false, name: "a.jpg", shown: "damaged" }, "en-GB"),
    "a.jpg, 14 August 2026, Home cannot draw it",
  );
});

test("a photo that is not whole says so, and a whole one says nothing", () => {
  assert.equal(photoTrouble({ shown: "whole" }, true), "");
  assert.match(photoTrouble({ shown: "part" }, true), /A part of this photo is missing/);
  assert.match(photoTrouble({ shown: "damaged" }, false), /The file is damaged\. It is still here as it is/);
  assert.match(photoTrouble({ shown: "other-kind", media_type: "image/heic" }, false), /iPhone photo/);
  // This browser can draw what Home could not.
  assert.equal(photoTrouble({ shown: "other-kind", media_type: "image/heic" }, true), "");
  for (const name of ["a.JPG", "b.heic", "c.webp"]) assert.ok(isPhotoName(name));
  for (const name of ["a.svg", "jpg", "a.jpg.txt", ""]) assert.ok(!isPhotoName(name));
});

test("photos that come in together are one row, and one that failed keeps its own", () => {
  const upload = (name, status, completed_bytes) => ({ name, status, completed_bytes, total_bytes: 10 });
  const failed = upload("c.jpg", "Upload not confirmed. Check the destination before retrying.", 4);
  const [all, ...others] = photoUploadRows([upload("a.jpg", "Complete", 10), upload("b.jpg", "Uploading", 5), failed, upload("d.jpg", "Queued", 0)]);
  assert.deepEqual(all, { name: "Adding 3 photos", status: "1 of 3", moving: true, completed_bytes: 15, total_bytes: 30 });
  assert.deepEqual(others, [failed]);
  const done = photoUploadRows([upload("a.jpg", "Complete", 10), upload("b.jpg", "Complete", 10)]);
  assert.deepEqual([done.length, done[0].status, done[0].moving], [1, "2 of 2", false]);
  const one = [upload("a.jpg", "Uploading", 5)];
  assert.deepEqual(photoUploadRows(one), one);
});

test("a file on its way stays one while Home changes its language", () => {
  const upload = (name, more) => ({ name, completed_bytes: 0, total_bytes: 10, ...more });
  try {
    elastosWords.set("de");
    // One began while Home still spoke English, the other after that.
    const [all] = photoUploadRows([upload("a.jpg", { status: "Queued", stage: "queued" }), upload("b.jpg", { status: say("library.uploading") })]);
    assert.deepEqual([all.moving, all.total_bytes], [true, 20]);
  } finally {
    elastosWords.set("en");
  }
});

function bundle(part, pictures) {
  part.photos.forEach((photo, nth) => { photo.bytes = pictures[nth]?.length || 0; });
  const head = Buffer.from(JSON.stringify(part));
  const length = Buffer.alloc(4);
  length.writeUInt32BE(head.length);
  const all = Buffer.concat([length, head, ...pictures.filter(Boolean)]);
  return all.buffer.slice(all.byteOffset, all.byteOffset + all.length);
}

test("a bundle gives every photo its own picture", async () => {
  const part = { photos: [{ id: "a" }, { id: "b" }, { id: "ü" }] };
  const read = unbundle(bundle(part, [Buffer.from("one"), null, Buffer.from("three")]));
  assert.equal(await read.photos[0].picture.text(), "one");
  assert.equal(read.photos[1].picture, null);
  assert.equal(await read.photos[2].picture.text(), "three");
  const cut = bundle(part, [Buffer.from("one"), null, Buffer.from("three")]).slice(0, -1);
  assert.throws(() => unbundle(cut));
});

// Home for the store: it answers what a test tells it, and notes each question.
function home(total) {
  const place = (id) => Number(id.split(" ")[1]);
  const asked = [];
  const news = [];
  const state = { at: 1, made: 0, shown: "whole" };
  const sums = () => ({ at: state.at, made: state.made, total, waiting: 0, looked: true, months: [["2026-12", total]] });
  const answer = (body) => ({ ok: true, json: async () => body, arrayBuffer: async () => body });
  return {
    asked,
    state,
    tell() { news.splice(0).forEach((tell) => tell(answer(sums()))); },
    fetchPhotos(address, options) {
      asked.push(address.replace("/api/apps/library/photos", ""));
      assert.equal(options.headers["x-elastos-home-token"], "token");
      assert.equal(options.cache, "no-store");
      const url = new URL(address, "http://home.test");
      if (url.pathname.endsWith("/part")) {
        if (Number(url.searchParams.get("at")) !== state.at) {
          return Promise.resolve({ ok: false, status: 409, json: async () => ({ code: "conflict", message: "changed" }) });
        }
        const from = Number(url.searchParams.get("from"));
        const count = Math.min(Number(url.searchParams.get("max")), total - from);
        const photos = Array.from({ length: count }, (_, nth) => ({ id: `photo ${from + nth}`, mark: `m${state.made}`, shown: state.shown }));
        const pictures = photos.map(() => (state.shown === "whole" ? Buffer.from("jpeg") : null));
        return Promise.resolve(answer(bundle({ photos }, pictures)));
      }
      if (url.pathname.endsWith("/place")) {
        const at = place(url.searchParams.get("id"));
        if (at >= total) return Promise.resolve({ ok: false, status: 404, json: async () => ({}) });
        return Promise.resolve(answer({ at: state.at, place: at }));
      }
      // The first question is answered at once, the next ones when there is news.
      if (!url.searchParams.has("at")) return Promise.resolve(answer(sums()));
      return new Promise((resolve, reject) => {
        news.push(resolve);
        options.signal.addEventListener("abort", () => reject(Object.assign(new Error("stop"), { name: "AbortError" })));
      });
    },
  };
}

const settle = async () => { for (let nth = 0; nth < 30; nth += 1) await Promise.resolve(); };

test("a range takes effect together and cannot undo a later choice", async () => {
  const photos = [0, 1, 2, 3].map((id) => ({ id }));
  for (const action of ["clear", "toggle", "finish", "reorder"]) {
    let resume;
    const store = {
      sums: { at: 1 },
      photoAt: (index) => index === 2
        ? new Promise((resolve) => { resume = () => resolve(photos[index]); })
        : photos[index],
    };
    const selection = createPhotoSelection(store);
    await selection.choose(0, photos[0]);
    const loading = selection.choose(3, photos[3], true);
    await settle();
    assert.deepEqual([...selection.chosen.keys()], [0]);
    if (action === "clear") selection.clear();
    if (action === "toggle") await selection.choose(1, photos[1]);
    if (action === "reorder") store.sums.at += 1;
    resume();
    await loading;
    const expected = { clear: [], toggle: [0, 1], finish: [0, 1, 2, 3], reorder: [0] };
    assert.deepEqual([...selection.chosen.keys()], expected[action]);
  }
});

test("the store asks for what is on the screen, once, and again after news", async () => {
  const from = home(20_000);
  const troubles = [];
  const store = createPhotoStore({
    getHomeToken: () => "token",
    onChange() {},
    onTrouble: (error) => troubles.push(error),
    fetchPhotos: from.fetchPhotos,
  });
  store.watch();
  await settle();
  assert.deepEqual(from.asked, ["", "?at=1&made=0"]);
  store.want(9_990, 10_050, 10_020);
  await settle();
  // The part at the top of the screen comes first.
  assert.deepEqual(from.asked.slice(2), ["/part?at=1&from=10020&max=60", "/part?at=1&from=9960&max=60"]);
  assert.equal(store.row(10_020).id, "photo 10020");
  assert.match(store.pictureOf(store.row(10_020)), /^blob:/);
  store.want(9_990, 10_050);
  await settle();
  assert.equal(from.asked.length, 4, "nothing is asked for twice");

  // A photo that waits for its picture is asked for again when one was made.
  from.state.at = 2;
  from.state.shown = "waiting";
  from.tell();
  await settle();
  assert.equal(store.row(10_020), undefined, "the order is a new one");
  store.want(0, 10);
  await settle();
  assert.equal(store.pictureOf(store.row(0)), "");
  store.want(0, 10);
  await settle();
  assert.equal(from.asked.filter((one) => one.includes("from=0&")).length, 1);
  from.state.made = 1;
  from.state.shown = "whole";
  from.tell();
  await settle();
  store.want(0, 10);
  await settle();
  assert.match(store.pictureOf(store.row(0)), /^blob:/);

  // What a person deletes is gone at once, and the rest moves up.
  store.drop(["photo 1"]);
  assert.deepEqual([store.row(0).id, store.row(1).id], ["photo 0", "photo 2"]);
  assert.deepEqual(store.sums.months, [["2026-12", 19_999]]);
  // A part of an older order is no trouble: the news bring the new one.
  from.state.at = 3;
  store.want(600, 610);
  await settle();
  assert.deepEqual(troubles, []);
  store.forget();
  assert.equal(store.row(0), undefined);
});

test("a photo is found where it stands now, also while the order changes", async () => {
  const from = home(500);
  const troubles = [];
  const store = createPhotoStore({
    getHomeToken: () => "token",
    onChange() {},
    onTrouble: (error) => troubles.push(error),
    fetchPhotos: from.fetchPhotos,
  });
  store.watch();
  await settle();
  assert.equal((await store.photoAt(70)).id, "photo 70");
  assert.equal(await store.placeOf("photo 70"), 70, "known here");
  assert.equal(await store.placeOf("photo 499"), 499, "Home knows it");
  assert.equal(await store.placeOf("photo 500"), -1, "nobody has it");

  // Home has a new order, and the page has not heard of it yet.
  from.state.at = 2;
  const answers = [];
  store.photoAt(300).then((photo) => answers.push(photo?.id));
  store.placeOf("photo 499").then((place) => answers.push(place));
  await settle();
  assert.deepEqual(answers, [], "both wait for the news");
  from.tell();
  await settle();
  assert.deepEqual(answers.sort(), [499, "photo 300"]);

  // Whoever still waits when the page goes away gets an end.
  from.state.at = 3;
  const last = store.photoAt(480);
  await settle();
  store.stop();
  assert.equal(await last, null);
  assert.deepEqual(troubles, []);
});

test("a locked Home empties the store, whichever question hears it", async () => {
  const shut = { ok: false, status: 423, json: async () => ({ code: "home_locked", error: "Unlock Home first." }) };
  const questions = {
    part: (store) => store.want(300, 310),
    named: (store) => store.named(["photo 1"]),
    large: (store) => store.large("photo 1"),
    turn: (store) => store.turn("photo 1"),
    place: (store) => store.placeOf("photo 499"),
  };
  for (const [name, question] of Object.entries(questions)) {
    const from = home(500);
    const [troubles, gone] = [[], []];
    let locked = false;
    const store = createPhotoStore({
      getHomeToken: () => "token",
      onChange: (change) => { if (change.gone) gone.push(change); },
      onTrouble: (error) => troubles.push(error.message),
      fetchPhotos: (...asked) => (locked ? Promise.resolve(shut) : from.fetchPhotos(...asked)),
    });
    store.watch();
    await settle();
    store.want(0, 10);
    await settle();
    const photo = store.row(0);
    assert.match(store.pictureOf(photo), /^blob:/);
    locked = true;
    await Promise.resolve(question(store)).catch((error) => troubles.push(error.message));
    await settle();
    assert.deepEqual([store.pictureOf(photo), store.row(0), store.sums.total, gone.length], ["", undefined, 0, 1], name);
    assert.deepEqual(troubles, ["Unlock Home first."], name);
    store.stop();
  }
});

test("pictures that arrive after the page was emptied are not kept", async () => {
  const from = home(500);
  let arrive = null;
  const store = createPhotoStore({
    getHomeToken: () => "token",
    onChange() {},
    onTrouble() {},
    fetchPhotos: async () => {
      const answer = await from.fetchPhotos("/api/apps/library/photos/part?at=1&from=0&max=1", { headers: { "x-elastos-home-token": "token" }, cache: "no-store" });
      await new Promise((resolve) => { arrive = resolve; });
      return answer;
    },
  });
  const late = store.named(["photo 0"]);
  await settle();
  store.empty();
  arrive();
  assert.deepEqual(await late, []);
  assert.equal(store.pictureOf({ id: "photo 0", mark: "m0" }), "");
});

test("an emptied store asks for nothing that was wanted before", async () => {
  const from = home(500);
  const held = [];
  const store = createPhotoStore({
    getHomeToken: () => "token",
    onChange() {},
    onTrouble() {},
    fetchPhotos: async (address, options) => {
      const answer = await from.fetchPhotos(address, options);
      if (address.includes("/part")) await new Promise((resolve) => { held.push(resolve); });
      return answer;
    },
  });
  store.watch();
  await settle();
  store.want(0, 500);
  await settle();
  const parts = () => from.asked.filter((one) => one.startsWith("/part")).length;
  assert.equal(parts(), 3, "three at once, and the others wait");
  store.empty();
  held.splice(0).forEach((arrive) => arrive());
  await settle();
  assert.equal(parts(), 3);
  store.stop();
});

test("news and photos that were on their way when the page was emptied stay out", async (t) => {
  // The time after which the page asks for news again does not pass here.
  globalThis.window = { setTimeout() {} };
  t.after(() => { delete globalThis.window; });
  const from = home(500);
  const held = [];
  let hold = false;
  const changes = [];
  const store = createPhotoStore({
    getHomeToken: () => "token",
    onChange: (change) => changes.push(change),
    onTrouble() {},
    // Home has answered, and the body of its answer is still coming in.
    fetchPhotos: async (address, options) => {
      if (address.includes("/picture")) return { ok: true, blob: () => new Promise((resolve) => { held.push(() => resolve(new Blob(["jpeg"]))); }) };
      const answer = await from.fetchPhotos(address, options);
      if (!hold) return answer;
      const later = (body) => new Promise((resolve) => { held.push(() => resolve(body)); });
      return { ...answer, json: async () => later(await answer.json()), arrayBuffer: async () => later(await answer.arrayBuffer()) };
    },
  });
  store.watch();
  await settle();
  hold = true;
  from.state.made = 1;
  from.tell();
  await settle();
  store.want(0, 10);
  const photo = store.large("photo 0").then(() => "a photo", (error) => error.name);
  await settle();
  assert.equal(held.length, 3, "the news, a part and a large photo are on their way");
  store.empty();
  changes.length = 0;
  // The news come first: they would make the part fit again.
  for (const arrive of held) {
    arrive();
    await settle();
  }
  assert.deepEqual([store.sums.total, store.row(0), changes], [0, undefined, []]);
  assert.equal(store.pictureOf({ id: "photo 0", mark: "m1" }), "");
  assert.equal(await photo, "AbortError");
  store.stop();
});
