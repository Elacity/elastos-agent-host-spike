import assert from "node:assert/strict";
import test from "node:test";
import { localOffer, openAssistant, until } from "./assistant-page-fixture.mjs";

// What Assistant says about saving and stopping is so, and nothing is sent
// that the person did not send.
const { context: _context, policy: _policy, ...online } = { ...localOffer, title: "Online model",
  hosted: { placement: "hosted", backend_provider_label: "OpenRouter", requested_selector: "vendor/model" } };
const chat = (id, title, more = {}) => ({ id, title, group: "Today", mode: "chat", archived: false, pinned: false,
  messages: [{ id: `${id}-1`, role: "user", text: `Question of ${title}` }, { id: `${id}-2`, role: "agent", text: `Answer of ${title}` }], ...more });
const send = app => app.frame.locator("#agent-composer-send");

test("chats that could not be read take no new message until they are read", async t => {
  const app = await openAssistant(t, { sessions: [chat("one", "Rent")], unread: true });
  const notice = app.frame.locator("#assistant-workspace-notice");
  await notice.waitFor();
  await app.composer.focus();
  await app.page.keyboard.type("This would be lost");
  assert.equal(await app.composer.inputValue(), "", "nothing can be written that nobody keeps");
  assert.equal(await app.frame.locator("#agent-attach-btn").isDisabled(), true);
  // A long text would become a part of its own. The browser itself puts nothing into such a field.
  const taken = await app.composer.evaluate((field, value) => {
    const data = new DataTransfer();
    data.setData("text/plain", value);
    return !field.dispatchEvent(new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true }));
  }, "This would be lost. ".repeat(1000));
  assert.equal(taken, false);
  assert.equal(await app.frame.locator(".agent-attach-chip").count(), 0);
  // Whatever stands in the field, Enter does not send it.
  await app.composer.evaluate(field => { field.value = "This would be lost"; });
  await app.composer.press("Enter");
  assert.equal(await app.composer.inputValue(), "This would be lost");
  assert.deepEqual(await app.questions(), []);
  await app.composer.evaluate(field => { field.value = ""; });
  for (const name of ["New project", "Settings"]) {
    assert.equal(await app.frame.getByRole("button", { name, exact: true }).isDisabled(), true, `${name} keeps nothing now`);
  }
  assert.equal(app.creates.length, 0);

  // Still not there: the same words, and another try, also without a mouse.
  const again = app.page.waitForResponse(answer => answer.url().endsWith("/workspace-v2"));
  await notice.press("Enter", { timeout: 5000 });
  await again;
  assert.equal(await notice.isVisible(), true);
  assert.equal(await app.composer.evaluate(field => field.readOnly), true);
  app.ctl.unread = false;
  await until(async () => {
    if (await notice.isVisible()) await notice.click({ timeout: 1000 }).catch(() => {});
    return !(await notice.isVisible());
  }, "the chats are read");
  await app.frame.locator(".agent-msg-agent").filter({ hasText: "Answer of Rent" }).waitFor({ state: "attached" });
  assert.equal(await app.frame.locator("#agent-attach-btn").isDisabled(), false);
  await app.send("And the deposit?", "Reply 1");
  await app.saved(document => document.sessions[0].messages.length === 4, "the chat goes on and is saved");
  assert.deepEqual(app.errors, []);
});

for (const [when, words] of [["after the first words", "Reply 1"], ["before the first word", ""]]) {
  test(`Stop ${when} gives a waiting message back and sends nothing`, async t => {
    const app = await openAssistant(t, { reply: () => words });
    app.ctl.hold = true;
    await app.send("Write a long story");
    await until(() => app.creates.length === 1, "the first question is on its way");
    if (words) await app.frame.locator(".agent-msg-agent").filter({ hasText: "Rep" }).waitFor({ state: "attached" });
    await until(async () => await send(app).getAttribute("data-mode") === "stop", "it can be stopped");
    await app.send("Then delete the first draft");
    await app.frame.locator(".agent-queue-item").waitFor();
    await send(app).click();
    await until(async () => await app.composer.inputValue() !== "", "the waiting message is in the field again");
    assert.equal(await app.composer.inputValue(), "Then delete the first draft");
    assert.equal(await app.frame.locator(".agent-queue-item").count(), 0);
    await app.page.waitForTimeout(500);
    assert.equal(app.creates.length, 1, "Stop sends nothing");
    await app.saved(document => document.composerDraft?.text === "Then delete the first draft", "the draft");
    assert.deepEqual(app.errors, []);
  });
}

