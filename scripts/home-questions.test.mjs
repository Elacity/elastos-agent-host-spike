// Questions stand where they belong: over Browser, in Community's room, or in Home's notice. What a person sees and
// presses there is Inbox's own page. The Home page, the desktop and the app pages are the product's own; the Runtime's
// answers are invented (scripts/lib/home-questions-fixture.mjs).
import assert from "node:assert/strict";
import test from "node:test";
import { CONSENT, NAME, PRESENCE, friend, startHome } from "./lib/home-questions-fixture.mjs";

const SIZES = [["a desk", {}], ["a phone", { phone: true }]];
const asks = (home) => home.answers.map((one) => [one.by, one.action_id]);
const plain = (text) => assert.doesNotMatch(text, /Internet|network|Carrier|\bDID\b/i, text);
const community = (chat) => chat.locator('[data-conversation-choice="shared"]');
// What stands in the room before the person comes.
const FIRST_POST = { seq: 1, conversation_id: "community", message_id: "sha256:message-1", sender: "Anna", sender_profile_verified: true,
  from_current_session: false, kind: "text", body: "Good morning", created_at: 1_780_000_001 };
// The desktop hears of the question only when the test says so.
const holdQuestion = () => {
  const hold = (event) => {
    if (event.data?.command !== "ask-in-window") return;
    event.stopImmediatePropagation();
    const { data, origin, source } = event;
    window.askNow = () => {
      removeEventListener("message", hold, true);
      dispatchEvent(new MessageEvent("message", { data, origin, source }));
    };
  };
  addEventListener("message", hold, true);
};
// Presses the row and lets go on `beside`, has the list drawn anew, then presses `beside` and lets go on the row.
// Gives the clicks on a conversation that came of it.
const pressedAcross = async (view, chat, row, beside, redraw) => {
  const drag = async (from, to) => {
    await from.hover();
    await view.page.mouse.down();
    await to.hover();
    await view.page.mouse.up();
  };
  await drag(row, beside);
  await redraw();
  await chat.evaluate(() => {
    window.opened = [];
    document.addEventListener("click", (event) => { if (event.target.closest("[data-conversation-choice]")) window.opened.push(event.isTrusted); }, true);
  });
  await drag(beside, row);
  return chat.evaluate(() => window.opened);
};
// Where the question stands, and that all of its buttons can be reached.
const inside = async (question, view) => {
  const { width, height } = view.page.viewportSize();
  for (const button of await question.locator(".question-actions button").all()) {
    const box = await button.boundingBox();
    assert(box && box.x >= 0 && box.y >= 0 && box.x + box.width <= width && box.y + box.height <= height, JSON.stringify(box));
    if (view.phone) assert(box.height >= 44, `a button of ${box.height} px on a phone`);
  }
};

