// A release can leave parts of Home out (docs/TEST_RELEASE.md). Its pages then show no way to them. The official
// release names none, and each page here is opened both ways.
import { pageFolder } from "./lib/app-page-folder.mjs";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { extname } from "node:path";
import test from "node:test";
import { chromium, jsonResponse, makeAppearanceRecord, makeSystemSummary, startSystemFixtureServer } from "./system-uiux-fixture.mjs";

const LEFT_OUT = ["browser", "people", "models", "paid-content", "updates"];
// Every line that a person could read in any drawn frame of an app, from the first one on.
const watchFrames = (page) => page.addInitScript(() => {
  window.drawnLines = new Set();
  const look = () => {
    for (const line of document.body?.innerText.split("\n") || []) if (line.trim()) window.drawnLines.add(line.trim());
    requestAnimationFrame(look);
  };
  requestAnimationFrame(look);
});
const drawn = async (frame) => {
  await frame.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
  return frame.evaluate(() => [...window.drawnLines]);
};
const shown = (locators) => locators.evaluateAll((nodes) => nodes.filter((node) => node.checkVisibility()).map((node) => node.textContent.trim()));

test("System shows no sharing, no connection and no models of its own where the release has none", async (t) => {
  let leftOut = null;
  const server = await startSystemFixtureServer({ title: "System", hostScript: "", async onApiRequest({ response, url }) {
    if (url.pathname === "/api/apps/system/connection" && leftOut) {
      jsonResponse(response, { error: "This version of Home does not connect to other people's Homes." }, 404);
      return true;
    }
    if (url.pathname !== "/api/apps/system/summary") return false;
    const summary = makeSystemSummary(makeAppearanceRecord());
    summary.source = { configured: true, name: "default", channel: leftOut ? "elacity-test" : "stable", mode: "release",
      installed_version: "3.0.0", update_checks_allowed: true };
    if (leftOut) summary.left_out = leftOut;
    jsonResponse(response, summary);
    return true;
  } });
  t.after(() => server.close());
  const browser = await chromium.launch({ headless: true });
  t.after(() => browser.close());
  const page = await browser.newPage({ viewport: { width: 1100, height: 800 } });
  page.setDefaultTimeout(8000);
  async function open(settings) {
    await page.goto(`${server.baseUrl}/fixture?settings=${settings}`);
    const frame = await (await page.waitForSelector("#system-frame")).contentFrame();
    await frame.waitForFunction(() => document.querySelector('[data-field="source-installed-version"]').textContent === "3.0.0"
      && !document.querySelector('.settings-sidebar-item[data-settings="agents"]').hidden);
    return frame;
  }
  const sections = (frame) => shown(frame.locator(".settings-sidebar-item"));
  const opened = (frame) => frame.locator(".settings-content").evaluateAll((pages) => pages.filter((page) => page.checkVisibility()).map((page) => page.dataset.settings));

  let frame = await open("about");
  assert.deepEqual(await sections(frame), ["Accounts", "Appearance", "Shell", "Security", "Permissions", "Models", "Storage", "Sharing", "Agents", "About"]);
  await frame.locator("#connection").waitFor();
  assert.match(await frame.locator('[data-field="source-policy"]').textContent(), /^Home installs only updates signed/);
  await frame.locator('[data-settings="models"].settings-sidebar-item').click();
  await frame.locator("#local-models").waitFor();
  await frame.locator("#settings-search").fill("contacts");
  assert.ok((await sections(frame)).includes("Sharing"));
  assert.deepEqual(await opened(frame), ["sharing"]);

  leftOut = LEFT_OUT;
  frame = await open("about");
  assert.deepEqual(await sections(frame), ["Accounts", "Appearance", "Shell", "Security", "Permissions", "Models", "Storage", "Agents", "About"]);
  assert.equal(await frame.locator('[data-field="source-policy"]').textContent(), "This version of Home does not look for new versions by itself.");
  await page.waitForLoadState("networkidle");
  assert.equal(await frame.locator("#connection").isVisible(), false);
  await frame.locator('[data-settings="models"].settings-sidebar-item').click();
  await frame.locator("#ai-provider-add").waitFor();
  assert.equal(await frame.locator("#local-models").isVisible(), false);
  // The form of an online model hides the models of this Home and brings them back when it closes.
  await frame.locator("#ai-provider-add").click();
  await frame.locator("#ai-provider-cancel").click();
  await frame.locator("#ai-provider-add").waitFor();
  assert.equal(await frame.locator("#local-models").isVisible(), false);
  // Only Sharing knows this word. The search opens no page that is not there.
  await frame.locator("#settings-search").fill("contacts");
  assert.ok(!(await sections(frame)).includes("Sharing"));
  assert.deepEqual(await opened(frame), ["models"]);
  // An address that still names the section opens one that is there.
  frame = await open("sharing");
  assert.deepEqual(await shown(frame.locator(".settings-sidebar-item.active")), ["Accounts"]);
  assert.equal(await frame.locator("#sharing-mine").isVisible(), false);
});

