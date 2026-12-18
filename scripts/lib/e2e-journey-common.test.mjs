import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import {
  assertPlainUserSurface,
  assertViewportFit,
  writeRedactedE2eReceipt,
} from "./e2e-journey-common.mjs";

test("assertPlainUserSurface refuses relay/node jargon and a raw DID", () => {
  assert.throws(
    () => assertPlainUserSurface("Connect to relay node did:key:z6MkpTHR8VNsBxYAAWHut2Geadd9jApkS93k8ZwLIN"),
    /plain|jargon|did:key|relay|node/i,
  );
});

test("assertPlainUserSurface refuses a raw 40-hex account string", () => {
  assert.throws(
    () => assertPlainUserSurface("Send to 0x1234567890abcdef1234567890abcdef12345678"),
    /plain|hex|0x/i,
  );
});

test("assertPlainUserSurface accepts everyday first-run copy", () => {
  assert.doesNotThrow(() => assertPlainUserSurface("Create your personal Home. Choose a display name."));
});

test("assertViewportFit refuses horizontal overflow beyond a 2px slack", () => {
  assert.throws(
    () => assertViewportFit({ scrollWidth: 400, innerWidth: 390 }),
    /overflow|scrollWidth|innerWidth/i,
  );
});

test("assertViewportFit accepts a surface within the 2px slack", () => {
  assert.doesNotThrow(() => assertViewportFit({ scrollWidth: 392, innerWidth: 390 }));
});

test("writeRedactedE2eReceipt refuses unredacted home_token values", () => {
  const root = mkdtempSync(join(tmpdir(), "e2e-receipt-"));
  try {
    const path = join(root, "receipt.json");
    assert.throws(
      () => writeRedactedE2eReceipt(path, {
        note: "home_token=fixture-secret",
        path: "/private/operator/home",
      }),
      /home_token|unredacted|secret/i,
    );
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("writeRedactedE2eReceipt writes a scrubbed receipt under 1 MiB", () => {
  const root = mkdtempSync(join(tmpdir(), "e2e-receipt-ok-"));
  try {
    const path = join(root, "receipt.json");
    writeRedactedE2eReceipt(path, {
      stage: "sign_in",
      status: "passed",
      detail: "Bearer fixture-token-value",
    });
    const body = readFileSync(path, "utf8");
    assert.ok(!body.includes("fixture-token-value"));
    assert.match(body, /redacted/i);
    assert.ok(Buffer.byteLength(body, "utf8") < 1024 * 1024);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("writeRedactedE2eReceipt rejects an oversized receipt", () => {
  const root = mkdtempSync(join(tmpdir(), "e2e-receipt-big-"));
  try {
    const path = join(root, "receipt.json");
    assert.throws(
      () => writeRedactedE2eReceipt(path, { blob: "x".repeat(1024 * 1024) }),
      /1 MiB|oversized|too large/i,
    );
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
