// Chat between friends on the real page: ticks, photos, answers, deleting for
// oneself, a search in one chat, unread marks and quiet hours.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import test, { after, before } from "node:test";
import { friendChatHome } from "./lib/friend-chat-home.mjs";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";

const root = resolve(new URL("..", import.meta.url).pathname);
const NOW = Math.floor(Date.now() / 1000);
// One red pixel.
const PNG = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==", "base64");
const nora = "direct:sha256:nora";
const tomas = "direct:sha256:tomas";

let browser;
before(async () => { browser = await requireProductSmokePlaywright().chromium.launch({ ...productSmokeLaunchOptions(), headless: true }); });
after(async () => { await browser?.close(); });

const photo = (id = "a".repeat(32), size = 70) => ({ id, name: "beach.png", size, photo: true, bytes: PNG, type: "image/png" });
const received = (id, text, at, more = {}) => ({ message_id: id, state: "received", text, at, ...more });
const sent = (id, text, at, more = {}) => ({ message_id: id, state: "arrived", text, at, arrived_at: at + 1, ...more });

function twoFriends() {
  return [
    { id: nora, name: "Nora Berg", unread: ["n-3"], messages: [
      received("n-1", "Are you still coming on Saturday?", NOW - 900),
      sent("n-2", "Yes! I’m bringing the cake.", NOW - 800),
      received("n-3", "", NOW - 700, { files: [photo()] }),
      received("n-4", "A tree of our own", NOW - 690),
      { message_id: "n-5", state: "waiting", waits_for: "friends_home", text: "See you at three", at: NOW - 600 },
    ] },
    { id: tomas, name: "Tomás Vidal", unread: ["t-1", "t-2"], messages: [
      received("t-1", "Hello", NOW - 500), received("t-2", "Got the file?", NOW - 400),
    ] },
  ];
}

async function open(t, { friends = twoFriends(), chat = nora, words = "", size = { width: 1100, height: 760 }, form = "desktop", ...more } = {}) {
  const home = await friendChatHome({ friends, ...more });
  const context = await browser.newContext({ viewport: size, acceptDownloads: true, hasTouch: form === "phone" });
  const page = await context.newPage();
  t.after(async () => { await context.close(); await home.close(); });
  const faults = [];
  page.on("pageerror", (error) => faults.push(error.message));
  await page.goto(`${home.origin}/?chat=${encodeURIComponent(chat)}&form=${form}${words ? `&words=${words}` : ""}`);
  const frame = page.frames().find((other) => other.url().includes("/apps/chat-room/"));
  const row = (id) => frame.locator(`[data-direct-message-id="${id}"]`);
  await frame.locator('body[data-friend-chat="open"]').waitFor({ state: "attached" });
  await frame.locator("#message-list .friend-message").first().waitFor({ state: "attached" });
  const calls = (method, end) => home.state.calls.filter((call) => call.method === method && call.path.endsWith(end));
  return { home: home.state, page, frame, row, calls, faults };
}

const body = (call) => JSON.parse(call.bytes.toString("utf8"));
const until = async (what, check) => {
  const deadline = performance.now() + 10_000;
  for (;;) {
    const value = await check();
    if (value) return value;
    assert.ok(performance.now() < deadline, what);
    await new Promise((next) => setTimeout(next, 25));
  }
};