test("System shows a part that a release can leave out only after Home has said that it is there", async (t) => {
  let leftOut = null, said = null;
  const server = await startSystemFixtureServer({ title: "System", hostScript: "", async onApiRequest({ response, url }) {
    if (url.pathname !== "/api/apps/system/summary") return false;
    await said;
    const summary = makeSystemSummary(makeAppearanceRecord());
    summary.source = { configured: true, name: "default", channel: "stable", mode: "release", installed_version: "3.0.0", update_checks_allowed: true };
    if (leftOut) summary.left_out = leftOut;
    jsonResponse(response, summary);
    return true;
  } });
  t.after(() => server.close());
  const browser = await chromium.launch({ headless: true });
  t.after(() => browser.close());
  const parts = [["sharing", /^Sharing$|your Browser Exit|contacts share/], ["models", /^On this Home$|^These models run on the computer that runs Home/]];
  for (const width of [1100, 390]) for (leftOut of [null, LEFT_OUT]) for (const [section, words] of parts) {
    let say;
    said = new Promise((done) => { say = done; });
    t.after(() => say());
    const page = await browser.newPage({ viewport: { width, height: 800 } });
    page.setDefaultTimeout(8000);
    await watchFrames(page);
    await page.goto(`${server.baseUrl}/fixture?settings=${section}`);
    const frame = await (await page.waitForSelector("#system-frame")).contentFrame();
    const search = frame.locator("#settings-search"), about = frame.locator('.settings-sidebar-item[data-settings="about"]');
    // The page has started: it has chosen its section, and only Home's answer is missing.
    await frame.waitForFunction((name) => document.querySelector(".settings-content.active").dataset.settings === name, section);
    await frame.waitForFunction(() => !document.querySelector("#sharing-mine").disabled);
    const place = () => about.evaluate((node) => node.getBoundingClientRect().top);
    // What an ordinary Home has keeps its place while the answer is awaited.
    const agents = frame.locator('.settings-sidebar-item[data-settings="agents"]');
    await agents.waitFor({ state: "attached" });
    await frame.waitForFunction(() => !document.querySelector('.settings-sidebar-item[data-settings="agents"]').hidden);
    const before = await place();
    assert.deepEqual((await drawn(frame)).filter((line) => words.test(line)), [], `${section} at ${width}`);
    const typed = width > 390 && section === "sharing";
    if (typed) {
      await search.fill("contacts");
      assert.equal(await frame.locator(".settings-sidebar-item", { hasText: "Sharing" }).isVisible(), false);
      assert.equal(await frame.locator("#sharing-mine").isVisible(), false);
    }
    say();
    await frame.waitForFunction(() => document.querySelector('[data-field="source-installed-version"]').textContent === "3.0.0");
    if (leftOut) {
      assert.deepEqual((await drawn(frame)).filter((line) => words.test(line)), [], `${section} at ${width}`);
      assert.equal(await frame.locator(".settings-sidebar-item", { hasText: "Sharing" }).isVisible(), false);
    } else {
      if (typed) await search.fill("");
      assert.equal(await frame.locator(section === "models" ? "#local-models" : "#sharing-mine").isVisible(), true);
      assert.equal(await place(), before, "nothing below Sharing moved");
      assert.ok((await drawn(frame)).some((line) => words.test(line)));
    }
    await page.close();
  }
});