for (const [what, code] of [["Stop", "model_busy"], ["a locked Home", "home_locked"]]) {
  test(`${what} while a question waits for its turn gives the next message back`, async t => {
    const app = await openAssistant(t);
    app.ctl.failCreate = { code: "model_busy" };
    await app.send("Write a long story");
    await until(async () => /questions wait for this model/.test(await app.status.textContent()), "the question waits for its turn");
    await app.send("Then delete the first draft");
    await app.frame.locator(".agent-queue-item").waitFor();
    app.ctl.failCreate = { code };
    if (what === "Stop") await send(app).click();
    await until(async () => await app.composer.inputValue() !== "", "the waiting message is in the field again");
    assert.equal(await app.composer.inputValue(), "Then delete the first draft");
    await app.page.waitForTimeout(500);
    assert.deepEqual(await app.questions(), ["Write a long story"], "nothing else is sent");
    assert.deepEqual(app.errors, []);
  });
}

test("Stop does not say of an online model that it has stopped when nobody knows", async t => {
  const app = await openAssistant(t, { offer: online, others: [{ ...localOffer, id: "offer:here" }] });
  app.ctl.hold = true;
  app.ctl.unsure = true;
  await app.send("Write a long story");
  await app.frame.locator(".agent-msg-agent").filter({ hasText: "Rep" }).waitFor({ state: "attached" });
  // The next question goes to another model. This answer still comes from the first.
  await app.frame.locator("#agent-model-picker").click();
  await app.frame.locator("[data-live-offer-id='offer:here']").click();
  await until(async () => await app.frame.locator(".agent-model-name").textContent() === "Local model", "the other model is chosen");
  await send(app).click();
  await until(async () => /stopped/i.test(await app.status.textContent()), "it says something");
  assert.equal((await app.status.textContent()).trim(), "Stopped here. The online model may still finish its answer.");
  assert.deepEqual(app.errors, []);
});

// After a reload only the run itself knows which model writes, not the menu.
const HERE = "Stopped here. Home could not confirm that the model has stopped.", ELSEWHERE = "Stopped here. The online model may still finish its answer.";
for (const [name, asked, next, removed, words] of [
  ["an online answer is not said to have stopped because a model of this Home is chosen now", "offer:online", localOffer.id, false, ELSEWHERE],
  ["nor when its model is no longer in the list", "offer:online", localOffer.id, true, ELSEWHERE],
  ["an answer of this Home is not said to go on online though an online model is chosen now", localOffer.id, "offer:online", false, HERE],
]) {
  test(`Stop after a reload: ${name}`, async t => {
    const others = [{ ...online, id: "offer:online" }];
    const app = await openAssistant(t, { others });
    const choose = async id => {
      await app.frame.locator("#agent-model-picker").click();
      await app.frame.locator(`[data-live-offer-id='${id}']`).click();
      await app.saved(document => document.liveOfferId === id, "the chosen model");
    };
    if (asked !== localOffer.id) await choose(asked);
    app.ctl.hold = true;
    app.ctl.unsure = true;
    await app.send("Write a long story");
    const begun = app.frame.locator(".agent-msg-agent").filter({ hasText: "Rep" });
    await begun.waitFor({ state: "attached" });
    assert.equal(app.creates[0].offer_id, asked);
    await choose(next);
    await app.saved(document => document.sessions[0]?.lastTurn?.providerRunId === "run:1", "the run of the answer");
    if (removed) others.length = 0;
    await app.page.reload();
    await begun.waitFor({ state: "attached" });
    await until(async () => await app.frame.locator(".agent-model-name").textContent()
      === (next === localOffer.id ? "Local model" : "Online model"), "the other model is still chosen");
    await until(async () => await send(app).getAttribute("data-mode") === "stop", "it can be stopped");
    await send(app).click();
    await until(async () => /stopped/i.test(await app.status.textContent()), "it says something");
    assert.deepEqual(app.cancels, ["run:1"]);
    assert.equal((await app.status.textContent()).trim(), words);
    assert.deepEqual(app.errors, []);
  });
}

test("a finished answer is counted for the model that wrote it, not for the one chosen now", async t => {
  const app = await openAssistant(t, { others: [{ ...online, id: "offer:online" }] });
  const choose = async id => {
    await app.frame.locator("#agent-model-picker").click();
    await app.frame.locator(`[data-live-offer-id='${id}']`).click();
    await app.saved(document => document.liveOfferId === id, "the chosen model");
  };
  for (const reload of [false, true]) {
    await choose("offer:online");
    app.ctl.hold = true;
    await app.send("Write a long story");
    const count = reload ? 2 : 1;
    await until(async () => (await app.answers()).filter(text => text.includes("Rep")).length === count, "the answer has begun");
    await choose(localOffer.id);
    if (reload) {
      await app.saved(document => document.sessions[0]?.lastTurn?.providerRunId === "run:2", "the run of the answer");
      await app.reload();
      await until(async () => await send(app).getAttribute("data-mode") === "stop", "the answer goes on");
    }
    app.ctl.hold = false;
    await app.idle();
    await app.saved(document => document.usageTurns?.length === count, "the count");
    assert.equal(app.document().usageTurns.at(-1).model, "Online model", reload ? "after a reload" : "without a reload");
  }
  assert.deepEqual(app.errors, []);
});

