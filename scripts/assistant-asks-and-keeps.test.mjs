import assert from "node:assert/strict";
import test from "node:test";
import { localOffer, openAssistant, until } from "./assistant-page-fixture.mjs";

/** A model that runs elsewhere and says nothing about its room. */
const { context: _context, policy: _policy, ...onlineOffer } = { ...localOffer, title: "Online model",
  hosted: { placement: "hosted", backend_provider_label: "OpenRouter", requested_selector: "vendor/model" } };
const paragraphs = count => Array.from({ length: count }, (_, i) => `Paragraph ${i + 1} says something about item ${i + 1}.`).join("\n");

test("opening Assistant asks Home for its models once, and again when it is opened later", async t => {
  const app = await openAssistant(t);
  assert.deepEqual([...app.looks].sort(), ["catalog", "offers_list"]);
  await new Promise(done => setTimeout(done, 2100));
  // Home closes the room and opens it again. The page stays.
  await app.page.evaluate(() => document.querySelector("iframe").contentWindow.postMessage({ type: "home-agent:close" }, "*"));
  await app.frame.locator('#agent-harness[aria-hidden="true"]').waitFor({ state: "attached" });
  await app.page.evaluate(() => document.querySelector("iframe").contentWindow.postMessage({ type: "home-agent:open" }, "*"));
  await app.composer.waitFor({ state: "visible" });
  await until(() => app.looks.length === 4, "a second look");
});

test("a question asked with a file or a long pasted text reaches the model", async t => {
  const app = await openAssistant(t);
  await app.attach("lease.txt", "text/plain", "The deposit is 900 euro. ".repeat(20));
  await app.send("How much is the deposit?", "Reply 1");
  let asked = app.sent(1).at(-1).content;
  assert.match(asked, /The deposit is 900 euro/);
  assert.match(asked, /How much is the deposit\?$/, "the question stands last, after the file");
  assert.equal(asked.split("How much is the deposit?").length, 2, "it is there once");
  assert.deepEqual(await app.questions(), ["How much is the deposit?"]);

  await app.frame.locator("#agent-harness-new-chat").click();
  await app.composer.fill("Before the text. ");
  await app.paste(paragraphs(300));
  await app.send("Which item is named first?", "Reply 2");
  asked = app.sent(2).at(-1).content;
  assert.match(asked, /Before the text\./);
  assert.match(asked, /Paragraph 1 says/);
  assert.match(asked, /Which item is named first\?$/);
  assert.deepEqual(app.errors, []);
});

test("a question typed after many pasted texts is still the last thing the model reads", async t => {
  const app = await openAssistant(t, { offer: onlineOffer });
  for (let i = 0; i < 9; i += 1) {
    await app.composer.fill(`Text ${i + 1}: `);
    await app.paste(`pasted ${i + 1} ${"word ".repeat(2100)}`);
  }
  await app.send("What do all of them say?", "Reply 1");
  const asked = app.sent(1).at(-1).content;
  assert.match(asked, /What do all of them say\?$/);
  const parts = Array.from({ length: 9 }, (_, i) => [`Text ${i + 1}: `, `pasted ${i + 1} word`]).flat();
  assert.deepEqual(parts.filter(part => !asked.includes(part)), [], "the model gets something of every text");
  await app.saved(document => document.sessions[0]?.messages.length === 2, "the chat");
  await app.reload();
  assert.equal(await app.frame.locator(".agent-msg-part-chip").count(), 9, "every text stands under the question");
  assert.deepEqual(app.errors, []);
});

const got = app => app.frame.locator(".agent-msg-got");
const bytes = request => Buffer.byteLength(JSON.stringify(request.input));
const online = { ...onlineOffer, policy: localOffer.policy };

test("a message says how much of a long text the model got, also after a reload", async t => {
  const app = await openAssistant(t);
  const pasted = paragraphs(400);
  const question = "Which item comes first?";
  await app.paste(pasted);
  await app.send(question, "Reply 1");
  const asked = app.sent(1).at(-1).content;
  assert.ok(!asked.includes("Paragraph 400 "), "the model on this Home has no room for all of it");
  assert.ok(asked.endsWith(question));
  const note = (await got(app).textContent()).match(/^The model got ([\d,]+) of ([\d,]+) characters\.$/);
  assert.ok(note, await got(app).textContent());
  const [sent, of] = note.slice(1).map(number => Number(number.replaceAll(",", "")));
  assert.equal(of, pasted.length + question.length);
  assert.ok(sent > 6000 && sent < asked.length && asked.length - sent < 200, `${sent} said, ${asked.length} sent with its marks`);
  await app.saved(document => document.sessions[0]?.messages[0]?.modelGot?.sent === sent, "the notice");
  await app.reload();
  assert.equal(await got(app).textContent(), note[0]);

  // A text that fits says nothing.
  await app.frame.locator("#agent-harness-new-chat").click();
  await app.send("Short question", "Reply 2");
  assert.equal(await got(app).count(), 0);
  assert.deepEqual(app.errors, []);
});