const seen = (frame) => frame.evaluate(() => {
  const names = (selector) => [...document.querySelectorAll(selector)]
    .filter((node) => node.checkVisibility({ visibilityProperty: true })).map((node) => node.dataset.settings);
  return { sections: names(".settings-sidebar-item"), open: document.querySelector(".settings-content.active").dataset.settings,
    entry: document.querySelector(".settings-sidebar-item.active").dataset.settings,
    marked: [...document.querySelectorAll(".settings-search-hit")].map((node) => node.dataset.settings) };
});
/** What a page of System shows: these sections, this one open, and it is marked as a hit or not. */
const view = (sections, open, marked = sections.length < 6 && sections.includes(open)) => ({ sections, open, entry: open, marked: marked ? [open] : [] });

/** Pages of System that begin without an answer. `say("summary")` and `say("agents")` let one come, as an answer or as a
 * failure, and `say("wait")` ends the three seconds that the search waits at most. `apps` are the installed apps that
 * an agent can be made from, or null for a Runtime without Agents. */
async function heldSystem(t) {
  const server = await startSystemFixtureServer({ title: "System", hostScript: "" });
  t.after(() => server.close());
  const browser = await chromium.launch({ headless: true });
  t.after(() => browser.close());
  return async function open({ from = "account", left = null, apps = [], realTime = false, held = "" } = {}) {
    const page = await browser.newPage({ viewport: { width: 1100, height: 800 } });
    page.setDefaultTimeout(8000);
    const gates = {}, headers = { "access-control-allow-origin": "*" };
    async function hold(name, path, answer) {
      let ask;
      const asked = new Promise((done) => { ask = done; });
      const said = new Promise((done) => { gates[name] = { asked, say: done }; });
      await page.route(path, async (route) => {
        ask();
        await (await said ? answer(route) : route.fulfill({ status: 500, body: "Home did not answer", headers })).catch(() => {});
      });
    }
    const summary = makeSystemSummary(makeAppearanceRecord());
    summary.source = { configured: true, name: "default", channel: "stable", mode: "release", installed_version: "3.0.0", update_checks_allowed: true };
    if (left) summary.left_out = left;
    await hold("summary", "**/api/apps/system/summary", (route) => route.fulfill({ json: summary, headers }));
    await hold("agents", "**/api/apps/system/agents", (route) => route.fulfill(apps ? { json: { agents: [] }, headers }
      : { status: 409, body: "agents are not built into this Runtime", headers }));
    await page.route("**/api/apps/system/agents/apps", (route) => route.fulfill({ json: { apps }, headers }));
    if (held) await hold(held, `**/apps/system/${held}*`, (route) => route.continue());
    if (!realTime) await page.addInitScript(() => {
      const later = window.setTimeout;
      window.setTimeout = (work, time, ...rest) => {
        if (!rest.includes("summary")) return later(work, time, ...rest);
        window.endWait = () => work(...rest);
        return 0;
      };
    });
    await page.goto(`${server.baseUrl}/fixture${from === "account" ? "" : `?settings=${from}`}`);
    const frame = await (await page.waitForSelector("#system-frame")).contentFrame();
    if (!held) await gates.agents.asked;
    return {
      page, frame, gates,
      async say(name, well = true) {
        if (name === "wait") return frame.evaluate(() => window.endWait());
        gates[name].say(well);
        // What follows shows that the summary failed.
        if (!well && name === "summary") return null;
        return name === "summary"
          ? frame.waitForFunction(() => document.querySelector('[data-field="source-installed-version"]').textContent === "3.0.0")
          : frame.waitForFunction((built) => built ? !document.querySelector('.settings-sidebar-item[data-settings="agents"]').hidden
            : document.querySelector("#agents-status").textContent !== "", Boolean(apps));
      },
      type: (words) => frame.locator("#settings-search").fill(words),
      press: (section) => frame.locator(`.settings-sidebar-item[data-settings="${section}"]`).click(),
    };
  };
}

