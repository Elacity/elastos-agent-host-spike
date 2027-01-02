// The real Home page with more than one question open, and with a question open
// while another person signs in from another tab.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { RESTARTED, openDoor } from "./lib/home-door-fixture.mjs";
import { HERE, VIEW } from "./lib/home-desk-server.mjs";
import { requireProductSmokePlaywright, productSmokeLaunchOptions } from "./product-smoke-browser.mjs";

const ORIGIN = "https://home-question.test";
const types = { js: "text/javascript", mjs: "text/javascript", css: "text/css", html: "text/html", svg: "image/svg+xml" };
// Stands in for the desktop: it says that it is ready and sends what a test asks for.
const DESKTOP = `<!doctype html><title>Desktop</title><body tabindex="-1"><script>
  const homeToken = new URLSearchParams(location.hash.slice(1)).get("home_token");
  globalThis.tell = message => parent.postMessage({ ...message, homeToken }, "*");
  tell({ type: "home:shell-ready" });
</script>`;
const TERMINAL = "0123456789abcdef0123456789abcdef";
const PUBLISHER = { request_id: "publisher:one", did: "did:key:zPublisher", fingerprint: "AB CD", app_name: "Notes" };

async function openHome(t, home = {}) {
  const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  t.after(() => browser.close());
  const page = await browser.newPage();
  const errors = [], sent = [], looked = [];
  let launches = 0;
  Object.assign(home, { person: "alice", kek: "passphrase-argon2id", terminals: [], publishers: [], ...home });
  page.on("pageerror", error => errors.push(error.message));
  const session = () => ({ principal_id: home.person, session_id: `session:${home.person}`, proof_binding_id: `proof:${home.person}` });
  const target = (name, attach_kind) => ({ target: name, title: name, role: "app", target_kind: "app", attach_kind });
  const answers = {
    "/api/auth/sessions/refresh": () => ({ schema: "elastos.auth.session.refresh/v1", ...session(), home_token: `home.${home.person}`,
      system_token: "system", expires_at: Math.floor(Date.now() / 1000) + 3600 }),
    "/api/apps/home/summary": () => ({ authority: { signed_in: true, ...session() }, targets: [target("documents", "component")],
      active_shell: { active: "home-desk", candidates: [{ name: "home-desk", title: "Desktop", launchable: true }] } }),
    "/api/auth/passkeys": () => ({ passkeys: [{ current: true, role: "admin" }] }),
    "/api/auth/home/lock-status": () => ({ locked: false, kek_backend: home.kek, later: true }),
    "/api/home/cli-mint/waiting": () => ({ schema: "elastos.home.cli-mint.waiting.result/v1",
      requests: home.terminals.map(request_id => ({ request_id, status: "pending" })) }),
    "/api/home/publisher-trust/waiting": () => ({ requests: home.publishers, trusted_publishers: [] }),
    "/api/apps/home/frame": () => ({ revision: 1, nodes: [{ kind: "heading", level: 1, spans: [{ style: "plain", text: "My letter" }] },
      ...(home.confirm ? [home.confirm] : [])] }),
    "/api/apps/home/launch": ({ target: name }) => name === "home-desk" ? (launches += 1, VIEW)
      : { target: name, title: "Documents", attach_kind: "component", capsule_id: "documents-app", launch_status: "launched", opening: "one", route: "" },
    "/api/home/cli-mint/cancel": () => { home.terminals = []; return {}; },
    "/api/home/publisher-trust/cancel": () => { home.publishers = []; return {}; },
  };
  await page.route("**/*", async route => {
    const request = route.request(), { pathname } = new URL(request.url());
    if (pathname === "/api/apps/home/desk") {
      // The view shows nothing here, and is asked again a moment later.
      await new Promise(resolve => setTimeout(resolve, 900));
      return route.fulfill({ status: 204 }).catch(() => {});
    }
    if (pathname.startsWith("/api/")) {
      const input = request.method() === "POST" ? JSON.parse(request.postData() || "{}") : {};
      const token = request.headers()["x-elastos-home-token"] || "";
      // Home keys looks whether this computer has a key store. That answers nothing.
      if (pathname === "/api/auth/home/key-store") looked.push(token);
      // Home notes that an app has its first picture. That is no answer either.
      else if (pathname === "/api/apps/home/frame/shown") {}
      else if (request.method() === "POST" && !/waiting|refresh|launch|ensure|state/.test(pathname)) {
        sent.push([pathname, token]);
      }
      const held = home.answer?.(pathname, input);
      if (held) return route.fulfill(await held);
      return route.fulfill({ json: answers[pathname]?.(input) ?? {} });
    }
    if (pathname === "/apps/home/gui/desk/here.js") return route.fulfill({ contentType: "text/javascript", body: HERE });
    if (pathname === "/apps/home/gui/") return route.fulfill({ contentType: "text/html", body: DESKTOP });
    if (!pathname.startsWith("/apps/home/")) return route.fulfill({ contentType: "text/html", body: "<!doctype html>" });
    const path = pathname.slice("/apps/home/".length);
    assert.ok(!path.includes(".."));
    if (home.unanswered?.(path)) return route.abort();
    return route.fulfill({ contentType: types[path.split(".").pop()] || "application/octet-stream",
      body: readFileSync(new URL(`../capsules/home/browser/${path}`, import.meta.url)) });
  });
  await page.goto(`${ORIGIN}/apps/home/index.html`);
  await page.waitForFunction(() => document.body?.dataset.homeStatus === "ready" && document.querySelector("#active-shell-frame") && !document.querySelector("#home-desktop").hidden);
  const desktop = async message => {
    const frame = await (await page.$("#active-shell-frame")).contentFrame();
    await frame.waitForFunction(() => typeof tell === "function");
    await frame.evaluate(sending => tell(sending), message);
  };
  const letter = page.locator("#home-v2-frame"), terminal = page.locator("#home-cli-mint-prompt"),
    publisher = page.locator("#home-publisher-trust-prompt"), lock = page.locator("#home-lock"), keys = page.locator("#home-keys");
  // A press goes to what the browser has drawn. A question that came just now is not drawn yet: the press would go to the
  // desktop below it.
  const press = async (button, limit) => {
    await button.waitFor(limit);
    await page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))));
    await button.click(limit);
  };
  return { page, home, sent, looked, errors, desktop, press, letter, terminal, publisher, lock, keys,
    // The app that Home draws itself, with something a person writes in it.
    openLetter: async () => {
      await desktop({ type: "home:launch-target", requestId: "open", target: "documents", query: {} });
      await letter.getByRole("heading", { name: "My letter" }).waitFor();
    },
    // Another tab signs somebody else in, and this tab looks again.
    enter: async person => {
      // Read first: Home can look by itself at any moment, and then the desktop is that person's already.
      const [before, address] = [launches, await page.locator("#active-shell-frame").getAttribute("src")];
      home.person = person;
      await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
      await page.waitForFunction(old => ![null, undefined, old].includes(document.querySelector("#active-shell-frame")?.getAttribute("src")), address);
      assert.equal(launches, before + 1);
    },
    letterOpen: () => letter.getAttribute("data-app"),
    paths: () => sent.map(([path]) => path),
    // A question can go from the screen a moment before Home hears the answer.
    heard: async paths => {
      while (sent.length < paths.length) { const next = paths[sent.length]; await page.waitForResponse(answer => answer.url().endsWith(next)); }
      assert.deepEqual(sent.map(([path]) => path), paths);
    } };
}

