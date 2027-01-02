#!/usr/bin/env node
// Maya's first day on a new Home, in a real browser and with clicks only: she makes her account, saves her Recovery Kit,
// makes a wallet, finds her own ID and opens every app. Path 21 of scripts/v3-acceptance runs this.
import { readFileSync } from "node:fs";
import { WAIT, ask, assert, copyProfileId, firstModel, installedHomePassphrase, journey, until } from "./lib/journey.mjs";
import { runOf } from "./lib/home-place.mjs";
import { pressTopPageControl } from "./lib/home-top-page-press.mjs";
import { installTestWallet, testWallet } from "./lib/test-wallet.mjs";
import { BROWSER_MACHINES } from "./lib/update-hop-kept.mjs";
import { buildStoredZip } from "../capsules/elacity-reader/browser/zip-fixture.test-helper.mjs";

const [folder, base, scenario] = process.argv.slice(2);
assert(folder && base && /^(extras|home)-(desk|phone)$/.test(scenario),
  "usage: journey-first-day.mjs <folder for pictures> <Home URL> <extras|home>-<desk|phone>");
const [mode, size] = scenario.split("-");
const screens = mode === "home" ? folder : `${folder}/extras`;
const KIT_PASSWORD = "a password for the kit";
// Path 21 looks at the worker of an app while she has its screen open: a window can end with the browser.
const worker = (app, run) => ask("app worker", { app, run });
const APPS = {
  library: '"Documents"', wallet: '"Addresses"', marketplace: '"Discover"',
  "chat-room": /^(Community|On this Home)$/, // a Home without Community has a room of its own
};

// What every Home has. An empty list of icons is no proof that all of them open.
const ALWAYS = ["chat-room", "inbox", "library", "marketplace", "people", "wallet",
  "media-viewer", "gba-emulator", "gba-nonogram"];
// Linux on Intel has no engine for Browser. The sealed Browser of a release opens there and can use another Home's
// engine, so its icon stands on the desktop there too, and the press below shows that it opens.
const HAS_BROWSER = [...BROWSER_MACHINES, "linux-x64"].includes(`${process.platform}-${process.arch}`);

// Documents has no icon, because it opens a file. Marketplace offers to open every installed app: then Documents shows
// what is open, and without a document it says how to come to one.
async function documents(maya, words) {
  const market = await maya.open("marketplace");
  const row = market.getByRole("group", { name: "Viewers", exact: true }).getByRole("option", { name: /^Documents\b/ }).first();
  await row.getByRole("button", { name: "Open", exact: true, includeHidden: true }).click(WAIT);
  const shown = await maya.smallScreen("documents");
  await shown.getByText(words).waitFor(WAIT);
  await maya.look(`6-documents-itself-${words.split(" ")[0].toLowerCase()}`, await maya.desktop());
  await maya.close("documents");
  await shown.waitFor({ state: "hidden", ...WAIT });
  await maya.close("marketplace");
}

const NOTE = { name: "note.md", mimeType: "text/markdown", buffer: Buffer.from("# Shopping\n\nBread and milk.\n") };
const BOOK = { name: "Story.epub", mimeType: "application/epub+zip", buffer: Buffer.from(buildStoredZip({
  mimetype: "application/epub+zip",
  "META-INF/container.xml": '<container><rootfiles><rootfile full-path="book.opf"'
    + ' media-type="application/oebps-package+xml"/></rootfiles></container>',
  "book.opf": '<package><manifest><item id="a" href="a.xhtml" media-type="application/xhtml+xml"/></manifest>'
    + '<spine><itemref idref="a"/></spine></package>',
  "a.xhtml": "<html><body><h1>One</h1><p>It was a quiet morning.</p></body></html>",
})) };

// She keeps a file in Library and opens it with a double click: `app` shows it, with these words of it.
async function keepAndOpen(maya, file, app, words) {
  const library = await maya.open("library");
  // On a narrow screen Library shows her places on a page of their own, and one button leads there.
  const places = library.getByRole("button", { name: "Places", exact: true });
  const folder = library.getByRole("option", { name: /^Documents\b/ }).first();
  await places.or(folder).first().waitFor(WAIT);
  if (await places.isVisible()) await places.click(WAIT);
  await folder.click(WAIT);
  await library.getByRole("button", { name: /^Add( photos and files)?$/ }).first().click(WAIT);
  const [chosen] = await Promise.all([maya.page.waitForEvent("filechooser", WAIT),
    library.getByRole("button", { name: "From this device…", exact: true }).click(WAIT)]);
  await chosen.setFiles(file);
  await library.getByRole("row", { name: new RegExp(`^${file.name.replace(".", "\\.")}`) }).first().dblclick(WAIT);
  // The desktop draws Documents itself. Media Viewer has the larger screen, in a frame of its own.
  const shown = app === "documents" ? await maya.smallScreen(app) : await maya.window(app, { screen: true });
  await shown.getByText(words).waitFor(WAIT);
  await maya.look(`6-${app}`, await maya.desktop());
  await maya.close(app);
  await maya.close("library");
}

