#!/usr/bin/env node
// A person uses the sealed Wallet in Home's own page, in a real browser at desktop and phone size: they find their address,
// say no to Home's question, and then look at its recovery key with their passkey, which Home alone shows them. At the desk
// they also connect a wallet of the browser, make, name and choose addresses, and pay, with the mouse and with Enter.
// scripts/v3-acceptance/path-33-wallet-on-the-larger-screen.py starts the installed Home with this person's address in it,
// and calls this.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { installTestWallet, testWallet } from "./lib/test-wallet.mjs";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";
import { contentOf, isDrawn, outside, pressIcon, readyDesktop, runOf, screensOf, shown as drawn } from "./lib/home-place.mjs";

const [base] = process.argv.slice(2);
assert(base, "usage: wallet-large-screen-browser.mjs <Home address>");
const { name, id, key, count } = JSON.parse(readFileSync(0, "utf8")); // from the test, which made the account
const sizes = { desktop: { width: 1440, height: 900 }, phone: { width: 390, height: 844 } };
const wait = { timeout: 60000 };
const TO = `0x${"7a".repeat(20)}`;

let browser;
try {
  browser = await requireProductSmokePlaywright().chromium.launch(productSmokeLaunchOptions());
} catch (error) {
  console.error("BROWSER DID NOT START", error);
  process.exit(1);
}

// Each size is a browser of its own, as a phone is.
async function signIn(size, signCount) {
  const context = await browser.newContext({ viewport: size });
  // Home gives a wallet the text itself, and this stand-in reads hex.
  const wallet = testWallet();
  const asHex = (text) => /^0x[0-9a-f]*$/i.test(text) ? text : `0x${Buffer.from(text).toString("hex")}`;
  await installTestWallet(context, { address: wallet.address, personalSign: (text) => wallet.personalSign(asHex(text)) });
  const page = await context.newPage();
  const cdp = await context.newCDPSession(page);
  await cdp.send("WebAuthn.enable");
  const { authenticatorId } = await cdp.send("WebAuthn.addVirtualAuthenticator", { options: {
    protocol: "ctap2", transport: "internal", hasResidentKey: true,
    hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true,
  } });
  await cdp.send("WebAuthn.addCredential", { authenticatorId, credential: {
    credentialId: id, isResidentCredential: true, rpId: "localhost", privateKey: key, signCount,
    userHandle: Buffer.from(name).toString("base64"),
  } });
  assert((await page.goto(`${base}/home/`)).ok());
  await page.locator("#home-unlock-person").waitFor({ state: "visible", ...wait });
  const signedIn = page.waitForResponse((r) => r.url().endsWith("/api/auth/passkey/authenticate/complete"), wait);
  await page.locator("#home-unlock-person").click();
  assert((await signedIn).ok(), `${name} can sign in`);
  await page.waitForFunction(() => document.body?.dataset.homeStatus === "ready"
    && document.body.dataset.homeAuthority === "signed", null, wait);
  const shell = await readyDesktop(page, wait);
  return { page, shell, wallet };
}

