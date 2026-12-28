import assert from "node:assert/strict";
import test from "node:test";
import { localOffer, openAssistant, until } from "./assistant-page-fixture.mjs";

// What a person wrote, attached or chose in Assistant: it stays theirs until
// they send it or take it away, and a press never means something else.
const chipNames = app => app.frame.locator(".agent-attach-chip-name").allTextContents();
const attach = (app, name) => app.frame.locator("#agent-attach-input")
  .setInputFiles({ name, mimeType: "text/plain", buffer: Buffer.from(`Text of ${name}`) });
const user = (app, text) => app.frame.locator(".agent-msg-user").filter({ hasText: text });
const act = (row, name) => row.getByRole("button", { name, exact: true }).click();
const editor = (app, index) => app.frame.locator(`.agent-msg-user[data-msg-index="${index}"] .agent-msg-edit-input`);
const newChat = app => app.frame.locator("#agent-harness-new-chat").click();

/** The other window took "First" away; this one saves something of its own and joins that. */
async function firstIsDeletedElsewhere(app, other) {
  await act(user(app, "First"), "Delete");
  await app.frame.locator("[data-delete-confirm]").click();
  await app.saved(document => document.sessions[0].messages.length === 3, "one message less");
  await other.chatMenu("First", "Pin");
  await app.saved(document => document.sessions[0].pinned && document.sessions[0].messages.length === 3, "both windows");
}

test("Delete takes the message that stands there, also after another window took one", async t => {
  const app = await openAssistant(t);
  await app.send("First", "Reply 1");
  await app.send("Second", "Reply 2");
  await app.saved(document => document.sessions[0]?.messages.length === 4, "both answers");
  const other = await app.openWindow();
  await user(other, "First").waitFor();
  await firstIsDeletedElsewhere(app, other);

  const top = other.frame.locator(".agent-msg").first(), text = (await top.locator(".agent-msg-body").textContent()).trim();
  assert.equal(text, "Reply 1", "the message that is gone does not stand there any more");
  await act(top, "Delete");
  await other.frame.locator("[data-delete-confirm]").click();
  await app.saved(document => document.sessions[0].messages.length === 2, "one more is gone");
  assert.deepEqual(app.messages(), [["user", "Second"], ["agent", "Reply 2"]]);
  assert.deepEqual(app.errors, []);
});

test("a correction that is being written stays while another window takes a message away", async t => {
  const app = await openAssistant(t);
  await app.send("First", "Reply 1");
  await app.send("Second", "Reply 2");
  await app.saved(document => document.sessions[0]?.messages.length === 4, "both answers");
  const other = await app.openWindow();
  await act(user(other, "Second"), "Edit and resubmit");
  await editor(other, 2).fill("Second, but better");
  await firstIsDeletedElsewhere(app, other);
  await until(async () => await editor(other, 1).count() === 1, "the message moved up with its correction");
  assert.equal(await editor(other, 1).inputValue(), "Second, but better");
  await other.frame.getByRole("button", { name: /^Save & submit/ }).click();
  await other.frame.locator(".agent-msg-agent").filter({ hasText: "Reply 3" }).waitFor({ state: "attached" });
  assert.deepEqual(await other.questions(), ["Second, but better"]);
  assert.equal(app.sent(3).at(-1).content, "Second, but better");
  assert.deepEqual(app.errors, []);
});

test("Cancel closes one correction and keeps the other, also through another chat and a reload", async t => {
  const app = await openAssistant(t);
  await app.send("First", "Reply 1");
  await app.send("Second", "Reply 2");
  await act(user(app, "First"), "Edit and resubmit");
  await editor(app, 0).fill("A long correction");
  await act(user(app, "Second"), "Edit and resubmit");
  await app.frame.locator('.agent-msg-user[data-msg-index="2"]').getByRole("button", { name: "Cancel", exact: true }).click();
  assert.equal(await editor(app, 2).count(), 0);
  assert.equal(await editor(app, 0).inputValue(), "A long correction");
  assert.equal((await user(app, "Second").locator(".agent-msg-user-text").textContent()).trim(), "Second");

  // Another chat, another message that goes, and a reload redraw the messages.
  await newChat(app);
  await app.rows.filter({ hasText: "First" }).click();
  assert.equal(await editor(app, 0).inputValue(), "A long correction");
  await act(app.frame.locator('.agent-msg-agent[data-msg-index="3"]'), "Delete");
  await app.frame.locator("[data-delete-confirm]").click();
  await until(async () => (await app.answers()).length === 1, "the last answer is gone");
  assert.equal(await editor(app, 0).inputValue(), "A long correction");
  await app.saved(document => document.sessions.some(session => session.messages.length === 3), "three messages");
  await app.reload();
  assert.equal(await editor(app, 0).inputValue(), "A long correction");
  // It is saved while it is written, like the field below.
  await editor(app, 0).fill("A longer correction");
  await app.saved(document => document.sessions.some(session => Object.values(session.edits || {}).includes("A longer correction")), "the correction");

  // A correction is over when the person says so.
  await app.frame.locator('.agent-msg-user[data-msg-index="0"]').getByRole("button", { name: "Cancel", exact: true }).click();
  await newChat(app);
  await app.rows.filter({ hasText: "First" }).click();
  await until(async () => (await app.questions()).length === 2, "both questions");
  assert.equal(await app.frame.locator(".agent-msg-edit-input").count(), 0);
  assert.deepEqual(app.errors, []);
});

