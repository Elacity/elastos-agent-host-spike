import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import http from "node:http";
import { extname, join } from "node:path";
import test from "node:test";
import { requireProductSmokePlaywright } from "./product-smoke-browser.mjs";

// Home's own page draws every screen of the sealed Assistant at desktop and at phone size. The screens come from the app
// itself: `cargo test` in capsules/assistant/sealed holds tests/screens.jsonl to what the app says now.
const root = new URL("../capsules/home/browser/", import.meta.url);
const types = { ".css": "text/css", ".js": "text/javascript", ".svg": "image/svg+xml" };
const scenes = (await readFile(new URL("../capsules/assistant/sealed/tests/screens.jsonl", import.meta.url), "utf8"))
  .trim().split("\n").map((line) => JSON.parse(line));
const SIZES = { desk: { width: 1180, height: 780 }, phone: { width: 390, height: 780 }, narrow: { width: 320, height: 640 } };
const shots = process.env.SMOKE_SCREENSHOTS || "";

const page_ = `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
  <script src="/apps/home/elastos-theme.js"></script><link rel="stylesheet" href="/apps/home/elastos-ui.css"><link rel="stylesheet" href="/apps/home/gui/screen/screen.css">
  </head><body class="el-app"><div id="screen-window" class="s-window"><main id="screen"></main><div id="screen-over" class="s-layers"></div><p id="screen-said" class="s-said" role="status"></p></div>
  <script type="module">
    import { createLife } from "/apps/home/drawing-mount.js";
    import { createLayers } from "/apps/home/drawing-layers.js";
    import { createMenus } from "/apps/home/gui/screen/menu.js";
    import { createPainter } from "/apps/home/gui/screen/paint.js";
    import { createSayer, Refused } from "/apps/home/gui/screen/link.js";
    import { widthClass } from "/apps/home/gui/screen/words.js";
    const root = document.getElementById("screen");
    window.did = [];
    const width = () => widthClass(root.clientWidth);
    root.classList.toggle("s-compact", width() === "compact");
    const nothing = () => {};
    const said = async (what) => {
      window.did.push(what);
      if (window.lost) throw new Error("no answer");
      if (window.lateLoss && what.typed?.[1] === window.lateLoss) {
        window.lateLoss = null;
        await new Promise((resolve) => { window.releaseLate = resolve; });
        window.lateDone = true;
        throw new Error("no answer");
      }
    };
    let written = 0;
    const wrote = async ({ text, seen }) => {
      await window.holds;
      if (window.lost) throw new Error("no answer");
      if (window.refuses) {
        if (window.refuses === "once") window.refuses = false;
        throw new Refused("invalid", "This text has a sign that Home does not take.", 400);
      }
      // As Home: what was written for an editor that is gone belongs nowhere.
      if (seen < window.begins) throw new Refused("conflict", "This is not there any more.");
      window.did.push({ wrote: text });
      return { revision: written = Math.max(written, seen) + 1 };
    };
    // With window.queued all goes through Home's own queue, one request at a time.
    const sayer = createSayer({ async say(says, signal) {
      const ended = new Promise((_, reject) => signal.addEventListener("abort", () => reject(signal.reason)));
      if (window.stuck) await ended;
      if (says.some((it) => it.wrote || it.did.typed)) await Promise.race([window.holds, ended]);
      const answers = [];
      for (const { did, wrote: text } of says) {
        const answer = did ? said(did) : wrote(text);
        answers.push(await answer.then((ok) => ({ ok }), (error) => {
          if (error instanceof Refused) return { refused: { why: error.why, said: error.message } };
          throw error;
        }));
      }
      return answers;
    } }, { refused: () => {} });
    const queued = (kind, one) => (what) => window.queued ? sayer.say({ [kind]: what }) : one(what);
    const picture = async () => "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='64' height='64'><rect width='64' height='64' fill='teal'/></svg>";
    const life = createLife();
    const over = document.getElementById("screen-over");
    const layers = createLayers({ box: document.getElementById("screen-window"), root, over, life, takesKeys: () => true });
    window.painter = createPainter(root, { over, layers, menus: createMenus({ over, life }), drawn: () => 1, did: queued("did", said), wrote: queued("wrote", wrote), letGo: sayer.letGo, tell: nothing, width, picture, copy: nothing,
      forgetPicture: nothing, media: nothing, openLink: nothing, leave: nothing, choose: nothing, bring: nothing });
    window.ready = true;
  </script></body></html>`;

async function serve() {
  const server = http.createServer(async (request, response) => {
    const { pathname } = new URL(request.url, "http://localhost");
    if (pathname === "/") return response.writeHead(200, { "content-type": "text/html" }).end(page_);
    try {
      const file = await readFile(new URL(pathname.replace("/apps/home/", ""), root));
      response.writeHead(200, { "content-type": types[extname(pathname)] || "application/octet-stream" }).end(file);
    } catch {
      response.writeHead(pathname === "/favicon.ico" ? 204 : 404).end();
    }
  });
  await new Promise((ready, reject) => server.once("error", reject).listen(0, "127.0.0.1", ready));
  return server;
}

async function open(t, args = []) {
  const browser = await requireProductSmokePlaywright().chromium.launch({ args });
  t.after(() => browser.close());
  const server = await serve();
  t.after(async () => {
    server.closeAllConnections();
    await new Promise((done) => server.close(done));
  });
  return async (view, viewport) => {
    const page = await browser.newPage({ viewport });
    const wrong = [];
    page.on("pageerror", (error) => wrong.push(error.message));
    page.on("console", (message) => { if (message.type() === "error") wrong.push(message.text()); });
    await page.goto(`http://127.0.0.1:${server.address().port}/`);
    await page.waitForFunction(() => window.ready);
    await page.evaluate((next) => window.painter.apply(next), view);
    // Two frames: rows are measured in the first and placed in the second.
    await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
    assert.deepEqual(wrong, []);
    return page;
  };
}

