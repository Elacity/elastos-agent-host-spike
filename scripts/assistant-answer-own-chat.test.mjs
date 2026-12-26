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