test("a correction whose message goes returns to the field", async t => {
  const app = await openAssistant(t);
  await app.send("First", "Reply 1");
  await app.send("Second", "Reply 2");
  await act(user(app, "Second"), "Edit and resubmit");
  await editor(app, 2).fill("Half a thought");
  await act(user(app, "First"), "Edit and resubmit");
  await editor(app, 0).fill("First again");
  await app.frame.getByRole("button", { name: "Save & submit (removes 2 later messages)", exact: true }).click();
  await app.frame.locator(".agent-msg-agent").filter({ hasText: "Reply 3" }).waitFor({ state: "attached" });
  assert.deepEqual(await app.questions(), ["First again"]);
  assert.equal(await app.composer.inputValue(), "Half a thought");
  assert.deepEqual(app.errors, []);
});

test("Save & submit removes no message that came after the button said how many", async t => {
  const app = await openAssistant(t);
  await app.send("First", "Reply 1");
  await act(user(app, "First"), "Edit and resubmit");
  await editor(app, 0).fill("First again");
  await app.send("Second", "Reply 2");
  await app.frame.getByRole("button", { name: "Save & submit", exact: true }).click();
  const save = app.frame.getByRole("button", { name: "Save & submit (removes 2 later messages)", exact: true });
  await save.waitFor();
  assert.equal(app.creates.length, 2);
  await save.click();
  await app.frame.locator(".agent-msg-agent").filter({ hasText: "Reply 3" }).waitFor({ state: "attached" });
  assert.deepEqual(await app.questions(), ["First again"]);
  assert.deepEqual(app.errors, []);
});

test("Regenerate removes no message that came after its question", async t => {
  const app = await openAssistant(t);
  await app.send("First", "Reply 1");
  await app.send("Second", "Reply 2");
  await act(app.frame.locator('.agent-msg-agent[data-msg-index="1"]'), "Regenerate reply");
  await app.frame.getByText("Regenerate this reply? This removes 2 later messages.", { exact: true }).waitFor();
  await app.send("Third", "Reply 3");
  assert.equal(await app.frame.locator("[data-regenerate-confirm]").count(), 0, "the old question is closed");
  assert.deepEqual(await app.questions(), ["First", "Second", "Third"]);
  assert.deepEqual(app.errors, []);
});

test("a reply whose question was deleted takes no other reply away without a word", async t => {
  const app = await openAssistant(t);
  await app.send("First", "Reply 1");
  await app.send("Second", "Reply 2");
  const remove = async row => { await act(row, "Delete"); await app.frame.locator("[data-delete-confirm]").click(); };
  const reply = text => app.frame.locator(".agent-msg-agent").filter({ hasText: text });
  const again = row => act(row, "Regenerate reply");
  await remove(user(app, "Second"));
  await until(async () => (await app.questions()).length === 1, "one question is left");
  await again(reply("Reply 2"));
  await app.frame.getByText("This reply may belong to another question. Answer the one above it instead? This removes 2 later messages.", { exact: true }).waitFor();
  assert.equal(app.creates.length, 2);
  assert.deepEqual(await app.answers(), ["Reply 1", "Reply 2"]);
  // The same words when another reply stands right under the question.
  await remove(reply("Reply 1"));
  await until(async () => (await app.answers()).length === 1, "one reply is left");
  await act(user(app, "First"), "Edit and resubmit");
  await app.frame.getByRole("button", { name: "Save & submit (removes 1 later message)", exact: true }).waitFor();
  await app.frame.getByRole("button", { name: "Cancel", exact: true }).click();
  // Without any question above it, the page says why nothing happens.
  await remove(user(app, "First"));
  await until(async () => (await app.questions()).length === 0, "no question is left");
  await again(reply("Reply 2"));
  await app.status.filter({ hasText: "The question of this reply is gone. Ask it again below." }).waitFor();
  assert.deepEqual(await app.answers(), ["Reply 2"]);
  assert.deepEqual(app.errors, []);
});