test("Lock Screen asks first when only an app that Home draws is open", { timeout: 60_000 }, async t => {
  const view = await openHome(t);
  await view.openLetter();
  await view.desktop({ type: "home:request-unlock", requestId: "lock", lock: true });
  await view.press(view.lock.getByRole("button", { name: "Cancel" }), { timeout: 5_000 });
  await view.lock.waitFor({ state: "hidden" });
  assert.equal(await view.letterOpen(), "documents-app");
  assert.deepEqual(view.sent, [], "nobody was signed out");
  assert.deepEqual(view.errors, []);
});

test("Escape answers the terminal's question and leaves the open app", { timeout: 60_000 }, async t => {
  const view = await openHome(t);
  await view.openLetter();
  view.home.terminals = [TERMINAL];
  await view.terminal.waitFor();
  // From the desktop too: the app is out of sight behind the question.
  await view.desktop({ type: "home:dismiss-v2-frame" });
  await view.page.keyboard.press("Escape");
  await view.terminal.waitFor({ state: "hidden" });
  await view.heard(["/api/home/cli-mint/cancel"]);
  assert.equal(await view.letterOpen(), "documents-app");
  await view.letter.getByRole("heading", { name: "My letter" }).waitFor();
  // The next press is for the app.
  await view.page.keyboard.press("Escape");
  await view.letter.waitFor({ state: "hidden" });
  assert.equal(await view.letterOpen(), null);
  assert.deepEqual(view.errors, []);
});

