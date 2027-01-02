import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { bindNumber } from "../capsules/home/browser/settings/number-section.js";
import { chromium, jsonResponse, makeAppearanceRecord, makeSystemSummary, startSystemFixtureServer } from "./system-uiux-fixture.mjs";
import { spoken } from "./words.mjs";

const VIEW = {
  on: true, number: null, resting: [], stand_in: false, keeper_id: null, problem: null, unread: false,
  offered_to: null, offers: [], contacts: [], switch: null,
};
const OWNER = { now: "off", connection: false };
const FIELDS = ["body", "owner", "switch", "home", "save", "own", "note", "problem", "take", "give-back", "resting", "offers",
  "pass", "to", "offer", "offered", "stop-offer", "typed", "whose", "found", "believe"];

function panel(view, mounted = false) {
  const fields = {};
  const code = {};
  for (const name of FIELDS) {
    fields[`[data-number=${name}]`] = { value: "", textContent: "", buttons: [], replaceChildren(...buttons) { this.buttons = buttons; } };
  }
  fields["[data-number=keeper]"] = { querySelector: () => code };
  fields["[role=status]"] = { textContent: "" };
  const section = { hidden: true, querySelector: (key) => fields[key] };
  const document = { querySelector: () => section, createElement: () => ({}), location: { search: "?focus=number" } };
  fields["[role=status]"].focus = () => { document.activeElement = fields["[role=status]"]; };
  // `looks` counts how often the page asks what is so now. `posts` has what the person did.
  const api = { view, posts: [], error: null, answer: null, looks: 0, silent: false };
  const requests = [];
  const fetchJson = async (path, init) => {
    requests.push(init);
    assert.equal(path, "/api/apps/system/number");
    if (api.silent) throw Object.assign(new Error(), { status: 503, detail: "" });
    if (init.method === "POST") {
      const what = JSON.parse(init.body);
      if (what.look) {
        api.looks += 1;
        api.keeperStarted?.resolve();
        if (api.keeper) await api.keeper;
        return api.view;
      }
      api.posts.push(what);
      if (api.wait) await api.wait;
      if (api.error) throw Object.assign(new Error(), api.error);
      return api.answer ?? api.view;
    }
    return api.read ?? api.view;
  };
  const shellHeaders = (extra) => ({ ...extra });
  const part = (name) => fields[`[data-number=${name}]`];
  const status = fields["[role=status]"];
  if (!mounted) return { document, section, api, load: bindNumber(document, fetchJson, shellHeaders), part, code, status };

  const root = { ownerDocument: document, querySelector: document.querySelector, activeElement: null };
  const takesKeyboard = { focus() { root.activeElement = this; } };
  for (const field of Object.values(fields)) Object.assign(field, takesKeyboard);
  document.createElement = () => ({ ...takesKeyboard });
  function open() {
    const lifetime = new AbortController();
    const load = bindNumber(root, fetchJson, shellHeaders, lifetime.signal);
    return { load, ready: load(true), close: () => lifetime.abort() };
  }
  return { section, api, part, status, root, requests, open };
}

test("Your number explains a missing switch both before and after numbers come on", async () => {
  const { document, section, api, load, part, status } = panel({ ...VIEW, on: false, section: "off", passkey: true });
  document.location.search = "?settings=account";
  await load(true);
  assert.deepEqual([section.hidden, part("owner").hidden, part("body").hidden], [false, true, true]);
  assert.match(status.textContent, /Numbers are off.*Sign in with your passkey/);
  assert.equal(document.activeElement, status);
  api.view = { ...VIEW, number: "2718-2814", section: "home", passkey: true };
  await load();
  assert.deepEqual([section.hidden, part("owner").hidden, part("body").hidden], [false, true, false]);
  assert.equal(part("own").textContent, "2718-2814");
  assert.match(status.textContent, /Who keeps the numbers.*Sign in with your passkey/);
});