test("a later question says how much of the earlier long texts the model got with it", async t => {
  const app = await openAssistant(t);
  const notes = () => got(app).allTextContents();
  const question = "Which item comes first?";
  await app.paste(paragraphs(400));
  await app.send(question, "Reply 1");
  const [first] = await notes();
  await app.send("What does paragraph 200 say?", "Reply 2");
  const earlier = app.sent(2).at(-3).content;
  assert.ok(earlier.startsWith(paragraphs(400).slice(0, 1600)) && !earlier.includes(paragraphs(400).slice(0, 1601)));
  const both = [first, `From your earlier long texts, the model got ${(1600 + question.length).toLocaleString("en-US")} of ${
    (paragraphs(400).length + question.length).toLocaleString("en-US")} characters.`];
  assert.deepEqual(await notes(), both, "each question keeps what the model got with it");
  await app.saved(document => document.sessions[0]?.messages[2]?.modelGot, "the notice");
  await app.reload();
  assert.deepEqual(await notes(), both);

  // A file that the model got whole at first, and that has no room with the next question.
  await app.frame.locator("#agent-harness-new-chat").click();
  const file = "The deposit is 900 euro. ".repeat(280);
  await app.attach("lease.txt", "text/plain", file);
  await app.send("How much is the deposit?", "Reply 3");
  assert.deepEqual(await notes(), []);
  await app.send("And when is it due?", "Reply 4");
  assert.ok(!app.sent(4).some(message => message.content.includes("900 euro")));
  assert.deepEqual(await notes(), [`From your earlier long texts, the model got 0 of ${(file.length + 24).toLocaleString("en-US")} characters.`]);
  assert.deepEqual(app.errors, []);
});

test("a model with more room gets more of a long text, and never more than it accepts", async t => {
  const app = await openAssistant(t, { offer: online, reply: n => `Reply ${n} ${"and so on ".repeat(390)}` });
  await app.paste(paragraphs(400));
  await app.send("Which item comes last?", "Reply 1");
  assert.match(app.sent(1).at(-1).content, /Paragraph 400 says/);
  assert.equal(await got(app).count(), 0, "all of it arrived");
  for (let n = 2; n <= 5; n += 1) await app.send(`Question ${n}`, `Reply ${n}`);
  const long = "A line with \"quotes\" of a long file.\n".repeat(1500);
  await app.attach("notes.txt", "text/plain", long);
  assert.equal(await app.frame.locator(".agent-attach-chip-meta").textContent(),
    `Text · first 24,000 of ${long.length.toLocaleString("en-US")} characters`);
  await app.send("What is in the file?", "Reply 6");
  assert.match(await got(app).last().textContent(), new RegExp(`of ${(long.length + 20).toLocaleString("en-US")} characters\\.$`));
  await app.paste("這是一段很長的中文文字。".repeat(1500));
  await app.send("這是什麼？", "Reply 7");
  assert.match(app.sent(7).at(-1).content, /這是什麼？$/);
  for (const [index, request] of app.creates.entries()) {
    assert.ok(bytes(request) <= online.policy.input_bytes_limit, `request ${index + 1} has ${bytes(request)} bytes`);
  }
  assert.deepEqual(app.errors, []);
});

test("two long files share the room, and a long typed text keeps its start and its end", async t => {
  const app = await openAssistant(t);
  await app.attach("one.txt", "text/plain", "First file. ".repeat(1500));
  await app.attach("two.txt", "text/plain", "Second file. ".repeat(1500));
  await app.send("What do both say?", "Reply 1");
  let asked = app.sent(1).at(-1).content;
  for (const part of [/First file\./, /Second file\./, /What do both say\?$/]) assert.match(asked, part);
  await app.frame.locator("#agent-harness-new-chat").click();
  await app.send(`Shorten this: ${"typed words ".repeat(800)}Keep the names.`, "Reply 2");
  asked = app.sent(2).at(-1).content;
  assert.match(asked, /^Shorten this: typed words/);
  assert.match(asked, /Keep the names\.$/);
  assert.match(await got(app).textContent(), /^The model got [\d,]+ of 9,629 characters\.$/);
  assert.deepEqual(app.errors, []);
});

test("Attach offers what works and does not speak of a desktop that Assistant cannot see", async t => {
  const app = await openAssistant(t), attach = app.frame.locator("#agent-attach-btn");
  assert.equal(await attach.getAttribute("title"), "Attach a file");
  await attach.click();
  const menu = app.frame.locator("[data-agent-attach-menu]");
  await menu.waitFor();
  assert.deepEqual((await menu.innerText()).split("\n").map(line => line.trim()).filter(Boolean),
    ["Attach", "Choose files on this device…", "Assistant reads text files. Long ones are shortened. It cannot see pictures yet."]);
  assert.deepEqual(app.errors, []);
});

