#!/usr/bin/env node
// Path 23: Sam scans Maya's invite on a phone or pastes it at a desk. Maya accepts and they write to each other.
import { fileURLToPath } from "node:url";
import { WAIT, ask, assert, copies, copyProfileId, journey, savedScreen, until } from "./lib/journey.mjs";
import { askedBy, inside, runOf } from "./lib/home-place.mjs";

const [screens, mayasHome, samsHome, size = "desk"] = process.argv.slice(2);
const worker = (who, app, run) => ask("worker", { who: who.base, app, run });
const QUESTION = "Dinner at 7?";
const ANSWER = "Yes, I bring the bread.";
const CAPTION = "The table is set.";

const OWN_PICTURE = "Your ID as a square code that a friend can scan";
const button = (people, name) => people.getByRole("button", { name, exact: typeof name === "string" });

// The person's own ID, by the button that People has for it, and the invite that it is a part of.
async function ownId(who) {
  const people = await who.people();
  await worker(who, "people", await runOf(people));
  await people.getByRole("img", { name: OWN_PICTURE }).filter({ visible: true }).waitFor(WAIT);
  assert.doesNotMatch(await people.innerText(), /did:key:/);
  const invite = (await savedScreen(who.page, people))["invite.copy"].button.copies;
  // A phone may have a sheet of its own for sending it.
  if (who.size === "desk") await copies(who.page, button(people, "Copy the invite"), invite);
  const id = await copyProfileId(who.page, people, () => people.getByText("Give it to somebody who wants to add you.").waitFor(WAIT));
  assert(invite.startsWith(`${who.name} invites you`) && invite.endsWith(`\n${id}`), "the invite has another ID in it");
  return { id, invite, people };
}

// What People says about an ID before anything is sent. Sam's Home knows Maya's name only if it has met her already.
const whoIs = (id) => new RegExp("^(This is Maya\\.|Your Home does not know this person yet\\.) "
  + `Their ID ends in ${id.slice(-6)}\\. If that is right, send the request\\.$`);

// The friend is a contact and no request waits any more: the last that People has to draw anew after the yes.
export async function befriended(people, friend) {
  const contact = people.getByRole("listbox", { name: "Contacts" }).getByRole("option", { name: new RegExp(`^${friend}(?:, Online now)?$`) });
  await contact.waitFor({ timeout: 120000 });
  await people.getByText(/to be your contact\./).waitFor({ state: "hidden", timeout: 120000 });
  return contact;
}

// The conversation with this friend, opened as a person does it: Message, beside the friend's name in People.
async function write(who, friend) {
  const people = await who.people();
  await (await befriended(people, friend)).click(WAIT);
  await people.getByRole("heading", { name: friend, exact: true }).waitFor(WAIT);
  await people.locator('[data-id="person.chat"]').click({ timeout: 120000 });
  const chat = await who.window("chat-room", { screen: true });
  await chat.getByRole("heading", { name: friend, exact: true }).waitFor({ timeout: 120000 });
  await chat.getByRole("status").filter({ hasText: /^Direct message$/ }).waitFor(WAIT);
  await chat.getByRole("textbox", { name: "Message" }).waitFor(WAIT);
  await worker(who, "chat-room", await runOf(chat));
  return chat;
}
const send = async (chat, text) => {
  await chat.getByRole("textbox", { name: "Message" }).fill(text);
  const started = performance.now();
  await button(chat, "Send").click(WAIT);
  return started;
};
const row = (chat, text, mine) => chat.locator(mine ? ".s-messages-row.s-own" : ".s-messages-row:not(.s-own)")
  .filter({ has: inside(chat).locator(".s-said-text", { hasText: text }) });
const arrives = (chat, text) => row(chat, text, false).waitFor({ state: "visible", timeout: 120000 });
export const delivered = async (chat, text, started) => {
  const mine = row(chat, text, true);
  await mine.locator(".s-badge.s-tone-good").filter({ hasText: /^Arrived \(good\)$/ }).waitFor({ state: "visible", timeout: 120000 });
  // Both Home stamps drop fractions of a second. Even a short delivery can cross a second boundary.
  const elapsedSeconds = Math.ceil((performance.now() - started) / 1000);
  const sent = Date.parse(await mine.locator(".s-at time").getAttribute("datetime", WAIT));
  await mine.locator('.s-row-button[title="More"]').click(WAIT);
  // Compare the displayed clock with the arrival supplied by this Chat window.
  const number = 0;
  let arrived;
  await Promise.all([
    chat.page().waitForResponse(async (response) => {
      const url = new URL(response.url());
      if (url.pathname !== "/api/apps/chat-room/screen/view" || !response.ok()
        || !await askedBy(chat, response.request())) return false;
      const view = await response.json();
      const current = view.windows.find((window) => window.id === number);
      const about = current?.elements.find((part) => part.id === "message-state-about");
      if (!about) return false;
      arrived = about.body.text.spans.find((span) => span.when)?.when.at_ms;
      return true;
    }, WAIT),
    chat.getByRole("menuitem", { name: "When it arrived", exact: true }).click(WAIT),
  ]);
  const dialog = chat.getByRole("dialog", { name: "It arrived", exact: true });
  const time = dialog.locator("time");
  await time.waitFor(WAIT);
  assert.equal(Date.parse(await time.getAttribute("datetime")), arrived, "the dialog time differs from the receipt");
  assert(Number.isSafeInteger(arrived) && arrived > 0 && arrived % 1000 === 0, "invalid receipt time");
  const now = Date.now();
  // Where the machine's clock was moved, Home's time is not wrong, and the numbers show it.
  assert(arrived >= sent && arrived - sent <= elapsedSeconds * 1000, `receipt time outside the delivery interval: sent ${sent}, `
    + `arrived ${arrived}, seen ${now}; since this test began the clock was moved by ${Math.round(now - performance.timeOrigin - performance.now())} ms`);
  const written = await time.evaluate((node) => new Intl.DateTimeFormat(globalThis.elastosWords?.locale(), {
    day: "numeric", month: "long", hour: "2-digit", minute: "2-digit",
  }).format(new Date(node.dateTime)));
  assert.match(written, /\d{1,2}:\d{2}/);
  assert.equal(await time.textContent(), written, "the displayed clock differs from the receipt");
  await button(dialog, "OK").click(WAIT);
  await dialog.waitFor({ state: "hidden", ...WAIT });
};