// One test for each kind of Home and each thing a person does, so that each has its own time on a slow machine:
// together they try every order, and the last one counts them.
// The sections in the order of the sidebar, and those that each word finds.
const all = ["account", "personalization", "shell", "security", "permissions", "models", "storage", "sharing", "agents", "about"];
const finds = { wallpaper: ["personalization"], contacts: ["sharing", "about"], install: ["agents", "about"], qqq: [] };
const typing = (words) => ({ words }), pressing = (section) => ({ section });
const people = [
  ...["wallpaper", "contacts", "install"].map((words) => ({ steps: [typing(words)] })),
  { from: "sharing", steps: [typing("wallpaper")] },
  { from: "agents", steps: [typing("qqq")] },
  { steps: [typing("contacts"), typing("")] },
  { steps: [typing("wallpaper"), pressing("shell")] },
  { steps: [typing("wallpaper"), pressing("personalization")] },
  { steps: [pressing("shell"), typing("install")] },
];
// The two answers and the end of the wait between the steps, in every order. After both answers the wait is over.
const between = (steps, events) => !steps.length && !events.length ? [[]] : [
  ...(steps.length ? between(steps.slice(1), events).map((rest) => [steps[0], ...rest]) : []),
  ...events.flatMap((event) => between(steps, events.filter((other) => other !== event)).map((rest) => [event, ...rest])),
];
let tried = 0;
for (const [home, left, apps] of [["an ordinary Home", null, []], ["a release that leaves parts out", LEFT_OUT, []], ["a Runtime without Agents", null, null]])
for (const { from = "account", steps } of people)
test(`System's search in ${home} from ${from}, ${steps.map((step) => step.section ? `press ${step.section}` : `type "${step.words}"`).join(", ")}: every order of it, the summary, Agents and the wait ends right`, async (t) => {
  const open = await heldSystem(t);
  const cases = [];
  for (const order of [...between(steps, ["summary", "agents"]), ...between(steps, ["summary", "agents", "wait"])]) {
    const wait = order.indexOf("wait");
    if (wait < 0 || wait < Math.max(order.indexOf("summary"), order.indexOf("agents"))) cases.push({ from, left, apps, order });
  }
  const total = cases.length, wrong = [];
  tried += total;
  async function walk({ from, left, apps, order }) {
    const done = [`${left ? "left out" : "ordinary"}, agent apps ${JSON.stringify(apps)}, ${from}`];
    let system;
    try {
      system = await open({ from, left, apps });
      let words = "", typedLast = false, at = from, begun = false;
      const said = {};
      for (const step of order) {
        done.push(typeof step === "string" ? step : JSON.stringify(step));
        if (step.section) {
          // Home can open a section that the search does not show.
          await system.frame.locator(`.settings-sidebar-item[data-settings="${step.section}"]`).evaluate((item) => item.click());
          at = step.section;
          typedLast = false;
        } else if (step.words !== undefined) {
          await system.type(words = step.words);
          typedLast = true;
        } else {
          await system.say(step);
          said[step] = true;
        }
        if (said.summary && left && at === "sharing") at = "account";
        if (said.agents && !apps && at === "agents") at = "account";
        const there = all.filter((name) => name === "sharing" ? said.summary && !left : name !== "agents" || (said.agents && apps));
        const waited = !begun;
        begun = Boolean(said.wait || (said.summary && said.agents));
        // In About only Connection speaks of contacts, and a release without other Homes has none.
        const gone = (name) => name === "about" && words === "contacts" && left && said.summary;
        const hits = begun && words ? there.filter((name) => finds[words].includes(name) && !gone(name)) : there;
        // Only typing opens a hit, at once or when the wait ends. A late answer moves nobody.
        if (begun && words && typedLast && (waited || step.words) && hits.length && !hits.includes(at)) at = hits[0];
        assert.deepEqual(await seen(system.frame), view(hits, at, Boolean(begun && words && hits.includes(at))));
      }
    } catch (error) {
      wrong.push(`${done.join(" > ")}: ${error.message}`);
    } finally {
      await system?.page.close();
    }
  }
  await Promise.all(Array.from({ length: 6 }, async () => { while (cases.length) await walk(cases.pop()); }));
  assert.equal(wrong.length, 0, `${wrong.length} of ${total} orders are wrong:\n${wrong.slice(0, 8).join("\n")}`);
});

