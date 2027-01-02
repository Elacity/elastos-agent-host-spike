#!/usr/bin/env node
// The other person of the update journey (update-hop-compare.py), with a Home of their own on the published release.
// They make an account in a real browser, accept whoever asks to be a contact, answer every question, and get every
// document whose link they are sent. This ends when the runner writes the file `stop`.
//   update-hop-contact.mjs <address of that Home> <folder for person.json and stop>
import assert from "node:assert/strict";
import { createHash, randomUUID } from "node:crypto";
import { existsSync, renameSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { join } from "node:path";
import { withBrowserLaunchRecovery } from "./lib/browser-launch-recovery.mjs";
import { until } from "./lib/update-hop-kept.mjs";
import { productSmokeLaunchOptions } from "./product-smoke-browser.mjs";

const NAME = "Contact Before Update";
const requests = (value) => !value || typeof value !== "object" ? []
  : typeof value.action_id === "string" && value.action_id.startsWith("contact-accept-request:") ? [value.action_id]
  : Object.values(value).flatMap(requests);

// One look at everything that waits for an answer. `done` says what has one already.
async function answersWhatCame({ ask, received, inbox, chat, done }) {
  for (const action_id of requests(await ask("inbox/summary", inbox))) {
    if (done.accepted.has(action_id)) continue;
    await ask("inbox/actions", inbox, { action_id });
    done.accepted.add(action_id);
  }
  for (const { conversation_id } of (await ask("chat-room/direct/conversations", chat)).conversations) {
    const { messages } = await ask(`chat-room/direct/conversations/${encodeURIComponent(conversation_id)}/messages`, chat);
    for (const { message_id, direction, text } of messages) {
      const [what, id, link] = text.split(" ");
      if (direction !== "incoming" || !["Question", "Document"].includes(what) || done.answered.has(message_id)) continue;
      // What did not arrive is asked for again at the next look. The person who sent it waits only so long.
      const file = what === "Document" && await received({ conversation_id, message_id }, link).catch((error) => console.error(error.message));
      if (what === "Document" && !file) continue;
      const reply = file ? `Received ${id} ${createHash("sha256").update(Buffer.from(file)).digest("hex")}` : text.replace("Question ", "Answer ");
      // An answer whose acknowledgement was lost goes again under its own name, so it arrives once.
      if (!done.named.has(message_id)) done.named.set(message_id, "contact:" + randomUUID());
      await ask("chat-room/direct/messages/send", chat, { request_id: done.named.get(message_id), conversation_id, text: reply });
      done.answered.add(message_id);
    }
  }
}

const require = createRequire(new URL("../elastos/tools/browser-playwright-engine/package.json", import.meta.url));
const { chromium } = withBrowserLaunchRecovery(require("playwright"));
const [base, folder] = process.argv.slice(2);
const executablePath = process.env.ELASTOS_BROWSER_EXECUTABLE || productSmokeLaunchOptions().executablePath;
const browser = await chromium.launch({ headless: true, ...(executablePath ? { executablePath } : {}) });

try {
  const context = await browser.newContext({ serviceWorkers: "block" });
  const page = await context.newPage();
  const cdp = await context.newCDPSession(page);
  await cdp.send("WebAuthn.enable");
  await cdp.send("WebAuthn.addVirtualAuthenticator", { options: { protocol: "ctap2", transport: "internal",
    hasResidentKey: true, hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true } });
  await page.goto(base + "/home/", { waitUntil: "domcontentloaded" });
  await page.locator("#home-unlock-name").fill(NAME, { timeout: 60_000 });
  const registered = page.waitForResponse((response) => response.url().endsWith("/api/auth/passkey/register/complete"));
  await page.locator("#home-unlock-primary").click();
  const { home_token: home } = await (await registered).json();
  assert(home, "the contact could not make an account");

  const ask = async (path, token, body) => {
    const response = await fetch(base + "/api/apps/" + path, {
      method: body === undefined ? "GET" : "POST", redirect: "error", signal: AbortSignal.timeout(30_000),
      headers: { origin: "null", "sec-fetch-site": "cross-site", "content-type": "application/json", "x-elastos-home-token": token },
      ...(body === undefined ? {} : { body: JSON.stringify(body) }) });
    assert(response.ok, `the contact's Home answered ${response.status} to ${path.split("/").slice(0, 2).join("/")}`);
    return response.json();
  };
  const launch = async (target) => {
    const route = await page.evaluate(async ({ target, home }) => {
      const response = await fetch("/api/apps/home/launch", { method: "POST",
        headers: { "content-type": "application/json", "x-elastos-home-token": home },
        body: JSON.stringify({ target, query: { home_origin: location.origin } }) });
      if (!response.ok) throw new Error(`the contact's Home did not open ${target}: ${response.status}`);
      return (await response.json()).route;
    }, { target, home });
    return new URLSearchParams(new URL(route, base).hash.slice(1)).get("home_token");
  };
  const [people, inbox, chat] = [await launch("people"), await launch("inbox"), await launch("chat-room")];
  const profile_id = await until(async () => (await ask("people/summary", people)).profile_id, "the contact has no profile", 60);
  const file = join(folder, "person.json");
  writeFileSync(file + ".tmp", JSON.stringify({ name: NAME, profile_id }), { mode: 0o600 });
  renameSync(file + ".tmp", file);

  // The link of a contact's document, as Home's page opens it from Chat: ask what it is, get it, and read it here.
  const received = (source, uri) => page.evaluate(async ({ source, uri, chat, home }) => {
    const send = async (path, body) => {
      const response = await fetch(path, { method: body ? "POST" : "GET", body: body && JSON.stringify(body),
        headers: { "content-type": "application/json", "x-elastos-home-token": home } });
      if (!response.ok) throw new Error(`the contact's Home answered ${response.status} to ${path.split("/").slice(0, 5).join("/")}`);
      return response;
    };
    const shared = "/api/apps/home/shared-content/";
    const { state, check_id, cid } = await (await send(shared + "check",
      { schema: "elastos.home.shared-content.check/v1", app_token: chat, uri, source })).json();
    if (state !== "local") await send(shared + "get", { check_id });
    return Array.from(new Uint8Array(await (await send(`/content/${cid}`)).arrayBuffer()));
  }, { source, uri, chat, home });
  const done = { accepted: new Set(), answered: new Set(), named: new Map() };
  while (!existsSync(join(folder, "stop"))) {
    // One bad answer of this Home, which is the older release, does not end the contact. The next look asks again.
    await answersWhatCame({ ask, received, inbox, chat, done }).catch((error) => console.error(error.message));
    await new Promise((resolve) => setTimeout(resolve, 2_000));
  }
} finally {
  await browser.close();
}