for (const [name, asked, words] of [["of this Home", localOffer.id, HERE], ["elsewhere", "offer:online", ELSEWHERE]]) {
  test(`after a reload an answer of a model ${name} is known before the list of models is there`, async t => {
    const app = await openAssistant(t, { others: [{ ...online, id: "offer:online" }] });
    if (asked !== localOffer.id) {
      await app.frame.locator("#agent-model-picker").click();
      await app.frame.locator(`[data-live-offer-id='${asked}']`).click();
      await app.saved(document => document.liveOfferId === asked, "the chosen model");
    }
    let list;
    t.after(() => list?.());
    const reloaded = async run => {
      app.ctl.hold = true;
      await app.send("Write a long story");
      await app.saved(document => document.sessions[0]?.lastTurn?.providerRunId === run, "the run of the answer");
      app.ctl.listed = new Promise(done => { list = done; });
      await app.page.reload();
      await until(async () => await send(app).getAttribute("data-mode") === "stop", "the answer goes on");
    };
    await reloaded("run:1");
    app.ctl.hold = false;
    await app.saved(document => document.usageTurns?.length === 1, "the count");
    assert.equal(app.document().usageTurns[0].model, name === "elsewhere" ? "Online model" : "Local model");
    list();
    await until(async () => /model$/.test(await app.frame.locator(".agent-model-name").textContent()), "the list is there");
    await app.idle();

    app.ctl.unsure = true;
    await reloaded("run:2");
    await send(app).click();
    await until(async () => /stopped/i.test(await app.status.textContent()), "it says something");
    assert.equal((await app.status.textContent()).trim(), words);
    assert.deepEqual(app.cancels, ["run:2"]);
    assert.deepEqual(app.errors, []);
  });
}

test("Stop of an answer that was saved without its model says what is so for every model", async t => {
  const app = await openAssistant(t, { unread: true, sessions: [chat("one", "Rent", {
    messages: [{ id: "one-1", role: "user", text: "Write a long story" }],
    lastTurn: { turnId: "earlier", providerRunId: "run:1", createRequestId: "request:1", state: "streaming", model: "", startedAt: Date.now() },
  })] });
  Object.assign(app.ctl, { hold: true, unsure: true, unread: false });
  await app.reload();
  await until(async () => await send(app).getAttribute("data-mode") === "stop", "it can be stopped");
  await send(app).click();
  await until(async () => /stopped/i.test(await app.status.textContent()), "it says something");
  assert.equal((await app.status.textContent()).trim(), "Stopped here. The model may still finish its answer.");
  assert.deepEqual(app.cancels, ["run:1"]);
  assert.deepEqual(app.errors, []);
});

test("a chat whose project another window removed stands under Chats", async t => {
  const app = await openAssistant(t, { sessions: [chat("one", "Rent"), chat("two", "Garden")] });
  const project = window => window.frame.locator(".agent-projects-item");
  await app.frame.locator(".agent-projects-add").click();
  await app.frame.locator("[data-project-create-input]").fill("House");
  await app.page.keyboard.press("Enter");
  await project(app).waitFor();
  await app.saved(document => document.projects?.length === 1, "the project");
  const other = await app.openWindow();
  await project(other).waitFor();

  await app.frame.locator(".agent-projects-remove").click();
  await app.saved(document => document.projects.length === 0, "the project is gone");
  await other.chatMenu("Garden", "House");
  await until(async () => await project(other).count() === 0, "the project goes here too");
  assert.deepEqual((await other.rows.allTextContents()).map(title => title.trim()).sort(), ["Garden", "Rent"]);
  await other.reload();
  assert.deepEqual((await other.rows.allTextContents()).map(title => title.trim()).sort(), ["Garden", "Rent"]);
  assert.deepEqual(app.errors, []);
});

test("a phone shows the actions of a chat and of a message, large enough for a finger", async t => {
  const app = await openAssistant(t, { sessions: [chat("one", "Rent")] });
  const phone = await app.openWindow({ phone: true });
  // Home tells the app that it stands on a phone.
  await phone.frame.locator(":root").evaluate(node => { node.dataset.elFormFactor = "phone"; });
  const seen = async (locator, name) => {
    // The room and its drawer come up softly.
    await until(() => locator.evaluate(node => {
      for (let at = node; at; at = at.parentElement) if (getComputedStyle(at).opacity !== "1") return false;
      return true;
    }), `${name} can be seen`);
    const { width, height } = await locator.boundingBox();
    assert.ok(Math.round(width) >= 44 && Math.round(height) >= 44, `${name} is ${width} by ${height}`);
  };
  const reply = phone.frame.locator(".agent-msg-agent").first();
  const actions = await reply.locator(".agent-msg-actions button").all();
  assert.ok(actions.length >= 3, "copy it, ask again, remove it");
  for (const action of actions) await seen(action, await action.getAttribute("aria-label"));
  await phone.frame.locator(".agent-harness-drawer-toggle").first().tap();
  await seen(phone.frame.getByRole("button", { name: "Chat actions for Rent", exact: true }), "the chat's menu");
  assert.deepEqual(app.errors, []);
});