test("returning to About ignores the number focus in the original address", async () => {
  const { document, api, load, status } = panel({ ...VIEW, on: false, section: "unread", problem: "Unread." });
  const other = {};
  document.activeElement = other;
  await load();
  assert.equal(document.activeElement, other);
  let scrolls = 0;
  status.scrollIntoView = () => { scrolls += 1; };
  api.view = VIEW;
  await load(false);
  assert.equal(scrolls, 0);
  await load(true);
  assert.equal(scrolls, 1);
});

test("an older Home with numbers off has no number section for a guest", async () => {
  const guest = panel({ ...VIEW, on: false });
  await guest.load();
  assert.equal(guest.section.hidden, true);
});

test("an older Home confirms switching numbers off without asking the keeper", async () => {
  const { api, load, part, status } = panel({ ...VIEW, switch: { ...OWNER, now: "here" } });
  await load();
  assert.equal(api.looks, 1);
  part("switch").value = "off";
  part("switch").onchange();
  api.view = { ...VIEW, on: false, switch: OWNER };
  await part("save").onclick();
  assert.match(status.textContent, /^Numbers are off/);
  assert.equal(api.looks, 1);
});

test("a broken setting has an explanation and no selected keeper", async () => {
  const { api, load, part, status } = panel({ ...VIEW, on: false, section: "unread",
    switch: { ...OWNER, now: "?" }, problem: "Home cannot read the number setting." });
  await load();
  assert.equal(status.textContent, "Home cannot read the number setting.");
  assert.equal(part("switch").value, "");
  assert.equal(part("save").disabled, true);
  assert.equal(api.looks, 0);
  api.view = { ...VIEW, on: false, section: "off", switch: OWNER };
  await load();
  assert.equal(status.textContent, "");
  assert.equal(part("switch").value, "off");
});

test("the page says when it is waiting for the keeper and keeps the last number", async () => {
  const { api, load, part, status } = panel({ ...VIEW, number: "2718-2814" });
  let answer;
  api.keeper = new Promise((resolve) => { answer = resolve; });
  const loading = load();
  await Promise.resolve();
  assert.equal(api.looks, 1);
  assert.equal(part("own").textContent, "2718-2814");
  assert.equal(status.textContent, "Checking status…");
  part("typed").value = "3141";
  part("typed").oninput();
  assert.equal(status.textContent, "Checking status…");
  answer();
  await loading;
  assert.equal(part("typed").value, "3141");
  assert.equal(status.textContent, "");
  assert.equal(part("give-back").disabled, false);
});

test("a person gets a number, gives it back and takes the same one again", async () => {
  const { section, api, load, part, status } = panel(VIEW);
  await load();
  assert.equal(section.hidden, false);
  assert.deepEqual([part("own").textContent, part("take").hidden, part("give-back").hidden, part("note").hidden],
    ["None", false, true, false]);
  api.view = { ...VIEW, number: "2718-2814", stand_in: true, keeper_id: "did:key:z6MkHome" };
  await part("take").onclick();
  assert.deepEqual(api.posts, [{ take: { digits: 8 } }]);
  assert.deepEqual([part("own").textContent, part("take").hidden, part("give-back").hidden, part("note").hidden],
    ["2718-2814", true, false, false]);
  assert.equal(part("keeper").hidden, false);

  api.view = { ...VIEW, resting: ["2718-2814"], rests: true };
  await part("give-back").onclick();
  assert.deepEqual(api.posts[1], { give_back: { number: "2718-2814" } });
  assert.match(status.textContent, /Nobody else gets it/);
  const [again] = part("resting").buttons;
  assert.equal(again.textContent, "Take 2718-2814 again");
  await again.onclick();
  assert.deepEqual(api.posts[2], { take_again: { number: "2718-2814" } });
});

