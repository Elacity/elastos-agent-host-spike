import assert from "node:assert/strict";
import test from "node:test";
import { openAssistant, until } from "./assistant-page-fixture.mjs";

// Every answer has a chat of its own: the one that asked for it.
const NIGHT = "Good night in Portuguese is boa noite.";
const COLOUR = "The colour in the middle of a daisy is yellow.";
const RIVER = "The longest river in Europe is the Volga.";
const reply = n => [NIGHT, COLOUR, RIVER][n - 1] ?? `Reply ${n}`;
const half = text => text.slice(0, Math.ceil(text.length / 2)).trim();

const chat = (window, title) => window.rows.filter({ hasText: title }).click();
const newChat = window => window.frame.locator("#agent-harness-new-chat").click();
/** What Home tells the Assistant page when the person goes to the desktop and
    comes back. */
const tell = (window, message) => window.page.evaluate(message =>
  document.querySelector("iframe").contentWindow.postMessage(message, "*"), message);
const leave = async window => {
  await tell(window, { type: "home-agent:close" });
  await window.frame.locator('#agent-harness[aria-hidden="true"]').waitFor({ state: "attached" });
};
const comeBack = async window => {
  await tell(window, { type: "home-agent:open" });
  await tell(window, { type: "home-agent:shelf-handover", on: true });
  await window.frame.locator('#agent-harness.is-visible[aria-hidden="false"]').waitFor({ state: "attached" });
};
const shown = (window, texts, label) =>
  until(async () => JSON.stringify(await window.answers()) === JSON.stringify(texts), label)
    .catch(async error => assert.deepEqual(await window.answers(), texts, `${label} (${error.message})`));
/** The saved words of every chat, by its first question. */
const kept = document => Object.fromEntries(document.sessions.filter(session => session.messages[0]?.role === "user")
  .map(session => [session.messages[0].text, session.messages.slice(1).map(message => message.text)]));
const unfinished = document => document.sessions.flatMap(session => session.messages).filter(message => message.partial).map(message => message.text);
const savedAs = async (app, chats, label) => {
  const same = document => assert.deepEqual(kept(document), chats, label);
  await app.saved(document => { try { same(document); return true; } catch { return false; } }, label).catch(() => same(app.document()));
};

test("a finished answer stays in its chat when the person goes on in another one", async t => {
  const app = await openAssistant(t, { reply });
  await app.send("Good night?", NIGHT);
  await newChat(app);
  await app.send("Which colour?", COLOUR);
  await chat(app, "Good night?");
  await shown(app, [NIGHT], "the first chat shows its answer");
  await leave(app);
  await comeBack(app);
  await shown(app, [NIGHT], "the first chat still shows its answer");
  // A third chat and back again, so that every chat was left after its answer.
  await newChat(app);
  await app.send("Which river?", RIVER);
  await chat(app, "Which colour?");
  await shown(app, [COLOUR], "the second chat shows its answer");
  await leave(app);
  await comeBack(app);

  const all = { "Good night?": [NIGHT], "Which colour?": [COLOUR], "Which river?": [RIVER] };
  await savedAs(app, all, "every chat keeps its own answer");
  await app.reload();
  for (const [question, answers] of Object.entries(all)) {
    await chat(app, question);
    await shown(app, answers, `${question} after a reload`);
  }
  await savedAs(app, all, "every chat keeps its own answer after a reload");
  assert.deepEqual(unfinished(app.document()), [], "a finished answer stays finished");
  assert.equal(app.creates.length, 3);
  assert.deepEqual(app.errors, []);
});