/** Everything that a person does at the desk, each with a real press. */
async function walk(page, shell, frame, wallet) {
  const at = (id) => frame.locator(`[data-id="${id}"]`);
  const press = (label) => frame.getByRole("button", { name: label, exact: true }).first().click();
  const sees = (text) => frame.getByText(text).first().waitFor({ state: "visible", ...wait });
  const gone = (selector) => frame.locator(selector).waitFor({ state: "detached", ...wait });
  const tab = (name) => frame.getByRole("tab", { name }).click();
  const question = page.locator("dialog.home-question");
  const row = (list, text) => at(list).getByRole("option").filter({ hasText: text }).first();
  const keyboardIn = (id) => at(id).locator(":focus").or(frame.locator(`[data-id="${id}"]:focus`)).first().waitFor({ state: "attached", ...wait });

  // A wallet of this browser: one press here, one in Home's question, and its row stands there.
  await tab("Wallets");
  await at("connect.metamask").click();
  await question.getByRole("button", { name: "Connect" }).click();
  await question.waitFor({ state: "detached", ...wait });
  await sees("Your wallet is connected.");
  await row("signers.metamask", `${wallet.address.slice(0, 6)}…${wallet.address.slice(-4)}`).waitFor({ state: "visible", ...wait });

  // One press on a row moves the card. The whole address stands on it.
  await tab("Balance");
  await row("addresses", "MetaMask").click();
  await at("card.address").getByText(wallet.address).waitFor({ state: "visible", ...wait });
  await press("Show the default address");
  await at("card.address").getByText(wallet.address).waitFor({ state: "detached", ...wait });
  await row("addresses", "Back").click();
  await at("card.name").getByText("Back").waitFor({ state: "visible", ...wait });

  // Receive has its address at once, and then the code.
  await press("Receive");
  await at("receive.code").locator("img").waitFor({ state: "visible", ...wait });
  await page.keyboard.press("Escape");
  await gone("dialog[open]");

  // Enter in the field makes the address. What has to be read waits for the person.
  await at("addresses.actions").getByRole("button", { name: "Create" }).click();
  await frame.getByRole("button", { name: "EVM", exact: true }).click();
  await keyboardIn("name");
  await page.keyboard.type("Desk");
  await page.keyboard.press("Enter");
  await sees("Save a new Recovery Kit");
  await at("told").getByRole("button", { name: "Done" }).click();
  await gone("dialog[open]");
  await row("addresses", "Desk").getByTitle("More").click();
  await frame.getByRole("menuitem", { name: "Rename" }).click();
  await keyboardIn("name");
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.type("Drawer");
  await page.keyboard.press("Enter");
  await sees("Drawer renamed.");

  // Money: a wrong amount is said at its field, Back keeps what was typed, a no sends nothing, a yes sends it once.
  await row("addresses", "Back").click();
  await press("Send");
  const coin = at("asset.0");
  const amount = at("send.amount").locator("input");
  await amount.or(coin).first().waitFor({ state: "visible", ...wait });
  if (await coin.isVisible()) await coin.click();
  await keyboardIn("send.amount");
  await page.keyboard.type("1,234");
  await at("send.to").locator("input").fill(TO);
  await page.keyboard.press("Enter");
  await sees("Wallet cannot tell which one you mean.");
  await amount.fill("0,01");
  await page.keyboard.press("Enter");
  await sees("Money you send cannot be called back.");
  await press("Back");
  assert.equal(await at("send.to").locator("input").inputValue(), TO, "Back keeps the address");
  await at("send.to").locator("input").focus();
  await page.keyboard.press("Enter");
  await press("Send 0.01 ETH");
  await question.getByText(TO).first().waitFor({ state: "visible", ...wait });
  await question.getByRole("button", { name: "Cancel" }).click();
  await sees("Nothing was sent.");
  await press("Send 0.01 ETH");
  await question.getByRole("button", { name: "Sign and send" }).click();
  await sees("0.01 ETH went from Back");
  await press("Open Activity");
  await row("activity.rows", `0.01 ETH on Base to ${TO}`).click();
  await at("past.hash").waitFor({ state: "visible", ...wait });
  await page.keyboard.press("Escape");
  await gone("dialog[open]");

  // The settings hold.
  await tab("Settings");
  await at("hidden").click();
  await tab("Balance");
  await sees("••••••");
  await press("Show balances");

  // The connected address goes again, with the passkey.
  await tab("Wallets");
  await at("signers.metamask").getByTitle("Remove").first().click();
  await at("sheet").getByRole("button", { name: "Remove" }).click();
  await question.getByRole("button", { name: "Remove" }).click();
  await sees("removed.");

  // A wallet on a phone: this press opens its window and begins there. Nobody has allowed it yet, so Home asks that question.
  const told = [];
  page.on("request", (request) => {
    if (!request.url().endsWith("/api/apps/home/launch")) return;
    const { target, query } = request.postDataJSON() ?? {};
    if (target === "wallet-walletconnect" && query?.start) told.push({ start: query.start, run: query.open_run });
  });
  await at("connect.walletconnect").click();
  await question.getByRole("heading", { name: "Allow WalletConnect to connect wallets?" }).waitFor({ state: "visible", ...wait });
  await question.getByRole("button", { name: "Allow", exact: true }).waitFor({ state: "visible", ...wait });
  const windows = screensOf(shell, "wallet-walletconnect");
  assert.equal(await windows.count(), 1, "Home draws one window of WalletConnect");
  await windows.waitFor({ state: "visible", ...wait });
  const phone = await contentOf(windows, wait);
  assert(isDrawn(phone), "WalletConnect has no page of its own");
  assert.deepEqual(told, [{ start: '{"start":"1"}', run: await runOf(phone) }], "Home begins it once");
  await question.getByRole("button", { name: "Cancel", exact: true }).click();
  await question.waitFor({ state: "detached", ...wait });
  const state = phone.locator('[data-id="state"]');
  await state.filter({ hasText: /^WalletConnect is off\.$/ }).waitFor({ state: "visible", ...wait });
  await phone.locator('[data-id="connect"]').waitFor({ state: "visible", ...wait });
  assert.equal(await phone.locator('[data-id="square"]').count(), 0, "a no shows no code");
  assert.equal(told.length, 1, "Home begins it once");
}

