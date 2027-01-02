// System > Accounts > Move on the real System page in a real browser. Home's answers are stand-ins here; the real ones
// are in elastos-server's gateway_tests/person_move.rs.
import assert from "node:assert/strict";
import { after, before, test } from "node:test";
import { productSmokeLaunchOptions } from "./product-smoke-browser.mjs";
import { chromium, jsonResponse, makeSystemSummary, startSystemFixtureServer } from "./system-uiux-fixture.mjs";

const MOVE = "/api/apps/system/move";
const WHO = { principal_id: "person:local:alma", localhost_root: "localhost://Users/alma" };
const CODE = `elastos-move-1-${"Ab3_".repeat(60)}`;
const LEAVING = {
  parcel: "0123456789abcdef0123456789abcdef", stage: "ready", code: CODE, made_at: 1766600000, files: 1, bytes: 2000,
  apps: [{ name: "Notes", version: "1.2.0", publisher: "did:key:z6Mk", cid: "bafy", allowed: ["read localhost://Documents"] }],
  stays: [{ what: "Your passkey", why: "A passkey works for one Home." }],
  asked_at: null, keys_given: false, arrived_at: null,
};
const ARRIVING = {
  stage: "copying", started_at: 1766600000, problem: null, before: false, cleared: null,
  files: 1200, here: 1000000, all: 4000000, last: false, stays: [], apps: [],
};
const view = (more = {}) => ({ on: true, leaving: null, arriving: null, now: null, problem: null, save_first: false, label: "Move to another Home", ...more });
const changedAnswer = (changed) => {
  const words = "These files are other ones here than on your new Home.";
  return { status: 409, body: { status: "error", code: "changed", error: words, message: words, changed } };
};

// Home's shell, as far as this page needs it: it answers for the passkey and writes down for what.
const SHELL = `
  window.approved = [];
  window.addEventListener("message", (event) => {
    if (event.data?.type !== "elastos.home.passkey-step-up.request/v1") return;
    window.approved.push(event.data);
    event.source.postMessage({ type: "elastos.home.passkey-step-up.result/v1", requestId: event.data.requestId,
      stepUpToken: "approved-" + window.approved.length }, "*");
  });
`;

let browser;
before(async () => { browser = await chromium.launch({ ...productSmokeLaunchOptions(), headless: true }); });
after(() => browser?.close());

// `home.view` is what Home says now, and `home.steps[name]` how it answers a step: a view, or { status, body }.
async function open(t, home, size = { width: 1280, height: 900 }) {
  home.posts = [];
  const server = await startSystemFixtureServer({
    title: "Move", hostScript: SHELL,
    async onApiRequest({ request, response, url }) {
      if (url.pathname === "/api/apps/system/summary") return jsonResponse(response, makeSystemSummary()), true;
      if (url.pathname === "/api/auth/recovery/status" && home.view.on) return jsonResponse(response, WHO), true;
      if (!url.pathname.startsWith(MOVE)) return false;
      if (request.method === "GET") return home.said = home.view, jsonResponse(response, home.view), true;
      const step = url.pathname.slice(MOVE.length + 1);
      let text = "";
      for await (const part of request) text += part;
      const input = JSON.parse(text);
      home.posts.push([step, input]);
      const { status = 200, body } = home.steps[step](input);
      return jsonResponse(response, body, status), true;
    },
  });
  t.after(() => server.close());
  const page = await browser.newPage({ viewport: size });
  t.after(() => page.close());
  const broken = [];
  page.on("pageerror", (error) => broken.push(String(error)));
  await page.goto(`${server.baseUrl}/fixture`);
  const frame = await (await page.waitForSelector("#system-frame")).contentFrame();
  await frame.waitForSelector("#settings-search", { state: "attached" });
  const move = frame.locator("#move");
  return {
    page, frame, move, broken, server,
    press: (name) => move.getByRole("button", { name, exact: true }).click(),
    sees: (text) => move.getByText(text).first().waitFor({ timeout: 10000 }),
    approved: () => page.evaluate(() => window.approved.map(({ operation, request, intent }) => [operation, request ?? intent])),
  };
}

test("a Home without the switch shows nothing of it", async (t) => {
  const home = { view: { on: false } };
  const asked = [];
  const { move, broken, server, page } = await open(t, home);
  page.on("console", (line) => { if (line.type() === "error") asked.push(line.text()); });
  await page.waitForLoadState("networkidle");
  assert.equal(await move.isVisible(), false);
  assert.deepEqual([broken, server.requestFailures, asked], [[], [], []]);
});