/** What a person cannot use: a control without a name, or one that stands outside of what can be reached. */
const unusable = () => {
  const found = [];
  const shown = (node) => node.getClientRects().length > 0 && !node.closest("[aria-hidden='true']");
  const inside = document.querySelector("dialog[open]") || document;
  for (const node of inside.querySelectorAll("button, input, textarea, select, a[href], [role='option'], [role='article'], [role='tab']")) {
    if (!shown(node)) continue;
    const label = node.getAttribute("aria-label") || node.innerText || node.labels?.[0]?.innerText || node.title || "";
    if (!label.trim()) found.push(`no name: ${node.outerHTML.slice(0, 160)}`);
    const { left, right } = node.getBoundingClientRect();
    if (left < -1 || right > innerWidth + 1) found.push(`out of the window (${left}, ${right}): ${label.slice(0, 80)}`);
  }
  if (document.documentElement.scrollWidth > innerWidth + 1) found.push("the page scrolls sideways");
  const screen = document.getElementById("screen");
  if (screen.scrollWidth > screen.clientWidth + 1) found.push(`the screen scrolls sideways: ${screen.scrollWidth} in ${screen.clientWidth}`);
  return found;
};

test("the app has screens to draw", () => {
  assert(scenes.length >= 15, `${scenes.length} scenes`);
});

for (const [size, viewport] of Object.entries(SIZES)) {
  test(`every screen can be read and used at ${size} size`, async (t) => {
    const draw = await open(t);
    const wrong = [];
    for (const { scene, view } of scenes) {
      const page = await draw(view, viewport);
      for (const found of await page.evaluate(unusable)) wrong.push(`${scene}: ${found}`);
      if (shots) await page.screenshot({ path: join(shots, `sealed-assistant-${size}-${scene.replaceAll(" ", "-")}.png`) });
      await page.close();
    }
    assert.deepEqual(wrong, []);
  });
}

const the = (name) => {
  const found = scenes.find((scene) => scene.scene === name);
  assert(found, `there is no scene named ${name}`);
  return found.view;
};

test("the agent's outcome and draft name fit in the row at each width", async (t) => {
  const draw = await open(t);
  const view = structuredClone(the("the agents"));
  const detail = "On · Its plan is done, all 3 steps. draft-abcdefgh.md";
  view.rows.agents.rows[0][1].cells[1][0].text = detail;
  for (const viewport of Object.values(SIZES)) {
    const page = await draw(view, viewport);
    const fits = await page.getByText(detail, { exact: true }).evaluate((node) =>
      node.scrollWidth <= node.clientWidth && node.scrollHeight <= node.clientHeight);
    assert.ok(fits, `the result is cut off at ${viewport.width}px`);
    await page.close();
  }
});

test("a conversation: the list, the messages and the field stand beside each other on a desk", async (t) => {
  const draw = await open(t);
  const page = await draw(the("a conversation"), SIZES.desk);
  const list = await page.getByRole("listbox", { name: "Conversations" }).boundingBox();
  const messages = await page.getByRole("log", { name: "Messages" }).boundingBox();
  const field = await page.getByRole("textbox", { name: "Your question" }).boundingBox();
  assert(list.x + list.width <= messages.x + 1, "the list stands left of the messages");
  assert(messages.height > 300, `the messages have ${messages.height} px`);
  assert(field.y >= messages.y + messages.height - 1 && field.y + field.height <= SIZES.desk.height, "the field stands below and in view");
  await page.getByText("RAL 9016, because it has much light.").waitFor({ state: "visible" });
});

for (const [size, viewport] of Object.entries(SIZES)) {
  test(`the field stands at the foot in every conversation, a new one too, at ${size} size`, async (t) => {
    const draw = await open(t);
    for (const name of ["the first conversation", "an empty Home", "a conversation", "an answer that is being written", "a file goes along", "the conversation alone"]) {
      const page = await draw(the(name), viewport);
      const card = page.locator(".s-chat-form");
      const { y, height } = await card.boundingBox();
      const foot = viewport.height - y - height;
      assert(foot >= 0 && foot <= 24, `${name}: ${foot} px are left under the field`);
      const [box, field] = [await card.boundingBox(), await page.getByRole("textbox", { name: "Your question" }).boundingBox()];
      for (const tool of [/^Add files$/, /^Write a long text$/, /^Model: |^Model$/, /^Send$/]) {
        const place = await card.getByRole("button", { name: tool }).boundingBox();
        assert(place.y >= field.y + field.height - 1 && place.y + place.height <= box.y + box.height, `${name}: ${tool} belongs to the field`);
        assert(place.x >= box.x && place.x + place.width <= box.x + box.width, `${name}: ${tool} is inside`);
      }
      await page.close();
    }
  });
}

test("a new conversation greets in the middle of the room, and the field says what it is for", async (t) => {
  const draw = await open(t);
  for (const viewport of [SIZES.desk, SIZES.phone]) {
    const page = await draw(the("the first conversation"), viewport);
    const greeting = await page.getByRole("heading", { name: "What\u2019s on your mind?" }).boundingBox();
    const card = await page.locator(".s-chat-form").boundingBox();
    assert(Math.abs(greeting.x + greeting.width / 2 - card.x - card.width / 2) < 2, "over the middle of the field");
    const middle = greeting.y + greeting.height / 2;
    assert(middle > viewport.height * 0.25 && middle < viewport.height * 0.6, `the greeting stands at ${middle} of ${viewport.height}`);
    assert.equal(await page.getByRole("textbox", { name: "Your question" }).getAttribute("placeholder"), "Your question");
    assert(card.width <= 760, `a line that is good to read: ${card.width}`);
  }
});

/** Two frames of the page, or a failure when the page draws none in this time. */
const frames = (page, ms = 5_000) => page.evaluate((ms) => new Promise((done, fail) => {
  const late = setTimeout(() => fail(new Error(`no frame in ${ms} ms`)), ms);
  requestAnimationFrame(() => requestAnimationFrame(() => {
    clearTimeout(late);
    done();
  }));
}), ms);

/** Waits until the list stands at this place and stays there over two frames. */
async function standsAt(page, list, place, why) {
  const view = await list.elementHandle();
  await page.waitForFunction(([view, place]) => view.scrollTop === place, [view, place], { polling: 50, timeout: 5_000 })
    .catch(() => {});
  await frames(page);
  assert.equal(await view.evaluate((view) => view.scrollTop), place, why);
}

