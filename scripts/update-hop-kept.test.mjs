// The questions of lib/update-hop-kept.mjs against a stand-in for Home that can lose one thing.
import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { BROWSER_MACHINES, CONNECTOR_OFF, CONNECTOR_STARTING, keptByUpdates, NOT_OFFERED, screenContacts } from "./lib/update-hop-kept.mjs";
import { spoken } from "./words.mjs";

const HOST = "api.coingecko.com";

function list(contacts) {
  const rows = new Map(), asked = [];
  const elements = new Map([
    ["people.title", { text: { spans: [{ text: `Contacts (${contacts.length})` }] } }],
    ["people.rows", { rows: { version: 3, total: contacts.length } }],
  ]);
  return {
    asked, elements, rows: new Map([["people.rows", { version: 3, rows }]]),
    look: async () => elements,
    async say({ rows_wanted: range }) {
      asked.push(range);
      const [, , first, count] = range;
      contacts.slice(first, first + count).forEach(({ contact_id, display_name }, index) =>
        rows.set(first + index, { key: contact_id, cells: [[{ text: display_name }]] }));
    },
  };
}

test("People continues at the first missing contact, including row 201", async () => {
  const contacts = Array.from({ length: 201 }, (_, n) => ({ contact_id: String(n), display_name: "Bob" }));
  const people = list(contacts);
  assert.deepEqual(await screenContacts(people, contacts), []);
  assert.deepEqual(await screenContacts(people, contacts), contacts);
  assert.deepEqual(people.asked, [["people.rows", 3, 0, 200], ["people.rows", 3, 200, 1]]);
  people.rows.get("people.rows").rows.delete(12);
  assert.deepEqual(await screenContacts(people, contacts), contacts);
  assert.equal(people.asked.at(-1)[2], 12);
});

test("each contact needs its own row with its own name, in either order", async () => {
  const bob = { contact_id: "a", display_name: "Bob" }, other = { ...bob, contact_id: "b" };
  const jo = { ...other, display_name: "Jo" };
  assert.deepEqual(await screenContacts(list([bob, jo]), [bob, other]), []);
  assert.deepEqual(await screenContacts(list([bob, bob]), [bob, other]), []);
  assert.deepEqual(await screenContacts(list([bob, other]), [bob, bob]), []);
  assert.deepEqual(await screenContacts(list([jo, bob]), [bob, jo]), [bob, jo]);
  assert.deepEqual(await screenContacts(list([bob, jo]), [other, { ...jo, contact_id: "a" }]), []);
});
// The sentence that Home writes when its list does not name the address, read from the code that writes it.
const [, REFUSAL] = /fn refusal_text\([^)]*\) -> String \{\s*format!\(\s*"([^"]+)"/.exec(
  spoken(readFileSync(new URL("../elastos/crates/elastos-server/src/carrier_www.rs", import.meta.url), "utf8")));
const NOT_CONFIGURED = "wallet price source is not configured; use a typed oracle/provider source";

const source = (path) => spoken(readFileSync(new URL("../elastos/crates/elastos-server/src/" + path, import.meta.url), "utf8"));

