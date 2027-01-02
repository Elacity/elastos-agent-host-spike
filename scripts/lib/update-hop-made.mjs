// What the person of the update journey (update-hop-compare.py) made on the published release, and what must be the same
// after every step: a talk with Assistant, a document that they published, a file over 16 MiB, a photo, and a wallet of
// another program that they linked. Everything is made and asked through the routes that Home's own pages use, with the
// token of the app that asks there. home-passkey-virtual-auth-smoke.mjs drives it.
import { createCipheriv, createHash, randomUUID } from "node:crypto";
import { testWallet } from "./test-wallet.mjs";
import { stepUp } from "./update-hop-kept.mjs";

const MIB = 1024 * 1024;
// Over the 16 MiB up to which Home encrypts an old file in place (MAX_MIGRATION_OBJECT_BYTES in auth.rs), and not a
// whole number of the pieces in which Library sends a file (CHUNKED_UPLOAD_BYTES in its api.js).
export const LARGE_FILE_BYTES = 17 * MIB + 4321;
const PIECE = 512 * 1024;
const WORKSPACE = "elastos.assistant.workspace/v2";
const CONNECTOR = "wallet-metamask";
const CONNECTOR_REQUEST = "elastos.home.wallet-connector.effect.request/v1";
const CHAIN = 20;
export const FILES = { published: "Documents/Published before the update.md", large: "Downloads/Large file.bin",
  photo: "Pictures/Photo before the update.jpg" };
export const TALK = { title: "Plan a garden", question: "Which plants need little water?",
  answer: "Lavender, thyme and sage need little water, also in Köln. 你好!" };
export const PUBLISHED = "# Published before the update\n\nWith ümläuts and 你好.\n";

export const sha256 = (value) => createHash("sha256")
  .update(Buffer.isBuffer(value) ? value : JSON.stringify(value)).digest("hex");

// The same bytes in every run. No piece of them is like another one, so a lost or a doubled piece changes the file.
export function largeFile(size = LARGE_FILE_BYTES) {
  return createCipheriv("aes-256-ctr", Buffer.alloc(32, 7), Buffer.alloc(16)).update(Buffer.alloc(size));
}

/**
 * `launch(app)` answers the token of a freshly opened app. `root` is the person's own folder in Home's names, `account`
 * the id of their account, and `homeToken` the token of Home's own page. `size` is smaller in a test without a Home.
 */
