// One window of an app in Home's own page: capsules/_shared/drawing-mount.js.
// What begins with it ends with it, and nothing reaches it afterwards.
import assert from "node:assert/strict";
import { test } from "node:test";
import { createLife, createMount } from "../capsules/_shared/drawing-mount.js";
import { asWindow } from "../capsules/home/browser/home-screen-frames.js";

const holder = () => ({ all: [], append(node) {
  node.parentNode?.all.splice(node.parentNode.all.indexOf(node), 1);
  node.parentNode = this;
  this.all.push(node);
} });
const element = () => ({ parentNode: null, remove() { this.parentNode.all.length = 0; this.parentNode = null; } });
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

function drawn(more = {}, identity = { app: "kit", run: "r1", window: 0 }) {
  const said = [];
  const note = (what) => (value) => { said.push(value === undefined ? what : [what, value]); };
  let place;
  const mount = createMount(identity, (given) => {
    place = given;
    given.life.ends(note("ended"));
    return {
      root: element(), update: note("update"), setVisible: note("visible"), setActive: note("active"),
      resize: note("resize"), focus: note("focus"), leaves: note("leaves"), arrives: note("arrives"), ...more,
    };
  });
  return { mount, said, place: () => place };
}

test("a window is there once, is told each change once, and is gone after its end", () => {
  const { mount, said } = drawn();
  const [one, two] = [holder(), holder()];
  // What was said before it is drawn is not lost.
  mount.setVisible(true);
  mount.mount(one).mount(one);
  assert.equal(one.all.length, 1);
  assert.deepEqual(said.splice(0), ["arrives", ["visible", true]]);
  mount.setVisible(true);
  mount.setActive(true);
  mount.setVisible(false);
  mount.resize();
  mount.focus();
  mount.update({ token: "t2" });
  assert.deepEqual(said.splice(0), [["active", true], ["visible", false], "resize", "focus", ["update", { token: "t2" }]]);
  const [node] = one.all;
  mount.mount(two);
  assert.deepEqual([one.all, two.all], [[], [node]], "it moves as it is");
  assert.deepEqual(said.splice(0), ["leaves", "arrives"]);
  mount.dispose();
  mount.dispose();
  assert.deepEqual(said.splice(0), ["ended"]);
  assert.equal(two.all.length, 0);
  assert.equal(mount.live(), false);
  mount.mount(one);
  mount.setVisible(true);
  mount.setActive(false);
  mount.update({});
  mount.resize();
  mount.focus();
  assert.deepEqual([said, one.all], [[], []], "a closed window does not come back");
});

test("closing twice asks once, and a window that must stay says so", async () => {
  let asked = 0;
  let answer;
  const { mount } = drawn({ close: () => { asked += 1; return new Promise((resolve) => { answer = resolve; }); } });
  assert.equal(await mount.close(), true, "nothing was drawn yet");
  mount.mount(holder());
  const both = [mount.close(), mount.close()];
  await wait(0);
  assert.equal(asked, 1);
  answer(false);
  assert.deepEqual(await Promise.all(both), [false, false]);
  const again = mount.close();
  await wait(0);
  assert.equal(asked, 2, "one may ask again later");
  // Home took the window away meanwhile, so nothing keeps it.
  mount.dispose();
  answer(false);
  assert.equal(await again, true);
  assert.equal(await mount.close(), true);
});

test("a window that cannot finish stays", async (t) => {
  t.mock.method(console, "error", () => {});
  const { mount } = drawn({ close: () => { throw new Error("no way to Home"); } });
  mount.mount(holder());
  assert.equal(await mount.close(), false);
});

test("timers, listeners and late answers end with it", async (t) => {
  t.mock.method(console, "error", () => {});
  const life = createLife();
  const target = new EventTarget();
  const heard = [];
  life.listen(target, "news", () => heard.push("news"));
  life.after(1, () => heard.push("after"));
  const never = life.after(1, () => heard.push("never"));
  never();
  life.every(2, () => heard.push("every"));
  life.ends(() => heard.push("first"));
  life.ends(() => { throw new Error("one that fails"); });
  life.ends(() => heard.push("last"));
  life.ends(() => heard.push("taken back"))();
  target.dispatchEvent(new Event("news"));
  await wait(15);
  assert.deepEqual([heard[0], heard[1], heard.includes("every"), heard.includes("never")], ["news", "after", true, false]);
  heard.length = 0;
  life.end();
  life.end();
  assert.deepEqual(heard.splice(0), ["last", "first"]);
  assert.ok(life.signal.aborted && !life.live());
  target.dispatchEvent(new Event("news"));
  life.listen(target, "news", () => heard.push("late"));
  target.dispatchEvent(new Event("news"));
  life.after(0, () => heard.push("late"));
  life.every(1, () => heard.push("late"));
  await wait(10);
  assert.deepEqual(heard, []);
  life.ends(() => heard.push("at once"));
  assert.deepEqual(heard, ["at once"]);
});

test("a screen launch keeps the exact admitted app name through the first drawing", () => {
  for (const app of ["my_notes", "notes.pro", "Notes", "7" + "a".repeat(63)]) {
    const origin = "https://home.example";
    const { route } = asWindow({ attach_kind: "screen", app, run: "first" }, origin);
    const { mount, place, said } = drawn({}, Object.fromEntries(new URL(route, origin).searchParams));
    mount.mount(holder()).focus();
    assert.equal(place().app, app);
    assert.match(place().name, /^[a-zA-Z][\w-]*$/);
    assert.deepEqual(said, ["arrives", "focus"]);
    mount.dispose();
  }
  for (const app of [null, {}, ".notes", "_notes", "a/b", "a b", "a".repeat(65)]) {
    assert.throws(() => createMount({ app, run: "first" }, () => {}), TypeError);
  }
});

test("two windows never share a name, and each belongs to a run", () => {
  const names = [0, 0, 7, 11].map((window) => {
    const { mount, place } = drawn({}, { app: "kit", run: "r1", window });
    mount.mount(holder());
    assert.deepEqual(mount.identity, { app: "kit", run: "r1", window });
    return place().name;
  });
  assert.equal(new Set(names).size, 4);
  assert.ok(names.every((name) => /^[a-z][\w-]*$/.test(name)), names.join());
  for (const wrong of [{ app: "../x", run: "r" }, { app: "", run: "r" }, { app: "x", run: "" }, { app: "x" },
    { app: "x", run: "r", window: 2 ** 32 }, { app: "x", run: "r", window: -1 }, { app: "x", run: "r", window: 0.5 }]) {
    assert.throws(() => createMount(wrong, () => {}), TypeError, JSON.stringify(wrong));
  }
  // An app gives its windows any numbers that it likes.
  assert.equal(createMount({ app: "x", run: "r", window: 4711 }, () => {}).identity.window, 4711);
});