async function inboxOf(who) {
  const inbox = await who.inbox();
  await who.screen(inbox, "inbox");
  await inbox.getByText(/^Needs review \(\d+\)$/).waitFor(WAIT);
  await worker(who, "inbox", await runOf(inbox));
  return inbox;
}

export const closeInbox = (who) => who.closeInbox();

export async function receiveInvite(maya, sam, hers) {
  const people = await sam.people();
  const field = people.getByLabel("Their invite or their ID");
  if (sam.size === "desk") {
    // Pasted as it came, with its lines. A field of one line joins them.
    await sam.page.evaluate((text) => navigator.clipboard.writeText(text), hers.invite);
    await field.click(WAIT);
    await sam.page.keyboard.press("ControlOrMeta+V");
    assert((await field.inputValue()).endsWith(hers.id), "the pasted invite changed");
    return people;
  }
  const screen = await maya.page.screenshot();
  const camera = sam.page.waitForEvent("filechooser", WAIT);
  await button(people, "Scan an invite").click(WAIT);
  await (await camera).setFiles({ name: "photo.png", mimeType: "image/png", buffer: screen });
  await people.getByText("Scanned.", { exact: true }).waitFor(WAIT);
  assert.equal(await field.inputValue(), hers.id, "the photo gave another ID");
  return people;
}

