import assert from "node:assert/strict";
import test from "node:test";
import { usedText } from "../capsules/home/browser/settings/rights-section.js";
import { chromium, CORS_HEADERS, jsonResponse, makeAppearanceRecord, makeSystemSummary, startSystemFixtureServer, textResponse } from "./system-uiux-fixture.mjs";
import { productSmokeLaunchOptions } from "./product-smoke-browser.mjs";

// System's page "Who may do what". The page is the real one, and the test is
// Home: it makes the list, ends what it is asked to end, and signs passkeys.
const RLO = "‮";
const NOW = Math.floor(Date.now() / 1000);
const kept = (folder, does = "Saves in your ") => ({ says: [does, { name: folder }, " folder", "."], until: "taken_back" });

export function rightsList() {
  return {
    schema: "elastos.rights/v1", lasts: "until_taken_back", can_change: true, unused_days: 90, unread: [],
    rows: [
      { id: "app:1", kind: "app", name: "recipes", outside: true, maker: "ab12-cd34-ef56-7890", rights: [kept("Cooking")], used_at: NOW, can_end: true },
      { id: "app:2", kind: "app", name: "notes", outside: true, maker: "0f0e-0d0c-0b0a-0908", rights: [{ says: ["Keeps its own files."], until: "app_removed" }], can_end: false },
      { id: "app:22", kind: "app", name: "camera-roll", outside: true, maker: "1f1e-1d1c-1b1a-1918", rights: [{ ...kept("Pictures", "Opens your "), until: "app_ends" }, { ...kept("Albums"), until: "one_use" }], can_end: true },
      { id: "service:3", kind: "person", name: "Jonas Berg", outside: true, rights: [{ says: ["Uses your ", { name: "AI model" }, "."], until: "taken_back" }], ends_at: NOW + 3 * 86_400, can_end: true },
      { id: "shared-files", kind: "person", name: "Your contacts", outside: false, rights: [{ says: ["Can open the 2 files you shared."], until: "taken_back" }], can_end: true },
      { id: "hosted:4", kind: "assistant", name: "Assistant", outside: false, icon: "assistant", rights: [{ says: ["Sends what you write to it to ", { name: "OpenRouter" }, "."], until: "taken_back" }], can_end: true },
      { id: "agent:agent-5", kind: "agent", name: "Helper", outside: true, rights: [{ says: ["Works for you, and asks you before each plan."], until: "taken_back" }], can_end: true },
      { id: "browser:t-6", kind: "home_app", name: "Browser", outside: false, icon: "browser", rights: [{ says: ["Opens websites."], until: "taken_back" }], used_at: NOW, can_end: true,
        step_up: { operation: "browser.internet.revoke", request: { grant_id: "t-6" } } },
      { id: "web:wallet", kind: "home_app", name: "Wallet", outside: false, icon: "wallet", rights: [{ says: ["Checks balances and prices."], until: "taken_back" }], can_end: true,
        step_up: { operation: "system.www.set", request: { enabled: true, allowed_hosts: [] } } },
    ],
    refused: [{ id: "no-1", name: "camera", says: ["Opens your ", { name: "Pictures" }, " folder", "."] }],
  };
}

const HOST = `addEventListener("message", (event) => {
  if (event.data?.type !== "elastos.home.passkey-step-up.request/v1") return;
  (window.passkeys ||= []).push({ operation: event.data.operation, request: event.data.request });
  event.source.postMessage({ type: "elastos.home.passkey-step-up.result/v1", requestId: event.data.requestId,
    ...(window.refusePasskey ? { error: "Passkey verification was cancelled." } : { stepUpToken: "signed" }) }, "*");
});`;