/** The greatest scroll place of this list, as the browser clamps it. */
const greatest = (list) => list.evaluate((view) => {
  const place = view.scrollTop;
  view.scrollTop = view.scrollHeight;
  const end = view.scrollTop;
  view.scrollTop = place;
  return end;
});

/** A conversation whose room is 12 px lower than itself, read from its newest words. */
async function aLittleLonger(t, args = []) {
  const draw = await open(t, args);
  const page = await draw(the("a conversation"), SIZES.desk);
  const list = page.getByRole("log", { name: "Messages" });
  const whole = await list.evaluate((view) => view.firstElementChild.getBoundingClientRect().height);
  const room = await list.evaluate((view) => view.clientHeight);
  await page.setViewportSize({ width: SIZES.desk.width, height: Math.round(SIZES.desk.height - room + whole - 12) });
  await frames(page);
  const more = await list.evaluate((view) => view.scrollHeight - view.clientHeight);
  assert(more > 0 && more <= 24, `the conversation is ${more} px longer than its room`);
  const top = () => list.evaluate((view) => view.scrollTop);
  const stood = await top();
  const end = await greatest(list);
  assert.equal(stood, end, "it begins at its newest words");
  await list.hover();
  return { page, list, more: end, top };
}

test("a conversation that is a little longer than its room can be read from its top", { timeout: 60_000 }, async (t) => {
  const { page, list } = await aLittleLonger(t);
  await page.mouse.wheel(0, -20_000);
  await standsAt(page, list, 0, "the wheel comes to its top");
});

test("small steps of the wheel go up a conversation that is a little longer than its room", { timeout: 60_000 }, async (t) => {
  const { page, list, more, top } = await aLittleLonger(t);
  const view = await list.elementHandle();
  let before = more;
  for (let step = 0; before > 0 && step < 24; step += 1) {
    await page.mouse.wheel(0, -2);
    await page.waitForFunction(([view, before]) => view.scrollTop < before, [view, before], { polling: 50, timeout: 5_000 })
      .catch(() => {});
    await frames(page);
    const now = await top();
    assert(now < before, `step ${step} of the wheel stays up: ${before} to ${now}`);
    before = now;
  }
  assert.equal(before, 0, "small steps come to its top");
  await page.mouse.wheel(0, 2);
  await standsAt(page, list, more, "a step down near its end follows the newest words again");
});

test("steps of half a point go up a conversation that is a little longer than its room", { timeout: 60_000 }, async (t) => {
  const { page, list, more } = await aLittleLonger(t, ["--force-device-scale-factor=2"]);
  const step = (by) => list.evaluate((view, by) => {
    view.scrollTop += by;
    return view.scrollTop;
  }, by);
  for (let place = more - 0.5; place >= 0; place -= 0.5) {
    assert.equal(await step(-0.5), place, "this display stands at half points");
    await standsAt(page, list, place, `half a point up stays at ${place}`);
    await list.evaluate((view) => view.dispatchEvent(new Event("scroll")));
    await standsAt(page, list, place, `it stays at ${place} when the list hears of it again`);
  }
  await step(0.5);
  await frames(page);
  await standsAt(page, list, await greatest(list), "half a point down near its end follows the newest words again");
});

test("a conversation at its end stays there when its room changes", { timeout: 60_000 }, async (t) => {
  const draw = await open(t);
  const page = await draw(the("a conversation"), SIZES.desk);
  const list = page.getByRole("log", { name: "Messages" });
  const whole = await list.evaluate((view) => view.firstElementChild.getBoundingClientRect().height);
  const room = await list.evaluate((view) => view.clientHeight);
  const height = Math.round(SIZES.desk.height - room + whole - 40);
  for (const change of [0, 4, -30]) {
    await page.setViewportSize({ width: SIZES.desk.width, height: height + change });
    await frames(page);
    const [top, end] = await list.evaluate((view) => [view.scrollTop, view.scrollHeight - view.clientHeight]);
    assert(end > 24, `the conversation is ${end} px longer than its room`);
    assert.equal(top, end, `it follows its end when the room changes by ${change} px`);
  }
});

test("a half-point step stays after the room of a conversation changes", { timeout: 60_000 }, async (t) => {
  const draw = await open(t, ["--force-device-scale-factor=2"]);
  const page = await draw(the("a conversation"), SIZES.desk);
  const list = page.getByRole("log", { name: "Messages" });
  const whole = await list.evaluate((view) => view.firstElementChild.getBoundingClientRect().height);
  const room = await list.evaluate((view) => view.clientHeight);
  const height = Math.round(SIZES.desk.height - room + whole - 40);
  for (const change of [0, 4, -30]) {
    await page.setViewportSize({ width: SIZES.desk.width, height: height + change });
    await frames(page);
    const top = await list.evaluate((view) => view.scrollTop);
    const end = await greatest(list);
    assert(end > 24, `the conversation is ${end} px longer than its room`);
    assert.equal(top, end, `it follows its end when the room changes by ${change} px`);
    const place = end - 0.5;
    assert.equal(await list.evaluate((view, place) => {
      view.scrollTop = place;
      return view.scrollTop;
    }, place), place, "this display stands at half points");
    await standsAt(page, list, place, `half a point up right after the resize of ${change} px stays`);
    await list.evaluate((view, end) => { view.scrollTop = end; }, end);
    await frames(page);
  }
});

test("the wait for frames ends when the page draws no more", { timeout: 60_000 }, async (t) => {
  const draw = await open(t);
  const page = await draw(the("a conversation"), SIZES.desk);
  await page.evaluate(() => {
    const frame = window.requestAnimationFrame.bind(window);
    window.requestAnimationFrame = (next) => frame((at) => {
      window.requestAnimationFrame = () => 0;
      next(at);
    });
  });
  const late = new Promise((done) => setTimeout(() => done("still waiting"), 3_000));
  const ended = frames(page, 500).then(() => "drawn", (error) => error.message);
  assert.match(await Promise.race([ended, late]), /no frame/);
});