test("a file that Assistant cannot read says so before and after it is sent", async t => {
  const app = await openAssistant(t);
  await app.attach("lease.pdf", "application/pdf", "%PDF-1.7 fixture");
  assert.equal(await app.frame.locator(".agent-attach-chip-meta").textContent(), "16 B · Assistant cannot read this file");
  await app.send("How much is the deposit?", "Reply 1");
  assert.equal(await app.frame.locator(".agent-msg-part-meta").textContent(), "Assistant cannot read this file");
  assert.deepEqual(app.errors, []);
});

test("in a longer chat the model gets the last answer, in the order of the chat", async t => {
  const app = await openAssistant(t, { reply: n => `STORY-${n} ${"The story goes on. ".repeat(120)}` });
  for (const [index, animal] of ["cat", "dog", "bird"].entries()) await app.send(`A story about a ${animal}`, `STORY-${index + 1}`);
  await app.send("Make it shorter", "STORY-4");
  const asked = app.sent(4).map(message => message.content);
  assert.ok(asked.at(-2).startsWith("STORY-3 "), `the last answer stands before the question: ${asked.map(text => text.slice(0, 20))}`);
  assert.equal(asked.at(-3), "A story about a bird");
  assert.equal(asked.at(-1), "Make it shorter");
  assert.ok(!asked.some(text => text.startsWith("STORY-1 ")), "the oldest story is left out");
  assert.deepEqual(app.errors, []);
});

test("an answer in each of two windows leaves both chats and no technical entry", async t => {
  const app = await openAssistant(t);
  await app.send("Chat on the computer", "Reply 1");
  await app.saved(document => document.sessions.length === 1 && document.usageTurns.length === 1, "the first answer");
  const phone = await app.openWindow();
  await phone.frame.locator("#agent-harness-new-chat").click();
  await phone.send("Chat on the phone", "Reply 2");
  await app.saved(document => document.usageTurns.length === 2, "the answer on the phone");
  await app.send("Next question on the computer", "Reply 3");
  await app.saved(document => document.usageTurns.length === 3, "all three answers");
  assert.deepEqual(app.chats().map(chat => chat.title).sort(), ["Chat on the computer", "Chat on the phone"]);
  assert.deepEqual(app.messages(app.chats().findIndex(chat => chat.title === "Chat on the computer")).map(([, text]) => text),
    ["Chat on the computer", "Reply 1", "Next question on the computer", "Reply 3"]);

  // Each window has another new chat open: that is no conflict either.
  await phone.frame.locator("#agent-harness-new-chat").click();
  await phone.send("New on the phone", "Reply 4");
  await app.saved(document => document.usageTurns.length === 4, "the second chat on the phone");
  await app.frame.locator("#agent-harness-new-chat").click();
  await app.send("New on the computer", "Reply 5");
  await app.saved(document => document.usageTurns.length === 5, "the second chat on the computer");
  assert.deepEqual(app.chats().map(chat => chat.title).sort(),
    ["Chat on the computer", "Chat on the phone", "New on the computer", "New on the phone"]);
  assert.deepEqual(await app.questions(), ["New on the computer"], "this window stays in its own chat");
  assert.deepEqual(app.errors, []);
});

test("a chat whose answer Home no longer has goes on when the person says so", async t => {
  const app = await openAssistant(t, { reply: n => `Reply ${n} is a letter of several lines.` });
  const home = type => app.page.evaluate(message => document.querySelector("iframe").contentWindow.postMessage({ type: message }, "*"), type);
  app.ctl.hold = true;
  await app.composer.fill("Write my letter");
  await app.composer.press("Enter");
  await app.frame.locator(".agent-msg-agent").filter({ hasText: "Reply 1" }).waitFor({ state: "attached" });
  await home("home-agent:close");
  await app.saved(document => document.sessions[0]?.messages.length === 2, "the first part of the answer");
  Object.assign(app.ctl, { hold: false, gone: true });
  await home("home-agent:open");
  const go = app.frame.getByRole("button", { name: "Continue this chat", exact: true });
  await go.waitFor();
  assert.match(await app.status.textContent(), /Home keeps an unread answer for one hour\./);
  await app.reload();
  await go.waitFor();
  await app.send("Make it shorter");
  assert.equal(await app.composer.inputValue(), "Make it shorter", "nothing is sent before the person decides");
  assert.equal(app.creates.length, 1);
  await go.click();
  assert.equal(await go.count(), 0);
  await app.composer.press("Enter");
  await app.frame.locator(".agent-msg-agent").filter({ hasText: "Reply 2" }).waitFor({ state: "attached" });
  const roles = document => document.sessions[0].messages.map(message => message.role).join();
  await app.saved(document => roles(document) === "user,agent,user,agent", "both answers in one chat");
  assert.match(app.messages()[1][1], /^Reply 1/, "the first part stays");
  await app.reload();
  assert.equal(await go.count(), 0);
  assert.equal(app.creates.length, 2);
  assert.deepEqual(app.errors, []);
});