export async function openRights(t, home, { width = 1000, height = 760 } = {}) {
  home.asked = [];
  const read = async (request) => { let text = ""; for await (const part of request) text += part; return text ? JSON.parse(text) : null; };
  const server = await startSystemFixtureServer({
    title: "Who may do what", hostScript: HOST,
    async onApiRequest({ request, response, url }) {
      if (url.pathname === "/api/apps/system/summary") { jsonResponse(response, makeSystemSummary(makeAppearanceRecord())); return true; }
      const picture = /^\/apps\/([a-z-]+)\/icons\/icon-64\.png$/.exec(url.pathname);
      if (picture && home.picture) { response.writeHead(200, { ...CORS_HEADERS, "content-type": "image/png" }).end(await home.picture(picture[1])); return true; }
      const mine = url.pathname.startsWith("/api/apps/system/rights") || url.pathname === "/api/apps/system/agents/activate";
      if (!mine) return false;
      const body = await read(request);
      const call = url.pathname.replace("/api/apps/system/", "");
      if (request.method === "POST") home.asked.push({ call, ...body });
      const refusal = home.refuse?.(call, body);
      if (refusal) { textResponse(response, refusal.text, refusal.status); return true; }
      const { list } = home;
      if (call === "rights/take-back") list.rows = list.rows.filter((row) => row.id !== body.id);
      if (call === "agents/activate") list.rows = list.rows.filter((row) => row.id !== `agent:${body.agent_id}`);
      if (call === "rights/allow") list.refused = list.refused.filter((row) => row.id !== body.id);
      if (call === "rights/lasts") list.lasts = body.lasts;
      jsonResponse(response, call === "agents/activate" ? {} : list);
      return true;
    },
  });
  t.after(() => server.close());
  const browser = await chromium.launch({ ...productSmokeLaunchOptions(), headless: true });
  t.after(() => browser.close());
  const page = await browser.newPage({ viewport: { width, height } });
  page.setDefaultTimeout(10_000);
  await page.goto(`${server.baseUrl}/fixture`, { waitUntil: "domcontentloaded" });
  const system = page.frameLocator("iframe");
  await system.locator("#settings-search").waitFor({ state: "attached" });
  // The page's own script comes a moment after the button here. It has bound the button when the person's colours are on the page: from then on one press opens the list.
  await system.locator("html[data-el-accent]").waitFor({ state: "attached" });
  if (width < 700) await system.locator("[data-el-drawer-toggle]").first().click();
  await system.locator('.settings-sidebar-item[data-settings="permissions"]').click();
  const section = system.locator("#rights");
  return {
    page, section, said: section.locator("[data-rights=status]"),
    row: (name) => section.locator("[data-rights=list] .rights-row").filter({ hasText: name }),
    rows: () => section.locator("[data-rights=list] .rights-row"),
    press: (name) => section.getByRole("button", { name, exact: true }),
  };
}

test("everybody and every app stand in one list, with one sentence and one press", async (t) => {
  const home = { list: rightsList() };
  const { rows, row, press, section, page } = await openRights(t, home);
  await rows().first().waitFor();
  assert.equal(await rows().count(), 9);
  const words = async (name) => (await row(name).innerText()).replace(/\s+/g, " ");
  assert.equal(await words("recipes"), "R recipes Saves in your Cooking folder. Used today. Take back");
  // What belongs to the app itself has no button that would do nothing.
  assert.equal(await words("notes"), "N notes Keeps its own files. They go with the app.");
  assert.equal(await words("camera-roll"),
    "C camera-roll Opens your Pictures folder. Until the app ends. Saves in your Albums folder. For one use. Take back");
  assert.match(await words("Jonas Berg"), /^JB Jonas Berg Uses your AI model\. Until \d+ \w+ \d{4}\. Take back$/);
  assert.equal(await words("Browser"), "Browser Opens websites. Used today. Turn off");
  assert.equal(await press("Take back: recipes").count(), 1, "a screen reader hears whose it is");
  assert.equal(await section.getByText("Not used for three months?").count(), 1);

  await press("Take back: recipes").click();
  await section.getByText("recipes: taken back.").waitFor();
  assert.equal(await rows().count(), 8);
  assert.deepEqual(home.asked, [{ call: "rights/take-back", id: "app:1" }], "no passkey and no second question");
  const focused = section.locator(":focus");
  assert.equal(await focused.getAttribute("aria-label"), "Take back: camera-roll");

  // What needed a passkey needs it here, for exactly the request of this line.
  await press("Turn off: Browser").click();
  await section.getByText("Browser: turned off.").waitFor();
  assert.deepEqual(home.asked.at(-1), { call: "rights/take-back", id: "browser:t-6", step_up_token: "signed" });
  assert.deepEqual(await page.evaluate(() => window.passkeys), [{ operation: "browser.internet.revoke", request: { grant_id: "t-6" } }]);
  await press("Take back: Helper").click();
  await section.getByText("Helper: taken back.").waitFor();
  assert.deepEqual(home.asked.at(-1), { call: "agents/activate", agent_id: "agent-5", active: false });
  await press("Take back: Your contacts").click();
  await section.getByText("Copies that others have already stay with them.").waitFor();
});

