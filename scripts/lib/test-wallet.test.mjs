import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { keccak256, testWallet } from "./test-wallet.mjs";

test("the hash is the one that these wallets use", () => {
  assert.equal(keccak256(Buffer.alloc(0)).toString("hex"), "c5d2460186f7233c927e7db2dcc703c0e500b653ca82273b7bfad8045d85a470");
  assert.equal(keccak256(Buffer.from("abc")).toString("hex"), "4e03657aea45a94fc7d47ba826c8d667c0d1e6e33a64a036ec44f58fa12d6c45");
  // Longer than one block.
  assert.notEqual(keccak256(Buffer.alloc(136)).toString("hex"), keccak256(Buffer.alloc(137)).toString("hex"));
});

test("a known key has its known address", () => {
  assert.equal(testWallet(1n).address, "0x7e5f4552091a69125d5dfcb7b8c2659029395bdf");
  assert.notEqual(testWallet().address, testWallet().address);
});

test("somebody else's program accepts the signature, and not one of another message", () => {
  const folder = mkdtempSync(join(tmpdir(), "test-wallet-"));
  try {
    const file = (name, data) => { writeFileSync(join(folder, name), data); return join(folder, name); };
    const wallet = testWallet(1n);
    const hex = (text) => `0x${Buffer.from(text).toString("hex")}`;
    const raw = Buffer.from(wallet.personalSign(hex("hello")).slice(2), "hex");
    assert.equal(raw.length, 65);
    assert([27, 28].includes(raw[64]));
    // The key of number 1 is the curve's own point, as OpenSSL reads it.
    const point = "0479be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798"
      + "483ada7726a3c4655da4fbfc0e1108a8fd17b448a68554199c47d08ffb10d4b8";
    const key = file("key.der", Buffer.from(`3056301006072a8648ce3d020106052b8104000a034200${point}`, "hex"));
    const whole = (part) => { const at = part[0] & 0x80 ? Buffer.concat([Buffer.alloc(1), part]) : part; return Buffer.concat([Buffer.from([2, at.length]), at]); };
    const strip = (part) => { let at = 0; while (at < 31 && !part[at]) at += 1; return part.subarray(at); };
    const both = Buffer.concat([whole(strip(raw.subarray(0, 32))), whole(strip(raw.subarray(32, 64)))]);
    const signature = file("signature", Buffer.concat([Buffer.from([0x30, both.length]), both]));
    const checks = (text) => {
      const digest = file("digest", keccak256(Buffer.from(`\x19Ethereum Signed Message:\n${text.length}${text}`)));
      try {
        execFileSync("openssl", ["pkeyutl", "-verify", "-pubin", "-keyform", "DER", "-inkey", key, "-in", digest, "-sigfile", signature], { stdio: "pipe" });
        return true;
      } catch {
        return false;
      }
    };
    assert.equal(checks("hello"), true);
    assert.equal(checks("hellO"), false);
  } finally {
    rmSync(folder, { recursive: true, force: true });
  }
});
