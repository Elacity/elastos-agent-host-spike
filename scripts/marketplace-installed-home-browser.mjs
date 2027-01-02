#!/usr/bin/env node
// A person in a real browser on their installed Home: create the passkey, set the
// Home passphrase, find the app in Marketplace, install it, approve its publisher, open it, answer its
// question in Inbox, and remove it. Every step is a click a person makes. With
// `update` the publisher offers a newer version meanwhile, and the person
// presses Update before removing the app. With `uses`, also install an app that
// brings a service, say yes to the service in Inbox, use both, and remove the
// service with its app. Path 13 of scripts/v3-acceptance runs this.
import assert from "node:assert/strict";
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { openInstalledApp, openInstalledHomeKeys } from "./ci-installed-home-navigation.mjs";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";
import { CONTENT, contentOf, openScreen, readyDesktop, smallScreen } from "./lib/home-place.mjs";

const [base, about] = process.argv.slice(2);
assert(base && about, "usage: marketplace-installed-home-browser.mjs <Home URL> <{name,key,shown,update?:{shown,waits},uses?}>");
const { name, key, shown, update, uses } = JSON.parse(about);
const shots = process.env.SMOKE_SCREENSHOTS || "";
const { chromium } = requireProductSmokePlaywright();
let browser;
try {
  browser = await chromium.launch({ ...productSmokeLaunchOptions(), headless: true });
} catch (error) {
  console.error("BROWSER DID NOT START", error);
  process.exit(1);
}
const page = await (await browser.newContext({ viewport: { width: 1440, height: 900 } })).newPage();
const wait = { timeout: 60000 };
let step = "start";
const heard = [];
page.on("console", (message) => heard.push(`${message.type()}: ${message.text()}`.slice(0, 200)));
const shot = async (label) => {
  if (!shots) return;
  await page.waitForTimeout(600); // panels fade in
  await page.screenshot({ path: join(shots, `installed-home-${label}.png`) });
};

