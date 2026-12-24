#!/usr/bin/env node
// Maya and a paid app of somebody she does not know, in a real browser and with clicks only: she makes a wallet, finds the
// app in Marketplace, is told that she needs its pass, gets it, installs the app and opens it. The pass is on a chain that
// only the test has. Path 22 of scripts/v3-acceptance runs this and moves the pass.
import { NotConnected, WAIT, ask, assert, journey, until } from "./lib/journey.mjs";

const [screens, base, about] = process.argv.slice(2);
assert(screens && base && about, "usage: journey-paid-app.mjs <folder for pictures> <Home URL> <{name,key}>");
const { name, key } = JSON.parse(about);
const NEEDED = "You need the pass for this app.";

await journey(screens, async ({ person, step }) => {
  const maya = await person("Maya", base, "desk");
  let market, row;
  const detail = () => market.locator("#detail-content");

  await step("another person's paid app is in Marketplace, with what it asks", async () => {
    await maya.arrive();
    await maya.signUp();
    await maya.later();
    const wallet = await maya.open("wallet");
    await wallet.locator("#wallet-create-cta").click(WAIT);
    await wallet.getByRole("button", { name: /^EVM/ }).click(WAIT);
    await wallet.getByRole("button", { name: "Create", exact: true }).last().click(WAIT);
    await wallet.locator("#wallet-receive:enabled").click(WAIT);
    const address = await wallet.locator(".wallet-qr-address").first().innerText(WAIT);
    await ask("wallet", { address });
    await maya.close("wallet");
    // This chain is on an address that Home does not know. The owner allows it, as System offers it.
    const system = await maya.system("models");
    await system.locator("#www-open").click(WAIT);
    await system.locator("#www .system-switch").click(WAIT);
    await system.locator("#www select").selectOption("listed");
    await system.locator("#www-hosts").fill("127.0.0.1");
    await system.locator("#www button").click(WAIT);
    await system.getByText("Web access saved.").waitFor(WAIT);
    await maya.close("system");

    market = await maya.open("marketplace");
    row = market.locator("#found-apps .store-row", { hasText: name });
    await row.waitFor({ timeout: 120000 });
    await row.locator(".store-row-title").click(WAIT);
    await detail().getByText("What it asks for").waitFor(WAIT);
    const text = await detail().innerText();
    assert(text.includes(key) && text.includes("New publisher"), `the details show: ${text}`);
    await maya.look("1-offer", market);
  });

  await step("Marketplace shows a price and sells the pass", async () => {
    const text = await detail().innerText();
    if (!/\bBuy\b|\bPrice\b|\$|USDC|ETH/.test(text)) throw new NotConnected("the offer has no price and no Buy");
    throw new Error("Marketplace sells passes for apps now, and this step does not buy one yet");
  });

  await step("without the pass it is not installed, and Home says why", async () => {
    await detail().getByRole("button", { name: "Install" }).click(WAIT);
    const card = maya.page.locator("#home-publisher-trust-prompt");
    await card.waitFor({ state: "visible", ...WAIT });
    assert((await card.innerText()).includes(key), "Home's card shows another key than Marketplace");
    await card.getByRole("button", { name: "Trust publisher" }).click(WAIT);
    await market.getByText(NEEDED).first().waitFor(WAIT);
    if (await card.isVisible()) await card.getByRole("button", { name: /Close|Not now|Dismiss|Done/ }).first().click();
    await maya.look("2-no-pass", market);
    await ask("not installed", {});
  });

  await step("with the pass it is installed and opens, and the app itself checks the pass", async () => {
    await ask("pass", { held: true });
    if (!await detail().getByRole("button", { name: "Install" }).isVisible()) await row.locator(".store-row-title").click(WAIT);
    await detail().getByRole("button", { name: "Install" }).click(WAIT);
    await market.getByText(`${name} is installed.`).waitFor(WAIT);
    const mine = market.locator(".store-row[data-app^='installed:']").first();
    await mine.getByRole("button", { name: "Open" }).click(WAIT);
    const app = maya.page.locator("#home-v2-frame");
    await app.getByText("paid-content-unlocked").waitFor(WAIT);
    await maya.look("3-open");
    await ask("pass", { held: false });
    await app.getByRole("button", { name: "Check again" }).click(WAIT);
    await app.getByText(/^Locked:/).waitFor(WAIT);
    assert.equal(await app.getByText("paid-content-unlocked").count(), 0, "the app shows what it sells without the pass");
    await ask("pass", { held: true });
    await until("the app to open again", async () => {
      await app.getByRole("button", { name: "Check again" }).click(WAIT);
      return app.getByText("paid-content-unlocked").isVisible();
    });
  });
});