const plain = text => [{ style: "plain", text }];
const DELETE = { kind: "modal-confirm", action: "delete", disabled: false, spans: plain("Delete letter"), prompt: plain("Delete it for good?") };

for (const [name, ask, no, path] of [
  ["a terminal's question", view => { view.home.terminals = [TERMINAL]; return view.terminal; }, "Cancel", "/api/home/cli-mint/cancel"],
  ["a publisher's question", view => { view.home.publishers = [PUBLISHER]; return view.publisher; }, "Close", "/api/home/publisher-trust/cancel"],
]) for (const by of ["Escape", "a press"]) test(`${by} answers the app's own open question first and then ${name}`, { timeout: 60_000 }, async t => {
  const view = await openHome(t, { confirm: DELETE });
  await view.openLetter();
  await view.press(view.letter.getByRole("button", { name: "Delete letter" }));
  const own = view.letter.locator("dialog");
  await own.waitFor();
  const answer = (question, button) => by === "Escape" ? view.page.keyboard.press("Escape")
    : view.press(question.getByRole("button", { name: button, exact: true }).last(), { timeout: 5_000 });
  // The app's question lies on top, so it takes each press. It must not do that out of sight.
  const next = ask(view);
  await next.waitFor();
  assert.equal(await own.isVisible(), true, "a question that nobody sees takes the presses");
  await answer(own, "Cancel");
  await own.waitFor({ state: "hidden" });
  assert.deepEqual(view.paths(), [], "that press answered one question only");
  await answer(next, no);
  await next.waitFor({ state: "hidden", timeout: 5_000 });
  await view.heard([path]);
  assert.equal(await view.letterOpen(), "documents-app");
  assert.deepEqual(view.errors, []);
});

test("Escape on Lock Screen leaves the open app and a terminal's question", { timeout: 60_000 }, async t => {
  const view = await openHome(t);
  await view.openLetter();
  await view.desktop({ type: "home:request-unlock", requestId: "lock", lock: true });
  await view.lock.waitFor({ timeout: 5_000 });
  view.home.terminals = [TERMINAL];
  await view.page.waitForFunction(() => !document.querySelector("#home-cli-mint-prompt").hidden);
  await view.page.keyboard.press("Escape");
  await view.lock.waitFor({ state: "hidden" });
  assert.equal(await view.letterOpen(), "documents-app");
  assert.equal(await view.terminal.isVisible(), true);
  assert.deepEqual(view.sent, [], "nothing was cancelled and nobody was signed out");
  assert.deepEqual(view.errors, []);
});

test("a publisher's question comes also when its page did not load the first time", { timeout: 60_000 }, async t => {
  let failures = 0;
  const view = await openHome(t, { publishers: [PUBLISHER], unanswered: path => path === "home-publisher-trust.js" && failures++ === 0 });
  await view.publisher.waitFor({ timeout: 20_000 });
  assert.ok(failures > 1, "Home asked for the page again");
  await view.press(view.publisher.getByRole("button", { name: "Close" }));
  await view.publisher.waitFor({ state: "hidden" });
  await view.heard(["/api/home/publisher-trust/cancel"]);
  assert.deepEqual(view.errors, []);
});