test("an answer that still grows stays in its chat while the person goes elsewhere", async t => {
  const app = await openAssistant(t, { reply });
  await app.send("Good night?", NIGHT);
  await newChat(app);
  app.ctl.hold = true;
  await app.send("Which colour?");
  await shown(app, [half(COLOUR)], "the second answer grows");

  // Into the other chat, to the desktop and back: each chat has its own words.
  await chat(app, "Good night?");
  await shown(app, [NIGHT], "the first chat shows its answer");
  await savedAs(app, { "Good night?": [NIGHT], "Which colour?": [half(COLOUR)] }, "the words so far are in their chat");
  await leave(app);
  await comeBack(app);
  await shown(app, [NIGHT], "the first chat still shows its answer");

  // A third answer grows next to the open one, and the page is loaded again.
  await newChat(app);
  await app.send("Which river?");
  await shown(app, [half(RIVER)], "the third answer grows");
  await app.saved(document => document.sessions[0]?.lastTurn?.providerRunId === "run:3", "the third run");
  await app.reload();
  await until(async () => (await app.answers()).includes(half(RIVER)), "the third answer goes on");
  await chat(app, "Good night?");
  await shown(app, [NIGHT], "the first chat after a reload");
  await savedAs(app, { "Good night?": [NIGHT], "Which colour?": [half(COLOUR)], "Which river?": [half(RIVER)] },
    "three chats, each with its own words");

  // The person signs out: Home takes the page away. After the next sign-in it starts anew.
  await chat(app, "Which colour?");
  await until(async () => (await app.answers()).includes(half(COLOUR)), "the second answer goes on");
  await app.page.evaluate(() => {
    const room = document.querySelector("iframe"), route = room.src;
    room.contentWindow.postMessage({ type: "home-agent:close" }, "*");
    room.removeAttribute("src");
    setTimeout(() => { room.src = route; }, 100);
  });
  await app.frame.locator(".agent-harness-session-title").first().waitFor();
  app.ctl.hold = false;
  const all = { "Good night?": [NIGHT], "Which colour?": [COLOUR], "Which river?": [RIVER] };
  for (const [question, answers] of Object.entries(all)) {
    await chat(app, question);
    await until(async () => (await app.answers()).includes(answers[0]), `${question} is answered`);
    await app.idle();
    await shown(app, answers, `${question} after the next sign-in`);
  }
  await savedAs(app, all, "every chat has its whole answer");
  assert.deepEqual(unfinished(app.document()), []);
  assert.equal(app.creates.length, 3, "no question is asked twice");
  assert.deepEqual(app.errors, []);
});

test("the words so far are saved although Home has put the room out of sight", async t => {
  const app = await openAssistant(t, { reply });
  app.ctl.hold = true;
  await app.send("Good night?");
  await shown(app, [half(NIGHT)], "the answer grows");
  // Back on a phone hides the room at once. A hidden page draws no frame.
  const room = app.page.locator("iframe");
  await room.evaluate(frame => { frame.style.display = "none"; });
  const page = app.page.frames().find(frame => frame.url().includes("/apps/assistant/"));
  const draws = () => page.evaluate(() => Promise.race([
    new Promise(done => requestAnimationFrame(() => done(true))), new Promise(done => setTimeout(() => done(false), 300))]));
  await until(async () => !(await draws()), "the room is out of sight");
  await tell(app, { type: "home-agent:close" });
  await savedAs(app, { "Good night?": [half(NIGHT)] }, "the words so far");

  app.ctl.hold = false;
  await room.evaluate(frame => { frame.style.display = ""; });
  await comeBack(app);
  await until(async () => (await app.answers()).includes(NIGHT), "the answer goes on");
  await app.idle();
  await shown(app, [NIGHT], "one answer");
  await savedAs(app, { "Good night?": [NIGHT] }, "one whole answer");
  assert.deepEqual(app.errors, []);
});

test("each of two windows writes into the chat it shows", async t => {
  const app = await openAssistant(t, { reply });
  await app.send("Good night?", NIGHT);
  await app.saved(document => kept(document)["Good night?"]?.length === 1, "the first answer");
  const phone = await app.openWindow();
  await newChat(phone);
  await phone.send("Which colour?", COLOUR);
  await app.saved(document => kept(document)["Which colour?"]?.length === 1, "the answer in the second window");

  // The first window saves after the second one and stays in its chat.
  await app.send("And a river?", RIVER);
  await app.saved(document => kept(document)["Which colour?"] && kept(document)["Good night?"].length === 3, "both windows");
  await app.send("And then?", "Reply 4");
  await savedAs(app, { "Good night?": [NIGHT, "And a river?", RIVER, "And then?", "Reply 4"], "Which colour?": [COLOUR] },
    "each chat has its own answers");
  assert.deepEqual(app.errors, []);
});

test("a window whose chat was deleted in another window shows the chat it writes into", async t => {
  const app = await openAssistant(t, { reply });
  await app.send("Good night?", NIGHT);
  await newChat(app);
  await app.send("Which colour?", COLOUR);
  await app.saved(document => kept(document)["Which colour?"]?.length === 1, "both answers");
  const phone = await app.openWindow();
  await phone.chatMenu("Which colour?", "Delete");
  // Where the menu asks first, it is pressed again.
  const sure = phone.frame.locator('[data-session-action="delete-confirm"]');
  if (await sure.count()) await sure.click();
  await app.saved(document => !kept(document)["Which colour?"], "the chat is deleted");

  // Something else is saved here, which joins what the other window did.
  await app.chatMenu("Good night?", "Pin");
  await app.saved(document => document.sessions.some(session => session.pinned), "both windows");
  await shown(app, [NIGHT], "the chat that is left");
  assert.deepEqual(await app.questions(), ["Good night?"]);
  await app.send("And a river?", RIVER);
  await savedAs(app, { "Good night?": [NIGHT, "And a river?", RIVER] }, "the answer is in the chat that shows it");
  assert.deepEqual(app.errors, []);
});