test("an archived chat stands in its own closed group, is found by its title and comes back", async t => {
  const app = await openAssistant(t);
  await app.send("My tax question", "Reply 1");
  await app.frame.locator("#agent-harness-new-chat").click();
  await app.send("A garden question", "Reply 2");
  await app.chatMenu("My tax question", "Archive");
  const group = app.frame.locator("[data-archived-chats]");
  const inGroup = group.locator(".agent-harness-session-title");
  assert.equal(await group.locator("summary").textContent(), "Archived");
  assert.equal(await inGroup.isVisible(), false, "the group is closed");
  const search = app.frame.locator("#agent-session-search-input");
  await app.frame.locator("#agent-harness-search-open").click();
  assert.deepEqual(await app.frame.locator(".agent-session-search-row-title").allTextContents(), ["A garden question"]);
  await search.fill("tax");
  assert.match(await app.frame.locator("#agent-session-search-results").innerText(), /My tax question\s+Archived/);
  await app.frame.locator(".agent-session-search-row").click();
  assert.deepEqual(await app.answers(), ["Reply 1"]);

  await app.saved(document => document.sessions.some(chat => chat.archived), "the archived chat");
  await app.reload();
  await group.locator("summary").click();
  await inGroup.waitFor({ state: "visible" });
  await app.chatMenu("My tax question", "Pin");
  assert.equal(await inGroup.isVisible(), true, "the group stays open while the list is drawn again");
  await app.chatMenu("My tax question", "Unarchive");
  assert.equal(await group.count(), 0);
  assert.deepEqual((await app.rows.allTextContents()).sort(), ["A garden question", "My tax question"]);
  await app.saved(document => document.sessions.every(chat => !chat.archived), "the chat is back");
  assert.deepEqual(app.errors, []);
});

test("Delete asks before a chat goes, and stops the answer that is still being written in it", async t => {
  const app = await openAssistant(t);
  const titles = () => app.rows.allTextContents();
  const question = app.frame.getByText("Delete this chat? This cannot be undone.", { exact: true });
  const answerNo = name => app.frame.getByRole("menuitem", { name, exact: true }).click();
  await app.send("My tax question", "Reply 1");
  await app.saved(document => document.sessions[0]?.messages.length === 2, "the first chat");
  await app.chatMenu("My tax question", "Delete");
  await question.waitFor();
  assert.deepEqual(await titles(), ["My tax question"], "asking deletes nothing");
  await answerNo("Cancel");
  assert.equal(await question.isVisible(), false);
  await app.chatMenu("My tax question", "Delete");
  await app.page.keyboard.press("Escape");
  await question.waitFor({ state: "hidden" });
  assert.deepEqual(await titles(), ["My tax question"]);
  await app.chatMenu("My tax question");
  await app.frame.getByRole("menuitem", { name: "Delete", exact: true }).dblclick();
  await question.waitFor({ state: "hidden" });
  assert.deepEqual(await titles(), ["My tax question"], "a double press deletes nothing");

  // The chat on the page, and one that was left while its answer was written.
  app.ctl.hold = true;
  await app.send("One more thing");
  await until(async () => (await app.answers()).length === 2, "the second answer begins");
  await app.chatMenu("My tax question", "Delete");
  await answerNo("Delete");
  await until(() => app.cancels.length === 1, "one Stop for the open answer");
  assert.deepEqual(await titles(), []);
  await app.send("A garden question");
  await until(async () => (await app.answers()).length === 1, "the third answer begins");
  await app.frame.locator("#agent-harness-new-chat").click();
  await app.chatMenu("A garden question", "Delete");
  await answerNo("Delete");
  await until(() => app.cancels.length === 2, "one Stop for the answer nobody watches");
  assert.deepEqual(app.cancels, ["run:2", "run:3"]);
  await app.saved(document => document.sessions.every(chat => !chat.messages.length), "no deleted chat is saved");
  assert.deepEqual(app.errors, []);
});