test("an answer stands on the page as text, and only the person's own words have a bubble", async (t) => {
  const draw = await open(t);
  const page = await draw(the("a conversation"), SIZES.desk);
  const back = (text) => page.locator(".s-bubble", { hasText: text }).first().evaluate((node) => getComputedStyle(node).backgroundColor);
  assert.equal(await back("RAL 9016, because it has much light."), "rgba(0, 0, 0, 0)");
  assert.notEqual(await back("And for the hall?"), "rgba(0, 0, 0, 0)");
});

test("a question goes out with Enter, and Shift with Enter makes a new line", async (t) => {
  const draw = await open(t);
  const page = await draw(the("the first conversation"), SIZES.phone);
  const field = page.getByRole("textbox", { name: "Your question" });
  await field.fill("Which white");
  await field.press("Shift+Enter");
  await field.pressSequentially("is warm?");
  await field.press("Enter");
  const sent = (await page.evaluate(() => window.did)).filter((what) => what.form_sent);
  assert.deepEqual(sent, [{ form_sent: ["composer", [{ id: "question", value: { text: "Which white\nis warm?" } }]] }]);
});

test("a text that is too long reaches the app whole, also in letters of four bytes", async (t) => {
  const draw = await open(t);
  const smiles = (many) => "\u{1f600}".repeat(many);
  for (const [scene, id, name, long] of [
    ["the instructions", "notes", "Notes on this Home", ` ${smiles(4_001)}`],
    ["the instructions", "instruction", "Instructions for the model", ` ${smiles(8_001)}`],
    ["a name for a project", "asked-name", "Name", `${" ".repeat(12)}${smiles(51)}`],
  ]) {
    const page = await draw(the(scene), SIZES.desk);
    const field = page.getByRole("textbox", { name });
    await field.fill(long);
    await field.blur();
    const told = (await page.evaluate(() => window.did)).flatMap((what) => what.typed?.[0] === id ? [what.typed[1]] : []);
    assert.equal(told.at(-1) === long, true, `${name}: the app gets ${told.at(-1)?.length} of ${long.length}`);
    assert.equal(await field.inputValue() === long, true, `${name}: all of it stays in the field`);
    await page.close();
  }
});

for (const [name, what] of [["Back", "left"], ["Add it to the question", "confirmed"]]) {
  test(`"${name}" at a long text waits until Home has its last letters`, async (t) => {
    const draw = await open(t);
    const page = await draw(the("a long text"), SIZES.desk);
    const text = page.getByRole("textbox", { name: "Write or paste here" });
    const did = () => page.evaluate(() => window.did.filter((what) => !what.selected));
    // The first letter is on its way when the next ones and the press come.
    await page.evaluate(() => { window.queued = true; window.holds = new Promise((done) => { window.release = done; }); });
    await text.pressSequentially("The end");
    await page.getByRole("button", { name, exact: true }).click();
    await frames(page);
    assert.deepEqual(await did(), [], "the app would read a text without its end");
    await page.evaluate(() => window.release());
    await page.waitForFunction((what) => window.did.some((did) => did[what]), what);
    const all = await did();
    assert.equal(all.slice(0, -1).map((one) => one.wrote).join(""), "The end");
    assert.deepEqual(all.at(-1), { [what]: "asked" });
    // Home does not take the letters: the editor stays and says so.
    await page.evaluate(() => { window.lost = true; window.did = []; });
    await text.press("End");
    await text.pressSequentially("!");
    await page.getByRole("button", { name, exact: true }).click();
    await page.getByText("your text is still here", { exact: false }).waitFor({ state: "visible" });
    assert.deepEqual(await did(), []);
    assert.equal(await text.inputValue(), "The end!");
    // Once Home answers, one press is enough.
    await page.evaluate(() => { window.lost = false; });
    await page.getByRole("button", { name, exact: true }).click();
    await page.waitForFunction((what) => window.did.some((did) => did[what]), what);
    assert.deepEqual((await did()).slice(-2), [{ wrote: "!" }, { [what]: "asked" }]);
    await page.close();
  });
}

for (const way of ["Back", "Escape"]) {
  test(`"${way}" at a long text leads out, also when Home never takes the text`, async (t) => {
    const draw = await open(t);
    for (const why of ["refuses", "lost", "hangs"]) {
      const page = await draw(the("a long text"), SIZES.desk);
      const text = page.locator("dialog textarea");
      const did = () => page.evaluate(() => window.did.filter((what) => !what.selected && !what.wrote));
      const leave = () => (way === "Escape" ? text.press("Escape") : page.getByRole("button", { name: way, exact: true }).click());
      const says = page.getByText("is not saved yet. Close once more to close without it.", { exact: false });
      await page.evaluate((why) => {
        window.queued = true;
        if (why === "hangs") window.holds = new Promise(() => {});
        else window[why] = true;
        // Nobody waits here for the time that a person waits.
        const later = window.setTimeout;
        window.setTimeout = (what, ms, ...more) => later(what, Math.min(ms, 300), ...more);
        const now = performance.now.bind(performance);
        performance.now = () => now() * 30;
      }, why);
      await text.press("End");
      await text.pressSequentially("!");
      await leave();
      await says.waitFor({ state: "visible" });
      assert.deepEqual(await did(), [], `${why}: they hear first what is lost`);
      assert.ok((await text.inputValue()).endsWith("!"));
      // What they write after that was not in it.
      await text.pressSequentially("?");
      await says.waitFor({ state: "detached" });
      await leave();
      await says.waitFor({ state: "visible" });
      assert.deepEqual(await did(), []);
      await leave();
      await page.waitForFunction(() => window.did.some((did) => did.left));
      assert.deepEqual(await did(), [{ left: "asked" }], why);
      await page.close();
    }
  });
}