test("an answer finds its chat after another window's save was joined", async t => {
  const app = await openAssistant(t, { reply });
  const phone = await app.openWindow();
  let name;
  app.ctl.named = new Promise(done => { name = done; });
  t.after(() => name());
  await app.send("Good night?");
  await until(() => app.creates.length === 1, "the question is sent");
  await newChat(app);
  await app.saved(document => kept(document)["Good night?"], "the question");

  // The other window saves; this one joins that before Home names the run.
  app.ctl.named = null;
  await phone.send("Which colour?", COLOUR);
  await app.saved(document => kept(document)["Which colour?"]?.length === 1, "the other window");
  await app.chatMenu("Good night?", "Pin");
  await app.saved(document => document.sessions.find(session => session.title === "Good night?")?.pinned && kept(document)["Which colour?"], "both windows");
  name();
  await app.saved(document => document.sessions.find(session => session.title === "Good night?")?.lastTurn?.providerRunId === "run:1", "the run of the question");
  await chat(app, "Good night?");
  await shown(app, [NIGHT], "the answer is in its chat");
  await app.saved(document => kept(document)["Good night?"]?.[0] === NIGHT, "the answer is saved in its chat");
  assert.deepEqual(app.errors, []);
});

/** The other window pins the chat; then this window saves a draft. Its save waits
    for the answer, or it has already joined what the other window did. */
async function bothWindowsSave(app, phone) {
  await phone.chatMenu("Good night?", "Pin");
  await app.saved(document => document.sessions.some(session => session.pinned), "the other window");
  await app.composer.fill("A draft");
  const waits = app.frame.locator("#assistant-workspace-notice").filter({ hasText: "Finish the current run" });
  await until(async () => app.document().composerDraft?.text === "A draft" || await waits.count() > 0, "this window saves");
}

test("an answer that goes on after a reload is saved together with what another window did", async t => {
  const app = await openAssistant(t, { reply });
  app.ctl.hold = true;
  await app.send("Good night?");
  await shown(app, [half(NIGHT)], "the answer grows");
  await app.saved(document => document.sessions[0]?.lastTurn?.providerRunId === "run:1", "the run");
  const phone = await app.openWindow();
  await newChat(phone);

  // This window opens again. The other one saves before Home says how the run stands.
  let go;
  const asked = new Promise(done => { go = done; });
  t.after(() => go());
  await app.page.route("**/runs_get", async route => { await asked; await route.continue(); });
  await app.reload();
  // Assistant opens the chat that was open last, here or in the other window. This is about the one with the answer.
  await app.rows.filter({ hasText: "Good night?" }).click();
  await bothWindowsSave(app, phone);
  app.ctl.hold = false;
  go();
  await until(async () => (await app.answers()).includes(NIGHT), "the answer goes on");
  await app.idle();
  await savedAs(app, { "Good night?": [NIGHT] }, "the whole answer is saved");
  assert.ok(app.document().sessions.some(session => session.pinned), "and so is what the other window did");
  assert.deepEqual(app.errors, []);
});

test("the words of an answer that breaks off are saved together with what another window did", async t => {
  const app = await openAssistant(t, { reply });
  // The other window has a chat of its own open, so it never reads this answer.
  const phone = await app.openWindow();
  await newChat(phone);
  await app.saved(document => document.sessions.length === 1, "the chat of the other window");
  await newChat(app);
  await app.saved(document => document.sessions.length === 2, "the chat of this window");
  app.ctl.hold = true;
  await app.send("Good night?");
  await shown(app, [half(NIGHT)], "the answer grows");
  const own = document => document.sessions.find(session => session.messages.length);
  await app.saved(document => own(document)?.lastTurn?.providerRunId === "run:1", "the run");
  // The other window learns of this chat when it saves. A new chat next to an empty
  // one changes nothing and is not saved, so it writes a draft and takes it back.
  await phone.composer.fill("A note");
  await phone.rows.filter({ hasText: "Good night?" }).waitFor();
  await app.saved(document => document.composerDraft?.text === "A note", "the draft of the other window");
  await phone.composer.fill("");
  await app.saved(document => !document.composerDraft?.text, "the draft is gone again");

  // Home could not stop the answer, so it goes on until the connection is lost.
  await app.page.route("**/runs_cancel", route => route.fulfill({ status: 500, json: { code: "fixture" }, headers: { "access-control-allow-origin": "null" } }));
  await app.frame.getByRole("button", { name: "Stop", exact: true }).click();
  await app.status.filter({ hasText: "Run status unavailable" }).waitFor();
  await bothWindowsSave(app, phone);
  await app.page.route("**/runs_events", route => route.abort());
  await app.idle();
  await savedAs(app, { "Good night?": [half(NIGHT)] }, "the words so far are saved");
  assert.ok(app.document().sessions.some(session => session.pinned), "and so is what the other window did");
  assert.deepEqual(app.errors, []);
});

