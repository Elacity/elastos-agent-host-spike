#!/usr/bin/env node
// Maya and Sam, each with a Home of their own, in real browsers and with clicks only: Sam adds Maya by the ID that she
// copied, she says yes, and they write to each other. Path 23 of scripts/v3-acceptance runs this.
import { NotConnected, WAIT, assert, journey, until } from "./lib/journey.mjs";

const [screens, mayasHome, samsHome] = process.argv.slice(2);
assert(screens && mayasHome && samsHome, "usage: journey-friend.mjs <folder for pictures> <Maya's Home URL> <Sam's Home URL>");
const QUESTION = "Dinner at 7?";
const ANSWER = "Yes, I bring the bread.";

const button = (people, name) => people.getByRole("button", { name, exact: typeof name === "string" });

// The person's own ID, by the button that Home puts beside it in People.
async function ownId(who) {
  const people = await who.people();
  await button(people, "Your Profile").click(WAIT);
  await people.getByText("Your ID. Give it to somebody who wants to add you.").waitFor(WAIT);
  await button(people, "Copy").click(WAIT);
  await people.getByText("Copied.", { exact: true }).waitFor(WAIT);
  const id = await who.page.evaluate(() => navigator.clipboard.readText());
  assert.match(id, /^did:key:z6Mk[1-9A-HJ-NP-Za-km-z]{44}$/, "Copy ID gave something else");
  return { id, people };
}

// The conversation with this friend, opened as a person does it: Message, beside the friend's name in People.
async function write(who, friend) {
  const people = await who.people();
  await button(people, new RegExp(`^${friend}`)).click({ timeout: 120000 });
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
    const pictures = await hers.people.locator("svg, canvas, img").count();
    if (!pictures) throw new NotConnected("People shows the ID as text only");
    throw new Error("People shows a picture now, and this step does not read it yet");
  });

  await step("a request goes out by that ID", async () => {
    const people = await sam.people();
    await button(people, "Add somebody").click(WAIT);
    await people.getByLabel("Their ID").fill(hers.id);
    await button(people, "Send").click(WAIT);
    await people.getByText(/^Request sent/).waitFor({ timeout: 120000 });
    await sam.look("2-request", sam.page);
    await sam.closePeople();
  });

  await step("the friend says yes in Inbox", async () => {
    await maya.closePeople();
    const inbox = await maya.inbox();
    await inbox.getByText(/^Sam wants to/).first().waitFor({ timeout: 120000 });
    await inbox.getByRole("button", { name: "Accept" }).first().click(WAIT);
    const people = await maya.people();
    await button(people, /^Sam/).waitFor({ timeout: 120000 });
  });

  await step("a message arrives, and its writer sees when", async () => {
    mayasChat = await write(maya, "Sam");
    samsChat = await write(sam, "Maya");
    await send(mayasChat, QUESTION);
    await arrives(samsChat, QUESTION);
    const mine = mayasChat.locator("#message-list .self-message", { hasText: QUESTION }).last();
    await until("the time of delivery", async () =>
      /^\d{1,2}:\d{2}/.test(await mine.locator(".message-meta > span").last().innerText()));
  });

  await step("the answer comes back", async () => {
    await send(samsChat, ANSWER);
    await arrives(mayasChat, ANSWER);
    for (const [who, chat] of [["Maya", mayasChat], ["Sam", samsChat]]) {
      const shown = await chat.locator("#message-list .message-body").allInnerTexts();
      assert.deepEqual(shown.slice(-2), [QUESTION, ANSWER], `${who} sees the answer above its question`);
    }
    await maya.look("4-chat", mayasChat, { controls: ["#send-button"] });
    await sam.look("4-chat-friend", samsChat);
  });
});