test("One tick is this Home, two ticks are the friend's, and each says what it means", async (t) => {
  const { home, frame, row, faults } = await open(t);
  const ticks = (id) => row(id).locator(".friend-ticks");
  assert.equal(await ticks("n-2").getAttribute("data-ticks"), "two");
  assert.equal(await ticks("n-5").getAttribute("data-ticks"), "one");
  assert.equal(await ticks("n-1").count(), 0, "a friend's message has no ticks");
  // Home says it with the tick. The old report and its button are out of sight.
  assert.equal(await row("n-5").locator("[data-direct-action]").isVisible(), false);
  assert.ok(!(await row("n-5").innerText()).includes("Unconfirmed"));
  await ticks("n-5").click();
  const words = await frame.locator("#friend-dialog").innerText();
  assert.match(words, /Not there yet\s+Your Home keeps it and delivers it as soon as it reaches Nora Berg’s Home\./);
  await frame.getByRole("button", { name: "OK" }).click();
  // The second tick comes with the proof and not before.
  const message = home.friends[0].messages[4];
  Object.assign(message, { state: "arrived", arrived_at: NOW });
  delete message.waits_for;
  await until("the second tick", async () => (await ticks("n-5").getAttribute("data-ticks")) === "two");
  assert.match(await ticks("n-5").getAttribute("title"), /^Arrived today at .+ Nora Berg’s Home has confirmed it\.$/);
  const arrival = new Date(NOW * 1000);
  const clock = [arrival.getHours(), arrival.getMinutes()].map((n) => String(n).padStart(2, "0")).join(":");
  assert.equal(await row("n-5").locator(".friend-foot time").innerText(), clock);
  assert.deepEqual(faults, []);
});

test("A photo that waits promises no more than Home knows, and one that came late says both times", async (t) => {
  const friends = twoFriends();
  const days = 3 * 86_400;
  friends[0].messages[4].files = [photo("b".repeat(32))];
  friends[0].messages.unshift(received("n-0", "Look at this", NOW - days, { written_at: NOW - days, arrived_at: NOW }));
  const { home, page, row } = await open(t, { friends });
  const title = () => row("n-5").locator(".friend-ticks").getAttribute("title");
  assert.equal(await title(), "Your Home keeps it and delivers it as soon as Nora Berg’s Home can take it. You need not do anything.");
  assert.match(await row("n-0").locator(".friend-foot").innerText(), /^Written \S.* at \S+.*, arrived today at \S+/);
  assert.equal(await row("n-0").locator(".friend-foot time").count(), 0);
  home.friends[0].messages.at(-1).waits_for = "newer_home";
  // Chat looks again when it comes back into sight.
  await page.evaluate(() => {
    for (const visible of [false, true]) { window.layout.visible = visible; window.tellLayout(); }
  });
  await until("Home's reason", async () => (await title()).startsWith("Nora Berg’s Home needs its next update"));
});

test("A message that Home gave up on keeps Chat's own words and its button", async (t) => {
  const friends = twoFriends();
  Object.assign(friends[0].messages[4], { state: "ended" });
  delete friends[0].messages[4].waits_for;
  const { row } = await open(t, { friends });
  assert.equal(await row("n-5").locator(".friend-ticks").count(), 0);
  assert.equal(await row("n-5").getByRole("button", { name: "Send again" }).isVisible(), true);
});

test("A photo stands in the chat, opens large and can be saved", async (t) => {
  const { page, frame, row, calls } = await open(t);
  const picture = row("n-3").locator(".friend-photo img");
  await picture.waitFor();
  assert.equal(await picture.evaluate((image) => image.naturalWidth), 1);
  assert.equal(await picture.getAttribute("alt"), "Photo from Nora Berg");
  assert.equal(await row("n-3").locator(".message-body").isVisible(), false, "no word stands in for the photo");
  await row("n-3").locator(".friend-photo").click();
  const viewer = frame.locator("#friend-viewer[open]");
  await viewer.waitFor();
  const saving = page.waitForEvent("download");
  await viewer.getByRole("button", { name: "Save" }).click();
  const file = await saving;
  assert.equal(file.suggestedFilename(), "beach.png");
  await viewer.getByRole("button", { name: "Close" }).click();
  assert.equal(calls("GET", `/files/${"a".repeat(32)}`).length, 1, "one read serves all three");
});

test("A photo that this browser cannot show stays a file to save", async (t) => {
  const friends = twoFriends();
  friends[0].messages[2].files[0].bytes = Buffer.from("no picture");
  const { row } = await open(t, { friends });
  await row("n-3").locator(".friend-file").waitFor();
  assert.match(await row("n-3").locator(".friend-file").innerText(), /beach\.png\s+70 B · Save/);
});