test("Every order of System's search was tried", () => assert.equal(tried, 954));

test("The orders in which System's search was wrong before", async (t) => {
  const open = await heldSystem(t);
  await t.test("contacts, cleared before the summary: Sharing is there", async () => {
    const { frame, say, type } = await open();
    await type("contacts");
    await type("");
    await say("summary");
    await say("agents");
    assert.deepEqual(await seen(frame), view(["account", "personalization", "shell", "security", "permissions", "models", "storage", "sharing", "agents", "about"], "account"));
  });
  await t.test("wallpaper, then a Runtime without Agents answers first: Appearance is open and marked", async () => {
    const { frame, say, type } = await open({ apps: null });
    await type("wallpaper");
    await say("agents");
    await say("summary");
    assert.deepEqual(await seen(frame), view(["personalization"], "personalization"));
  });
  for (const apps of [["agent-host"], []]) await t.test(`install, another connection, then Agents with ${apps.length} apps: the choice stays`, async () => {
    const { frame, say, type } = await open({ apps });
    const choice = frame.locator("#connection-choice");
    await say("summary");
    await type("install");
    await say("wait");
    await choice.waitFor();
    assert.deepEqual(await seen(frame), view(["about"], "about"));
    assert.equal(await choice.inputValue(), "bafy-module");
    await choice.selectOption("");
    await say("agents");
    assert.deepEqual(await seen(frame), view(["agents", "about"], "about"));
    assert.equal(await choice.inputValue(), "", "the choice that is not saved yet is still there");
  });
  await t.test("a choice made after the typing, before the search begins, stays too", async () => {
    const { frame, say, type, press } = await open();
    const choice = frame.locator("#connection-choice");
    await press("about");
    await choice.waitFor();
    await type("wallpaper");
    await choice.selectOption("");
    await say("summary");
    await say("agents");
    assert.deepEqual(await seen(frame), view(["personalization"], "about"));
    assert.equal(await choice.inputValue(), "");
  });
  await t.test("refresh, Security, refresh models: Models is found", async () => {
    const { frame, say, type, press } = await open();
    await say("summary");
    await say("agents");
    await press("models");
    await frame.getByRole("button", { name: "Refresh models" }).waitFor();
    await type("refresh");
    assert.deepEqual(await seen(frame), view(["security", "models"], "models"));
    await press("security");
    await type("refresh models");
    assert.deepEqual(await seen(frame), view(["models"], "models"));
  });
});

test("System's search begins after a failed answer, and after three seconds without one", async (t) => {
  const open = await heldSystem(t);
  const failed = await open();
  await failed.type("wallpaper");
  await failed.say("agents", false);
  assert.equal((await seen(failed.frame)).open, "account", "the summary is still awaited");
  await failed.say("summary", false);
  await failed.frame.locator('.settings-content[data-settings="personalization"].active').waitFor();

  const silent = await open({ realTime: true });
  await silent.type("wallpaper");
  assert.equal(await silent.frame.locator("#settings-search").inputValue(), "wallpaper");
  await silent.frame.locator('.settings-content[data-settings="personalization"].active').waitFor();
  assert.deepEqual(await seen(silent.frame), view(["personalization"], "personalization"));
});