test("a cancelled passkey and a refusal change nothing", async (t) => {
  const home = { list: rightsList() };
  const { rows, press, section, page } = await openRights(t, home);
  await rows().first().waitFor();
  await page.evaluate(() => { window.refusePasskey = true; });
  await press("Turn off: Wallet").click();
  await section.getByText("Home did not change this. Try again.").waitFor();
  assert.deepEqual(home.asked, []);
  assert.equal(await rows().count(), 9);
  home.refuse = () => ({ status: 409, text: "This changed meanwhile. Look at the list again." });
  await press("Take back: recipes").click();
  await section.getByText("This changed meanwhile. Look at the list again.").waitFor();
  assert.equal(await rows().count(), 9);
  assert.equal(await press("Take back: recipes").isDisabled(), false);
  const focused = () => section.locator(":focus").getAttribute("aria-label");
  assert.equal(await focused(), "Take back: recipes", "the keyboard stays where it was");

  // A part can have ended before the refusal: the page shows what is so now.
  home.refuse = (call) => {
    if (call !== "rights/take-back") return null;
    home.list.rows = home.list.rows.filter((row) => row.id !== "app:22");
    return { status: 500, text: "Home could not end everything. Try again." };
  };
  await press("Take back: camera-roll").click();
  await press("Take back: camera-roll").waitFor({ state: "detached" });
  await section.getByText("Home could not end everything. Try again.").waitFor();
  assert.equal(await rows().count(), 8);
});

test("a no stands there too, and can be changed", async (t) => {
  const home = { list: rightsList() };
  let passkeyNeeded = true;
  home.refuse = (call, body) => (call === "rights/allow" && passkeyNeeded && !body.step_up_token ? { status: 403, text: "fresh passkey approval required" } : null);
  const { rows, press, section, page } = await openRights(t, home);
  await rows().first().waitFor();
  await press("Allow after all: camera").click();
  await section.getByText("camera: allowed.").waitFor();
  assert.deepEqual(home.asked.at(-1), { call: "rights/allow", id: "no-1", step_up_token: "signed" });
  assert.deepEqual(await page.evaluate(() => window.passkeys), [{ operation: "system.answers.allow", request: { id: "no-1" } }]);
  assert.equal(await section.getByRole("heading", { name: "You said no" }).isVisible(), false);
});

test("the owner chooses how long an answer counts, and today's form is the shorter one", async (t) => {
  const home = { list: { ...rightsList(), lasts: "app_run" } };
  const { rows, section, page } = await openRights(t, home);
  await rows().first().waitFor();
  const choice = (name) => section.getByRole("radio", { name });
  assert.equal(await choice("Until the app ends").getAttribute("aria-checked"), "true");
  assert.equal(await section.getByText("Not used for three months?").count(), 0, "nothing lasts, so nothing ends by itself");
  await choice("Until you change it here").click();
  await section.getByText("From now on Home can keep your answers.").waitFor();
  assert.deepEqual(home.asked, [{ call: "rights/lasts", lasts: "until_taken_back", step_up_token: "signed" }]);
  assert.deepEqual(await page.evaluate(() => window.passkeys), [{ operation: "system.answers.last", request: { lasts: "until_taken_back" } }]);
  await choice("Until the app ends").click();
  await section.getByText("The answers it kept have ended.").waitFor();
  assert.deepEqual(home.asked.at(-1), { call: "rights/lasts", lasts: "app_run" }, "the shorter form needs no passkey");
});

