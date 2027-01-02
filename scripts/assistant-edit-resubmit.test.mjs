import { pageFolder } from "./lib/app-page-folder.mjs";
import assert from "node:assert/strict";
import { createServer } from "./lib/stand-in.mjs";
import { once } from "node:events";
import { readFile } from "node:fs/promises";
import { extname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import test from "node:test";
import { chromium } from "./system-uiux-fixture.mjs";
import { savedDocument } from "./lib/assistant-workspace-save.mjs";

// The real Assistant capsule in Chromium; only Runtime responses are fixtures.
const root = resolve(fileURLToPath(new URL("../", import.meta.url)));
const schema = "elastos.assistant.workspace/v2";
const offerId = "offer:edit-fixture";
const types = { ".html": "text/html", ".js": "text/javascript", ".mjs": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml" };
const until = async (predicate, label) => {
  for (const deadline = Date.now() + 5000; !predicate();) {
    assert.ok(Date.now() < deadline, `Timed out: ${label}`);
    await new Promise(done => setTimeout(done, 25));
  }
};

/** Run N answers "Reply N"; `firstReply` holds run 1's events until it resolves.
    `eventsPage(after_sequence)`, when given, serves every run's events pages instead.
    `offers`, when given, are Home's models; `offersReady` holds the list back.
    `chosen` is the model the person has chosen before, "" when they never did.
    `catalogReady()`, when given, holds the second half of each look at the models.
    `catalog` is what that half says; `keep(cid)` answers when Home keeps a model of it.
    `refused(path)` is true while Home cannot answer there. `first`, when given, is what
    the page has read before the other gets its answer: "models" or "chats". */
async function openAssistant(t, { firstReply = null, eventsPage = null, offers = null, offersReady = null, chosen = offerId, catalogReady = null,
  catalog = { schema: "elastos.capsules.catalog/v1", capsules: [] }, keep = null, refused = () => false, first = null } = {}) {
  const read = {}, wasRead = {};
  for (const what of ["models", "chats"]) wasRead[what] = new Promise(done => { read[what] = done; });
  let stored = { schema, revision: 0, document: { v: 1, liveOfferId: chosen, sessions: [] } };
  const creates = [], errors = [], cancels = [];
  const server = createServer(async (req, res) => {
    const url = new URL(req.url, "http://fixture");
    const headers = { "access-control-allow-origin": "null", "access-control-allow-headers": "content-type,x-elastos-home-token",
      "access-control-allow-methods": "GET,POST,PUT,OPTIONS", "cache-control": "no-store" };
    const json = value => { res.writeHead(200, { ...headers, "content-type": "application/json" }); res.end(JSON.stringify(value)); };
    try {
      if (req.method === "OPTIONS") { res.writeHead(204, headers); res.end(); return; }
      if (url.pathname === "/") {
        const origin = `http://127.0.0.1:${server.address().port}`;
        res.writeHead(200, { "content-type": "text/html" });
        res.end(`<!doctype html><style>html,body,iframe{width:100%;height:100%;margin:0;border:0}</style>
          <iframe sandbox="allow-scripts allow-forms allow-modals" src="/apps/assistant/?home_origin=${encodeURIComponent(origin)}#home_token=fixture"></iframe>
          <script>addEventListener('message',event=>{if(event.data?.type==='home-agent:ready'){
            event.source.postMessage({type:'home-agent:open'},'*');
            event.source.postMessage({type:'home-agent:shelf-handover',on:true},'*');}});</script>`);
        return;
      }
      if (url.pathname.startsWith("/api/")) {
        const chunks = []; for await (const chunk of req) chunks.push(chunk);
        const body = chunks.length ? JSON.parse(Buffer.concat(chunks).toString("utf8")) : null;
        if (refused(url.pathname)) { res.writeHead(503, headers); res.end(); return; }
        if (url.pathname === "/api/apps/assistant/workspace-v2") {
          if (req.method === "PUT") {
            assert.equal(body.if_revision, stored.revision);
            stored = { schema, revision: stored.revision + 1, document: savedDocument(body, stored.document) };
          } else if (first === "models") await wasRead.models;
          json(stored); return;
        }
        if (url.pathname === "/api/provider/model/offers_list") {
          await offersReady;
          if (first === "chats") await wasRead.chats;
          json({ offers: offers ?? [{ id: offerId, title: "Edit fixture", operation: "text.generate",
            context: { context_window_tokens: 8192, max_output_tokens: 1024 },
            input_modalities: ["text/plain"], output_modalities: ["text/plain"] }] }); return;
        }
        if (url.pathname === "/api/capsules/catalog") { await catalogReady?.(); json(catalog); return; }
        if (keep && url.pathname === "/api/capsules/interfaces/invoke") {
          const kept = await keep(body.input.cid);
          json({ schema: "elastos.capsules.invoke-result/v1", status: kept ? "ok" : "error", capsule: body.capsule, interface: body.interface,
            method: body.method, request_id: body.request_id, output: { cid: body.input.cid, kept, admitted: kept } }); return;
        }
        if (url.pathname === "/api/provider/model/runs_create") {
          creates.push(body);
          json({ status: "ok", data: { schema: "elastos.model.run/v1", run_id: `run:sha256:${String(creates.length).repeat(64)}`,
            offer_id: offerId, operation: "text.generate", status: "running", sequence_cursor: 0 } }); return;
        }
        if (url.pathname === "/api/provider/model/runs_get") {
          json({ status: "ok", data: { schema: "elastos.model.run/v1", run_id: body.run_id, status: "running" } }); return;
        }
        if (url.pathname === "/api/provider/model/runs_cancel") {
          cancels.push(body);
          json({ status: "ok", data: { schema: "elastos.model.run/v1", run_id: body.run_id, status: "cancelling" } }); return;
        }
        if (url.pathname === "/api/provider/model/runs_events") {
          if (eventsPage) {
            json({ status: "ok", data: { schema: "elastos.model.run-events/v1", run_id: body.run_id,
              ...await eventsPage(body.after_sequence) } }); return;
          }
          const run = body.run_id.at(-1);
          if (run === "1") await firstReply;
          json({ status: "ok", data: { schema: "elastos.model.run-events/v1", run_id: body.run_id, next_cursor: 2, has_more: false,
            events: [{ sequence: 1, kind: "text_delta", data: { text: `Reply ${run}` } },
              { sequence: 2, kind: "completed", terminal: true, data: {} }] } }); return;
        }
        throw new Error(`Unexpected API operation: ${req.method} ${url.pathname}`);
      }
      const match = url.pathname.match(/^\/apps\/(assistant|home)\/(.*)$/);
      assert.ok(match, `Unexpected asset: ${url.pathname}`);
      const base = resolve(root, pageFolder(match[1]));
      const path = resolve(base, match[2] || "index.html");
      assert.ok(path.startsWith(`${base}/`));
      const bytes = await readFile(path);
      // The Runtime's app-document sandbox (browser_capsules.rs
      // shell_content_security_policy): no allow-modals, so confirm() is ignored.
      const csp = match[1] === "assistant" && path === resolve(base, "index.html")
        ? { "content-security-policy": "sandbox allow-scripts allow-forms allow-downloads" } : {};
      res.writeHead(200, { ...headers, ...csp, "content-type": types[extname(path)] || "application/octet-stream" });
      res.end(bytes);
    } catch (error) { errors.push(String(error)); res.writeHead(500); res.end(); }
  });
  server.listen(0, "127.0.0.1"); await once(server, "listening");
  const browser = await chromium.launch({ headless: true });
  t.after(async () => {
    await browser.close();
    server.closeAllConnections();
    await new Promise(done => server.close(done));
  });
  const page = await browser.newPage({ viewport: { width: 1280, height: 900 } });
  page.on("pageerror", error => errors.push(String(error)));
  // Each event comes right after the page has taken over what it read.
  await page.exposeFunction("fixtureRead", what => read[what]());
  await page.addInitScript(() => {
    addEventListener("assistant:model-offers", () => window.fixtureRead("models"));
    addEventListener("assistant:session-selected", () => window.fixtureRead("chats"));
  });
  page.on("dialog", dialog => { errors.push(`browser dialog: ${dialog.message()}`); void dialog.dismiss(); });
  await page.goto(`http://127.0.0.1:${server.address().port}/`);
  const frame = page.frameLocator("iframe");
  const composer = frame.locator("#agent-composer-input");
  await composer.waitFor({ state: "visible" });
  const capsuleFrame = page.frames().find(item => item.url().includes("/apps/assistant/"));
  assert.equal(await capsuleFrame.evaluate(() => window.confirm("probe")), false,
    "as on a real Home, the Assistant document cannot open browser dialogs");
  const userRows = frame.locator(".agent-msg-user");
  const replies = frame.locator(".agent-msg-agent .agent-msg-body");
  // DOM text: rows use content-visibility:auto, so rendered text can be empty.
  const texts = async locator => (await locator.allTextContents()).map(text => text.trim());
  const saved = () => JSON.stringify(stored.document.sessions?.[0]?.messages?.map(message => [message.role, message.text]));
  return {
    page, frame, composer, userRows, replies, creates, cancels, errors,
    userTexts: () => texts(userRows.locator(".agent-msg-body")),
    replyTexts: () => texts(replies),
    // `early` is a press before Assistant knows a model: then the question stays in the field.
    send: async (question, reply, { early = false } = {}) => {
      await composer.fill(question);
      if (!early) await frame.locator("#agent-composer-send:enabled").waitFor({ timeout: 5000 });
      await composer.press("Enter");
      if (reply) await replies.filter({ hasText: reply }).waitFor();
    },
    startEdit: async index => {
      const row = userRows.nth(index);
      await row.hover();
      await row.getByRole("button", { name: "Edit and resubmit" }).click();
      await row.locator("[data-edit-form]").waitFor({ state: "visible", timeout: 5000 });
      return row.locator("[data-edit-form]");
    },
    resubmit: async (form, text, reply) => {
      await form.locator("textarea").fill(text);
      await form.getByRole("button", { name: "Save & submit" }).click();
      await replies.filter({ hasText: reply }).waitFor();
    },
    savedTranscript: async expected => {
      await until(() => saved() === JSON.stringify(expected), "the workspace keeps the transcript");
    },
  };
}

test("Edit on a message sent in this view replaces that turn onward, then resubmits; Cancel and Delete keep indices right", async t => {
  const app = await openAssistant(t);
  await app.send("First question", "Reply 1");
  await app.send("Second question", "Reply 2");
  await app.send("Third question", "Reply 3");

  // The rows were appended as sent; nothing re-rendered the transcript yet.
  assert.equal(await (await app.startEdit(0)).locator("textarea").inputValue(), "First question");
  const second = await app.startEdit(1);
  assert.equal(await second.locator("textarea").inputValue(), "Second question");
  await second.getByRole("button", { name: "Cancel" }).click();
  assert.equal(await app.frame.locator("[data-edit-form]").count(), 0, "Cancel closes the editors");
  assert.deepEqual(await app.userTexts(), ["First question", "Second question", "Third question"]);
  assert.deepEqual(await app.replyTexts(), ["Reply 1", "Reply 2", "Reply 3"], "Cancel keeps the replies");
  assert.equal(app.creates.length, 3, "Cancel does not resubmit");

  // Editing an earlier turn drops it and every later turn and reply.
  await app.resubmit(await app.startEdit(1), "Edited question", "Reply 4");
  assert.deepEqual(await app.userTexts(), ["First question", "Edited question"]);
  assert.deepEqual(await app.replyTexts(), ["Reply 1", "Reply 4"]);
  assert.equal(app.creates.length, 4, "Save & submit sends one new run");
  let prompt = app.creates[3].input.prompt;
  assert.ok(["First question", "Reply 1", "Edited question"].every(text => prompt.includes(text)), prompt);
  assert.ok(!/Second question|Third question|Reply 2|Reply 3/.test(prompt), "the resubmitted run drops the replaced turns");
  await app.savedTranscript([["user", "First question"], ["agent", "Reply 1"], ["user", "Edited question"], ["agent", "Reply 4"]]);

  // Delete asks in the row (Escape and Cancel keep the message), then shifts
  // the later messages; Edit then acts on the message shown.
  const firstReply = app.frame.locator(".agent-msg-agent").filter({ hasText: "Reply 1" });
  const question = firstReply.getByRole("group", { name: "Delete this message?" });
  await firstReply.hover();
  await firstReply.getByRole("button", { name: "Delete" }).click();
  await question.waitFor({ state: "visible", timeout: 5000 });
  await app.page.keyboard.press("Escape");
  await question.waitFor({ state: "detached", timeout: 5000 });
  await firstReply.hover();
  await firstReply.getByRole("button", { name: "Delete" }).click();
  await question.getByRole("button", { name: "Cancel" }).click();
  assert.equal(await question.count(), 0);
  assert.deepEqual(await app.replyTexts(), ["Reply 1", "Reply 4"], "Escape and Cancel keep the reply");
  await firstReply.hover();
  await firstReply.getByRole("button", { name: "Delete" }).click();
  await question.getByRole("button", { name: "Delete" }).click();
  await app.savedTranscript([["user", "First question"], ["user", "Edited question"], ["agent", "Reply 4"]]);
  assert.deepEqual(await app.replyTexts(), ["Reply 4"]);
  const edited = await app.startEdit(1);
  assert.equal(await edited.locator("textarea").inputValue(), "Edited question");
  await app.resubmit(edited, "Final question", "Reply 5");
  assert.deepEqual(await app.userTexts(), ["First question", "Final question"]);
  assert.deepEqual(await app.replyTexts(), ["Reply 5"]);
  prompt = app.creates[4].input.prompt;
  assert.ok(["First question", "Final question"].every(text => prompt.includes(text)), prompt);
  assert.ok(!/Edited question|Reply 1|Reply 4/.test(prompt), prompt);
  await app.savedTranscript([["user", "First question"], ["user", "Final question"], ["agent", "Reply 5"]]);

  // Rename, Edit tags and Import JSON used prompt()/alert(), which this sandbox
  // ignores; they stay out of the chat menu until they work in the page.
  await app.frame.getByRole("button", { name: /^Chat actions for / }).first().click();
  const menuItems = app.frame.getByRole("menuitem");
  await menuItems.first().waitFor();
  const items = await menuItems.allTextContents();
  assert.ok(items.includes("Delete"), items.join(", "));
  for (const hidden of ["Rename", "Edit tags…", "Import JSON…"]) assert.ok(!items.includes(hidden), `${hidden} is not offered`);
  assert.deepEqual(app.errors, []);
});

test("Edit on a queued follow-up sent in this view resubmits that message", async t => {
  let release;
  const app = await openAssistant(t, { firstReply: new Promise(done => { release = done; }) });
  t.after(() => release());
  await app.send("First question");
  await until(() => app.creates.length === 1, "first run created");
  // Queue through the capsule's own module instance; Enter in the composer is
  // covered in assistant-asks-and-keeps.test.mjs.
  const capsule = app.page.frames().find(frame => frame.url().includes("/apps/assistant/"));
  await capsule.evaluate(async () => (await import("/apps/assistant/agent-stream.js"))
    .enqueueFollowUp("Second question", { displayText: "Second question" }));
  await app.frame.locator(".agent-queue-item-text").filter({ hasText: "Second question" }).waitFor();
  release();
  await app.replies.filter({ hasText: "Reply 2" }).waitFor();
  assert.deepEqual(await app.userTexts(), ["First question", "Second question"]);

  const queued = await app.startEdit(1);
  assert.equal(await queued.locator("textarea").inputValue(), "Second question");
  await app.resubmit(queued, "Edited follow-up", "Reply 3");
  assert.deepEqual(await app.userTexts(), ["First question", "Edited follow-up"]);
  assert.deepEqual(await app.replyTexts(), ["Reply 1", "Reply 3"]);
  assert.ok(!/Second question|Reply 2/.test(app.creates[2].input.prompt), app.creates[2].input.prompt);
  await app.savedTranscript([["user", "First question"], ["agent", "Reply 1"], ["user", "Edited follow-up"], ["agent", "Reply 3"]]);
  assert.deepEqual(app.errors, []);
});

test("A reply that has just streamed offers Delete and Regenerate without a redraw", async t => {
  const app = await openAssistant(t);
  await app.send("First question", "Reply 1");
  const reply = text => app.frame.locator(".agent-msg-agent").filter({ hasText: text });
  // A marker survives only while the transcript is not redrawn.
  await reply("Reply 1").evaluate(row => { row.dataset.fixtureStreamed = "1"; });
  await app.send("Second question", "Reply 2");
  await reply("Reply 2").evaluate(row => { row.dataset.fixtureStreamed = "1"; });
  await until(() => app.creates.length === 2, "second run created");
  for (const text of ["Reply 1", "Reply 2"]) {
    const row = reply(text);
    assert.equal(await row.getAttribute("data-fixture-streamed"), "1", `${text} is the streamed row`);
    await row.hover();
    await row.getByRole("button", { name: "Delete" }).waitFor({ state: "attached", timeout: 5000 });
    assert.ok(await row.getByRole("button", { name: "Regenerate reply" }).isEnabled(), `${text} offers Regenerate`);
  }
  const question = reply("Reply 1").getByRole("group", { name: "Delete this message?" });
  await reply("Reply 1").getByRole("button", { name: "Delete" }).click();
  await question.getByRole("button", { name: "Delete" }).click();
  await app.savedTranscript([["user", "First question"], ["user", "Second question"], ["agent", "Reply 2"]]);
  assert.deepEqual(await app.replyTexts(), ["Reply 2"], "Delete removes the reply it was offered on");
  assert.deepEqual(app.errors, []);
});

test("A streamed reply whose provider keeps no copy still offers Delete and Regenerate", async t => {
  const app = await openAssistant(t, { eventsPage: async () => ({ next_cursor: 2, has_more: false, events: [
    { sequence: 1, kind: "text_delta", data: { text: "Shown once" } },
    { sequence: 2, kind: "completed", terminal: true, data: { output_retained: false } }] }) });
  await app.send("Question", "Shown once");
  const row = app.frame.locator(".agent-msg-agent").filter({ hasText: "Shown once" });
  await row.hover();
  await row.getByRole("button", { name: "Delete" }).waitFor({ state: "attached", timeout: 5000 });
  assert.ok(await row.getByRole("button", { name: "Regenerate reply" }).isEnabled());
  assert.equal(await row.getAttribute("data-msg-index"), "1");
  assert.deepEqual(app.errors, []);
});

test("A reply stopped before its run settles still offers Delete and Regenerate", async t => {
  let release;
  const settled = new Promise(done => { release = done; });
  const app = await openAssistant(t, { eventsPage: async after => {
    if (after === 0) return { next_cursor: 1, has_more: false,
      events: [{ sequence: 1, kind: "text_delta", data: { text: "Partial words" } }] };
    await settled;
    return { next_cursor: 2, has_more: false,
      events: [{ sequence: 2, kind: "settlement_unknown", terminal: true, data: {} }] };
  } });
  t.after(() => release());
  await app.send("Question", "Partial words");
  const capsule = app.page.frames().find(frame => frame.url().includes("/apps/assistant/"));
  await capsule.evaluate(async () => { void (await import("/apps/assistant/agent-live.js")).abortLiveChatStream(); });
  await until(() => app.cancels.length === 1, "Stop sends one cancel");
  release();
  const row = app.frame.locator(".agent-msg-agent").filter({ hasText: "Partial words" });
  await row.hover();
  await row.getByRole("button", { name: "Delete" }).waitFor({ state: "attached", timeout: 5000 });
  assert.equal(await row.getAttribute("data-msg-index"), "1");
  await app.frame.locator('.agent-msg-agent .agent-msg-action[data-regenerate]:not([disabled])').waitFor({ state: "attached", timeout: 5000 });
  assert.equal(await app.frame.locator(".agent-msg-agent").count(), 1, "one row for the saved partial");
  assert.deepEqual(app.errors, []);
});

/** A long streamed reply (paragraphs, code block); page `hold` waits on `gate`. */
function longReply({ hold = -1, gate = null } = {}) {
  const parts = [];
  for (let i = 1; i <= 8; i += 1) parts.push(`Paragraph ${i}. ${"The reply keeps going with more words. ".repeat(8)}\n\n`);
  parts.push("\n```js\n");
  for (let i = 1; i <= 12; i += 1) parts.push(`const line${i} = ${i};\n`);
  parts.push("```\n\nLast paragraph of the reply.\n");
  return async after => {
    const index = Number(after);
    if (index === hold) await gate;
    const last = index + 1 === parts.length;
    return { next_cursor: index + (last ? 2 : 1), has_more: !last, events: [
      { sequence: index + 1, kind: "text_delta", data: { text: parts[index] } },
      ...(last ? [{ sequence: index + 2, kind: "completed", terminal: true, data: {} }] : [])] };
  };
}

const scrollState = frame => frame.locator("#agent-harness-stream").evaluate(scroller => {
  const actions = [...document.querySelectorAll(".agent-msg-agent .agent-msg-actions")].at(-1);
  const jump = document.querySelector("[data-agent-jump-latest]");
  return {
    scrollTop: scroller.scrollTop,
    fromBottom: scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight,
    actionsBottom: actions?.getBoundingClientRect().bottom ?? null,
    composerTop: document.querySelector(".taskbar").getBoundingClientRect().top,
    jumpVisible: !!jump && !jump.hidden && jump.getBoundingClientRect().height > 0,
  };
});
/** Two frames: the pin after layout (and any wrong late scroll) has run. */
const settled = frame => frame.locator("#agent-harness-stream").evaluate(() =>
  new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))));
