// Shared helpers for everyday-person installed end-to-end journeys:
// virtual passkey attach, desktop/phone capture, plain-language surface
// checks, viewport fit, and redacted receipt writing.

import assert from "node:assert/strict";
import { mkdirSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";

export const DESKTOP_VIEWPORT = { width: 1440, height: 900 };
export const PHONE_VIEWPORT = { width: 390, height: 844 };
export const RECEIPT_MAX_BYTES = 1024 * 1024;

// Matches scripts/public-copy-entropy-check.mjs bannedPublicCopy.
const BANNED_PUBLIC_COPY = /\b(runtime mirror|permissioned runtime|projection|schema|derived facts?|runtime facts?|capsules?|providers?|capabilit(?:y|ies)|affordances?|authority boundary|provider boundary|gate preview|runtime-owned|host-loaded|structured home intents?|provider operation|launch token|hostcall)\b/i;

// Everyday first-run screens keep transport and identity jargon off the page.
const BANNED_JOURNEY_TERMS = /\b(node|relay|network|internet|carrier)\b/i;
const RAW_DID = /\bdid:key:z[1-9A-HJ-NP-Za-km-z]+/i;
const RAW_HEX_ACCOUNT = /\b0x[0-9a-f]{40}\b/i;
// Long z-base58 blobs look like raw identity material outside Copy ID.
const RAW_Z_IDENTITY = /\bz[1-9A-HJ-NP-Za-km-z]{40,}\b/;

const SECRET_NAME = "[A-Za-z0-9_.-]*(?:token|secret|passw(?:or)?d|passphrase|api[_-]?key|private[_-]?key|credential|cookie|session|signature|auth)[A-Za-z0-9_.-]*";
const SECRET_VALUE = new RegExp(
  String.raw`\b(${SECRET_NAME})(\\*["']?\s*[=:]\s*)` +
    String.raw`(?:(\\*["'])(?:.*?(?<!\\)\3|.*)|(?!(?:Bearer|Basic|Token)\s)[^\s'"\`,;}\]]+)`,
  "i",
);
const UNREDACTED_HOME_TOKEN = /home_token\s*=\s*(?!<redacted>)[^\s"'`,;}\]]+/i;

export async function attachVirtualPasskey(context, page) {
  assert(context && typeof context.newCDPSession === "function", "browser context required");
  assert(page, "page required");
  const cdp = await context.newCDPSession(page);
  await cdp.send("WebAuthn.enable");
  const { authenticatorId } = await cdp.send("WebAuthn.addVirtualAuthenticator", {
    options: {
      protocol: "ctap2",
      transport: "internal",
      hasResidentKey: true,
      hasUserVerification: true,
      isUserVerified: true,
      automaticPresenceSimulation: true,
    },
  });
  return { cdp, authenticatorId };
}

export function assertPlainUserSurface(text, { allowCopyId = false } = {}) {
  const value = String(text ?? "");
  if (BANNED_PUBLIC_COPY.test(value)) {
    throw new Error("plain user surface contains internal jargon");
  }
  if (BANNED_JOURNEY_TERMS.test(value)) {
    throw new Error("plain user surface contains transport jargon (node/relay/network)");
  }
  if (RAW_DID.test(value)) {
    throw new Error("plain user surface contains a raw did:key identity");
  }
  if (RAW_HEX_ACCOUNT.test(value)) {
    throw new Error("plain user surface contains a raw 0x hex account");
  }
  if (!allowCopyId && RAW_Z_IDENTITY.test(value)) {
    throw new Error("plain user surface shows raw identity material outside Copy ID");
  }
}

export function assertViewportFit(pageOrMetrics) {
  if (pageOrMetrics && typeof pageOrMetrics.evaluate === "function") {
    return pageOrMetrics.evaluate(() => ({
      scrollWidth: document.documentElement.scrollWidth,
      innerWidth: window.innerWidth,
    })).then((metrics) => assertViewportFit(metrics));
  }
  const scrollWidth = Number(pageOrMetrics?.scrollWidth);
  const innerWidth = Number(pageOrMetrics?.innerWidth);
  assert(Number.isFinite(scrollWidth) && Number.isFinite(innerWidth), "viewport metrics required");
  if (scrollWidth > innerWidth + 2) {
    throw new Error(
      `horizontal overflow: scrollWidth ${scrollWidth} > innerWidth ${innerWidth} + 2`,
    );
  }
}

async function assertControlsInViewport(page, requiredControls) {
  for (const selector of requiredControls) {
    const box = await page.locator(selector).boundingBox();
    assert(box, `required control missing: ${selector}`);
    const viewport = page.viewportSize();
    assert(viewport, "page viewport size required");
    const inside =
      box.x >= -1 &&
      box.y >= -1 &&
      box.x + box.width <= viewport.width + 1 &&
      box.y + box.height <= viewport.height + 1;
    assert(inside, `required control outside viewport: ${selector}`);
  }
}

export async function captureDesktopAndPhone(page, evidenceDir, prefix, options = {}) {
  assert(page && typeof page.setViewportSize === "function", "page required");
  assert(typeof evidenceDir === "string" && evidenceDir.length > 0, "evidenceDir required");
  assert(typeof prefix === "string" && prefix.length > 0, "prefix required");
  const { waitSelector, requiredControls = [] } = options;
  mkdirSync(evidenceDir, { recursive: true });
  for (const [name, viewport] of [
    ["desktop", DESKTOP_VIEWPORT],
    ["phone", PHONE_VIEWPORT],
  ]) {
    await page.setViewportSize(viewport);
    if (waitSelector) {
      await page.locator(waitSelector).waitFor({ state: "visible" });
    }
    await assertViewportFit(page);
    await assertControlsInViewport(page, requiredControls);
    await page.screenshot({
      path: join(evidenceDir, `${prefix}-${name}.png`),
      fullPage: true,
    });
  }
}

function redactText(text) {
  let value = String(text);
  value = value.replace(/\b(Bearer|Basic|Token)\s+(?![=:])[^\s'",;]+/gi, "$1 <redacted>");
  value = value.replace(SECRET_VALUE, (_, key, sep, quote) => {
    const q = quote || "";
    return `${key}${sep}${q}<redacted>${q}`;
  });
  value = value.replace(/\bdid:([a-z0-9]+):[^\s'",;]+/gi, "did:$1:<redacted>");
  value = value.replace(
    /(?<![A-Za-z0-9+/=_-])(?=[A-Za-z0-9+/=_-]*[0-9])(?=[A-Za-z0-9+/=_-]*[A-Za-z])[A-Za-z0-9+/=_-]{20,}/g,
    "<redacted>",
  );
  value = value.replace(/(?:\/(?:Users|home|private|tmp|var)\/[^\s"'`,;]+)/gi, "<path>");
  return value;
}

function redactValue(value) {
  if (typeof value === "string") return redactText(value);
  if (Array.isArray(value)) return value.map(redactValue);
  if (value && typeof value === "object") {
    const out = {};
    for (const [key, entry] of Object.entries(value)) {
      out[key] = redactValue(entry);
    }
    return out;
  }
  return value;
}

export function writeRedactedE2eReceipt(path, payload) {
  assert(typeof path === "string" && path.length > 0, "receipt path required");
  const raw = typeof payload === "string" ? payload : JSON.stringify(payload);
  if (UNREDACTED_HOME_TOKEN.test(raw)) {
    throw new Error("unredacted home_token value refused");
  }
  const redacted = typeof payload === "string" ? redactText(payload) : redactValue(payload);
  const body = typeof redacted === "string"
    ? redacted
    : `${JSON.stringify(redacted, null, 2)}\n`;
  if (UNREDACTED_HOME_TOKEN.test(body)) {
    throw new Error("unredacted home_token value refused");
  }
  const bytes = Buffer.byteLength(body, "utf8");
  if (bytes > RECEIPT_MAX_BYTES) {
    throw new Error(`receipt oversized: ${bytes} bytes exceeds 1 MiB`);
  }
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, body, { encoding: "utf8", mode: 0o600 });
  return bytes;
}
