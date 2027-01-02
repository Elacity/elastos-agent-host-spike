import assert from "node:assert/strict";
import { test } from "node:test";
import { Person } from "./lib/journey.mjs";
import { answer, front, review } from "./lib/paid-app-home.mjs";
import { DESKTOP_VIEWPORT, PHONE_VIEWPORT } from "./lib/e2e-journey-common.mjs";

const account = digit => "0x" + digit.repeat(40);
const sale = { From: account("a"), "In the channel": account("b") };
const purchase = { From: account("c"), Receiver: account("a"), "Through the contract": account("d") };

for (const back of [false, true]) {
  test(`Wallet returns to Marketplace ${back ? "with Back" : "automatically"} without a Dock press`, async () => {
    let shown = false, pending = false, pressedBack = false;
    const active = {
      isVisible: () => shown,
      waitFor({ state }) {
        assert.equal(state, "visible");
        // Wallet's return reaches the desktop before any Dock press already in flight.
        shown = !back || pressedBack;
      },
    };
    const person = {
      desktop: () => ({ locator(selector) {
        assert.equal(selector, 'section.window.window-active[data-target="marketplace"]');
        return active;
      } }),
      press() { pending = true; },
      page: { waitForTimeout() {} },
      window(target, options) {
        if (pending) shown = !shown;
        assert.equal(target, "marketplace");
        assert.equal(options.screen, true);
        assert.ok(shown, "the queued Dock press hid Marketplace");
      },
    };
    const wallet = {
      getByRole: () => ({ click() {} }),
      getByText: () => ({ first: () => ({ waitFor() {} }) }),
      locator(selector) {
        assert.equal(selector, '[data-id="asker"]');
        return { isVisible: () => back, click() { pressedBack = true; } };
      },
    };
    await answer(person, wallet, false);
    assert.equal(pressedBack, back);
    await front(person);
    assert.equal(pending, false);
  });
}

test("Open Wallet is pressed once a request waits there, and not on the button of too little money", async () => {
  let waiting = false, opened = false;
  const sheet = {
    getByText(words) {
      assert.equal(words, "Wallet waits for your answer.");
      return { first: () => ({ waitFor() { waiting = true; } }) };
    },
    getByRole(role, { name }) {
      assert.deepEqual([role, name], ["button", "Open Wallet"]);
      return { click() { opened = waiting; } };
    },
  };
  const seen = { waitFor() {}, count: () => 0, isVisible: () => true };
  const card = { isVisible: () => true, getByText: () => seen, innerText: () => "Purchase" };
  const wallet = {
    getByText: () => seen,
    locator(selector) {
      if (selector === '[data-id="review"]') return card;
      if (selector === '[data-id="waiting"]') return { getByRole: () => seen };
      return seen;
    },
  };
  const person = {
    window(target) {
      assert.equal(target, "wallet");
      assert.ok(opened, "Wallet was asked for before a request waited there");
      return wallet;
    },
  };
  assert.equal(await review(person, sheet, "Purchase", "Buy the pass", { Chain: "Base" }), wallet);
});

for (const [size, viewport] of [["desk", DESKTOP_VIEWPORT], ["phone", PHONE_VIEWPORT]]) {
  for (const [action, transaction] of [["sale", sale], ["purchase", purchase]]) {
    test(`${action} on ${size} checks each full address once in its transaction field`, async () => {
      const page = { viewportSize: () => viewport, screenshot: () => {} };
      const text = Object.entries(transaction).map(([key, value]) => `${key}: ${value}`).join("\n");
      const look = body => Person.prototype.look.call({ page, screens: ".", size }, action, {
        locator: () => ({ innerText: () => body }),
        evaluate: () => ({ scrollWidth: viewport.width, innerWidth: viewport.width }),
      }, { transaction });
      assert.equal(await look(text), text);
      await assert.rejects(look(text.replace("From:", "To:")));
      await assert.rejects(look(text.replace(transaction.From, account("e"))));
      await assert.rejects(look(text + "\nFrom: " + transaction.From));
      await assert.rejects(look(text + "\n" + account("f")));
    });
  }
}
