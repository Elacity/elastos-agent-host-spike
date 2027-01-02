// System > About > Connection in a real browser: two owners swap an address.
import assert from "node:assert/strict";
import test from "node:test";
import { chromium, jsonResponse, startSystemFixtureServer } from "./system-uiux-fixture.mjs";
import { productSmokeLaunchOptions } from "./product-smoke-browser.mjs";

const PATH = "/api/apps/system/connection";
const OWN = { bundle_cid: "release:direct-line", name: "Direct line", publisher_did: "" };

async function page(t, width = 1050) {
  const home = { lines: [], outside: "", port: 23456, asked: [], reads: 0, refuse: null, hold: null, holdChange: null, dead: false };
  const server = await startSystemFixtureServer({
    title: "Addresses",
    onApiRequest: async ({ request, response, url }) => {
      if (url.pathname === PATH) {
        if (request.method === "POST") {
          let body = "";
          for await (const chunk of request) body += chunk;
          home.saved = JSON.parse(body);
        }
        jsonResponse(response, { supported: true, in_use: OWN.bundle_cid,
          chosen: home.saved ? home.saved.bundle_cid : OWN.bundle_cid, restart_needed: home.saved?.bundle_cid === null,
          problem: null, modules: [OWN], addresses: true });
        return true;
      }
      if (url.pathname !== `${PATH}/addresses`) return false;
      const list = () => ({ port: home.port, outside: home.outside, lines: home.lines.map((entry) => ({ ...entry })) });
      if (request.method === "GET") {
        home.reads += 1;
        if (home.dead) { jsonResponse(response, { error: "" }, 503); return true; }
        const answer = list();
        if (home.hold) await home.hold;
        jsonResponse(response, answer);
        return true;
      }
      let body = "";
      for await (const some of request) body += some;
      const question = JSON.parse(body);
      home.asked.push(question);
      if (home.holdChange) await home.holdChange;
      if (home.refuse) { jsonResponse(response, { error: home.refuse }, 409); return true; }
      let text, line_id;
      if (question.make) {
        home.outside = question.make.outside;
        if (home.otherWindow) home.lines.push(home.otherWindow);
        line_id = `made-${home.asked.length}`;
        home.lines.push({ id: line_id, name: question.make.name, state: "waiting" });
        text = `direct-line:for-${question.make.name}`;
      }
      if (question.show) text = "direct-line:again";
      if (question.add) home.lines.push({ id: `added-${home.asked.length}`, name: question.add.name, state: "searching" });
      if (question.remove) home.lines = home.lines.filter((entry) => entry.id !== question.remove.id);
      jsonResponse(response, { ...list(), text, line_id });
      return true;
    },
  });
  t.after(() => server.close());
  const browser = await chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  t.after(() => browser.close());
  const window = await browser.newPage({ viewport: { width, height: 900 } });
  await window.goto(`${server.baseUrl}/fixture?settings=about`);
  const section = window.frameLocator("#system-frame").locator("#connection");
  await section.locator("#connection-addresses").waitFor({ state: "visible" });
  return { home, window, section };
}

test("the selector saves the built-in connection for the next start and keeps Direct line in use", async (t) => {
  const { home, section } = await page(t);
  const choice = section.getByLabel("After the next restart");
  const save = section.getByRole("button", { name: "Save choice" });
  assert.equal(await choice.inputValue(), OWN.bundle_cid);
  await choice.selectOption({ label: "Built-in connection" });
  assert.equal(await save.isEnabled(), true);
  await choice.selectOption(OWN.bundle_cid);
  assert.equal(await save.isEnabled(), false);
  await choice.selectOption("");
  await save.click();
  await section.getByText("Restart Home to use your choice.", { exact: true }).waitFor();
  assert.equal(home.saved.bundle_cid, null);
  assert.equal(await choice.inputValue(), "");
  assert.equal(await save.isEnabled(), false);
  assert.equal(await section.locator("[data-connection=now]").textContent(), "Direct line (comes with ElastOS)");
});

test("a line made by another window cannot take the address label", async (t) => {
  const { home, section } = await page(t);
  await section.getByText("Nobody yet.").waitFor();
  home.otherWindow = { id: "other", name: "Ann", state: "waiting" };
  await section.getByLabel("Name of the other person").fill("Ben");
  await section.getByRole("button", { name: "Make an address" }).click();
  const made = section.locator("#connection-address-made");
  await made.waitFor({ state: "visible" });
  assert.equal(await made.inputValue(), "direct-line:for-Ben");
  assert.equal(await section.locator("[data-addresses=made-for]").textContent(), "Ben");
});

test("an owner makes an address for one person, and it leaves the screen when it is used", { timeout: 90_000 }, async (t) => {
  const { home, section } = await page(t);
  await section.getByText("Nobody yet.").waitFor();
  assert.match(await section.innerText(), /port 23456 \(UDP\)/);
  assert.doesNotMatch(await section.innerText(), /\b(internet|network|carrier|DID)\b/i);
  await section.getByLabel("Name of the other person").fill("Ben");
  await section.getByLabel("Name or number of this computer from outside").fill("home.example.org");
  await section.getByRole("button", { name: "Make an address" }).click();
  const made = section.locator("#connection-address-made");
  await made.waitFor({ state: "visible" });
  assert.equal(await made.inputValue(), "direct-line:for-Ben");
  assert.deepEqual(home.asked, [{ make: { name: "Ben", outside: "home.example.org" } }]);
  await section.getByText("Nobody has used this address yet.").waitFor();
  assert.equal(await section.getByLabel("Name of the other person").inputValue(), "");
  // Ben uses it. The list says so by itself, and the used address is gone.
  home.lines[0].state = "connected";
  await section.getByText("Connected.", { exact: true }).waitFor();
  assert.equal(await made.isVisible(), false);
  assert.equal(await section.getByRole("button", { name: "Show address: Ben" }).count(), 0);
});

