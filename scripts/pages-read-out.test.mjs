// What happened is read out by a screen reader: every line below stands in an
// area that the web browser announces when its text changes.
import assert from "node:assert/strict";
import test, { after, before } from "node:test";
import { json, openAppPages, openLibraryPage } from "./lib/app-page-fixture.mjs";

let pages;
before(async () => { pages = await openAppPages(); });
after(() => pages?.close());

// A screen reader announces an area that was on the page before its text came.
const waitingArea = (page, selector) => page.locator(selector).evaluate((line) => {
  const area = line.closest('[role="status"]');
  return Boolean(area) && getComputedStyle(area).display !== "none" && !area.closest("[hidden]");
});

test("Library reads out why something did not work", async () => {
  const { context, page, item } = await openLibraryPage(pages);
  assert.equal(await waitingArea(page, "#status-text"), true);
  await page.route("**/api/provider/object/trash", (route) => json(route, { status: "error", message: "Trash is full." }, 500));
  await item("Alpha.txt").click();
  await page.keyboard.press("Delete");
  await page.getByRole("status").filter({ hasText: /\S/ }).filter({ hasText: /Trash is full|could not|failed/i }).waitFor({ timeout: 5000 });
  await context.close();
});

test("System reads out whether the Recovery Kit was saved", async () => {
  const page = await pages.browser.newPage();
  await page.route("**/system.js*", (route) => route.fulfill({ status: 200, contentType: "text/javascript", body: "" }));
  await page.goto(`${pages.origin}/apps/system/`);
  const note = page.locator('[data-field="recovery-note"]');
  await page.locator('[data-settings="security"]').last().evaluate((section) => section.classList.add("active"));
  assert.equal(await note.isVisible(), false);
  assert.equal(await waitingArea(page, '[data-field="recovery-note"]'), true);
  await page.close();
});

const community = (seq, body, extra = {}) => ({
  seq, conversation_id: "community", message_id: `sha256:message-${seq}`, sender: "Anna", sender_profile_verified: true,
  from_current_session: false, kind: "text", body, created_at: 1_780_000_000 + seq, ...extra,
});

const direct = (id, text) => ({ message_id: `message:${id}`, direction: "incoming", text, created_at: 1_780_000_000 + id, delivery_state: "received" });

// Chat with Community, which holds `objects`, and the direct conversations of `people`: name to messages.
// A function is asked at every request, and a number is the status of a request that failed.
async function openChat(objects, people = { Ben: [direct(1, "Ben wrote this before"), direct(2, "and this too")] }, query = "") {
  const transport = { configured: true, available: true, community_joined: true, connected_peer_count: 1, topic: "t", status: "" };
  const poll = (since = 0) => ({
    room_slug: "chat-room", display_name: "Me", expires_at: 4_000_000_000, latest_seq: objects.at(-1)?.seq ?? 0, transport,
    participants: [{ display_name: "Me", device_label: "", last_seen_at: 1, member_did: "did:key:z6me", role: null, local_session_count: 1, is_current_session: true }],
    objects: objects.filter(({ seq }) => seq > since),
  });
  const conversations = Object.keys(people).map((name) => ({ conversation_id: `direct:${name.toLowerCase()}`, display_name: name, removed: false, unread: false }));
  const page = await pages.browser.newPage();
  await page.route("**/api/apps/chat-room/**", async (route) => {
    const path = decodeURIComponent(new URL(route.request().url()).pathname).slice("/api/apps/chat-room/".length);
    if (path === "summary") return json(route, { room_slug: "chat-room", pending_count: 0, active_session_count: 0, browser_access_allowed: false, browser_access_block_reason: "", transport });
    if (path === "session/start") return json(route, { status: "connected", display_name: "Me", expires_at: 4_000_000_000, poll: poll() });
    if (path === "poll") return json(route, poll(route.request().postDataJSON().since));
    if (path === "direct/conversations") return json(route, { conversations });
    const chosen = conversations.find(({ conversation_id }) => path === `direct/conversations/${conversation_id}/messages`);
    if (chosen) {
      const held = people[chosen.display_name];
      const messages = await (typeof held === "function" ? held() : held);
      return typeof messages === "number" ? json(route, {}, messages) : json(route, { conversation_id: chosen.conversation_id, messages });
    }
    return json(route, {}, 404);
  });
  await page.addInitScript(() => {
    window.said = [];
    document.addEventListener("DOMContentLoaded", () => {
      const line = document.querySelector("#newest-message");
      if (line) new MutationObserver(() => window.said.push(line.textContent)).observe(line, { childList: true });
    });
  });
  await page.goto(`${pages.origin}/apps/chat-room/?home_origin=${encodeURIComponent(pages.origin)}${query}#home_token=fixture`);
  // Chat starts with its list. Without another wish the person opens Community in it.
  if (!query) await page.locator('[data-conversation-choice="shared"]').click();
  return {
    page,
    said: () => page.evaluate(() => window.said),
    shown: (text) => page.locator("#message-list").filter({ hasText: text }).waitFor(),
    async updates(count, answer = "/poll") {
      for (let seen = 0; seen < count; seen += 1) await page.waitForResponse((response) => new URL(response.url()).pathname.endsWith(answer));
    },
  };
}