test("a typed number is named, and a typing mistake is told", async () => {
  const { api, load, part, status } = panel(VIEW);
  await load();
  part("typed").value = "2718 2814";
  const bob = { number: "2718-2814", name: "Bob", contact: true, id_end: "aBcDeF", near: null };
  api.answer = bob;
  await part("whose").onclick();
  assert.deepEqual(api.posts, [{ whose: { number: "2718 2814" } }]);
  assert.equal(part("found").textContent, "2718-2814 is Bob, one of your contacts.");
  // A name that somebody gave themselves is told as that, with the end of the ID to compare.
  api.answer = { ...bob, contact: false };
  await part("whose").onclick();
  assert.match(part("found").textContent, /calls themselves Bob\. Anybody can choose any name.*: aBcDeF\. You are not contacts yet/);
  api.answer = { ...bob, name: null, contact: false, near: { number: "2718-2841", name: "Eve" } };
  await part("whose").onclick();
  assert.match(part("found").textContent, /^2718-2814 belongs to somebody without a name\. .*nearly 2718-2841, the number of Eve\.$/);
  api.error = { status: 409, detail: '{"error":"This number has a typing mistake."}' };
  await part("whose").onclick();
  assert.equal(status.textContent, "This number has a typing mistake.");
  assert.equal(part("found").textContent, "");
  assert.equal(part("whose").disabled, false);
});

// What stands there belongs to the number that the person typed last.
test("what Home said of one number goes when another one is typed, also when it comes late", async () => {
  const { api, load, part, status } = panel(VIEW);
  await load();
  api.answer = { number: "2718-2814", name: "Bob", contact: true, id_end: "aBcDeF", near: null };
  part("typed").value = "2718 2814";
  await part("whose").onclick();
  assert.match(part("found").textContent, /Bob/);
  part("typed").value = "2718 281";
  part("typed").oninput();
  assert.deepEqual([part("found").textContent, status.textContent], ["", ""]);

  let come;
  api.wait = new Promise((resolve) => { come = resolve; });
  part("typed").value = "2718 2814";
  const late = part("whose").onclick();
  part("typed").value = "3141 5927";
  part("typed").oninput();
  come();
  await late;
  assert.deepEqual([part("found").textContent, status.textContent], ["", ""]);
  assert.equal(part("typed").value, "3141 5927");
});

test("a number that leads to somebody else is used only after the person said so", async () => {
  const { api, load, part } = panel(VIEW);
  await load();
  part("typed").value = "2718-2814";
  const changed = { number: "2718-2814", before: "Bob", name: "Bob.", id_end: "xYzXyZ", id: "ab12" };
  api.error = { status: 409, detail: JSON.stringify({ error: "This number suddenly leads to somebody else.", changed }) };
  await part("whose").onclick();
  assert.match(part("found").textContent, /^2718-2814 led to Bob until now\. .*themselves Bob\., whose ID ends in xYzXyZ.*did not say so/);
  assert.equal(part("believe").hidden, false);
  api.error = null;
  api.answer = { number: "2718-2814", name: "Bob.", contact: false, id_end: "xYzXyZ", near: null };
  await part("believe").onclick();
  assert.deepEqual(api.posts.at(-1), { believe: { number: "2718-2814", id: "ab12" } });
  assert.equal(part("believe").hidden, true);
  // The question goes with the number that it was about.
  api.error = { status: 409, detail: JSON.stringify({ error: "x", changed }) };
  await part("whose").onclick();
  assert.equal(part("believe").hidden, false);
  part("typed").oninput();
  assert.deepEqual([part("believe").hidden, part("found").textContent], [true, ""]);
});

test("a person passes their number on to a contact, and can think again until it is taken", async () => {
  const contacts = [{ id: "a1", name: "Alice" }, { id: "c3", name: "Carol" }];
  const mine = { ...VIEW, number: "2718-2814", contacts };
  const { api, load, part, status } = panel(mine);
  await load();
  assert.equal(part("pass").hidden, false);
  assert.deepEqual(part("to").buttons.map(({ value }) => value), ["", "a1", "c3"]);
  await part("offer").onclick();
  assert.deepEqual([api.posts, status.textContent], [[], "Choose a contact first."]);
  part("to").value = "c3";
  api.view = { ...mine, offered_to: contacts[1] };
  await part("offer").onclick();
  assert.deepEqual(api.posts, [{ offer: { number: "2718-2814", to: "c3" } }]);
  assert.equal(status.textContent, "It stays yours until Carol takes it.");
  assert.deepEqual([part("pass").hidden, part("offered").hidden, part("stop-offer").hidden], [true, false, false]);
  api.view = mine;
  await part("stop-offer").onclick();
  assert.deepEqual(api.posts[1], { offer: { number: "2718-2814", to: null } });
  assert.deepEqual([part("pass").hidden, part("offered").hidden, part("stop-offer").hidden], [false, true, true]);

  const hers = panel({ ...VIEW, offers: [{ number: "2718-2814", name: "Bob", from: "b2" }] });
  await hers.load();
  const [accept] = hers.part("offers").buttons;
  assert.equal(accept.textContent, "Take 2718-2814 from Bob");
  await accept.onclick();
  assert.deepEqual(hers.api.posts, [{ take_again: { number: "2718-2814", from: "b2" } }]);
});

