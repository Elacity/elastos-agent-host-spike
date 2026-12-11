// Run the built fixture in a fresh, import-free Wasm instance for each case.
import assert from "node:assert/strict";
import { createHash, createPrivateKey, createPublicKey, sign } from "node:crypto";
import { readFile } from "node:fs/promises";
import test from "node:test";

const schema = "elastos.module.v1";
const root = Buffer.from("0061736d01000000", "hex");
const clean = Buffer.from("helper-v1");
const changed = Buffer.from("helper-v2");

function signingKey(seed) {
  const prefix = Buffer.from("302e020100300506032b657004220420", "hex");
  return createPrivateKey({
    key: Buffer.concat([prefix, Buffer.alloc(32, seed)]),
    format: "der",
    type: "pkcs8",
  });
}

function creatorDid(key) {
  const publicKey = createPublicKey(key).export({ format: "der", type: "spki" });
  const encoded = Buffer.concat([Buffer.from([0xed, 1]), publicKey.subarray(-32)]);
  const alphabet = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
  let number = BigInt("0x" + encoded.toString("hex"));
  let base58 = "";
  while (number > 0n) {
    base58 = alphabet[Number(number % 58n)] + base58;
    number /= 58n;
  }
  return "did:key:z" + base58;
}

const sha256 = (bytes) => createHash("sha256").update(bytes).digest();
const key = signingKey(7); // Disposable fixture key.
const trusted = creatorDid(key);
const payload = {
  creator_did: trusted,
  dependencies: [
    { name: "side", sha256: sha256(Buffer.from("side-v1")).toString("hex") },
    { name: "helper", sha256: sha256(clean).toString("hex") },
  ],
  module_sha256: sha256(root).toString("hex"),
  name: "demo",
  schema,
};
const digest = sha256(Buffer.from(schema + "\0" + JSON.stringify(payload)));
const record = Buffer.from(JSON.stringify({
  ...payload,
  signature: sign(null, digest, key).toString("hex"),
}));

function uleb(value) {
  const bytes = [];
  while (value >= 128) {
    bytes.push((value & 127) | 128);
    value >>>= 7;
  }
  return Buffer.from([...bytes, value]);
}

const body = Buffer.concat([uleb(schema.length), Buffer.from(schema), record]);
const signed = Buffer.concat([root, Buffer.from([0]), uleb(body.length), body]);
const wrongRoot = Buffer.from(signed);
wrongRoot[7] ^= 1;
const wrongPin = Buffer.from(signed);
const pinAt = signed.indexOf(Buffer.from('"name":"helper"'));
assert.ok(pinAt >= 0);
wrongPin[pinAt + '"name":"'.length] = "x".charCodeAt(0);

const wasm = await WebAssembly.compile(await readFile(
  process.env.MODULE_RECORD_GUEST_WASM ??
    "target/wasm32-unknown-unknown/release/elastos_module_record_guest.wasm",
));

async function run({ image = signed, trust = trusted, helper = clean, mode = 0 }) {
  const guest = await WebAssembly.instantiate(wasm);
  const { memory, elastos_module_record_guest_load_fixture: load } = guest.exports;
  // Give the fixture inputs a separate page outside the guest allocator.
  const start = memory.grow(1) * 65536;
  const view = new Uint8Array(memory.buffer);
  const did = Buffer.from(trust);
  const didAt = start + image.length;
  const helperAt = didAt + did.length;
  const outAt = helperAt + helper.length;
  view.set(image, start);
  view.set(did, didAt);
  view.set(helper, helperAt);
  const length = load(start, image.length, didAt, did.length, helperAt,
    helper.length, mode, outAt, 256);
  return new TextDecoder().decode(new Uint8Array(memory.buffer, outAt, length));
}

test("the guest uses the verified helper and returns its byte-derived marker", async () => {
  assert.equal(await run({}), "ran helper: 852");
});
test("the guest resolves its dependencies by name in either order", async () => {
  assert.equal(await run({ mode: 4 }), "ran helper: 852");
});
test("changing only the supplied helper refuses it by name without using it", async () => {
  assert.equal(await run({ helper: changed }), "refused: dependency hash mismatch: helper");
});
test("a missing dependency is refused by signed name", async () => {
  assert.equal(await run({ mode: 1 }), "refused: missing dependency: helper");
});
test("an extra dependency is refused by supplied name", async () => {
  assert.equal(await run({ mode: 2 }), "refused: extra dependency: spare");
});
test("a duplicate dependency is refused by name", async () => {
  assert.equal(await run({ mode: 3 }), "refused: duplicate supplied dependency: helper");
});
test("a wrong root, untrusted creator, or unsigned pin change discloses no names", async () => {
  assert.equal(await run({ image: wrongRoot, mode: 1 }), "refused: module hash mismatch");
  assert.equal(await run({ trust: creatorDid(signingKey(8)), mode: 1 }), "refused: untrusted creator");
  assert.equal(await run({ image: wrongPin, mode: 1 }), "refused: bad signature");
});
