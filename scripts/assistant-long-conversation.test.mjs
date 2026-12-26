#!/usr/bin/env node
// A long conversation in Assistant: how often the page lays it out, formats it
// and saves it. Counts of work, not seconds.
import assert from "node:assert/strict";
import test from "node:test";
import { longConversation, openLongConversation } from "./lib/long-conversation-fixture.mjs";

const formatted = frame => frame.evaluate(() => document.querySelectorAll('.agent-msg-body[data-md-painted="1"]').length);

async function open(t, count) {
  const long = await openLongConversation({ messages: longConversation(count) });
  t.after(() => long.close());
  await long.shown();
  return long;
}

test("a longer conversation is not laid out more often", async t => {
  const measured = [];
  for (const count of [40, 1_000]) {
    const { frame, errors } = await open(t, count);
    assert.equal(await frame.locator(".agent-msg").count(), count);
    assert.equal(await frame.locator(".is-newest-reply").count(), 1);
    measured.push(await frame.evaluate(() => window.__work.measured));
    assert.deepEqual(errors, []);
  }
  assert.ok(measured[1] <= measured[0] + 20, `asked for the height ${measured.join(" and ")} times`);
});

test("a reply far above is formatted when the reader comes near it", async t => {
  const { page, frame } = await open(t, 1_000);
  assert.ok(await formatted(frame) <= 60, `${await formatted(frame)} replies were formatted`);
  const second = frame.locator(".agent-msg-agent .agent-msg-body").nth(0);
  assert.equal(await second.locator("strong").count(), 0);
  assert.ok((await second.textContent()).startsWith("Answer 2. Here is **what I found**"), "its words are there");
  // The reader goes to the beginning with the wheel.
  await page.mouse.move(640, 300);
  const atTheBeginning = () => frame.evaluate(() => document.querySelector(".agent-msg-agent").getBoundingClientRect().top > 0);
  for (let turns = 0; !await atTheBeginning(); turns += 1) {
    assert.ok(turns < 200, "the wheel never came to the beginning");
    await page.mouse.wheel(0, -100_000);
  }
  await second.locator("strong").waitFor();
  assert.equal(await second.locator("strong").textContent(), "what I found");
  assert.ok(await formatted(frame) < 150);
});

test("opening Assistant saves nothing that Home has already, and a change is not sent back", async t => {
  const { page, frame, saves } = await open(t, 200);
  const field = frame.locator("#agent-composer-input");
  const saved = async text => {
    await field.fill(text);
    const until = Date.now() + 30_000;
    while (saves.at(-1)?.document.sessions[0].composerDraft.text !== text) {
      assert.ok(Date.now() < until, `${text} was never saved`);
      await page.waitForTimeout(10);
    }
    return saves.at(-1);
  };
  await saved("a");
  const last = await saved("ab");
  assert.equal(last.document.sessions[0].messages.length, 200);
  assert.ok(last.answered < 200, `Home answered with ${last.answered} bytes`);
  // The same Home, opened again: it has all of this.
  await page.reload();
  const again = page.frameLocator("iframe").locator("#agent-composer-input");
  await again.waitFor();
  const reopened = page.frames().find(item => item.url().includes("/apps/assistant/"));
  await reopened.waitForFunction(() => window.__work.savesDue > 0);
  assert.equal(await reopened.evaluate(() => window.__work.saves), 0, "nothing changed, so nothing was saved");
  await again.fill("abc");
  await reopened.waitForFunction(() => window.__work.saves > 0);
  assert.equal(await reopened.evaluate(() => window.__work.saves), 1, "a change is saved");
});