test("only the owner has the switch, and what they are choosing stays while Home answers", async () => {
  const guest = panel({ ...VIEW, on: false, section: "hidden" });
  await guest.load();
  assert.equal(guest.section.hidden, true);
  const { section, api, load, part, status } = panel({ ...VIEW, on: false, switch: OWNER });
  await load();
  assert.deepEqual([section.hidden, part("owner").hidden, part("body").hidden], [false, false, true]);
  assert.deepEqual(part("switch").buttons.map(({ value }) => value), ["off", "here", "home"]);
  assert.deepEqual([part("switch").value, part("save").disabled, part("home").hidden], ["off", true, true]);

  part("switch").value = "home";
  part("switch").onchange();
  assert.deepEqual([part("home").hidden, part("save").disabled], [false, true]);
  part("home").value = " did:key:z6MkAlice ";
  part("home").oninput();
  assert.equal(part("save").disabled, false);
  await load();
  assert.deepEqual([part("switch").value, part("home").value], ["home", " did:key:z6MkAlice "]);
  api.error = { status: 409, detail: '{"error":"This is not the ID of a Home."}' };
  await part("save").onclick();
  assert.equal(status.textContent, "This is not the ID of a Home.");
  assert.equal(part("home").value, " did:key:z6MkAlice ");
  api.error = null;
  api.view = { ...VIEW, switch: { now: "did:key:z6MkAlice", connection: true } };
  await part("save").onclick();
  assert.deepEqual(api.posts.at(-1), { switch: { to: "did:key:z6MkAlice" } });
  assert.deepEqual([part("body").hidden, part("home").value, part("save").disabled], [false, "did:key:z6MkAlice", true]);
  assert.deepEqual(part("switch").buttons.map(({ value }) => value), ["off", "here", "home", "connection"]);
  assert.match(status.textContent, /^Numbers are on/);
});

test("saving This Home while People is unavailable explains why numbers cannot be used", async () => {
  const off = { ...VIEW, on: false, section: "off", switch: OWNER };
  const { api, load, part, status } = panel(off);
  await load();
  part("switch").value = "here";
  part("switch").onchange();
  api.view = { ...off, section: "here", switch: { ...OWNER, now: "here" }, problem: "People is not ready on this Home." };
  await part("save").onclick();
  assert.equal(status.textContent, api.view.problem);
  assert.equal(api.looks, 0);
  assert.equal(part("switch").value, "here");
  assert.equal(part("save").disabled, true);
  part("switch").value = "off";
  part("switch").onchange();
  api.view = off;
  await part("save").onclick();
  assert.match(status.textContent, /^Numbers are off/);
  assert.equal(api.looks, 0);
});

// Home answers to the ID that was saved. The person has typed another one by then.
test("what the owner types while a choice is being saved stays there", async () => {
  const { api, load, part, status } = panel({ ...VIEW, switch: OWNER });
  await load();
  part("switch").value = "home";
  part("switch").onchange();
  part("home").value = "did:key:z6MkA";
  part("home").oninput();
  let come;
  api.wait = new Promise((resolve) => { come = resolve; });
  const saving = part("save").onclick();
  part("home").value = "did:key:z6MkB";
  part("home").oninput();
  api.view = { ...VIEW, switch: { now: "did:key:z6MkA", connection: false } };
  come();
  await saving;
  assert.deepEqual(api.posts, [{ switch: { to: "did:key:z6MkA" } }]);
  assert.deepEqual([part("switch").value, part("home").value, part("save").disabled], ["home", "did:key:z6MkB", false]);
  assert.match(status.textContent, /^Numbers are on/);
  // That one is saved too, and then the field shows what Home has.
  api.view = { ...VIEW, switch: { now: "did:key:z6MkB", connection: false } };
  await part("save").onclick();
  assert.deepEqual(api.posts.at(-1), { switch: { to: "did:key:z6MkB" } });
  assert.deepEqual([part("home").value, part("save").disabled], ["did:key:z6MkB", true]);
});

