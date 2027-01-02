// What the update journey (update-hop-compare.py) also compares after each step: the person's contact, and what
// the person allowed and refused the apps. Everything is asked of the running Home with the token of the app that
// asks for it on its own page. home-passkey-virtual-auth-smoke.mjs drives it.
import { createHash, randomUUID } from "node:crypto";
import { readFileSync } from "node:fs";
import { join } from "node:path";

// The steps that end on the published release. Every other step ends on this source.
export const PUBLISHED = ["before", "cli", "rollback", "staging", "automatic", "cold", "never-ready-first"];
const PRICES_HOST = "api.coingecko.com";
// Wallet's note when nobody has allowed prices, in both releases (gateway_wallet_prices.rs).
const PRICES_NOT_ALLOWED = /price source is not configured|price HTTP source is not approved/;
// The refusal of the web access list that 3.0 has and 2.0.2 has not (refusal_text in carrier_www.rs).
const WEB_LIST_REFUSES = `This Home does not allow web access to ${PRICES_HOST}. A Home owner can allow it in System > Models > Web access.`;
// Browser's answer while the update can still go back by itself (gateway_browser.rs).
const UPDATE_FINISHES = "browser_update_finishing";
const BROWSER_REQUEST = "browser_internet_request";
const REQUESTS = [BROWSER_REQUEST, "walletconnect_internet_request", "external_http_request"];
// The machines on which Home has an engine for Browser, in both releases (browser_available in setup/browser_config.rs).
// On Intel Linux the published release has the package and refuses to open it, always with this answer. The sealed
// Browser of this source opens there, because it can use another Home's engine (browser_app_available).
export const BROWSER_MACHINES = ["darwin-arm64", "linux-arm64"];
export const NOT_OFFERED = "Home target not found";
// What the screen of Wallet's connection says in this source (words/en/wallet-walletconnect.json).
export const CONNECTOR_STARTING = "Checking the connection…";
export const CONNECTOR_OFF = "WalletConnect is off.";

const rows = (value) => Array.isArray(value) ? value.flatMap(rows)
  : value && typeof value === "object" ? [value, ...Object.values(value).flatMap(rows)] : [];
const sha = (value) => createHash("sha256").update(JSON.stringify(value)).digest("hex");
const seconds = (count) => new Promise((resolve) => setTimeout(resolve, count * 1_000));

export async function until(ask, message, limit = 120) {
  const deadline = performance.now() + limit * 1_000;
  for (;;) {
    const found = await ask();
    if (found) return found;
    if (performance.now() > deadline) throw new Error(`${message} within ${limit}s`);
    await seconds(1);
  }
}

// Home's own page asks the passkey, with the function that it uses for the Allow buttons of its apps.
export function stepUp(page, token, operation, request) {
  return page.evaluate(async ({ token, operation, request }) => {
    const loaded = performance.getEntriesByType("resource").map((entry) => entry.name)
      .find((name) => new URL(name).pathname === "/home/shell-auth.js");
    const { requestPasskeyStepUp } = await import(loaded || "/home/shell-auth.js");
    return requestPasskeyStepUp(token, operation, request);
  }, { token, operation, request });
}

// The list of contacts in People.
const PEOPLE_ROWS = "people.rows";

// One range per turn of checkContact's existing wait. A new version starts with its own rows.
export async function screenContacts(people, contacts) {
  const look = async () => {
    const list = (await people.look()).get(PEOPLE_ROWS)?.rows;
    const kept = people.rows.get(PEOPLE_ROWS);
    const rows = list && kept?.version === list.version ? kept.rows : new Map();
    let first = 0;
    while (first < list?.total && rows.has(first)) first++;
    return { list, rows, first };
  };
  let { list, rows, first } = await look();
  if (list && first < list.total) {
    await people.say({ rows_wanted: [PEOPLE_ROWS, list.version, first, Math.min(200, list.total - first)] });
    ({ list, rows, first } = await look());
  }
  if (list?.total !== contacts.length || first !== contacts.length || rows.size !== first) return [];
  const text = (spans) => spans.map((span) => span.text).join("").replace(/[\u2068\u2069]/g, "");
  if (text(people.elements.get("people.title")?.text?.spans || []) !== `Contacts (${contacts.length})`) return [];
  const names = new Map(contacts.map((row) => [row.contact_id, row.display_name]));
  if (names.size !== contacts.length) return [];
  for (const row of rows.values()) {
    if (!row.key || names.get(row.key) !== text(row.cells[0])) return [];
    names.delete(row.key);
  }
  return contacts;
}