test("what somebody writes after the second Back is not thrown away with the words before", async (t) => {
  const draw = await open(t);
  const page = await draw(the("a long text"), SIZES.desk);
  const text = page.locator("dialog textarea"), back = page.getByRole("button", { name: "Back", exact: true });
  const says = page.getByText("is not saved yet. Close once more to close without it.", { exact: false });
  const left = () => page.evaluate(() => window.did.filter((did) => did.left).length);
  await page.evaluate(() => {
    window.queued = true;
    window.holds = new Promise(() => {});
    const later = window.setTimeout;
    window.setTimeout = (what, ms, ...more) => later(what, ms === 8_000 ? 300 : ms, ...more);
    const now = performance.now.bind(performance);
    performance.now = () => now() * 30;
  });
  await text.press("End");
  await text.pressSequentially("!");
  await back.click();
  await says.waitFor({ state: "visible" });
  // This one waits a second for Home, and in that second they write on.
  await back.click();
  await text.press("End");
  await text.pressSequentially("?");
  await page.waitForTimeout(1_500);
  assert.equal(await left(), 0);
  assert.ok((await text.inputValue()).endsWith("!?"));
  await back.click();
  await says.waitFor({ state: "visible" });
  assert.equal(await left(), 0, "they hear first what is lost");
  await back.click();
  await page.waitForFunction(() => window.did.some((did) => did.left));
  await page.close();
});

test("Back leads out when Home has the text and never answers the press", async (t) => {
  const draw = await open(t);
  const page = await draw(the("a long text"), SIZES.desk);
  await page.evaluate(() => {
    window.queued = true;
    window.stuck = true;
    window.clock = 0;
    performance.now = () => window.clock;
  });
  const did = () => page.evaluate(() => window.did.filter((what) => !what.selected));
  const back = page.getByRole("button", { name: "Back", exact: true });
  await back.click();
  // A quick second press ends nothing that Home may still answer.
  await back.click();
  await frames(page);
  await page.evaluate(() => { window.stuck = false; });
  await frames(page);
  assert.deepEqual(await did(), []);
  await page.evaluate(() => { window.clock = 9_000; });
  await back.click();
  await page.waitForFunction(() => window.did.some((did) => did.left));
  assert.ok((await did()).every((what) => what.left === "asked"));
  await page.close();
});

test("an editor that opened while the page did not look has nothing of the one before it", async (t) => {
  const draw = await open(t);
  const view = the("a long text");
  const has = (begins, revision, text) => ({ ...view, texts: [{ id: "long-text", begins, revision, text, marks: [] }] });
  const says = (page) => page.getByText("is not saved yet. Close once more to close without it.", { exact: false });
  // Home refused the last words, or nobody knows whether it has them.
  for (const why of ["refuses", "lost"]) {
    const page = await draw(has(0, 1, "Old"), SIZES.desk);
    const text = page.locator("dialog textarea");
    const back = page.getByRole("button", { name: "Back", exact: true });
    await page.evaluate((why) => { window[why] = true; }, why);
    await text.press("End");
    await text.pressSequentially(" and unsent");
    await back.click();
    await says(page).waitFor({ state: "visible" });
    await page.evaluate(([why, next]) => {
      window[why] = false;
      window.begins = 3;
      window.did = [];
      window.painter.apply(next);
      window.stands = document.querySelector("dialog textarea");
    }, [why, has(3, 4, "New")]);
    await frames(page);
    assert.equal(await text.inputValue(), "New", why);
    assert.equal(await page.locator("dialog").count(), 1);
    assert.equal(await says(page).count(), 0, "that was said of the one before");
    // It takes words, and only those that are written in it.
    await text.press("End");
    await text.pressSequentially("!");
    await page.waitForFunction(() => window.did.some((did) => did.wrote));
    // What Home says of the same editor changes nothing under the person's hands.
    await page.evaluate((next) => window.painter.apply(next), has(3, 9, "New!"));
    assert.equal(await page.evaluate(() => document.querySelector("dialog textarea") === window.stands), true);
    // The page repeats the late words of the former one for a while.
    await page.waitForTimeout(2_500);
    assert.equal(await text.inputValue(), "New!", why);
    assert.deepEqual((await page.evaluate(() => window.did)).filter((what) => what.wrote), [{ wrote: "!" }], why);
    await page.close();
  }
});

test("a Back that waited in the editor before says and does nothing in the next one", async (t) => {
  const draw = await open(t);
  const view = the("a long text");
  const has = (begins, revision, text) => ({ ...view, texts: [{ id: "long-text", begins, revision, text, marks: [] }] });
  const page = await draw(has(0, 1, "Old"), SIZES.desk);
  const text = page.locator("dialog textarea"), back = page.getByRole("button", { name: "Back", exact: true });
  const leaves = () => page.evaluate(() => window.did.filter((what) => what.left || what.wrote));
  await page.evaluate(() => { window.holds = new Promise((done) => { window.answer = done; }); });
  await text.press("End");
  await text.pressSequentially(" and on its way");
  await back.click();
  // Meanwhile another page closed that editor and opened one with the same name.
  await page.evaluate((next) => {
    window.begins = 3;
    window.did = [];
    window.painter.apply(next);
    window.answer();
  }, has(3, 4, "New"));
  await page.waitForTimeout(500);
  assert.equal(await text.inputValue(), "New");
  assert.equal(await page.getByText("is not saved yet", { exact: false }).count(), 0, "that is about the words before");
  assert.deepEqual(await leaves(), []);
  await back.click();
  await page.waitForFunction(() => window.did.some((what) => what.left));
  assert.deepEqual(await leaves(), [{ left: "asked" }]);
});

test("Cancel leads out of a dialog whose words Home never answers", async (t) => {
  const draw = await open(t);
  const page = await draw(the("a name for a project"), SIZES.desk);
  await page.evaluate(() => {
    window.queued = true;
    window.holds = new Promise(() => {});
    window.clock = 0;
    performance.now = () => window.clock;
  });
  const did = () => page.evaluate(() => window.did);
  const field = page.locator("dialog input").first();
  await field.fill("Garden");
  await field.blur();
  const cancel = page.getByRole("button", { name: "Cancel", exact: true });
  // A quick second press ends nothing that Home may still answer.
  await cancel.click();
  await cancel.click();
  await frames(page);
  assert.deepEqual(await did(), []);
  // Home answers other requests, and never the one with the words.
  await page.evaluate(() => { window.clock = 9_000; });
  await cancel.click();
  await page.waitForFunction(() => window.did.some((did) => did.left));
  assert.deepEqual((await did()).filter((what) => !what.left), []);
  await page.close();
});