for (const [size, visit] of SIZES) {
  test(`Community asks at its own door, on ${size}`, async (t) => {
    const home = await startHome(t, { posts: [FIRST_POST] });
    const view = await home.visit({ ...visit, script: holdQuestion });
    const chat = await view.open("chat-room");
    await community(chat).waitFor();
    assert.equal(await view.desktop.locator(".window-question").count(), 0, "nothing is asked before the person goes in");
    const twoLooks = async () => {
      const looks = home.reads.length;
      while (home.reads.length < looks + 2) await view.page.waitForResponse(/chat-room\/poll$/);
    };
    await community(chat).click();
    await view.desktop.waitForFunction(() => window.askNow);
    // Chat looks for news while Home's question is still on its way.
    await twoLooks();
    assert.equal(await view.desktop.locator(".window-question").count(), 0);
    await view.desktop.evaluate(() => window.askNow());
    const question = view.question("chat-room");
    await question.getByRole("heading", { name: "Say hello to the Community?" }).waitFor();
    const text = await question.locator(".question-card").innerText();
    for (const line of ["One room, open to everyone with a Home.", "If you join, everyone there sees",
      `your name, ${NAME}`, "when you are here", "the address of your Home"]) assert(text.includes(line), `${line}: ${text}`);
    plain(text);
    await question.getByText("All details").click();
    assert.equal(await question.locator(".question-details p").innerText(), PRESENCE, "everything that others would see is there to read");
    await inside(question, view);

    // It is no news: no number at the bell, and nothing in Inbox.
    assert.equal(await view.badge(), "");
    assert.equal(await view.desktop.locator("#home-notification-toast").isVisible(), false);
    // Chat cannot be used below it, is told nothing, and shows nobody.
    assert.equal(await chat.locator(".conversation-surface, .chat-thread").evaluateAll((parts) => parts.some((part) => part.inert)), true);
    const answered = () => asks(home).filter(([, action]) => !action.startsWith("notification-read:"));
    assert.deepEqual([home.heartbeats, answered()], [0, []]);
    // Chat goes on looking for news behind the question.
    await twoLooks();
    assert.equal(home.reads.some(([, marked]) => marked), false, "nothing counts as read before the answer");

    // Chat can look at once when the question goes, so its first look that counts is awaited from before the press.
    const isMarked = (request) => /chat-room\/poll$/.test(request.url()) && request.postDataJSON()?.mark_read === true;
    const firstMarked = view.page.waitForRequest(isMarked);
    await question.getByRole("button", { name: "Join" }).click();
    await view.desktop.locator(".window-question").waitFor({ state: "detached" });
    assert.deepEqual(answered(), [["inbox", `community-presence-open:${home.asked}`]], "only Inbox's own page answered");
    assert.equal(home.presence, "while_open");
    // From then on what the person sees counts as read.
    assert.equal((await firstMarked).postDataJSON().since, 0, "also what came while the question stood there");
    await chat.locator("#message-input:enabled").waitFor();
    await chat.waitForFunction(() => ![...document.querySelectorAll(".conversation-surface, .chat-thread")].some((part) => part.inert));
    view.noErrors();
  });
}

test("the keyboard and a press stay on their row when Chat draws its list anew", async (t) => {
  const home = await startHome(t, { friends: [friend("Nora Berg", "Hello", { unread: true }), friend("Ana Duarte", "Good night")] });
  const view = await home.visit();
  const chat = await view.open("chat-room");
  const row = (name) => chat.locator("[data-conversation-choice]", { hasText: name });
  await row("Nora Berg").getByText("Hello").waitFor();
  for (const [name, text] of [["Ana Duarte", "Still there?"], ["Community", "Call me"]]) {
    await row(name).focus();
    // A friend writes, and the list has their new line.
    home.friends = [friend("Nora Berg", text, { unread: true }), friend("Ana Duarte", "Good night")];
    await row("Nora Berg").getByText(text).waitFor();
    assert.equal(await row(name).evaluate((node) => node === document.activeElement), true, name);
  }
  // Whoever went on to something else is not called back.
  await chat.locator("#chat-invite").focus();
  home.friends = [friend("Nora Berg", "Bye", { unread: true }), friend("Ana Duarte", "Good night")];
  await row("Nora Berg").getByText("Bye").waitFor();
  assert.equal(await chat.evaluate(() => document.activeElement.id), "chat-invite");
  // Nor whoever pressed where nothing takes the keyboard.
  const heading = chat.locator(".conversation-list-head h2");
  await row("Ana Duarte").focus();
  await heading.click();
  home.friends = [friend("Nora Berg", "Later", { unread: true }), friend("Ana Duarte", "Good night")];
  await row("Nora Berg").getByText("Later").waitFor();
  assert.equal(await chat.evaluate(() => document.activeElement === document.body), true);
  // A press that ended elsewhere is over. The next one, which only ends on the row, opens nothing.
  assert.deepEqual(await pressedAcross(view, chat, row("Nora Berg"), heading, async () => {
    home.friends = [friend("Nora Berg", "Soon", { unread: true }), friend("Ana Duarte", "Good night")];
    await row("Nora Berg").getByText("Soon").waitFor();
  }), [], "nobody pressed Nora's row");
  // The list changes between pressing and letting go.
  await row("Nora Berg").hover();
  await view.page.mouse.down();
  home.friends = [friend("Nora Berg", "One more", { unread: true }), friend("Ana Duarte", "Good night")];
  await row("Nora Berg").getByText("One more").waitFor();
  await view.page.mouse.up();
  await chat.locator("#message-list").getByText("One more").waitFor();
  view.noErrors();
});

