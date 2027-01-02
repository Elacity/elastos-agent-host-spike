#!/usr/bin/env node
// The owner of an installed Home uses the sealed Chat with one contact, in a real browser and with real clicks: at a
// desk, in German and on a phone. The contact, Bob, has written before. Path 20 of scripts/v3-acceptance runs this.
import assert from "node:assert/strict";
import { inInstalledHome, wait } from "./lib/installed-home-browser.mjs";
import { tabOfHome } from "./lib/tab-of-home.mjs";
import { CONTENT, contentOf, narrow, openScreen, readyDesktop, screensOf } from "./lib/home-place.mjs";

// Whether this Home can tell which files it has. Without a file store it has none; one that stays silent says nothing.
const STORES = { "no store": ["This file isn't on your Home.", "OK"],
  "silent store": ["Home could not check this file. Try again.", "Cancel"] };
const [ABOUT_THE_FILE, WAY_OUT] = STORES[process.argv[3]] ?? [];
assert(ABOUT_THE_FILE, `usage: ${process.argv[1]} <Home address> <${Object.keys(STORES).join("|")}>`);

// Words that no earlier message has.
const RUN = `n${Date.now() % 1_000_000}`;
const SENT = `sent from the page ${RUN}`, ANOTHER = `and another one ${RUN}x`, SECOND = `in the second ${RUN}y`;
// What Bob wrote, and not an answer that shows his words again.
const BOAT = /^\s*Bob[\s\S]*what a boat/;
const NAMES = `ask this person ${RUN}w`, BOTH = `both of them ${RUN}v`;
const SOMEBODY = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
const PHONE = { width: 390, height: 844 };
const PICTURE = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg==", "base64");

// A tenth of a second of silence.
const TONE = Buffer.alloc(44 + 800);
TONE.write("RIFF", 0); TONE.writeUInt32LE(36 + 800, 4); TONE.write("WAVEfmt ", 8); TONE.writeUInt32LE(16, 16);
TONE.writeUInt16LE(1, 20); TONE.writeUInt16LE(1, 22); TONE.writeUInt32LE(8000, 24); TONE.writeUInt32LE(8000, 28);
TONE.writeUInt16LE(1, 32); TONE.writeUInt16LE(8, 34); TONE.write("data", 36); TONE.writeUInt32LE(800, 40);
TONE.fill(128, 44);

const screens = (shell) => screensOf(shell, "chat-room");
const option = (chat, list, name) => chat.getByRole("listbox", { name: list }).getByRole("option", { name });
const field = (chat, name = "Message") => chat.getByRole("textbox", { name, exact: true });
const button = (chat, name) => chat.getByRole("button", { name, exact: true }).filter({ visible: true }).first();
const message = (chat, text) => chat.getByRole("article").filter({ hasText: text }).filter({ visible: true }).last();
const sees = (chat, text) => chat.getByText(text).filter({ visible: true }).first().waitFor(wait);
const leaves = (chat, text) => chat.getByText(text).filter({ visible: true }).first().waitFor({ state: "hidden", ...wait });

async function until(what, check) {
  let last;
  for (const end = Date.now() + wait.timeout; Date.now() < end;) {
    try { if (await check()) return; } catch (error) { last = error; }
    await new Promise((resolve) => setTimeout(resolve, 200));
  }
  throw new Error(`${what} never came${last ? `: ${last.message}` : ""}`);
}

/** People stands in a window of the desktop, as Chat does, and each has its own Close. */
const peopleOf = (shell) => shell.locator('section.window[data-target="people"]:not(.hidden)');
const putPeopleAway = (shell) => until("the window of People gone", async () => {
  // A new window takes no press on its buttons in its first moment.
  if (await peopleOf(shell).count()) await peopleOf(shell).last().locator('[data-action="close"]').click({ timeout: 2000 });
  return await peopleOf(shell).count() === 0;
});

/** Chat's newest window, once it draws. */
async function open(shell, byIcon = true) {
  return openScreen(shell, "chat-room", { press: byIcon, wait });
}

