import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { runInNewContext } from "node:vm";

const page = readFileSync(new URL("../src/pages/place.js", import.meta.url), "utf8");

const living = (address, ended = true) => ({
  step: "living", guest: true, ends_at: 1_800_000_000, ended, home: {}, others: [], door: "http://localhost:8100/",
  packed: address ? { address, size: 1200 } : null,
});

// Drive the page with successive answers from /api/state.
function place(answer = () => assert.fail("the page asked its keeper")) {
  const nodes = new Map();
  const $ = (id) => {
    if (!nodes.has(id)) nodes.set(id, { addEventListener() {} });
    return nodes.get(id);
  };
  const leave = $("leave-form");
  leave.elements = { have_file: { checked: false }, without_file: { checked: false } };
  leave.reset = () => {};
  const onSubmit = (id, work) => { $(id).submit = work; };
  const asked = [];
  const ask = async (path, body) => {
    asked.push({ path, body: body && JSON.parse(JSON.stringify(body)) });
    return answer(path, body);
  };
  const location = { assign(to) { location.to = to; } };
  const { show, refresh } = runInNewContext(page.replace(/^import .*;/, "") + "\n({ show, refresh })", {
    $, document: { addEventListener() {} }, onSubmit, act() {}, fill() {}, el() {}, size: String, day: String,
    ask, location,
  });
  const box = (name) => (leave.elements[name].checked ? "on" : undefined);
  return {
    $, ...leave.elements, asked, location,
    leave() {
      return leave.submit({ passphrase: "words", have_file: box("have_file"), without_file: box("without_file") }, leave);
    },
    refresh(address, ended = true) {
      show(living(address, ended));
    },
    look: refresh,
  };
}

test("leaving requires a fresh confirmation for each new copy of the Home that this page shows", async () => {
  const guest = place();
  guest.refresh(null, false);
  assert.equal(guest.$("ending").hidden, false);
  guest.refresh("/api/away/first");
  assert.match(guest.$("home-state").textContent, /stay here has ended/);
  assert.equal(guest.$("packed").hidden, false);
  guest.have_file.checked = true;
  guest.refresh("/api/away/first");
  assert.equal(guest.have_file.checked, true, "returning from the download keeps the choice");
  guest.refresh("/api/away/second");
  assert.equal(guest.have_file.checked, false, "the replacement still needs to be saved");
  await assert.rejects(guest.leave(), /Save the file first/);
  guest.refresh(null);
  guest.without_file.checked = true;
  guest.refresh("/api/away/third");
  assert.equal(guest.without_file.checked, false, "making a copy cancels leaving without one");
});

test("leaving names the copy that the person said they saved", async () => {
  const guest = place(() => null);
  guest.refresh("/api/away/first");
  guest.have_file.checked = true;
  await guest.leave();
  assert.deepEqual(guest.asked, [{
    path: "/api/leave",
    body: { passphrase: "words", without_file: false, saved_file: "/api/away/first" },
  }]);
  assert.equal(guest.location.to, "http://localhost:8100/");
});

test("a refused leave shows the copy that another page made", async () => {
  const guest = place((path) => {
    if (path === "/api/leave") throw new Error("Save the file first, and say so.");
    return living("/api/away/elsewhere");
  });
  guest.refresh(null);
  guest.without_file.checked = true;
  await assert.rejects(guest.leave(), /Save the file first/);
  assert.deepEqual(guest.asked[0].body, { passphrase: "words", without_file: true, saved_file: null });
  assert.equal(guest.$("packed").hidden, false);
  assert.equal(guest.$("saved").hidden, false);
  assert.equal(guest.without_file.checked, false);
  assert.equal(guest.location.to, undefined);
});

test("an older answer that arrives late leaves the newer copy shown", async () => {
  const answers = [];
  const guest = place(() => new Promise((resolve) => answers.push(resolve)));
  const older = guest.look();
  const newer = guest.look();
  answers[1](living("/api/away/first"));
  await newer;
  guest.have_file.checked = true;
  answers[0](living(null));
  await older;
  assert.equal(guest.$("packed").hidden, false, "the download link stays");
  assert.equal(guest.$("without").hidden, true);
  assert.equal(guest.have_file.checked, true, "the choice for this copy stays");
});