test("a number that the keeper has forgotten is not told as one that can be taken again", async () => {
  const { api, load, part, status } = panel({ ...VIEW, number: "2718-2814" });
  await load();
  api.view = { ...VIEW, rests: false };
  await part("give-back").onclick();
  assert.equal(part("resting").buttons.length, 0);
  assert.match(status.textContent, /does not know it any more, so you cannot take it again/);
});

test("a number that another window took again meanwhile is not told as forgotten", async () => {
  const mine = { ...VIEW, number: "2718-2814" };
  const { api, load, part, status } = panel(mine);
  await load();
  api.view = { ...mine, rests: true };
  await part("give-back").onclick();
  assert.match(status.textContent, /Nobody else gets it/);
  assert.equal(part("own").textContent, "2718-2814");
});

test("what Home knew last is shown with its age", async () => {
  const at = Date.UTC(2026, 11, 28, 12) / 1000;
  const silent = { ...VIEW, number: "2718-2814", problem: "Nobody answers.", known_at: at };
  const { load, part } = panel(silent);
  await load();
  assert.match(part("problem").textContent, /^Nobody answers\. They said it on .*28.*2026.*\.$/);
});

// A module may keep the numbers, so System names no Home as the one that gives them out.
test("the note says that a stand-in gives the numbers out", async () => {
  const page = spoken(await readFile(new URL("../capsules/home/browser/settings/index.html", import.meta.url), "utf8"));
  const [, note] = page.match(/data-number="note">([^<]*)</);
  assert.match(note, /stand-in gives out/);
  assert.doesNotMatch(note, /Home/);
});

test("what Home does not know now is told as that, and what was known stays", async () => {
  const off = panel({ ...VIEW, on: false, section: "hidden" });
  await off.load();
  assert.equal(off.section.hidden, true);
  const unread = panel({ ...VIEW, unread: true, problem: "Home cannot read your number now. Nothing of it is lost." });
  await unread.load();
  assert.deepEqual([unread.part("own").textContent, unread.part("take").hidden, unread.part("problem").hidden],
    ["Not known now", true, false]);

  const { section, load, api, part, status } = panel({ ...VIEW, number: "2718-2814" });
  await load();
  assert.deepEqual([section.hidden, api.looks], [false, 1]);
  api.silent = true;
  await load();
  assert.deepEqual([section.hidden, part("body").hidden, part("own").textContent], [false, false, "2718-2814"]);
  assert.match(status.textContent, /did not answer/);
  // From the start: no numbers, no switch, only that Home did not answer.
  const silent = panel(VIEW);
  silent.api.silent = true;
  await silent.load();
  assert.deepEqual([silent.section.hidden, silent.part("body").hidden, silent.part("owner").hidden], [false, true, true]);
  assert.match(silent.status.textContent, /did not answer/);
});