test("System's search finds what an official Home has, and nothing that the release leaves out", async (t) => {
  const open = await heldSystem(t);
  for (const left of [null, LEFT_OUT]) {
    const { frame, say, type } = await open({ left });
    await say("summary");
    await say("agents");
    for (const [words, ...found] of [["contacts", "sharing", "about"], ["connection", "about"], ["module", "about"], ["prompts stay there", "models"]]) {
      await type(words);
      assert.deepEqual((await seen(frame)).sections, left ? [] : found, words);
    }
  }
});

test("What was typed or pressed last while System still loads is what stands open when its search begins", async (t) => {
  const open = await heldSystem(t);
  for (const [at, ...steps] of [
    ["personalization", ["type", "wallpaper"]],
    ["personalization", ["press", "shell"], ["type", "wallpaper"]],
    ["shell", ["type", "wallpaper"], ["press", "shell"]],
    ["account", ["type", "wallpaper"], ["press", "account"]],
  ]) await t.test(JSON.stringify(steps), async () => {
    const system = await open({ held: "system.js" });
    await system.gates["system.js"].asked;
    for (const [does, what] of steps) await system[does](what);
    system.gates["system.js"].say(true);
    await system.gates.agents.asked;
    await system.say("agents");
    await system.say("summary");
    assert.deepEqual(await seen(system.frame), view(["personalization"], at));
  });
});