test("Photos and files go with the next message, each once", async (t) => {
  const { home, frame, calls } = await open(t);
  await frame.locator("#friend-files").setInputFiles([
    { name: "picnic.png", mimeType: "image/png", buffer: PNG },
    { name: "list.txt", mimeType: "text/plain", buffer: Buffer.from("bread, butter") },
  ]);
  const chips = frame.locator(".friend-chip");
  await until("both files are kept", async () => home.kept.size === 2);
  assert.deepEqual(await chips.locator("bdi").allInnerTexts(), ["picnic.png", "list.txt"]);
  assert.equal(calls("POST", "/send").length, 0, "nothing goes before Send");
  await chips.nth(1).getByRole("button", { name: "Take list.txt out" }).click();
  await frame.locator("#message-input").fill("Found us a spot");
  await frame.locator("#send-button").click();
  const send = await until("the message goes", () => calls("POST", "/send")[0]);
  const first = [...home.kept.values()].find((file) => file.name === "picnic.png").id;
  const { request_id: requestId, ...rest } = body(send);
  assert.match(requestId, /^chat-message:[0-9a-f]{32}$/);
  assert.deepEqual(rest, { text: "Found us a spot", files: [first] });
  assert.equal(calls("POST", "/messages/send").length, 0, "Chat's own way sends nothing beside it");
  await until("Chat shows what Home stored", async () =>
    (await frame.locator('[data-direct-message-id^="sent:"] .friend-photo img').count()) === 1);
  assert.equal(await frame.locator(".friend-new").count(), 0);
  assert.equal(await frame.locator("#message-input").inputValue(), "");
  assert.equal(await frame.locator("#friend-tray").isVisible(), false);
});

test("A send that fails keeps the photo and the words, and is the same send again", async (t) => {
  const { home, frame, calls } = await open(t);
  home.refuse.send = { status: 500 };
  await frame.locator("#friend-files").setInputFiles([{ name: "picnic.png", mimeType: "image/png", buffer: PNG }]);
  await frame.locator("#message-input").fill("Look");
  await frame.locator("#send-button").click();
  await frame.getByText("Your message could not be sent. Try again.").waitFor();
  assert.equal(await frame.locator("#message-input").inputValue(), "Look");
  assert.equal(await frame.locator(".friend-chip").count(), 1);
  delete home.refuse.send;
  await frame.locator("#send-button").click();
  const [first, second] = await until("the second try", () => {
    const tries = calls("POST", "/send");
    return tries.length === 2 && tries;
  });
  assert.deepEqual(body(first), body(second));
});

test("A file that is too large or empty is refused by name, before it is read", async (t) => {
  const { frame, calls } = await open(t);
  await frame.locator("#friend-files").setInputFiles([{ name: "empty.txt", mimeType: "text/plain", buffer: Buffer.alloc(0) }]);
  await frame.getByText("“empty.txt” is empty.").waitFor();
  await frame.evaluate(() => {
    const file = new File(["x"], "film.mp4");
    Object.defineProperty(file, "size", { value: 100_000_001 });
    const paste = new Event("paste", { bubbles: true, cancelable: true });
    Object.defineProperty(paste, "clipboardData", { value: { files: [file] } });
    document.getElementById("message-input").dispatchEvent(paste);
  });
  await frame.getByText("“film.mp4” is over 100 MB.").waitFor();
  assert.equal(calls("POST", "/files").length, 0);
});

test("A file from Home's own files goes through Home's window", async (t) => {
  const { page, frame, calls } = await open(t);
  await frame.locator("#friend-attach").click();
  await frame.getByRole("menuitem", { name: "From your files on Home" }).click();
  const wish = await until("Chat asks Home", () =>
    page.evaluate(() => window.asked.find((data) => data.type === "home:open-target")));
  assert.deepEqual(wish.query, { mode: "attach", returnTarget: "chat-room" });
  await page.evaluate(() => window.giveFile({ objectUri: "localhost://Users/me/Documents/lease.pdf", revision: "rev:1", fileName: "lease.pdf", sizeBytes: 48000 }));
  // The chip stands there at once; its size comes when Home has the file.
  await frame.locator(".friend-chip", { hasText: "lease.pdf" }).getByText("48.0 KB", { exact: true }).waitFor();
  const [call] = calls("POST", "/files/from-library");
  assert.deepEqual(body(call), { uri: "localhost://Users/me/Documents/lease.pdf", if_revision: "rev:1" });
  const reply = await until("Home hears that Chat took it", () =>
    page.evaluate(() => window.asked.find((data) => data.type === "home:picker-accepted")));
  assert.equal(reply.accepted, true);
});

