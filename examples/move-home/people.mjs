#!/usr/bin/env node
// Maya has her things on Ben's Home and takes them to a Home of her own, in real browsers and with clicks only. Sam, who
// writes to her, does nothing for it and still reaches her. examples/move-home/homes.py starts the three Homes.
import { WAIT, ask, assert, journey, until } from "../../scripts/lib/journey.mjs";

const [screens, bensHome, mayasHome, samsHome] = process.argv.slice(2);
assert(samsHome, "usage: people.mjs <folder for pictures> <Ben's Home URL> <Maya's new Home URL> <Sam's Home URL>");
const LONG = { timeout: 180000 };
const BEFORE = "See you on Sunday?";
const AFTER = "Did you arrive well?";
const ANSWER = "Yes, everything is here.";
const NOTE = "Bread and milk.";

const button = (view, name) => view.getByRole("button", { name, exact: typeof name === "string" });

// The conversation with this friend: Message, beside the friend's name in People.
async function write(who, friend) {
  const people = await who.people();
  await button(people, new RegExp(`^${friend}`)).click(LONG);
  await button(people, "Message").click(LONG);
  const chat = await who.window("chat-room");
  await chat.locator("#message-input:enabled").waitFor(LONG);
  await until(`the conversation with ${friend}`, async () =>
    (await chat.locator("#conversation-title").innerText()).includes(friend));
  return chat;
}
const send = async (chat, text) => {
  await chat.locator("#message-input").fill(text);
  await chat.locator("#send-button").click(WAIT);
};
const shows = (chat, text) => chat.locator("#message-list .message-body", { hasText: text }).last()
  .waitFor({ state: "visible", ...LONG });

// System > Accounts > Move.
async function moving(who) {
  const system = await who.system("account");
  const move = system.locator("#move");
  await move.waitFor({ state: "visible", ...WAIT });
  return { system, move, sees: (text) => move.getByText(text).first().waitFor({ state: "visible", ...LONG }) };
}

// Her Home may have closed the desktop: the passkey opens another account now. Then she signs in as on any other day.
async function comeBack(who) {
  await who.page.goto(`${who.base}/home/`);
  const face = who.page.locator("#home-unlock-person");
  const keys = who.page.locator("#home-keys").getByRole("button", { name: "Unlock Home", exact: true });
  const open = () => who.page.evaluate(() => document.body?.dataset.homeStatus === "ready"
    && document.body.dataset.homeAuthority === "signed");
  await until("the first screen of Home", async () => await face.isVisible() || await open());
  if (!await open()) {
    await face.click(WAIT);
    await until("the desktop", async () => await keys.isVisible() || await open());
    if (!await open()) await who.unlock();
  }
  return who.later();
}