test("a chat that is left and deleted before Home names its run has its answer stopped", async t => {
  const app = await openAssistant(t);
  let name;
  Object.assign(app.ctl, { hold: true, named: new Promise(done => { name = done; }) });
  await app.send("My tax question");
  await until(() => app.creates.length === 1, "the question is with Home");
  await app.frame.locator("#agent-harness-new-chat").click();
  await app.chatMenu("My tax question", "Delete");
  await app.frame.getByRole("menuitem", { name: "Delete", exact: true }).click();
  assert.ok(!(await app.rows.allTextContents()).includes("My tax question"));
  assert.deepEqual(app.cancels, [], "there is no run to stop yet");
  name();
  await until(() => app.cancels.length === 1, "one Stop for the answer nobody can read");
  assert.deepEqual([app.cancels, app.errors], [["run:1"], []]);
});

/** The reply whose text begins so, with its buttons shown. */
async function reply(app, text) {
  const row = app.frame.locator(".agent-msg-agent").filter({ hasText: text });
  await row.hover();
  return row;
}
const regenerate = async (app, text) => (await reply(app, text)).getByRole("button", { name: "Regenerate reply" }).click();
const ask = async (app, count) => { for (let n = 1; n <= count; n += 1) await app.send(`Question ${n}`, `Reply ${n}`); };

test("Save & submit says how many later messages it removes", async t => {
  const app = await openAssistant(t);
  await ask(app, 4);
  const label = async index => {
    const row = app.frame.locator(".agent-msg-user").nth(index);
    await row.hover();
    await row.getByRole("button", { name: "Edit and resubmit" }).click();
    const text = await row.getByRole("button", { name: "Save & submit" }).textContent();
    await row.getByRole("button", { name: "Cancel" }).click();
    return text;
  };
  assert.equal(await label(0), "Save & submit (removes 6 later messages)");
  assert.equal(await label(2), "Save & submit (removes 2 later messages)");
  assert.equal(await label(3), "Save & submit", "only the answer to this question is written anew");
  assert.equal((await app.questions()).length, 4);
  assert.deepEqual(app.errors, []);
});

test("Regenerate keeps the old answer until the new one has text", async t => {
  const app = await openAssistant(t);
  await ask(app, 1);
  app.ctl.failCreate = { code: "model_memory_unavailable", message: "Not enough memory" };
  await regenerate(app, "Reply 1");
  await app.status.filter({ hasText: "Not enough memory" }).waitFor();
  assert.deepEqual(await app.answers(), ["Reply 1"], "the old answer stands again");
  await app.saved(document => document.sessions[0]?.lastTurn?.state === "failed", "the failed try");
  assert.deepEqual(app.chats()[0].messages.map(message => [message.text, message.replaced]), [["Question 1", undefined], ["Reply 1", undefined]]);

  // Closed before the new answer has text: the old one is there on return.
  Object.assign(app.ctl, { failCreate: null, hold: "silent" });
  await regenerate(app, "Reply 1");
  await until(() => app.creates.length === 2, "the second run");
  assert.deepEqual(await app.answers(), []);
  assert.deepEqual(app.sent(2).slice(1).map(message => message.content), ["Question 1"], "the old answer is no part of the question");
  await app.saved(document => document.sessions[0].lastTurn.providerRunId === "run:2", "the open run");
  await app.reload();
  await app.frame.locator(".agent-msg-agent").filter({ hasText: "Reply 1" }).waitFor({ state: "attached" });
  app.ctl.hold = false;
  await app.frame.locator(".agent-msg-agent").filter({ hasText: "Reply 2" }).waitFor({ state: "attached" });
  await app.idle();
  assert.deepEqual(await app.answers(), ["Reply 2"]);
  await app.saved(() => JSON.stringify(app.messages()) === JSON.stringify([["user", "Question 1"], ["agent", "Reply 2"]]), "one answer");
  assert.deepEqual(app.errors, []);
});

test("an answer that waits for an approval still takes the place of the old one", async t => {
  const app = await openAssistant(t);
  await ask(app, 1);
  app.ctl.approval = true;
  await regenerate(app, "Reply 1");
  const go = app.frame.getByRole("button", { name: "Continue request" });
  await go.waitFor();
  assert.deepEqual(await app.answers(), ["Reply 1"]);
  app.ctl.approval = false;
  await go.click();
  await app.frame.locator(".agent-msg-agent").filter({ hasText: "Reply 2" }).waitFor({ state: "attached" });
  await app.idle();
  assert.deepEqual([await app.questions(), await app.answers()], [["Question 1"], ["Reply 2"]]);
  await app.saved(() => JSON.stringify(app.messages()) === JSON.stringify([["user", "Question 1"], ["agent", "Reply 2"]]), "one answer");
  assert.deepEqual(app.errors, []);
});