/** Scrolls until this message is there. Home draws only what is near the window. */
async function reach(chat, about) {
  const list = chat.getByRole("log", { name: "Messages" }).or(chat.getByRole("log", { name: "Nachrichten" })).first();
  const wheel = chat.page().mouse;
  for (const step of [0, 0, 0, ...Array(30).fill(-250), ...Array(60).fill(250)]) {
    if (step) {
      const at = await list.boundingBox();
      await wheel.move(at.x + 12, at.y + at.height / 2);
      await wheel.wheel(0, step);
      await chat.page().waitForTimeout(80);
    }
    const box = await message(chat, about).boundingBox({ timeout: 150 }).catch(() => null);
    const view = await list.boundingBox();
    if (!box || box.y + 30 < view.y || box.y + 40 > view.y + view.height) continue;
    // A picture that comes just now moves what stands beside it.
    await chat.page().waitForTimeout(500);
    const later = await message(chat, about).boundingBox({ timeout: 150 }).catch(() => null);
    if (later?.y === box.y) return message(chat, about);
  }
  throw new Error(`nobody can reach the message “${about}”`);
}

async function choose(chat, about, item) {
  await (await reach(chat, about)).click({ button: "right", position: { x: 30, y: 12 } });
  await chat.getByRole("menuitem", { name: item, exact: true }).click(wait);
}

/** Attaches files that lie on the device, as Home asks for them. */
async function fromTheDevice(chat, name, files) {
  await button(chat, name).click(wait);
  const device = chat.getByRole("button", { name: /device|computer/i }).filter({ visible: true }).first();
  const [chooser] = await Promise.all([chat.page().waitForEvent("filechooser", wait), device.click(wait)]);
  await chooser.setFiles(files);
}

/** The window of another app that Chat opened, and closes it again once `check` has seen it. */
async function opens(shell, target, check) {
  const other = shell.locator(`section.window[data-target="${target}"]`).last();
  await other.locator(CONTENT).waitFor({ state: "visible", ...wait });
  await check(await contentOf(other.locator(CONTENT), wait));
  await until(`the closed window of ${target}`, async () => {
    // Home takes no press on this button in the first moment of a window.
    if (!await other.isVisible()) return true;
    await other.getByRole("button", { name: "Close", exact: true }).first().click({ timeout: 2000 });
    await other.waitFor({ state: "hidden", timeout: 2000 });
    return true;
  });
}

/** The menu of the conversation. */
async function more(chat, item, name = "More") {
  await button(chat, name).click(wait);
  await chat.getByRole("menuitem", { name: item }).click(wait);
}