test("whoever presses Back again and again hears it all the same", async (t) => {
  const draw = await open(t);
  const page = await draw(the("a long text"), SIZES.desk);
  await page.evaluate(() => {
    window.queued = true;
    window.holds = new Promise(() => {});
    const later = window.setTimeout;
    window.setTimeout = (what, ms, ...more) => later(what, Math.min(ms, 600), ...more);
  });
  await page.locator("dialog textarea").pressSequentially("!");
  const heard = await page.evaluate(async () => {
    const [back] = [...document.querySelectorAll("dialog button")].filter((one) => one.textContent === "Back");
    const note = document.querySelector("dialog > .s-problem");
    for (let press = 0; press < 25 && !note.textContent; press += 1) {
      back.click();
      await new Promise((done) => setTimeout(done, 100));
    }
    return note.textContent;
  });
  assert.match(heard, /is not saved yet/);
  await page.close();
});

test("a press waits for every word, however often the app writes meanwhile", async (t) => {
  const draw = await open(t);
  const scene = the("a long text");
  const page = await draw(scene, SIZES.desk);
  await page.evaluate(() => {
    window.next = () => {
      const go = window.release;
      window.holds = new Promise((done) => { window.release = done; });
      go?.();
    };
    window.next();
    // Home refuses the letter where it was, each time that the app wrote before it.
    window.refuses = true;
  });
  await page.locator("dialog textarea").pressSequentially("m");
  await page.getByRole("button", { name: "Add it to the question", exact: true }).click();
  for (const [revision, text] of [[50, "One "], [60, "One two "], [70, "One two three "]]) {
    await page.evaluate(([view, texts]) => {
      window.painter.apply({ ...view, texts });
      window.next();
    }, [scene, [{ id: "long-text", revision, text, marks: [] }]]);
    await frames(page);
    assert.ok(!await page.evaluate(() => window.did.some((did) => did.confirmed)), "a letter is still on its way");
  }
  await page.evaluate(() => { window.refuses = false; window.next(); });
  await page.waitForFunction(() => window.did.some((did) => did.confirmed));
  assert.deepEqual(await page.evaluate(() => window.did.filter((what) => !what.selected)), [{ wrote: "m" }, { confirmed: "asked" }]);
  await page.close();
});

test("a press that leads on never goes without the text", async (t) => {
  const draw = await open(t);
  const page = await draw(the("a long text"), SIZES.desk);
  await page.evaluate(() => { window.refuses = true; });
  await page.locator("dialog textarea").pressSequentially("!");
  for (let press = 0; press < 3; press += 1) {
    await page.getByRole("button", { name: "Add it to the question", exact: true }).click();
    await frames(page);
  }
  assert.deepEqual(await page.evaluate(() => window.did.filter((what) => !what.selected)), []);
  await page.getByText("your text is still here", { exact: false }).waitFor({ state: "visible" });
  await page.close();
});

test("what the app writes meanwhile does not swallow a press", async (t) => {
  const draw = await open(t);
  const page = await draw(the("a long text"), SIZES.desk);
  const text = page.locator("dialog textarea");
  await page.evaluate(() => {
    window.refuses = "once";
    window.holds = new Promise((done) => { window.release = done; });
  });
  await text.pressSequentially("m");
  await page.getByRole("button", { name: "Add it to the question", exact: true }).click();
  // The app wrote while the letter was on its way. Home refuses the letter where
  // it was, and takes it behind the words of the app.
  await page.evaluate((view) => {
    window.painter.apply({ ...view, texts: [{ id: "long-text", revision: 50, text: "Hers and ", marks: [] }] });
    window.release();
  }, the("a long text"));
  await page.waitForFunction(() => window.did.some((did) => did.confirmed));
  const has = await text.inputValue();
  assert.ok(has.includes("Hers and ") && has.includes("m"), has);
  // Two presses while the text is on its way are one, and the last one counts.
  await page.evaluate(() => {
    window.did = [];
    window.holds = new Promise((done) => { window.release = done; });
  });
  await text.pressSequentially("!");
  await page.getByRole("button", { name: "Add it to the question", exact: true }).click();
  for (let press = 0; press < 2; press += 1) await page.getByRole("button", { name: "Back", exact: true }).click();
  await page.evaluate(() => window.release());
  await page.waitForFunction(() => window.did.some((did) => did.left));
  await frames(page);
  assert.deepEqual(await page.evaluate(() => window.did.filter((what) => what.left || what.confirmed)), [{ left: "asked" }]);
  await page.close();
});

test("an answer that is being written can be stopped with one press", async (t) => {
  const draw = await open(t);
  const page = await draw(the("an answer that is being written"), SIZES.phone);
  const stop = page.getByRole("button", { name: "Stop", exact: true });
  const { y, height } = await stop.boundingBox();
  assert(y >= 0 && y + height <= SIZES.phone.height, `Stop is in view without scrolling: ${y}`);
  await stop.click();
  assert.deepEqual((await page.evaluate(() => window.did)).filter((what) => what.pressed), [{ pressed: "stop" }]);
});

test("on a phone the list and the conversation take turns", async (t) => {
  const draw = await open(t);
  const page = await draw(the("a conversation"), SIZES.phone);
  assert.equal(await page.getByRole("listbox", { name: "Conversations" }).isVisible(), false);
  await page.getByRole("log", { name: "Messages" }).waitFor({ state: "visible" });
  await page.locator(".s-back").click();
  const left = (await page.evaluate(() => window.did)).filter((what) => what.left);
  assert.equal(left.length, 1, "the app hears that the person goes back to the list");
  const list = await draw(the("the list on a phone"), SIZES.phone);
  await list.getByRole("listbox", { name: "Conversations" }).getByText("Paint for the kitchen").click();
  const opened = (await list.evaluate(() => window.did)).filter((what) => what.row_opened);
  assert.deepEqual(opened, [{ row_opened: ["chats", "a"] }], "one press opens a conversation");
});