test("Regenerate under an earlier answer says what it removes and writes that answer anew", async t => {
  const app = await openAssistant(t);
  await ask(app, 3);
  const question = app.frame.getByRole("group", { name: "Regenerate this reply? This removes 4 later messages." });
  await regenerate(app, "Reply 1");
  await question.getByRole("button", { name: "Cancel" }).click();
  assert.deepEqual(await app.answers(), ["Reply 1", "Reply 2", "Reply 3"]);
  assert.equal(app.creates.length, 3);

  app.ctl.failCreate = { code: "model_memory_unavailable", message: "Not enough memory" };
  await regenerate(app, "Reply 1");
  await question.getByRole("button", { name: "Regenerate" }).click();
  await app.status.filter({ hasText: "Not enough memory" }).waitFor();
  assert.deepEqual(await app.questions(), ["Question 1", "Question 2", "Question 3"], "all of it stands again");
  assert.deepEqual(await app.answers(), ["Reply 1", "Reply 2", "Reply 3"]);

  app.ctl.failCreate = null;
  await regenerate(app, "Reply 1");
  await question.getByRole("button", { name: "Regenerate" }).click();
  await app.frame.locator(".agent-msg-agent").filter({ hasText: "Reply 4" }).waitFor({ state: "attached" });
  await app.idle();
  assert.deepEqual(app.sent(4).slice(1).map(message => message.content), ["Question 1"]);
  assert.deepEqual([await app.questions(), await app.answers()], [["Question 1"], ["Reply 4"]]);
  await app.saved(() => JSON.stringify(app.messages()) === JSON.stringify([["user", "Question 1"], ["agent", "Reply 4"]]), "the new answer");
  assert.deepEqual(app.errors, []);
});

test("the Enter that chooses a word sends nothing", async t => {
  const app = await openAssistant(t);
  await app.composer.fill("ni hao");
  for (const how of [{ isComposing: true }, { keyCode: 229 }]) {
    await app.composer.evaluate((field, init) => field.dispatchEvent(
      new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true, ...init })), how);
  }
  await app.composer.press("Shift+Enter");
  assert.equal(await app.composer.inputValue(), "ni hao\n", "the field is as it was");
  assert.deepEqual(await app.questions(), []);
  await app.send("ni hao", "Reply 1");
  assert.equal(app.creates.length, 1);
  assert.deepEqual(app.errors, []);
});

test("Enter during an answer lets the next question wait, and the button stops the answer", async t => {
  const app = await openAssistant(t);
  const waiting = app.frame.locator(".agent-queue-item-text");
  const begins = n => until(async () => (await app.answers()).length === n, `answer ${n} begins`);
  app.ctl.hold = true;
  await app.send("First question");
  await begins(1);
  await app.composer.press("Enter");
  await app.attach("lease.txt", "text/plain", "The deposit is 900 euro.");
  await app.send("How much is the deposit?");
  assert.deepEqual(await waiting.allTextContents(), ["How much is the deposit?"]);
  assert.equal(await app.composer.inputValue(), "");
  assert.deepEqual([app.cancels, app.creates.length], [[], 1], "the answer goes on");
  await app.saved(document => document.composerDraft?.text === "How much is the deposit?" && document.composerDraft.parts.length === 1,
    "the waiting question, in case the page closes");
  app.ctl.hold = false;
  await app.frame.locator(".agent-msg-agent").filter({ hasText: "Reply 2" }).waitFor({ state: "attached" });
  await app.idle();
  assert.equal(await waiting.count(), 0);
  assert.match(app.sent(2).at(-1).content, /The deposit is 900 euro\.[^]*How much is the deposit\?$/);
  assert.deepEqual(await app.questions(), ["First question", "How much is the deposit?"]);
  await app.saved(document => document.composerDraft?.text === "", "nothing waits any more");

  app.ctl.hold = true;
  await app.send("Third question");
  await begins(3);
  await app.frame.locator("#agent-composer-send").click();
  await until(() => app.cancels.length === 1, "the button stops");
  assert.deepEqual(app.errors, []);
});

test("a question that waits is not lost when the one before it is stopped without a word", async t => {
  const app = await openAssistant(t);
  app.ctl.silent = ["run:1"];
  await app.send("First question");
  await until(() => app.creates.length === 1, "the first question");
  await app.send("Second question");
  await app.frame.locator(".agent-queue-item").waitFor();
  await app.frame.locator("#agent-composer-send").click();
  // Stop sends nothing: the person sends it, and it stands in the field for that.
  await until(async () => await app.composer.inputValue() === "Second question", "the second question is in the field");
  assert.equal(await app.frame.locator(".agent-queue-item").count(), 0);
  await app.idle();
  assert.equal(app.creates.length, 1);
  await app.composer.press("Enter");
  await until(async () => (await app.answers()).includes("Reply 2"), "the second question is answered");
  await app.idle();
  assert.deepEqual(app.cancels, ["run:1"], "the press stops the first answer only");
  assert.deepEqual(await app.questions(), ["First question", "Second question"]);
  assert.deepEqual(app.errors, []);
});

