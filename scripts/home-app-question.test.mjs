import assert from "node:assert/strict";
import test from "node:test";
import { openHomeSheets } from "./lib/home-sheets-fixture.mjs";

// The question of an app over the app that asks. The sheet, its look and the
// browser are the real ones; the test is Home's server.
const RLO = "‮";
const question = (id, more = {}) => ({
  id, app: "recipes", maker: "ab12-cd34-ef56-7890",
  title: ["Let ", { name: "recipes" }, " save in your ", { name: "Cooking" }, " folder?"],
  note: "It can add and change files there. This opens nothing else of yours.",
  exactly: "write localhost://Users/0123456789abcdef/Cooking/*",
  answers: [
    { answer: "always", label: "Always, for this folder" },
    { answer: "once", label: "Only this time" },
    { answer: "no", label: "No" },
  ],
  ...more,
});

const PAGE = `
  import { createAppQuestion } from "/home/home-app-question.js";
  const call = async (path, body) => {
    const answer = await fetch(path, body ? { method: "POST", body: JSON.stringify(body) } : {});
    if (!answer.ok) throw new Error(await answer.text());
    return answer.json();
  };
  window.app = "run-1";
  window.inbox = 0;
  window.asks = createAppQuestion({
    document, clock: window,
    shown: () => window.app,
    read: (app) => call("/api/question?app=" + app),
    answer: (body) => call("/api/answer", body),
    openInbox: () => { window.inbox += 1; },
  });
  window.asks.start();
`;

async function openPage(t, home, view) {
  const fixture = await openHomeSheets(t, PAGE, {
    ...view,
    answer: ({ path, body }) => {
      if (path === "/api/question") return { json: { question: home.question } };
      if (home.refuse) return { status: 409, text: home.refuse };
      home.given.push(body);
      home.question = null;
      return { json: { message: "Approved." } };
    },
  });
  const { page } = fixture;
  await page.clock.install({ time: 1_000_000 });
  await fixture.open();
  const sheet = page.locator("#home-app-question");
  return { ...fixture, sheet, press: (name) => sheet.getByRole("button", { name, exact: true }) };
}

test("one sentence over the app, and the answers weigh the same", async (t) => {
  const home = { question: question("q-1"), given: [] };
  const { page, sheet, press, errors } = await openPage(t, home);
  await sheet.waitFor();
  assert.equal(await sheet.locator("h1").innerText(), "Let recipes save in your Cooking folder?");
  assert.equal(await sheet.getAttribute("aria-labelledby"), "home-app-question-title");
  assert.equal(await sheet.evaluate((node) => node.matches(":modal")), true, "nothing lies over it");
  // Enter must not say yes to a question that nobody read.
  assert.equal(await page.evaluate(() => document.activeElement.id), "home-app-question-title");
  await page.keyboard.press("Enter");
  // A press that was meant for a button of the app gives no answer either.
  assert.equal(await press("Always, for this folder").isDisabled(), true);
  await page.clock.runFor(800);
  const look = (name) => press(name).evaluate((node) => {
    const { backgroundColor, borderColor, fontSize, height } = getComputedStyle(node);
    return { backgroundColor, borderColor, fontSize, height };
  });
  assert.deepEqual(await look("Always, for this folder"), await look("Only this time"));
  await sheet.getByText("What exactly?").click();
  assert.ok((await sheet.locator("details").innerText()).includes("ab12-cd34-ef56-7890"), "whose app it is");
  assert.ok((await sheet.locator("code").innerText()).startsWith("write localhost://"));
  await press("Only this time").click();
  await sheet.waitFor({ state: "hidden" });
  assert.deepEqual(home.given, [{ id: "q-1", answer: "once" }]);
  assert.deepEqual(errors, []);
});

test("closing it answers nothing, and the next question of the app still comes", async (t) => {
  const home = { question: question("q-1"), given: [] };
  const { page, sheet, press } = await openPage(t, home);
  await page.evaluate(() => { window.escapes = 0; addEventListener("keydown", (event) => { window.escapes += event.key === "Escape"; }); });
  await sheet.waitFor();
  await page.keyboard.press("Escape");
  await sheet.waitFor({ state: "hidden" });
  assert.equal(await page.evaluate(() => window.escapes), 0, "the app's own window stays open");
  await page.clock.runFor(6000);
  assert.equal(await sheet.isVisible(), false, "it waits in Inbox");
  assert.deepEqual(home.given, []);
  home.question = question("q-2");
  await page.clock.runFor(2100);
  await sheet.waitFor();
  await page.clock.runFor(800);
  await press("No").click();
  await sheet.waitFor({ state: "hidden" });
  assert.deepEqual(home.given, [{ id: "q-2", answer: "no" }]);
});