/** A Home: `lose` is what is gone from the first step after `before` on, or wrong from the start. */
function home(lose = "", hasBrowser = true) {
  const at = { version: 2, contact: null, prices: null, internet: null, connector: null, hosts: [], notice: false, messages: [], step: 0, waits: { "never finishes": 1e9, "another document": 0 }[lose] ?? 1 };
  const gone = (name) => lose === name && at.step > 0;
  const contacts = () => !at.contact || gone("contact") ? [] : [{ contact_id: gone("contact changed") || at.version === 3 && lose === "contact changed later" ? "two" : "one",
    display_name: gone("contact name") ? "Unknown" : "Friend", conversation_id: "direct:1", relationship: "connected", can_message: true },
  ...(gone("contact twice") ? [{ display_name: "Other" }] : [])];
  // People's page is in the published release alone.
  const page = (answer) => (body) => { assert.equal(at.version, 2, "this source has no page of People"); return answer(body); };
  const answers = {
    "people/contacts/request": page(({ profile_id }) => { at.contact = profile_id; return { status: "requested" }; }),
    "people/summary": page(() => ({ people: { contacts: contacts() } })),
    "../wallet/prices?request_access=true": () => at.prices !== "yes" || gone("prices")
      ? { unavailable: true, note: NOT_CONFIGURED, asks: at.prices ??= "asked" }
      : at.version === 3 && (!at.hosts.includes(HOST) || at.step > 1 && lose === "address")
        ? { unavailable: true, note: REFUSAL.replace(/\{\w*\}/, HOST) } : { unavailable: false },
    "browser/open": () => at.version === 3 && at.waits-- > 0 ? [403, { code: "browser_update_finishing" }]
      : at.internet === "yes" && !gone("internet") ? [400, { message: "invalid Browser instance binding" }]
      : (at.internet ??= "asked", [403, { code: "browser_internet_grant_required" }]),
    "browser/internet": () => at.internet === "yes" ? { status: "granted", request_id: "b1",
      request: { grant_id: gone("new grant") || at.step > 1 && lose === "renewed twice" ? "g2" : at.version === 3 ? "g3" : "g1", issued_at: gone("new answer") ? 9 : 5 } }
      : { status: "requested", request: { request_id: "b1" } },
    "wallet-walletconnect/internet": (body) => {
      if (body) at.connector = "requested";
      return { status: gone("no") ? "granted" : at.connector, request: { id: "w1" } };
    },
    "wallet-walletconnect/relay-admission": () => {
      assert.equal(at.version, 2, "this source has no page of Wallet's connection");
      return gone("no") ? { token: "admitted" } : [403, { error: "walletconnect_internet_off" }];
    },
    "wallet-walletconnect/screen/view?run=run-1&after=0&now=true": () => {
      assert.equal(at.version, 3);
      assert.equal(at.screen, "new", "the page of Wallet's connection begins once");
      at.screen = "begun";
      return { revision: 1, windows: [{ id: 0, order: ["state"], elements: [{ id: "state", body: { status: { text: CONNECTOR_STARTING } } }] }] };
    },
    "wallet-walletconnect/screen/view?run=run-1&after=1&now=true": () => {
      assert.equal(at.screen, "shown");
      const text = lose === "no later" ? "No wallet connected." : CONNECTOR_OFF;
      return { revision: 2, windows: [{ id: 0, elements: [{ id: "state", body: { status: { text } } }] }] };
    },
    "wallet-walletconnect/screen/view?run=run-1&after=2&now=true": () =>
      at.screen === "closed" ? [410, null] : { revision: 2, windows: [] },
    "wallet-walletconnect/screen/say?run=run-1": ([{ did }]) => {
      assert.deepEqual([did.window, did.seen], [0, did.what === "window_closed" ? 2 : 1]);
      if (did.what === "window_closed") at.screen = lose === "stays open" ? "shown" : "closed";
      else { assert.deepEqual(did.what, { window_shown: "wide" }); at.screen = "shown"; }
      return [200, [{ ok: null }]];
    },
    // People draws its list when the page is shown, and gives the rows that the page asks for.
    "people/screen/view?run=people-7&after=0&now=true": () => ({ revision: 1, windows: [{ id: 0, order: ["where"],
      elements: [{ id: "where", body: { tabs: {} } }], rows: {} }] }),
    "people/screen/view?run=people-7&after=1&now=true": () => {
      assert(at.people.shown, "People draws for a page that nobody sees");
      if (lose === "empty screen") return { revision: 1, windows: [] };
      const row = ({ contact_id, display_name }) => ({ key: lose === "wrong contact on the screen" ? "stranger" : contact_id,
        cells: [[{ text: `\u2068${lose === "no name on the screen" ? "Somebody" : display_name}\u2069` }], [{ text: "Online now" }]] });
      return { revision: 1, windows: [{ id: 0, order: ["people.title", "people.rows"], elements: [
        { id: "people.title", body: { text: { spans: [{ text: `Contacts (${lose === "one more on the screen" ? 2 : contacts().length})` }] } } },
        { id: "people.rows", body: { rows: { version: 3, total: contacts().length } } }],
      rows: at.people.asked ? { "people.rows": { version: 3, rows: contacts().map((one, place) => [place, row(one)]) } } : {} }] };
    },
    "people/screen/say?run=people-7": ([{ did }]) => {
      assert.deepEqual([did.window, did.seen], [0, 1]);
      if (did.what.window_shown) at.people.shown = did.what.window_shown === "wide";
      else {
        assert.deepEqual(did.what, { rows_wanted: ["people.rows", 3, 0, contacts().length] });
        at.people.asked = true;
      }
      return [200, [{ ok: null }]];
    },
    "wallet/web-access": (body) => {
      if (body) { assert.equal(body.step_up_token, "proof:web-access.allow"); at.hosts.push(...body.hosts); at.notice = false; }
      const asked = lose === "wider question" ? [HOST, "example.com"] : [HOST];
      return { can_allow: true, needs: asked.filter((host) => !at.hosts.includes(host)).map((host) => ({ host, purpose: "prices" })) };
    },
    "inbox/actions": ({ action_id, step_up_token }) => {
      if (action_id === "browser-internet-allow:b1" && step_up_token === "proof:browser.internet.grant") at.internet = "yes";
      else if (action_id === "wallet-price-http-approve:coingecko") at.prices = "yes";
      else if (action_id === "walletconnect-internet-deny:w1") at.connector = "refused";
      else return [400, {}];
      return {};
    },
    "inbox/summary": () => ({ notifications: { entries: [
      ...(at.prices === "asked" ? ["external_http_request"] : []), ...(at.internet === "asked" ? ["browser_internet_request"] : []),
      ...(at.connector === "requested" || gone("asked again") ? ["walletconnect_internet_request"] : []),
      ...(at.notice && lose !== "no notice" ? ["web_access_notice"] : []), "contact_accepted"].map((kind) => ({ id: kind, kind })) } }),
    "chat-room/direct/messages/send": ({ text }) => {
      const [what, id, link] = text.split(" ");
      if (what === "Document") assert.equal(link, "elastos://made");
      at.messages.push({ direction: "outgoing", text, delivery_state: "receipt_settled" }, { direction: "incoming", delivery_state: "received",
        text: what === "Document" ? `Received ${id} ${lose === "another document" ? "e" : "d"}` : text.replace("Question", "Answer") });
      return { status: "pending" };
    },
    "chat-room/direct/conversations/direct%3A1/messages": () => ({ messages: at.messages }),
  };
  const request = async (path, token, body) => {
    assert.equal(token, { "../wallet": "wallet", people: "people", inbox: "inbox", browser: "browser", wallet: "wallet",
      "wallet-walletconnect": "wallet-walletconnect", "chat-room": "chat-room" }[path.startsWith("../") ? "../wallet" : path.split("/")[0]]);
    const said = answers[path](body);
    return Array.isArray(said) ? { status: said[0], body: said[1] } : { status: 200, body: said };
  };
  // An app that Home draws itself has no token, and Home's own page asks for what is on its screen.
  const launch = async (app) => {
    assert(app !== "browser" || hasBrowser, "the journey opened Browser where Home has none");
    assert(app !== "people" || at.version !== 3, "People was opened without its screen");
    return app;
  };
  launch.screen = async (app) => {
    assert.equal(at.version, 3);
    if (app === "people") {
      at.people = { shown: false, asked: false };
      return { token: app, run: lose === "still a page" ? "" : "people-7" };
    }
    assert.equal(app, "wallet-walletconnect");
    at.screen = "new";
    return { token: app, run: lose === "connection still a page" ? "" : "run-1" };
  };
  launch.refused = async (app) => {
    assert.equal(app, "browser");
    if (at.version === 3) return lose === "no Browser for Intel" ? { status: 404, error: NOT_OFFERED } : { status: 200, opened: true };
    return hasBrowser || gone("the answer about Browser") ? { status: 200, opened: true }
      : lose === "another refusal" ? { status: 502 } : { status: 404, error: NOT_OFFERED };
  };
  launch.home = async (path) => {
    assert.equal(at.version, 3);
    const said = { "/api/apps/home/summary": { people: { contacts: contacts() } } }[path];
    assert(said, path);
    return { ok: true, status: 200, body: said };
  };
  return { at, launch, request, page: { evaluate: async (_, { operation }) => "proof:" + operation } };
}