test("a page that does not load is asked for by one try at a time and ever more seldom, whoever signs in meanwhile", { timeout: 60_000 }, async t => {
  const tries = [];
  let back = false;
  const view = await openHome(t, { publishers: [PUBLISHER], unanswered: path => path === "home-publisher-trust.js" && tries.push(Date.now()) > 0 && !back });
  const until = tries[0] + 9_000;
  for (const person of ["bob", "alice", "bob"]) await view.enter(person);
  await new Promise(done => setTimeout(done, until - Date.now()));
  // The first one, then after 2 and after 4 more seconds. The next is 8 seconds later.
  assert.equal(tries.length, 3, `${tries.map(at => at - tries[0])}`);
  back = true;
  await view.publisher.waitFor({ timeout: 20_000 });
  assert.deepEqual(view.errors, []);
});

for (const [name, ask] of [
  ["a terminal's question", view => { view.home.terminals = [TERMINAL]; return view.terminal; }],
  ["the choice between two terminals", view => { view.home.terminals = [TERMINAL, "f".repeat(32)]; return view.terminal; }],
  ["a publisher's question", view => { view.home.publishers = [PUBLISHER]; return view.publisher; }],
]) test(`Tab stays in ${name}, and Escape still answers it`, { timeout: 60_000 }, async t => {
  const view = await openHome(t);
  await view.openLetter();
  const question = ask(view);
  await question.waitFor();
  const buttons = await question.getByRole("button").count();
  assert.ok(buttons >= 2);
  const focused = () => question.evaluate(node => {
    const all = [...node.querySelectorAll("button")].filter(button => button.checkVisibility());
    return all.indexOf(document.activeElement);
  });
  // Also when a press beside the buttons has taken the keyboard from them.
  await question.evaluate(() => document.activeElement.blur());
  for (const [key, first, step] of [["Tab", 0, 1], ["Shift+Tab", buttons - 2, -1]]) {
    for (let press = 0; press <= buttons; press += 1) {
      await view.page.keyboard.press(key);
      assert.equal(await focused(), (first + step * press + 2 * buttons) % buttons, `${key}, press ${press + 1}`);
    }
    if (key === "Tab") assert.equal(await focused(), 0);
    await question.evaluate(node => [...node.querySelectorAll("button")].filter(button => button.checkVisibility()).at(-1).focus());
  }
  await view.page.keyboard.press("Escape");
  await question.waitFor({ state: "hidden" });
  assert.equal(await view.letterOpen(), "documents-app");
  assert.deepEqual(view.errors, []);
});

test("on a locked Home Escape answers the terminal's question", { timeout: 60_000 }, async t => {
  const browser = await requireProductSmokePlaywright().chromium.launch({ headless: true, ...productSmokeLaunchOptions() });
  t.after(() => browser.close());
  const { home, page, errors } = await openDoor(t, browser, { ...RESTARTED, session: "auth:1", signIns: 1,
    terminals: [{ request_id: TERMINAL, status: "pending" }] });
  const question = page.locator("#home-cli-mint-prompt");
  await question.waitFor();
  // The passphrase is asked for below. Either of the two can be there first.
  await page.locator("#home-keys[open]").waitFor();
  const refused = page.waitForRequest(request => request.url().endsWith("/api/home/cli-mint/cancel"), { timeout: 5000 });
  home.terminals = [];
  await page.keyboard.press("Escape");
  await refused;
  await question.waitFor({ state: "hidden" });
  assert.deepEqual(errors, []);
});

test("Escape answers one of two questions, the one on top", { timeout: 60_000 }, async t => {
  const view = await openHome(t, { publishers: [PUBLISHER] });
  await view.publisher.waitFor();
  view.home.terminals = [TERMINAL];
  await view.terminal.waitFor();
  await view.page.keyboard.press("Escape");
  await view.terminal.waitFor({ state: "hidden" });
  await view.heard(["/api/home/cli-mint/cancel"]);
  assert.equal(await view.publisher.isVisible(), true);
  await view.page.keyboard.press("Escape");
  await view.publisher.waitFor({ state: "hidden" });
  await view.heard(["/api/home/cli-mint/cancel", "/api/home/publisher-trust/cancel"]);
  assert.deepEqual(view.errors, []);
});

const PHRASE = "a passphrase for Home";