// The real page on a phone. SIGNIN_SCREENSHOT_DIR, when it is set, gets the pictures.
test("the owner turns numbers on in System and meets their number there", async () => {
  const contacts = [{ id: "a1", name: "Alice" }];
  const on = { ...VIEW, contacts, keeper_id: `did:key:z6Mk${"x".repeat(44)}`, switch: { now: "here", connection: false } };
  let view = { ...VIEW, on: false, switch: OWNER };
  const sent = [];
  const server = await startSystemFixtureServer({
    title: "Numbers",
    async onApiRequest({ request, response, url }) {
      if (url.pathname === "/api/apps/system/summary") {
        jsonResponse(response, makeSystemSummary(makeAppearanceRecord()));
        return true;
      }
      if (url.pathname !== "/api/apps/system/number") return false;
      if (request.method === "POST") {
        let body = "";
        for await (const chunk of request) body += chunk;
        const what = JSON.parse(body);
        if (!what.look) sent.push(what);
        if (what.switch) view = what.switch.to === "here" ? on : view;
        if (what.take) view = { ...on, number: "2718-2814", stand_in: true };
        if (what.whose) {
          jsonResponse(response, { error: "This number suddenly leads to somebody else.", changed: {
            number: "3141-5927", before: "Bob", name: "Bob.", id_end: "xYzXyZ", id: "ab12" } }, 409);
          return true;
        }
      }
      jsonResponse(response, view);
      return true;
    },
  });
  const browser = await chromium.launch({ headless: true });
  const pictures = process.env.SIGNIN_SCREENSHOT_DIR;
  try {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
    await page.goto(`${server.baseUrl}/fixture?settings=about&focus=number`);
    const frame = await page.waitForSelector("#system-frame").then((handle) => handle.contentFrame());
    const picture = async (name) => {
      const wide = await frame.evaluate(() => {
        // A box that grows with what is in it takes its own edge along, so the screen's counts too.
        const box = document.querySelector("#number .pc2-group").getBoundingClientRect().right;
        const edge = Math.min(box, document.documentElement.clientWidth);
        const parts = [...document.querySelectorAll("#number *")].filter((node) => node.offsetParent);
        return parts.filter((node) => node.getBoundingClientRect().right > edge + 1).map((node) => node.outerHTML.slice(0, 80));
      });
      assert.deepEqual(wide, [], `${name} is wider than the screen`);
      if (pictures) await frame.locator("#number").screenshot({ path: `${pictures}/number-${name}.png` });
    };
    // The way from the sealed System app ends at the owner's switch.
    await frame.waitForFunction(() => document.activeElement?.id === "number-switch");
    await picture("off");
    assert.equal(await frame.isVisible("[data-number=body]"), false);
    await frame.selectOption("#number-switch", "home");
    assert.equal(await frame.isVisible("[data-number=home]"), true);
    await picture("another-home");
    await frame.selectOption("#number-switch", "here");
    await frame.click("[data-number=save]");
    await frame.click("[data-number=take]");
    await frame.waitForFunction(() => document.querySelector("[data-number=own]").textContent === "2718-2814");
    assert.deepEqual(sent, [{ switch: { to: "here" } }, { take: { digits: 8 } }]);
    await frame.fill("#number-typed", "3141 5927");
    await frame.click("[data-number=whose]");
    await frame.waitForSelector("[data-number=believe]", { state: "visible" });
    await picture("changed");
    await frame.fill("#number-typed", "3141 592");
    assert.equal(await frame.isVisible("[data-number=believe]"), false);
    assert.equal(await frame.textContent("[data-number=found]"), "");

    view = { ...VIEW, on: false, section: "off", passkey: true };
    // The same address once more would only be a jump inside the page.
    await frame.evaluate(() => location.reload());
    await frame.waitForSelector("#number [role=status]:focus");
    assert.match(await frame.textContent("#number [role=status]"), /Numbers are off.*passkey/);
    assert.equal(await frame.isVisible("#number-switch"), false);
    await picture("explanation");
  } finally {
    await browser.close();
    await server.close();
  }
});

test("a refresh that started before Save cannot turn numbers back off", async () => {
  const off = { ...VIEW, on: false, switch: OWNER };
  const { api, load, part, status } = panel(off);
  await load();
  const old = Promise.withResolvers();
  api.read = old.promise;
  const refresh = load();
  part("switch").value = "here";
  part("switch").onchange();
  api.view = { ...VIEW, switch: { ...OWNER, now: "here" } };
  await part("save").onclick();
  old.resolve(off);
  await refresh;
  assert.equal(part("switch").value, "here");
  assert.equal(part("body").hidden, false);
  assert.match(status.textContent, /^Numbers are on/);
});

