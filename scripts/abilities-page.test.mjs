import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import * as http from "./lib/stand-in.mjs";
import test from "node:test";
import { requireProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";

// The real page of `elastos abilities show`. The answers of Home are a stand-in
// in the form of `Abilities::view` in elastos/crates/elastos-abilities.
const page_ = new URL("../elastos/crates/elastos-server/src/abilities_page.html", import.meta.url);
const camera = JSON.parse(await readFile(new URL("../examples/cameras/camera-1.json", import.meta.url), "utf8"));
const SECRET = "ab".repeat(32);
const dot = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAAAAAA6fptVAAAACklEQVR4nGNoAAAAggCBd81ytgAAAABJRU5ErkJggg==";

const ability = (it) => ({ ...it, title: it.name[0].toUpperCase() + it.name.slice(1), fingerprint: it.name });
const door = ability({
  name: "door", version: 1, about: "Opens and shuts.",
  actions: [
    { name: "is-open", about: "Says whether it is open.", effect: "looks", takes: [],
      gives: [{ name: "open", about: "Whether it is open.", kind: "truth" }] },
    { name: "set", about: "Opens or shuts it.", effect: "changes",
      takes: [
        { name: "how", about: "What to do.", kind: "text", choices: ["open", "shut"] },
        { name: "after", about: "Seconds to wait.", kind: "whole", optional: true, least: 0, most: 60 },
      ],
      gives: [{ name: "said", about: "What it did.", kind: "text" }] },
  ],
});
const origin = (comes, words, more) => ({ comes, words, home_knows: `Home knows: ${words}.`, maker_says: "Its maker says so.", doubt: null, ...more });
const part = (id, name, abilities, from) => ({ id, name, added: 0, abilities, origin: from, signer: `did:key:zMaker${id}`, users: [] });

async function serve(t, change = () => {}) {
  const home = {
    asked: [],
    parts: [
      part("wall", "Camera wall", [ability({ name: "camera-wall", version: 1, about: "All at once.", actions: [] })],
        origin("other-parts", "put together from other parts")),
      part("drawn", "Drawn camera", [ability(camera)], origin("made-up", "made by a program")),
      part("door", "Garden <img src=x onerror=document.title='taken'> door", [door],
        origin("made-up", "made by a program", { doubt: "Its maker says that it is real. That cannot be." })),
    ],
    could_use: [{ who: "app:wall", name: "Camera wall", part: "drawn", part_name: "Drawn camera", ability: "camera", title: "Camera" }],
    lines: [{ number: 1, at: 0, what: "added", says: "You added Drawn camera." }],
    wrong: [],
  };
  change(home);
  const answers = {
    view: () => ({ parts: home.parts, could_use: home.could_use, latest: home.lines, record: { lines: home.lines.length, wrong: home.wrong } }),
    allow: ({ who, part, actions }) => {
      home.could_use = home.could_use.filter((it) => it.who !== who || it.part !== part);
      home.parts.find((it) => it.id === part).users.push({
        who, name: who.replace("app:wall", "Camera wall"), label: "Camera 1", ability: "Camera", actions: actions || ["take-picture"], since: 0 });
      return { allowed: 1 };
    },
    "take-back": ({ who, part }) => {
      const it = home.parts.find((it) => it.id === part);
      it.users = it.users.filter((user) => user.who !== who);
      return { taken_back: 1 };
    },
    remove: ({ part }) => {
      const it = home.parts.find((it) => it.id === part);
      home.parts = home.parts.filter((other) => other !== it);
      return { removed: it.name };
    },
    try: ({ part, action }) => {
      if (home.fails) return null;
      if (part === "drawn") return { gives: { picture: dot, brightness: 50 } };
      return { gives: action === "set" ? { said: "shut <b>now</b>" } : { open: false } };
    },
  };
  const server = http.createServer(async (request, response) => {
    if (request.url === "/") {
      response.setHeader("content-type", "text/html; charset=utf-8");
      return response.end(await readFile(page_));
    }
    let body = "";
    for await (const bytes of request) body += bytes;
    if (request.headers["x-elastos-parts"] !== SECRET) return response.writeHead(403).end("Open the page with the whole address.");
    const question = request.url.replace("/api/", "");
    if (question !== "view") home.asked.push([question, JSON.parse(body)]);
    const answer = answers[question]?.(JSON.parse(body));
    if (!answer) return response.writeHead(400).end("it did not come to an end");
    response.setHeader("content-type", "application/json");
    response.end(JSON.stringify(answer));
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  home.end = () => new Promise((done) => { server.close(done); server.closeAllConnections(); });
  t.after(() => home.end().catch(() => {}));
  home.url = `http://127.0.0.1:${server.address().port}/`;
  const { chromium } = requireProductSmokePlaywright();
  const browser = await chromium.launch({ ...productSmokeLaunchOptions(), headless: true });
  t.after(() => browser.close());
  home.open = async (size, secret = SECRET) => {
    const page = await browser.newPage({ viewport: size || { width: 1200, height: 900 } });
    page.faults = [];
    page.on("pageerror", (error) => page.faults.push(error.message));
    await page.goto(`${home.url}#${secret}`);
    return page;
  };
  return home;
}

const cardOf = (page, name) => page.locator(".card").filter({ has: page.getByRole("heading", { name }) });

test("the owner sees where results come from, uses a part and lets an app use it", async (t) => {
  const home = await serve(t);
  const page = await home.open();
  const drawn = cardOf(page, "Drawn camera");
  await drawn.getByText("made by a program", { exact: true }).waitFor();
  await drawn.getByText("Its maker says so.").waitFor();
  await drawn.getByText("Signed with the key zMakerdrawn", { exact: true }).waitFor();
  await drawn.getByText("Nobody but you may use it.").waitFor();
  await cardOf(page, "Garden").getByText("Careful: Its maker says that it is real. That cannot be.").waitFor();

  await drawn.getByRole("button", { name: "Take picture" }).click();
  await page.waitForFunction(() => document.querySelector(".use img")?.naturalWidth === 1);
  await drawn.getByText("Brightness: 50").waitFor();
  assert.deepEqual(home.asked, [["try", { part: "drawn", ability: "camera", action: "take-picture", input: {} }]]);

  await page.getByText("Camera wall could use Drawn camera as: Camera.").waitFor();
  await page.getByRole("button", { name: "Allow Camera wall to use Drawn camera" }).click();
  await drawn.getByText("Camera wall sees it as Camera 1 and may: Take picture").waitFor();
  assert.deepEqual(home.asked[1], ["allow", { who: "app:wall", part: "drawn", ability: "camera" }]);
  await page.getByRole("heading", { name: "Waiting for you" }).waitFor({ state: "hidden" });
  // The picture that was there stays while the card changes.
  assert.equal(await drawn.locator("img").count(), 1);
  await drawn.getByRole("button", { name: "Take back from Camera wall" }).click();
  await drawn.getByText("Nobody but you may use it.").waitFor();
  assert.deepEqual(home.asked[2], ["take-back", { who: "app:wall", part: "drawn" }]);

  await drawn.getByText("Take it out of this Home").click();
  await drawn.getByRole("button", { name: "Take out Drawn camera" }).click();
  await drawn.waitFor({ state: "detached" });
  assert.deepEqual(page.faults, []);
});

test("what changes something is said and never allowed by itself", async (t) => {
  const home = await serve(t);
  const page = await home.open();
  const card = cardOf(page, "Garden");
  await card.getByText("This changes something.").waitFor();
  await card.getByText("Let somebody use it").click();
  const [looks, changes] = [card.getByLabel(/Is open: Says/), card.getByLabel(/Set: Opens or shuts it\. It changes something/)];
  assert.deepEqual([await looks.isChecked(), await changes.isChecked()], [true, false]);
  await card.getByLabel("Who").selectOption({ label: "An AI's helper" });
  await card.getByLabel("Its name: letters, digits and dashes").fill("reader");
  await card.getByRole("button", { name: "Allow" }).click();
  await card.getByText("agent:reader sees it as").waitFor();
  assert.deepEqual(home.asked, [["allow", { who: "agent:reader", part: "door", ability: "door", actions: ["is-open"] }]]);

  // Another home, with nothing ticked: no question goes out.
  await card.getByLabel("Who").selectOption({ label: "Another Home" });
  await card.getByLabel("The identity of that Home").fill("did:key:zThere");
  await looks.uncheck();
  await card.getByRole("button", { name: "Allow" }).click();
  await page.getByText("Tick what it may do.").waitFor();
  assert.equal(home.asked.length, 1);
  // An app here needs no name, and only one that uses other parts is offered.
  assert.deepEqual(await card.getByLabel("Who").locator("option").allTextContents(),
    ["Camera wall, an app here", "An AI's helper", "Another Home"]);
  await card.getByLabel("Who").selectOption("app:wall");
  assert.equal(await card.getByLabel("The identity of that Home").isVisible(), false);

  await card.getByLabel("What to do.").selectOption("shut");
  await card.getByLabel("Seconds to wait. (may stay empty)").fill("61");
  await card.getByRole("button", { name: "Set" }).click();
  await card.getByText(/^After: /).waitFor();
  assert.equal(home.asked.length, 1, "a number that does not fit goes nowhere");
  await card.getByLabel("Seconds to wait. (may stay empty)").fill("");
  await card.getByRole("button", { name: "Set" }).click();
  await card.getByText("Said: shut <b>now</b>").waitFor();
  assert.deepEqual(home.asked[1][1].input, { how: "shut" });
  assert.deepEqual(page.faults, []);
});

test("what a part says is text, and what the owner is writing stays", async (t) => {
  const home = await serve(t);
  const page = await home.open();
  const card = cardOf(page, "Garden");
  assert.equal(await card.getByRole("heading").textContent(), "Garden <img src=x onerror=document.title='taken'> door");
  assert.equal(await page.locator(".card h3 img").count(), 0);
  await card.getByText("Let somebody use it").click();
  await card.getByLabel("Who").selectOption({ label: "An AI's helper" });
  const name = card.getByLabel("Its name: letters, digits and dashes");
  await name.pressSequentially("rea");
  // Somebody else changes this part meanwhile, with the command.
  home.parts[2].users.push({ who: "agent:other", name: "other (AI helper)", label: "Door 1", ability: "Door", actions: ["is-open"], since: 0 });
  home.parts.push(part("late", "Late camera", [ability(camera)], origin("other-home", "from another Home")));
  home.lines.unshift({ number: 2, at: 0, what: "ended", says: "other used the door." });
  await card.getByText("other (AI helper) sees it as Door 1").waitFor();
  await cardOf(page, "Late camera").waitFor();
  await page.getByText("other used the door.").waitFor();
  await page.keyboard.type("der");
  assert.equal(await name.inputValue(), "reader");
  assert.equal(await page.title(), "Parts of this Home");
  assert.deepEqual(page.faults, []);
});

test("a part that gives no answer, a damaged record and the end of the page are said", async (t) => {
  const home = await serve(t, (home) => { home.fails = true; home.wrong = ["line 3 is damaged"]; });
  const page = await home.open();
  await page.getByText("The record is not whole: line 3 is damaged.").waitFor();
  const drawn = cardOf(page, "Drawn camera");
  await drawn.getByRole("button", { name: "Take picture" }).click();
  await drawn.getByText("No answer: it did not come to an end").waitFor();
  // It can be tried again. The press comes back before Home has the question.
  await Promise.all([page.waitForResponse(/\/api\/try$/), drawn.getByRole("button", { name: "Take picture" }).click()]);
  assert.equal(home.asked.length, 2);
  await home.end();
  await page.getByText("This page has ended. Start it again with: elastos abilities show").waitFor();
  assert.equal(await page.locator("button:enabled, input:enabled, select:enabled").count(), 0);
  assert.deepEqual(page.faults, []);
});

test("without the secret the page shows nothing", async (t) => {
  const home = await serve(t);
  const page = await home.open(undefined, "");
  await page.getByText("Open the page with the whole address.").waitFor();
  assert.equal(await page.locator("#all").isVisible(), false);
});

test("it fits a phone and has no word that a person should not have to know", async (t) => {
  const home = await serve(t);
  for (const size of [{ width: 390, height: 844 }, { width: 1440, height: 900 }]) {
    const page = await home.open(size);
    await cardOf(page, "Drawn camera").waitFor();
    for (const line of await page.locator("summary").all()) await line.click();
    const wide = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
    assert.equal(wide, 0, `${size.width}`);
    const small = await page.locator("button:visible, select:visible").evaluateAll((all) => all.filter((it) => it.offsetHeight < 44).length);
    assert.equal(small, 0, "a control is too small for a finger");
    const words = await page.locator("body").innerText();
    assert.doesNotMatch(words, /\b(internet|networks?|carrier|DID|did:key)\b/i);
    await page.close();
  }
});