/**
 * `folder` holds what the contact's own Home writes (update-hop-contact.mjs). `launch(app)` answers the token of a
 * freshly opened app, and `launch.home(path)` asks what Home's own page
 * asks. `launch.screen(app)` answers {token, run} of an app whose screen Home draws. `launch.refused(app)` answers
 * {status, error} of an app that Home does not open. `request(path, token, body)`
 * asks an app's route and answers {status, body}. A test without a real Home has no `patience`.
 */
export function keptByUpdates({ page, folder, request, patience = 1, machine = `${process.platform}-${process.arch}` }) {
  const hasBrowser = BROWSER_MACHINES.includes(machine);
  const contact = JSON.parse(readFileSync(join(folder, "person.json"), "utf8"));
  let conversation, contactSha, internetAnswer, internetGrant, renewed = false, listed = false;
  const need = (condition, message, seen) => {
    if (!condition) throw new Error(seen === undefined ? message : `${message}, seen ${JSON.stringify(seen)}`);
  };

  const inboxOf = async (inbox) => {
    const { status, body } = await request("inbox/summary", inbox);
    need(status === 200, "Inbox did not open", { status });
    return rows(body).filter((entry) => typeof entry.id === "string" && typeof entry.kind === "string");
  };
  const answer = async (inbox, action_id, step_up_token) => {
    const { status } = await request("inbox/actions", inbox, { action_id, ...(step_up_token ? { step_up_token } : {}) });
    need(status === 200, `Inbox refused the answer ${action_id.split(":")[0]}`, { status });
  };

  // The published release has a page for People. In this source Home draws People itself: the rows are the ones with
  // which Home opens a conversation, and they count only while People's own screen shows as many people, each by name.
  async function contactsOf(name, launch, people) {
    if (PUBLISHED.includes(name)) {
      const { status, body } = await request("people/summary", people);
      return status === 200 ? body?.people?.contacts || [] : [];
    }
    const contacts = (await launch.home("/api/apps/home/summary")).body?.people?.contacts || [];
    return screenContacts(people, contacts);
  }

  // The person gives the contact's profile to People. The other person accepts in their own Inbox.
  async function checkContact(name, launch, initial) {
    let people;
    if (PUBLISHED.includes(name)) people = await launch("people");
    else {
      const launched = await launch.screen("people");
      need(launched.run, `Home did not open People as an app of its own at ${name}`);
      people = drawnApp("people", "People", name, launched);
      await until(async () => (await people.look()).size > 0, `People drew nothing at ${name}`, 60 * patience);
      await people.say({ window_shown: "wide" });
    }
    if (initial) {
      const asked = await until(async () => {
        const { status, body } = await request("people/contacts/request", people, { profile_id: contact.profile_id });
        return status === 200 && body;
      }, "People did not send the request for a contact");
      need(asked.status, "People did not say what became of the request for a contact");
    }
    let shown = [];
    const kept = await until(async () => {
      const contacts = await contactsOf(name, launch, people);
      shown = contacts.map((row) => [row.display_name === contact.name, row.relationship, row.can_message]);
      return contacts.find((row) => row.display_name === contact.name && row.can_message === true && row.conversation_id);
    }, `Home lost the contact at ${name}: People did not show its name and that it can be written to`, (initial ? 120 : 60) * patience)
      .catch((error) => { throw new Error(`${error.message}, seen ${JSON.stringify(shown)}`); });
    need(shown.length === 1, `People shows more than the one contact at ${name}`, shown);
    conversation = kept.conversation_id;
    const found = sha([kept.contact_id, kept.display_name, kept.conversation_id, kept.relationship]);
    contactSha ??= found;
    need(found === contactSha, `Home changed the contact at ${name}`);
    return contactSha;
  }

  // Prices have no app name in their path.
  const prices = async (wallet) => {
    const { status, body } = await request("../wallet/prices?request_access=true", wallet);
    need(status === 200 && typeof body?.unavailable === "boolean", "Wallet's prices did not answer", { status });
    return { allowed: !PRICES_NOT_ALLOWED.test(body.note || ""), listed: body.note !== WEB_LIST_REFUSES };
  };
  // Browser asks for a website from a window that Home does not know. Home looks at the person's answer first, the whole
  // stored permission with it, and only then at the window: so it refuses the window only when the answer is a yes.
  const openWebsite = async (browser) => {
    const { status, body } = await request("browser/open", browser, { url: "https://example.com/", reason: "open browser page",
      display_mode: "webrtc_remote_display", guarantee_level: "mechanism_microvm", async_open: true, browser_instance: "unknown window" });
    const said = { status, code: body?.code, message: body?.message };
    return { ...said, permitted: status === 400 && said.message === "invalid Browser instance binding",
      refused: status === 403 && said.code === "browser_internet_grant_required" };
  };
  const connect = async (connector) => {
    const { status, body } = await request("wallet-walletconnect/relay-admission", connector, {});
    return { status, off: status === 403 && body?.error === "walletconnect_internet_off" };
  };
  // An app whose screen Home draws, as Home's page has it: `title` is what a fault calls it.
  const drawnApp = (app, title, name, { token, run }) => {
    const path = (part, more = "") => `${app}/screen/${part}?run=${encodeURIComponent(run)}${more}`;
    let seen = 0;
    const elements = new Map(), rows = new Map();
    // Each look brings what is new. A look from the start would count as a new page, which is not shown yet.
    const view = () => request(path("view", `&after=${seen}&now=true`), token);
    const look = async () => {
      const { status, body } = await view();
      need(status === 200, `${title} has no screen at ${name}`, { status });
      seen = body.revision;
      const window = body.windows?.find((one) => one.id === 0);
      for (const element of window?.elements || []) elements.set(element.id, element.body);
      if (window?.order) for (const id of [...elements.keys()]) if (!window.order.includes(id)) elements.delete(id);
      for (const [id, part] of Object.entries(window?.rows || {})) {
        if (rows.get(id)?.version !== part.version) rows.set(id, { version: part.version, rows: new Map() });
        for (const [place, row] of part.rows) rows.get(id).rows.set(Number(place), row);
      }
      return elements;
    };
    const say = (what) => until(async () => {
      const { status, body } = await request(path("say"), token, [{ did: { window: 0, seen, what } }]);
      const answer = (status === 200 && Array.isArray(body) && body[0]) || {};
      if ("ok" in answer) return true;
      need(["conflict", "unavailable"].includes(answer.refused?.why), `${title} did not take ${JSON.stringify(what)} at ${name}`, { status });
      await look();
      return false;
    }, `${title} never stood still at ${name}`, 60 * patience);
    return { view, look, say, elements, rows };
  };
  const drawnConnect = async (name, launched) => {
    const { view, look, say } = drawnApp("wallet-walletconnect", "Wallet's connection", name, launched);
    const text = async () => (await look()).get("state")?.status?.text;
    await until(text, `Wallet's connection drew nothing at ${name}`, 60 * patience);
    await say({ window_shown: "wide" });
    const said = await until(async () => {
      const now = await text();
      return now && now !== CONNECTOR_STARTING && now;
    }, `Wallet's connection did not say its state at ${name}`, 60 * patience);
    await say("window_closed");
    await until(async () => (await view()).status === 410, `Wallet's connection went on after its window was closed at ${name}`, 60 * patience);
    return { off: said === CONNECTOR_OFF };
  };

  // The published release's apps ask, and the person answers in Inbox: Browser may use the internet (where Home has
  // Browser), Wallet may fetch prices, and Wallet's connection to other wallets may not use the internet.
  async function decide(apps) {
    need((await prices(apps.wallet)).allowed === false, "Wallet already fetched prices that nobody allowed");
    if (hasBrowser) {
      const website = await openWebsite(apps.browser);
      need(website.refused, "Browser already opened websites that nobody allowed", website);
    }
    const wanted = await request("wallet-walletconnect/internet", apps.connector, { action: "request" });
    need(wanted.status === 200 && wanted.body.status === "requested", "Wallet could not ask for its connection", { status: wanted.status });
    const kinds = (await inboxOf(apps.inbox)).map((entry) => entry.kind).filter((kind) => REQUESTS.includes(kind)).sort();
    const expected = REQUESTS.filter((kind) => hasBrowser || kind !== BROWSER_REQUEST);
    need(kinds.join() === expected.sort().join(), "Inbox does not show each request of the apps once", kinds);
    if (hasBrowser) {
      const { body: internet } = await request("browser/internet", apps.browser);
      const proof = await stepUp(page, apps.inbox, "browser.internet.grant", internet.request);
      await answer(apps.inbox, `browser-internet-allow:${internet.request.request_id}`, proof);
    }
    await answer(apps.inbox, "wallet-price-http-approve:coingecko");
    await answer(apps.inbox, `walletconnect-internet-deny:${wanted.body.request.id}`);
  }

  // 3.0 has a list of the web addresses that this Home may ask, and fills it with nothing by itself
  // (owner_web_access in gateway_wallet_prices.rs, docs/BUS_V2.md). The person's yes to prices stays, and Wallet asks
  // once more, for that address alone; Inbox says so in one notice (gateway_web_access.rs). After this second yes
  // nobody asks again.
  async function allowAddress(apps) {
    const asked = await prices(apps.wallet);
    need(asked.allowed, "Home lost the person's yes to prices for Wallet at cutover");
    need(!asked.listed, "Wallet fetched prices although the new list of web addresses is empty");
    const notices = (await inboxOf(apps.inbox)).filter((entry) => entry.kind === "web_access_notice");
    need(notices.length === 1, "Inbox does not say once that apps wait for the new list of web addresses", notices.length);
    const { body } = await request("wallet/web-access", apps.wallet);
    const hosts = (body?.needs || []).filter((row) => row.purpose === "prices").map((row) => row.host);
    need(body?.can_allow === true && hosts.join() === PRICES_HOST, "Wallet does not ask for exactly the address of its prices", hosts);
    const proof = await stepUp(page, apps.wallet, "web-access.allow", { hosts });
    const saved = await request("wallet/web-access", apps.wallet, { hosts, step_up_token: proof });
    need(saved.status === 200, "Home did not save the address that the person allowed", { status: saved.status });
    listed = true;
  }

  async function checkBrowser(name, browser, published) {
    // 3.0 reads the permission that 2.0.2 saved and renews it once, when the update can no longer go back by itself
    // (saved_permission.rs). Until then Browser says that it waits for the update. It must not wait for long, the answer
    // must stay the one that the person gave, and only the first step on 3.0 may show another number of the permission.
    const website = await until(async () => {
      const said = await openWebsite(browser);
      return (published || said.code !== UPDATE_FINISHES) && said;
    }, `Browser still waited for the update at ${name}`, 60 * patience);
    const internet = (await request("browser/internet", browser)).body;
    const answered = JSON.stringify([internet?.request_id, internet?.request?.issued_at]);
    internetAnswer ??= answered;
    internetGrant ??= internet?.request?.grant_id;
    if (!published && !renewed) [internetGrant, renewed] = [internet?.request?.grant_id, true];
    need(website.permitted && internetGrant && internet.status === "granted" && internet.request?.grant_id === internetGrant,
      `Home lost the person's yes to the internet for Browser at ${name}`, { status: internet?.status, website });
    need(internet.request_id && internet.request.issued_at > 0 && answered === internetAnswer,
      `Home shows another yes for Browser than the person gave at ${name}`);
  }

  async function checkPermissions(name, launch, initial) {
    const published = PUBLISHED.includes(name);
    const apps = { inbox: await launch("inbox"), wallet: await launch("wallet") };
    const drawn = published ? null : await launch.screen("wallet-walletconnect");
    need(published || drawn?.run, `Home did not open Wallet's connection as an app of its own at ${name}`);
    apps.connector = drawn ? drawn.token : await launch("wallet-walletconnect");
    if (hasBrowser) apps.browser = await launch("browser");
    else {
      const seen = await launch.refused("browser");
      if (published) need(seen.status === 404 && seen.error === NOT_OFFERED, `Home did not say at ${name} that it has no Browser on this machine`, seen);
      else need(seen.status === 200 && seen.opened, `Home did not open Browser at ${name}, which can use another Home's engine`, seen);
    }
    if (initial) await decide(apps);
    if (!published && !listed) await allowAddress(apps);
    if (hasBrowser) await checkBrowser(name, apps.browser, published);
    const fetched = await prices(apps.wallet);
    need(fetched.allowed && fetched.listed, `Home lost the person's yes to prices for Wallet at ${name}`, fetched);
    const connector = (await request("wallet-walletconnect/internet", apps.connector)).body;
    const refused = drawn ? await drawnConnect(name, drawn) : await connect(apps.connector);
    need(refused.off && connector?.status === "refused",
      `Home lost the person's no to Wallet's connection at ${name}`, { status: connector?.status, refused });
    // Every app has just been used, so whatever would ask again has asked.
    const again = (await inboxOf(apps.inbox)).map((entry) => entry.kind)
      .filter((kind) => [...REQUESTS, "web_access_notice"].includes(kind));
    if (!published) {
      const { status, body } = await request("wallet/web-access", apps.wallet);
      need(status === 200 && Array.isArray(body.needs), "Wallet could not read what it still has to ask", { status });
      again.push(...body.needs.filter((row) => row.purpose === "prices").map(() => "web address for prices"));
    }
    need(!again.length, `Home asks the person again at ${name}`, again);
  }

  return {
    contact: contact.name,
    async check(name, launch) {
      const initial = name === "before";
      const contact_sha256 = await checkContact(name, launch, initial);
      await checkPermissions(name, launch, initial);
      return { contact_sha256, app_yes_works: true, app_no_refuses: true, apps_ask_nothing_again: true, browser_offered: hasBrowser };
    },

    // A message to the contact, whose Home still has the published release, and that person's answer. Then the link of
    // the document that the person published before the update: the contact gets it, and says what arrived.
    async message(launch, { link, sha256 }) {
      const chat = await launch("chat-room");
      const said = randomUUID();
      const sent = await request("chat-room/direct/messages/send", chat,
        { request_id: "upgrade:" + randomUUID(), conversation_id: conversation, text: `Question ${said}` });
      need(sent.status === 200, "Chat did not take the message to the contact", { status: sent.status });
      const path = `chat-room/direct/conversations/${encodeURIComponent(conversation)}/messages`;
      const has = (direction, text, state) => async () => ((await request(path, chat)).body?.messages || [])
        .some((row) => row.direction === direction && row.text === text && row.delivery_state === state);
      await until(has("outgoing", `Question ${said}`, "receipt_settled"), "The contact's Home did not confirm the message", 150);
      await until(has("incoming", `Answer ${said}`, "received"), "The contact's answer did not arrive", 150);
      const given = await request("chat-room/direct/messages/send", chat,
        { request_id: "upgrade:" + randomUUID(), conversation_id: conversation, text: `Document ${said} ${link}` });
      need(given.status === 200, "Chat did not take the link of the published document", { status: given.status });
      await until(has("incoming", `Received ${said} ${sha256}`, "received"),
        "The contact did not get the document that was published before the update", 150 * patience);
      return { delivered: true, answered: true, document_received: true };
    },
  };
}