async function journey(lose = "", machine = "linux-arm64") {
  const folder = mkdtempSync(join(tmpdir(), "update-hop-kept-"));
  try {
    writeFileSync(join(folder, "person.json"), JSON.stringify({ name: "Friend", profile_id: "did:key:zfriend" }));
    const { at, launch, request, page } = home(lose, BROWSER_MACHINES.includes(machine));
    const kept = keptByUpdates({ page, folder, request, machine, patience: ["never finishes", "another document"].includes(lose) || /^contact|screen$/.test(lose) ? 0 : lose === "stays open" ? 0.1 : 1 });
    const rows = [await kept.check("before", launch)];
    at.step += 1;
    rows.push(await kept.check("rollback", launch));
    Object.assign(at, { version: 3, notice: true });
    rows.push(await kept.check("cutover", launch));
    at.step += 1;
    rows.push(await kept.check("undo", launch));
    return { at, rows, message: await kept.message(launch, { link: "elastos://made", sha256: "d" }), contact: kept.contact };
  } finally {
    rmSync(folder, { recursive: true });
  }
}

test("the contact and every answer to an app are the same after each step", async () => {
  const { at, rows, message, contact } = await journey();
  assert.equal(contact, "Friend");
  for (const row of rows) assert.deepEqual(row, rows[0]);
  assert.match(rows[0].contact_sha256, /^[0-9a-f]{64}$/);
  assert.deepEqual([at.contact, at.hosts, message], ["did:key:zfriend", [HOST], { delivered: true, answered: true, document_received: true }]);
});