export function madeBeforeUpdates({ page, base = "http://localhost:8090", fetch = globalThis.fetch, size = LARGE_FILE_BYTES }) {
  const large = largeFile(size), wallet = testWallet(), first = {};
  let photo, talk, published;
  const need = (condition, message, seen) => {
    if (!condition) throw new Error(seen === undefined ? message : `${message}, seen ${JSON.stringify(seen)}`);
  };
  // The first answer is the measure of every later one.
  const same = (what, value, message) => {
    const found = sha256(value);
    first[what] ??= found;
    need(first[what] === found, message);
    return found;
  };
  // `home` asks as Home's own page does, otherwise as the page of an app.
  const send = async (path, token, { json, body, method = json || body ? "POST" : "GET", headers = {}, home = false } = {}) => {
    const answer = await fetch(base + path, { method,
      redirect: "error", signal: AbortSignal.timeout(60_000),
      headers: { ...(home ? { origin: base } : { origin: "null", "sec-fetch-site": "cross-site" }),
        ...(token ? { "x-elastos-home-token": token } : {}), ...(json ? { "content-type": "application/json" } : {}), ...headers },
      ...(json ? { body: JSON.stringify(json) } : body ? { body } : {}) });
    const bytes = Buffer.from(await answer.arrayBuffer());
    let said = null;
    try { said = JSON.parse(bytes.toString("utf8")); } catch { /* a file, or a sentence */ }
    return { status: answer.status, bytes, body: said };
  };
  // Of a refusal only Home's own codes are told: its sentences can name the person's folders.
  const told = ({ status, body }) => ({ status, code: body?.code || body?.data?.code });

  // Assistant's saved work, as its page reads and writes it (workspace in harness-host.js, the talk in agent-sessions.js).
  // Its page may save the same talk again in other words around it, so only the talk itself is compared.
  async function checkTalk(name, assistant, make) {
    const place = "/api/apps/assistant/workspace-v2";
    if (make) {
      const { status, body } = await send(place, assistant);
      need(status === 200 && body?.schema === WORKSPACE, "Assistant did not open its saved work", told({ status, body }));
      talk = `s-${Date.now()}`;
      const session = { id: talk, title: TALK.title, group: "Today",
        messages: [{ role: "user", text: TALK.question }, { role: "agent", text: TALK.answer }] };
      const saved = await send(place, assistant, { method: "PUT", json: { schema: WORKSPACE, if_revision: body.revision,
        document: { v: 1, activeSessionId: talk, sessionMode: "chat", projects: [], usageTurns: [], sessions: [session] },
        ...(body.migration_revision ? { migration_revision: body.migration_revision } : {}) } });
      need(saved.status === 200, "Assistant did not save the talk", told(saved));
    }
    const { status, body } = await send(place, assistant);
    const kept = (body?.document?.sessions || []).filter((row) => row.id === talk);
    need(status === 200 && body?.schema === WORKSPACE && kept.length === 1,
      `Assistant lost the person's talk at ${name}`, { ...told({ status, body }), talks: body?.document?.sessions?.length });
    return same("talk", [kept[0].title, (kept[0].messages || []).map((row) => [row.role, row.text])],
      `Assistant changed the person's talk at ${name}`);
  }

  // Library's own requests (api.js). It sends a file over half a MiB in pieces.
  const provider = async (op, token, payload) => {
    const { status, body } = await send("/api/provider/object/" + op, token, { json: payload });
    return { status, body, data: status === 200 && body?.status !== "error" ? body?.data || body : null };
  };
  const stat = async (library, uri) => {
    const found = await provider("stat", library, { uri });
    return found.data?.object || found.data;
  };
  async function upload(library, uri, bytes, mime) {
    const started = await send("/api/provider/object/upload/start", library,
      { json: { uri, mime, size_bytes: bytes.length, transport: "http-chunk-session" } });
    const id = started.body?.upload_id || started.body?.data?.upload_id;
    need(started.status === 200 && id, "Library did not begin to take a file", told(started));
    const place = `/api/provider/object/upload/${encodeURIComponent(id)}`;
    for (let at = 0; at < bytes.length; at += PIECE) {
      const taken = await send(`${place}/chunk`, library, { method: "PUT", body: bytes.subarray(at, at + PIECE),
        headers: { "content-type": mime, "x-elastos-upload-offset": String(at) } });
      need(taken.status === 200, "Library did not take a piece of a file", told(taken));
    }
    const ended = await send(`${place}/finish`, library, { method: "POST" });
    need(ended.status === 200 && ended.body?.status !== "error", "Library did not save a file", told(ended));
  }
  async function checkFile(name, what, library, uri, bytes) {
    const { status, bytes: read } = await send("/api/provider/object/download/raw?uri=" + encodeURIComponent(uri), library);
    need(status === 200, `Library did not open the person's ${what} at ${name}`, { status });
    need(read.equals(bytes), `Library changed the person's ${what} at ${name}`, { bytes: read.length, of: bytes.length });
    const row = await stat(library, uri);
    need(row?.size === bytes.length, `Library shows another size of the person's ${what} at ${name}`, { size: row?.size });
    return sha256(read);
  }

  // A published file has an address made from its bytes. The address must stay, and Home must still give the bytes there.
  async function checkPublished(name, library, uri, make) {
    const bytes = Buffer.from(PUBLISHED);
    if (make) {
      await upload(library, uri, bytes, "text/markdown");
      const { revision } = await stat(library, uri) || {};
      const done = await provider("publish", library, { uri, if_revision: revision });
      need(done.data?.cid, "Library did not publish the document", told(done));
      published = done.data.cid;
    }
    await checkFile(name, "published document", library, uri, bytes);
    const row = await stat(library, uri);
    need(row?.published === true && row.publication?.cid === published, `Library lost the publication of the person's document at ${name}`,
      { published: row?.published, same_address: row?.publication?.cid === published });
    const given = await send("/content/" + encodeURIComponent(published), library);
    need(given.status === 200 && given.bytes.equals(bytes), `Home does not give the published document at its address at ${name}`,
      { status: given.status, bytes: given.bytes.length });
    return same("published", [published, row.publication.published_at, row.revision],
      `Home changed the publication of the person's document at ${name}`);
  }

  // The wallet is another program's: it signs what Home asks, as MetaMask does (home-wallet-connector-host.js and
  // wallet-signin-flow.mjs). Linked, it is one of the person's wallets; allowed, it opens their account.
  const proof = (message) => wallet.personalSign(`0x${Buffer.from(message).toString("hex")}`);
  const signer = () => ({ connector: CONNECTOR, address: wallet.address, chain_id: CHAIN, network: "" });
  async function linkWallet(homeToken, launch) {
    const connector = { schema: CONNECTOR_REQUEST, connector_id: CONNECTOR, connector_token: await launch(CONNECTOR) };
    const place = "/api/apps/home/wallet-connector/evm/link/";
    const asked = await send(place + "challenge", homeToken, { home: true, json: { ...connector, address: wallet.address, chain_id: CHAIN } });
    const question = asked.body?.challenge?.message;
    need(asked.status === 200 && question, "Home did not ask the other wallet for its proof", told(asked));
    const linked = await send(place + "verify", homeToken, { home: true,
      json: { ...connector, message: question, signature: proof(question) } });
    need(linked.status === 200 && linked.body?.status === "linked", "Home did not link the other wallet", told(linked));
    const browser_secret = (randomUUID() + randomUUID()).replaceAll("-", "");
    const begun = await send("/api/auth/wallet-methods/begin", homeToken, { home: true, json: { action: "add", ...signer(), browser_secret } });
    const { ceremony_id, message, approval } = begun.body || {};
    need(begun.status === 200 && approval, "Home did not let the owner sign in with the other wallet", told(begun));
    const step_up_token = await stepUp(page, homeToken, approval.operation, approval.request);
    const added = await send("/api/auth/wallet-methods/complete", homeToken, { home: true,
      json: { ceremony_id, browser_secret, signature: proof(message), signature_type: "personal_sign", public_key: "", step_up_token } });
    need(added.status === 200, "Home did not save that the other wallet opens the account", told(added));
  }
  async function signIn(name, account) {
    const browser_secret = (randomUUID() + randomUUID()).replaceAll("-", "");
    const begun = await send("/api/auth/wallet/signin/begin", "", { home: true, json: { ...signer(), browser_secret } });
    need(begun.status === 200 && begun.body?.message, `Home did not ask the linked wallet to sign in at ${name}`, told(begun));
    const done = await send("/api/auth/wallet/signin/complete", "", { home: true, json: { ceremony_id: begun.body.ceremony_id,
      browser_secret, signature: proof(begun.body.message), signature_type: "personal_sign", public_key: "" } });
    need(done.status === 200 && done.body?.principal_id === account && done.body.home_token,
      `The linked wallet does not open the person's account at ${name}`, { ...told(done), same_account: done.body?.principal_id === account });
    // That was a browser of its own. It signs out, so that the person's own page is the only one again.
    const ended = await send("/api/auth/sessions/sign-out", done.body.home_token, { home: true, method: "POST" });
    need(ended.status < 300, `Home did not sign the linked wallet out at ${name}`, told(ended));
  }
  async function checkWallet(name, app, account) {
    const { status, body } = await send("/api/apps/wallet/wallet/inventory", app);
    const rows = (body?.entries || body?.inventory || []).filter((row) => row.address?.toLowerCase() === wallet.address);
    const [row] = rows, linked = (row?.accounts || []).filter((one) => one.connector_id === CONNECTOR);
    need(status === 200 && rows.length === 1 && linked.length === 1 && row.sign_in?.sign_in_enabled === true,
      `Wallet lost the person's linked wallet at ${name}`, { status, shown: rows.length, linked: linked.length, signs_in: Boolean(row?.sign_in) });
    const found = same("wallet", [row.chain_namespace, linked[0].account_id, linked[0].proof_type, linked[0].linked_at,
      row.sign_in.proof_binding_id, row.sign_in.created_at], `Wallet changed the person's linked wallet at ${name}`);
    await signIn(name, account);
    return found;
  }

  return {
    /** The address of the published document, for a contact who gets it. */
    shared: () => ({ link: `elastos://${published}`, sha256: sha256(Buffer.from(PUBLISHED)) }),
    walletAddress: wallet.address,
    get largeHash() { return sha256(large); },
    get photoHash() { return sha256(photo); },
    async check(name, launch, { root, account, homeToken }) {
      const make = name === "before", at = (file) => `${root}/${file}`;
      const library = await launch("library");
      if (make) {
        photo = await page.screenshot({ type: "jpeg", quality: 90 });
        await upload(library, at(FILES.photo), photo, "image/jpeg");
        await upload(library, at(FILES.large), large, "application/octet-stream");
        await linkWallet(homeToken, launch);
      }
      return {
        talk_sha256: await checkTalk(name, await launch("assistant"), make),
        published_sha256: await checkPublished(name, library, at(FILES.published), make),
        large_file_sha256: await checkFile(name, "file over 16 MiB", library, at(FILES.large), large),
        photo_sha256: await checkFile(name, "photo", library, at(FILES.photo), photo),
        linked_wallet_sha256: await checkWallet(name, await launch("wallet"), account),
        linked_wallet_signs_in: true,
      };
    },
  };
}