test("a person gets ready, brings the code and finishes with the passkey", async (t) => {
  const home = { view: view(), steps: {} };
  const at = await open(t, home);
  await at.sees("Take everything you have here to another Home");
  home.steps.ready = () => ({ body: home.view = view({ now: "ready" }) });
  await at.press("Get ready to move");
  await at.sees("This Home is listing your things.");
  home.view = view({ leaving: LEAVING });
  await at.sees("Your things are ready: 1 file, 2.0 KB");
  assert.equal(await at.move.getByLabel("Move code").inputValue(), CODE);
  await at.move.getByText("What does not come with you").click();
  await at.sees("A passkey works for one Home.");
  // Nobody can finish before the new Home asked for something.
  await at.sees("Your new Home has not asked yet.");
  assert.equal(await at.move.getByRole("button", { name: "Finish the move" }).count(), 0);

  home.view = view({ leaving: { ...LEAVING, asked_at: 1766600500 } });
  await at.press("Finish the move");
  await at.sees("This Home then saves nothing more for you");
  assert.equal(home.posts.length, 1, "one press on Finish only asks");
  home.steps.finish = () => ({ body: home.view = view({ leaving: { ...LEAVING, stage: "finished", code: null, keys_given: true } }) });
  await at.press("Finish the move");
  await at.sees("Go to your new Home now");
  assert.deepEqual(home.posts.map(([step, input]) => [step, input.step_up_token]), [["ready", "approved-1"], ["finish", "approved-2"]]);
  assert.deepEqual(await at.approved(), [
    ["person.move.ready", { principal_id: WHO.principal_id }],
    ["auth.full-recovery-bundle.export", { ...WHO, label: "Move to another Home", download_password: null }],
  ]);

  // The way back asks first and says what is true now.
  await at.press("Stay here");
  await at.sees("Your new Home has your keys already.");
  assert.equal(home.posts.length, 2);
  home.steps.stay = () => ({ body: home.view = view() });
  await at.press("Stay here");
  await at.sees("Take everything you have here to another Home");
  assert.deepEqual(home.posts[2], ["stay", { anyway: true }]);
  assert.deepEqual(at.broken, []);
});

test("a file that only the old Home has is named before anything is cleared", async (t) => {
  const outside = "Documents/<b>late</b>.md";
  const home = { view: view({ leaving: { ...LEAVING, stage: "arrived", code: null, arrived_at: 1766600900 } }) };
  home.steps = {
    clear: ({ changed = [], step_up_token }) => changed.length
      ? { body: { cleared: { files: 1, cleared_at: 1766601000, left: [{ what: "ElastOS/System/Auth/", why: "Home's signed record." }] }, whole: true, home_stays_yours: true } }
      : step_up_token ? { status: 500, body: {} } : changedAnswer([outside]),
  };
  const at = await open(t, home);
  await at.sees("You are at your new Home");
  await at.press("Clear this Home");
  await at.press("Clear this Home");
  await at.sees("These files are other ones here than on your new Home.");
  assert.deepEqual(await at.approved(), [], "no passkey before the person saw the names");
  await at.move.getByText("Files that are different here").click();
  assert.equal(await at.move.locator("bdi").first().textContent(), outside);
  assert.equal(await at.move.locator("bdi b").count(), 0, "a name is shown and not used as a page");
  await at.press("Clear this Home");
  await at.sees("This Home is cleared");
  await at.sees("The Home itself is still yours.");
  assert.deepEqual(await at.approved(), [["person.move.clear", { move: LEAVING.parcel, changed: [outside] }]]);
  assert.deepEqual(home.posts.at(-1), ["clear", { changed: [outside], step_up_token: "approved-1" }]);
});