async function fits(frame, what) {
  const [across] = await outside(frame);
  assert(across <= 1, `${what} does not scroll sideways: ${across}`);
}

async function useWallet({ page, shell, wallet }, size, phone) {
  // On the desktop it stands at the edge, on a phone it fills the screen.
  if (phone) await pressIcon(shell, "wallet", wait);
  else await shell.locator('[data-id="bar.wallet"]').click();
  const holder = screensOf(shell, "wallet").filter({ visible: true }).last();
  await holder.waitFor({ state: "visible", ...wait });
  const frame = await drawn(await contentOf(holder, wait), wait);
  // The app goes on where it was left, also in the next window.
  await frame.getByRole("tab", { name: "Balance" }).click();
  const list = frame.locator('[data-id="addresses"] .s-rows-view');
  await list.getByText("Back", { exact: true }).waitFor({ state: "visible", ...wait });
  await fits(frame, "Wallet");
  const question = page.locator("dialog.home-question");
  const showKey = async () => {
    await list.getByRole("option").filter({ hasText: "Back" }).first().getByTitle("More").click();
    await frame.getByRole("menuitem", { name: "Show recovery key" }).click();
    await question.getByRole("heading", { name: "Show the recovery key?" }).waitFor({ state: "visible", ...wait });
    assert.equal(await frame.locator("dialog[open]").count(), 0, "the window of the app asks nothing itself");
  };
  // Called off, nothing is shown.
  await showKey();
  await page.keyboard.press("Escape");
  await question.waitFor({ state: "detached", ...wait });
  await frame.getByText("You said no.").first().waitFor({ state: "attached", ...wait });
  await showKey();
  const across = await question.evaluate((node) => node.scrollWidth - node.clientWidth);
  assert(across <= 1, `Home's question does not scroll sideways: ${across}`);
  await question.getByRole("button", { name: "Show the key" }).click();
  const secret = question.locator(".home-question-secret");
  await secret.waitFor({ state: "visible", ...wait });
  const shown = JSON.parse(await secret.textContent());
  assert.equal(shown.schema, "elastos.wallet.recovery-key/v1");
  assert.match(shown.private_key_hex, /^(0x)?[0-9a-f]{64}$/);
  assert(!(await screensOf(shell, "wallet").last().evaluate((node) => node.firstElementChild.shadowRoot.innerHTML))
    .includes(shown.private_key_hex), "the app's window has the key");
  for (const other of page.frames().filter((one) => one !== page.mainFrame())) {
    assert(!(await other.content()).includes(shown.private_key_hex), `${new URL(other.url()).pathname} has the key`);
  }
  await question.getByRole("button", { name: "Done" }).click();
  await question.waitFor({ state: "detached", ...wait });
  assert(!(await page.content()).includes(shown.private_key_hex), "nothing of the key stays in Home's page");
  if (!phone) await walk(page, shell, frame, wallet);
  console.log(`PASS Wallet at ${size.width}x${size.height}`);
}

let page;
try {
  for (const [at, [kind, size]] of Object.entries(sizes).entries()) {
    const home = await signIn(size, count + at * 100);
    page = home.page;
    await useWallet(home, size, kind === "phone");
    await page.context().close();
  }
} catch (error) {
  const shown = await page?.locator('[data-rail="wallet"], .window[data-target="wallet"]').first().innerText({ timeout: 5000 }).catch(() => "nothing");
  console.error(`${error.stack.split("\n").slice(0, 9).join(" | ")}`);
  console.error(`Wallet's window showed at ${page?.viewportSize()?.width}: ${shown ?? "no window"}`);
  process.exitCode = 1;
} finally {
  await browser.close();
}