test("the reply to a question that waited is known as its own", async t => {
  const app = await openAssistant(t);
  app.ctl.hold = "silent";
  await app.send("First");
  await until(() => app.creates.length === 1, "the first question is asked");
  await app.send("Second");
  app.ctl.hold = false;
  await app.frame.locator(".agent-msg-agent").filter({ hasText: "Reply 2" }).waitFor({ state: "attached" });
  await app.idle();
  await act(app.frame.locator('.agent-msg-agent[data-msg-index="3"]'), "Regenerate reply");
  await app.frame.locator(".agent-msg-agent").filter({ hasText: "Reply 3" }).waitFor({ state: "attached" });
  assert.deepEqual(await app.questions(), ["First", "Second"]);
  assert.deepEqual(app.errors, []);
});

test("a correction that another window changed stands here as it is now", async t => {
  const app = await openAssistant(t);
  await app.send("First", "Reply 1");
  await act(user(app, "First"), "Edit and resubmit");
  await editor(app, 0).fill("Half a thought");
  const kept = text => app.saved(document => Object.values(document.sessions[0]?.edits || {}).includes(text), text);
  await kept("Half a thought");
  const other = await app.openWindow();
  assert.equal(await editor(other, 0).inputValue(), "Half a thought");
  await editor(other, 0).fill("The whole thought");
  await kept("The whole thought");
  await app.chatMenu("First", "Pin");
  await app.saved(document => document.sessions[0].pinned, "both windows");
  await until(async () => await editor(app, 0).inputValue() === "The whole thought", "the newer words");
  await app.frame.getByRole("button", { name: "Save & submit", exact: true }).click();
  await app.frame.locator(".agent-msg-agent").filter({ hasText: "Reply 2" }).waitFor({ state: "attached" });
  assert.equal(app.sent(2).at(-1).content, "The whole thought");
  assert.deepEqual(app.errors, []);
});

test("an answer that grows stays in sight when a correction is cancelled", async t => {
  const app = await openAssistant(t);
  await app.send("First", "Reply 1");
  await app.send("Second", "Reply 2");
  await act(user(app, "First"), "Edit and resubmit");
  await editor(app, 0).fill("First, but better");
  await act(user(app, "Second"), "Edit and resubmit");
  app.ctl.hold = true;
  await app.send("Third");
  const growing = app.frame.locator(".agent-msg-agent.is-streaming");
  await growing.filter({ hasText: "Repl" }).waitFor({ state: "attached" });
  await app.frame.locator('.agent-msg-user[data-msg-index="2"]').getByRole("button", { name: "Cancel", exact: true }).click();
  assert.equal(await editor(app, 2).count(), 0);
  assert.equal(await growing.count(), 1, "Cancel took the answer away");
  assert.equal(await editor(app, 0).inputValue(), "First, but better");
  app.ctl.hold = false;
  await app.idle();
  assert.deepEqual(await app.answers(), ["Reply 1", "Reply 2", "Reply 3"]);
  assert.equal(await editor(app, 0).inputValue(), "First, but better");
  assert.deepEqual(app.errors, []);
});

test("Remove takes one attachment, also when the draft is from before a reload", async t => {
  const app = await openAssistant(t);
  await app.send("First", "Reply 1");
  await attach(app, "lease.txt");
  await app.saved(document => document.composerDraft?.parts?.length === 1, "the first file");
  await app.reload();
  await attach(app, "letter.txt");
  await until(async () => (await chipNames(app)).length === 2, "both files");
  await app.frame.getByRole("button", { name: "letter.txt" }).first().click();
  assert.equal(await app.frame.locator("[data-paste-body]").inputValue(), "Text of letter.txt");
  await app.frame.locator("[data-paste-close]").click();
  await act(app.frame.locator("[data-agent-attachments]"), "Remove letter.txt");
  assert.deepEqual(await chipNames(app), ["lease.txt"]);
  assert.deepEqual(app.errors, []);
});