async function exchange({ person, step }) {
  const maya = await person("Maya", mayasHome, size);
  const sam = await person("Sam", samsHome, size === "desk" ? "phone" : "desk");
  let hers, his, requestForm, mayasChat, samsChat;

  await step("both people find their own ID and copy it", async () => {
    for (const one of [maya, sam]) {
      await one.context.grantPermissions(["clipboard-read", "clipboard-write"], { origin: one.base });
      await one.arrive();
      const desktop = await one.signUp();
      assert.equal(desktop.parentFrame(), null, "the desktop stands in Home's own page");
      await one.later();
    }
    hers = await ownId(maya);
    his = await ownId(sam);
    assert(hers.id !== his.id, "both people have one ID");
    await maya.look("1-own-id", await maya.desktop(), { controls: ['section.window[data-target="people"] [data-id="me.id.copy"]'] });
  });

  await step("the ID is also a picture that a friend can scan", async () => {
    const card = await maya.people();
    await card.getByRole("img", { name: OWN_PICTURE }).filter({ visible: true }).waitFor(WAIT);
    // A desk has no camera to hold in front of a picture.
    if (maya.size === "desk") assert.equal(await button(card, "Scan an invite").count(), 0, "a desk offers to scan");
    await maya.look("1-invite", await maya.desktop());
    requestForm = await receiveInvite(maya, sam, hers);
    // Back to her contacts before Sam asks: from then on her People draws its page anew by itself.
    await maya.people();
  });

  await step("a request goes out by that ID", async () => {
    const people = requestForm;
    await people.getByText(whoIs(hers.id)).waitFor({ timeout: 120000 });
    const incoming = hers.people.locator('[data-id="asking.who"]');
    assert.equal(await incoming.count(), 0, "Maya already has a request");
    // Home forwards the Inbox change to People in one batch. An unrelated refresh cannot stand in for it.
    await Promise.all([
      maya.page.waitForRequest(async (request) => {
        if (new URL(request.url()).pathname !== "/api/apps/people/screen/say"
          || !await askedBy(hers.people, request)) return false;
        const changed = request.postDataJSON().map((item) => item.changed?.service);
        return changed.includes("inbox") && changed.includes("contacts");
      }, WAIT),
      incoming.filter({ hasText: "Sam" }).waitFor(WAIT),
      button(hers.people, "Answer in Inbox").waitFor(WAIT),
      button(people, "Send request").click(WAIT),
    ]);
    await people.getByRole("status").filter({ hasText: /^Request sent/ }).waitFor({ timeout: 120000 });
    assert.equal((await incoming.innerText()).replace(/[\u2068\u2069]/g, ""), "Sam wants to be your contact.");
    await sam.look("2-request", await sam.desktop());
    await sam.closePeople();
  });

  await step("the friend says yes in Inbox", async () => {
    await maya.closePeople();
    const inbox = await inboxOf(maya);
    const request = inbox.getByText("Sam wants to add you", { exact: true }).filter({ visible: true });
    await request.waitFor({ timeout: 120000 });
    // The compact rail puts the answer on the card. A list row opens it first.
    const accept = button(inbox, "Add Sam");
    if (!await accept.isVisible()) await request.click(WAIT);
    const question = inbox.getByRole("dialog");
    // Inbox gives the reader 700 ms after a change. Home gives its question 500 ms.
    await accept.waitFor(WAIT);
    await inbox.waitForTimeout(700);
    await accept.click(WAIT);
    await question.getByText(/Sam wants to add you/).first().waitFor(WAIT);
    await inbox.waitForTimeout(500);
    await button(question, "Add Sam").click(WAIT);
    await question.waitFor({ state: "hidden", ...WAIT });
    await closeInbox(maya);
    await inboxOf(sam);
    await closeInbox(sam);
    const people = await maya.people();
    await befriended(people, "Sam");
  });

  await step("a message arrives, and its writer sees when", async () => {
    mayasChat = await write(maya, "Sam");
    samsChat = await write(sam, "Maya");
    const sent = await send(mayasChat, QUESTION);
    await arrives(samsChat, QUESTION);
    await delivered(mayasChat, QUESTION, sent);
  });

  await step("a photo stands in both chats, and its ticks say that it arrived", async () => {
    // Larger than one part of a transfer, and told by its colours at the other end.
    const photo = await maya.page.evaluate(async () => {
      const canvas = Object.assign(document.createElement("canvas"), { width: 640, height: 480 });
      const paper = canvas.getContext("2d");
      const dots = paper.createImageData(640, 480);
      dots.data.forEach((_, index) => { dots.data[index] = index % 4 === 3 ? 255 : Math.floor(Math.random() * 256); });
      paper.putImageData(dots, 0, 0);
      return canvas.toDataURL("image/png").split(",")[1];
    });
    const buffer = Buffer.from(photo, "base64");
    assert(buffer.length > 600_000, "the photo is too small to show anything");
    await button(mayasChat, "Add photos or files").click(WAIT);
    const picker = maya.page.waitForEvent("filechooser", WAIT);
    await mayasChat.locator(".s-device").click(WAIT);
    await (await picker).setFiles({ name: "Table.png", mimeType: "image/png", buffer });
    await button(mayasChat, "Take Table.png out").waitFor(WAIT);
    await mayasChat.getByText("Adding…").waitFor({ state: "hidden", timeout: 120000 });
    const sent = await send(mayasChat, CAPTION);
    for (const [chat, mine] of [[mayasChat, true], [samsChat, false]]) {
      const picture = row(chat, CAPTION, mine).locator(".s-message-picture img");
      await picture.waitFor({ state: "visible", timeout: 120000 });
      const shown = await picture.evaluate(async (node) => {
        await node.decode();
        if (node.naturalWidth !== 640 || node.naturalHeight !== 480) throw new Error("the photo changed size");
        const canvas = Object.assign(document.createElement("canvas"), { width: node.naturalWidth, height: node.naturalHeight });
        canvas.getContext("2d").drawImage(node, 0, 0);
        return canvas.toDataURL("image/png").split(",")[1];
      });
      assert(shown === photo, "the displayed photo differs from the one sent");
    }
    await delivered(mayasChat, CAPTION, sent);
    await sam.look("4-photo-friend", samsChat);
  });

  await step("the answer comes back", async () => {
    const sent = await send(samsChat, ANSWER);
    await arrives(mayasChat, ANSWER);
    for (const [who, chat] of [["Maya", mayasChat], ["Sam", samsChat]]) {
      // The friend's Home can have the answer before the writer's own page has read it again.
      const places = await until(`the messages on ${who}'s screen`, async () => {
        const all = await chat.locator(".s-bubble .s-said-text").allTextContents();
        const found = [QUESTION, CAPTION, ANSWER].map((text) => all.findIndex((said) => said.startsWith(text)));
        return found.every((at) => at >= 0) && found;
      });
      assert.deepEqual(places, [...places].sort((a, b) => a - b), `${who} sees the answer above its question`);
    }
    await delivered(samsChat, ANSWER, sent);
    await maya.look("4-chat", mayasChat, { controls: ['form[data-id^="write"] button[type="submit"]'] });
    await sam.look("4-chat-friend", samsChat);
  });
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  assert(screens && mayasHome && samsHome, "usage: journey-friend.mjs <folder for pictures> <Maya's Home URL> <Sam's Home URL>");
  await journey(screens, exchange);
}
