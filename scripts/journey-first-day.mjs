#!/usr/bin/env node
// Maya's first day on a new Home, in a real browser and with clicks only: she makes her account, saves her Recovery Kit,
// makes a wallet, finds her own ID and opens every app. Path 21 of scripts/v3-acceptance runs this.
import { readFileSync } from "node:fs";
import { WAIT, ask, assert, installedHomePassphrase, journey, until } from "./lib/journey.mjs";
import { installTestWallet, testWallet } from "./lib/test-wallet.mjs";

const [screens, base, size] = process.argv.slice(2);
assert(screens && base && size, "usage: journey-first-day.mjs <folder for pictures> <Home URL> <desk|phone>");
const KIT_PASSWORD = "a password for the kit";
const APPS = {
  library: "Documents", "chat-room": "Community", wallet: "Addresses", marketplace: "Discover",
};

// She keeps a note in Library and opens it with a double click: Documents shows it.
async function note(maya) {
  const library = await maya.open("library");
  await library.locator("#places button", { hasText: "Documents" }).first().click(WAIT);
  await library.locator("#more-button").click(WAIT);
  const [chosen] = await Promise.all([maya.page.waitForEvent("filechooser", WAIT),
    library.getByText("Upload Here", { exact: true }).click(WAIT)]);
  await chosen.setFiles({ name: "note.md", mimeType: "text/markdown", buffer: Buffer.from("# Shopping\n\nBread and milk.\n") });
  await library.locator("#content .item", { hasText: "note.md" }).dblclick(WAIT);
  const shown = maya.page.locator("#home-v2-frame");
  await shown.getByText("Bread and milk.").waitFor(WAIT);
  await maya.look("6-documents");
  await shown.getByRole("button", { name: "Close" }).click(WAIT);
  await maya.close("library");
}

await journey(screens, async ({ person, step }) => {
  const maya = await person("Maya", base, size);
  await installTestWallet(maya.context, testWallet());
  let setupKey;
  const cookies = async () => (await maya.context.cookies()).filter((one) => one.name.includes("owner-claim") && one.value);

  await step("Home greets a new person in plain words", async () => {
    await maya.arrive();
    await maya.look("1-welcome", maya.page, { controls: ["#home-unlock-name", "#home-unlock-primary"] });
  });

  await step("a name, a passkey and a passphrase make the account", async () => {
    const begun = maya.page.waitForResponse((answer) => answer.url().endsWith("/passkey/register/begin"), WAIT);
    begun.then(async () => { setupKey = (await cookies())[0]?.value; }).catch(() => {});
    const desktop = await maya.signUp();
    assert.equal(await desktop.locator("#toolbar-identity-menu-name").textContent(), "Maya");
    await maya.look("2-setup", desktop, { controls: ["#setup-sheet-recovery"] });
  });

  await step("the key that set Home up is gone from the disk", async () => {
    assert(setupKey, "the first page had no setup key, so nothing shows that it is gone");
    assert.deepEqual(await cookies(), [], "the browser still has the setup key");
    await ask("setup key", { key: setupKey });
  });

  await step("the Recovery Kit is saved with a password", async () => {
    await maya.later();
    const system = await maya.system("security");
    await system.locator("#recovery-password").fill(KIT_PASSWORD, WAIT);
    await maya.look("3-recovery", system, { controls: ["#recovery-download"] });
    const saved = maya.page.waitForEvent("download", WAIT);
    await system.locator("#recovery-download").click(WAIT);
    const text = readFileSync(await (await saved).path(), "utf8");
    const kit = JSON.parse(text);
    assert.equal(kit.schema, "elastos.full-recovery-bundle.package/v1");
    assert(!text.includes(KIT_PASSWORD) && !text.includes(installedHomePassphrase), "the kit says its own password");
    await ask("kit", { kit: text });
    await system.getByText("Store it offline. It includes your Profile.").waitFor(WAIT);
    await maya.close("system");
  });

  await step("a wallet is made without leaving Home", async () => {
    const wallet = await maya.open("wallet");
    await wallet.locator("#wallet-create-cta").click(WAIT);
    await wallet.getByRole("button", { name: /^EVM/ }).click(WAIT);
    await wallet.getByRole("button", { name: "Create", exact: true }).last().click(WAIT);
    await until("the new address", async () => /0x/.test(await wallet.locator("#wallet-accounts").innerText()));
    await maya.look("4-wallet", wallet);
    await maya.close("wallet");
  });

  await step("People shows the person their own ID", async () => {
    const people = await maya.people();
    await people.getByRole("button", { name: "Your Profile", exact: true }).click(WAIT);
    await people.getByRole("button", { name: "Copy", exact: true }).waitFor({ state: "visible", ...WAIT });
    await maya.look("5-own-id", maya.page, { ownId: true, controls: ["#home-v2-frame code"] });
    await maya.closePeople();
  });

  await step("Documents, Library, People, Chat, Assistant, Wallet and Marketplace open", async () => {
    for (const [target, words] of Object.entries(APPS)) {
      const page = await maya.open(target);
      await page.locator(`text="${words}" >> visible=true`).first().waitFor(WAIT);
      await maya.look(`6-${target}`, page);
      await maya.close(target);
    }
    await maya.people();
    await maya.look("6-people", maya.page);
    await maya.closePeople();
    const assistant = await maya.assistant();
    await assistant.getByText("Get a model", { exact: true }).waitFor(WAIT);
    await maya.look("6-assistant", assistant);
    await assistant.locator("#agent-shelf-flip-back").click(WAIT);
    await (await maya.desktop()).locator("#assistant-space").waitFor({ state: "hidden", ...WAIT });
    await note(maya);
  });

  await step("signing in with the person's own wallet", async () => {
    const system = await maya.system("account");
    await system.locator("#wallet-signin-add:not([aria-busy])").click(WAIT);
    const dialog = maya.page.locator(".signin-dialog");
    const hers = dialog.locator(".connection-option", { hasText: "MetaMask" });
    await hers.click(WAIT);
    await dialog.getByRole("button", { name: "Sign message", exact: true }).click(WAIT);
    await dialog.getByRole("button", { name: "Approve with passkey", exact: true }).click(WAIT);
    await dialog.waitFor({ state: "detached", ...WAIT });
    await maya.close("system");
    await maya.signOut();
    // The next day. Nobody was signed in, so Home closed its keys: after the wallet it asks for the passphrase.
    await maya.page.locator("#home-unlock-person").click(WAIT);
    await hers.click(WAIT);
    const desktop = await maya.unlock();
    assert.equal(await desktop.locator("#toolbar-identity-menu-name").textContent(), "Maya", "the wallet opened another account");
  });
});