test("words that the app puts to the person's are shown also when the answer to the last letters got lost", async (t) => {
  const draw = await open(t);
  const scene = the("the first conversation");
  const question = scene.elements.find((element) => element.id === "question");
  const field = (page) => page.getByRole("textbox", { name: "Your question" });
  // The person writes, the page tells it, and Home's answer does not arrive.
  const written = async (words) => {
    const page = await draw(scene, SIZES.desk);
    await page.evaluate(() => { window.lost = true; });
    await field(page).pressSequentially(words);
    await page.waitForFunction((text) => window.did.some((what) => what.typed?.[1] === text), words);
    await page.evaluate(() => { window.lost = false; });
    return page;
  };
  const puts = (page, value) => page.evaluate((next) => window.painter.apply({ elements: [next] }),
    { ...question, body: { field: { ...question.body.field, value } } });
  const told = async (page) => {
    await field(page).blur();
    return (await page.evaluate(() => window.did)).flatMap((what) => what.typed ? [what.typed[1]] : []);
  };
  const heard = await written("and");
  await puts(heard, "Two\n\nand");
  assert.equal(await field(heard).inputValue(), "Two\n\nand", "the app has the letters, and its words stand with them");
  assert.deepEqual(await told(heard), ["and"], "nothing says that the person took them out");
  // The app shows words without these letters: it did not hear them, and they are told again.
  const unheard = await written("and");
  await puts(unheard, "Two");
  assert.equal(await field(unheard).inputValue(), "and");
  assert.deepEqual(await told(unheard), ["and", "and"]);
  // What the person wrote or took away since then is theirs.
  const since = await written("and");
  await field(since).press("Backspace");
  await puts(since, "and");
  assert.equal(await field(since).inputValue(), "an");
  assert.deepEqual(await told(since), ["and", "an"]);
  // The same words of the app say nothing about a letter that the person took out.
  await puts(since, "Two");
  await field(since).focus();
  await since.evaluate(() => { window.lost = true; });
  await field(since).press("End");
  await field(since).press("Backspace");
  await since.waitForFunction(() => window.did.at(-1).typed?.[1] === "Tw");
  await since.evaluate(() => { window.lost = false; });
  await puts(since, "Two");
  assert.equal(await field(since).inputValue(), "Tw");
  // The next letters arrived, and what got lost before them is no matter any more.
  await field(since).press("Backspace");
  await since.waitForFunction(() => window.did.at(-1).typed?.[1] === "T");
  await puts(since, "Two\n\nT");
  assert.equal(await field(since).inputValue(), "Two\n\nT");
});

test("letters the app never received stay when returned words happen to contain them", async (t) => {
  const draw = await open(t);
  const scene = the("the first conversation");
  const question = scene.elements.find((element) => element.id === "question");
  const field = (page) => page.getByRole("textbox", { name: "Your question" });
  const puts = (page, value) => page.evaluate((next) => window.painter.apply({ elements: [next] }),
    { ...question, body: { field: { ...question.body.field, value } } });
  const told = async (page) => {
    await field(page).blur();
    return (await page.evaluate(() => window.did)).flatMap((what) => what.typed ? [what.typed[1]] : []);
  };
  // The person writes Tw, the page tells it, Home's answer does not arrive, and
  // the app later shows Two. Those letters never reached the app.
  const page = await draw(scene, SIZES.desk);
  await field(page).focus();
  await page.evaluate(() => { window.lost = true; });
  await field(page).pressSequentially("Tw");
  await page.waitForFunction(() => window.did.some((what) => what.typed?.[1] === "Tw"));
  await page.evaluate(() => { window.lost = false; });
  await puts(page, "Two");
  assert.equal(await field(page).inputValue(), "Tw", "Tw is still the person's");
  assert.deepEqual(await told(page), ["Tw", "Tw"], "the letters that never arrived are told again");
  // A lost tell of an empty field still takes the words the app puts there.
  const empty = await draw(scene, SIZES.desk);
  await field(empty).fill("Hello");
  await field(empty).blur();
  await field(empty).focus();
  await empty.evaluate(() => { window.lost = true; });
  await field(empty).fill("");
  await field(empty).blur();
  await empty.waitForFunction(() => window.did.at(-1).typed?.[1] === "");
  await empty.evaluate(() => { window.lost = false; });
  await field(empty).focus();
  await puts(empty, "Two");
  assert.equal(await field(empty).inputValue(), "Two", "returned words still fill an emptied field");
});

test("a late lost answer to older letters does not drop the words the app put with the newer ones", async (t) => {
  const draw = await open(t);
  const scene = the("the first conversation");
  const question = scene.elements.find((element) => element.id === "question");
  const field = (page) => page.getByRole("textbox", { name: "Your question" });
  const puts = (page, value) => page.evaluate((next) => window.painter.apply({ elements: [next] }),
    { ...question, body: { field: { ...question.body.field, value } } });
  const page = await draw(scene, SIZES.desk);
  await page.evaluate(() => { window.lateLoss = "a"; });
  await field(page).pressSequentially("a");
  await page.waitForFunction(() => window.did.some((what) => what.typed?.[1] === "a"));
  await field(page).pressSequentially("b");
  await page.waitForFunction(() => window.did.some((what) => what.typed?.[1] === "ab"));
  await page.evaluate(() => window.releaseLate());
  await page.waitForFunction(() => window.lateDone);
  await puts(page, "Two\n\nab");
  assert.equal(await field(page).inputValue(), "Two\n\nab", "the app has the newer letters, and its words stand with them");
  await field(page).blur();
  const told = (await page.evaluate(() => window.did)).flatMap((what) => what.typed ? [what.typed[1]] : []);
  assert.equal(told.at(-1) === "ab" && told.filter((text) => text === "ab").length > 1, false,
    "blur does not tell the newer letters again as if the person had taken the words out");
});