test("a press beside the list takes the keyboard and the press from the row", async (t) => {
  const home = await startHome(t, { friends: [friend("Nora Berg", "Hello", { unread: true }), friend("Ana Duarte", "Good night")] });
  const view = await home.visit();
  const chat = await view.open("chat-room");
  const row = (name) => chat.locator("[data-conversation-choice]", { hasText: name });
  const text = chat.locator("#message-list").getByText("Good night");
  const writes = async (words) => {
    home.friends = [friend("Nora Berg", words, { unread: true }), friend("Ana Duarte", "Good night")];
    await row("Nora Berg").getByText(words).waitFor();
  };
  const keyboard = () => chat.evaluate(() => document.activeElement.title || document.activeElement.localName);
  await row("Ana Duarte").click();
  assert.equal(await keyboard(), "Ana Duarte");
  // The words of a chat take no keyboard. The row has lost it all the same.
  await text.click();
  assert.equal(await keyboard(), "body");
  await writes("Still there?");
  assert.equal(await keyboard(), "body", "the row does not take the keyboard back");

  // A press on a row that ends beside the list is over, also when the list is drawn anew.
  assert.deepEqual(await pressedAcross(view, chat, row("Nora Berg"), text, () => writes("Call me")), [], "nobody pressed Nora's row");
  view.noErrors();
});

test("a finger opens the chat it is on when Chat draws its list anew", async (t) => {
  const home = await startHome(t, { friends: [friend("Nora Berg", "Hello", { unread: true }), friend("Ana Duarte", "Good night")] });
  const view = await home.visit({ phone: true });
  const chat = await view.open("chat-room");
  const row = chat.locator("[data-conversation-choice]", { hasText: "Nora Berg" });
  await row.getByText("Hello").waitFor();
  await chat.evaluate(() => {
    window.clicks = [];
    document.addEventListener("click", (event) => window.clicks.push([event.isTrusted, event.target.closest("[data-conversation-choice]")?.title]), true);
  });
  const box = await row.boundingBox();
  const finger = await view.page.context().newCDPSession(view.page);
  await finger.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x: box.x + box.width / 2, y: box.y + box.height / 2 }] });
  home.friends = [friend("Nora Berg", "One more", { unread: true }), friend("Ana Duarte", "Good night")];
  await row.getByText("One more").waitFor();
  await finger.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
  await chat.locator("#message-list").getByText("One more").waitFor();
  // One click, and it is the finger's own.
  assert.deepEqual(await chat.evaluate(() => window.clicks), [[true, "Nora Berg"]]);
  view.noErrors();
});

test("Just look keeps the person unseen, and Join in the room asks again", async (t) => {
  const home = await startHome(t);
  const view = await home.visit();
  const chat = await view.open("chat-room");
  // By keyboard alone.
  await community(chat).focus();
  await view.page.keyboard.press("Enter");
  const question = view.question("chat-room");
  await question.locator("#question-title:focus").waitFor();
  await view.page.keyboard.press("Tab");
  await question.getByRole("button", { name: "Just look" }).and(question.locator(":focus")).waitFor();
  await view.page.keyboard.press("Enter");
  await view.desktop.locator(".window-question").waitFor({ state: "detached" });
  await chat.getByText("Nobody sees that you are here.").waitFor();
  assert.equal(home.presence, "deferred");
  assert.equal(home.heartbeats, 0);
  await chat.getByRole("button", { name: "Join" }).click();
  await question.getByRole("heading", { name: "Say hello to the Community?" }).waitFor();
  // Whoever goes back to a friend takes the question away without an answer.
  await view.page.setViewportSize({ width: 700, height: 900 });
  await chat.getByRole("button", { name: "Back to Chats" }).click();
  await view.desktop.locator(".window-question").waitFor({ state: "detached" });
  assert.equal(home.presence, "requested");
  view.noErrors();
});

