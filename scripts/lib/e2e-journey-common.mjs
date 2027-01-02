// Shared helpers for everyday-person installed end-to-end journeys:
// virtual passkey attach, desktop/phone capture, plain-language surface
// checks, viewport fit, and redacted receipt writing.

import assert from "node:assert/strict";
import { randomBytes } from "node:crypto";
import { chmodSync, mkdirSync, realpathSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { basename, dirname, join } from "node:path";
import { BANNED_PUBLIC_COPY } from "./banned-public-copy.mjs";

export const DESKTOP_VIEWPORT = { width: 1440, height: 900 };
export const PHONE_VIEWPORT = { width: 390, height: 844 };
export const RECEIPT_MAX_BYTES = 1024 * 1024;

// Pages that everybody reads name no part of the transport, in no form of the
// word. "did" is a word of everyday English; only the capitals are a term.
const BANNED_JOURNEY_TERMS = /\b(nodes?|relays?|networks?|internet|carriers?)\b/i;
const BANNED_IDENTITY_TERM = /\bDIDs?\b/;
const RAW_DID = /\bdid:key:z[1-9A-HJ-NP-Za-km-z]+/i;
const RAW_HEX_ACCOUNT = /\b0x[0-9a-f]{40}\b/i;
// Long z-base58 blobs look like raw identity material outside Copy ID.
const RAW_Z_IDENTITY = /\bz[1-9A-HJ-NP-Za-km-z]{40,}\b/;

// Same path, URL-userinfo, and secret-value shape as
// scripts/ci-installed-journeys.py. A secret name is a whole word, so
// authority, author, and tokenizer stay readable. Plurals and authorization
// are their own words, so cookies, credentials, passwords, and authorization
// scrub. CamelCase is its own word boundary, so homeToken, accessToken,
// APIKey, and APIKeys scrub, while homeAuthority stays readable. token,
// password, session, and home_token still scrub.
const SECRET_WORDS = new Set([
  "token", "tokens", "secret", "secrets", "password", "passwords", "passwd",
  "passphrase", "passphrases", "apikey", "apikeys", "privatekey", "privatekeys",
  "credential", "credentials", "cookie", "cookies", "session", "sessions",
  "signature", "signatures", "auth", "authorization",
]);
// homeToken splits before Token. HTTPToken splits before Token. A lower
// letter before an upper letter, or an upper run before an upper+lower
// pair, is the boundary. home and authority are not secret words.
const CAMEL_BOUNDARY = "(?<=[a-z0-9])(?=[A-Z])|(?<=[A-Z])(?=[A-Z][a-z])";
const PATH_TAIL = "(?:[^\\r\\n'\"`,;()\\[\\]{}<>|\\s:]"
  + "|:(?!\\s|$)"
  + "|[ \\t]+(?=[^\\r\\n'\"`,;()\\[\\]{}<>|\\s:]|:(?!\\s|$)))*";
const PATH_START = "\\bfile:/+"
  + "|(?<!\\S)~[A-Za-z0-9._-]*/"
  + "|(?<![\\w\\\\])\\\\\\\\(?=[^\\s\\\\])"
  + "|(?<![\\w.:/\\\\-])//(?=[^/\\s])"
  + "|\\b[A-Za-z]:[\\\\/]"
  + "|(?<![\\w.~<>/\\\\-])/(?![/\\s])";
const URL_USERINFO = "\\b([A-Za-z][A-Za-z0-9+.-]*://)[^\\s/?#'\\\"`<>]*@";
const ROOT_LOOKAHEAD = "(?![^/\\\\\\r\\n'\"`,;()\\[\\]{}<>|\\s:])";
const KEPT_PATH_SUFFIXES = new Set([
  "bin", "car", "current", "data", "events", "gguf", "json", "lock", "log", "max",
  "mjs", "peak", "pid", "py", "service", "sh", "sock", "stat", "status", "toml", "txt",
]);
const LONG_TOKEN = /(?<![A-Za-z0-9+/=_-])(?=[A-Za-z0-9+/=_-]*[0-9])(?=[A-Za-z0-9+/=_-]*[A-Za-z])[A-Za-z0-9+/=_-]{20,}/g;
// A receipt field is lowercase snake_case of at most 64 characters. Each
// underscore-separated word is 1 to 15 characters, so the name cannot hold a
// long token. A secret-named field is not this kind of name.
const SAFE_RECEIPT_FIELD = /^[a-z][a-z0-9_]{0,63}$/;
const SAFE_RECEIPT_PART_LIMIT = 16;
const DIGEST_KEY = /(?:^|_)(?:sha256|sha|digest)$/i;
const CID_KEY = /(?:^|_)cids?$/i;
const SCREENSHOT_KEY = /(?:^|_)screenshots?$/i;
const GIT_OR_SHA256 = /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/i;
const CID_VALUE = /^(?:Qm[1-9A-HJ-NP-Za-km-z]{44}|b[a-z2-7]{50,128})$/;
const SCREENSHOT_NAME = /^[A-Za-z0-9][A-Za-z0-9._-]{0,120}\.png$/;

function nameParts(name) {
  return String(name)
    .replace(new RegExp(CAMEL_BOUNDARY, "g"), " ")
    .toLowerCase()
    .split(/[^a-z0-9]+/)
    .filter((part) => part.length > 0);
}

function isSecretName(name) {
  if (typeof name !== "string" || name.length === 0) return false;
  const parts = nameParts(name);
  for (let index = 0; index < parts.length; index += 1) {
    if (SECRET_WORDS.has(parts[index])) return true;
    const next = parts[index + 1];
    const stem = parts[index] === "api" || parts[index] === "private";
    if (stem && (next === "key" || next === "keys")) return true;
  }
  return false;
}

function isSecretFieldName(name) {
  // A receipt field is an identifier. An assignment used as a key, such as
  // password=..., still scrubs in the key text; its value is not a secret.
  return typeof name === "string" && /^[A-Za-z0-9_.-]+$/.test(name) && isSecretName(name);
}

function caseFoldWord(word) {
  return Array.from(word, (ch) => {
    const lower = ch.toLowerCase();
    const upper = ch.toUpperCase();
    return lower === upper ? ch : `[${upper}${lower}]`;
  }).join("");
}

function secretKeyPattern() {
  // Longer words come first. password is a prefix of passwords, and auth is
  // a prefix of authorization. The first alternative that fits is the one kept.
  const words = [
    "authorization", "passphrases", "credentials", "privatekeys", "signatures",
    "passphrase", "credential", "privatekey", "passwords", "signature",
    "sessions", "password", "apikeys", "secrets", "cookies", "session",
    "tokens", "apikey", "secret", "passwd", "cookie", "token", "auth",
  ].map(caseFoldWord);
  const boundary = `(?:[-_.]+|${CAMEL_BOUNDARY})`;
  const keyWord = `(?:${caseFoldWord("keys")}|${caseFoldWord("key")})`;
  const compounds = ["api", "private"].map((stem) => (
    `${caseFoldWord(stem)}${boundary}${keyWord}`
  ));
  const core = `(?:${words.join("|")}|${compounds.join("|")})`;
  // The camel boundary's "|" sits in its own group, so both boundaries
  // consume the following word (sessionId). One camelCase tail. A star over
  // a zero-width camel boundary retries every split of BaBaBa... when no
  // separator follows, and the receipt writer stalls. Further tails are
  // delimiter-separated only.
  return `${core}(?:(?:${CAMEL_BOUNDARY})[A-Za-z0-9]+)?(?:[-_.]+[A-Za-z0-9]+)*`;
}

function secretValuePattern() {
  // The key is a secret word only. A URL scheme or a quoted label is not a
  // match, so the search continues and still finds token= or password= inside
  // it. The value half is the same shape as SECRET_VALUE in
  // scripts/ci-installed-journeys.py. The match may start at the secret word
  // (Token inside homeToken); the prefix stays in the text.
  // Group 1 is the key, group 2 the separator, group 3 the value quote.
  const scheme = ["Bearer", "Basic", "Token"].map(caseFoldWord).join("|");
  const anchor = `(?:(?<![A-Za-z0-9])|${CAMEL_BOUNDARY})`;
  const head = `${anchor}(${secretKeyPattern()})`;
  const sep = String.raw`(\\*["']?\s*[=:]\s*)`;
  const quoted = String.raw`(?:(\\*["'])(?:.*?(?<!\\)\3|.*)|(?!(?:`;
  const bare = String.raw`)\s)[^\s'"\`,;}\]]+)`;
  return new RegExp(`${head}${sep}${quoted}${scheme}${bare}`, "g");
}

export function escapeRegExp(value) {
  return value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

function redactedPath(path) {
  const trimmed = String(path).replace(/[/\\]+$/g, "");
  const name = trimmed.split(/[/\\]/).at(-1) ?? "";
  const found = /^([A-Za-z0-9][A-Za-z0-9_-]{0,63})\.([A-Za-z0-9]{1,8})$/.exec(name);
  if (found && KEPT_PATH_SUFFIXES.has(found[2].toLowerCase())) return `<path>/${name}`;
  return "<path>";
}

let cachedRoots;

function knownRoots() {
  if (cachedRoots) return cachedRoots;
  const roots = new Set();
  const add = (root) => {
    if (typeof root !== "string") return;
    const trimmed = root.replace(/[/\\]+$/g, "");
    if (trimmed.length <= 1) return;
    roots.add(trimmed);
    try {
      const real = realpathSync(trimmed).replace(/[/\\]+$/g, "");
      if (real.length > 1) roots.add(real);
    } catch {
      // The home folder can be missing in a fixture. General path rules still apply.
    }
  };
  add(process.env.HOME);
  try {
    add(homedir());
  } catch {
    // An account with no home directory still redacts absolute paths below.
  }
  cachedRoots = [...roots].sort((left, right) => right.length - left.length);
  return cachedRoots;
}

function redactText(text, options = {}) {
  let value = String(text);
  value = value.replace(new RegExp(URL_USERINFO, "g"), "$1<redacted>@");
  for (const root of knownRoots()) {
    const pattern = new RegExp(`${escapeRegExp(root)}${ROOT_LOOKAHEAD}${PATH_TAIL}`, "g");
    value = value.replace(pattern, (found) => redactedPath(found));
  }
  const paths = new RegExp(`(?:${PATH_START})${PATH_TAIL}`, "g");
  value = value.replace(paths, (found) => redactedPath(found));
  value = value.replace(/\b(Bearer|Basic|Token)\s+(?![=:])[^\s'",;]+/gi, "$1 <redacted>");
  value = value.replace(secretValuePattern(), (_match, key, sep, quote) => {
    const q = quote || "";
    return `${key}${sep}${q}<redacted>${q}`;
  });
  value = value.replace(/\bdid:([a-z0-9]+):[^\s'",;]+/gi, "did:$1:<redacted>");
  if (options.keepLongToken !== true) {
    LONG_TOKEN.lastIndex = 0;
    value = value.replace(LONG_TOKEN, "<redacted>");
  }
  return value;
}

function safeReceiptField(key) {
  if (!SAFE_RECEIPT_FIELD.test(key)) return false;
  if (isSecretFieldName(key)) return false;
  return key.split("_").every((part) => part.length > 0 && part.length < SAFE_RECEIPT_PART_LIMIT);
}

function unusedObjectKey(out, key) {
  if (!Object.hasOwn(out, key)) return key;
  let index = 2;
  let candidate = `${key}_${index}`;
  while (Object.hasOwn(out, candidate)) {
    index += 1;
    candidate = `${key}_${index}`;
  }
  return candidate;
}

function redactObjectKey(key) {
  // URL userinfo, paths, auth headers, secret assignments, and DIDs still
  // scrub. Only the long-token rule yields for a safe field name.
  return redactText(key, { keepLongToken: safeReceiptField(key) });
}

function preservedField(key, value) {
  if (typeof key !== "string" || typeof value !== "string") return null;
  if (DIGEST_KEY.test(key) && GIT_OR_SHA256.test(value)) return value;
  if (CID_KEY.test(key) && CID_VALUE.test(value)) return value;
  if (SCREENSHOT_KEY.test(key) && SCREENSHOT_NAME.test(value)) return value;
  return null;
}

function redactValue(value, key) {
  if (typeof key === "string" && isSecretFieldName(key)) {
    // Numbers and flags under a secret-looking name are evidence, not secrets.
    // A string, object, or list under that name still scrubs.
    if (typeof value === "string") return "<redacted>";
    if (value !== null && typeof value === "object") return "<redacted>";
    return value;
  }
  if (typeof value === "string") {
    const kept = preservedField(key, value);
    return kept === null ? redactText(value) : kept;
  }
  if (Array.isArray(value)) {
    if (typeof key === "string" && SCREENSHOT_KEY.test(key)) {
      return value.map((entry) => (
        typeof entry === "string" && SCREENSHOT_NAME.test(entry) ? entry : redactValue(entry)
      ));
    }
    if (typeof key === "string" && CID_KEY.test(key)) {
      return value.map((entry) => (
        typeof entry === "string" && CID_VALUE.test(entry) ? entry : redactValue(entry)
      ));
    }
    return value.map((entry) => redactValue(entry));
  }
  if (value && typeof value === "object") {
    const out = {};
    for (const [child, entry] of Object.entries(value)) {
      out[unusedObjectKey(out, redactObjectKey(child))] = redactValue(entry, child);
    }
    return out;
  }
  return value;
}

function skipSpace(text, index) {
  let cursor = index;
  while (text[cursor] === " " || text[cursor] === "\t" || text[cursor] === "\n" || text[cursor] === "\r") {
    cursor += 1;
  }
  return cursor;
}

function skipQuote(text, index) {
  let cursor = index;
  while (text[cursor] === "\\") cursor += 1;
  if (cursor >= index && (text[cursor] === '"' || text[cursor] === "'")) return cursor + 1;
  return index;
}

// home_token is refused until its value is already the redaction marker.
// The marker may follow "=", ":", or a quoted JSON value.
function hasUnredactedHomeToken(text) {
  const finder = /home_token/gi;
  let match = finder.exec(text);
  while (match) {
    let index = skipQuote(text, match.index + match[0].length);
    index = skipSpace(text, index);
    const separator = text[index];
    if (separator === "=" || separator === ":") {
      index = skipSpace(text, index + 1);
      index = skipQuote(text, index);
      index = skipSpace(text, index);
      if (!text.startsWith("<redacted>", index)) return true;
    }
    match = finder.exec(text);
  }
  return false;
}

function writeReceiptFile(path, body) {
  mkdirSync(dirname(path), { recursive: true });
  const temporary = join(
    dirname(path),
    `.${basename(path)}.${process.pid}.${randomBytes(4).toString("hex")}.tmp`,
  );
  let published = false;
  try {
    writeFileSync(temporary, body, { encoding: "utf8", flag: "wx", mode: 0o600 });
    chmodSync(temporary, 0o600);
    renameSync(temporary, path);
    published = true;
  } finally {
    if (!published) rmSync(temporary, { force: true });
  }
}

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

export function assertPlainUserSurface(text, { allowCopyId = false, walletAddress } = {}) {
  if (typeof text !== "string" || text.trim() === "") {
    throw new Error("plain user surface text required");
  }
  const value = text;
  if (BANNED_PUBLIC_COPY.test(value)) {
    throw new Error("plain user surface contains internal jargon");
  }
  if (BANNED_JOURNEY_TERMS.test(value)) {
    throw new Error("plain user surface contains transport jargon (node/relay/network/internet/carrier)");
  }
  if (BANNED_IDENTITY_TERM.test(value)) {
    throw new Error("plain user surface calls an ID a DID");
  }
  if (!allowCopyId && RAW_DID.test(value)) {
    throw new Error("plain user surface contains a raw did:key identity");
  }
  // Wallet shows the selected address in full once, on its Balance card.
  const rest = value.replace(RAW_HEX_ACCOUNT, account => account.toLowerCase() === walletAddress ? "" : account);
  if (RAW_HEX_ACCOUNT.test(rest)) {
    throw new Error("plain user surface contains a raw 0x hex account");
  }
  if (!allowCopyId && RAW_Z_IDENTITY.test(value)) {
    throw new Error("plain user surface shows raw identity material outside Copy ID");
  }
}

function finiteMetric(value) {
  return typeof value === "number" && Number.isFinite(value);
}

export function assertViewportFit(pageOrMetrics) {
  if (pageOrMetrics && typeof pageOrMetrics.evaluate === "function") {
    return Promise.resolve(pageOrMetrics.evaluate(() => ({
      scrollWidth: document.documentElement.scrollWidth,
      innerWidth: window.innerWidth,
    }))).then((metrics) => assertViewportFit(metrics));
  }
  const scrollWidth = pageOrMetrics?.scrollWidth;
  const innerWidth = pageOrMetrics?.innerWidth;
  assert(
    finiteMetric(scrollWidth) && finiteMetric(innerWidth) && innerWidth > 0 && scrollWidth >= 0,
    "viewport metrics required",
  );
  if (scrollWidth > innerWidth + 2) {
    throw new Error(
      `horizontal overflow: scrollWidth ${scrollWidth} > innerWidth ${innerWidth} + 2`,
    );
  }
}

async function metricsOf(view) {
  // What Home draws in a window measures itself (home-place.mjs).
  if (typeof view?.fit === "function") return view.fit();
  if (view && typeof view.evaluate === "function") {
    return view.evaluate(() => ({
      scrollWidth: document.documentElement.scrollWidth,
      innerWidth: window.innerWidth,
    }));
  }
  if (view && typeof view.locator === "function") {
    return view.locator(":root").evaluate((root) => ({
      scrollWidth: root.ownerDocument.documentElement.scrollWidth,
      innerWidth: root.ownerDocument.defaultView.innerWidth,
    }));
  }
  throw new Error("viewport surface required");
}

function copyViewport(size) {
  if (!size || typeof size.width !== "number" || typeof size.height !== "number") return null;
  if (!(size.width > 0) || !(size.height > 0)) return null;
  return { width: size.width, height: size.height };
}

async function assertControlsInViewport(view, requiredControls, viewport) {
  for (const selector of requiredControls) {
    const box = await view.locator(selector).boundingBox();
    assert(box, `required control missing: ${selector}`);
    assert(box.width > 0 && box.height > 0, `required control has no area: ${selector}`);
    assert(viewport && viewport.width > 0 && viewport.height > 0, "page viewport size required");
    const inside = box.x >= -1
      && box.y >= -1
      && box.x + box.width <= viewport.width + 1
      && box.y + box.height <= viewport.height + 1;
    assert(inside, `required control outside viewport: ${selector}`);
  }
}

// One picture of a page as it is shown now: nothing hangs over the side, and
// every control that a person needs lies on the screen.
export async function captureView(page, view, path, requiredControls = []) {
  assertViewportFit(await metricsOf(view));
  await assertControlsInViewport(view, requiredControls, copyViewport(page.viewportSize()));
  mkdirSync(dirname(path), { recursive: true });
  await page.screenshot({ path, fullPage: true });
}

export async function captureDesktopAndPhone(page, evidenceDir, prefix, options = {}) {
  assert(page && typeof page.setViewportSize === "function", "page required");
  assert(typeof evidenceDir === "string" && evidenceDir.length > 0, "evidenceDir required");
  assert(typeof prefix === "string" && prefix.length > 0, "prefix required");
  const settings = options ?? {};
  const requiredControls = settings.requiredControls ?? [];
  assert(Array.isArray(requiredControls), "requiredControls must be a list");
  if (settings.onResize !== undefined && typeof settings.onResize !== "function") {
    throw new Error("onResize must be a function");
  }
  // surface or targetFrame is the document under test. Installed Home passes
  // the #active-shell-frame content frame, or a frame locator for it. With
  // neither, the outer page is measured. onResize runs after the viewport
  // change and before the fit check, so the caller can wait for the phone
  // stage reset (resizeInstalledHome) without this helper importing Home.
  // Restoring the previous size uses that hook too: 390 back to 1440 crosses
  // the phone boundary. A failure during restore does not replace an error
  // the capture already raised.
  const view = settings.surface ?? settings.targetFrame ?? page;
  const previous = copyViewport(typeof page.viewportSize === "function" ? page.viewportSize() : null);
  mkdirSync(evidenceDir, { recursive: true });
  let primaryError = null;
  try {
    for (const [name, viewport] of [
      ["desktop", DESKTOP_VIEWPORT],
      ["phone", PHONE_VIEWPORT],
    ]) {
      const next = { width: viewport.width, height: viewport.height };
      await page.setViewportSize(next);
      // Installed Home waits out the phone stage reset here, then we measure.
      if (settings.onResize) await settings.onResize(next, name);
      if (settings.waitSelector) {
        await view.locator(settings.waitSelector).waitFor({ state: "visible" });
      }
      assertViewportFit(await metricsOf(view));
      const active = copyViewport(typeof page.viewportSize === "function" ? page.viewportSize() : next);
      await assertControlsInViewport(view, requiredControls, active);
      await page.screenshot({
        path: join(evidenceDir, `${prefix}-${name}.png`),
        fullPage: true,
      });
    }
  } catch (error) {
    primaryError = error;
  }
  if (previous) {
    try {
      await page.setViewportSize(previous);
      await settings.onResize?.(previous, "restore");
    } catch (restoreError) {
      if (primaryError === null) primaryError = restoreError;
    }
  }
  if (primaryError !== null) throw primaryError;
}

export function writeRedactedE2eReceipt(path, payload) {
  assert(typeof path === "string" && path.length > 0, "receipt path required");
  if (payload === undefined) throw new Error("receipt payload required");
  const raw = typeof payload === "string" ? payload : JSON.stringify(payload);
  if (typeof raw !== "string") throw new Error("receipt payload required");
  if (hasUnredactedHomeToken(raw)) throw new Error("unredacted home_token value refused");
  // Redact the JSON the home_token scan already saw. A Date then stays its
  // time string instead of an empty object.
  const normalized = typeof payload === "string" ? payload : JSON.parse(raw);
  const redacted = typeof normalized === "string"
    ? redactText(normalized)
    : redactValue(normalized);
  const body = typeof redacted === "string"
    ? redacted
    : `${JSON.stringify(redacted, null, 2)}\n`;
  if (hasUnredactedHomeToken(body)) throw new Error("unredacted home_token value refused");
  const bytes = Buffer.byteLength(body, "utf8");
  if (bytes > RECEIPT_MAX_BYTES) {
    throw new Error(`receipt oversized: ${bytes} bytes exceeds 1 MiB`);
  }
  writeReceiptFile(path, body);
  return bytes;
}

// Presses an app's icon on a phone's screen. Home's notice about a new request lies over the first icons for 12 seconds:
// a person puts it away and then presses, and the request waits in Inbox. Without this the browser tool looks for the icon
// by moving the pages, and one page further is the Assistant, which opens and covers everything. The notice can also go by
// itself at any moment, so the press on its button does not wait until the button shows.
export async function pressPhoneIcon(desktop, target, limit) {
  const notice = desktop.locator("#home-notification-toast");
  if (await notice.isVisible()) {
    await notice.locator("#home-notification-dismiss").dispatchEvent("click");
    await notice.waitFor({ ...limit, state: "hidden" });
  }
  await desktop.locator(`#phone-home .phone-home-app[data-target="${target}"]`).first().click(limit);
}