test("a list that Home could not read in full says so, and names from outside stay names", async (t) => {
  const home = { list: { ...rightsList(), unread: ["apps", "files"], can_change: false, rows: [
    { id: "app:9", kind: "app", name: `n${RLO}otes`, outside: true, rights: [kept(`C${RLO}ooking`)], can_end: true },
  ] } };
  const { rows, said, section, press } = await openRights(t, home, { width: 390, height: 844 });
  await rows().first().waitFor();
  assert.equal(await said.innerText(), "Home cannot show everything now. Missing: the apps that run now, the files you share.");
  assert.equal((await rows().first().innerText()).includes(RLO), false);
  assert.equal(await rows().first().locator("bdi").count(), 2);
  assert.equal(await section.getByRole("radiogroup").count(), 0, "only the owner chooses for this Home");
  const box = await rows().first().boundingBox();
  assert.ok(box.x >= 0 && box.x + box.width <= 390, JSON.stringify(box));
  home.list = { ...rightsList(), rows: [], refused: [] };
  await press("Try again").click();
  await section.getByText("Nobody and nothing.").waitFor();
});

test("who signed in with a wallet reads how to see their agents, and still hears what a press did", async (t) => {
  const missing = "Home cannot show everything now. Missing: your agents (sign in with your passkey to see them).";
  const home = { list: { ...rightsList(), unread: ["agents_passkey"] } };
  const { rows, said, press } = await openRights(t, home);
  await rows().first().waitFor();
  assert.equal(await said.innerText(), missing);
  assert.equal(await press("Try again").count(), 0, "another look shows no more");
  await press("Take back: recipes").click();
  await rows().filter({ hasText: "recipes" }).waitFor({ state: "detached" });
  assert.equal(await said.innerText(), `recipes: taken back. ${missing}`);
  home.list = { ...rightsList(), unread: ["agents_passkey", "agents", "browser", "walletconnect", "community"] };
  await press("Take back: Jonas Berg").click();
  await press("Try again").waitFor();
  assert.match(await said.innerText(),
    /your agents, whether Browser opens websites, whether WalletConnect connects, how Community shows you\.$/);
});

test("while Home cannot read the answers, it states no choice of the owner", async (t) => {
  const home = { list: rightsList() };
  const { rows, section, press } = await openRights(t, home);
  await rows().first().waitFor();
  const choices = section.getByRole("radio");
  assert.equal(await choices.count(), 2);
  // The answers become unreadable while the page is open.
  home.refuse = (call) => {
    if (call !== "rights/lasts") return null;
    home.list = { ...home.list, lasts: null, unread: ["answers"] };
    return { status: 500, text: "Home cannot read what you answered your apps before, so it changed nothing." };
  };
  await choices.first().click();
  await press("Try again").waitFor();
  await section.getByText("so it changed nothing.").waitFor();
  assert.equal(await choices.count(), 0, "neither form is stated");
  assert.equal(await section.locator(":focus").getAttribute("data-rights"), "retry", "the keyboard is not lost");
  home.list = { ...rightsList(), lasts: "until_taken_back" };
  await press("Try again").click();
  await choices.first().waitFor();
  assert.equal(await section.getByRole("radio", { checked: true }).getAttribute("data-lasts"), "until_taken_back");
});

test("the keyboard never goes to a button that is not there", async (t) => {
  const home = { list: rightsList() };
  const { rows, section } = await openRights(t, home);
  await rows().first().waitFor();
  // Somebody else owns this Home now, so the choice is gone with the refusal.
  home.refuse = (call) => {
    if (call !== "rights/lasts") return null;
    home.list = { ...home.list, can_change: false };
    return { status: 403, text: "Only the owner chooses this." };
  };
  const choices = section.getByRole("radio");
  await choices.first().click();
  await choices.first().waitFor({ state: "detached" });
  await section.getByText("Only the owner chooses this.").waitFor();
  assert.equal(await section.locator("h1:focus").count(), 1);
});

test("the last use is a day, not a code", () => {
  const now = new Date(2026, 11, 24, 12).getTime() / 1000;
  assert.equal(usedText(now - 60, now), "Used today.");
  assert.equal(usedText(now - 86_400, now), "Used yesterday.");
  assert.equal(usedText(new Date(2026, 9, 3).getTime() / 1000, now), "Last used on 3 October.");
  assert.equal(usedText(new Date(2025, 9, 3).getTime() / 1000, now), "Last used on 3 October 2025.");
  assert.equal(usedText(undefined, now), "");
});