test("the panel drops an edited lookup during refresh and a second lookup after close", async () => {
  const { api, part, root, requests, open } = panel({ ...VIEW, resting: ["2718-2814"] }, true);
  const first = open();
  await first.ready;
  assert.equal(root.activeElement, part("take"));
  const refresh = Promise.withResolvers();
  api.read = refresh.promise;
  const loading = first.load();
  const answer = Promise.withResolvers();
  api.wait = answer.promise;
  api.answer = { number: "2718-2814", name: "Bob", contact: true };
  part("typed").value = "2718-2814";
  const lookup = part("whose").onclick();
  part("typed").value = "3141-5927";
  part("typed").oninput();
  answer.resolve();
  await lookup;
  refresh.resolve({ ...VIEW, on: false, switch: OWNER });
  await loading;
  assert.equal(part("body").hidden, false);
  assert.equal(part("found").textContent, "");
  assert.equal(part("typed").value, "3141-5927");

  const [again] = part("resting").buttons;
  const old = Promise.withResolvers();
  api.answer = old.promise;
  const pending = part("whose").onclick();
  first.close();
  assert.ok(requests.every(({ signal }) => signal.aborted));
  assert.equal(again.onclick, null);
  assert.equal(part("whose").onclick, null);
  assert.equal(part("typed").oninput, null);
  api.read = null;
  api.view = { ...VIEW, switch: { now: "here", connection: true } };
  const second = open();
  await second.ready;
  assert.equal(root.activeElement, part("switch"));
  assert.equal(part("typed").value, "");
  assert.equal(part("whose").disabled, false);
  api.answer = { number: "1618-0339", name: "Alice", contact: true };
  part("typed").value = "1618-0339";
  await part("whose").onclick();
  old.resolve({ number: "3141-5927", name: "Bob", contact: true });
  await pending;
  assert.equal(part("found").textContent, "1618-0339 is Alice, one of your contacts.");
  assert.deepEqual(api.posts.map(post => post.whose.number), ["2718-2814", "3141-5927", "1618-0339"]);
  second.close();
});

test("a later look or a moved focus wins over a slow number refresh", async () => {
  const { api, part, root, open } = panel(VIEW, true);
  const old = Promise.withResolvers();
  api.keeper = old.promise;
  const { load, ready, close } = open();
  const later = load();
  old.resolve();
  await Promise.all([ready, later]);
  assert.equal(root.activeElement, null);
  const again = load(true);
  root.activeElement = part("typed");
  await again;
  assert.equal(root.activeElement, part("typed"));
  close();
});

test("a new About request during the keeper read decides where focus goes", async () => {
  for (const focus of [false, true]) {
    const { api, part, root, open } = panel(VIEW, true);
    const keeper = Promise.withResolvers();
    api.keeper = keeper.promise;
    api.keeperStarted = Promise.withResolvers();
    const { load, ready, close } = open();
    await api.keeperStarted.promise;
    assert.equal(api.looks, 1);
    const next = load(focus);
    keeper.resolve();
    await Promise.all([ready, next]);
    assert.equal(root.activeElement, focus ? part("take") : null);
    assert.equal(api.looks, 1);
    close();
  }
});

test("a different keeper clears the previous name and confirmation while keeping the typed number", async () => {
  const { api, load, part } = panel({ ...VIEW, switch: { now: "here", connection: true } });
  await load();
  const changed = { number: "2718-2814", before: "Alice", name: "Bob", id_end: "abc", id: "b2" };
  api.error = { status: 409, detail: JSON.stringify({ changed }) };
  part("typed").value = changed.number;
  await part("whose").onclick();
  assert.equal(part("believe").hidden, false);
  api.view = { ...VIEW, switch: { now: "connection", connection: true } };
  await load();
  assert.equal(part("typed").value, changed.number);
  assert.equal(part("found").textContent, "");
  assert.equal(part("believe").hidden, true);
  assert.equal(part("believe").onclick, null);
});

test("number focus lands on the first visible offer when the earlier controls are hidden", async () => {
  const { part, root, open } = panel({ ...VIEW, offers: [{ number: "2718-2814", name: "Bob", from: "b2" }] }, true);
  part("take").checkVisibility = () => false;
  const { ready, close } = open();
  await ready;
  assert.equal(root.activeElement, part("offers").buttons[0]);
  close();
});