async function atADesk({ page, shell, step, shot }) {
  step("the list says who wrote what, and nothing is open yet");
  let chat = await open(shell);
  await sees(chat, "Choose a chat from the list.");
  await option(chat, "Conversations", /Bob/).waitFor(wait);
  await option(chat, "Conversations", /You: /).first().waitFor(wait);
  await shot("1-list");

  step("a conversation, its words and its photo");
  await option(chat, "Conversations", /Bob/).click();
  await field(chat).waitFor(wait);
  const photo = await reach(chat, "a photo for later");
  await photo.locator("img").waitFor(wait);
  assert.match(await photo.innerText(), /later\.png[\s\S]*Arrived/);
  await shot("2-conversation");

  step("unsent words are there when Chat is opened again");
  await field(chat).pressSequentially("half a thou");
  await field(chat).press("Shift+Enter");
  await field(chat).pressSequentially("ght");
  // Home's page tells the app a quarter of a second after the last key. Words of a shorter time can still be lost.
  await page.waitForTimeout(1500);
  await shell.locator('section.window[data-target="chat-room"]').getByRole("button", { name: "Close", exact: true }).first().click(wait);
  await until("the closed window", async () => await screens(shell).count() === 0);
  chat = await open(shell);
  await option(chat, "Conversations", /Bob/).click();
  await until("the unsent words", async () => await field(chat).inputValue() === "half a thou\nght");

  step("Enter sends once, and the message says that it arrived");
  await field(chat).fill(SENT);
  await field(chat).press("Enter");
  await until("the message with its mark", async () => /Arrived/.test(await message(chat, SENT).innerText()));
  assert.equal(await chat.getByRole("article").filter({ hasText: SENT }).count(), 1, "it stands there twice");
  assert.equal(await field(chat).inputValue(), "");

  step("an answer with a photo from this device");
  await choose(chat, BOAT, "Answer");
  await sees(chat, "Answer to Bob");
  await fromTheDevice(chat, "Add photos or files", [{ name: "second.png", mimeType: "image/png", buffer: PICTURE }]);
  await sees(chat, "second.png");
  await leaves(chat, "Adding…");
  await shot("3-answer-with-photo");
  await field(chat).fill(ANOTHER);
  await button(chat, "Send").click(wait);
  await until("the answer", async () => /“what a boat”/.test(await message(chat, ANOTHER).innerText()));
  await message(chat, ANOTHER).locator("img").waitFor(wait);

  step("a photo opens large, goes to Library and to this device");
  await message(chat, ANOTHER).locator('[title="Open"]').click(wait);
  const large = chat.getByRole("dialog").filter({ hasText: "second.png" });
  await large.waitFor(wait);
  await large.locator("img").waitFor(wait);
  await large.getByRole("button", { name: "Close", exact: true }).click(wait);
  await large.waitFor({ state: "hidden", ...wait });
  await choose(chat, ANOTHER, "When it arrived");
  await sees(chat, "Bob’s Home has confirmed it.");
  await shot("4-when-it-arrived");
  await button(chat, "OK").click();
  await (await reach(chat, "a photo for later")).locator('[title="Keep in Library"]').click(wait);
  // Home itself asks where to.
  await sees(chat, "Save to your Library");
  await button(chat, "Save").click(wait);
  const done = chat.getByText("Saved later.png."), replace = chat.getByRole("button", { name: "Replace", exact: true });
  await done.or(replace).filter({ visible: true }).first().waitFor(wait);
  if (await replace.isVisible()) await replace.click(wait);
  await sees(chat, "Saved later.png.");
  const there = await reach(chat, "a photo for later");
  const [saved] = await Promise.all([page.waitForEvent("download", wait), there.locator('[title="Save to this device"]').click(wait)]);
  assert.equal(saved.suggestedFilename(), "later.png");

  step("a search in this conversation and in all of them");
  await more(chat, "Search in this conversation");
  await chat.getByRole("searchbox", { name: "Search in this conversation" }).fill(`${RUN}x`);
  await sees(chat, "1 message");
  await button(chat, "Close the search").click();
  await chat.getByRole("searchbox", { name: "Search your chats" }).fill("boat");
  await option(chat, "Messages found", /what a boat/).waitFor(wait);
  await sees(chat, /\d+ messages?/);
  await shot("5-found");
  await option(chat, "Messages found", /what a boat/).click(wait);
  await sees(chat, "Found");
  await chat.getByRole("searchbox", { name: "Search your chats" }).fill("");

  step("unread from here, until the chat is opened again");
  await choose(chat, BOAT, "Mark unread from here");
  await sees(chat, "Marked unread until you open this chat again.");
  await sees(chat, /\d+ unread/);
  await option(chat, "Conversations", /Community/).click();
  await sees(chat, "Everybody in Community can read this. It cannot be taken back.");
  await option(chat, "Conversations", /Bob/).click();
  await leaves(chat, /\d+ unread/);

  step("quiet hours, and how long messages stay");
  await more(chat, /^Quiet hours/);
  await button(chat, "Turn on").waitFor(wait);
  await shot("6-quiet-hours");
  await button(chat, "Turn on").click(wait);
  await sees(chat, /^Quiet from \d\d:\d\d until \d\d:\d\d\.$/);
  await more(chat, /^Quiet hours, \d\d:\d\d/);
  await button(chat, "Turn quiet hours off").click(wait);
  await sees(chat, "Quiet hours are off.");
  await more(chat, "How long messages stay");
  await sees(chat, /4,096 direct messages/);
  await button(chat, "Close").click();
  // Behind a dialog nobody can write.
  await leaves(chat, /4,096 direct messages/);

  step("a second window has its own words");
  await field(chat).fill("in the first");
  await more(chat, "Open in its own window");
  await until("a second window", async () => await screens(shell).count() === 2);
  const second = await open(shell, false);
  await field(second).waitFor(wait);
  await field(second).fill(SECOND);
  assert.equal(await field(chat).inputValue(), "in the first");
  await field(second).press("Enter");
  await message(chat, SECOND).waitFor(wait);
  assert.equal(await field(chat).inputValue(), "in the first", "the other window lost its words");
  await shell.locator('section.window[data-target="chat-room"]').last().getByRole("button", { name: "Close", exact: true }).first().click(wait);
  await until("the second window gone", async () => await screens(shell).count() === 1);
  assert.equal(await field(chat).inputValue(), "in the first", "closing one window took the words of the other");

  step("whom a message names, and the files that it names");
  await field(chat).fill(`${NAMES} ${SOMEBODY}`);
  await field(chat).press("Enter");
  await (await reach(chat, NAMES)).locator('[title="Add this ID"]').click(wait);
  // People has the ID in its field and says who that is. Only the person sends a request, and nothing says that it went.
  const people = peopleOf(shell).last();
  await sees(people, /Your Home does not know this person yet\./);
  assert.equal(await field(people, "Their invite or their ID").inputValue(), SOMEBODY);
  await button(people, "Send request").waitFor(wait);
  // People ran on since the owner asked Bob. Until its list is here anew, his row still says how that was: "Request sent".
  await people.getByRole("option", { name: /Bob/ }).waitFor(wait);
  assert.equal(await people.getByText("Request sent").filter({ visible: true }).count(), 0, "People says that a request went out");
  await putPeopleAway(shell);
  const files = [1, 2, 3].map((at) => `elastos://bafybeigdyrzt5sfp7udm7hu76uh7y26nf3w2pz3hftb5xg3mh5g4xq7y5${"uqy"[at - 1]}`);
  await field(chat).fill(`${NAMES}z ${files[0]} ${SOMEBODY} ${files[1]}`);
  await field(chat).press("Enter");
  await (await reach(chat, `${NAMES}z`)).locator('[title="3 files and IDs"]').click(wait);
  await sees(chat, "Files and IDs in this message");
  await shot("7-what-a-message-names");
  await button(chat, "Open the file").click(wait);
  await sees(chat, "Copy the address");
  await sees(chat, ABOUT_THE_FILE);
  await shot("7-a-shared-file");
  await button(chat, WAY_OUT).click(wait);

  step("two files in one message, and a sound");
  await fromTheDevice(chat, "Add photos or files", [
    { name: "tone.wav", mimeType: "audio/wav", buffer: TONE }, { name: "third.png", mimeType: "image/png", buffer: PICTURE }]);
  await sees(chat, "third.png");
  await leaves(chat, "Adding…");
  await field(chat).fill(BOTH);
  await button(chat, "Send").click(wait);
  await (await reach(chat, BOTH)).locator('[title="Show all 2 files"]').click(wait);
  await chat.getByRole("dialog", { name: "2 files" }).waitFor(wait);
  await shot("7-two-files");
  // Library keeps the file first. When that took longer than a press counts, it asks for another one.
  const library = shell.locator(`section.window[data-target="library"] ${CONTENT}`).last();
  const viewer = await tabOfHome(page, () => button(chat, "Open").click(wait), wait.timeout, async () => {
    if (await library.getByText("Open it once more.").isVisible()) await button(library, "Open").click(wait);
  });
  await until("the sound in a player", async () => {
    // Viewer shows the file in a frame of its own.
    const players = await Promise.all(viewer.frames().map((frame) => frame.locator("audio").count().catch(() => 0)));
    return players.some((count) => count > 0);
  });
  await viewer.close();
  await opens(shell, "library", () => {});

  step("Community: who reads it, a file that is not posted, and its people");
  await option(chat, "Conversations", /Community/).click();
  await sees(chat, "Everybody in Community can read this. It cannot be taken back.");
  await fromTheDevice(chat, "Attach a file", [{ name: "secret.png", mimeType: "image/png", buffer: PICTURE }]);
  await sees(chat, 'Post "secret.png" in Community?');
  await button(chat, "Cancel").click(wait);
  await leaves(chat, 'Post "secret.png" in Community?');
  await chat.getByRole("tab", { name: /^People/ }).click(wait);
  await shot("7-community-people");
  await chat.getByRole("tab", { name: /^Messages/ }).click(wait);
  await button(chat, "Invite someone").click(wait);
  await peopleOf(shell).waitFor(wait);
  await shot("7-invite");
  await putPeopleAway(shell);
  await option(chat, "Conversations", /Bob/).click();
  await field(chat).waitFor(wait);

  step("a message goes from this Home after a question");
  await choose(chat, SECOND, "Delete for me");
  await sees(chat, "Delete this message for you?");
  await button(chat, "Delete").click(wait);
  await sees(chat, "Deleted on your Home.");
  await until("the message that is gone", async () => await chat.getByRole("article").filter({ hasText: SECOND }).count() === 0);
  await shot("7-end");
  console.log("PASS the sealed Chat at a desk");
}