const presented = frame => frame.locator('.agent-msg-agent[data-stream-phase="presentation_done"]').waitFor({ state: "attached", timeout: 10000 });

test("Leaving a running reply releases its follow before the next chat takes the transcript", async t => {
  let release;
  const app = await openAssistant(t, { firstReply: new Promise(done => { release = done; }) });
  t.after(() => release());
  await app.send("Keep this reply running");
  await until(() => app.creates.length === 1, "the first reply starts");
  const scroller = app.frame.locator("#agent-harness-stream");
  const markers = () => scroller.evaluate(el => ({
    following: el.classList.contains("is-follow-bottom"),
    streaming: el.classList.contains("is-live-streaming"),
  }));
  assert.deepEqual(await markers(), { following: true, streaming: true });
  await app.frame.locator("#agent-harness-new-chat").click();
  await app.frame.locator(".agent-harness-empty").waitFor({ state: "visible", timeout: 5000 });
  await settled(app.frame);
  assert.deepEqual(await markers(), { following: false, streaming: false },
    "the idle transcript releases the detached reply's follow");

  // The old response arriving later belongs to its old chat.
  release();
  await app.send("A question in the new chat", "Reply 2");
  await presented(app.frame);
  await settled(app.frame);
  assert.deepEqual(await app.userTexts(), ["A question in the new chat"]);
  assert.deepEqual(await app.replyTexts(), ["Reply 2"]);
  assert.deepEqual(await markers(), { following: false, streaming: false });
  assert.deepEqual(app.errors, []);
});