// Wallet shows all of her first address, since a short one can look like another. The rest of the page stays plain.
async function lookAtWallet(maya, label, wallet) {
  const [whole] = (await wallet.locator('[data-id="card.address"]').innerText(WAIT)).match(/0x[0-9a-fA-F]{40}/) || [];
  assert(whole, "the card does not show all of her address");
  await maya.look(label, wallet, { controls: ['[data-id="copied"]'], whole });
}

await journey(screens, async ({ person, step }) => {
  const maya = await person("Maya", base, size);
  const checkName = async desktop => {
    const button = desktop.locator('[data-id="bar.home"]');
    await button.click(WAIT);
    const menu = desktop.locator('[data-panel="home-menu"]');
    assert.equal(await menu.locator('[data-kind="heading"] .desk-cell-label').textContent(WAIT), "Maya");
    await button.click(WAIT);
    await menu.waitFor({ state: "hidden", ...WAIT });
  };
  await installTestWallet(maya.context, testWallet());
  let setupKey;
  const launches = [];
  const cookies = async () => (await maya.context.cookies()).filter((one) => one.name.includes("owner-claim") && one.value);

  await step("Home greets a new person in plain words", async () => {
    await maya.arrive();
    await maya.look("1-welcome", maya.page, { controls: ["#home-unlock-name", "#home-unlock-primary"] });
  });

  await step("a name, a passkey and a passphrase make the account", async () => {
    const begun = maya.page.waitForResponse((answer) => answer.url().endsWith("/passkey/register/begin"), WAIT);
    begun.then(async () => { setupKey = (await cookies())[0]?.value; }).catch(() => {});
    // Home loads the desktop once more while the first steps end. The last launch is the one that she sees.
    // Each answer is read when it comes: a browser does not keep it for long.
    maya.page.on("response", (answer) => {
      if (new URL(answer.url()).pathname !== "/api/apps/home/launch" || answer.request().postDataJSON()?.target !== "home-desk") return;
      const at = launches.push(null) - 1;
      answer.json().then((launched) => { launches[at] = launched; }, () => {});
    });
    const desktop = await maya.signUp();
    await maya.look("2-setup", desktop, { controls: ['[data-id="wish.around"]'] });
  });

  await step("Home opens the installed desktop and runs its sealed view in its worker", async () => {
    const desktop = await maya.desktop();
    assert.equal(desktop.parentFrame(), null, "the desktop stands in Home's own page");
    const view = await until("the launch of the desktop that she sees", () => launches.at(-1));
    assert.equal(view.attach_kind, "component");
    assert.equal(view.launch_status, "launched");
    assert.equal(view.capsule_id, "home-desk");
    assert(view.opening);
    await ask("desktop worker", { opening: view.opening });
  });

  await step("the key that set Home up is gone from the disk", async () => {
    assert(setupKey, "the first page had no setup key, so nothing shows that it is gone");
    assert.deepEqual(await cookies(), [], "the browser still has the setup key");
    await ask("setup key", { key: setupKey });
  });

  await step("the Recovery Kit is saved with a password", async () => {
    const desktop = await maya.later();
    await checkName(desktop);
    const system = await maya.system("security");
    for (const field of ["#recovery-password", "#recovery-password-repeat"]) await system.locator(field).fill(KIT_PASSWORD, WAIT);
    await maya.look("3-recovery", system, { controls: ["#recovery-download"] });
    const saved = maya.page.waitForEvent("download", WAIT);
    await system.locator("#recovery-download").click(WAIT);
    const text = readFileSync(await (await saved).path(), "utf8");
    const kit = JSON.parse(text);
    assert.equal(kit.schema, "elastos.full-recovery-bundle.package/v1");
    assert(!text.includes(KIT_PASSWORD) && !text.includes(installedHomePassphrase), "the kit says its own password");
    await ask("kit", { kit: text });
    // Home cannot see that the browser kept the file, so she says so.
    await system.locator("#recovery-have-file").click(WAIT);
    await system.getByText("Store it offline. It includes your Profile.").waitFor(WAIT);
    await maya.close("system");
  });

  await step("a wallet is made without leaving Home", async () => {
    const wallet = await maya.open("wallet");
    // Home made her first address when she set her passphrase. She makes a second one herself.
    const at = (id) => wallet.locator(`[data-id="${id}"]`);
    const addresses = at("addresses").getByRole("option");
    const shown = async (many) => (await addresses.allInnerTexts()).filter((text) => /0x/.test(text)).length === many;
    await until("the address that Home made", () => shown(1));
    await at("create").click(WAIT);
    await wallet.getByText("Your passkey protects both.").waitFor(WAIT);
    await at("create.evm").click(WAIT);
    await wallet.getByRole("textbox", { name: "Name" }).fill("Shopping", WAIT);
    await maya.page.keyboard.press("Enter");
    await wallet.getByText("A Recovery Kit you saved before does not hold this address.").waitFor(WAIT);
    await maya.page.keyboard.press("Escape");
    await until("the new address", () => shown(2));
    assert.equal(await addresses.filter({ hasText: "Shopping" }).count(), 1, "her new address has another name");
    await lookAtWallet(maya, "4-wallet", wallet);
    await maya.close("wallet");
  });

  // Before she has any file: an icon that only works with one is found here.
  await step("every app on the desktop opens from its icon", async () => {
    const icons = await maya.icons();
    assert.deepEqual(ALWAYS.filter((target) => !icons.includes(target)), [], `icons are missing: she sees ${icons}`);
    assert.equal(icons.includes("gba-second"), mode === "extras", "the second game of the tests belongs only to the extra fixture");
    assert.equal(icons.includes("browser"), HAS_BROWSER, `Browser's icon belongs only where Browser can open: ${icons}`);
    assert(!icons.includes("demo"), "Home offers an app that only shows something made up");
    assert(!icons.includes("documents"), "Documents has an icon, and it opens nothing by itself");
    const menu = await maya.menu();
    assert(menu.includes("About ElastOS"), `the menu was not open: ${menu}`);
    assert.deepEqual(menu.filter((name) => /versions|approval/i.test(name)), [], "the menu offers what only shows made-up rows");
    const closed = [];
    for (const target of icons) {
      const why = await maya.tryIcon(target);
      if (why) closed.push(`${target}: ${why}`);
    }
    assert.deepEqual(closed, [], `${closed.length} of ${icons.length} icons do not open: ${closed.join("; ")}`);
    return `${icons.length} icons: ${icons.join(", ")}`;
  });

  await step("People hides the Profile ID and copies it on request", async () => {
    const people = await maya.people();
    await maya.context.grantPermissions(["clipboard-read", "clipboard-write"], { origin: base });
    const view = await maya.desktop();
    await copyProfileId(maya.page, people, () => maya.look("5-own-id", view, { controls: ['section.window[data-target="people"] [data-id="me.id.copy"]'] }));
    await maya.closePeople();
  });

  await step("Documents, Library, People, Chat, Assistant, Wallet and Marketplace open", async () => {
    for (const [target, words] of Object.entries(APPS)) {
      const page = await maya.open(target);
      await page.locator(`text=${words} >> visible=true`).first().waitFor(WAIT);
      await worker(target, await runOf(page));
      if (target === "wallet") await lookAtWallet(maya, "6-wallet", page);
      else await maya.look(`6-${target}`, page);
      await maya.close(target);
    }
    const people = await maya.people();
    await worker("people", await runOf(people));
    await maya.look("6-people", await maya.desktop());
    await maya.closePeople();
    const assistant = await maya.assistant();
    const { here } = await ask("models", {});
    await assistant.getByText(firstModel(here), { exact: true }).first().waitFor(WAIT);
    await assistant.getByRole("button", { name: "Get a model", exact: true }).waitFor(WAIT);
    await worker("assistant", await runOf(assistant));
    await maya.look("6-assistant", assistant);
    await maya.leaveRoom();
    await worker("inbox", await runOf(await maya.inbox()));
    await maya.closeInbox();
    await documents(maya, "No document is open");
    await keepAndOpen(maya, NOTE, "documents", "Bread and milk.");
    await documents(maya, "Bread and milk.");
  });

  await step("a book of her own opens from Library in Media Viewer", async () => {
    await keepAndOpen(maya, BOOK, "media-viewer", "It was a quiet morning.");
  });

  await step("signing in with the person's own wallet", async () => {
    const system = await maya.system("account");
    await system.locator("#wallet-signin-add:not([aria-busy])").click(WAIT);
    const dialog = maya.page.locator(".signin-dialog");
    const hers = dialog.locator(".connection-option", { hasText: "MetaMask" });
    // Home draws this over System, which would take a press that comes before it.
    await pressTopPageControl(hers, WAIT);
    await dialog.getByRole("button", { name: "Sign message", exact: true }).click(WAIT);
    await dialog.getByRole("button", { name: "Approve with passkey", exact: true }).click(WAIT);
    await dialog.waitFor({ state: "detached", ...WAIT });
    await maya.close("system");
    await maya.signOut();
    // The next day. Nobody was signed in, so Home closed its keys: after the wallet it asks for the passphrase.
    await maya.page.locator("#home-unlock-person").click(WAIT);
    await pressTopPageControl(hers, WAIT);
    // The question for the passphrase stands behind the wallet's window already. What is typed before that has gone is lost.
    await dialog.waitFor({ state: "detached", ...WAIT });
    const desktop = await maya.unlock();
    await checkName(desktop);
  });
});