test("An answer shows what it answers, and a press leads there", async (t) => {
  const { frame, row, calls } = await open(t);
  await row("n-1").hover();
  await row("n-1").locator(".friend-more").click();
  await frame.getByRole("menuitem", { name: "Answer" }).click();
  assert.match(await frame.locator("#friend-tray").innerText(), /Answer to Nora Berg\s+Are you still coming on Saturday\?/);
  await frame.locator("#message-input").fill("At three");
  await frame.locator("#message-input").press("Enter");
  const send = await until("the answer goes", () => calls("POST", "/send")[0]);
  assert.equal(body(send).reply_to, "n-1");
  const quote = frame.locator('[data-direct-message-id^="sent:"] .friend-quote');
  await quote.waitFor();
  assert.match(await quote.innerText(), /Nora Berg\s+Are you still coming on Saturday\?/);
  await quote.click();
  await frame.locator('[data-direct-message-id="n-1"].friend-found').waitFor();
});

test("Deleting asks once, says who keeps what, and takes the message away", async (t) => {
  const { home, frame, row, calls } = await open(t);
  const ask = async (id) => {
    await row(id).hover();
    await row(id).locator(".friend-more").click();
    await frame.getByRole("menuitem", { name: "Delete for me" }).click();
    return frame.locator("#friend-dialog").innerText();
  };
  assert.match(await ask("n-5"), /It has not arrived yet\. Your Home stops delivering it\./);
  await frame.getByRole("button", { name: "Cancel" }).click();
  assert.equal(calls("POST", "/mark").filter((call) => body(call).do === "delete").length, 0);
  assert.match(await ask("n-1"), /It goes from your Home, with its photos and files\. Nora Berg keeps it\./);
  await frame.getByRole("button", { name: "Delete", exact: true }).click();
  await until("the row is gone", async () => (await row("n-1").count()) === 0);
  assert.equal(home.friends[0].messages.length, 4);
  await frame.getByText("Deleted on your Home.").waitFor();
});

test("The list counts what is unread, and a line shows where it begins", async (t) => {
  const { home, frame, row, calls } = await open(t);
  // Chat draws the line anew with each answer of Home, so both are looked for at once.
  await frame.locator('.friend-unread-line + [data-direct-message-id="n-3"]').waitFor();
  assert.equal(await frame.locator(".friend-unread-line").count(), 1);
  await until("the open chat is read", () => calls("POST", "/mark").some((call) => body(call).do === "read"));
  const count = (id) => frame.locator(`[data-conversation-choice="${id}"] .friend-count`);
  assert.equal(await count(tomas).innerText(), "2");
  await until("no count on the open chat", async () => (await count(nora).count()) === 0);
  await row("n-4").hover();
  await row("n-4").locator(".friend-more").click();
  await frame.getByRole("menuitem", { name: "Mark unread from here" }).click();
  await until("it counts again", async () => (await count(nora).count()) === 1);
  // Reading on does not clear it. Opening the chat again does.
  await frame.locator(`[data-conversation-choice="${tomas}"]`).click();
  await until("the other chat", async () => (await row("t-1").count()) === 1);
  assert.deepEqual(home.friends[0].unread, ["n-4"]);
  await frame.locator(`[data-conversation-choice="${nora}"]`).click();
  await until("read again", () => home.friends[0].unread.length === 0);
});