await journey(screens, async ({ person, step }) => {
  const ben = await person("Ben", bensHome, "desk");
  const mayaAtBens = await person("Maya", bensHome, "desk");
  const maya = await person("Maya", mayasHome, "desk");
  const sam = await person("Sam", samsHome, "desk");
  let old, fresh, code, samsChat;

  await step("Maya has an account on Ben's Home, with a note, a wallet address and a friend", async () => {
    await ben.arrive();
    await ben.signUp();
    await ben.later();
    const access = await ben.system("security");
    await access.locator("label.system-switch", { has: access.locator("#guest-registration") }).click(WAIT);
    await access.getByText("Guest creation on.").waitFor(WAIT);
    await ben.close("system");

    await mayaAtBens.page.goto(`${bensHome}/home/`);
    await mayaAtBens.page.locator("#home-unlock-create").click(WAIT);
    await mayaAtBens.page.locator("#home-unlock-name").fill("Maya", WAIT);
    await mayaAtBens.page.locator("#home-unlock-primary").click(WAIT);
    await mayaAtBens.later();
    for (const one of [sam, mayaAtBens]) {
      await one.context.grantPermissions(["clipboard-read", "clipboard-write"], { origin: one.base });
    }
    await sam.arrive();
    await sam.signUp();
    await sam.later();

    const library = await mayaAtBens.open("library");
    await library.locator("#places button", { hasText: "Documents" }).first().click(WAIT);
    await library.locator("#more-button").click(WAIT);
    const [chosen] = await Promise.all([mayaAtBens.page.waitForEvent("filechooser", WAIT),
      library.getByText("Upload Here", { exact: true }).click(WAIT)]);
    await chosen.setFiles({ name: "note.md", mimeType: "text/markdown", buffer: Buffer.from(`# Shopping\n\n${NOTE}\n`) });
    await library.locator("#content .item", { hasText: "note.md" }).waitFor(WAIT);
    await mayaAtBens.close("library");

    const wallet = await mayaAtBens.open("wallet");
    await wallet.locator("#wallet-create-cta").click(WAIT);
    await button(wallet, /^EVM/).click(WAIT);
    await wallet.getByRole("button", { name: "Create", exact: true }).last().click(WAIT);
    await until("the new address", async () => /0x/.test(await wallet.locator("#wallet-accounts").innerText()));
    mayaAtBens.wallet = (await wallet.locator("#wallet-accounts").innerText()).match(/0x[0-9a-fA-F]+/)[0];
    await mayaAtBens.close("wallet");

    const people = await mayaAtBens.people();
    await button(people, "Your Profile").click(WAIT);
    await button(people, "Copy").click(WAIT);
    await people.getByText("Copied.", { exact: true }).waitFor(WAIT);
    const id = await mayaAtBens.page.evaluate(() => navigator.clipboard.readText());
    await mayaAtBens.closePeople();
    const sams = await sam.people();
    await button(sams, "Add somebody").click(WAIT);
    await sams.getByLabel("Their ID").fill(id);
    await button(sams, "Send").click(WAIT);
    await sams.getByText(/^Request sent/).waitFor(LONG);
    const inbox = await mayaAtBens.inbox();
    await inbox.getByText(/^Sam wants to/).first().waitFor(LONG);
    await inbox.getByRole("button", { name: "Accept" }).first().click(WAIT);
    samsChat = await write(sam, "Maya");
    await send(samsChat, BEFORE);
    await shows(await write(mayaAtBens, "Sam"), BEFORE);
    await mayaAtBens.close("chat-room");
  });

  await step("Ben's Home lists her things and gives her a move code", async () => {
    old = await moving(mayaAtBens);
    await button(old.move, "Get ready to move").click(WAIT);
    await old.sees("Your things are ready");
    await mayaAtBens.look("1-ready", old.system, { controls: ["#move"] });
    await button(old.move, "Copy code").click(WAIT);
    await old.sees("Copied.");
    code = await mayaAtBens.page.evaluate(() => navigator.clipboard.readText());
    assert.equal(code, await old.move.getByLabel("Move code").inputValue(), "Copy gave something else");
  });

  await step("her new Home fetches them, and goes on after Ben's computer slept", async () => {
    await maya.arrive();
    await maya.signUp();
    await maya.later();
    fresh = await moving(maya);
    await ask("ben sleeps");
    await fresh.move.getByLabel("Move code from your old Home").fill(code);
    await button(fresh.move, "Bring my things").click(WAIT);
    await fresh.sees("Your old Home does not answer.");
    await maya.look("2-away", fresh.system, { controls: ["#move"] });
    await ask("ben is awake");
    await fresh.sees("Now finish at your old Home");
    await maya.look("3-first-copy", fresh.system, { controls: ["#move"] });
  });

  await step("she saves the Recovery Kit of the account that she made there first", async () => {
    // Her passkey leaves that account for her own one, and nobody may lose the way back.
    await fresh.sees("Save the Recovery Kit of the account that you have here now");
    const security = await maya.system("security");
    await security.locator("#recovery-password").fill("a password for the kit", WAIT);
    const saved = maya.page.waitForEvent("download", WAIT);
    await security.locator("#recovery-download").click(WAIT);
    await (await saved).path();
    await security.getByText("Store it offline. It includes your Profile.").waitFor(WAIT);
    fresh = await moving(maya);
    await until("the hint to go", async () => await fresh.move.getByText("Save the Recovery Kit").count() === 0);
  });

  await step("she finishes at Ben's Home, which saves nothing more for her", async () => {
    await button(old.move, "Finish the move").click(LONG);
    await old.sees("This Home then saves nothing more for you");
    await button(old.move, "Finish the move").click(WAIT);
    await old.sees("Go to your new Home now");
    await mayaAtBens.look("4-finished", old.system, { controls: ["#move"] });
  });

  await step("she opens her things on her new Home: note, address, friend and conversation", async () => {
    await fresh.sees("Everything is here");
    await maya.look("5-everything", fresh.system, { controls: ["#move"] });
    await button(fresh.move, "Open my things").click(WAIT);
    // Her page says that they are here, or Home closed the desktop first and asks her to sign in.
    await until("her things", async () => await maya.page.locator("#home-unlock-person").isVisible()
      || await fresh.move.getByText("Your things are here").isVisible().catch(() => false), 180);
    await comeBack(maya);
    fresh = await moving(maya);
    await fresh.sees("Your things are here");
    await maya.look("6-here", fresh.system, { controls: ["#move"] });
    await maya.close("system");
    const library = await maya.open("library");
    await library.locator("#places button", { hasText: "Documents" }).first().click(WAIT);
    await library.locator("#content .item", { hasText: "note.md" }).waitFor(WAIT);
    await maya.look("7-library", library);
    await maya.close("library");
    const wallet = await maya.open("wallet");
    await until("her address", async () => (await wallet.locator("#wallet-accounts").innerText()).includes(mayaAtBens.wallet));
    await maya.close("wallet");
    const chat = await write(maya, "Sam");
    await shows(chat, BEFORE);
  });

  await step("Sam writes as before and reaches her there", async () => {
    await send(samsChat, AFTER);
    const chat = await maya.window("chat-room");
    await shows(chat, AFTER);
    await send(chat, ANSWER);
    await shows(samsChat, ANSWER);
    await maya.look("8-chat", chat);
  });

  await step("she clears Ben's Home, which looks for what still names her", async () => {
    await old.sees("You are at your new Home");
    await button(old.move, "Clear this Home").click(WAIT);
    await old.sees("go from this Home");
    await button(old.move, "Clear this Home").click(WAIT);
    await old.sees("This Home is cleared");
    await old.move.getByText("What still names you here").click(WAIT);
    await mayaAtBens.look("9-cleared", old.system, { controls: ["#move"] });
    assert.equal(await old.move.getByText("Home found something that it should not have kept.").count(), 0,
      await old.move.innerText());
    // Home says where it still names her. The computer is asked too, and may find nothing that Home did not say.
    const said = await old.move.locator("details li bdi").allInnerTexts();
    await ask("what is left of her", { said });
    const system = await ben.system("account");
    await system.locator("#account-list").waitFor(WAIT);
    await ben.look("10-ben-goes-on", system);
  });

  await step("her new Home hears that Ben's Home is cleared", async () => {
    const { move, system, sees } = await moving(maya);
    await sees("Your old Home was cleared on");
    await maya.look("11-over", system, { controls: ["#move"] });
    assert.equal(await move.getByText("Something went wrong").count(), 0);
  });
});