/** A blank chat that both windows have open. */
const blankChat = { id: "s-blank", title: "New chat", group: "Today", messages: [] };
/** The saved conversation of the chat with this id. */
const talk = (app, id) => app.document().sessions.find(session => session.id === id)?.messages.map(message => message.text);

test("a window that shows the same chat follows the question that another window asked in it", async t => {
  const app = await openAssistant(t, { reply, sessions: [blankChat] });
  const phone = await app.openWindow();
  // The last step of an answer, which sends the question that waits, comes when
  // the page has nothing else to do. Here a save comes first.
  await phone.page.frames().find(frame => frame.url().includes("/apps/assistant/"))
    .evaluate(() => { window.requestIdleCallback = step => setTimeout(step, 2000); });
  app.ctl.hold = true;
  // Both windows have saved what they changed by opening, and this one knows it.
  await app.composer.fill("Good night?");
  await app.saved(document => document.composerDraft?.text === "Good night?", "the draft");
  await app.send("Good night?");
  await shown(app, [half(NIGHT)], "the answer grows");
  await app.saved(document => document.sessions[0].lastTurn?.providerRunId === "run:1", "the run");

  // What is written here is saved, and that brings what the other window did.
  await phone.composer.fill("Which colour?");
  await shown(phone, [half(NIGHT)], "the other window reads along");
  assert.deepEqual(await phone.questions(), ["Good night?"]);
  assert.equal(await phone.status.textContent(), "");
  await phone.composer.press("Enter");
  await phone.frame.locator(".agent-queue-item", { hasText: "Which colour?" }).waitFor();
  assert.equal(app.creates.length, 1, "the next question waits for the end of this answer");

  // This window reads the end after the other one has saved it.
  let go;
  const saved = new Promise(done => { go = done; });
  t.after(() => go());
  await phone.page.route("**/runs_events", async route => { await saved; await route.continue(); });
  app.ctl.hold = false;
  await shown(app, [NIGHT], "the whole answer");
  await app.saved(document => document.sessions[0].lastTurn?.state === "completed", "the whole answer");
  go();
  await shown(phone, [NIGHT, COLOUR], "both answers");
  await phone.idle();
  await app.saved(document => document.sessions.some(session => session.messages.length === 4), "both answers");
  // One answer that two windows read is one answer, and no conflict.
  await app.composer.fill("A draft");
  await app.saved(document => document.composerDraft?.text === "A draft", "the first window");
  assert.deepEqual(app.document().sessions.map(session => session.messages.map(message => message.text)),
    [["Good night?", NIGHT, "Which colour?", COLOUR]]);
  await shown(app, [NIGHT, COLOUR], "the first window has both");
  assert.equal(new Set(app.document().usageTurns.map(turn => turn.run)).size, app.document().usageTurns.length, "each answer is counted once");
  assert.deepEqual(app.errors, []);
});

test("an open editor keeps its text when another window goes on in the same chat", async t => {
  const app = await openAssistant(t, { reply });
  await app.send("Good night?", NIGHT);
  await app.saved(document => kept(document)["Good night?"]?.length === 1, "the first answer");
  const phone = await app.openWindow();
  await phone.frame.locator(".agent-msg-user").hover();
  await phone.frame.locator("[data-edit-message]").click();
  const editor = phone.frame.locator(".agent-msg-edit-input");
  await editor.fill("Good night, in Danish?");
  await app.send("Which colour?", COLOUR);
  await app.saved(document => document.sessions[0].messages.length === 4, "the second answer");
  await phone.composer.fill("A draft");
  await until(async () => (await phone.answers()).includes(COLOUR), "the other window shows it");
  assert.equal(await editor.inputValue(), "Good night, in Danish?");
  assert.deepEqual(app.errors, []);
});

/** Two long chats. The reader is in the middle of the first one. */
const longChat = (id, count = 12) => ({ id, title: `${id} 0`, group: "Today", messages: Array.from({ length: count }, (_, i) => [
  { id: `${id}-q${i}`, role: "user", text: `${id} ${i}`, modelText: `${id} ${i}` },
  { id: `${id}-a${i}`, role: "agent", text: `Answer ${i} of ${id}. ${"Many words. ".repeat(40)}` }]).flat() });
async function editMessage(window, text, typed) {
  const row = window.frame.locator(".agent-msg-user").filter({ hasText: text }).first();
  await row.scrollIntoViewIfNeeded();
  await row.hover();
  await row.locator("[data-edit-message]").click();
  const editor = window.frame.locator(".agent-msg-edit-input");
  await editor.waitFor();
  if (typed) await editor.fill(typed);
  return editor;
}
const removeChat = async (window, title) => {
  await window.chatMenu(title, "Delete");
  const sure = window.frame.locator('[data-session-action="delete-confirm"]');
  if (await sure.count()) await sure.click();
};
/** What this window saves waits until the answer is called, so that the other window is first. An edit is saved by itself
 * after a moment, and whoever has it before the message goes shows it as well. */