test("a person brings the code, sees how far it is, and opens their things", async (t) => {
  const home = { view: view(), steps: {} };
  const at = await open(t, home, { width: 390, height: 844 });
  await at.sees("Bring your things here");
  const field = at.move.getByLabel("Move code from your old Home");
  await field.fill("half a code");
  home.steps.bring = () => ({ status: 409, body: { error: "This is not a complete move code. Copy it again from your old Home." } });
  await at.press("Bring my things");
  await at.sees("This is not a complete move code.");
  assert.equal(await field.inputValue(), "half a code", "what was typed stays");
  home.steps.bring = () => ({ body: home.view = view({ arriving: ARRIVING }) });
  await field.fill(CODE);
  await at.press("Bring my things");
  await at.sees("Your things are on their way");
  await at.sees("1.0 MB of 4.0 MB · 25%");
  assert.deepEqual(home.posts.at(-1), ["bring", { code: CODE }]);

  const problem = "Your old Home does not answer. It may be off. This Home goes on asking.";
  home.view = view({ arriving: { ...ARRIVING, problem } });
  await at.sees(problem);
  home.view = view({ arriving: { ...ARRIVING, here: ARRIVING.all }, save_first: true });
  await at.sees("Now finish at your old Home");
  await at.sees("Save the Recovery Kit of the account that you have here now");
  home.view = view({ arriving: { ...ARRIVING, stage: "complete", here: ARRIVING.all, last: true } });
  // Home asks nobody any more here, so the page is opened again as a person would.
  const again = await open(t, home, { width: 390, height: 844 });
  await again.sees("Everything is here: 1,200 files");
  home.steps.open = () => {
    home.view = view({ arriving: { ...ARRIVING, stage: "opening", here: ARRIVING.all, last: true } });
    return { body: { system_token: "system-token-of-alma" } };
  };
  await again.press("Open my things");
  // The words stand there before the press already, so this waits until the page has read that Home is opening.
  for (const end = performance.now() + 10_000; home.said.arriving.stage !== "opening";) {
    assert.ok(performance.now() < end, "the page looks at Home after the press");
    await again.page.waitForTimeout(25);
  }
  await again.sees("Everything is here: 1,200 files");
  home.view = view({ arriving: { ...ARRIVING, stage: "there", here: ARRIVING.all, last: true, before: true } });
  // Home still worked when it answered. The page looks again by itself.
  await again.sees("Your things are here");
  const there = await open(t, home, { width: 390, height: 844 });
  await there.sees("Your things are here");
  await there.sees("This Home had files of yours from before.");
  const wide = await there.frame.evaluate(() => [...document.querySelectorAll("#move *")]
    .filter((node) => node.getBoundingClientRect().right > innerWidth + 1).map((node) => node.outerHTML.slice(0, 80)));
  assert.deepEqual(wide, [], "nothing is cut off on a phone");
  assert.deepEqual([...at.broken, ...again.broken, ...there.broken], []);
});

test("a person comes back to the Home that they left and did not clear", async (t) => {
  const left = { ...LEAVING, stage: "arrived", code: null, arrived_at: 1766600900 };
  const home = { view: view({ leaving: left }), steps: {} };
  const at = await open(t, home, { width: 390, height: 844 });
  await at.sees("You are at your new Home");
  assert.equal(await at.move.getByRole("button", { name: "Clear this Home", exact: true }).count(), 1);
  await at.sees("Come back to this Home");
  home.steps.bring = () => ({ body: home.view = view({ leaving: left, arriving: ARRIVING }) });
  await at.move.getByLabel("Move code from your other Home").fill(CODE);
  await at.press("Bring my things");
  await at.sees("Your things are on their way");
  await at.sees("1.0 MB of 4.0 MB · 25%");
  assert.deepEqual(home.posts, [["bring", { code: CODE }]]);
  assert.equal(await at.move.getByRole("button", { name: "Clear this Home" }).count(), 0, "nothing is cleared on the way back");
  home.view = view({ leaving: left, arriving: { ...ARRIVING, here: ARRIVING.all } });
  await at.sees("Now finish at your other Home");
  home.view = view({ leaving: left, arriving: { ...ARRIVING, stage: "complete", here: ARRIVING.all, last: true } });
  await at.sees("Everything is here: 1,200 files");
  home.steps.open = () => {
    // A stop in the middle of the opening is gone on with here too.
    home.view = view({ leaving: left, arriving: { ...ARRIVING, stage: "opening", here: ARRIVING.all, last: true } });
    return { status: 409, body: { error: "This Home stopped in between. Choose Open again." } };
  };
  await at.press("Open my things");
  await at.sees("This Home stopped in between.");
  home.steps.open = () => {
    home.view = view({ arriving: { ...ARRIVING, stage: "there", here: ARRIVING.all, last: true, before: true } });
    return { body: { system_token: "system-token-of-alma" } };
  };
  await at.press("Open my things");
  await at.sees("Your things are here");
  assert.deepEqual(home.posts.map(([step]) => step), ["bring", "open", "open"]);
  assert.deepEqual(at.broken, []);
});

test("somebody who left still sees that when an earlier arrival here is over", async (t) => {
  const home = { view: view({ leaving: { ...LEAVING, asked_at: 1766600500 }, arriving: { ...ARRIVING, stage: "over" } }), steps: {} };
  const at = await open(t, home);
  await at.sees("Your things are ready: 1 file, 2.0 KB");
  assert.equal(await at.move.getByRole("button", { name: "Bring my things" }).count(), 0);
});