test("two files that an earlier Assistant saved under one name are two again", async t => {
  const part = name => ({ id: "att-1", kind: "file", name, title: name, text: `Text of ${name}` });
  const app = await openAssistant(t, { sessions: [{ id: "s-1", title: "First", group: "Today", messages: [],
    composerDraft: { text: "", parts: [part("lease.txt"), part("letter.txt")] } }] });
  await until(async () => (await chipNames(app)).length === 2, "both files");
  await act(app.frame.locator("[data-agent-attachments]"), "Remove letter.txt");
  assert.deepEqual(await chipNames(app), ["lease.txt"]);
  assert.deepEqual(app.errors, []);
});

test("what is written before the first chat stays when a new chat is opened", async t => {
  const app = await openAssistant(t);
  await app.composer.fill("Dear landlord");
  await attach(app, "lease.txt");
  await until(async () => (await chipNames(app)).length === 1, "the file");
  await newChat(app);
  await until(async () => await app.composer.inputValue() === "", "an empty chat");
  assert.deepEqual(await chipNames(app), []);
  assert.equal(await app.rows.count(), 2);
  await app.rows.nth(1).click();
  assert.equal(await app.composer.inputValue(), "Dear landlord");
  assert.deepEqual(await chipNames(app), ["lease.txt"]);
  await app.send("Dear landlord, hello", "Reply 1");
  assert.match(app.sent(1).at(-1).content, /Text of lease\.txt/);

  // The same after the last chat was deleted.
  for (let left = await app.rows.count(); left; left -= 1) {
    await app.chatMenu((await app.rows.first().textContent()).trim(), "Delete");
    await app.frame.locator('[data-session-action="delete-confirm"]').click();
    await until(async () => await app.rows.count() === left - 1, "a chat less");
  }
  await app.composer.fill("Another letter");
  await app.saved(document => document.sessions.some(session => session.composerDraft?.text === "Another letter"), "the draft has a chat");
  assert.equal(await app.rows.count(), 1, "and the list shows it");
  await newChat(app);
  await app.rows.nth(1).click();
  assert.equal(await app.composer.inputValue(), "Another letter");
  assert.deepEqual(app.errors, []);
});

test("short words typed before a long pasted text stay in sight, and go when they are taken away", async t => {
  const app = await openAssistant(t);
  await app.composer.fill("Translate this into French");
  await app.paste("A long line of the text.\n".repeat(500));
  assert.deepEqual(await chipNames(app), ["Translate this into French", "A long line of the text."]);
  const chips = app.frame.locator("[data-agent-attachments]");
  await act(chips, "Remove A long line of the text.");
  assert.deepEqual(await chipNames(app), ["Translate this into French"]);
  // They can be changed, too.
  await app.frame.locator(".agent-attach-chip-main").click();
  await app.frame.locator("[data-paste-body]").fill("Answer in French");
  await app.frame.locator("[data-paste-save]").click();
  assert.deepEqual(await chipNames(app), ["Answer in French"]);
  await act(chips, "Remove Answer in French");
  await app.send("What is a lease?", "Reply 1");
  assert.equal(app.sent(1).at(-1).content, "What is a lease?");
  assert.deepEqual(app.errors, []);
});

test("every model and every action of the menu can be reached on a low screen", async t => {
  const app = await openAssistant(t);
  const offers = [localOffer, ...Array.from({ length: 14 }, (_, n) => ({ ...localOffer, id: `offer:more-${n}`, title: `Model ${n}` }))];
  await app.page.route("**/offers_list", route => route.fulfill({ json: { offers }, headers: { "access-control-allow-origin": "null" } }));
  await app.page.setViewportSize({ width: 740, height: 360 });
  await app.reload();
  await app.frame.locator("#agent-model-picker").click();
  const menu = app.frame.locator("#agent-model-menu"), last = menu.getByRole("option", { name: /^Model 13/ });
  const inside = async (what, label) => {
    const box = await what.boundingBox();
    assert.ok(box && box.y >= 0 && box.y + box.height <= 360, `${label} is on the screen: ${JSON.stringify(box)}`);
  };
  await until(async () => await last.count() === 1, "the models");
  await inside(menu, "the menu");
  await app.page.keyboard.press("End");
  await inside(last, "the last model");
  await app.page.keyboard.press("Home");
  await inside(menu.getByRole("option").first(), "the first model");
  const manage = menu.getByRole("button", { name: "Manage models", exact: true });
  await menu.hover();
  await app.page.mouse.wheel(0, 5000);
  await until(async () => { const box = await manage.boundingBox(); return box.y + box.height <= 360; }, "the wheel reaches the last action");
  assert.deepEqual(app.errors, []);
});