const keepBack = async (t, window) => {
  let save;
  const saving = new Promise(done => { save = done; });
  t.after(() => save());
  await window.page.route("**/workspace-v2*", async route => { if (route.request().method() === "PUT") await saving; await route.fallback(); });
  return save;
};
const removeMessage = async (window, text, nth = 0) => {
  const row = window.frame.locator(".agent-msg-user").filter({ hasText: text }).nth(nth);
  await row.scrollIntoViewIfNeeded();
  await row.hover();
  await row.locator("[data-delete-message]").click();
  await row.locator("[data-delete-confirm]").click();
};

test("an edit of a chat that another window deletes never opens in another chat", async t => {
  const app = await openAssistant(t, { sessions: [longChat("River"), longChat("Colour")] });
  const colours = longChat("Colour").messages.map(message => message.text);
  for (const typed of [null, "Which river, in Danish?"]) {
    const river = typed ? "Lake 0" : "River 0";
    if (typed) {
      await newChat(app);
      await app.send("Lake 0", "Reply 1");
      await app.saved(document => document.sessions.some(session => session.messages.length === 2), "the answer");
    }
    // An open edit is saved with its chat. Whoever deletes the chat there has it before them.
    const words = document => document.sessions.some(session => Object.values(session.edits || {}).includes(typed));
    let phone = typed ? null : await app.openWindow();
    await editMessage(app, river, typed);
    if (typed) {
      await app.saved(words, "the edit");
      phone = await app.openWindow();
    } else {
      // The person reads on, far from the end.
      const top = () => app.frame.locator("#agent-harness-stream").evaluate(el => el.scrollTop);
      const before = await top();
      await app.page.mouse.wheel(0, 200);
      await until(async () => await top() > before, "the chat is scrolled");
      await new Promise(done => setTimeout(done, 400));
    }
    await removeChat(phone, river);
    await app.saved(document => !document.sessions.some(session => session.title === river), "the chat is deleted");
    await app.chatMenu("Colour 0", typed ? "Unpin" : "Pin");
    await app.saved(document => Boolean(document.sessions.find(session => session.id === "Colour")?.pinned) === !typed, "both windows");
    assert.equal(await app.frame.locator("[data-edit-form]").count(), 0, "no message of another chat is being edited");
    await until(async () => await app.composer.inputValue() === (typed ?? ""), "the words of the person stand in the field");
    if (typed) {
      // A chat of their own: neither chat got them.
      await app.saved(document => document.sessions.some(session => !session.messages.length && session.composerDraft?.text === typed), "the words");
      assert.deepEqual(await app.questions(), []);
      assert.match(await app.status.textContent(), /removed in another window/);
    } else {
      assert.deepEqual(await app.questions(), colours.filter((_, i) => i % 2 === 0));
      const left = await app.frame.locator("#agent-harness-stream").evaluate(el => el.scrollHeight - el.scrollTop - el.clientHeight);
      assert.ok(left < 50, `the other chat is shown at its end, not ${left} above it`);
    }
    const colour = app.document().sessions.find(session => session.id === "Colour");
    assert.deepEqual(colour.messages.map(message => message.text), colours);
    assert.notEqual(colour.composerDraft?.text, typed ?? "-");
    await phone.page.close();
  }
  assert.deepEqual(app.errors, []);
});

test("an edit stays with its message when another window removes messages of the same chat", async t => {
  const app = await openAssistant(t, { sessions: [longChat("River", 3)] });
  const phone = await app.openWindow();
  const save = await keepBack(t, app);
  const editor = await editMessage(app, "River 1", "River, in Danish?");
  const remove = async text => {
    await removeMessage(phone, text);
    await app.saved(document => !document.sessions[0].messages.some(message => message.text === text), `${text} is removed`);
  };
  // The other window has removed what is before it.
  await remove("River 0");
  save();
  await app.composer.fill("A draft");
  await until(async () => (await app.questions()).length === 1, "this window shows it");
  assert.equal(await editor.inputValue(), "River, in Danish?");
  assert.equal(await app.frame.locator(".agent-msg:has([data-edit-form])").getAttribute("data-msg-index"), "1", "the same message");
  await app.saved(document => document.composerDraft?.text === "A draft" && document.sessions[0].messages.length === 5, "both windows");

  // Now the message itself goes, in the window that shows the edit as well: there
  // the words come into the field, and the draft of this window stays beside them.
  await phone.composer.fill("");
  await until(async () => (await phone.questions()).length === 2, "the other window has it all");
  await remove("River 1");
  await until(async () => await phone.composer.inputValue() === "A draft\n\nRiver, in Danish?", "the words stand in the field there");
  // Here the same field and the same message are written into. Nothing of it is lost: this window has it in a copy.
  await app.composer.fill("Another draft");
  const copyIn = document => document.sessions.find(session => session.title === "River 0 (recovered changes)");
  await app.saved(copyIn, "the chat, and the copy of this window");
  const river = app.document().sessions.find(session => session.id === "River"), copy = copyIn(app.document());
  assert.deepEqual([river.messages.length, river.composerDraft.text, river.edits], [4, "A draft\n\nRiver, in Danish?", {}]);
  assert.deepEqual([copy.messages.length, copy.composerDraft.text], [5, "Another draft"]);
  assert.deepEqual([await editor.inputValue(), await app.composer.inputValue()], ["River, in Danish?", "Another draft"]);
  assert.deepEqual(await app.questions(), ["River 2"], "beside the one that is being edited");
  assert.deepEqual(app.errors, []);
});

