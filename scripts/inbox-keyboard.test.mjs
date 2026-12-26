import assert from "node:assert/strict";
import test from "node:test";
import { runtimeView } from "./lib/wallet-runtime-browser.mjs";

// Inbox with the keyboard, in the real page. Only Home's answers are a fixture.
const request = (name, created_at, body = `"${name}" wants to read your notes.`) => ({
  id: `capability-request:${name}`, kind: "capability_request", source_app: name, severity: "attention", read: true,
  title: `"${name}" asks to read your notes`, body, created_at,
  action_ref: { app: "inbox", action_id: `capability-approve-request:${name}` },
});

for (const presentation of ["rail", "window"]) {
  test(`${presentation}: the focus stays on the button of its request when Inbox draws again`, async (t) => {
    const { page, frame, state } = await runtimeView(t, "inbox", { presentation, entries: [request("notes", 10)] });
    const approve = (name) => frame.locator(`[data-action-id="capability-approve-request:${name}"]`);
    const change = async (entries) => {
      state.entries = entries;
      const old = await frame.locator("#entry-rows > *").first().elementHandle();
      await page.evaluate(() => document.querySelector("#app").contentWindow
        .postMessage({ type: "elastos:runtime-events", events: [{ kind: "inbox.changed", scope: "inbox" }] }, "*"));
      await old.waitForElementState("hidden");
    };
    const focused = () => frame.locator("body").evaluate(() => document.activeElement?.dataset.actionId || "");
    await approve("notes").focus();
    await change([request("stranger", 20), request("notes", 10)]);
    assert.equal(await focused(), "capability-approve-request:notes");

    // A request that now asks for something else has to be chosen again.
    await change([request("stranger", 20), request("notes", 10, '"notes" wants to change your notes.')]);
    assert.equal(await focused(), "");

    // Neither has another request the focus when the first one ended.
    await approve("notes").focus();
    await change([request("stranger", 20)]);
    assert.equal(await focused(), "");
  });
}

test("Inbox takes no focus from the place where the person types", async (t) => {
  const { page, frame, state } = await runtimeView(t, "inbox", { presentation: "window", entries: [request("notes", 10)] });
  await page.evaluate(() => { document.body.prepend(document.createElement("textarea")); });
  await frame.locator("#entry-rows > *").first().click();
  await frame.locator('[data-action-id="capability-approve-request:notes"]').focus();
  await page.locator("textarea").click();
  await page.keyboard.type("Hello");
  state.entries = [request("stranger", 20), request("notes", 10)];
  await page.evaluate(() => document.querySelector("#app").contentWindow
    .postMessage({ type: "elastos:runtime-events", events: [{ kind: "inbox.changed", scope: "inbox" }] }, "*"));
  await frame.locator("#entry-rows > *").nth(1).waitFor();
  await page.keyboard.type(" Anna");
  assert.equal(await page.locator("textarea").inputValue(), "Hello Anna");
});
