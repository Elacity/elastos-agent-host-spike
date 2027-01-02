// Exercise Path 23's decisions with just the controls on each screen.
import assert from "node:assert/strict";
import test from "node:test";
import { Person } from "./lib/journey.mjs";
import { befriended, closeInbox, delivered, receiveInvite } from "./journey-friend.mjs";

for (const size of ["desk", "phone"]) {
  test(`Sam receives the invite on a ${size}`, async () => {
    const hers = { id: "Maya's ID", invite: "Maya's full invite\nMaya's ID" };
    let input = "", copied = "", focused = false;
    const field = { click: () => { focused = true; }, inputValue: () => input };
    const people = {
      getByRole(role, { name }) {
        assert(size === "phone" && name === "Scan an invite");
        return { click() {} };
      },
      getByLabel: () => field,
      getByText: () => ({ waitFor() { assert.equal(input, hers.id); } }),
    };
    const maya = { page: { screenshot: () => "picture" } };
    const sam = { size, people: () => people, page: {
      evaluate: (_, text) => { assert.equal(size, "desk"); copied = text; },
      // A field of one line joins the lines that are pasted.
      keyboard: { press(keys) { assert(focused && keys === "ControlOrMeta+V"); input = copied.replace("\n", " "); } },
      waitForEvent(event) {
        assert.equal(size, "phone", "the desktop has no scanner");
        assert.equal(event, "filechooser");
        return { setFiles({ buffer }) { assert.equal(buffer, "picture"); input = hers.id; } };
      },
    } };
    assert.equal(await receiveInvite(maya, sam, hers), people);
    assert.equal(input, size === "phone" ? hers.id : hers.invite.replace("\n", " "));
  });
}

test("the friend journey opens, reuses and closes the Inbox rail", async () => {
  let shown = false;
  const frame = { url: () => "https://home.test/apps/inbox/", waitForURL() {} };
  const controls = {
    '[data-id="bar.inbox"]': { click() { shown = !shown; } },
    '[data-rail="inbox"][data-shown="true"]': {
      isVisible: () => shown,
      waitFor({ state }) { assert.equal(shown, state === "visible"); },
    },
    '[data-rail="inbox"][data-shown="true"] .window-frame': {
      waitFor() { assert(shown); },
      elementHandle: () => ({ contentFrame: () => frame }),
    },
    '[data-id="rail.inbox.close"]': { click() { shown = false; } },
  };
  const maya = Object.create(Person.prototype);
  maya.newDesk = true;
  maya.desktop = () => ({ locator(selector) {
    assert.ok(controls[selector], selector);
    return controls[selector];
  } });
  assert.equal(await maya.inbox(), frame);
  assert.equal(await maya.inbox(), frame);
  await closeInbox(maya);
  assert.equal(shown, false);
});

test("the contact can be online or have no status, and a pending request is distinct", async () => {
  const labels = ["Sam, Request sent", "Sammy", "Sam, Online now", "Maya"];
  const people = {
    getByRole(role, { name }) {
      if (role === "listbox") return assert.equal(name, "Contacts"), people;
      assert.equal(role, "option");
      const matches = labels.filter((text) => name.test(text));
      return { matches, waitFor() { assert.equal(matches.length, 1, String(name)); } };
    },
    getByText: () => ({ waitFor() {} }),
  };
  assert.deepEqual((await befriended(people, "Sam")).matches, ["Sam, Online now"]);
  assert.deepEqual((await befriended(people, "Maya")).matches, ["Maya"]);
});

test("the writer sees the receipt within the delivery interval even when the runner's clock differs", async (t) => {
  const now = Math.floor(Date.now() / 1000);
  const sent = now - 60;
  let shown = now, clockText;
  // 59.9 seconds can span 60 whole-second marks. The runner's wall clock is ten seconds behind.
  t.mock.method(performance, "now", () => 60_100);
  t.mock.method(Date, "now", () => (now - 10) * 1000);
  const time = (seconds) => {
    const dateTime = new Date(seconds * 1000).toISOString();
    return {
      waitFor() {}, getAttribute: () => dateTime, evaluate: (read) => read({ dateTime }),
      textContent: () => clockText ?? new Intl.DateTimeFormat(undefined, {
        day: "numeric", month: "long", hour: "2-digit", minute: "2-digit",
      }).format(new Date(dateTime)),
    };
  };
  const actions = [];
  const press = (label) => ({ click() { actions.push(label); } });
  const mine = { locator(selector) {
    if (selector === ".s-badge.s-tone-good") return { filter: () => ({ waitFor() {} }) };
    if (selector === ".s-at time") return time(sent);
    assert.equal(selector, '.s-row-button[title="More"]');
    return press("More");
  } };
  const dialog = {
    locator: () => time(shown), getByRole: (_, { name }) => press(name),
    waitFor({ state }) { assert.equal(state, "hidden"); },
  };
  const receipt = { when: { at_ms: now * 1000 } };
  const about = (when) => ({ id: "message-state-about", body: { text: { spans: [{ when }] } } });
  const chat = {
    url: () => "https://home.test/apps/home/gui/screen.html?app=chat-room&run=one",
    page: () => ({ async waitForResponse(matches) {
      assert(await matches({
        ok: () => true, request: () => ({ frame: () => chat }),
        url: () => "https://home.test/api/apps/chat-room/screen/view?run=one",
        json: () => ({ windows: [
          { id: 1, elements: [about({ at_ms: 0 })] },
          { id: 0, elements: [about(receipt.when)] },
        ] }),
      }));
    } }),
    locator: () => ({ filter: () => mine }),
    getByRole: (role, { name }) => role === "dialog" && name === "It arrived" ? dialog : press(name),
  };
  const check = () => delivered(chat, "Dinner at 7?", 200);
  await check();
  assert.deepEqual(actions, ["More", "When it arrived", "OK"]);
  receipt.when.at_ms -= 1000;
  await assert.rejects(check(), /differs from the receipt/);
  for (const outside of [sent - 1, now + 1]) {
    shown = outside;
    receipt.when.at_ms = shown * 1000;
    await assert.rejects(check(), /outside the delivery interval/);
  }
  shown = sent;
  receipt.when.at_ms = sent * 1000;
  await check();
  clockText = "00:00";
  await assert.rejects(check(), /displayed clock differs/);
});