test("an edit whose message is removed is in the chat's field also when the other window has gone to Studio", async t => {
  const image = { id: "offer:image", title: "Image model", operation: "image.generate", input_modalities: ["application/json"], output_modalities: ["application/json"] };
  const app = await openAssistant(t, { sessions: [longChat("River", 3)], others: [image] });
  await app.composer.fill("A draft");
  await app.saved(document => document.sessions[0].chatComposerDraft?.text === "A draft", "the draft");
  const phone = await app.openWindow();
  const save = await keepBack(t, app);
  await editMessage(app, "River 1", "River, in Danish?");
  await removeMessage(phone, "River 1");
  await phone.frame.locator('button[data-assistant-mode="studio"]').click();
  await phone.frame.locator("#studio-draft").fill("A lighthouse");
  await app.saved(document => document.sessions[0].mode === "studio" && document.sessions[0].messages.length === 5
    && document.sessions[0].studio?.studioDraft === "A lighthouse", "the other window");
  save();
  await app.chatMenu("River 0", "Pin");
  await app.saved(document => document.sessions[0].pinned, "both windows");
  const studio = app.frame.locator("#studio-draft");
  assert.equal(await studio.inputValue(), "A lighthouse", "Studio has its own words only");
  await app.frame.locator('button[data-assistant-mode="studio"][aria-pressed="true"]').click();
  const words = "A draft\n\nRiver, in Danish?";
  await until(async () => await app.composer.inputValue() === words, "the words stand in the field of the chat");
  assert.match(await app.status.textContent(), /removed in another window/);
  await app.saved(document => document.sessions.length === 1 && document.sessions[0].chatComposerDraft?.text === words, "the words");
  assert.equal(app.document().sessions[0].studio.studioDraft, "A lighthouse");
  assert.deepEqual(app.errors, []);
});

test("an edit stays with a message that had waited, or was saved without a number", async t => {
  const plain = { id: "Old", title: "Old 0", group: "Today", messages: ["Old 0", "Yes", "Go on", "Yes"].flatMap((text, i) =>
    [{ role: "user", text, modelText: text }, { role: "agent", text: `Old answer ${i}` }]) };
  const app = await openAssistant(t, { sessions: [plain] });
  await newChat(app);
  app.ctl.hold = true;
  await app.send("A river?");
  await until(async () => (await app.answers()).length === 1, "the answer grows");
  await app.send("And a lake?");
  app.ctl.hold = false;
  await until(async () => (await app.answers()).includes("Reply 2"), "both are answered");
  await app.idle();
  await app.saved(document => document.sessions[0].messages.length === 4 && document.sessions[0].lastTurn?.completedAt, "the answers");
  assert.ok(app.document().sessions[0].messages.every(message => message.id), "every message has its own number");

  for (const { first, edited, at, typed } of [
    { first: "A river?", edited: "And a lake?", at: "1", typed: "And a lake in Danish?" },
    // The second of two with the same words.
    { first: "Old 0", edited: "Yes", at: "5", typed: "Yes, in Danish?" },
  ]) {
    if (first === "Old 0") await chat(app, "Old 0");
    await app.saved(document => document.sessions.find(session => session.id === document.activeSessionId)?.messages[0].text === first, "the chat is open");
    const phone = await app.openWindow();
    const row = app.frame.locator(".agent-msg-user").filter({ hasText: edited }).last();
    await row.hover();
    await row.locator("[data-edit-message]").click();
    const editor = app.frame.locator(".agent-msg-edit-input");
    await editor.fill(typed);
    await removeMessage(phone, first);
    await app.saved(document => !document.sessions.some(session => session.messages.some(message => message.text === first)), `${first} is removed`);
    await app.composer.fill("A draft");
    await until(async () => !(await app.questions()).includes(first), "this window shows it");
    assert.equal(await editor.count(), 1, "the message is still there, and so is its editor");
    assert.equal(await editor.inputValue(), typed);
    assert.equal(await app.frame.locator(".agent-msg:has([data-edit-form])").getAttribute("data-msg-index"), at);
    assert.equal(await app.composer.inputValue(), "A draft");
    assert.doesNotMatch(await app.status.textContent(), /removed in another window/);
    await app.composer.fill("");
    await app.frame.locator("[data-edit-cancel]").click();
    await phone.page.close();
  }
  assert.deepEqual(app.errors, []);
});

