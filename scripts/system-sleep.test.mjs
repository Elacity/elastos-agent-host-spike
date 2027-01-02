import assert from "node:assert/strict";
import test from "node:test";
import { bindSleep } from "../capsules/home/browser/settings/sleep-section.js";

const VIEW = { label: "Wake this computer from another device", message: "Asleep, it does not answer.", on: false, can_change: true };

function row(answer, mounted = false) {
  const parts = { input: {}, ".system-switch": {}, "[data-sleep=label]": {}, "[data-sleep=message]": {} };
  const node = { hidden: true, querySelector: (name) => parts[name] };
  const asked = [];
  const root = { querySelector: (name) => { assert.equal(name, "#computer-sleep"); return node; } };
  const fetchJson = async (path, init = {}) => {
    assert.equal(path, "/api/apps/system/sleep");
    asked.push(init.method === "POST" ? JSON.parse(init.body) : "look");
    return answer(init);
  };
  const shellHeaders = (extra) => ({ token: "t", ...extra });
  const home = { fetchJson, shellHeaders, words: elastosWords };
  const load = mounted ? undefined : bindSleep(root, fetchJson, shellHeaders);
  return { node, asked, load, root, home, choice: parts.input, switched: parts[".system-switch"],
    label: parts["[data-sleep=label]"], message: parts["[data-sleep=message]"] };
}

test("Home's words stand in the row, and the switch goes to Home at once", async () => {
  let view = VIEW;
  const page = row((init) => {
    if (init.method === "POST") view = { ...view, on: JSON.parse(init.body).on, message: "It wakes up." };
    return view;
  });
  await page.load();
  assert.deepEqual([page.node.hidden, page.switched.hidden, page.choice.checked], [false, false, false]);
  assert.equal(page.message.textContent, VIEW.message);
  page.choice.checked = true;
  await page.choice.onchange();
  assert.deepEqual(page.asked, ["look", { on: true }]);
  assert.deepEqual([page.choice.checked, page.choice.disabled, page.message.textContent], [true, false, "It wakes up."]);
});

test("without an effect there is no switch, and a refusal shows no row", async () => {
  const page = row(() => ({ ...VIEW, can_change: false }));
  await page.load();
  assert.deepEqual([page.node.hidden, page.switched.hidden], [false, true]);
  const refused = row(() => { throw new Error("403"); });
  await refused.load();
  assert.equal(refused.node.hidden, true);
});

test("a change that Home did not save goes back and says so", async () => {
  const page = row((init) => {
    if (init.method === "POST") throw new Error("503");
    return VIEW;
  });
  await page.load();
  page.choice.checked = true;
  await page.choice.onchange();
  assert.deepEqual([page.choice.checked, page.choice.disabled], [false, false]);
  assert.equal(page.message.textContent, "Home could not save your change. Try again.");
});

test("an earlier refresh cannot undo a saved sleep choice or hide its row", async () => {
  for (const failed of [false, true]) {
    const old = Promise.withResolvers();
    let reads = 0;
    const page = row((init) => {
      if (init.method === "POST") return { ...VIEW, on: true, message: "It wakes up." };
      return reads++ ? old.promise : VIEW;
    });
    await page.load();
    const refresh = page.load();
    page.choice.checked = true;
    await page.choice.onchange();
    if (failed) old.reject(new Error("Unavailable"));
    else old.resolve(VIEW);
    await refresh;
    assert.deepEqual([page.node.hidden, page.choice.checked, page.message.textContent], [false, true, "It wakes up."]);
  }
});

test("closing during a sleep change removes the handler and drops the late answer", async () => {
  const late = Promise.withResolvers();
  const requests = [];
  const page = row((init) => {
    requests.push(init);
    return init.method === "POST" && requests.length === 2 ? late.promise : VIEW;
  }, true);
  const { root, home, choice, message } = page;
  const open = async () => {
    const lifetime = new AbortController();
    await bindSleep(root, home.fetchJson, home.shellHeaders, lifetime.signal, home.words)();
    return lifetime;
  };
  const first = await open();
  choice.checked = true;
  const saving = choice.onchange();
  assert.equal(choice.disabled, true);
  first.abort();
  assert.equal(choice.onchange, null);
  assert.ok(requests.every(({ signal }) => signal.aborted));
  const second = await open();
  late.resolve({ ...VIEW, on: true, message: "Old answer" });
  await saving;
  assert.deepEqual([choice.checked, choice.disabled, message.textContent], [false, false, VIEW.message]);
  choice.checked = true;
  await choice.onchange();
  assert.equal(choice.checked, false, "Home returned off");
  assert.deepEqual(page.asked, ["look", { on: true }, "look", { on: true }]);
  second.abort();
});
