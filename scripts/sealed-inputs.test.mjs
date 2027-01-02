// Home's page with the screens the apps supply. Device input stays on the page.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test, { after, before } from "node:test";
import { createHome, element, group, serve, soon } from "./lib/app-screen-fixture.mjs";
import { importProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";
import { SCREEN_PAGE } from "./lib/screen-page.mjs";

const scenes = (file) => readFileSync(new URL("../capsules/" + file, import.meta.url), "utf8")
  .trim().split("\n").map((line) => JSON.parse(line));
const chats = scenes("chat-room/app/screens.jsonl");
const assistant = scenes("assistant/sealed/tests/screens.jsonl").find((it) => it.scene === "a conversation").view;
const library = [
  element("split", "split", { side_label: "Places", main_label: "Photos", main_shown: true }),
  element("side", "group", group("column"), { parent: "split" }),
  element("main", "group", group("column"), { parent: "split" }),
];

// The two pages of Home around an app. They come from the server as the app's page does: a browser lets no page of
// another place ask this computer.
const around = {};

let engine, served;
before(async () => {
  const { chromium } = await importProductSmokePlaywright();
  engine = await chromium.launch(productSmokeLaunchOptions());
  served = await serve(async ({ url, send }) => {
    if (!around[url.pathname]) return false;
    send(200, around[url.pathname], "text/html");
    return true;
  });
});
after(async () => {
  await engine?.close();
  served?.server.closeAllConnections();
  served?.server.close();
});

async function open(t, app, elements, setup) {
  const home = createHome();
  served.current.home = home;
  home.answersRows = false;
  home.present(elements);
  const page = await engine.newPage();
  page.setDefaultTimeout(3_000);
  const errors = [];
  page.on("pageerror", (error) => errors.push(error.message));
  t.after(async () => { await page.close(); assert.deepEqual(errors, []); });
  if (setup) await page.addInitScript(setup);
  await page.goto(served.origin + SCREEN_PAGE + "?app=" + app + "&run=r1#home_token=t1");
  await page.locator("#screen:not([aria-busy])").waitFor();
  return { page, home };
}

const paste = (field, names) => field.evaluate((target, names) => {
  const data = new DataTransfer();
  data.setData("text/plain", "plain");
  for (const name of names) data.items.add(new File(["abc"], name, { type: name.endsWith("png") ? "image/png" : "text/plain" }));
  return target.dispatchEvent(new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true }));
}, names);

test("Chat keeps ordinary paste and hands a pasted picture to the conversation's file button", async (t) => {
  const { page, home } = await open(t, "chat-room", chats.find((it) => it.name === "friend").elements);
  const message = page.getByRole("textbox", { name: "Message" });
  await message.fill("draft");
  assert.equal(await paste(message, []), true);
  assert.equal(await paste(page.getByRole("searchbox").first(), ["wrong.png"]), true);
  assert.equal(await paste(message, ["photo.png"]), false);
  await soon("picture", () => home.given.length === 1);
  assert.deepEqual(home.given[0], { window: 0, id: "attach-5", seen: 1, row: null, uploads: ["up-1"] });
  assert.deepEqual(home.uploads.get("up-1"), {
    window: 0, id: "attach-5", name: "photo.png", media_type: "image/png", size: 3, parts: [[0, 3]],
  });
  assert.equal(await message.inputValue(), "draft");
  home.change("attach-5", { enabled: false });
  await page.locator('[data-id="attach-5"]:disabled').waitFor();
  assert.equal(await paste(message, ["wrong.png"]), true);
});

test("Chat's More menu accepts a native paste and keeps the single file rule in Community", async (t) => {
  const { page, home } = await open(t, "chat-room", chats.find((it) => it.name === "community").elements);
  await page.getByRole("button", { name: "More", exact: true }).click();
  await page.getByRole("menuitem", { name: "Paste a file or picture" }).click();
  const target = page.getByRole("dialog").getByRole("textbox");
  await target.waitFor();
  assert.ok(await target.evaluate((node) => node.matches(":focus")));
  await paste(target, ["one.txt", "two.txt"]);
  await page.getByText("Paste one file at a time.").waitFor();
  assert.equal(home.uploads.size, 0);
  await paste(target, ["one.txt"]);
  await soon("file", () => home.given.length === 1);
  assert.equal(home.given[0].id, "attach-4");
  assert.equal(home.uploads.get("up-1").name, "one.txt");
  assert.equal(home.said.some((what) => what.form_sent), false);
});