test("of two equal old messages without a number the page never says that the edited one was removed", async t => {
  // The other one is removed, after it and before it; then the edited one itself.
  for (const [edited, removed] of [[0, 1], [1, 0], [0, 0]]) {
    const plain = { id: "Old", title: "Old", group: "Today", messages: ["Yes", "Go on", "Yes"].flatMap((text, i) =>
      [{ role: "user", text, modelText: text }, { role: "agent", text: `Old answer ${i}` }]) };
    const app = await openAssistant(t, { sessions: [plain] });
    const phone = await app.openWindow();
    const save = await keepBack(t, app);
    const row = app.frame.locator(".agent-msg-user").filter({ hasText: "Yes" }).nth(edited);
    await row.hover();
    await row.locator("[data-edit-message]").click();
    const editor = app.frame.locator(".agent-msg-edit-input");
    await editor.fill("Yes, in Danish?");
    await removeMessage(phone, "Yes", removed);
    await app.saved(document => document.sessions[0].messages.length === 5, "one of the two is removed");
    // The draft stands in the field before the words of the edit come to it.
    await app.composer.fill("A draft");
    save();
    await until(async () => await app.composer.inputValue() === "A draft\n\nYes, in Danish?", "the words stand in the field");
    assert.equal(await editor.count(), 0, "the page does not guess which one is left");
    assert.equal((await app.status.textContent()).trim(), "Your edit is in the message field.");
    await app.saved(document => document.sessions[0].composerDraft?.text === "A draft\n\nYes, in Danish?", "the words");
    assert.equal(app.document().sessions[0].messages.length, 5);
    assert.deepEqual(app.errors, []);
    await phone.page.close();
  }
});

test("a reader stays at the same words when another window goes on in the chat", async t => {
  const app = await openAssistant(t, { sessions: [longChat("River")] });
  const phone = await app.openWindow();
  /** The message at the top of the room, and how far it is above the edge. */
  const place = () => phone.frame.locator("#agent-harness-stream").evaluate(el => {
    const edge = el.getBoundingClientRect().top;
    const row = [...el.querySelectorAll(".agent-msg")].find(item => item.getBoundingClientRect().bottom > edge);
    return { index: Number(row.dataset.msgIndex), above: row.getBoundingClientRect().top - edge };
  });
  await phone.frame.locator(".agent-msg-agent").last().hover();
  let before;
  await until(async () => {
    await phone.page.mouse.wheel(0, -300);
    await new Promise(done => setTimeout(done, 400));
    before = await place();
    return before.index < 14;
  }, "the reader is far from the end");
  await app.send("And a lake?", "Reply 1");
  await app.saved(document => document.sessions[0].messages.length === 26, "the answer");
  await phone.composer.fill("A draft");
  await until(async () => (await phone.answers()).includes("Reply 1"), "the other window shows it");
  await new Promise(done => setTimeout(done, 1000));
  const after = await place();
  assert.equal(after.index, before.index);
  assert.ok(Math.abs(after.above - before.above) < 20, JSON.stringify([before, after]));
  assert.deepEqual(app.errors, []);
});

test("an edit goes on in the copy that keeps what this window did", async t => {
  const app = await openAssistant(t, { sessions: [longChat("River", 3)] });
  const phone = await app.openWindow();
  let save;
  const saving = new Promise(done => { save = done; });
  t.after(() => save());
  await app.page.route("**/workspace-v2*", async route => { if (route.request().method() === "PUT") await saving; await route.fallback(); });
  // Each window removes another message.
  for (const [window, text] of [[app, "River 2"], [phone, "River 0"]]) await removeMessage(window, text);
  await app.saved(document => document.sessions[0].messages.length === 5, "the other window");
  const editor = await editMessage(app, "River 1", "River, in Danish?");
  save();
  await app.saved(document => document.sessions.length === 2, "both chats");
  assert.equal(await editor.inputValue(), "River, in Danish?");
  assert.deepEqual(await app.questions(), ["River 0"], "the chat of this window, with River 1 in the editor");
  assert.equal(await app.composer.inputValue(), "");
  assert.deepEqual(app.errors, []);
});