test("what an owner typed stays after a refusal, and a removal is asked twice", { timeout: 90_000 }, async (t) => {
  const { home, section } = await page(t, 390);
  const name = section.getByLabel("Name of the other person");
  const text = section.getByLabel("The address that they gave you");
  await name.fill("Anna");
  await text.fill("direct-line:cut");
  home.refuse = "This address is not complete. Copy all of it and try again.";
  await section.getByRole("button", { name: "Add their address" }).click();
  await section.getByText(home.refuse).waitFor();
  assert.deepEqual([await name.inputValue(), await text.inputValue()], ["Anna", "direct-line:cut"]);
  home.refuse = null;
  await section.getByRole("button", { name: "Add their address" }).click();
  await section.getByText("Not reached yet.").waitFor();
  assert.deepEqual([await name.inputValue(), await text.inputValue()], ["", ""]);
  // A look that fails keeps the list and says that it is old.
  home.dead = true;
  await section.getByText("this list may be old").waitFor();
  assert.equal(await section.getByText("Not reached yet.").isVisible(), true);
  home.dead = false;
  await section.getByRole("button", { name: "Remove: Anna" }).click();
  await section.getByText("This ends the line for both of you.").waitFor();
  assert.equal(home.lines.length, 1);
  await section.getByRole("button", { name: "Yes, remove: Anna" }).click();
  await section.getByText("Anna is removed.").waitFor();
  assert.equal(home.lines.length, 0);
  for (const node of await section.locator("button:visible, textarea:visible, input:visible").all()) {
    const box = await node.boundingBox();
    assert.ok(box.x >= 0 && box.x + box.width <= 390, "it is inside a phone's screen");
  }
});

test("a list that was asked for before a change does not undo it", { timeout: 90_000 }, async (t) => {
  const { home, section } = await page(t);
  await section.getByText("Nobody yet.").waitFor();
  let release;
  home.hold = new Promise((resolve) => { release = resolve; });
  const reads = home.reads;
  while (home.reads === reads) await new Promise((resolve) => { setTimeout(resolve, 50); });
  await section.getByLabel("Name of the other person").fill("Ben");
  await section.getByRole("button", { name: "Make an address" }).click();
  await section.getByText("Nobody has used this address yet.").waitFor();
  home.hold = null;
  release();
  await new Promise((resolve) => { setTimeout(resolve, 500); });
  assert.equal(await section.getByText("Nobody has used this address yet.").isVisible(), true);
  assert.equal(await section.locator("#connection-address-made").isVisible(), true);
});

test("a question about a line goes with the line, and with whatever the owner does next", { timeout: 90_000 }, async (t) => {
  const { home, section } = await page(t);
  home.lines = [{ id: "a", name: "Anna", state: "away" }, { id: "b", name: "Ben", state: "waiting" }];
  const asks = section.getByText("This ends the line for both of you.");
  await section.getByRole("button", { name: "Remove: Anna" }).click();
  await asks.waitFor();
  // Another window removes her line first.
  home.lines = home.lines.filter((entry) => entry.id !== "a");
  await section.getByText("Anna", { exact: true }).waitFor({ state: "detached" });
  assert.equal(await asks.count(), 0, "a question about somebody who is gone");
  // The owner asks for something else instead. No button is one press from a removal then.
  await section.getByRole("button", { name: "Remove: Ben" }).click();
  await section.getByRole("button", { name: "Show address: Ben" }).click();
  await section.locator("#connection-address-made").waitFor({ state: "visible" });
  assert.equal(await section.getByRole("button", { name: "Yes, remove: Ben" }).count(), 0);
});

test("words about an address go when somebody has used it", { timeout: 90_000 }, async (t) => {
  const { home, section } = await page(t);
  await section.getByLabel("Name of the other person").fill("Ben");
  await section.getByRole("button", { name: "Make an address" }).click();
  await section.getByText("Give this address to Ben alone.").waitFor();
  home.lines[0].state = "connected";
  await section.getByText("Connected.", { exact: true }).waitFor();
  assert.equal(await section.getByText("Give this address to Ben alone.").count(), 0);
});

test("what an owner types while Home answers stays", { timeout: 90_000 }, async (t) => {
  const { home, section } = await page(t);
  const name = section.getByLabel("Name of the other person");
  const outside = section.getByLabel("Name or number of this computer from outside");
  let release;
  home.holdChange = new Promise((resolve) => { release = resolve; });
  await name.fill("Ben");
  await outside.fill("home.example.org");
  await section.getByRole("button", { name: "Make an address" }).click();
  await outside.fill("other.example.org");
  await name.fill("Carla");
  release();
  await section.getByText("Nobody has used this address yet.").waitFor();
  const reads = home.reads;
  while (home.reads < reads + 2) await new Promise((resolve) => { setTimeout(resolve, 50); });
  assert.deepEqual([await name.inputValue(), await outside.inputValue()], ["Carla", "other.example.org"]);
});

test("a different connection choice cancels a pending address removal", async (t) => {
  const { home, section } = await page(t);
  await section.getByLabel("Name of the other person").fill("Ben");
  await section.getByRole("button", { name: "Make an address" }).click();
  await section.getByRole("button", { name: "Remove: Ben" }).click();
  const confirm = section.getByRole("button", { name: "Yes, remove: Ben" });
  assert.equal(await confirm.count(), 1);
  await section.locator("#connection-choice").selectOption("");
  assert.equal(await confirm.count(), 0);
  assert.equal(await section.getByRole("button", { name: "Remove: Ben" }).count(), 1);
  assert.equal(home.lines.length, 1);
});