test("A long streamed reply ends with its actions above the composer and the transcript at the bottom", async t => {
  const app = await openAssistant(t, { eventsPage: longReply() });
  await app.composer.fill("Write a long answer");
  await app.composer.press("Enter");
  await presented(app.frame);
  await settled(app.frame);
  const end = await scrollState(app.frame);
  assert.ok(end.actionsBottom !== null, "the reply has its actions row");
  assert.ok(end.actionsBottom <= end.composerTop,
    `the actions row (bottom ${end.actionsBottom}) is above the composer (top ${end.composerTop})`);
  assert.ok(end.fromBottom < 4, `the transcript is at the bottom (${end.fromBottom}px left)`);
  assert.deepEqual(app.errors, []);
});

test("Edit/resubmit and New chat reset a reader who left the end", async t => {
  const app = await openAssistant(t, { eventsPage: longReply() });
  await app.send("Write a long answer", "Last paragraph of the reply.");
  await presented(app.frame);
  await settled(app.frame);
  await app.frame.locator("#agent-harness-stream").evaluate(el => { el.dispatchEvent(new WheelEvent("wheel", { deltaY: -400 })); el.scrollBy(0, -400); });
  await settled(app.frame);
  assert.ok((await scrollState(app.frame)).fromBottom > 300);
  const form = await app.startEdit(0);
  await app.resubmit(form, "Write the revised answer", "Last paragraph of the reply.");
  await presented(app.frame);
  await settled(app.frame);
  assert.ok((await scrollState(app.frame)).fromBottom <= 8, "the revised reply follows to the end");
  await app.frame.locator("#agent-harness-stream").evaluate(el => { el.dispatchEvent(new WheelEvent("wheel", { deltaY: -400 })); el.scrollBy(0, -400); });
  await settled(app.frame);
  await app.frame.locator("#agent-harness-new-chat").click();
  await app.frame.locator(".agent-harness-empty").waitFor({ state: "visible" });
  await app.send("Write in the new chat", "Last paragraph of the reply.");
  await presented(app.frame);
  await settled(app.frame);
  assert.ok((await scrollState(app.frame)).fromBottom <= 8, "the new chat follows its reply to the end");
  assert.deepEqual(app.errors, []);
});