test("an empty field, a deletion and a substring stay when the app shows other words", async (t) => {
  const draw = await open(t);
  const scene = the("the first conversation");
  const question = scene.elements.find((element) => element.id === "question");
  const field = (page) => page.getByRole("textbox", { name: "Your question" });
  const puts = (page, value) => page.evaluate((next) => window.painter.apply({ elements: [next] }),
    { ...question, body: { field: { ...question.body.field, value } } });
  const lost = async (page, fill) => {
    await field(page).fill(fill.before);
    await field(page).blur();
    await field(page).focus();
    await page.evaluate(() => { window.lost = true; });
    await field(page).fill(fill.after);
    await field(page).blur();
    await page.waitForFunction((text) => window.did.at(-1).typed?.[1] === text, fill.after);
    await page.evaluate(() => { window.lost = false; });
    await field(page).focus();
  };
  // The person emptied the field, the tell of that got lost, and the app still
  // has the old words and adds more.
  const emptied = await draw(scene, SIZES.desk);
  await puts(emptied, "Two");
  await lost(emptied, { before: "Two", after: "" });
  await puts(emptied, "Two\n\nThree");
  assert.equal(await field(emptied).inputValue(), "", "the emptied field stays empty");
  // The person took a letter out, and the app shows the old words with more.
  const shortened = await draw(scene, SIZES.desk);
  await puts(shortened, "Two");
  await lost(shortened, { before: "Two", after: "Tw" });
  await puts(shortened, "Two\n\nThree");
  assert.equal(await field(shortened).inputValue(), "Tw", "Tw is still the person's");
  // The person typed letters that happen to stand inside later words of the app.
  const inside = await draw(scene, SIZES.desk);
  await lost(inside, { before: "", after: "and" });
  await puts(inside, "Two and Three");
  assert.equal(await field(inside).inputValue(), "and", "and is still the person's");
});

test("letters that arrived stay with returned words that stand on both sides of them", async (t) => {
  const draw = await open(t);
  const scene = the("the first conversation");
  const question = scene.elements.find((element) => element.id === "question");
  const field = (page) => page.getByRole("textbox", { name: "Your question" });
  const puts = (page, value) => page.evaluate((next) => window.painter.apply({ elements: [next] }),
    { ...question, body: { field: { ...question.body.field, value } } });
  const told = async (page) => {
    await field(page).blur();
    return (await page.evaluate(() => window.did)).flatMap((what) => what.typed ? [what.typed[1]] : []);
  };
  const page = await draw(scene, SIZES.desk);
  await page.evaluate(() => { window.lost = true; });
  await field(page).pressSequentially("and");
  await page.waitForFunction(() => window.did.some((what) => what.typed?.[1] === "and"));
  await page.evaluate(() => { window.lost = false; });
  await puts(page, "One\n\nand\n\nTwo");
  assert.equal(await field(page).inputValue(), "One\n\nand\n\nTwo",
    "the app has the letters, and its words stand before and after them");
  assert.deepEqual(await told(page), ["and"], "nothing says that the person took them out");
});

test("letters with a trailing space still count as arrived when the app joins words after them", async (t) => {
  const draw = await open(t);
  const scene = the("the first conversation");
  const question = scene.elements.find((element) => element.id === "question");
  const field = (page) => page.getByRole("textbox", { name: "Your question" });
  const puts = (page, value) => page.evaluate((next) => window.painter.apply({ elements: [next] }),
    { ...question, body: { field: { ...question.body.field, value } } });
  const told = async (page) => {
    await field(page).blur();
    return (await page.evaluate(() => window.did)).flatMap((what) => what.typed ? [what.typed[1]] : []);
  };
  const page = await draw(scene, SIZES.desk);
  await page.evaluate(() => { window.lost = true; });
  await field(page).pressSequentially("hello ");
  await page.waitForFunction(() => window.did.some((what) => what.typed?.[1] === "hello "));
  await page.evaluate(() => { window.lost = false; });
  await puts(page, "hello\n\nTwo");
  assert.equal(await field(page).inputValue(), "hello\n\nTwo",
    "the app trimmed the space and joined its words");
  assert.deepEqual(await told(page), ["hello "], "nothing says that the person took the words out");
});

test("an emptied field stays empty when the old app text ended with a space", async (t) => {
  const draw = await open(t);
  const scene = the("the first conversation");
  const question = scene.elements.find((element) => element.id === "question");
  const field = (page) => page.getByRole("textbox", { name: "Your question" });
  const puts = (page, value) => page.evaluate((next) => window.painter.apply({ elements: [next] }),
    { ...question, body: { field: { ...question.body.field, value } } });
  const page = await draw(scene, SIZES.desk);
  await puts(page, "Two ");
  await field(page).fill("Two ");
  await field(page).blur();
  await field(page).focus();
  await page.evaluate(() => { window.lost = true; });
  await field(page).fill("");
  await field(page).blur();
  await page.waitForFunction(() => window.did.at(-1).typed?.[1] === "");
  await page.evaluate(() => { window.lost = false; });
  await field(page).focus();
  await puts(page, "Two\n\nThree");
  assert.equal(await field(page).inputValue(), "", "the emptied field stays empty");
});

for (const [name, before, typed, shown] of [
  ["queued words come before letters that end with a space", "", "hello ", "One\n\nhello "],
  ["returned words fill a field cleared of its only space", " ", "", "Two"],
  ["returned words replace a space typed into an empty field", "", " ", "Two"],
]) {
  test(`${name} after a lost reply`, async (t) => {
    const draw = await open(t);
    const scene = the("the first conversation");
    const question = scene.elements.find((element) => element.id === "question");
    const page = await draw(scene, SIZES.desk);
    const field = page.getByRole("textbox", { name: "Your question" });
    const put = (value) => page.evaluate((next) => window.painter.apply({ elements: [next] }),
      { ...question, body: { field: { ...question.body.field, value } } });
    await put(before);
    await page.evaluate(() => { window.lost = true; });
    await field.fill(typed);
    await page.waitForFunction((text) => window.did.some((what) => what.typed?.[1] === text), typed);
    await page.evaluate(() => { window.lost = false; });
    await put(shown);
    assert.equal(await field.inputValue(), shown);
    await field.blur();
    assert.deepEqual(await page.evaluate(() => window.did.flatMap((what) => what.typed ? [what.typed[1]] : [])),
      [typed], "leaving the field keeps the returned words");
  });
}