test("Marketplace has no empty category for what the release leaves out", async (t) => {
  const types = { ".js": "text/javascript", ".css": "text/css", ".html": "text/html", ".png": "image/png" };
  const cors = { "access-control-allow-origin": "*", "access-control-allow-headers": "*", "access-control-allow-methods": "*" };
  const app = { name: "library", title: "Library", role: "app", category: "app", installed: true, launchable: true, launch_target: "library" };
  const browser = await chromium.launch({ headless: true });
  t.after(() => browser.close());
  async function open(policy, capsules = [app], said = null, status = () => 200) {
    const context = await browser.newContext({ viewport: { width: 1100, height: 800 } });
    t.after(() => context.close());
    const errors = [];
    await context.route("https://home.test/**", async (route) => {
      const { pathname } = new URL(route.request().url());
      const json = (value, status = 200) => route.fulfill({ status, contentType: "application/json", headers: cors, body: JSON.stringify(value) });
      if (pathname === "/") return route.fulfill({ contentType: "text/html", body: `<!doctype html>
        <style>html,body,iframe{margin:0;width:100%;height:100%;border:0}</style>
        <iframe id="app" sandbox="allow-scripts allow-forms" src="/apps/marketplace/index.html?home_origin=https%3A%2F%2Fhome.test#home_token=fixture"></iframe>` });
      if (pathname === "/api/capsules/catalog") {
        await said;
        return json({ schema: "elastos.capsules.catalog/v1", capsules, model_catalog_state: "unconfigured", policy }, status());
      }
      if (pathname === "/api/capsules/interfaces") return json({ interfaces: [] });
      if (pathname === "/api/apps/marketplace/capsules") return json({ capsules: [], looking: false });
      if (pathname.startsWith("/api/")) return json({});
      try {
        const [, , name, ...rest] = pathname.split("/");
        const file = new URL(`../${pageFolder(name)}/${rest.join("/")}`, import.meta.url);
        return route.fulfill({ headers: cors, contentType: types[extname(pathname)] || "application/octet-stream", body: await readFile(file) });
      } catch { return route.fulfill({ status: 404, headers: cors, body: "" }); }
    });
    const page = await context.newPage();
    page.setDefaultTimeout(8000);
    page.on("pageerror", (error) => errors.push(error.message));
    await watchFrames(page);
    await page.goto("https://home.test/");
    const frame = page.frameLocator("#app");
    if (!said) await frame.locator("#store-sections .store-section").first().waitFor();
    return { page, frame, errors, inner: page.frames().find((one) => one !== page.mainFrame()) };
  }
  const entries = ({ frame }) => shown(frame.locator(".store-nav-item .store-nav-label-text"));

  const official = await open({ protected_content: false });
  assert.deepEqual(await entries(official), ["Discover", "Installed", "Paid apps", "Apps", "Viewers", "Models", "Content"]);
  assert.equal(await official.frame.locator("#media-off-note").isVisible(), true);
  assert.equal(await official.frame.locator(".store-product-context").textContent(), "Apps on this Home and protected content");

  const left = await open({ protected_content: false, left_out: LEFT_OUT });
  assert.deepEqual(await entries(left), ["Discover", "Installed", "Paid apps", "Apps", "Viewers"]);
  assert.equal(await left.frame.locator("#media-off-note").isVisible(), false);
  assert.equal(await left.frame.locator(".store-product-context").textContent(), "Apps on this Home");
  // The arrow keys go only through what is there. Paid apps opens a sheet, so
  // the destination stays until the next place that is a page.
  await left.frame.locator('.store-nav-item[data-destination="installed"]').click();
  assert.equal(await left.frame.locator("#store-title").textContent(), "Installed");
  await left.page.keyboard.press("ArrowDown");
  assert.equal(await left.frame.locator("#open-paid-apps").evaluate((node) => node === document.activeElement), true);
  assert.equal(await left.frame.locator("#store-title").textContent(), "Installed");
  for (const [key, title] of [["ArrowDown", "Apps"], ["ArrowDown", "Viewers"], ["ArrowDown", "Viewers"]]) {
    await left.page.keyboard.press(key);
    assert.equal(await left.frame.locator("#store-title").textContent(), title);
  }

  // What a person has all the same keeps its place.
  const game = { ...app, name: "gba-ucity", title: "uCity", role: "content", category: "content", launch_target: "gba-ucity" };
  assert.ok((await entries(await open({ protected_content: false, left_out: LEFT_OUT }, [app, game]))).includes("Content"));
  assert.deepEqual([...official.errors, ...left.errors], []);

  // Before Home has said what it has, and in every frame drawn since the first, the page names only what each Home has.
  const words = /^Models$|^Content$|protected content/;
  for (const policy of [{ protected_content: false }, { protected_content: false, left_out: LEFT_OUT }]) {
    let say, status = 503;
    const said = new Promise((done) => { say = done; });
    t.after(() => say());
    const early = await open(policy, [app], said, () => status);
    await early.frame.locator('.store-nav-item[data-destination="viewers"]').waitFor();
    // Another answer that draws the page has come meanwhile.
    await early.inner.waitForFunction(() => document.querySelector("#store-title").textContent === "Discover");
    await early.page.waitForTimeout(200);
    const place = () => early.frame.locator(".store-search").evaluate((node) => node.getBoundingClientRect().top);
    const before = await place();
    assert.deepEqual((await drawn(early.inner)).filter((line) => words.test(line)), []);
    // A look that failed has said nothing.
    say();
    await early.frame.locator("#load-error").waitFor();
    assert.deepEqual((await drawn(early.inner)).filter((line) => words.test(line)), []);
    status = 200;
    await early.frame.locator('#load-error [data-action="retry"]').click();
    await early.frame.locator("#store-sections .store-section").first().waitFor();
    if (policy.left_out) assert.deepEqual((await drawn(early.inner)).filter((line) => words.test(line)), []);
    else {
      assert.deepEqual(await entries(early), ["Discover", "Installed", "Paid apps", "Apps", "Viewers", "Models", "Content"]);
      assert.equal(await early.frame.locator(".store-product-context").innerText(), "Apps on this Home and protected content");
      assert.equal(await place(), before, "nothing moves when the last words come");
    }
    assert.deepEqual(early.errors, []);
  }
});

test("Assistant's icon and its Settings do not say where a model runs", async () => {
  // An online model answers on its provider's computer, in every Home.
  for (const file of ["home/browser/gui/desk/markup.js", "../scripts/fixtures/former-pages/assistant/browser/agent-configure.js"]) {
    assert.doesNotMatch(await readFile(new URL(`../capsules/${file}`, import.meta.url), "utf8"), /on this machine/i, file);
  }
});
