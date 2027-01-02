import assert from "node:assert/strict";
import test from "node:test";
import { welcomeAway } from "./lib/home-place.mjs";
import { Person } from "./lib/journey.mjs";

// Each open rail and window has its own note. The app behind the icon can also be ready.
async function tryIcon(target) {
  const notes = [
    ['.desk-rail[data-rail="wallet"][data-shown="true"]', "Wallet refused"],
    ['.desk-rail[data-rail="inbox"][data-shown="true"]', "Inbox refused"],
    ['.desk-rail[data-rail="room"][data-shown="true"]', "Assistant refused"],
    ['section.window[data-target="library"]', "Library refused"],
  ];
  const desktop = {
    locator(selector) {
      if (selector.includes(".desk-note")) {
        const found = notes.filter(([owner]) => selector.split(", ").some((part) =>
          part === owner + " .desk-note" || part === owner.replace(/\[data-(rail|target)="\w+"\]/, "") + " .desk-note"));
        return { filter({ visible }) {
          assert.equal(visible, true);
          return { count: () => found.length, first: () => ({ innerText: () => found[0][1] }) };
        } };
      }
      return { isVisible: () => false, first() { return this; }, last() { return this; }, filter: () => ({ count: () => 0 }) };
    },
  };
  const person = Object.assign(Object.create(Person.prototype), {
    newDesk: true, desktop: () => desktop, press() {}, page: { screenshot() {} },
    smallScreen: () => ({ isVisible: () => true, innerText: () => "Ready" }),
  });
  return person.tryIcon(target);
}

test("an icon reports only its own refusal, including Assistant's room", async () => {
  const results = await Promise.all(["system", "library", "wallet", "inbox", "assistant"].map(tryIcon));
  assert.deepEqual(results, [undefined, "Library refused", "Wallet refused", "Inbox refused", "Assistant refused"]);
});

test("a model may write any word, and Home's own words have to be plain", async () => {
  const written = "I have no heating and no internet.\nPlease call the heating provider.";
  const looks = async (words, options) => {
    const view = { locator: () => ({ innerText: async () => words, scrollIntoViewIfNeeded: async () => {}, boundingBox: async () => null }) };
    const person = Object.assign(Object.create(Person.prototype), { page: {}, screens: "", size: "desk" });
    // The picture that comes after the words has no page here.
    return person.look("the draft", view, options).then(() => "plain", (error) => error.message).then((said) =>
      /plain user surface/.test(said) ? "not plain" : "plain");
  };
  assert.equal(await looks(`packing.md\n${written}`, { written }), "plain");
  assert.equal(await looks(`packing.md\n${written}`), "not plain", "without its text the words count as Home's");
  assert.equal(await looks(`The network is down.\n${written}`, { written }), "not plain", "Home's own word stays wrong");
  assert.equal(await looks(`packing.md\n${written}\n${written}`, { written }), "not plain", "it is left out once");
});

test("the welcome is put away also when the desktop draws its first picture late", async () => {
  // Fifty times faster than a clock: the picture comes after `late` seconds, and the welcome with it.
  const desktop = (late) => {
    const began = Date.now(), since = () => (Date.now() - began) / 20, state = { away: false };
    const until = async (there, seconds) => {
      while (!there()) { if (since() > seconds) throw new Error("Timeout"); await new Promise((done) => setTimeout(done, 1)); }
    };
    return [state, { locator: (selector) => {
      const welcome = selector.includes("wish.around"), there = () => since() >= late && !(welcome && state.away);
      return { first() { return this; }, isVisible: async () => there(), click: async () => { state.away = true; },
        waitFor: ({ state: wanted, timeout }) => { const from = since(); return until(() => (wanted === "hidden") !== there(), from + timeout / 1000); } };
    } }];
  };
  for (const late of [1, 6.5]) {
    const [state, shown] = desktop(late);
    await welcomeAway(shown, { timeout: 60_000 });
    assert.equal(state.away, true, `the question lies over the desktop that came after ${late} s`);
  }
});