test("Scrolling up while a reply streams keeps the reader's place and offers Jump to latest", async t => {
  let release;
  const gate = new Promise(done => { release = done; });
  const app = await openAssistant(t, { eventsPage: longReply({ hold: 6, gate }) });
  await app.composer.fill("Write a long answer");
  await app.composer.press("Enter");
  await app.frame.locator(".agent-msg-agent .agent-msg-body", { hasText: "Paragraph 6" }).waitFor();
  const box = await app.frame.locator("#agent-harness-stream").boundingBox();
  await app.page.mouse.move(box.x + box.width / 2, box.y + box.height / 3);
  await app.page.mouse.wheel(0, -400);
  // mouse.wheel returns before the scroll starts: wait until the reader is
  // away from the end, then until the transcript stops moving.
  await app.frame.locator("#agent-harness-stream").evaluate(scroller => new Promise(done => {
    const look = () => scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight > 100 ? done() : requestAnimationFrame(look);
    look();
  }));
  for (let last = -1, now = (await scrollState(app.frame)).scrollTop; now !== last;) {
    await settled(app.frame);
    [last, now] = [now, (await scrollState(app.frame)).scrollTop];
  }
  const held = await scrollState(app.frame);
  release();
  await presented(app.frame);
  await settled(app.frame);
  const end = await scrollState(app.frame);
  assert.ok(Math.abs(end.scrollTop - held.scrollTop) < 2,
    `the reader's place is kept (${held.scrollTop} then ${end.scrollTop})`);
  assert.ok(end.fromBottom > 100, "the transcript did not jump to the end");
  assert.ok(end.jumpVisible, "Jump to latest is offered");
  assert.deepEqual(app.errors, []);
});