test("a question that waits is asked while the page is behind another one", async t => {
  const app = await openAssistant(t);
  app.ctl.hold = true;
  await app.send("First question");
  await until(async () => (await app.answers()).length === 1, "the answer begins");
  await app.send("Second question");
  await app.frame.locator(".agent-queue-item").waitFor();
  // As a browser treats a page that nobody sees.
  await app.page.frames().find(frame => frame.url().includes("/apps/assistant/")).evaluate(() => {
    Object.defineProperty(document, "visibilityState", { value: "hidden" });
    window.requestAnimationFrame = () => 0;
  });
  app.ctl.hold = false;
  await until(() => app.creates.length === 2, "the second question is asked");
  await app.saved(document => document.sessions[0]?.messages.length === 4, "both answers");
  assert.deepEqual(app.errors, []);
});

test("a question that waits is asked although the chat is drawn again when the answer before it ends", async t => {
  const app = await openAssistant(t);
  // The last step of an answer comes when the page has nothing else to do. Here that takes a while.
  await app.page.frames().find(frame => frame.url().includes("/apps/assistant/"))
    .evaluate(() => { window.requestIdleCallback = step => setTimeout(step, 1500); });
  app.ctl.hold = true;
  await app.send("First question");
  await until(async () => (await app.answers()).length === 1, "the answer begins");
  await app.send("Second question");
  await app.frame.locator(".agent-queue-item").waitFor();
  app.ctl.hold = false;
  await app.idle();
  await app.frame.locator(".agent-msg-user").hover();
  await app.frame.locator("[data-edit-message]").click();
  await app.frame.locator("[data-edit-cancel]").click();
  await until(async () => (await app.answers()).includes("Reply 2"), "the second question is answered");
  assert.deepEqual(app.errors, []);
});

test("one press on Stop only stops, also when the answer ends before the press does", async t => {
  const app = await openAssistant(t);
  const button = app.frame.locator("#agent-composer-send");
  const mode = wanted => until(async () => await button.getAttribute("data-mode") === wanted, `the button says ${wanted}`);
  const presses = {
    mouse: async whilePressed => { await button.hover(); await app.page.mouse.down(); await whilePressed(); await app.page.mouse.up(); },
    key: async whilePressed => { await button.focus(); await app.page.keyboard.down("Space"); await whilePressed(); await app.page.keyboard.up("Space"); },
  };
  let asked = 0;
  for (const [name, press] of Object.entries(presses)) {
    app.ctl.hold = true;
    await app.send(`Question by ${name}`);
    asked += 1;
    await until(() => app.creates.length === asked, "the question");
    await app.composer.fill("Only a draft");
    await mode("stop");
    await press(async () => {
      await until(() => app.cancels.length === asked, `${name}: Home is asked to stop`);
      await mode("send");
    });
    // The next press is a new one.
    await new Promise(done => setTimeout(done, 200));
    assert.equal(await app.composer.inputValue(), "Only a draft", name);
    assert.equal(app.creates.length, asked, `${name}: nothing was sent`);
  }
  app.ctl.hold = false;
  await button.click();
  await until(() => app.creates.length === asked + 1, "a press on Send sends");
  assert.equal(app.sent(asked + 1).at(-1).content, "Only a draft");
  assert.deepEqual(app.errors, []);
});

test("a waiting question can be taken back, and goes when a chat without its answer goes on", async t => {
  const app = await openAssistant(t);
  const waiting = app.frame.locator(".agent-queue-item");
  const home = type => app.page.evaluate(message => document.querySelector("iframe").contentWindow.postMessage({ type: message }, "*"), type);
  app.ctl.hold = true;
  await app.send("First question");
  await until(async () => (await app.answers()).length === 1, "the answer begins");
  await app.send("Never mind");
  await app.saved(document => document.composerDraft?.text === "Never mind", "the waiting question");
  await waiting.getByRole("button", { name: "Remove from queue" }).click();
  await app.saved(document => document.composerDraft?.text === "", "nothing waits");
  await app.send("Second question");
  await waiting.waitFor();
  await home("home-agent:close");
  Object.assign(app.ctl, { hold: false, gone: true });
  await home("home-agent:open");
  await app.frame.getByRole("button", { name: "Continue this chat", exact: true }).click();
  await app.frame.locator(".agent-msg-agent").filter({ hasText: "Reply 2" }).waitFor({ state: "attached" });
  assert.deepEqual(app.creates.map(run => run.input.messages.at(-1).content), ["First question", "Second question"]);
  assert.equal(await waiting.count(), 0);
  assert.deepEqual(app.errors, []);
});

