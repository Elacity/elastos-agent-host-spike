// The invite of People in Home's own panel, in a real browser: a card with a picture that another phone reads, one
// button that sends or copies it, and a field that takes one in. The screens are the app's own (tests/screens.json).
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { createServer } from "node:http";
import { join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import vm from "node:vm";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";
import { spoken } from "./words.mjs";

const root = fileURLToPath(new URL("../", import.meta.url));
const read = async (path) => spoken(await readFile(join(root, path), "utf8"));
const screens = JSON.parse(await read("capsules/people/tests/screens.json"));
const host = await read("capsules/home/browser/home-shell-host.js");
const MESSAGE = screens.invite.find((node) => node.kind === "code").text;
const NAME = "Bartholomew-Maximilian Featherst";
const MAYA = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
const SAM = "did:key:z6MkpTHR8VNsBxYAAWHut2Geadd9jSwuBV8xRoAnwWsdvktH";

// The page calls the host's own function, so its lazy import is tried too.
const drawPeopleInvite = host.slice(host.indexOf("const inviteFile"));
const PAGE = `<!doctype html><html lang="en"><meta name="viewport" content="width=device-width,initial-scale=1">
  <link rel="stylesheet" href="/style.css"><body><div class="home-host-shell">
  <section id="home-v2-frame" role="region" data-app="people" data-title="People"></section></div>
  <script type="module">
    import { paintFrame } from "/home-frame.js";
    import { lateFile } from "/home-later-part.js";
    ${drawPeopleInvite.slice(0, drawPeopleInvite.indexOf("\n}") + 2)}
    window.sent = []; window.copied = [];
    window.paint = (nodes, revision = 7) => paintFrame(document.querySelector("#home-v2-frame"), { revision, nodes }, null, null,
      () => true, async (body) => { window.sent.push(body); }, null, undefined,
      async (text) => { if (window.refuse) throw new Error("no"); window.copied.push(text); }, drawPeopleInvite);
    window.ready = true;
  </script>`;

async function home(t, { broken = "" } = {}) {
  const server = createServer(async (request, response) => {
    const path = new URL(request.url, "http://home.fixture").pathname;
    const type = path.endsWith(".js") ? "text/javascript" : path.endsWith(".css") ? "text/css" : "text/html; charset=utf-8";
    const body = path === "/" ? PAGE : broken && path.includes(broken) ? null
      : await readFile(join(root, `capsules/home/browser${path}`), "utf8").catch(() => null);
    // The rules that Home's page has for pictures (browser_capsules.rs).
    response.writeHead(body === null ? 404 : 200, { "content-type": type,
      "content-security-policy": "img-src 'self' blob: data:" }).end(body ?? "");
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  t.after(() => { server.closeAllConnections(); return new Promise((done) => server.close(done)); });
  const browser = await requireProductSmokePlaywright().chromium.launch({ ...productSmokeLaunchOptions(), headless: true });
  t.after(() => browser.close());
  return async (nodes, { phone = false, share } = {}) => {
    const context = await browser.newContext(phone
      ? { viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: phone === true, deviceScaleFactor: 2 }
      : { viewport: { width: 1280, height: 900 } });
    const page = await context.newPage();
    page.setDefaultTimeout(15000);
    const errors = [];
    page.on("pageerror", (error) => errors.push(String(error)));
    await page.addInitScript((ends) => {
      window.shared = [];
      Object.defineProperty(navigator, "share", { configurable: true, value: ends && (async (what) => {
        window.shared.push(what);
        if (ends !== "sent") throw new DOMException("no", ends);
      }) });
    }, share);
    await page.goto(`http://127.0.0.1:${server.address().port}/`);
    await page.waitForFunction(() => window.ready);
    await page.evaluate((shown) => window.paint(shown), nodes);
    return { page, panel: page.locator("#home-v2-frame"), errors };
  };
}

const person = (name, id) => screens.invite.map((node) => (node.kind === "code"
  ? { ...node, text: MESSAGE.replace(NAME, name).replace(MAYA, id) } : node));

test("two windows keep their own text when People changes the name field", async (t) => {
  const open = await home(t);
  const left = await open(screens["first-run"]);
  const right = await open(screens["first-run"]);
  const turn = async (nodes, revision) => {
    for (const { page } of [right, left]) {
      await page.evaluate(([screen, at]) => window.paint(screen, at), [nodes, revision]);
    }
  };
  const name = (view) => view.panel.getByRole("textbox");
  await name(left).fill("Rosa");
  await name(right).fill("Sam");
  await name(right).press("Enter");
  assert.deepEqual(await right.page.evaluate(() => window.sent),
    [{ app: "people", revision: 7, action: "name", text: "Sam" }]);
  await turn(screens.profile, 8);
  assert.equal(await name(left).inputValue(), "");
  await name(left).fill("New name");
  await turn(screens["first-run"], 9);
  assert.equal(await name(left).inputValue(), "Rosa");
  assert.equal(await name(right).inputValue(), "");
  await turn(screens.profile, 10);
  assert.equal(await name(left).inputValue(), "New name");
  assert.deepEqual(await left.page.evaluate(() => window.sent), []);
  assert.deepEqual([...left.errors, ...right.errors], []);
});

test("a computer shows a card that can be scanned, and copies the whole message", async (t) => {
  const open = await home(t);
  const { page, panel, errors } = await open(screens.invite);
  await panel.getByRole("heading", { name: "Invite someone you know" }).waitFor();
  const picture = panel.getByRole("img", { name: `${NAME}’s invite, to scan` });
  await picture.waitFor();
  const { side, shown } = await picture.evaluate(async (node) => {
    await node.decode();
    return { side: node.naturalWidth, shown: node.getBoundingClientRect().width };
  });
  assert(side >= 33 * 8 && shown >= 200, `${side} dots shown at ${shown}`);
  // What a phone's camera sees of this screen is the ID in the message.
  const seen = await page.evaluate(async (png) => {
    const { readQrPicture } = await import("/qr-picture.js?v=home-invite-1");
    const image = new Image();
    image.src = `data:image/png;base64,${png}`;
    await image.decode();
    return readQrPicture(image);
  }, (await page.screenshot()).toString("base64"));
  assert.equal(seen, MAYA);
  assert.doesNotMatch(await panel.innerText(), /did:key|Internet|network|Carrier|\bDID\b/, "nobody has to read a code");
  assert.match(await panel.innerText(), /Only people with your invite can find you\./);
  // By keyboard: the button copies and says so. Whoever cannot copy that way sees the message.
  await panel.getByRole("button", { name: "Copy invite" }).press("Enter");
  await panel.getByText("Copied.", { exact: true }).waitFor();
  assert.deepEqual(await page.evaluate(() => window.copied), [MESSAGE]);
  assert.equal(await panel.locator("code").isVisible(), false);
  await page.evaluate(() => { window.refuse = true; });
  await panel.getByRole("button", { name: "Copy invite" }).press("Enter");
  await panel.getByText("Could not be copied. Select it and copy it yourself.").waitFor();
  await panel.locator("code").waitFor({ state: "visible" });
  assert.equal(await panel.locator("code").innerText(), MESSAGE);
  assert.equal(await panel.getByRole("button", { name: "Scan an invite" }).count(), 0, "a computer has no camera to open");
  assert.deepEqual([await page.evaluate(() => window.sent), errors], [[], []]);
});

test("a German copy failure still shows the invite to select", async (t) => {
  const open = await home(t);
  // The language is there before the invite, or the person changes it while the invite stands on the screen.
  for (const changes of [false, true]) {
    const { page, panel, errors } = await open(changes ? screens.invite : []);
    if (changes) await panel.getByRole("button", { name: "Copy invite", exact: true }).waitFor();
    await page.evaluate(() => { elastosWords.set("de"); window.refuse = true; });
    if (!changes) await page.evaluate((nodes) => window.paint(nodes), screens.invite);
    await panel.getByRole("img").waitFor();
    await panel.getByRole("button", { name: "Einladung kopieren", exact: true }).press("Enter");
    await panel.getByText("Das konnte nicht kopiert werden. Markiere es und kopiere es selbst.").waitFor();
    await panel.locator("code").waitFor({ state: "visible" });
    assert.equal(await panel.locator("code").innerText(), MESSAGE);
    assert.equal(await panel.getByRole("button", { name: "Copy invite", exact: true }).count(), 0);
    assert.deepEqual(errors, []);
  }
});

test("a phone sends the message with its own sheet", async (t) => {
  const open = await home(t);
  for (const [share, says] of [["sent", ""], ["AbortError", ""], ["NotAllowedError", "Could not be sent. Select it and copy it yourself."]]) {
    const { page, panel, errors } = await open(screens.invite, { phone: true, share });
    const send = panel.getByRole("button", { name: "Send invite" });
    await send.tap();
    await page.waitForFunction(() => window.shared.length === 1);
    assert.deepEqual(await page.evaluate(() => window.shared), [{ text: MESSAGE }]);
    if (says) await panel.getByText(says).waitFor();
    assert.equal(await panel.locator(".home-invite > [role=status]").innerText(), says, share);
    assert.equal(await panel.locator("code").isVisible(), Boolean(says));
    const box = await send.boundingBox();
    assert(box.width >= 44 && box.height >= 44, JSON.stringify(box));
    assert.deepEqual(errors, []);
  }
  // Without that sheet the button copies.
  const { panel } = await open(screens.invite, { phone: true });
  await panel.getByRole("button", { name: "Copy invite" }).waitFor();
});

test("a phone scans another person's screen, and sends nothing before the person does", async (t) => {
  const open = await home(t);
  const maya = await open(screens.invite);
  await maya.panel.getByRole("img").waitFor();
  const sam = await open(person("Sam", SAM), { phone: "touch only" });
  const scan = sam.panel.getByRole("button", { name: "Scan an invite" });
  const take = async (buffer) => {
    const camera = sam.page.waitForEvent("filechooser");
    await scan.tap();
    const chooser = await camera;
    assert.equal(await chooser.element().getAttribute("capture"), "environment", "a phone opens its camera");
    await chooser.setFiles({ name: "photo.png", mimeType: "image/png", buffer });
  };
  const field = sam.panel.getByLabel("Did you get an invite? Paste it here");
  for (const nothing of [Buffer.from("no picture"), await sam.page.locator("h3").screenshot()]) {
    await take(nothing);
    await sam.panel.getByText("Nothing could be read. Take the picture again with the whole square in it.").waitFor();
    assert.equal(await field.inputValue(), "");
    await sam.page.evaluate(() => { document.querySelector(".home-invite > [role=status]").textContent = ""; });
  }
  await take(await maya.page.screenshot());
  await sam.panel.getByText("Scanned. Press Send to see who it is.").waitFor();
  assert.equal(await field.inputValue(), MAYA);
  assert.deepEqual(await sam.page.evaluate(() => window.sent), [], "the person has not said yes yet");
  await sam.panel.locator("form button:focus").waitFor();
  await sam.page.keyboard.press("Enter");
  await sam.page.waitForFunction(() => window.sent.length === 1);
  assert.deepEqual(await sam.page.evaluate(() => window.sent), [{ app: "people", revision: 7, action: "add", text: MAYA }]);
  assert.deepEqual(sam.errors, []);
});

test("without the card the message and Copy are there, and other codes stay as they are", async (t) => {
  const plain = await (await home(t, { broken: "qr-code.js" }))(screens.invite);
  await plain.panel.getByRole("button", { name: "Copy", exact: true }).click();
  assert.deepEqual(await plain.page.evaluate(() => window.copied), [MESSAGE]);
  assert.equal(await plain.panel.locator("code").innerText(), MESSAGE);
  assert.equal(await plain.panel.locator(".home-invite").count(), 0);

  const open = await home(t);
  const two = `Bo invites you to write to each other on Home.\n${MAYA}\n${SAM}`;
  for (const nodes of [screens.profile, [{ kind: "code", text: two }], [{ kind: "code", text: `Hello\n${MAYA}` }]]) {
    const { page, panel } = await open(nodes);
    await page.evaluate(() => import("/home-invite.js?v=home-invite-3"));
    const own = nodes === screens.profile;
    await panel.getByRole("button", { name: own ? "Copy ID" : "Copy", exact: true }).waitFor();
    if (own) assert.doesNotMatch(await panel.innerText(), /did:key:/);
    assert.equal(await panel.locator(".home-invite").count(), 0);
  }
});

test("the same invite is not drawn again, and another name is", async (t) => {
  const { page, panel } = await (await home(t))(screens.invite);
  await panel.getByRole("button", { name: "Copy invite" }).focus();
  await page.evaluate((shown) => window.paint(shown, 8), screens.invite);
  assert.equal(await panel.locator("button:focus").innerText(), "Copy invite", "news do not take the focus");
  await page.evaluate((shown) => window.paint(shown, 9), person("<b>Maya</b>", MAYA));
  await panel.getByRole("img", { name: "<b>Maya</b>’s invite, to scan" }).waitFor();
  assert.equal(await panel.locator(".home-invite").count(), 1);
});

test("only People gets a card, and the app writes the message that the page reads", async () => {
  const chosen = host.match(/drawFrom: (\(app\) => \(app === "people" \? drawPeopleInvite : undefined\)),/)[1];
  const draws = vm.runInNewContext(`const drawPeopleInvite = "draws"; ${chosen}`);
  assert.deepEqual(["people", "documents", ""].map(draws), ["draws", undefined, undefined]);
  assert.match(await read("capsules/people/src/view.rs"), /"\{who\} invites you to write to each other on Home\.\\n/);
});

test("in another language too, a message that could not be copied or sent is there to copy", async (t) => {
  const open = await home(t);
  for (const [phone, name, says] of [[false, "Einladung kopieren", "home.could_not_be_copied_select_it_and_copy_it"],
    [true, "Einladung senden", "home.could_not_be_sent_select_it_and_copy_it"]]) {
    const { page, panel, errors } = await open([], { phone, share: phone ? "NotAllowedError" : undefined });
    await page.evaluate((nodes) => { elastosWords.set("de"); window.refuse = true; window.paint(nodes); }, screens.invite);
    await panel.getByRole("button", { name, exact: true }).click();
    await panel.getByText(await page.evaluate((key) => say(key), says)).waitFor();
    await panel.locator("code").waitFor({ state: "visible" });
    assert.equal(await panel.locator("code").innerText(), MESSAGE);
    assert.deepEqual(errors, []);
  }
});