try {
  step = "create the passkey";
  const cdp = await page.context().newCDPSession(page);
  await cdp.send("WebAuthn.enable");
  await cdp.send("WebAuthn.addVirtualAuthenticator", { options: {
    protocol: "ctap2", transport: "internal", hasResidentKey: true,
    hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true,
  } });
  assert((await page.goto(`${base}/home/`)).ok(), "Home answers");
  await page.locator("#home-unlock-name").fill("Carol", { timeout: 60000 });
  await page.locator("#home-unlock-primary").click();
  await page.waitForFunction(() => document.body?.dataset.homeStatus === "ready"
    && document.body.dataset.homeAuthority === "signed", null, { timeout: 60000 });
  step = "set the Home passphrase";
  await openInstalledHomeKeys(page);
  const shell = await readyDesktop(page, wait);
  // Inbox stands beside the desktop. A press there opens it, and it is an app that Home draws.
  const inboxRail = shell.locator('[data-rail="inbox"][data-shown="true"]');
  const openInbox = async (press) => {
    await press.click();
    const place = inboxRail.locator(CONTENT);
    await place.waitFor({ state: "visible", timeout: 60000 });
    const inbox = await contentOf(place);
    assert.equal(new URL(await place.getAttribute("data-route"), base).searchParams.get("app"), "inbox", "another app stands beside the desktop");
    return inbox;
  };
  // The request that says this. It is read whole before it is answered: Inbox asks once more, with every word of it.
  const answerInInbox = async (inbox, title, words, label) => {
    const request = inbox.getByText(title).filter({ visible: true }).first();
    await request.waitFor({ timeout: 60000 });
    const answer = inbox.getByRole("button", { name: label, exact: true }).filter({ visible: true }).first();
    if (!await answer.isVisible()) await request.click();
    await answer.waitFor({ timeout: 30000 });
    // Inbox gives the reader 700 ms before it takes a press on a new card.
    await page.waitForTimeout(700);
    await answer.click();
    const question = inbox.getByRole("dialog");
    await question.getByText(words).first().waitFor({ timeout: 30000 });
    await page.waitForTimeout(700); // and the same time for the question itself
    await question.getByRole("button", { name: label, exact: true }).click();
    await question.waitFor({ state: "hidden", timeout: 60000 });
  };
  const closeInbox = async () => {
    await shell.locator('[data-id="rail.inbox.close"]').click();
    await inboxRail.waitFor({ state: "hidden", timeout: 15000 });
  };

  step = "find the app in Marketplace";
  const market = await openScreen(shell, "marketplace", { wait });
  const shelf = (list) => market.getByRole("group", { name: list, exact: true });
  // An offer has the name that its publisher gave, and an installed app the title that Home makes of it.
  const called = (one) => one.replaceAll("-", "[- ]");
  const tile = (list, one) => shelf(list).getByRole("option", { name: new RegExp(`^${called(one)}, `, "i") }).first();
  const sheetOf = async (list, one) => {
    await tile(list, one).waitFor({ timeout: 120000 });
    await tile(list, one).click();
    const sheet = market.getByRole("dialog", { name: new RegExp(`^${called(one)}$`, "i") });
    await sheet.waitFor(wait);
    return sheet;
  };
  // Home's own question, never the app's: it says who asks.
  const homeAsks = async (title) => {
    const question = market.getByRole("dialog", { name: title }).and(market.locator(".s-home-sheet"));
    await question.waitFor(wait);
    const text = await question.innerText();
    assert(text.includes("Home asks") && text.includes("“Marketplace” asked for this."), `the question does not say whose it is: ${text}`);
    return question;
  };
  const row = tile("Published by other people", name);
  const detail = await sheetOf("Published by other people", name);
  await detail.getByText("What it asks for").first().waitFor();
  const text = await detail.innerText();
  assert.ok(text.includes("What it asks for") && text.includes(key) && text.includes("New publisher")
    && text.includes('Read and write "note.txt" in its own folder.'), `the details show: ${text}`);
  await shot("1-details");

  step = "install it and approve its publisher";
  await detail.getByRole("button", { name: "Install", exact: true }).click();
  const yes = await homeAsks(new RegExp(`^Install “${name}” `));
  const asked = await yes.innerText();
  assert.ok(asked.includes(key) && asked.includes('Read and write "note.txt" in its own folder.'), `Home's question does not say what the app asks for: ${asked}`);
  await yes.getByRole("button", { name: "Install", exact: true }).click();
  const card = page.locator("#home-publisher-trust-prompt");
  await card.waitFor({ state: "visible", timeout: 60000 });
  assert.ok((await card.innerText()).includes(key), "Home's card shows another key than Marketplace");
  await shot("2-publisher");
  await card.getByRole("button", { name: "Trust publisher" }).click();
  await card.getByText("Publisher approved.").waitFor({ timeout: 60000 });
  await card.getByRole("button", { name: "Close" }).click();
  await market.getByText(`${name} is installed.`).first().waitFor({ timeout: 60000 });
  // Nobody verified this publisher. The person approved a key, and that is what it says.
  const installed = tile("Installed", name);
  await installed.waitFor({ timeout: 60000 });
  const line = await installed.innerText();
  assert.ok(line.split("\n").map((part) => part.trim()).includes(`Publisher you approved · ${key}`), `the installed app says: ${line}`);
  await shot("3-installed");

  // The app stands in a window of its own, and closes with it.
  const app = smallScreen(shell, name);
  const appWindow = shell.locator(`section.window[data-target="${name}"]`);
  const closeApp = async (shownApp, place) => {
    await place.locator('[data-action="close"]').click();
    await shownApp.waitFor({ state: "hidden", timeout: 15000 });
  };
  const toast = shell.locator(".desk-toast");
  const useIt = async (words, pictures, answer) => {
    step = `open it from Marketplace, to see: ${words}`;
    await installed.getByRole("button", { name: "Open", includeHidden: true }).click();
    step = `answer its question ${answer}, to see: ${words}`;
    // Home asks over the app that waits, and the same question waits in Inbox.
    const question = page.locator("#home-app-question");
    await question.waitFor({ state: "visible", timeout: 60000 });
    const asked = await question.locator("h1, p").allInnerTexts();
    assert(asked.join(" ").includes("notes-demo") || asked.join(" ").includes("Notes Demo"), `the question does not say who asks: ${asked}`);
    assert.equal(await question.getByRole("button", { name: "No", exact: true }).count(), 1, "the person cannot say no there");
    await shot(pictures[0]);
    if (answer === "over the app") {
      await question.getByRole("button", { name: "Until the app ends", exact: true }).click();
      await question.waitFor({ state: "hidden", timeout: 30000 });
    } else {
      // Put aside, the question is not answered: the app still waits, and Inbox has it.
      await page.keyboard.press("Escape");
      await question.waitFor({ state: "hidden", timeout: 5000 });
      assert.equal(await app.getByText(words).count(), 0, "the app went on without an answer");
      const inbox = await openInbox(toast.getByRole("button", { name: "Review" }));
      await answerInInbox(inbox, /notes-demo/i, /note\.txt/, "Allow");
      await closeInbox();
      // Opening it again brings the same one forward, and starts no second one.
      const run = await app.getAttribute("data-opening");
      // Its window can stand over Marketplace, so the person goes there first.
      await openInstalledApp(page, "marketplace");
      await installed.getByRole("button", { name: "Open", includeHidden: true }).click();
      await app.waitFor({ state: "visible", timeout: 30000 });
      assert.equal(await app.getAttribute("data-opening"), run, "the app was started a second time");
    }
    await app.getByText(words).first().waitFor({ state: "visible", timeout: 30000 });
    await toast.waitFor({ state: "hidden", timeout: 15000 });
    assert.equal(await app.getAttribute("data-title"), "Notes Demo");
    assert((await appWindow.getAttribute("aria-label") || await appWindow.innerText()).includes("Notes Demo"), "its window has another name");
    await shot(pictures[1]);
    await closeApp(app, appWindow);
  };
  await useIt(shown, ["4-asks", "5-running"], "over the app");

  if (update) {
    step = "see that the publisher has a newer version";
    assert.equal(await row.count(), 0, "Marketplace offers the version that is installed");
    writeFileSync(update.waits, "");
    const press = row.getByRole("button", { name: "Update", exact: true, includeHidden: true });
    await press.waitFor({ state: "attached", timeout: 120000 });
    await shot("5-update");
    step = "press Update";
    await press.click();
    const newer = await homeAsks(new RegExp(`^Update “${name}” `));
    await newer.getByRole("button", { name: "Update", exact: true }).click();
    // The new version is the one that is installed, so nobody offers it any more.
    await row.waitFor({ state: "detached", timeout: 60000 });
    await useIt(update.shown, ["5-asks-again", "5-updated"], "in Inbox");
  }

  step = "remove it in Marketplace";
  const mine = await sheetOf("Installed", name);
  await mine.getByRole("button", { name: "Remove this app", exact: true }).click();
  const goes = await homeAsks(/^Remove “/);
  await page.waitForTimeout(500); // a double-click is no answer to the question
  await goes.getByRole("button", { name: "Remove", exact: true }).click();
  await market.getByText("The app is removed. Your saved data stays on this computer.").first().waitFor({ timeout: 60000 });
  await installed.waitFor({ state: "detached", timeout: 60000 });
  await shot("6-removed");
  let told = "";
  if (uses) {
    step = "install an app that needs a service";
    const offer = await sheetOf("Published by other people", uses.app);
    await offer.getByText("Services it uses").first().waitFor();
    await shot("7-needs-a-service");
    await offer.getByRole("button", { name: "Install", exact: true }).click();
    const both = await homeAsks(new RegExp(`^Install “${uses.app}” `));
    await both.getByRole("button", { name: "Install", exact: true }).click();
    await market.getByText(`${uses.app} is installed. It uses the service ${uses.service}.`).first().waitFor({ timeout: 120000 });
    const service = tile("Services for your apps", uses.service);
    await service.getByText("It waits for your yes in Inbox.").waitFor({ timeout: 30000 });

    step = "say yes to the service in Inbox";
    const asks = await openInbox(shell.locator('[data-id="bar.inbox"]'));
    await shot("8-yes-to-a-service");
    await answerInInbox(asks, new RegExp(uses.service), "it cannot open your files or your keys", "Approve");
    await closeInbox();

    step = "use the service from the app";
    await service.getByText("It runs.").waitFor({ timeout: 60000 });
    await tile("Installed", uses.app).getByRole("button", { name: "Open", includeHidden: true }).click();
    // It asks for each thing that it does with the service, one after the other, over its own screen.
    const question = page.locator("#home-app-question");
    for (const operation of uses.asks) {
      const words = question.getByText(`"${operation}" with the service "${uses.service}"`).first();
      await words.waitFor({ state: "visible", timeout: 30000 });
      await question.getByRole("button", { name: "Until the app ends", exact: true }).click();
      await words.waitFor({ state: "hidden", timeout: 60000 });
    }
    const reader = smallScreen(shell, uses.app);
    await reader.getByText(uses.shown).first().waitFor({ state: "visible", timeout: 60000 });
    await shot("9-uses-the-service");
    await closeApp(reader, shell.locator(`section.window[data-target="${uses.app}"]`));

    step = "remove the service with its app";
    const itsSheet = await sheetOf("Services for your apps", uses.service);
    await itsSheet.getByText("These apps are removed with it").first().waitFor();
    await itsSheet.getByRole("button", { name: "Remove this service", exact: true }).click();
    const last = await homeAsks(`Remove the service “${uses.service}”?`);
    await last.getByText("These apps are removed with it").first().waitFor();
    await last.getByRole("button", { name: "Remove", exact: true }).click();
    // Marketplace names each app that went with it.
    await market.getByText(`The service "${uses.service}" is removed. These apps are removed with it: ${uses.app}. `
      + "Their saved data stays on this computer.").first().waitFor({ timeout: 60000 });
    await service.waitFor({ state: "detached", timeout: 30000 });
    await shot("10-service-removed");
    told = "; installs an app that brings a service, says yes to the service in Inbox, uses both and removes them";
  }
  console.log("finds the app, reads what it asks for, approves its publisher with a passkey, opens it, "
    + `allows its note in Inbox${update ? ", presses Update when a newer version appears, finds the note in it" : ""} and removes it${told}`);
} catch (error) {
  await shot("stopped").catch(() => {});
  // What the open apps show says more than the click that never came.
  const shows = await page.locator(`section.window ${CONTENT}, [data-rail][data-shown="true"] ${CONTENT}`).filter({ visible: true }).allInnerTexts().catch(() => []);
  const texts = shows.map((text) => text.replace(/\s+/g, " ").slice(0, 900));
  // What Home tells the person on its sign-in card is in no console message.
  const card = await page.locator("#home-unlock-status").textContent({ timeout: 5000 }).catch(() => "not readable");
  const over = await page.locator("#home-app-question[open]").allInnerTexts().catch(() => []);
  console.error([`at "${step}": ${String(error).slice(0, 110)}`, `over the desktop: ${over.join(" / ").replace(/\s+/g, " ").slice(0, 500) || "nothing"}`, `Home's sign-in card says: ${card || "nothing"}`, ...texts, ...heard.slice(-6)].join("\n"));
  process.exitCode = 1;
} finally {
  await browser.close();
}