test("A chat that nobody looks at stays unread", async (t) => {
  const { home, page, calls } = await open(t);
  await until("read once", () => home.friends[0].unread.length === 0);
  await page.evaluate(() => { window.layout.visible = false; window.tellLayout(); });
  const reads = calls("POST", "/mark").length;
  home.friends[0].messages.push(received("n-6", "Still there?", NOW));
  home.friends[0].unread = ["n-6"];
  const looks = calls("GET", "/details").length;
  await until("Chat looked", () => calls("GET", "/details").length > looks);
  assert.equal(calls("POST", "/mark").length, reads);
  await page.evaluate(() => { window.layout.visible = true; window.tellLayout(); });
  await until("read when shown", () => home.friends[0].unread.length === 0);
});

test("A search stays in this chat, and shows a message from far back with its neighbours", async (t) => {
  const friends = twoFriends();
  friends[0].messages = [
    ...Array.from({ length: 220 }, (_, index) => received(`old-${index}`, index === 4 ? "The LAKE house" : `line ${index}`, NOW - 90_000 + index)),
    ...friends[0].messages.slice(3),
  ];
  friends[0].unread = [];
  const { frame, row, calls } = await open(t, { friends });
  await frame.getByRole("button", { name: "Search in this chat" }).click();
  await frame.locator("#friend-search-field").fill("lake");
  const hit = frame.locator(".friend-hit");
  await hit.waitFor();
  assert.equal(await hit.locator("mark").innerText(), "LAKE");
  assert.equal(await frame.locator("#friend-search-count").innerText(), "1 message");
  assert.ok(calls("GET", "/search").every((call) => decodeURIComponent(call.path).includes(nora)));
  await hit.click();
  const found = frame.locator("#friend-search-list .friend-found");
  await found.waitFor();
  assert.match(await found.innerText(), /The LAKE house/);
  await frame.getByRole("button", { name: "Back to what was found" }).click();
  await frame.locator("#friend-search-field").fill("a tree");
  await until("the newer one", async () => (await frame.locator("#friend-search-list mark").allInnerTexts()).join() === "A tree");
  await hit.click();
  assert.equal(await frame.locator("#friend-search").isVisible(), false);
  await row("n-4").and(frame.locator(".friend-found")).waitFor();
  await frame.getByRole("button", { name: "Search in this chat" }).click();
  await frame.locator("#friend-search-field").fill("nothing like this");
  await frame.getByText("Nothing in this chat").waitFor();
  await frame.locator("#friend-search-field").press("Escape");
  assert.equal(await frame.locator("#friend-search").isVisible(), false);
});

test("Chat opened with words searches the chat it opens, once", async (t) => {
  const { frame, calls } = await open(t, { words: "tree" });
  await frame.locator(".friend-hit mark", { hasText: "tree" }).waitFor();
  assert.equal(calls("GET", "/search").length, 1);
  await frame.locator(`[data-conversation-choice="${tomas}"]`).click();
  await frame.locator('[data-direct-message-id="t-1"]').waitFor();
  assert.equal(await frame.locator("#friend-search").isVisible(), false);
});

test("Quiet hours are set, shown and turned off", async (t) => {
  const { home, frame } = await open(t);
  const button = frame.locator("#friend-quiet-toggle");
  assert.equal(await button.getAttribute("aria-label"), "Quiet hours, off");
  await button.click();
  const time = (name) => frame.getByLabel(name, { exact: true });
  await time("From").fill("22:30");
  await time("Until").fill("22:30");
  await frame.getByRole("button", { name: "Turn on" }).click();
  await frame.getByText("Choose two different times.").waitFor();
  await time("Until").fill("06:45");
  await frame.getByRole("button", { name: "Turn on" }).click();
  await until("kept", () => home.quietHours);
  assert.deepEqual(home.quietHours, { from: 1350, to: 405 });
  await until("shown", async () => (await button.getAttribute("aria-label")) === "Quiet hours, 22:30 to 06:45");
  await button.click();
  await frame.getByRole("button", { name: "Turn off" }).click();
  await until("off", () => home.quietHours === null);
});