test("a question that its app did not wait for stays, and says so", async (t) => {
  const home = { question: question("q-1"), given: [] };
  const { page, sheet, press } = await openPage(t, home);
  await sheet.waitFor();
  await page.clock.runFor(800);
  await sheet.getByText("What exactly?").click();
  const went = "The app did not wait. It gets your answer when it asks again.";
  home.question = question("q-1", { note: `${home.question.note} ${went}` });
  await page.clock.runFor(2100);
  await sheet.getByText(went).waitFor();
  assert.equal(await sheet.locator("details").evaluate((node) => node.open), true, "what the person read is not begun anew");
  await press("Only this time").click();
  await sheet.waitFor({ state: "hidden" });
  assert.deepEqual(home.given, [{ id: "q-1", answer: "once" }]);
});

test("a refusal is said in words, and an answer in Inbox takes the sheet away", async (t) => {
  const home = { question: question("q-1"), given: [], refuse: "This request is no longer open." };
  const { page, sheet, press } = await openPage(t, home);
  await sheet.waitFor();
  await page.clock.runFor(800);
  await press("Always, for this folder").click();
  await sheet.getByText("This request is no longer open.").waitFor();
  assert.equal(await press("No").isDisabled(), false, "the person can try again");
  home.question = null;
  await page.clock.runFor(2100);
  await sheet.waitFor({ state: "hidden" });
});

test("the question leaves with its app and with its person", async (t) => {
  const home = { question: question("q-1"), given: [] };
  const { page, sheet } = await openPage(t, home);
  await sheet.waitFor();
  await page.evaluate(() => { window.app = ""; });
  await page.clock.runFor(2100);
  await sheet.waitFor({ state: "hidden" });
  await page.evaluate(() => { window.app = "run-1"; });
  await page.clock.runFor(2100);
  await sheet.waitFor();
  await page.evaluate(() => elastosSheet.retireAll());
  await sheet.waitFor({ state: "hidden" });
});

test("a name from outside stays a name, and a wallet session answers in Inbox", async (t) => {
  const title = ["Let ", { name: `recipes${RLO}?seY` }, " open all your files?"];
  const home = { question: question("q-1", { title, answers: [] }), given: [] };
  const { page, sheet, press } = await openPage(t, home, { width: 390, height: 844 });
  await sheet.waitFor();
  const shown = await sheet.locator("h1").evaluate((node) => ({ text: node.textContent, apart: node.querySelector("bdi")?.textContent }));
  assert.equal(shown.text.includes(RLO), false);
  assert.equal(shown.apart, "recipes�?seY");
  // On a phone the whole question fits, and no button is cut off.
  const box = await sheet.boundingBox();
  assert.ok(box.x >= 0 && box.x + box.width <= 390 && box.y + box.height <= 844, JSON.stringify(box));
  await page.clock.runFor(800);
  await press("Answer in Inbox").click();
  assert.equal(await page.evaluate(() => window.inbox), 1);
  assert.equal(await sheet.isVisible(), false);
});

test("an app that asks whom the person means gets the contact that they press, however long the list is", async (t) => {
  const people = Array.from({ length: 40 }, (_, at) => ({ answer: `person:${String(at).padStart(32, "0")}`, label: `Friend ${at}` }));
  people[1].label = `Eve ${RLO}toN`;
  const home = { given: [], question: question("q-9", {
    title: [{ name: "letters" }, " asks whom you mean"], exactly: "message elastos://messaging/people/choose",
    answers: [...people, { answer: "no", label: "Nobody" }],
  }) };
  const { page, sheet, press, errors } = await openPage(t, home, { width: 390, height: 640 });
  await sheet.waitFor();
  await page.clock.runFor(1_000);
  assert.equal(await sheet.locator("h1").innerText(), "letters asks whom you mean");
  assert.ok(!(await sheet.innerText()).includes(RLO), "a contact's name turns nothing round");
  await press("Friend 39").click();
  await sheet.waitFor({ state: "hidden" });
  assert.deepEqual(home.given, [{ id: "q-9", answer: people[39].answer }]);
  assert.deepEqual(errors, []);
});