test("Stop gives waiting messages back in the order in which they were written", async t => {
  const app = await openAssistant(t);
  const waiting = app.frame.locator(".agent-queue-item");
  const chips = app.frame.locator(".agent-attach-chip-name");
  app.ctl.hold = true;
  await app.send("First question");
  await until(async () => (await app.answers()).length === 1, "the answer begins");
  await app.composer.fill("This is my contract: ");
  await app.paste(paragraphs(300));
  await app.send("What does it say about pets?");
  await app.send("And about guests?");
  await app.attach("lease.txt", "text/plain", "The deposit is 900 euro.");
  await app.send("Is this the same?");
  await until(async () => await waiting.count() === 3, "three messages wait");
  await app.composer.fill("Answer in English");
  await app.frame.locator("#agent-composer-send").click();
  await waiting.first().waitFor({ state: "detached" });
  assert.deepEqual(await chips.allTextContents(),
    ["This is my contract:", "Paragraph 1 says something about item 1.", "What does it say about pets?", "And about guests?", "lease.txt"]);
  const field = "Is this the same?\n\nAnswer in English";
  assert.equal(await app.composer.inputValue(), field);
  await app.saved(document => document.composerDraft?.text === field && document.composerDraft.parts.length === 5, "the draft");
  await app.idle();
  app.ctl.hold = false;
  await app.composer.press("Enter");
  await until(() => app.creates.length === 2, "the draft is sent");
  assert.match(app.sent(2).at(-1).content, new RegExp(["This is my contract:", "Paragraph 1 says", "What does it say about pets", "And about guests",
    "The deposit is 900 euro", "Is this the same", "Answer in English$"].join("[^]*")));
  assert.deepEqual(app.errors, []);
});

test("a waiting question belongs to its chat and is never sent from another one", async t => {
  const app = await openAssistant(t);
  const waiting = app.frame.locator(".agent-queue-item-text");
  await app.send("A garden question", "Reply 1");
  await app.frame.locator("#agent-harness-new-chat").click();
  app.ctl.hold = true;
  await app.send("My tax question");
  await until(async () => (await app.answers()).length === 1, "the answer begins");
  await app.send("And next year?");
  await waiting.waitFor();
  // The answer ends only when the person is in the other chat. Here it would take the waiting question along.
  await app.rows.filter({ hasText: "A garden question" }).click();
  await waiting.waitFor({ state: "detached" });
  assert.equal(await app.composer.inputValue(), "");
  app.ctl.hold = false;
  await app.send("Another garden question", "Reply 3");
  assert.deepEqual(app.creates.map(run => run.input.messages.at(-1).content),
    ["A garden question", "My tax question", "Another garden question"]);
  await app.rows.filter({ hasText: "My tax question" }).click();
  await app.frame.locator(".agent-msg-agent").filter({ hasText: "Reply 2" }).waitFor({ state: "attached" });
  await app.idle();
  assert.equal(await app.composer.inputValue(), "And next year?", "it stands in the field of its chat");

  // A page that is opened again has it in the field too, and does not send it.
  app.ctl.hold = true;
  await app.composer.press("Enter");
  await until(async () => (await app.answers()).length === 2, "the answer for next year begins");
  await app.send("And the year after?");
  await waiting.waitFor();
  await app.saved(document => document.composerDraft?.text === "And the year after?" && document.sessions[0].lastTurn?.providerRunId === "run:4", "the waiting question");
  await app.reload();
  app.ctl.hold = false;
  await app.frame.locator(".agent-msg-agent").filter({ hasText: "Reply 4" }).waitFor({ state: "attached" });
  await app.idle();
  assert.equal(await app.composer.inputValue(), "And the year after?");
  assert.equal(app.creates.length, 4);
  assert.deepEqual(app.errors, []);
});

test("full saved chats say so, and deleting an old one saves the new ones", async t => {
  const app = await openAssistant(t, { reply: n => `Reply ${n} ${"and so on ".repeat(200)}` });
  const notice = app.frame.locator("#assistant-workspace-notice");
  await app.send("My old question", "Reply 1");
  await app.saved(document => document.sessions[0]?.messages.length === 2, "the old chat");
  await app.frame.locator("#agent-harness-new-chat").click();
  app.ctl.fullAt = JSON.stringify(app.document()).length + 1000;
  await app.send("My new question", "Reply 2");
  await notice.filter({ hasText: "Your changes are still open here but not saved: all chats together are larger than the 8.4 MB Assistant can save. Delete a chat you no longer need." }).waitFor();
  assert.ok(!JSON.stringify(app.document()).includes("Reply 2"));
  await app.chatMenu("My old question", "Delete");
  await app.frame.getByRole("menuitem", { name: "Delete", exact: true }).click();
  await app.saved(document => document.sessions.length === 1 && document.sessions[0].messages.length === 2, "the new chat");
  await notice.waitFor({ state: "hidden" });
  assert.match(app.messages()[1][1], /^Reply 2/);
  assert.deepEqual(app.errors, []);
});