/** Cross the stream's freeze boundary before the final code/table blocks. */
const markdownReply = [
  "## Plan\n\nThe reply opens with **bold words** and a short paragraph.\n\n",
  ...Array.from({ length: 8 }, (_, i) => `Paragraph ${i + 1}. ${"Keep this paragraph in the reply. ".repeat(8)}\n\n`),
  "### Steps\n\n1. Read the **first** file\n2. Change the second one\n3. Run the tests\n\n",
  "### Notes\n\n- one bullet\n- another bullet with `code`\n\n",
  "```js\nconst answer = 42;\nconsole.log(answer);\n```\n\n",
  "| Item | State |\n| --- | --- |\n| Plan | Ready |\n\nThe last line of the reply.\n",
].join("");
const replyShape = body => body.evaluate(node => ({
  h2: node.querySelectorAll("h2").length,
  h3: node.querySelectorAll("h3").length,
  strong: node.querySelectorAll("strong").length,
  ol: node.querySelectorAll("ol").length,
  ul: node.querySelectorAll("ul").length,
  pre: node.querySelectorAll("pre").length,
  table: node.querySelectorAll("table").length,
  literalMarkers: (node.textContent.match(/\*\*|^#+ /gm) || []).length,
  html: node.innerHTML,
}));

for (const terminal of ["completed", "cancelled", "failed", "settlement_unknown", "output_unretained"]) {
  test(`A ${terminal} Markdown stream settles frozen blocks into the reopened history render`, async t => {
    let release;
    const gate = new Promise(done => { release = done; });
    const chunks = markdownReply.match(/[\s\S]{1,80}/g);
    const app = await openAssistant(t, { eventsPage: async after => {
      const index = Number(after);
      if (index < chunks.length) return { next_cursor: index + 1, has_more: true,
        events: [{ sequence: index + 1, kind: "text_delta", data: { text: chunks[index] } }] };
      await gate;
      return { next_cursor: index + 1, has_more: false,
        events: [{ sequence: index + 1, kind: terminal === "output_unretained" ? "completed" : terminal, terminal: true,
          data: terminal === "failed" ? { code: "run_failed", message: "Fixture run failed" }
            : terminal === "output_unretained" ? { output_retained: false } : {} }] };
    } });
    t.after(() => release());
    // Exercise completion after slow streaming renders, without replacing the renderer.
    if (terminal === "completed") {
      const cdp = await app.page.context().newCDPSession(app.page);
      await cdp.send("Emulation.setCPUThrottlingRate", { rate: 6 });
    }
    await app.send("Write a plan", "The last line of the reply.");
    const row = app.frame.locator(".agent-msg-agent");
    const body = row.locator(".agent-msg-body");
    assert.ok(await body.locator(".agent-stream-frozen-block").count() > 0, "streaming froze earlier paragraphs");
    const streaming = await replyShape(body);
    assert.equal(streaming.h2 + streaming.strong + streaming.pre + streaming.table, 0, "live chunks stay plain");
    assert.ok(streaming.literalMarkers > 0, "Markdown markers remain visible during streaming");
    if (terminal === "cancelled" || terminal === "settlement_unknown") {
      await app.frame.getByRole("button", { name: "Stop", exact: true }).click();
      await until(() => app.cancels.length === 1, "Stop sends one cancel");
    }
    release();
    await app.frame.locator('.agent-msg-agent .agent-msg-body[data-md-painted="1"]').waitFor();
    if (terminal === "completed" || terminal === "cancelled") await presented(app.frame);
    if (terminal === "failed") await row.locator(".agent-msg-stopped").waitFor();
    const finished = await replyShape(body);
    assert.deepEqual(
      { h2: finished.h2, h3: finished.h3, strong: finished.strong, ol: finished.ol, ul: finished.ul,
        pre: finished.pre, table: finished.table, literalMarkers: finished.literalMarkers },
      { h2: 1, h3: 2, strong: 2, ol: 1, ul: 1, pre: 1, table: 1, literalMarkers: 0 });
    assert.equal(await body.locator(".agent-stream-frozen-block").count(), 0, "settling replaces every frozen block");
    await app.savedTranscript([["user", "Write a plan"], ["agent", markdownReply.trim()]]);
    await app.page.reload();
    await app.composer.waitFor({ state: "visible" });
    await body.waitFor();
    assert.equal(finished.html, (await replyShape(body)).html, "finished and reopened HTML match exactly");
    assert.deepEqual(app.errors, []);
  });
}

for (const size of [8000, 8001]) {
  test(`A ${size}-character streamed reply keeps the history rendering cap`, async t => {
    const reply = "**Bold** " + "x".repeat(size - 9);
    const chunks = reply.match(/[\s\S]{1,400}/g);
    const app = await openAssistant(t, { eventsPage: async after => {
      const index = Number(after);
      const last = index + 1 === chunks.length;
      return { next_cursor: index + (last ? 2 : 1), has_more: !last, events: [
        { sequence: index + 1, kind: "text_delta", data: { text: chunks[index] } },
        ...(last ? [{ sequence: index + 2, kind: "completed", terminal: true, data: {} }] : [])] };
    } });
    await app.send("Long reply");
    await presented(app.frame);
    const body = app.replies;
    const finished = await body.innerHTML();
    assert.equal(await body.locator("strong").count(), size === 8000 ? 1 : 0);
    assert.equal(await body.getAttribute("data-md-source"), reply, "the entire source survives the cap");
    await app.savedTranscript([["user", "Long reply"], ["agent", reply]]);
    await app.page.reload();
    await app.composer.waitFor({ state: "visible" });
    await body.waitFor();
    assert.equal(await body.innerHTML(), finished, "the cap is the same after reopening");
    assert.deepEqual(app.errors, []);
  });
}

// These deltas arrive in one poll. Verify the painted body in a real DOM,
// including the finished template, before the workspace is reopened.
test("Two consecutive deltas settle before reopen when the provider drops its output", async t => {
  const app = await openAssistant(t, { eventsPage: async () => ({ next_cursor: 3, has_more: false, events: [
    { sequence: 1, kind: "text_delta", data: { text: "**Hel" } },
    { sequence: 2, kind: "text_delta", data: { text: "lo**" } },
    { sequence: 3, kind: "completed", terminal: true, data: { output_retained: false } },
  ] }) });
  await app.send("Question");
  await app.replies.locator("strong").waitFor();
  assert.equal(await app.replies.textContent(), "Hello", "both deltas paint before reopen");
  const finished = await app.replies.innerHTML();
  await app.savedTranscript([["user", "Question"], ["agent", "**Hello**"]]);
  await app.page.reload();
  await app.composer.waitFor({ state: "visible" });
  await app.replies.waitFor();
  assert.equal(await app.replies.innerHTML(), finished);
  assert.deepEqual(app.errors, []);
});

/** The kinds of model a person can choose: on this Home, at an online company
    with a key, on a contact's Home, and online through a contact's Home. */
const textModel = (id, title, more = {}) => ({ id, title, operation: "text.generate",
  input_modalities: ["text/plain"], output_modalities: ["text/plain"], ...more });
const online = label => ({ hosted: { placement: "hosted", backend_provider_label: label, requested_selector: "vendor/model" } });
const context = { context_window_tokens: 8192, max_output_tokens: 1024 };
const annas = { remote_service: { grant_id: "grant-1", display_name: "Anna's Home" } };
const KINDS = [
  { title: "Kept here", offer: textModel(offerId, "Kept here", { context }), here: true, says: "Private on this Home" },
  { title: "Online model", offer: textModel("hosted:one", "Online model", online("OpenRouter")),
    says: "Your messages go to OpenRouter" },
  { title: "Anna's model", offer: textModel("remote:grant-1:kept", "Anna's model", annas),
    says: "Your messages go to Anna's Home" },
  { title: "Anna's online model", offer: textModel("remote:grant-1:online", "Anna's online model", { ...annas, ...online("Venice") }),
    says: "Your messages go to Anna's Home, then Venice" },
];
const chooseModel = async (app, title) => {
  await app.frame.locator("#agent-model-picker").click();
  await app.frame.locator("#agent-model-menu .agent-model-option")
    .filter({ has: app.frame.locator(".agent-model-option-title").getByText(title, { exact: true }) }).click();
  await app.frame.locator("#agent-model-menu").waitFor({ state: "hidden", timeout: 5000 });
};
const emptyLine = app => app.frame.locator(".agent-harness-empty-sub");

test("A new chat says where its messages go before the first one is sent, and so does the instruction", async t => {
  const app = await openAssistant(t, { offers: KINDS.map(kind => kind.offer) });
  for (const [index, kind] of [...KINDS, KINDS[0]].entries()) {
    if (index) await app.frame.locator("#agent-harness-new-chat").click();
    await emptyLine(app).waitFor({ state: "visible", timeout: 5000 });
    await chooseModel(app, kind.title);
    assert.equal(await emptyLine(app).textContent(), kind.says, kind.title);
    await app.send(`Question ${index + 1}`, `Reply ${index + 1}`);
    const sent = JSON.stringify(app.creates[index]);
    assert.equal(app.creates[index].offer_id, kind.offer.id);
    assert.equal(/running privately|this machine/.test(sent), kind.here === true, `${kind.title}: ${sent}`);
    assert.match(sent, /helpful assistant.*This chat has no tools/s, "every model reads that it has no tools");
  }
  // Another app of Home hands over a model while a new chat is open.
  await app.frame.locator("#agent-harness-new-chat").click();
  assert.equal(await emptyLine(app).textContent(), KINDS[0].says);
  await app.page.evaluate(id => document.querySelector("iframe").contentWindow
    .postMessage({ type: "home-agent:open", query: { offer_id: id } }, "*"), KINDS[1].offer.id);
  await emptyLine(app).getByText(KINDS[1].says, { exact: true }).waitFor({ timeout: 2000 });
  assert.deepEqual(app.errors, []);
});

test("Until Home knows the chosen model, a new chat does not say that it is private", async t => {
  let release;
  const app = await openAssistant(t, { offers: [{ ...KINDS[1].offer, id: offerId }], offersReady: new Promise(done => { release = done; }) });
  t.after(() => release());
  await emptyLine(app).waitFor({ state: "attached", timeout: 5000 });
  assert.equal(await emptyLine(app).textContent(), "");
  const picker = app.frame.locator("#agent-model-picker");
  assert.equal(await picker.getAttribute("aria-label"), CHECKING, "not read yet is not the same as no model");
  assert.equal(await picker.locator(".agent-model-name").textContent(), CHECKING);
  assert.equal(await app.frame.locator("#agent-composer-send").getAttribute("title"), CHECKING);
  release();
  await emptyLine(app).getByText(KINDS[1].says, { exact: true }).waitFor({ timeout: 5000 });
  assert.deepEqual(app.errors, []);
});

test("Without a choice Assistant takes a model on this Home, never one that sends messages away", async t => {
  const [here, ...away] = KINDS.map(kind => kind.offer);
  const offers = [...away, here];
  const app = await openAssistant(t, { offers, chosen: "" });
  const picker = app.frame.locator("#agent-model-picker");
  const send = app.frame.locator("#agent-composer-send");
  await emptyLine(app).getByText("Private on this Home", { exact: true }).waitFor({ timeout: 5000 });
  await app.send("Question 1", "Reply 1");
  assert.equal(app.creates[0].offer_id, here.id, "the model on this Home answers, also when others stand before it");

  // The model on this Home goes away in the middle of the chat.
  offers.pop();
  await picker.click();
  await app.frame.locator('#agent-model-menu [data-model-action="refresh-models"]').click();
  await app.frame.locator('#agent-model-picker[aria-label="Choose a model"]').waitFor({ timeout: 5000 });
  assert.equal((await picker.locator(".agent-model-name").textContent()).trim(), "Choose a model");
  await picker.click();
  await app.composer.fill("Question 2");
  assert.equal(await send.isDisabled(), true);
  assert.equal(await send.getAttribute("title"), "Choose a model");
  await app.composer.press("Enter");
  const edit = await app.startEdit(0);
  await edit.locator("textarea").fill("Question 1 again");
  await edit.getByRole("button", { name: "Save & submit" }).click();
  await app.frame.locator("[data-agent-stream-status]").getByText("Choose a model to send this.", { exact: true }).waitFor({ timeout: 5000 });
  assert.equal(app.creates.length, 1, "nothing goes to a model that the person did not choose");

  await chooseModel(app, "Online model");
  await app.send("Question 2", "Reply 2");
  assert.equal(app.creates[1].offer_id, away[0].id, "the person's own choice answers");
  assert.deepEqual(app.errors, []);
});

const word = app => app.frame.locator("[data-agent-stream-status]");
const CHOOSE = "Choose a model to send this.";
const CHECKING = "Checking models on this Home…";
const KEEPING = "Keeping this model on this Home…";
const UNREAD = "Could not read the models. Try again.";
const KEEP_FAILED = "Could not keep this model on this Home. Select it again to retry.";
const noModel = app => app.frame.locator('#agent-model-picker[aria-label="Choose a model"]').waitFor({ timeout: 5000 });
const lookAgain = async app => {
  const picker = app.frame.locator("#agent-model-picker");
  await picker.click();
  await app.frame.locator('#agent-model-menu [data-model-action="refresh-models"]').click();
  await picker.click(); // The menu stays open after Refresh.
};

test("A model chosen while Home still reads the list answers the question sent to it", async t => {
  let held = null, looks = 0, release;
  const app = await openAssistant(t, { offers: [KINDS[1].offer, KINDS[2].offer], chosen: "",
    catalogReady: () => { looks += 1; return held; } });
  t.after(() => release?.());
  await noModel(app);
  held = new Promise(done => { release = done; });
  const before = looks;
  await lookAgain(app);
  await until(() => looks > before, "Home reads the list again");
  // Another app hands over a model that is not there: the button follows at once.
  await app.page.evaluate(() => document.querySelector("iframe").contentWindow
    .postMessage({ type: "home-agent:open", query: { offer_id: "offer:gone" } }, "*"));
  await app.frame.locator(".agent-model-name").getByText("Chosen model unavailable", { exact: true }).waitFor({ timeout: 5000 });
  await chooseModel(app, "Online model");
  await app.send("Question 1");
  await until(() => app.creates.length === 1, "the question is sent while the list is still being read");
  assert.equal(app.creates[0].offer_id, KINDS[1].offer.id);
  await app.replies.filter({ hasText: "Reply 1" }).waitFor();
  release();
  assert.deepEqual(app.errors, []);
});

test("The first question after opening Assistant is answered while Home still reads the list", async t => {
  let release;
  const held = new Promise(done => { release = done; });
  t.after(() => release());
  const app = await openAssistant(t, { offers: [KINDS[0].offer], chosen: "", catalogReady: () => held, first: "models" });
  await emptyLine(app).getByText(KINDS[0].says, { exact: true }).waitFor({ timeout: 5000 });
  await app.send("Question 1");
  await until(() => app.creates.length === 1, "the question is sent");
  assert.equal(app.creates[0].offer_id, KINDS[0].offer.id);
  await app.replies.filter({ hasText: "Reply 1" }).waitFor();
  assert.deepEqual(app.errors, []);
});

test("Before Assistant knows a model the first question stays in the field, and is answered after that", async t => {
  let release;
  const held = new Promise(done => { release = done; });
  t.after(() => release());
  const app = await openAssistant(t, { offers: [KINDS[0].offer], chosen: "", catalogReady: () => held, first: "chats" });
  await app.send("Question 1", null, { early: true });
  assert.equal(await app.composer.inputValue(), "Question 1");
  assert.equal(await app.frame.locator("#agent-composer-send").getAttribute("title"), CHECKING);
  release();
  await emptyLine(app).getByText(KINDS[0].says, { exact: true }).waitFor({ timeout: 5000 });
  assert.equal(app.creates.length, 0, "nothing goes out by itself");
  await app.composer.press("Enter");
  await app.replies.filter({ hasText: "Reply 1" }).waitFor();
  assert.deepEqual(app.errors, []);
});

test("An edit without a model takes nothing away, and is sent once the person says so again", async t => {
  const [here, away] = KINDS.map(kind => kind.offer);
  const offers = [away, here];
  const app = await openAssistant(t, { offers, chosen: "" });
  await app.send("Question 1", "Reply 1");
  await app.send("Question 2", "Reply 2");
  offers.pop();
  await lookAgain(app);
  await noModel(app);
  const edit = await app.startEdit(0);
  await edit.locator("textarea").fill("Question 1 again");
  const submit = edit.getByRole("button", { name: /^Save & submit/ });
  await submit.click();
  await word(app).getByText(CHOOSE, { exact: true }).waitFor({ timeout: 5000 });
  assert.equal(await edit.locator("textarea").inputValue(), "Question 1 again", "the editor stays open");
  assert.deepEqual(await app.replyTexts(), ["Reply 1", "Reply 2"], "nothing is removed for what is not sent");
  await app.savedTranscript([["user", "Question 1"], ["agent", "Reply 1"], ["user", "Question 2"], ["agent", "Reply 2"]]);
  // The same holds for writing an answer anew.
  const last = app.frame.locator(".agent-msg-agent").filter({ hasText: "Reply 2" });
  await last.hover();
  await last.getByRole("button", { name: "Regenerate reply" }).click();
  assert.deepEqual(await app.replyTexts(), ["Reply 1", "Reply 2"]);

  // The model is there again: the word goes, and nothing goes out by itself.
  offers.push(here);
  await lookAgain(app);
  await word(app).waitFor({ state: "hidden", timeout: 5000 });
  assert.equal(app.creates.length, 2);
  await submit.click();
  await app.replies.filter({ hasText: "Reply 3" }).waitFor();
  assert.equal(app.creates[2].offer_id, here.id);
  assert.deepEqual(await app.userTexts(), ["Question 1 again"]);
  assert.deepEqual(app.errors, []);
});

test("A waiting question whose model goes away returns to the field", async t => {
  const [here, away] = KINDS.map(kind => kind.offer);
  const offers = [away, here];
  let release;
  const app = await openAssistant(t, { offers, chosen: "", firstReply: new Promise(done => { release = done; }) });
  t.after(() => release());
  await app.send("Question 1");
  await until(() => app.creates.length === 1, "the first question is sent");
  await app.send("Question 2");
  await app.frame.locator(".agent-queue-item-text").getByText("Question 2").waitFor();
  offers.pop();
  await lookAgain(app);
  await noModel(app);
  release();
  await word(app).getByText(CHOOSE, { exact: true }).waitFor({ timeout: 5000 });
  assert.equal(await app.composer.inputValue(), "Question 2");
  assert.equal(await app.frame.locator(".agent-queue-item").count(), 0);
  assert.deepEqual(await app.userTexts(), ["Question 1"], "nothing stands in the chat that was not sent");
  await chooseModel(app, "Online model");
  await word(app).waitFor({ state: "hidden", timeout: 5000 });
  assert.equal(app.creates.length, 1, "only the person sends it to another model");
  await app.composer.press("Enter");
  await app.replies.filter({ hasText: "Reply 2" }).waitFor();
  assert.equal(app.creates[1].offer_id, away.id);
  assert.deepEqual(app.errors, []);
});

test("An edit never gets the answer to the words that stood there before", async t => {
  let readable = true;
  const app = await openAssistant(t, { eventsPage: async () => !readable ? { next_cursor: "unreadable" } : { next_cursor: 2, has_more: false,
    events: [{ sequence: 1, kind: "text_delta", data: { text: `Answer ${app.creates.length}` } },
      { sequence: 2, kind: "completed", terminal: true, data: {} }] } });
  await app.send("First question", "Answer 1");
  readable = false;
  await app.send("Old question");
  const check = word(app).getByRole("button", { name: "Check status" });
  await check.waitFor();
  readable = true;
  // Nor does an earlier question get it, when its answer is to be written anew.
  const first = app.frame.locator(".agent-msg-agent").filter({ hasText: "Answer 1" });
  await first.hover();
  await first.getByRole("button", { name: "Regenerate reply" }).click();
  assert.equal(await first.locator("[data-delete-confirm-bar]").count(), 0, "nothing is offered that cannot be done now");
  const edit = await app.startEdit(1);
  await edit.locator("textarea").fill("New question");
  await edit.getByRole("button", { name: "Save & submit" }).click();
  await check.waitFor();
  assert.equal(await edit.locator("textarea").inputValue(), "New question", "the editor stays open while the old answer is open");
  assert.deepEqual(await app.replyTexts(), ["Answer 1"]);
  await check.click();
  await app.replies.filter({ hasText: "Answer 2" }).waitFor();
  await edit.getByRole("button", { name: "Save & submit" }).click();
  await app.replies.filter({ hasText: "Answer 3" }).waitFor();
  assert.ok(app.creates[2].input.prompt.includes("New question"));
  assert.deepEqual(await app.replyTexts(), ["Answer 1", "Answer 3"]);
  assert.deepEqual(app.errors, []);
});

for (const kept of [true, false]) {
  test(`Nothing goes to the old model while Home ${kept ? "keeps the one just chosen" : "tries in vain to keep another"}`, async t => {
    const cid = `bafybei${"a".repeat(52)}`;
    const here = textModel(`model:${"a".repeat(64)}`, "raw name", { context });
    let answer;
    const answered = new Promise(done => { answer = done; });
    const app = await openAssistant(t, { offers: [KINDS[1].offer, here], chosen: KINDS[1].offer.id, keep: () => answered,
      catalog: { schema: "elastos.capsules.catalog/v1", model_catalog_state: "verified", capsules: [{ source: "signed-model-catalog", role: "content",
        installed: false, launchable: false, cid, title: "Kept model", signature_state: "catalog-signature-verified",
        model_runtime: { admitted: true, dispatch_ready: true, offer_id: here.id } }] } });
    t.after(() => answer(false));
    const send = app.frame.locator("#agent-composer-send");
    await emptyLine(app).getByText(KINDS[1].says, { exact: true }).waitFor({ timeout: 5000 });
    await app.frame.locator("#agent-model-picker").click();
    await app.frame.locator("#agent-model-menu .agent-model-option").filter({ hasText: "Kept model" }).click();
    // The person goes on without waiting for Home.
    await app.page.keyboard.press("Escape");
    await app.frame.locator("#agent-model-menu").waitFor({ state: "hidden", timeout: 5000 });
    await app.composer.click();
    await app.composer.fill("Only for this Home");
    assert.equal(await send.isDisabled(), true);
    assert.equal(await send.getAttribute("title"), "Keeping this model on this Home…");
    assert.equal(await emptyLine(app).textContent(), "", "where it goes is not known yet");
    await app.composer.press("Enter");
    assert.equal(await app.composer.inputValue(), "Only for this Home");
    answer(kept);
    if (kept) await emptyLine(app).getByText("Private on this Home", { exact: true }).waitFor({ timeout: 5000 });
    else await word(app).getByText("Could not keep this model on this Home. Select it again to retry.", { exact: true }).waitFor({ timeout: 5000 });
    assert.equal(app.creates.length, 0);
    assert.equal(await send.isEnabled(), true);
    await app.composer.press("Enter");
    await app.replies.filter({ hasText: "Reply 1" }).waitFor();
    assert.equal(app.creates[0].offer_id, kept ? here.id : KINDS[1].offer.id, "the model that the button names");
    assert.deepEqual(app.errors, []);
  });
}

/** Home with one online model and one that it has to keep before it is used. */
const keptCid = `bafybei${"a".repeat(52)}`;
const keptOffer = textModel(`model:${"a".repeat(64)}`, "raw name", { context });
const keepable = () => ({ chosen: KINDS[1].offer.id, offers: [KINDS[1].offer, keptOffer],
  catalog: { schema: "elastos.capsules.catalog/v1", model_catalog_state: "verified", capsules: [{ source: "signed-model-catalog", role: "content",
    installed: false, launchable: false, cid: keptCid, title: "Kept model", signature_state: "catalog-signature-verified",
    model_runtime: { admitted: true, dispatch_ready: true, offer_id: keptOffer.id } }] } });
const modelName = (app, name) => app.frame.locator(".agent-model-name").getByText(name, { exact: true }).waitFor({ timeout: 5000 });
const menu = app => app.frame.locator("#agent-model-menu");
/** Asks Home to keep the model and closes the menu without waiting for it. */
const askToKeep = async (app, opener = "#agent-model-picker") => {
  await app.frame.locator(opener).click();
  await menu(app).locator(".agent-model-option").filter({ hasText: "Kept model" }).click();
  await app.page.keyboard.press("Escape");
  await menu(app).waitFor({ state: "hidden", timeout: 5000 });
};

test("A model that Home could not keep is named so also when no other model is there", async t => {
  const home = keepable(), answers = [];
  const app = await openAssistant(t, { ...home, keep: () => new Promise(done => { answers.push(done); }) });
  t.after(() => answers.forEach(done => done(false)));
  await emptyLine(app).getByText(KINDS[1].says, { exact: true }).waitFor({ timeout: 5000 });
  await app.send("Question 1", "Reply 1");
  home.offers.shift();
  await lookAgain(app);
  await modelName(app, "Chosen model unavailable");
  const edit = await app.startEdit(0);
  await edit.locator("textarea").fill("Question 1 again");
  const submit = edit.getByRole("button", { name: /^Save & submit/ });
  await submit.click();
  await word(app).getByText(CHOOSE, { exact: true }).waitFor({ timeout: 5000 });
  await askToKeep(app);
  await until(() => answers.length === 1, "Home is asked to keep the model");
  assert.equal(await word(app).textContent(), KEEPING, "a model is chosen, so nothing asks for one");
  await submit.click();
  assert.equal(await word(app).textContent(), KEEPING);
  answers[0](false);
  await word(app).getByText(KEEP_FAILED, { exact: true }).waitFor({ timeout: 5000 });
  await modelName(app, "Chosen model unavailable");
  // The word is still true after another look at the models.
  await lookAgain(app);
  await app.frame.locator("#agent-model-picker").click();
  assert.equal(await menu(app).getByRole("alert").textContent(), KEEP_FAILED);
  await app.page.keyboard.press("Escape");
  assert.equal(await word(app).textContent(), KEEP_FAILED);

  await askToKeep(app);
  await until(() => answers.length === 2, "Home is asked again");
  assert.equal(await word(app).textContent(), KEEPING);
  answers[1](true);
  await word(app).waitFor({ state: "hidden", timeout: 5000 });
  assert.equal(app.creates.length, 1);
  await submit.click();
  await app.replies.filter({ hasText: "Reply 2" }).waitFor();
  assert.equal(app.creates[1].offer_id, keptOffer.id);
  assert.deepEqual(await app.userTexts(), ["Question 1 again"]);
  assert.deepEqual(app.errors, []);
});

test("A newer choice ends the wait for a model that Home is still asked to keep", async t => {
  const home = keepable(), answers = [];
  home.offers.push(KINDS[2].offer);
  const app = await openAssistant(t, { ...home, keep: () => new Promise(done => { answers.push(done); }) });
  t.after(() => answers.forEach(done => done(false)));
  await emptyLine(app).getByText(KINDS[1].says, { exact: true }).waitFor({ timeout: 5000 });
  await askToKeep(app);
  await until(() => answers.length === 1, "Home is asked to keep the model");
  await modelName(app, KEEPING);
  // Another app of Home hands over a model.
  await app.page.evaluate(id => document.querySelector("iframe").contentWindow
    .postMessage({ type: "home-agent:open", query: { offer_id: id } }, "*"), KINDS[2].offer.id);
  await emptyLine(app).getByText(KINDS[2].says, { exact: true }).waitFor({ timeout: 5000 });
  await app.frame.locator("#agent-model-picker").click();
  assert.equal(await menu(app).getByText(KEEPING).count(), 0, "Home keeps nothing for this choice");
  await menu(app).locator(".agent-model-option").filter({ hasText: "Online model" }).first().click({ timeout: 5000 });
  await emptyLine(app).getByText(KINDS[1].says, { exact: true }).waitFor({ timeout: 5000 });
  answers[0](false);
  await app.send("Question 1", "Reply 1");
  assert.equal(app.creates[0].offer_id, KINDS[1].offer.id);
  assert.equal(await word(app).isHidden(), true, "the late answer says nothing about the newer choice");
  assert.deepEqual(app.errors, []);
});

for (const half of ["/api/provider/model/offers_list", "/api/capsules/catalog"]) {
  test(`When Home cannot read its models Assistant says so and asks for no choice: ${half}`, async t => {
    let away = "";
    const app = await openAssistant(t, { ...keepable(), keep: () => true, refused: path => path === away });
    await emptyLine(app).getByText(KINDS[1].says, { exact: true }).waitFor({ timeout: 5000 });
    await chooseModel(app, "Kept model");
    await app.send("Question 1", "Reply 1");
    away = half;
    await lookAgain(app);
    await modelName(app, UNREAD);
    const send = app.frame.locator("#agent-composer-send");
    assert.equal(await app.frame.locator("#agent-model-picker").getAttribute("aria-label"), UNREAD);
    await app.composer.fill("Question 2");
    assert.equal(await send.getAttribute("title"), UNREAD);
    if (half.endsWith("offers_list")) {
      await app.frame.locator("#agent-model-picker").click();
      assert.equal(await menu(app).locator(".agent-model-menu-empty").textContent(), UNREAD);
      await app.page.keyboard.press("Escape");
    }
    const edit = await app.startEdit(0);
    await edit.locator("textarea").fill("Question 1 again");
    const submit = edit.getByRole("button", { name: /^Save & submit/ });
    await submit.click();
    await word(app).getByText(UNREAD, { exact: true }).waitFor({ timeout: 5000 });
    assert.equal(await edit.locator("textarea").inputValue(), "Question 1 again");
    away = "";
    await lookAgain(app);
    await word(app).waitFor({ state: "hidden", timeout: 5000 });
    await modelName(app, "Kept model");
    assert.equal(app.creates.length, 1);
    await submit.click();
    await app.replies.filter({ hasText: "Reply 2" }).waitFor();
    assert.equal(app.creates[1].offer_id, keptOffer.id);
    assert.equal(await app.composer.inputValue(), "Question 2");
    assert.deepEqual(app.errors, []);
  });
}

test("A model that is ready before Home offers it is still being looked for, not missing", async t => {
  const home = keepable(), later = home.offers.splice(0);
  let looks = 0;
  const app = await openAssistant(t, { ...home, chosen: "", catalogReady: () => { looks += 1; } });
  // Assistant looks again by itself, once it has read that the model is ready and not offered.
  await until(() => looks > 1, "Assistant looks again");
  await modelName(app, CHECKING);
  assert.equal(await emptyLine(app).textContent(), "");
  assert.equal(await app.frame.locator("[data-agent-get-model]").count(), 0, "nobody is sent for a model that is there");
  await app.frame.locator("#agent-model-picker").click();
  assert.equal(await menu(app).locator(".agent-model-menu-empty").textContent(), CHECKING);
  await app.page.keyboard.press("Escape");
  home.offers.push(later[1]);
  await lookAgain(app);
  await modelName(app, "Kept model");
  assert.deepEqual(app.errors, []);
});

test("Settings names the model that the button names, also while Home is asked to keep one", async t => {
  let answer;
  const home = keepable();
  const app = await openAssistant(t, { ...home, keep: () => new Promise(done => { answer = done; }) });
  t.after(() => answer?.(false));
  await emptyLine(app).getByText(KINDS[1].says, { exact: true }).waitFor({ timeout: 5000 });
  await app.frame.locator('[data-sidebar-nav="configure"]').click();
  await app.frame.locator('[data-configure-section="models"]').click();
  const label = app.frame.locator("[data-current-model-label]");
  const facts = app.frame.locator("[data-model-selection-facts]");
  await label.getByText("Online model", { exact: true }).waitFor({ timeout: 5000 });
  assert.equal(await facts.isVisible(), true);
  await askToKeep(app, "[data-model-picker-open]");
  await modelName(app, KEEPING);
  assert.equal(await label.textContent(), KEEPING);
  assert.equal(await facts.isHidden(), true, "the facts of the earlier model go with its name");
  await until(() => answer, "Home is asked to keep the model");
  answer(false);
  await label.getByText("Online model", { exact: true }).waitFor({ timeout: 5000 });
  assert.equal(await facts.isVisible(), true);
  // A model of this Home has the name that the menu and the button give it.
  answer = null;
  await askToKeep(app, "[data-model-picker-open]");
  await until(() => answer, "Home is asked again");
  answer(true);
  await modelName(app, "Kept model");
  assert.equal(await label.textContent(), "Kept model");
  await app.frame.locator("[data-model-picker-open]").click();
  await menu(app).locator(".agent-model-option").filter({ hasText: "Online model" }).first().click({ timeout: 5000 });
  await label.getByText("Online model", { exact: true }).waitFor({ timeout: 5000 });
  home.offers.shift();
  await lookAgain(app);
  await modelName(app, "Chosen model unavailable");
  assert.equal(await label.textContent(), "Chosen model unavailable", "a model was chosen, it is only not there");
  assert.deepEqual(app.errors, []);
});

test("a release without models on this Home leads to none, also beside an online one", async t => {
  const online = KINDS.find(kind => !kind.here);
  for (const leftOut of [undefined, ["models", "people"]]) {
    const app = await openAssistant(t, { offers: [online.offer], chosen: online.offer.id,
      catalog: { schema: "elastos.capsules.catalog/v1", model_catalog_state: "unconfigured", capsules: [], policy: { left_out: leftOut } } });
    await app.frame.locator("#agent-model-picker").click();
    const entries = await app.frame.locator("#agent-model-menu [data-model-action]").allTextContents();
    assert.deepEqual(entries, leftOut ? ["Refresh models", "Manage models"] : ["Refresh models", "Find models in Marketplace", "Manage models"]);
    await app.page.keyboard.press("Escape");
    await app.frame.locator('[data-sidebar-nav="configure"]').click();
    await app.frame.locator('[data-configure-section="prompt"]').click();
    await app.frame.locator("[data-system-prompt]").waitFor();
    assert.equal(await app.frame.locator("[data-agent-notes]").isVisible(), !leftOut, "notes are for a model on this Home");
    assert.deepEqual(app.errors, []);
  }
});

test("Assistant leads to models on this Home only after Home has said that it has them", async t => {
  const online = KINDS.find(kind => !kind.here);
  for (const leftOut of [undefined, ["models"]]) {
    let say, refuse = false; const said = new Promise(done => { say = done; });
    t.after(() => say());
    const app = await openAssistant(t, { offers: [online.offer], chosen: online.offer.id, catalogReady: () => said,
      refused: path => refuse && path === "/api/capsules/catalog",
      catalog: { schema: "elastos.capsules.catalog/v1", capsules: [], policy: { left_out: leftOut } } });
    const entries = async () => {
      await app.frame.locator("#agent-model-picker").click();
      const all = await app.frame.locator("#agent-model-menu [data-model-action]").allTextContents();
      await app.page.keyboard.press("Escape");
      return all;
    };
    assert.deepEqual(await entries(), ["Refresh models", "Manage models"]);
    await app.frame.locator('[data-sidebar-nav="configure"]').click();
    await app.frame.locator('[data-configure-section="prompt"]').click();
    await app.frame.locator("[data-system-prompt]").waitFor();
    const notes = app.frame.locator("[data-agent-notes]");
    assert.equal(await notes.isVisible(), false);
    const answered = app.page.waitForResponse(answer => answer.url().endsWith("/api/capsules/catalog"));
    say(); await answered;
    if (leftOut) await app.page.waitForTimeout(300); else await notes.waitFor();
    assert.equal(await notes.isVisible(), !leftOut);
    // A look that fails later keeps what Home has said.
    refuse = true;
    const asked = app.page.waitForResponse(answer => answer.url().endsWith("/api/capsules/catalog") && answer.status() === 503);
    await app.frame.locator("#agent-model-picker").click();
    await app.frame.locator('[data-model-action="refresh-models"]').first().click();
    await asked;
    await app.page.keyboard.press("Escape");
    await modelName(app, online.title);
    assert.deepEqual(await entries(), leftOut ? ["Refresh models", "Manage models"] : ["Refresh models", "Find models in Marketplace", "Manage models"]);
    assert.equal(await notes.isVisible(), !leftOut);
  }
});

test("a Home without a model says where to get one only when it has said what it has", async t => {
  let refuse = true;
  const app = await openAssistant(t, { offers: [], chosen: "", refused: path => refuse && path === "/api/capsules/catalog",
    catalog: { schema: "elastos.capsules.catalog/v1", model_catalog_state: "unconfigured", capsules: [], policy: { left_out: ["models"] } } });
  const hero = app.frame.locator(".agent-harness-empty");
  await app.composer.fill("Hello"); await app.composer.press("Enter");
  await app.frame.getByText("Could not read the models. Try again.").first().waitFor();
  assert.doesNotMatch(await hero.innerText(), /Get a model|run on this Home/);
  refuse = false;
  await lookAgain(app);
  await hero.getByText("Get a model to start. Online models work with a key of your own.").waitFor();
  // It is known now, so one failed look does not lead to a model on this Home.
  refuse = true;
  const asked = app.page.waitForResponse(answer => answer.url().endsWith("/api/capsules/catalog") && answer.status() === 503);
  await lookAgain(app); await asked;
  assert.doesNotMatch(await hero.innerText(), /run on this Home/);
});

test("Notes on this Home reach only a model on this Home, as Settings says", async t => {
  const app = await openAssistant(t, { offers: KINDS.map(kind => kind.offer) });
  await app.frame.locator('[data-sidebar-nav="configure"]').click();
  await app.frame.locator('[data-configure-section="prompt"]').click();
  const notes = app.frame.locator("[data-agent-notes]");
  await notes.fill("My sister is called Fixture Marlene.");
  for (const [index, kind] of KINDS.entries()) {
    await app.frame.locator("#agent-harness-new-chat").click();
    await chooseModel(app, kind.title);
    await app.send(`Question ${index + 1}`, `Reply ${index + 1}`);
    assert.equal(JSON.stringify(app.creates[index]).includes("Fixture Marlene"), kind.here === true, kind.title);
  }
  await app.frame.locator('[data-sidebar-nav="configure"]').click();
  assert.equal(await notes.inputValue(), "My sister is called Fixture Marlene.", "the notes stay as written");
  const page = await app.frame.locator("[data-prompt-panel]").textContent();
  assert.match(page, /Used only with models on this Home\./);
  assert.doesNotMatch(page, /never leave this Home/);
  assert.deepEqual(app.errors, []);
});