for (const [lose, said] of Object.entries({
  contact: /^Error: Home lost the contact at rollback/,
  "contact name": /^Error: Home lost the contact at rollback/,
  "contact changed": /^Error: Home changed the contact at rollback$/,
  "contact twice": /^Error: People shows more than the one contact at rollback/,
  "contact changed later": /^Error: Home changed the contact at cutover$/,
  "still a page": /^Error: Home did not open People as an app of its own at cutover/,
  "empty screen": /^Error: Home lost the contact at cutover/,
  "no name on the screen": /^Error: Home lost the contact at cutover/,
  "wrong contact on the screen": /^Error: Home lost the contact at cutover/,
  "one more on the screen": /^Error: Home lost the contact at cutover/,
  internet: /^Error: Home lost the person's yes to the internet for Browser at rollback/,
  "new grant": /^Error: Home lost the person's yes to the internet for Browser at rollback/,
  "renewed twice": /^Error: Home lost the person's yes to the internet for Browser at undo/,
  "new answer": /^Error: Home shows another yes for Browser than the person gave at rollback$/,
  "never finishes": /^Error: Browser still waited for the update at cutover within 0s$/,
  prices: /^Error: Home lost the person's yes to prices for Wallet at rollback/,
  address: /^Error: Home lost the person's yes to prices for Wallet at undo/,
  no: /^Error: Home lost the person's no to Wallet's connection at rollback/,
  "no later": /^Error: Home lost the person's no to Wallet's connection at cutover/,
  "connection still a page": /^Error: Home did not open Wallet's connection as an app of its own at cutover$/,
  "stays open": /^Error: Wallet's connection went on after its window was closed at cutover within 6s$/,
  "asked again": /^Error: Home asks the person again at rollback, seen \["walletconnect_internet_request"\]$/,
  "no notice": /^Error: Inbox does not say once that apps wait/,
  "another document": /^Error: The contact did not get the document that was published before the update within 0s$/,
  "wider question": /^Error: Wallet does not ask for exactly the address of its prices/,
})) {
  test(`a Home with this fault is named: ${lose}`, async () => {
    await assert.rejects(journey(lose), said);
  });
}

test("the words of Wallet's connection are the ones that its screen shows", () => {
  const words = JSON.parse(readFileSync(new URL("../words/en/wallet-walletconnect.json", import.meta.url), "utf8"));
  assert.deepEqual([CONNECTOR_STARTING, CONNECTOR_OFF], [words["wallet-walletconnect.screen_starting"], words["wallet-walletconnect.screen_off"]]);
});

test("the machines with Browser, and Home's answer on the others, are the ones that Home names", () => {
  const [, named] = /fn browser_available\(platform: &str\) -> bool \{\s*matches!\(platform, ([^)]+)\)/.exec(source("setup/browser_config.rs"));
  assert.deepEqual(named.split("|").map((name) => JSON.parse(name)).sort(), [...BROWSER_MACHINES].sort());
  assert(source("api/gateway_home_runtime.rs").includes(`"error": "${NOT_OFFERED}"`));
  const [, more] = /fn browser_app_available\([^)]*\) -> bool \{([^}]+)\}/.exec(source("api/browser_capsules.rs"));
  assert.deepEqual(more.match(/"[a-z0-9-]+"/g), ['"linux-amd64"']);
});

test("where the published release has no Browser it says so, this source opens it, and the other answers are compared", async () => {
  const { at, rows } = await journey("", "linux-x64");
  for (const row of rows) assert.deepEqual(row, { ...rows[0], app_yes_works: true, app_no_refuses: true, browser_offered: false });
  assert.deepEqual([at.prices, at.connector, at.internet, at.hosts], ["yes", "refused", null, [HOST]]);
  assert.equal((await journey()).rows[0].browser_offered, true);
});

for (const [lose, said] of Object.entries({
  "another refusal": /^Error: Home did not say at before that it has no Browser on this machine, seen \{"status":502\}$/,
  "the answer about Browser": /^Error: Home did not say at rollback that it has no Browser on this machine/,
  "no Browser for Intel": /^Error: Home did not open Browser at cutover, which can use another Home's engine/,
  prices: /^Error: Home lost the person's yes to prices for Wallet at rollback/,
  address: /^Error: Home lost the person's yes to prices for Wallet at undo/,
  no: /^Error: Home lost the person's no to Wallet's connection at rollback/,
  "asked again": /^Error: Home asks the person again at rollback/,
})) {
  test(`a Home without Browser and with this fault is named: ${lose}`, async () => {
    await assert.rejects(journey(lose, "linux-x64"), said);
  });
}