test("Chat's own launch cannot answer the question", async (t) => {
  const home = await startHome(t);
  const view = await home.visit();
  const chat = await view.open("chat-room");
  await community(chat).click();
  await view.question("chat-room").getByRole("button", { name: "Join" }).waitFor();
  const status = await chat.evaluate(async (action_id) => (await fetch("/api/apps/inbox/actions", { method: "POST",
    headers: { "content-type": "application/json", "x-elastos-home-token": new URLSearchParams(location.hash.slice(1)).get("home_token") },
    body: JSON.stringify({ action_id }) })).status, `community-presence-open:${home.asked}`);
  assert.equal(status, 403);
  assert.equal(home.presence, "requested");
  // Nor does a message that only looks like the question's own.
  await chat.evaluate(() => window.parent.postMessage({ type: "inbox:question", state: "over" }, "*"));
  await view.question("chat-room").getByRole("button", { name: "Join" }).waitFor();
});

for (const [size, visit] of SIZES) {
  test(`Browser asks over its own window, on ${size}, and the yes needs the passkey`, async (t) => {
    const home = await startHome(t);
    const view = await home.visit(visit);
    await view.open("browser");
    const question = view.question("browser");
    await question.getByRole("heading", { name: "Let Browser open websites?" }).waitFor();
    const text = await question.locator(".question-card").innerText();
    assert(text.includes("They open from this computer, like in any browser. You can switch this off at any time."), text);
    assert.doesNotMatch(text, /\bonce\b/i, "Home asks again when the person wants to open a website again");
    plain(text);
    await question.getByText("All details").click();
    assert.equal(await question.locator(".question-details p").innerText(), CONSENT);
    await inside(question, view);
    assert.equal(await view.badge(), "");
    const below = () => view.windowOf("browser").locator("iframe.window-frame").evaluate((node) => node.inert);
    assert.equal(await below(), true, "Browser itself takes no key and no press now");

    await view.page.evaluate(() => { window.passkey = "no"; });
    const yes = question.getByRole("button", { name: /^(Allow|Open .+)$/ });
    await yes.click();
    await question.locator(".entry-refusal").waitFor();
    assert.equal(home.consent, "requested", "without the passkey nothing is allowed");
    assert.deepEqual(home.opens, []);
    await view.page.evaluate(() => { window.passkey = "yes"; });
    await yes.click();
    await view.desktop.locator(".window-question").waitFor({ state: "detached" });
    assert.equal(home.consent, "granted");
    assert.equal(await below(), false);
    const used = home.stepUps.filter((one) => one.used);
    assert.deepEqual(used.map((one) => [one.by, one.operation, one.request.request_id]), [["inbox", "browser.internet.grant", home.consentId]]);
    view.noErrors();
  });
}

test("Not now closes Browser's question, and Browser still says what to do", async (t) => {
  const home = await startHome(t);
  const view = await home.visit();
  const browser = await view.open("browser");
  await view.question("browser").getByRole("button", { name: "Not now" }).click();
  await view.desktop.locator(".window-question").waitFor({ state: "detached" });
  assert.equal(home.consent, "refused");
  assert.deepEqual([home.opens, home.stepUps], [[], []]);
  await browser.getByRole("button", { name: "Open Inbox" }).waitFor();
  // Whoever types an address then is asked again.
  await browser.getByRole("textbox", { name: "Web address" }).fill("example.com");
  await browser.getByRole("textbox", { name: "Web address" }).press("Enter");
  await view.question("browser").getByRole("button", { name: "Open example.com" }).waitFor();
  assert.doesNotMatch(await view.question("browser").locator(".question-card").innerText(), /\bonce\b/i);
  assert.deepEqual(home.opens, []);
  view.noErrors();
});