test("an answer never goes into the chat that another window has made of the same blank one", async t => {
  const app = await openAssistant(t, { reply, sessions: [blankChat] });
  const phone = await app.openWindow();
  let name, save;
  app.ctl.named = new Promise(done => { name = done; });
  const saving = new Promise(done => { save = done; });
  t.after(() => { name(); save(); });
  await app.page.route("**/workspace-v2*", async route => { if (route.request().method() === "PUT") await saving; await route.fallback(); });
  await app.send("Good night?");
  await until(() => app.creates.length === 1, "the question is sent");
  await newChat(app);

  app.ctl.named = null;
  await phone.send("Which colour?", COLOUR);
  await app.saved(() => talk(app, "s-blank")?.length === 2, "the other window has the chat");
  save();
  await app.saved(document => kept(document)["Good night?"], "the question has a chat of its own");
  name();
  await app.saved(document => document.sessions.some(session => session.lastTurn?.providerRunId === "run:1"), "the run");
  await chat(app, "Good night?");
  await shown(app, [NIGHT], "the answer is where it was asked");
  await savedAs(app, { "Good night?": [NIGHT], "Which colour?": [COLOUR] }, "each answer is in its own chat");
  assert.equal(app.document().sessions.find(session => session.id === "s-blank").lastTurn.providerRunId, "run:2");
  await chat(app, "Which colour?");
  await shown(app, [COLOUR], "the other chat has only its own");
  assert.deepEqual(app.errors, []);
});

test("an answer that goes on is shown once, and never gets shorter", async t => {
  const app = await openAssistant(t, { reply });
  app.ctl.hold = true;
  await app.send("Good night?");
  await shown(app, [half(NIGHT)], "the answer grows");
  // From now on Home tells the answer from its beginning in small steps.
  let steps = 0, all = false;
  const seen = [];
  await app.page.route("**/runs_events", async route => {
    const after = route.request().postDataJSON().after_sequence;
    const events = [];
    for (let at = after; at < (all ? NIGHT.length : steps); at += 1) events.push({ sequence: at + 1, kind: "text_delta", data: { text: NIGHT[at] } });
    if (all) events.push({ sequence: NIGHT.length + 1, kind: "completed", terminal: true, data: {} });
    await route.fulfill({ headers: { "access-control-allow-origin": "null" }, json: { status: "ok", data: {
      next_cursor: events.at(-1)?.sequence ?? after, has_more: false, events: events.filter(event => event.sequence > after) } } });
  });
  const look = async label => {
    const words = await app.answers();
    assert.equal(words.length, 1, `${label}: ${JSON.stringify(words)}`);
    assert.ok(NIGHT.startsWith(words[0]) && words[0].length >= half(NIGHT).length, `${label}: ${words[0]}`);
    seen.push(words);
  };
  await newChat(app);
  steps = 5;
  await chat(app, "Good night?");
  for (; steps <= half(NIGHT).length + 4; steps += 3) {
    await new Promise(done => setTimeout(done, 150));
    await look(`after ${steps} letters`);
  }
  // Left again before the old words have come again.
  await newChat(app);
  steps = 3;
  await chat(app, "Good night?");
  await new Promise(done => setTimeout(done, 400));
  await look("the second time");
  assert.ok(seen.at(-1)[0].startsWith(seen.at(-2)[0].trim()), "nothing that was shown is lost");
  await newChat(app);
  steps = 0;
  await chat(app, "Good night?");
  await until(async () => (await app.answers()).length, "the chat is open");
  await look("the third time");
  assert.deepEqual(seen.at(-1), seen.at(-2), "nor when it is left again");
  await savedAs(app, { "Good night?": [seen.at(-1)[0].trim()] }, "nothing of it is lost");
  all = true;
  await shown(app, [NIGHT], "the whole answer");
  await app.idle();
  await savedAs(app, { "Good night?": [NIGHT] }, "one whole answer");
  assert.deepEqual(unfinished(app.document()), []);
  assert.deepEqual(app.errors, []);
});

test("an answer whose run Home names late goes on in the chat that waits for it", async t => {
  const app = await openAssistant(t, { reply });
  let name;
  app.ctl.named = new Promise(done => { name = done; });
  t.after(() => name());
  await app.send("Good night?");
  await until(() => app.creates.length === 1, "the question is sent");
  await newChat(app);
  await chat(app, "Good night?");
  await app.status.filter({ hasText: "Run acceptance is unknown" }).waitFor();
  name();
  await shown(app, [NIGHT], "the answer comes by itself");
  await app.idle();
  assert.equal(await app.status.textContent(), "");
  await savedAs(app, { "Good night?": [NIGHT] }, "the answer");
  assert.equal(app.creates.length, 1);
  assert.deepEqual(app.errors, []);
});