async function inGerman({ page, step, shot }) {
  step("Home in German");
  const cdp = await page.context().newCDPSession(page);
  const userAgent = await page.evaluate(() => navigator.userAgent);
  await cdp.send("Emulation.setUserAgentOverride", { userAgent, acceptLanguage: "de-DE,de;q=0.9" });
  await page.reload();
  const shell = await readyDesktop(page, wait);
  // Home opens again what was open. Its icon would hide that window.
  const there = await screens(shell).last().waitFor({ state: "visible", timeout: 10_000 }).then(() => true, () => false);
  const chat = await open(shell, !there);
  step("Chat in German");
  await option(chat, "Gespräche", /Bob/).click(wait);
  await field(chat, "Nachricht").fill("Send");
  await button(chat, "Senden").click(wait);
  await message(chat, "Send").waitFor(wait);
  await until("the mark in German", async () => /^Send\n[\s\S]*Angekommen/m.test(await message(chat, "Send").innerText()));
  await choose(chat, BOAT, "Antworten");
  await sees(chat, "Antwort an Bob");
  await button(chat, "Nicht auf diese Nachricht antworten").click();
  await shot("8-german");
  const text = await chat.locator("body").innerText();
  for (const english of ["Conversations", "Send again", "Arrived", "unread", "Choose a chat", "More"]) {
    assert(!text.includes(english), `“${english}” is not said in German`);
  }
  console.log("PASS the sealed Chat in German");
  return shell;
}

async function onAPhone({ page, step, shot }, shell) {
  step("the phone shows the list, then one conversation, and the way back");
  await page.setViewportSize(PHONE);
  let chat = await open(shell, !await screens(shell).last().isVisible());
  await narrow(chat, wait);
  const back = button(chat, "Gespräche");
  if (await field(chat, "Nachricht").isVisible()) await back.click(wait);
  await option(chat, "Gespräche", /Bob/).click(wait);
  await field(chat, "Nachricht").waitFor(wait);
  const box = await field(chat, "Nachricht").boundingBox();
  assert(box.x >= 0 && box.x + box.width <= PHONE.width, `the field fits: ${JSON.stringify(box)}`);
  await shot("9-phone");
  await back.click(wait);
  await option(chat, "Gespräche", /Bob/).waitFor(wait);
  await shot("9-phone-list");
  console.log("PASS the sealed Chat on a phone");
}

await inInstalledHome("sealed-chat", async (home) => {
  await atADesk(home);
  await onAPhone(home, await inGerman(home));
});
