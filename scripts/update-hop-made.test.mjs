// The questions of lib/update-hop-made.mjs against a stand-in for Home that can lose one thing.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { FILES, LARGE_FILE_BYTES, largeFile, madeBeforeUpdates, sha256, TALK } from "./lib/update-hop-made.mjs";

const source = (path) => readFileSync(new URL("../" + path, import.meta.url), "utf8");
const ROOT = "localhost://Users/one", PHOTO = Buffer.from("a photo");
const { photo, large, published } = Object.fromEntries(Object.entries(FILES).map(([name, path]) => [name, `${ROOT}/${path}`]));

/** A Home: `lose` is what is gone or changed from the first step after `before` on, or refused from the start. */
function home(lose = "") {
  const files = new Map(), at = { step: 0, signedIn: 0, signedOut: 0 }, uploads = new Map();
  const gone = (name) => lose === name && at.step > 0;
  let workspace = { revision: 0, document: {} }, publication, linked, method, question;
  const app = (name, token) => assert.equal(token, name, `asked with the token of ${token}`);
  const read = (uri) => {
    const bytes = files.get(uri);
    if (gone("photo") && uri === photo || gone("large file") && uri === large || gone("document") && uri === published) return null;
    if (gone("large file cut") && uri === large) return bytes.subarray(0, -1);
    if (gone("large file changed") && uri === large) return Buffer.concat([bytes.subarray(1), Buffer.from([0])]);
    return bytes;
  };
  const object = (uri) => ({ uri, size: read(uri)?.length, revision: gone("revision") ? "later" : "r" + files.get(uri)?.length,
    published: uri === published && Boolean(publication) && !gone("publication"),
    ...(uri === published && publication ? { publication: gone("address") ? { ...publication, cid: "bafyother" } : publication } : {}) });
  const signed = (body) => { assert.match(body.signature, /^0x[0-9a-f]{130}$/); assert(!body.message || body.message === question); };
  const answers = {
    "GET /api/apps/assistant/workspace-v2": (_, token) => {
      app("assistant", token);
      const document = structuredClone(workspace.document);
      if (gone("talk")) document.sessions = [];
      if (gone("answer") && document.sessions) document.sessions[0].messages.pop();
      // The page saves the talk again with more around it.
      if (at.step && document.sessions?.[0]) document.sessions[0].modelSelection = { liveOfferId: "" };
      return { schema: "elastos.assistant.workspace/v2", revision: workspace.revision + at.step, document };
    },
    "PUT /api/apps/assistant/workspace-v2": (body, token) => {
      app("assistant", token);
      assert.equal(body.if_revision, workspace.revision);
      workspace = { revision: workspace.revision + 1, document: body.document };
      return {};
    },
    "POST /api/provider/object/stat": (body, token) => { app("library", token); return { status: "ok", data: { object: object(body.uri) } }; },
    "POST /api/provider/object/publish": (body, token) => {
      app("library", token);
      if (lose === "no publishing") return { status: "error", code: "unavailable", message: "/home/one/secret" };
      assert.equal(body.if_revision, object(body.uri).revision);
      publication = { cid: "bafypublished", published_at: 7 };
      return { status: "ok", data: { cid: publication.cid } };
    },
    "POST /api/provider/object/upload/start": (body, token) => {
      app("library", token);
      uploads.set("u" + uploads.size, { ...body, parts: [] });
      return { status: "ok", data: { upload_id: "u" + (uploads.size - 1) } };
    },
    "POST /api/apps/home/wallet-connector/evm/link/challenge": (body, token) => {
      app("home", token);
      assert.deepEqual([body.connector_id, body.connector_token, body.chain_id], ["wallet-metamask", "wallet-metamask", 20]);
      return { challenge: { message: question = "link " + body.address } };
    },
    "POST /api/apps/home/wallet-connector/evm/link/verify": (body) => {
      signed(body);
      linked = { account_id: "w1", connector_id: "wallet-metamask", proof_type: "eip4361", linked_at: 5 };
      return { status: lose === "not linked" ? "pending" : "linked" };
    },
    "POST /api/auth/wallet-methods/begin": (body, token) => {
      app("home", token);
      assert.equal(body.action, "add");
      return { ceremony_id: "c1", message: "add", approval: { operation: "auth.wallet.method.change", request: { ceremony_id: "c1" } } };
    },
    "POST /api/auth/wallet-methods/complete": (body) => {
      signed(body);
      assert.equal(body.step_up_token, "proof:auth.wallet.method.change");
      method = { proof_binding_id: "p1", created_at: 6, sign_in_enabled: true };
      return {};
    },
    "POST /api/auth/wallet/signin/begin": (_, token) => { assert.equal(token, undefined); return { ceremony_id: "s1", message: "sign in" }; },
    "POST /api/auth/wallet/signin/complete": (body) => {
      signed(body);
      if (gone("sign-in")) return [403, { error: "wallet_signin_refused" }];
      at.signedIn += 1;
      return { principal_id: gone("another account") ? "person:other" : "person:one", home_token: "of the wallet" };
    },
    "POST /api/auth/sessions/sign-out": (_, token) => { app("of the wallet", token); at.signedOut += 1; return { status: "signed_out" }; },
    "GET /api/apps/wallet/wallet/inventory": (_, token) => {
      app("wallet", token);
      const account = gone("wallet changed") ? { ...linked, account_id: "w2" } : linked;
      return { entries: gone("wallet") ? [] : [{ address: "0xmade by Home", accounts: [] }, { address: at.address.toUpperCase().replace("0X", "0x"),
        chain_namespace: "eip155:20", accounts: [account], sign_in: gone("sign-in method") ? null : method }] };
    },
  };
  const fetch = async (address, { method: verb, headers, body }) => {
    const { pathname, searchParams, origin } = new URL(address), token = headers["x-elastos-home-token"];
    // Home's own page has Home's address, and an app's page has none.
    assert.equal(headers.origin, /^\/api\/(auth|apps\/home)\//.test(pathname) ? origin : "null", pathname);
    const [, id, part] = /^\/api\/provider\/object\/upload\/(u\d+)\/(chunk|finish)$/.exec(pathname) || [];
    if (part === "chunk") {
      const upload = uploads.get(id);
      assert.equal(Number(headers["x-elastos-upload-offset"]), Buffer.concat(upload.parts).length);
      assert(body.length <= 512 * 1024, "Library sends no larger piece");
      upload.parts.push(Buffer.from(body));
      return Response.json({ status: "ok" });
    }
    if (part === "finish") {
      const { uri, parts, size_bytes } = uploads.get(id);
      files.set(uri, Buffer.concat(parts));
      assert.equal(files.get(uri).length, size_bytes);
      return Response.json({ status: "ok" });
    }
    if (pathname === "/api/provider/object/download/raw") {
      const bytes = read(searchParams.get("uri"));
      return bytes ? new Response(bytes) : new Response("/home/one/secret is gone", { status: 404 });
    }
    if (pathname === "/api/apps/assistant/workspace-v2" && gone("unreadable talk")) return new Response("", { status: 503 });
    if (pathname === "/content/bafypublished") return gone("bytes at the address") ? new Response("", { status: 404 }) : new Response(files.get(published));
    const said = answers[`${verb} ${pathname}`]?.(body && JSON.parse(body), token);
    assert(said, `${verb} ${pathname}`);
    return Array.isArray(said) ? Response.json(said[1], { status: said[0] }) : Response.json(said);
  };
  return { at, fetch, page: { screenshot: async () => PHOTO, evaluate: async (_, { operation }) => "proof:" + operation } };
}

async function journey(lose) {
  const { at, fetch, page } = home(lose), size = 600 * 1024 + 3;
  const made = madeBeforeUpdates({ page, base: "http://home.test", fetch, size });
  at.address = made.walletAddress;
  const about = { root: ROOT, account: "person:one", homeToken: "home" }, rows = [];
  for (const name of ["before", "rollback", "cutover", "undo"]) {
    rows.push(await made.check(name, async (app) => app, about));
    at.step += 1;
  }
  return { at, rows, shared: made.shared(), size };
}

test("everything that the person made is the same after each step, and the linked wallet opens their account each time", async () => {
  const { at, rows, shared, size } = await journey();
  for (const row of rows) assert.deepEqual(row, rows[0]);
  const { linked_wallet_signs_in, ...sums } = rows[0];
  assert.equal(linked_wallet_signs_in, true);
  assert.deepEqual(Object.keys(sums), ["talk_sha256", "published_sha256", "large_file_sha256", "photo_sha256", "linked_wallet_sha256"]);
  for (const sum of Object.values(sums)) assert.match(sum, /^[0-9a-f]{64}$/);
  assert.equal(new Set(Object.values(sums)).size, 5);
  assert.equal(sums.large_file_sha256, sha256(largeFile(size)));
  assert.equal(sums.talk_sha256, sha256([TALK.title, [["user", TALK.question], ["agent", TALK.answer]]]));
  assert.deepEqual([at.signedIn, at.signedOut], [4, 4]);
  assert.match(shared.link, /^elastos:\/\/bafypublished$/);
});

for (const [lose, said] of Object.entries({
  talk: /^Error: Assistant lost the person's talk at rollback/,
  answer: /^Error: Assistant changed the person's talk at rollback$/,
  "unreadable talk": /^Error: Assistant lost the person's talk at rollback, seen \{"status":503\}$/,
  document: /^Error: Library did not open the person's published document at rollback, seen \{"status":404\}$/,
  publication: /^Error: Library lost the publication of the person's document at rollback/,
  address: /^Error: Library lost the publication of the person's document at rollback.*"same_address":false/,
  revision: /^Error: Home changed the publication of the person's document at rollback$/,
  "bytes at the address": /^Error: Home does not give the published document at its address at rollback/,
  "large file": /^Error: Library did not open the person's file over 16 MiB at rollback/,
  "large file cut": /^Error: Library changed the person's file over 16 MiB at rollback/,
  "large file changed": /^Error: Library changed the person's file over 16 MiB at rollback/,
  photo: /^Error: Library did not open the person's photo at rollback/,
  wallet: /^Error: Wallet lost the person's linked wallet at rollback/,
  "wallet changed": /^Error: Wallet changed the person's linked wallet at rollback$/,
  "sign-in method": /^Error: Wallet lost the person's linked wallet at rollback.*"signs_in":false/,
  "sign-in": /^Error: The linked wallet does not open the person's account at rollback/,
  "another account": /^Error: The linked wallet does not open the person's account at rollback.*"same_account":false/,
  "not linked": /^Error: Home did not link the other wallet/,
  "no publishing": /^Error: Library did not publish the document, seen \{"status":200,"code":"unavailable"\}$/,
})) {
  test(`a Home with this fault is named: ${lose}`, async () => {
    await assert.rejects(journey(lose), (error) => said.test(String(error)) && !String(error).includes("secret"));
  });
}

test("the large file is over the size up to which Home encrypts an old file in place, and goes in Library's own pieces", () => {
  const [, count, kib] = /MAX_MIGRATION_OBJECT_BYTES: u64 = (\d+) \* (\d+) \* 1024;/.exec(source("elastos/crates/elastos-server/src/auth.rs"));
  assert(LARGE_FILE_BYTES > count * kib * 1024);
  assert.match(source("scripts/fixtures/former-pages/library/browser/src/api.js"), /CHUNKED_UPLOAD_BYTES = 512 \* 1024;/);
  assert.equal(largeFile().length, LARGE_FILE_BYTES);
});