test("until its program runs, Chat calls a private chat that is opening by no other name", async () => {
  const page = await pages.browser.newPage(), started = Promise.withResolvers();
  // A slow computer: the page stands there, and its program is still on the way.
  await page.route("**/chat_room_ui_bg.wasm*", async (route) => { await started.promise; await route.abort(); });
  await page.goto(`${pages.origin}/apps/chat-room/?home_origin=${encodeURIComponent(pages.origin)}&conversation_id=direct:ben#home_token=fixture`,
    { waitUntil: "commit" });
  const head = page.locator(".active-conversation-copy");
  await head.waitFor();
  assert.deepEqual((await head.innerText()).split("\n").filter(Boolean), ["Chat", "Opening"]);
  started.resolve();
  await page.close();
});

test("while Chat opens a private chat, nothing on its screen says that Community is open", async () => {
  const page = await pages.browser.newPage(), list = Promise.withResolvers();
  let answer = [200, { conversations: [{ conversation_id: "direct:ben", display_name: "Ben", removed: false, unread: false }] }];
  await page.route("**/api/apps/chat-room/**", async (route) => {
    const { pathname } = new URL(route.request().url());
    if (pathname.endsWith("/messages")) return json(route, { conversation_id: "direct:ben", messages: [direct(1, "Ben wrote this")] });
    if (!pathname.endsWith("/direct/conversations")) return json(route, {}, 503);
    await list.promise;
    return json(route, answer[1], answer[0]);
  });
  const open = () => page.goto(`${pages.origin}/apps/chat-room/?home_origin=${encodeURIComponent(pages.origin)}&conversation_id=direct:ben#home_token=fixture`);
  const head = async () => (await page.locator(".active-conversation").innerText()).split("\n").filter(Boolean);
  const community = page.locator('[data-conversation-choice="shared"]');
  await open();
  // The program has drawn its list, and the names of the chats are still on the way.
  await community.waitFor({ state: "attached" });
  assert.deepEqual(await head(), ["Chat", "Opening"]);
  assert.equal(await community.getAttribute("aria-current"), "false");
  list.resolve();
  await page.locator("#message-list").filter({ hasText: "Ben wrote this" }).waitFor();
  assert.deepEqual(await head(), ["B", "Ben"]);
  // A look that failed says so, and does not call the chat Community either.
  answer = [503, {}];
  await page.reload();
  await page.locator("#reconnect-button").waitFor();
  assert.deepEqual(await head(), ["Chat"]);
  assert.equal(await community.getAttribute("aria-current"), "false");
  await page.close();
});

test("Chat reads out a new message once, and neither the old ones nor the person's own", async () => {
  const objects = [community(1, "an old message"), community(2, "a second old message")];
  const { page, said, shown, updates } = await openChat(objects);
  await shown("a second old message");
  assert.equal(await page.locator("#error-text").getAttribute("role"), "alert", "errors are read out too");
  assert.equal(await waitingArea(page, "#newest-message"), true);

  objects.push(community(3, "a new message"));
  await shown("a new message");
  await updates(3);
  objects.push(community(4, "my own answer", { from_current_session: true, sender: "Me" }));
  await shown("my own answer");
  objects.push(community(5, "", { kind: "attachment", body: null, attachment: { attachment_id: "a", file_name: "photo.png", mime_type: "image/png", size_bytes: 9, is_image: true, is_audio: false, is_video: false } }));
  await shown("photo.png");
  assert.deepEqual(await said(), ["Anna: a new message", "Anna: photo.png"]);

  await page.locator('[data-conversation-choice="direct:ben"]').click();
  await shown("and this too");
  await updates(2, "/messages");
  assert.equal((await said()).length, 2, "opening another conversation reads nothing out");
  await page.close();
});