test("a question that cannot stand in the window is in Inbox", async (t) => {
  const home = await startHome(t);
  const view = await home.visit();
  home.launchFails.add("inbox");
  await view.open("browser");
  await view.desktop.locator(".window-question").waitFor({ state: "detached" });
  const inbox = view.windowOf("inbox").frameLocator("iframe.window-frame");
  await inbox.locator(".entry-title", { hasText: "Let Browser open websites?" }).waitFor();
  await inbox.locator("#entry-detail").getByRole("button", { name: "Don't allow" }).waitFor();
  // Inbox by itself does not list it. Whoever was sent there for it finds it.
  const listed = async (query) => {
    const page = await view.page.context().newPage();
    const token = `direct-${query.length}`;
    home.launches.set(token, "inbox");
    await page.goto(`${new URL(view.page.url()).origin}/apps/inbox/?${query}#home_token=${token}`);
    await page.locator(".entry-row, #empty-state:not(.hidden)").first().waitFor();
    const titles = await page.locator(".entry-row-title").allInnerTexts();
    await page.close();
    return titles;
  };
  assert.deepEqual(await listed(""), []);
  assert.deepEqual(await listed("notification_id=browser-internet%3Apermission"), ["Let Browser open websites?"]);
});

for (const [size, visit] of SIZES) {
  test(`Community's question that cannot stand in Chat is in Inbox, on ${size}`, async (t) => {
    const home = await startHome(t);
    const view = await home.visit(visit);
    const chat = await view.open("chat-room");
    await community(chat).waitFor();
    // Inbox's page is refused on the desk. On the phone it comes and gets no answer.
    if (visit.phone) home.summaryFails = 1;
    else home.launchFails.add("inbox");
    await community(chat).click();
    const inbox = view.windowOf("inbox").frameLocator("iframe.window-frame");
    await inbox.locator(".entry-title", { hasText: "Show yourself in Community?" }).waitFor();
    assert.equal(await view.desktop.locator(".window-question").count(), 0);
    assert.equal(home.presence, "requested", "it still waits");
    await inbox.locator("#entry-detail").getByRole("button", { name: "Only while Community is open" }).click();
    await chat.waitForFunction(() => document.body?.dataset.communityPresence === "while_open");
    assert.deepEqual(asks(home).filter(([, action]) => !action.startsWith("notification-read:")),
      [["inbox", `community-presence-open:${home.asked}`]]);
    view.noErrors();
  });
}

for (const [size, visit] of SIZES) {
  test(`a friend's request brings its answers in the notice, on ${size}`, async (t) => {
    const home = await startHome(t);
    const view = await home.visit(visit);
    home.contact = { id: "nora", name: "Nora Berg" };
    await view.refresh();
    const notice = view.notice();
    await notice.getByText("Nora Berg wants to add you").waitFor();
    const text = await notice.locator(".question-card").innerText();
    assert(text.includes("Then you can write to each other. They chose this name themselves."), text);
    plain(text);
    await inside(notice, view);
    assert.equal(await view.badge(), "1", "a request that waits is counted");
    assert.notEqual(await view.desktop.evaluate(() => document.activeElement?.className), "window-question-frame", "it takes no keyboard");
    await notice.getByRole("button", { name: "Add Nora" }).click();
    await view.desktop.locator("#home-notification-toast").waitFor({ state: "hidden" });
    assert.deepEqual(asks(home), [["inbox", "contact-accept-request:nora"]]);
    assert.deepEqual(home.friends.map((one) => one.display_name), ["Nora Berg"]);
    view.noErrors();
  });
}

