// A real browser in an installed Home, signed in as its owner with their passkey, for the tests with real clicks that
// scripts/v3-acceptance runs. The Home's address is the first argument; the passkey comes on standard input.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { openInstalledHomeKeys } from "../ci-installed-home-navigation.mjs";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "../product-smoke-browser.mjs";
import { readyDesktop } from "./home-place.mjs";

export const wait = { timeout: 60000 };

/** In the page: the words inside the windows first, for Home draws an app in a tree of its own, and then those around them. */
function wordsOf() {
  const windows = [...document.querySelectorAll("*")].filter((node) => node.shadowRoot && node.checkVisibility());
  const words = (node) => [...node.shadowRoot.children].filter((child) => child.checkVisibility()).map((child) => child.innerText ?? "").join(" ");
  return [...windows.map(words), document.body?.innerText ?? ""];
}

/** Where a walk stopped, and what a person could read then: without it nobody can tell a press that did nothing from one
    that Home answered with other words. A window that is hidden shows nothing. */
export async function stoppedAt(page, step, error, told) {
  const shown = await Promise.all((page?.frames() ?? []).map(async (frame) => {
    const holder = frame.parentFrame() && await frame.frameElement().catch(() => null);
    if (frame.parentFrame() && !await holder?.isVisible().catch(() => false)) return [];
    return frame.evaluate(wordsOf).catch(() => []);
  }));
  // The end of a window has what it said last, so a long one keeps both ends.
  const short = (text) => (text.length > 400 ? `${text.slice(0, 200)} … ${text.slice(-200)}` : text);
  const words = shown.flat().map((text) => short(text.replace(/\s+/g, " ").trim())).filter(Boolean).join(" / ");
  const [first, ...where] = String(error.stack || error).split("\n");
  return `at "${step}": ${first}\nit shows: ${words || "nothing"}\n${[...where, ...told.slice(-12)].join("\n")}`;
}

/** Presses a button that goes away by itself when there is nothing left to do with it, such as Stop when the answer is whole.
    Whether it was pressed. One that stands there and takes no press is a fault, since a person cannot press it either. */
export async function pressWhileThere(button, name, seconds = 30, now = Date.now) {
  for (const until = now() + seconds * 1000; await button.isVisible();) {
    try {
      await button.click({ timeout: 2_000 });
      return true;
    } catch (error) {
      if (error.name !== "TimeoutError") throw error;
      assert(now() < until, `${name} stands there and takes no press for ${seconds} s`);
    }
  }
  return false;
}

/** Runs `clicks({ page, shell, step, shot })` and says where it stopped. `name` begins the name of each picture. */
export async function inInstalledHome(name, clicks) {
  const base = process.argv[2];
  assert(base, `usage: ${process.argv[1]} <Home address>  (the owner's passkey on standard input)`);
  const owner = JSON.parse(readFileSync(0, "utf8"));
  const shots = process.env.SMOKE_SCREENSHOTS || "";
  let browser;
  try {
    browser = await requireProductSmokePlaywright().chromium.launch(productSmokeLaunchOptions());
  } catch (error) {
    console.error("BROWSER DID NOT START", error);
    process.exit(1);
  }
  let at = "start";
  const page = await (await browser.newContext({ viewport: { width: 1440, height: 900 } })).newPage();
  const told = [];
  page.on("console", (message) => told.push(`${message.type()}: ${message.text()}`));
  const step = (what) => { at = what; };
  const shot = async (label) => { if (shots) await page.screenshot({ path: join(shots, `${name}-${label}.png`) }); };
  try {
    step("sign in");
    const shell = await signIn(page, base, owner);
    if (await page.locator("#home-keys").isVisible().catch(() => false)) await openInstalledHomeKeys(page);
    await clicks({ page, shell, step, shot });
  } catch (error) {
    await shot("stopped").catch(() => {});
    console.error(await stoppedAt(page, at, error, told));
    process.exitCode = 1;
  } finally {
    await browser.close();
  }
}

async function signIn(page, base, owner) {
  const cdp = await page.context().newCDPSession(page);
  await cdp.send("WebAuthn.enable");
  const { authenticatorId } = await cdp.send("WebAuthn.addVirtualAuthenticator", { options: {
    protocol: "ctap2", transport: "internal", hasResidentKey: true,
    hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true,
  } });
  await cdp.send("WebAuthn.addCredential", { authenticatorId, credential: {
    credentialId: owner.id, isResidentCredential: true, rpId: "localhost", privateKey: owner.key, signCount: owner.count,
    userHandle: Buffer.from(owner.name).toString("base64"),
  } });
  assert((await page.goto(`${base}/home/`)).ok());
  await page.locator("#home-unlock-person").waitFor({ state: "visible", ...wait });
  await page.locator("#home-unlock-person").click();
  return readyDesktop(page, wait);
}
