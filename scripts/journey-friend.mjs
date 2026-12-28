#!/usr/bin/env node
// Maya and Sam, each with a Home of their own, in real browsers and with clicks only: Sam's phone scans Maya's invite, he
// pastes the one that she copied, she says yes, and they write to each other. Path 23 of scripts/v3-acceptance runs this.
import { WAIT, assert, journey, until } from "./lib/journey.mjs";

const [screens, mayasHome, samsHome] = process.argv.slice(2);
assert(screens && mayasHome && samsHome, "usage: journey-friend.mjs <folder for pictures> <Maya's Home URL> <Sam's Home URL>");
const QUESTION = "Dinner at 7?";
const ANSWER = "Yes, I bring the bread.";

const button = (people, name) => people.getByRole("button", { name, exact: typeof name === "string" });

// The person's own ID, by the button that Home puts beside it in People.
async function ownId(who) {
  const people = await who.people();
  await button(people, "Invite someone").click(WAIT);
  const invite = await people.locator(".home-invite code").textContent(WAIT);
  // A phone may have a sheet of its own for sending it.
  if (who.size === "desk") {
    await button(people, "Copy invite").click(WAIT);
    await people.getByText("Copied.", { exact: true }).waitFor(WAIT);
    assert.equal(await who.page.evaluate(() => navigator.clipboard.readText()), invite);
  }
  await button(people, "Your contacts").click(WAIT);
  await button(people, "Your Profile").click(WAIT);
  await people.getByText("Your ID. Give it to somebody who wants to add you.").waitFor(WAIT);
  await button(people, "Copy").click(WAIT);
  await people.getByText("Copied.", { exact: true }).waitFor(WAIT);
  const id = await who.page.evaluate(() => navigator.clipboard.readText());
  assert.match(id, /^did:key:z6Mk[1-9A-HJ-NP-Za-km-z]{44}$/, "Copy ID gave something else");
  assert(invite.startsWith(`${who.name} invites you`) && invite.endsWith(`\n${id}`), "the invite has another ID in it");
  return { id, invite, people };
}
const toInvite = async (who) => {
  const people = await who.people();
  await button(people, "Invite someone").click(WAIT);
  return people;
};

// What People says about an ID before anything is sent. Sam's Home knows Maya's name only if it has met her already.
const whoIs = (id) => new RegExp("^(This is Maya\\.|Your Home does not know this person yet\\.) "
  + `Their ID ends in ${id.slice(-6)}\\. If that is right, send the request\\.$`);

// The friend is a contact and no request waits any more: the last that People has to draw anew after the yes.
async function befriended(people, friend) {
  await button(people, friend).waitFor({ timeout: 120000 });
  await people.getByText(/waiting in Inbox/).waitFor({ state: "hidden", timeout: 120000 });
}

// The conversation with this friend, opened as a person does it: Message, beside the friend's name in People.
async function write(who, friend) {
  const people = await who.people();
  await befriended(people, friend);
  await who.pressInPeople(button(people, friend));
  await button(people, "Message").click({ timeout: 120000 });
  const chat = await who.window("chat-room");
  await chat.locator("#message-input:enabled").waitFor({ timeout: 120000 });
  await until(`the conversation with ${friend}`, async () =>
    (await chat.locator("#conversation-title").innerText()).includes(friend));
  return chat;
}
const send = async (chat, text) => {
  await chat.locator("#message-input").fill(text);
  await chat.locator("#send-button").click(WAIT);
};
const arrives = (chat, text) => chat.locator("#message-list .message:not(.self-message) .message-body", { hasText: text })
  .waitFor({ state: "visible", timeout: 120000 });
// Its writer sees when it was delivered.
const delivered = (chat, text) => until("the time of delivery", async () =>
  /^\d{1,2}:\d{2}/.test(await chat.locator("#message-list .self-message", { hasText: text }).last()
    .locator(".message-meta > span").last().innerText()));

await journey(screens, async ({ person, step }) => {
  const maya = await person("Maya", mayasHome, "desk");
  const sam = await person("Sam", samsHome, "phone");
  let hers, his, mayasChat, samsChat;

  await step("both people find their own ID and copy it", async () => {
    for (const one of [maya, sam]) {
      await one.context.grantPermissions(["clipboard-read", "clipboard-write"], { origin: one.base });
      await one.arrive();
      await one.signUp();
      await one.later();
    }
    hers = await ownId(maya);
    his = await ownId(sam);
    assert(hers.id !== his.id, "both people have one ID");
    await maya.look("1-own-id", maya.page, { ownId: true, controls: ["#home-v2-frame code"] });
  });

  await step("the ID is also a picture that a friend can scan", async () => {
    await (await toInvite(maya)).getByRole("img", { name: "Maya’s invite, to scan" }).waitFor(WAIT);
    await maya.look("1-invite", maya.page);
    const screen = await maya.page.screenshot();
    const people = await toInvite(sam);
    const camera = sam.page.waitForEvent("filechooser", WAIT);
    await button(people, "Scan an invite").click(WAIT);
    await (await camera).setFiles({ name: "photo.png", mimeType: "image/png", buffer: screen });
    await people.getByText("Scanned. Press Send to see who it is.").waitFor(WAIT);
    assert.equal(await people.getByLabel("Did you get an invite?").inputValue(), hers.id, "the photo gave another ID");
    // Back to her contacts before Sam asks: from then on her People draws its page anew by itself.
    await maya.people();
  });

  await step("a request goes out by that ID", async () => {
    const people = await toInvite(sam);
    await people.getByLabel("Did you get an invite?").fill(hers.invite);
    await button(people, "Send").click(WAIT);
    await people.getByText(whoIs(hers.id)).waitFor({ timeout: 120000 });
    await button(people, "Send request").click(WAIT);
    await people.getByText(/^Request sent/).waitFor({ timeout: 120000 });
    await sam.look("2-request", sam.page);
    await sam.closePeople();
  });

  await step("the friend says yes in Inbox", async () => {
    await maya.closePeople();
    const inbox = await maya.inbox();
    await inbox.getByText(/^Sam wants to/).first().waitFor({ timeout: 120000 });
    await inbox.getByRole("button", { name: "Add Sam" }).first().click(WAIT);
    const people = await maya.people();
    await befriended(people, "Sam");
  });

  await step("a message arrives, and its writer sees when", async () => {
    mayasChat = await write(maya, "Sam");
    samsChat = await write(sam, "Maya");
    await send(mayasChat, QUESTION);
    await arrives(samsChat, QUESTION);
    await delivered(mayasChat, QUESTION);
  });

  await step("the answer comes back", async () => {
    await send(samsChat, ANSWER);
    await arrives(mayasChat, ANSWER);
    for (const [who, chat] of [["Maya", mayasChat], ["Sam", samsChat]]) {
      // The friend's Home can have the answer before the writer's own page has read it again.
      const shown = await until(`both messages on ${who}'s screen`, async () => {
        const all = await chat.locator("#message-list .message-body").allInnerTexts();
        return [QUESTION, ANSWER].every((text) => all.includes(text)) && all;
      });
      assert.deepEqual(shown.slice(-2), [QUESTION, ANSWER], `${who} sees the answer above its question`);
    }
    await delivered(samsChat, ANSWER);
    await maya.look("4-chat", mayasChat, { controls: ["#send-button"] });
    await sam.look("4-chat-friend", samsChat);
  });
});