test("Chat reads out the first message of an empty conversation", async () => {
  const objects = [];
  const { page, said, shown, updates } = await openChat(objects);
  await shown("No messages yet.");
  await updates(2);
  assert.deepEqual(await said(), []);
  objects.push(community(1, "hello"));
  await shown("hello");
  assert.deepEqual(await said(), ["Anna: hello"]);
  await page.close();
});

test("Chat reads out the newest of two messages that reach an empty conversation together", async () => {
  const objects = [], ben = [];
  const { page, said, shown, updates } = await openChat(objects, { Ben: ben });
  await shown("No messages yet.");
  await updates(2);
  objects.push(community(1, "hello"), community(2, "there"));
  await shown("there");
  assert.deepEqual(await said(), ["Anna: there"]);

  await page.locator('[data-conversation-choice="direct:ben"]').click();
  await shown("No messages yet.");
  await updates(2, "/messages");
  ben.push(direct(1, "good morning"), direct(2, "are you there?"));
  await shown("are you there?");
  assert.deepEqual(await said(), ["Anna: there", "Ben: are you there?"]);
  await page.close();
});

test("Chat reads nothing out of what a conversation held, however often it is opened", async () => {
  let answer;
  const ben = [direct(1, "Ben wrote this before")];
  const { page, said, shown } = await openChat([], { Ben: ben, Cleo: new Promise((resolve) => { answer = resolve; }) });
  const choose = (id) => page.locator(`[data-conversation-choice="${id}"]`).click();
  await choose("direct:ben");
  await shown("Ben wrote this before");
  assert.deepEqual(await said(), [], "one old message");
  await choose("direct:cleo");
  await page.locator("#conversation-title").filter({ hasText: "Cleo" }).waitFor();
  assert.equal(await page.locator("#message-list").innerText(), "", "Chat does not say that Cleo wrote nothing before it knows");
  await choose("direct:ben");
  await shown("Ben wrote this before");
  assert.deepEqual(await said(), [], "and again, after a conversation that had not come yet");
  answer([]);
  ben.push(direct(2, "a new message"));
  await shown("a new message");
  assert.deepEqual(await said(), ["Ben: a new message"]);
  await page.close();
});

test("Chat reads out what reaches an empty conversation that did not load at first", async () => {
  let ben = 500;
  const { page, said, shown, updates } = await openChat([], { Ben: () => ben });
  await shown("No messages yet.");
  await page.locator('[data-conversation-choice="direct:ben"]').click();
  await page.locator("#error-text").filter({ hasText: "Direct messages are temporarily unavailable." }).waitFor();
  ben = [];
  await updates(2, "/messages");
  await shown("No messages yet.");
  ben = [direct(1, "good morning"), direct(2, "are you there?")];
  await shown("are you there?");
  assert.deepEqual(await said(), ["Ben: are you there?"]);
  await page.close();
});

test("Chat reads nothing out of what a conversation held when it comes only after a new sign-in", async () => {
  const failures = [401, 500];
  const { page, said, shown } = await openChat([], { Ben: () => failures.shift() ?? [direct(1, "Ben wrote this before")] });
  await page.evaluate(() => { globalThis.elastosChatReconnect = async () => "renewed"; });
  await shown("No messages yet.");
  await page.locator('[data-conversation-choice="direct:ben"]').click();
  await shown("Ben wrote this before");
  assert.deepEqual(failures, []);
  assert.deepEqual(await said(), []);
  await page.close();
});

test("Chat reads nothing out when Community is opened after a direct conversation", async () => {
  const { page, said, shown } = await openChat([community(1, "an old message"), community(2, "a second old message")], undefined, "&conversation_id=direct%3Aben");
  await shown("and this too");
  await page.locator('[data-conversation-choice="shared"]').click();
  await shown("a second old message");
  assert.deepEqual(await said(), []);
  await page.close();
});