test("a name in a request stays a name", async (t) => {
  const home = await startHome(t, { contact: { id: "odd", name: "<img src=x onerror=alert(1)> Join ‮grob" } });
  const view = await home.visit();
  await view.desktop.locator("#toolbar-inbox").click();
  const rail = view.desktop.frameLocator("#inbox-rail-frame");
  await rail.locator(".entry-rail-card").waitFor();
  assert.equal(await rail.locator(".entry-rail-card img").count(), 0);
  assert.doesNotMatch(await rail.locator(".entry-rail-card").innerText(), /‮/);
  assert.deepEqual(await rail.locator(".entry-rail-card button").allInnerTexts(), ["Not now", "Add <img"]);
});

test("the list behind the bell says how much waits, with the bell's own number", async (t) => {
  const entry = (id, more) => ({ id, source_app: "system", severity: "info", read: true, created_at: 1794311000, title: id, body: "More.", ...more });
  const home = await startHome(t, { contact: { id: "nora", name: "Nora Berg" }, presence: "requested", consent: "granted", entries: [
    entry("capability-request:1", { kind: "capability_request", severity: "attention", read: false, title: "Recipe box wants to see your Documents",
      body: "It can read them. It cannot change them.", action_ref: { app: "inbox", action_id: "capability-approve-request:1" } }),
    entry("Home 3.0.1 is here", { kind: "home_update_available" })] });
  const view = await home.visit();
  assert.equal(await view.badge(), "2");
  await view.desktop.locator("#toolbar-inbox").click();
  const rail = view.desktop.frameLocator("#inbox-rail-frame");
  await rail.getByRole("heading", { name: "Two things need your answer" }).waitFor();
  assert.deepEqual(await rail.locator("h2.entry-group").allInnerTexts(), ["Two things need your answer", "News", "Done"]);
  // In this order on the page, each with its answers, the yes last and in Home's colour.
  assert.deepEqual(await rail.locator(".entry-rail-card").evaluateAll((cards) => cards.map((card) => [
    card.querySelector(".entry-row-title").textContent, [...card.querySelectorAll("button")].map((one) => one.textContent)])), [
    ["Nora Berg wants to add you", ["Not now", "Add Nora"]],
    ["Recipe box wants to see your Documents", ["Open", "Don't allow", "Allow"]],
    ["Home 3.0.1 is here", ["Open System", "Dismiss"]],
    ["Browser access", ["Turn off"]],
  ]);
  assert.equal(await rail.getByText("Say hello").count() + await rail.getByText("Show yourself in Community").count(), 0);
  await rail.getByRole("button", { name: "Add Nora" }).click();
  await rail.getByRole("heading", { name: "One thing needs your answer" }).waitFor();
  await rail.getByRole("button", { name: "Don't allow" }).waitFor();
  view.noErrors();
});

test("an empty Inbox says so", async (t) => {
  const home = await startHome(t, { presence: "requested" });
  const view = await home.visit();
  assert.equal(await view.badge(), "");
  await view.desktop.locator("#toolbar-inbox").click();
  await view.desktop.frameLocator("#inbox-rail-frame").getByRole("heading", { name: "Nothing needs your answer" }).waitFor();
});