test("Library keeps the width between folders, clamps both inputs and leaves phone navigation alone", async (t) => {
  const { page, home } = await open(t, "library", library);
  const handle = page.getByRole("separator", { name: "Resize sidebar" });
  const width = () => page.locator('[data-id="side"]').evaluate((node) => node.offsetWidth);
  assert.equal(await width(), 220);
  await handle.press("ArrowLeft");
  assert.equal(await width(), 204);
  const { x, y } = await handle.boundingBox();
  await page.mouse.move(x + 5, y + 10);
  await page.mouse.down();
  await page.mouse.move(x + 205, y + 10);
  await page.mouse.up();
  assert.equal(await width(), 320);
  assert.equal(await handle.getAttribute("aria-valuenow"), "320");
  await handle.press("ArrowRight");
  assert.equal(await width(), 320);
  for (let n = 0; n < 10; n++) await handle.press("ArrowLeft");
  assert.equal(await width(), 180);
  await handle.press("ArrowRight");
  home.change("split", { main_label: "Documents" });
  await page.getByRole("region", { name: "Documents" }).waitFor();
  assert.equal(await width(), 196);
  await page.setViewportSize({ width: 390, height: 780 });
  await handle.waitFor({ state: "hidden" });
  await page.getByRole("button", { name: "Places" }).click();
  await page.getByRole("region", { name: "Places" }).waitFor();
  await page.setViewportSize({ width: 1100, height: 780 });
  await handle.waitFor();
  assert.equal(await width(), 196);
});

function speech() {
  window.steps = [];
  window.SpeechRecognition = class {
    start() { window.steps.push("start"); window.voice = this; }
    abort() { window.steps.push("abort"); }
  };
  navigator.mediaDevices.getUserMedia = async () => {
    window.steps.push("microphone");
    if (window.denied) throw new DOMException("Denied", "NotAllowedError");
    return { getTracks: () => [{ stop: () => window.steps.push("released") }] };
  };
}

test("Assistant asks first, then adds final words to the draft through ordinary field input", async (t) => {
  const { page, home } = await open(t, "assistant", assistant.elements, speech);
  const question = page.getByRole("textbox", { name: "Your question", exact: true });
  await question.fill("First");
  const dictate = page.getByRole("button", { name: "Dictate", exact: true });
  await dictate.click();
  await page.getByRole("button", { name: "Cancel", exact: true }).click();
  assert.deepEqual(await page.evaluate(() => window.steps), []);
  await dictate.click();
  await page.getByRole("button", { name: "Use microphone" }).click();
  await page.waitForFunction(() => window.voice);
  assert.deepEqual(await page.evaluate(() => window.steps), ["microphone", "released", "start"]);
  await page.evaluate(() => {
    const say = (isFinal, transcript) => window.voice.onresult({ resultIndex: 0, results: [{ isFinal, 0: { transcript } }] });
    say(false, "maybe");
    say(true, "second");
  });
  await page.getByRole("button", { name: "Stop dictation" }).click();
  assert.equal(await question.inputValue(), "First second");
  await soon("typed", () => home.said.some((it) => it.typed?.[1] === "First second"));
  assert.equal(home.said.some((it) => it.form_sent), false);
  assert.equal(await page.evaluate(() => window.steps.at(-1)), "abort");
});

test("Assistant keeps the draft on refusal and explains when dictation is unavailable", async (t) => {
  const { page } = await open(t, "assistant", assistant.elements, speech);
  await page.evaluate(() => { window.denied = true; });
  const input = page.getByRole("textbox", { name: "Your question", exact: true });
  await input.fill("keep");
  await page.getByRole("button", { name: "Dictate", exact: true }).click();
  await page.getByRole("button", { name: "Use microphone" }).click();
  await page.getByText("The microphone is unavailable. You can type your question.").waitFor();
  assert.equal(await input.inputValue(), "keep");
  assert.deepEqual(await page.evaluate(() => window.steps), ["microphone"]);
  const { page: unavailable } = await open(t, "assistant", assistant.elements, () => {
    window.SpeechRecognition = window.webkitSpeechRecognition = undefined;
  });
  await unavailable.getByText("Dictation is unavailable here. You can type your question.").waitFor();
  assert.equal(await unavailable.getByRole("button", { name: "Dictate" }).count(), 0);
});