test("On a phone everything fits and can be pressed", async (t) => {
  const { frame, row } = await open(t, { size: { width: 390, height: 844 }, form: "phone" });
  await row("n-3").locator(".friend-photo img").waitFor();
  const outside = await frame.evaluate(() =>
    [...document.querySelectorAll(".friend-message, .friend-more, .friend-photo, .conversation-head button, .composer > *")]
      .filter((node) => node.checkVisibility())
      .filter((node) => { const box = node.getBoundingClientRect(); return box.left < 0 || box.right > innerWidth; })
      .map((node) => `${node.className} ${node.id}`));
  assert.deepEqual(outside, []);
  assert.equal(await frame.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
  await row("n-4").locator(".friend-more").tap();
  const menu = await frame.locator("#friend-menu").boundingBox();
  assert.ok(menu.x >= 0 && menu.x + menu.width <= 390, JSON.stringify(menu));
});

test("Back to the list and in again, the chat has all that it had", async (t) => {
  const { home, frame, row, calls } = await open(t, { size: { width: 390, height: 760 }, form: "phone" });
  await frame.locator("#friend-files").setInputFiles([{ name: "picnic.png", mimeType: "image/png", buffer: PNG }]);
  await until("the photo is chosen", async () => (await frame.locator(".friend-chip").count()) === 1);
  await until("read once", () => home.friends[0].unread.length === 0);
  await frame.locator("#conversation-back").click();
  const reads = calls("POST", "/mark").length;
  // Something comes while the person looks at the list, so Chat draws it anew.
  const drawn = await frame.locator(`[data-conversation-choice="${tomas}"]`).elementHandle();
  home.friends[0].messages.push(received("n-6", "Still there?", NOW));
  home.friends[0].unread = ["n-6"];
  home.friends[1].messages.push(received("t-3", "And now?", NOW));
  home.friends[1].unread.push("t-3");
  await until("the list is drawn anew", () => drawn.evaluate((node) => !node.isConnected));
  await until("Chat has it", async () => (await row("n-6").count()) === 1);
  assert.equal(calls("POST", "/mark").length, reads, "nobody has read it on the list");
  await frame.locator(`[data-conversation-choice="${nora}"]`).click();
  await until("read now", () => home.friends[0].unread.length === 0);
  assert.equal(await frame.locator("body").getAttribute("data-friend-chat"), "open");
  assert.equal(await frame.locator(".friend-chip").count(), 1, "the chosen photo is still there");
  assert.ok(await row("n-2").locator(".friend-ticks").isVisible(), "the ticks are there");
  assert.equal(await frame.locator(`[data-conversation-choice="${nora}"]`).getAttribute("aria-current"), "true");
});

test("Someone who is no contact any more can be read, and nothing can be added", async (t) => {
  const friends = twoFriends();
  friends[0].removed = true;
  const home = await friendChatHome({ friends });
  const page = await browser.newPage();
  t.after(async () => { await page.close(); await home.close(); });
  await page.goto(`${home.origin}/?chat=${encodeURIComponent(nora)}`);
  const frame = page.frames().find((other) => other.url().includes("/apps/chat-room/"));
  await frame.locator('body[data-friend-chat="read"] .friend-message').first().waitFor();
  assert.equal(await frame.locator("#friend-attach").isVisible(), false);
  assert.equal(await frame.locator("#friend-search-toggle").isVisible(), true);
});

test("The words of a chat say nothing technical", () => {
  const source = ["friend-chat.js", "index.html"]
    .map((name) => readFileSync(resolve(root, "scripts/fixtures/former-pages/chat-room/browser", name), "utf8")).join("\n");
  const said = [...source.matchAll(/"([^"\n]*[a-z] [^"\n]*)"|`([^`]*)`/g)].map((found) => found[1] || found[2]);
  assert.ok(said.length > 60);
  for (const words of said) assert.doesNotMatch(words, /\b(DID|[Ii]nternet|[Nn]etworks?|[Cc]arrier|[Ss]ervers?|[Ss]ync|[Rr]eceipt)\b/, words);
});