for (const [size, visit] of SIZES) {
  test(`Chat starts with the person's own people, on ${size}`, async (t) => {
    const at = Math.floor(Date.now() / 1000);
    const home = await startHome(t, { presence: "while_open", friends: [
      friend("Ana Duarte", "The recipe is in the folder", { at: at - 3 * 86400 }),
      friend("Nora Berg", "Perfect. See you at three?", { at: at - 60, outgoing: true }),
      friend("Tomás Vidal", "Got the file, thank you!", { at: at - 5000, unread: true })] });
    const view = await home.visit(visit);
    const chat = await view.open("chat-room");
    await chat.locator("time.conversation-choice-time").first().waitFor();
    const rows = await chat.locator("[data-conversation-choice]").evaluateAll((all) => all.map((row) => row.querySelector(".conversation-choice-name").textContent.trim()));
    assert.deepEqual(rows, ["Nora Berg", "Tomás Vidal", "Ana Duarte", "Community"], "the newest first, the open room last");
    const nora = chat.locator("[data-conversation-choice]", { hasText: "Nora Berg" });
    assert((await nora.innerText()).includes("You: Perfect. See you at three?"), await nora.innerText());
    assert((await community(chat).innerText()).includes("Open to everyone with a Home"));
    assert.equal(await chat.locator("body").getAttribute("data-chat-view"), "list");
    // Looking at the list reads nothing and shows the person to nobody.
    assert.deepEqual([home.heartbeats, home.reads.some(([, marked]) => marked)], [0, false]);

    await chat.locator("[data-conversation-choice]", { hasText: "Tomás Vidal" }).click();
    await chat.locator("#message-list").getByText("Got the file, thank you!").waitFor();
    await chat.waitForFunction(() => document.body?.dataset.chatView === "talk");
    const back = chat.getByRole("button", { name: "Back to Chats" });
    assert.equal(await back.isVisible(), Boolean(visit.phone), "a phone shows one after the other");
    if (visit.phone) {
      const box = await back.boundingBox();
      assert(box.width >= 44 && box.height >= 44, JSON.stringify(box));
      await back.click();
      await nora.waitFor({ state: "visible" });
    }
    await nora.click();
    const mine = chat.locator("#message-list .self-message", { hasText: "Perfect" });
    await mine.locator(".message-arrived").waitFor();
    view.noErrors();
  });
}

test("the list shows what a friend wrote last, also while an earlier message waits", async (t) => {
  const home = await startHome(t, { presence: "while_open", friends: [friend("Nora Berg", "Hello", { unread: true })] });
  const view = await home.visit();
  const chat = await view.open("chat-room");
  const nora = chat.locator("[data-conversation-choice]", { hasText: "Nora Berg" });
  await nora.getByText("Hello").waitFor();
  for (const text of ["Still there?", "Call me"]) {
    home.friends = [friend("Nora Berg", text, { unread: true })];
    await nora.getByText(text).waitFor();
  }
  // Once she is read, Chat asks for its list without the lines again.
  const quiet = view.page.waitForRequest((request) => /\/direct\/conversations\?(?!.*last_messages)/.test(request.url()));
  await nora.click();
  await quiet;
  assert((await nora.innerText()).includes("Call me"));
  view.noErrors();
});

test("Chat of a Home without a way to other people says so and offers no invite", async (t) => {
  const home = await startHome(t, { alone: true });
  const view = await home.visit();
  const chat = await view.open("chat-room");
  await chat.getByRole("heading", { name: "This Home has no chats with other people", exact: true }).waitFor();
  assert.doesNotMatch(await chat.locator("body").innerText(), /Invite|Your chats will be here|unavailable/);
  assert.equal(await chat.getByRole("button", { name: "Invite someone" }).count(), 0);
  view.noErrors();
});

test("an empty Chat offers an invite, and it opens People", async (t) => {
  const home = await startHome(t);
  const view = await home.visit();
  const chat = await view.open("chat-room");
  await chat.getByRole("heading", { name: "Your chats will be here" }).waitFor();
  assert.equal(await chat.locator("#chat-start-invite").isVisible(), true);
  plain(await chat.locator("body").innerText());
  await chat.locator("#chat-start-invite").click();
  const people = view.page.locator('#home-v2-frame[data-app="people"]');
  await people.getByRole("img", { name: `${NAME}’s invite, to scan` }).waitFor();
  assert.equal(await people.getByRole("button", { name: "Copy invite" }).count(), 1);
  assert.equal(await people.locator("code").isVisible(), false);
  view.noErrors();
});