test("Home keys close with what the person typed when another person signs in", { timeout: 60_000 }, async t => {
  // Closing this sheet of an updated Home otherwise answers "Later".
  const view = await openHome(t, { kek: "legacy-plaintext" });
  await view.desktop({ type: "home:request-unlock", requestId: "keys", vault: true });
  await view.press(view.keys.getByRole("button", { name: "Write my own" }));
  const field = view.keys.getByLabel("Home passphrase", { exact: true });
  await field.fill(PHRASE);
  await view.enter("bob");
  await view.keys.waitFor({ state: "hidden", timeout: 5_000 });
  assert.equal(await field.inputValue(), "");
  assert.equal(await view.keys.locator("p[role=status]").textContent(), "");
  assert.deepEqual(view.sent, [], "Home gets no answer in the next person's name");
  assert.deepEqual(view.looked, ["home.alice"]);
  assert.deepEqual(view.errors, []);
});

test("a late answer about Home keys writes nothing on the next person's sheet", { timeout: 60_000 }, async t => {
  const view = await openHome(t, { kek: "legacy-plaintext" });
  const asked = new Promise(got => {
    view.home.answer = path => path === "/api/auth/home/wrap-keys" ? new Promise(got) : null;
  });
  await view.desktop({ type: "home:request-unlock", requestId: "keys", vault: true });
  await view.press(view.keys.getByRole("button", { name: "Write my own" }));
  await view.keys.getByLabel("Home passphrase", { exact: true }).fill(PHRASE);
  await view.press(view.keys.getByRole("button", { name: "Set passphrase" }));
  const late = await asked; // Home has the question before the next person comes
  await view.enter("bob");
  await view.keys.waitFor({ state: "hidden", timeout: 5_000 });
  await view.desktop({ type: "home:request-unlock", requestId: "keys", vault: true });
  await view.keys.getByRole("button", { name: "Set passphrase" }).waitFor();
  await view.press(view.keys.getByRole("button", { name: "Write my own" }));
  const says = await view.keys.innerText();
  const answered = view.page.waitForResponse(response => response.url().endsWith("/wrap-keys"));
  late({ status: 428, body: "Check that these people have their Recovery Kit file: Carol." });
  await answered;
  await view.page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))));
  assert.equal(await view.keys.innerText(), says);
  assert.equal(await view.keys.getByLabel("Home passphrase", { exact: true }).isVisible(), true);
  assert.deepEqual(view.sent, [["/api/auth/home/wrap-keys", "home.alice"]]);
  assert.deepEqual(view.looked, ["home.alice", "home.bob"]);
  assert.deepEqual(view.errors, []);
});

test("a late yes to the person before does not load the next person's Home again", { timeout: 60_000 }, async t => {
  const view = await openHome(t);
  const asked = new Promise(got => {
    view.home.answer = path => path === "/api/auth/home/lock" ? new Promise(got) : null;
  });
  await view.desktop({ type: "home:request-unlock", requestId: "keys", vault: true });
  await view.press(view.keys.getByRole("button", { name: "Lock Home", exact: true }));
  const late = await asked; // Home has the question before the next person comes
  await view.enter("bob");
  await view.keys.waitFor({ state: "hidden", timeout: 5_000 });
  await view.page.evaluate(() => { globalThis.unsaved = "Bob's work"; });
  const answered = view.page.waitForResponse(response => response.url().endsWith("/api/auth/home/lock"));
  late({ json: { locked: true } });
  await answered;
  await view.page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done)))).catch(() => {});
  await view.page.waitForLoadState();
  assert.equal(await view.page.evaluate(() => globalThis.unsaved), "Bob's work", "Home loaded its page again");
  assert.deepEqual(view.sent, [["/api/auth/home/lock", "home.alice"]]);
  assert.deepEqual(view.looked, ["home.alice"]);
  assert.deepEqual(view.errors, []);
});

test("Lock Screen's question closes when another person signs in", { timeout: 60_000 }, async t => {
  const view = await openHome(t);
  await view.openLetter();
  await view.desktop({ type: "home:request-unlock", requestId: "lock", lock: true });
  await view.lock.waitFor({ timeout: 5_000 });
  await view.enter("bob");
  await view.lock.waitFor({ state: "hidden", timeout: 5_000 });
  assert.equal(await view.letterOpen(), null, "the app of the person before is gone");
  assert.deepEqual(view.sent, [], "nobody was signed out");
  assert.deepEqual(view.errors, []);
});
