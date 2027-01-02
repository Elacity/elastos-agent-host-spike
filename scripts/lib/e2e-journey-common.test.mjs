import assert from "node:assert/strict";
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync, statSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import {
  attachVirtualPasskey,
  assertPlainUserSurface,
  assertViewportFit,
  captureDesktopAndPhone,
  pressPhoneIcon,
  writeRedactedE2eReceipt,
} from "./e2e-journey-common.mjs";

function tempReceipt() {
  const root = mkdtempSync(join(tmpdir(), "e2e-receipt-"));
  return {
    root,
    path: join(root, "receipt.json"),
    cleanup() {
      rmSync(root, { recursive: true, force: true });
    },
  };
}

// A lowercase snake_case name of `total` characters whose words stay under
// 16 characters. The second word carries a digit so the long-token rule applies.
function snakeCaseField(total) {
  const maxPart = 12;
  const sizes = [];
  let remaining = total;
  while (remaining > 0) {
    let size = Math.min(maxPart, remaining);
    if (size !== remaining && remaining - size - 1 === 0) size -= 1;
    if (size < 1) throw new Error(`cannot build a ${total}-character field`);
    sizes.push(size);
    remaining -= size;
    if (remaining > 0) remaining -= 1;
  }
  const parts = sizes.map((size, index) => `${index === 1 ? "1" : "a"}${"b".repeat(size - 1)}`);
  const field = parts.join("_");
  if (field.length !== total) throw new Error(`field length ${field.length} !== ${total}`);
  return field;
}

test("assertPlainUserSurface refuses transport jargon node, relay, and network", () => {
  for (const line of ["Connect to the relay", "Open a node", "Choose a network"]) {
    assert.throws(() => assertPlainUserSurface(line), /node|relay|network|jargon/);
  }
});

test("assertPlainUserSurface refuses plural transport jargon nodes, relays, and networks", () => {
  for (const line of [
    "Connect to relays",
    "Open the nodes",
    "Choose networks",
    "Relays",
    "NODES",
    "Networks",
  ]) {
    assert.throws(() => assertPlainUserSurface(line), /node|relay|network|jargon/);
  }
  assert.doesNotThrow(() => assertPlainUserSurface("Your notes stay on this Home."));
  for (const line of ["This app cannot reach the internet.", "Internet access", "A private carrier", "Copy your DID"]) {
    assert.throws(() => assertPlainUserSurface(line), /jargon|DID/, line);
  }
  assert.doesNotThrow(() => assertPlainUserSurface("Your friend did not answer yet."));
  assert.doesNotThrow(() => assertPlainUserSurface("A networking note stays on this Home."));
});

test("assertPlainUserSurface refuses a raw did:key outside Copy ID", () => {
  assert.throws(
    () => assertPlainUserSurface("Profile did:key:z6Mkabc"),
    /did:key/,
  );
});

test("assertPlainUserSurface allows a did:key when Copy ID is on screen", () => {
  const did = `did:key:z6Mk${"a".repeat(44)}`;
  assert.doesNotThrow(() => assertPlainUserSurface(`Copy ID ${did}`, { allowCopyId: true }));
  assert.throws(() => assertPlainUserSurface(`Copy ID ${did}`), /did:key/);
  assert.throws(
    () => assertPlainUserSurface(
      "Copy ID 0x1234567890abcdef1234567890abcdef12345678",
      { allowCopyId: true },
    ),
    /hex|0x/,
  );
  assert.throws(
    () => assertPlainUserSurface("Copy ID relay", { allowCopyId: true }),
    /relay|jargon/,
  );
});

test("assertPlainUserSurface refuses a long z identity outside Copy ID", () => {
  const blob = `z${"A".repeat(45)}`;
  assert.throws(() => assertPlainUserSurface(`saved ${blob}`), /identity|Copy ID/);
  assert.doesNotThrow(() => assertPlainUserSurface(`saved ${blob}`, { allowCopyId: true }));
});

test("assertPlainUserSurface refuses banned public copy on its own", () => {
  assert.throws(() => assertPlainUserSurface("Open the capsule"), /jargon|internal/);
});

test("assertPlainUserSurface refuses a raw 40-hex account string", () => {
  assert.throws(
    () => assertPlainUserSurface("Send to 0x1234567890abcdef1234567890abcdef12345678"),
    /plain|hex|0x/i,
  );
});

test("assertPlainUserSurface accepts everyday first-run copy", () => {
  assert.doesNotThrow(() => assertPlainUserSurface(
    "Create your personal Home. Choose a display name. This app reaches nothing outside your Home.",
  ));
});

test("assertPlainUserSurface refuses empty or missing text", () => {
  for (const text of ["", "   ", "\n\t", undefined, null]) {
    assert.throws(() => assertPlainUserSurface(text), /plain user surface text required/);
  }
});

test("assertViewportFit refuses horizontal overflow beyond a 2px slack", () => {
  assert.throws(
    () => assertViewportFit({ scrollWidth: 400, innerWidth: 390 }),
    /overflow|scrollWidth|innerWidth/i,
  );
});

test("assertViewportFit accepts a surface within the 2px slack", () => {
  assert.doesNotThrow(() => assertViewportFit({ scrollWidth: 392, innerWidth: 390 }));
  assert.doesNotThrow(() => assertViewportFit({ scrollWidth: 0, innerWidth: 390 }));
});

test("assertViewportFit rejects null, zero, and non-numeric metrics", () => {
  assert.throws(
    () => assertViewportFit({ scrollWidth: null, innerWidth: null }),
    /viewport metrics/,
  );
  assert.throws(
    () => assertViewportFit({ scrollWidth: 0, innerWidth: 0 }),
    /viewport metrics/,
  );
  assert.throws(
    () => assertViewportFit({ scrollWidth: "390", innerWidth: "390" }),
    /viewport metrics/,
  );
});

test("assertViewportFit reads page metrics and refuses a null reading", async () => {
  const overflowing = {
    async evaluate() {
      return { scrollWidth: 400, innerWidth: 390 };
    },
  };
  await assert.rejects(() => assertViewportFit(overflowing), /overflow/);
  const unread = {
    async evaluate() {
      return { scrollWidth: null, innerWidth: null };
    },
  };
  await assert.rejects(() => assertViewportFit(unread), /viewport metrics/);
});

test("attachVirtualPasskey attaches a CTAP2 internal virtual authenticator", async () => {
  const sent = [];
  const page = { mark: "page" };
  const cdp = {
    async send(method, params) {
      sent.push({ method, params });
      if (method === "WebAuthn.addVirtualAuthenticator") return { authenticatorId: "auth-1" };
      return {};
    },
  };
  let seenPage = null;
  const context = {
    async newCDPSession(target) {
      seenPage = target;
      return cdp;
    },
  };
  const attached = await attachVirtualPasskey(context, page);
  assert.equal(seenPage, page);
  assert.equal(attached.authenticatorId, "auth-1");
  assert.equal(attached.cdp, cdp);
  assert.deepEqual(sent, [
    { method: "WebAuthn.enable", params: undefined },
    {
      method: "WebAuthn.addVirtualAuthenticator",
      params: {
        options: {
          protocol: "ctap2",
          transport: "internal",
          hasResidentKey: true,
          hasUserVerification: true,
          isUserVerified: true,
          automaticPresenceSimulation: true,
        },
      },
    },
  ]);
  await assert.rejects(() => attachVirtualPasskey(null, page), /context/);
});

function journeyPage(start) {
  let viewport = start ? { width: start.width, height: start.height } : null;
  const events = [];
  return {
    events,
    viewportSize() {
      return viewport ? { width: viewport.width, height: viewport.height } : null;
    },
    async setViewportSize(next) {
      events.push(`set:${next.width}x${next.height}`);
      viewport = { width: next.width, height: next.height };
    },
    async screenshot(options) {
      events.push(`shot:${options.fullPage}:${options.path}`);
    },
    async evaluate() {
      events.push("outer-measure");
      return { scrollWidth: 10, innerWidth: 1440 };
    },
    locator() {
      throw new Error("outer locator");
    },
  };
}

// Phone size is the literal installed-journey viewport, not the helper export.
const PHONE_WIDTH = 390;
const PHONE_HEIGHT = 844;

function insideControl() {
  return { x: 2, y: 3, width: 40, height: 24 };
}

function fitSurface(page, boxForSize) {
  return {
    async evaluate() {
      const size = page.viewportSize();
      return { scrollWidth: size.width, innerWidth: size.width };
    },
    locator() {
      return {
        async boundingBox() {
          return boxForSize(page.viewportSize());
        },
      };
    },
  };
}

async function until(ready, label) {
  const deadline = Date.now() + 2000;
  while (!ready()) {
    if (Date.now() >= deadline) throw new Error(label);
    await new Promise((resolve) => {
      setImmediate(resolve);
    });
  }
}

test("captureDesktopAndPhone captures desktop and phone, measures the inner surface, and restores the prior viewport", async () => {
  const root = mkdtempSync(join(tmpdir(), "e2e-capture-"));
  try {
    const page = journeyPage({ width: 1440, height: 900 });
    const surface = {
      async evaluate() {
        page.events.push("inner-measure");
        return { scrollWidth: 100, innerWidth: 1440 };
      },
      locator(selector) {
        return {
          async waitFor() {
            page.events.push(`wait:${selector}`);
          },
          async boundingBox() {
            return { x: 2, y: 3, width: 40, height: 24 };
          },
        };
      },
    };
    await captureDesktopAndPhone(page, root, "e2e1-welcome", {
      targetFrame: surface,
      waitSelector: "#desktop",
      requiredControls: ["#go"],
    });
    assert.equal(page.events.includes("outer-measure"), false);
    assert.equal(page.events.filter((event) => event === "inner-measure").length, 2);
    const waits = [];
    const measures = [];
    page.events.forEach((event, index) => {
      if (event === "wait:#desktop") waits.push(index);
      if (event === "inner-measure") measures.push(index);
    });
    assert.equal(waits.length, 2);
    assert.equal(measures.length, 2);
    assert.ok(waits[0] < measures[0]);
    assert.ok(waits[1] < measures[1]);
    assert.ok(page.events.includes("set:1440x900"));
    assert.ok(page.events.includes("set:390x844"));
    assert.equal(page.events.at(-1), "set:1440x900");
    assert.deepEqual(page.viewportSize(), { width: 1440, height: 900 });
    assert.ok(page.events.includes(`shot:true:${join(root, "e2e1-welcome-desktop.png")}`));
    assert.ok(page.events.includes(`shot:true:${join(root, "e2e1-welcome-phone.png")}`));
    const plain = journeyPage({ width: 800, height: 600 });
    plain.locator = () => ({
      async waitFor() {},
      async boundingBox() {
        return { x: 1, y: 1, width: 4, height: 4 };
      },
    });
    await captureDesktopAndPhone(plain, root, "plain");
    assert.equal(plain.events.filter((event) => event === "outer-measure").length, 2);
    assert.deepEqual(plain.viewportSize(), { width: 800, height: 600 });
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("captureDesktopAndPhone restores 1440x900 when the inner phone surface overflows", async () => {
  const root = mkdtempSync(join(tmpdir(), "e2e-capture-overflow-"));
  try {
    const page = journeyPage({ width: 1440, height: 900 });
    let reads = 0;
    const surface = {
      async evaluate() {
        reads += 1;
        if (reads === 1) return { scrollWidth: 1440, innerWidth: 1440 };
        return { scrollWidth: 900, innerWidth: 390 };
      },
      locator() {
        return {
          async waitFor() {},
          async boundingBox() {
            return { x: 1, y: 1, width: 8, height: 8 };
          },
        };
      },
    };
    await assert.rejects(
      () => captureDesktopAndPhone(page, root, "e2e1-home", { surface }),
      /overflow|scrollWidth/,
    );
    assert.equal(page.events.includes("outer-measure"), false);
    assert.deepEqual(page.viewportSize(), { width: 1440, height: 900 });
    assert.equal(page.events.at(-1), "set:1440x900");
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("captureDesktopAndPhone awaits onResize before measuring each surface", async () => {
  const root = mkdtempSync(join(tmpdir(), "e2e-capture-resize-"));
  try {
    const page = journeyPage({ width: 1280, height: 800 });
    const events = [];
    const frame = {
      locator(selector) {
        return {
          async waitFor() {},
          async boundingBox() {
            return { x: 1, y: 1, width: 8, height: 8 };
          },
          async evaluate() {
            events.push(`root:${selector}`);
            return { scrollWidth: 200, innerWidth: 800 };
          },
        };
      },
    };
    await captureDesktopAndPhone(page, root, "e2e1-stage", {
      surface: frame,
      requiredControls: ["#ok"],
      async onResize(viewport, name) {
        events.push(`resize-start:${name}:${viewport.width}x${viewport.height}`);
        await Promise.resolve();
        events.push(`resize-end:${name}`);
      },
    });
    assert.deepEqual(events, [
      "resize-start:desktop:1440x900",
      "resize-end:desktop",
      "root::root",
      "resize-start:phone:390x844",
      "resize-end:phone",
      "root::root",
      "resize-start:restore:1280x800",
      "resize-end:restore",
    ]);
    assert.equal(page.events.includes("outer-measure"), false);
    assert.deepEqual(page.viewportSize(), { width: 1280, height: 800 });
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("captureDesktopAndPhone rejects a required control with no area", async () => {
  const root = mkdtempSync(join(tmpdir(), "e2e-capture-area-"));
  try {
    const page = journeyPage({ width: 1440, height: 900 });
    const surface = {
      async evaluate() {
        return { scrollWidth: 1440, innerWidth: 1440 };
      },
      locator() {
        return {
          async boundingBox() {
            return { x: 0, y: 0, width: 0, height: 0 };
          },
        };
      },
    };
    await assert.rejects(
      () => captureDesktopAndPhone(page, root, "e2e1-control", {
        targetFrame: surface,
        requiredControls: ["#go"],
      }),
      /area|control/,
    );
    assert.deepEqual(page.viewportSize(), { width: 1440, height: 900 });
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("captureDesktopAndPhone awaits onResize when restoring across the phone boundary", async () => {
  const root = mkdtempSync(join(tmpdir(), "e2e-capture-restore-"));
  try {
    const page = journeyPage({ width: 1440, height: 900 });
    const events = [];
    let releaseRestore;
    const restoreHold = new Promise((resolve) => {
      releaseRestore = resolve;
    });
    let settled = false;
    const run = captureDesktopAndPhone(page, root, "e2e1-restore", {
      surface: fitSurface(page, () => insideControl()),
      async onResize(viewport, name) {
        events.push(`${name}:${viewport.width}x${viewport.height}`);
        if (name !== "restore") return;
        assert.deepEqual(
          page.events.filter((event) => event.startsWith("set:")),
          ["set:1440x900", "set:390x844", "set:1440x900"],
        );
        await restoreHold;
      },
    }).then(() => {
      settled = true;
    });
    // 390 and 1440 sit on opposite sides of the phone width (640).
    await until(() => events.includes("restore:1440x900"), "restore hook did not start");
    assert.equal(settled, false);
    releaseRestore();
    await run;
    assert.equal(settled, true);
    assert.deepEqual(events, ["desktop:1440x900", "phone:390x844", "restore:1440x900"]);
    assert.deepEqual(page.viewportSize(), { width: 1440, height: 900 });
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("captureDesktopAndPhone keeps the journey error when viewport restore fails", async () => {
  const root = mkdtempSync(join(tmpdir(), "e2e-capture-mask-"));
  try {
    const page = journeyPage({ width: 1440, height: 900 });
    const setViewportSize = page.setViewportSize.bind(page);
    page.setViewportSize = async (next) => {
      const current = page.viewportSize();
      if (current && current.width === PHONE_WIDTH && next.width === 1440 && next.height === 900) {
        throw new Error("page closed during restore");
      }
      await setViewportSize(next);
    };
    const surface = fitSurface(page, () => insideControl());
    const originalEvaluate = surface.evaluate.bind(surface);
    surface.evaluate = async () => {
      const size = page.viewportSize();
      if (size.width === PHONE_WIDTH) throw new Error("phone surface overflow");
      return originalEvaluate();
    };
    await assert.rejects(
      () => captureDesktopAndPhone(page, root, "e2e1-mask", { surface }),
      (error) => {
        assert.equal(error.message, "phone surface overflow");
        return true;
      },
    );
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("captureDesktopAndPhone awaits onResize restore before returning a journey error", async () => {
  const root = mkdtempSync(join(tmpdir(), "e2e-capture-restore-error-"));
  try {
    const page = journeyPage({ width: 1440, height: 900 });
    let releaseRestore;
    const restoreHold = new Promise((resolve) => {
      releaseRestore = resolve;
    });
    let restoreStarted = false;
    let settled = false;
    const surface = fitSurface(page, () => insideControl());
    const originalEvaluate = surface.evaluate.bind(surface);
    surface.evaluate = async () => {
      const size = page.viewportSize();
      if (size.width === PHONE_WIDTH) throw new Error("phone surface overflow");
      return originalEvaluate();
    };
    const run = captureDesktopAndPhone(page, root, "e2e1-restore-error", {
      surface,
      async onResize(viewport, name) {
        if (name !== "restore") return;
        restoreStarted = true;
        assert.deepEqual(viewport, { width: 1440, height: 900 });
        await restoreHold;
        throw new Error("page closed during restore");
      },
    }).then(
      () => {
        settled = true;
        return null;
      },
      (error) => {
        settled = true;
        return error;
      },
    );
    await until(() => restoreStarted, "restore hook did not start");
    assert.equal(settled, false);
    releaseRestore();
    const error = await run;
    assert.equal(error.message, "phone surface overflow");
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("captureDesktopAndPhone reports a restore failure when the capture succeeded", async () => {
  const root = mkdtempSync(join(tmpdir(), "e2e-capture-restore-only-"));
  const page = journeyPage({ width: 1440, height: 900 });
  try {
    await assert.rejects(
      () => captureDesktopAndPhone(page, root, "e2e1-restore-only", {
        surface: fitSurface(page, () => insideControl()),
        async onResize(viewport, name) {
          if (name !== "restore") return;
          assert.deepEqual(viewport, { width: 1440, height: 900 });
          throw new Error("page closed during restore");
        },
      }),
      /page closed during restore/,
    );
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("captureDesktopAndPhone rejects a required control whose bounding box is null", async () => {
  const root = mkdtempSync(join(tmpdir(), "e2e-capture-null-"));
  const page = journeyPage({ width: 1440, height: 900 });
  try {
    await assert.rejects(
      () => captureDesktopAndPhone(page, root, "e2e1-null", {
        surface: fitSurface(page, () => null),
        requiredControls: ["#go"],
      }),
      /required control missing/,
    );
    assert.deepEqual(page.viewportSize(), { width: 1440, height: 900 });
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

async function expectPhoneControlRejected(phoneBox) {
  const root = mkdtempSync(join(tmpdir(), "e2e-capture-box-"));
  const page = journeyPage({ width: 1440, height: 900 });
  try {
    await assert.rejects(
      () => captureDesktopAndPhone(page, root, "e2e1-fit", {
        surface: fitSurface(page, (size) => (
          size.width === PHONE_WIDTH && size.height === PHONE_HEIGHT ? phoneBox : insideControl()
        )),
        requiredControls: ["#go"],
      }),
      /outside viewport/,
    );
    assert.deepEqual(page.viewportSize(), { width: 1440, height: 900 });
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}

test("captureDesktopAndPhone rejects a required control left of the phone viewport", async () => {
  await expectPhoneControlRejected({ x: -2, y: 0, width: 10, height: 10 });
});

test("captureDesktopAndPhone rejects a required control above the phone viewport", async () => {
  await expectPhoneControlRejected({ x: 0, y: -2, width: 10, height: 10 });
});

test("captureDesktopAndPhone rejects a required control past the phone viewport width", async () => {
  await expectPhoneControlRejected({ x: 0, y: 0, width: 392, height: 10 });
});

test("captureDesktopAndPhone rejects a required control past the phone viewport height", async () => {
  await expectPhoneControlRejected({ x: 0, y: 0, width: 10, height: 846 });
});

test("captureDesktopAndPhone accepts a required control on the phone viewport slack", async () => {
  const root = mkdtempSync(join(tmpdir(), "e2e-capture-slack-"));
  const page = journeyPage({ width: 1440, height: 900 });
  try {
    await captureDesktopAndPhone(page, root, "e2e1-slack", {
      surface: fitSurface(page, () => ({ x: -1, y: -1, width: 392, height: 846 })),
      requiredControls: ["#go"],
    });
    assert.deepEqual(page.viewportSize(), { width: 1440, height: 900 });
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("writeRedactedE2eReceipt refuses unredacted home_token values", () => {
  const receipt = tempReceipt();
  try {
    assert.throws(
      () => writeRedactedE2eReceipt(receipt.path, {
        note: "home_token=fixture-secret",
        path: "/private/operator/home",
      }),
      /home_token|unredacted|secret/i,
    );
    assert.equal(existsSync(receipt.path), false);
  } finally {
    receipt.cleanup();
  }
});

test("writeRedactedE2eReceipt refuses a home_token object field and a quoted home_token", () => {
  const receipt = tempReceipt();
  try {
    for (const payload of [
      { home_token: "fixture-secret", password: "maya-password" },
      'session=abc home_token="fixture-secret"',
      { note: 'home_token="fixture-secret"' },
    ]) {
      assert.throws(
        () => writeRedactedE2eReceipt(receipt.path, payload),
        /home_token|unredacted/,
      );
      assert.equal(existsSync(receipt.path), false);
    }
    writeRedactedE2eReceipt(receipt.path, { home_token: "<redacted>", stage: "sign_in" });
    const saved = JSON.parse(readFileSync(receipt.path, "utf8"));
    assert.equal(saved.home_token, "<redacted>");
    assert.equal(readFileSync(receipt.path, "utf8").includes("fixture-secret"), false);
  } finally {
    receipt.cleanup();
  }
});

test("writeRedactedE2eReceipt redacts every secret-named value", () => {
  const receipt = tempReceipt();
  try {
    writeRedactedE2eReceipt(receipt.path, 'session="abc" password="maya-password"');
    assert.equal(readFileSync(receipt.path, "utf8"), 'session="<redacted>" password="<redacted>"');
    writeRedactedE2eReceipt(receipt.path, {
      password: "maya-password",
      session: "abc-session",
      note: "token = x9 then",
    });
    const saved = JSON.parse(readFileSync(receipt.path, "utf8"));
    assert.equal(saved.password, "<redacted>");
    assert.equal(saved.session, "<redacted>");
    assert.equal(saved.note, "token = <redacted> then");
    const body = readFileSync(receipt.path, "utf8");
    assert.equal(body.includes("maya-password"), false);
    assert.equal(body.includes("abc-session"), false);
    assert.equal(body.includes("x9"), false);
  } finally {
    receipt.cleanup();
  }
});

test("writeRedactedE2eReceipt redacts secrets inside URLs and quoted errors", () => {
  // Paths stay short of the 20-character token rule, so only the secret-key
  // rule can hide fixture-secret. The marketplace URL is the long form a
  // Playwright timeout actually writes; its path is a long token and the
  // fragment secret is still scrubbed on its own.
  const cases = [
    [
      "frame.waitForURL: timeout at http://127.0.0.1:8090/x/#token=fixture-secret",
      "frame.waitForURL: timeout at http://127.0.0.1:8090/x/#token=<redacted>",
    ],
    [
      "http://127.0.0.1:8090/x/?session=abc-session",
      "http://127.0.0.1:8090/x/?session=<redacted>",
    ],
    [
      "http://127.0.0.1:8090/x/?api_key=fixture-key",
      "http://127.0.0.1:8090/x/?api_key=<redacted>",
    ],
    [
      "cookie=maya-cookie",
      "cookie=<redacted>",
    ],
    [
      'error="login failed: password=maya-password"',
      'error="login failed: password=<redacted>"',
    ],
    [
      '{"error":"auth failed: token=secret123"}',
      '{"error":"auth failed: token=<redacted>"}',
    ],
    [
      'error="token=secret123 password=maya-password"',
      'error="token=<redacted> password=<redacted>"',
    ],
    [
      "frame.waitForURL: timeout at http://localhost:123/apps/marketplace/#token=fixture-secret",
      "frame.waitForURL: timeout at http://localhost:<redacted>#token=<redacted>",
    ],
    [
      "GET http://127.0.0.1:8090/api/health returned 503",
      "GET http://127.0.0.1:8090/api/health returned 503",
    ],
    [
      'tokenizer="plain" author=Maya home_authority=signed',
      'tokenizer="plain" author=Maya home_authority=signed',
    ],
  ];
  const leaks = ["fixture-secret", "abc-session", "fixture-key", "maya-cookie", "maya-password", "secret123"];
  const receipt = tempReceipt();
  try {
    for (const [input, expected] of cases) {
      writeRedactedE2eReceipt(receipt.path, input);
      const saved = readFileSync(receipt.path, "utf8");
      assert.equal(saved, expected, input);
      for (const leak of leaks) {
        assert.equal(saved.includes(leak), false, `${input} leaked ${leak}`);
      }
    }
  } finally {
    receipt.cleanup();
  }
});

test("writeRedactedE2eReceipt redacts camelCase secret fields and assignments", () => {
  const receipt = tempReceipt();
  try {
    // Each assignment is under 20 characters, so the long-token rule cannot
    // hide it. homeAuthority and tokenizer stay, because they are not secret words.
    const assignments = [
      ["accessToken=s3cret", "accessToken=<redacted>"],
      ["userPassword=pw9", "userPassword=<redacted>"],
      ["sessionId=abc9", "sessionId=<redacted>"],
      ["HTTPToken=t9", "HTTPToken=<redacted>"],
      ["APIKey=k9", "APIKey=<redacted>"],
      ["privateKey=k9", "privateKey=<redacted>"],
      ["homeAuthority=signed", "homeAuthority=signed"],
      ["tokenizer=plain", "tokenizer=plain"],
    ];
    for (const [input, expected] of assignments) {
      writeRedactedE2eReceipt(receipt.path, input);
      assert.equal(readFileSync(receipt.path, "utf8"), expected, input);
    }
    writeRedactedE2eReceipt(receipt.path, {
      homeToken: "fixture-secret",
      userPassword: "maya-password",
      sessionId: "abc-session",
      apiKey: "fixture-key",
      privateKey: "secret123",
      homeAuthority: "signed",
      tokenizer: "plain",
      author: "Maya",
      tokenCap: 2000,
      signatureVerified: true,
    });
    const saved = JSON.parse(readFileSync(receipt.path, "utf8"));
    assert.equal(saved.homeToken, "<redacted>");
    assert.equal(saved.userPassword, "<redacted>");
    assert.equal(saved.sessionId, "<redacted>");
    assert.equal(saved.apiKey, "<redacted>");
    assert.equal(saved.privateKey, "<redacted>");
    assert.equal(saved.homeAuthority, "signed");
    assert.equal(saved.tokenizer, "plain");
    assert.equal(saved.author, "Maya");
    assert.equal(saved.tokenCap, 2000);
    assert.equal(saved.signatureVerified, true);
    const body = readFileSync(receipt.path, "utf8");
    for (const leak of ["fixture-secret", "maya-password", "abc-session", "fixture-key", "secret123"]) {
      assert.equal(body.includes(leak), false, leak);
    }
  } finally {
    receipt.cleanup();
  }
});

test("writeRedactedE2eReceipt finishes a camelCase secret run without backtracking", { timeout: 30_000 }, () => {
  // "xAuth" plus thirty "Ba" pairs is a secret word on a camelCase boundary
  // and then only more camelCase transitions, with no "=" or ":". The key
  // pattern must give up in well under 100 ms. The text has no value, so it stays.
  const receipt = tempReceipt();
  try {
    const input = `xAuth${"Ba".repeat(30)}`;
    // The work of this process counts, not how long the machine gave it no turn.
    const before = process.cpuUsage();
    writeRedactedE2eReceipt(receipt.path, input);
    const { user, system } = process.cpuUsage(before);
    assert.equal(readFileSync(receipt.path, "utf8"), input);
    assert.ok(user + system < 100_000, `redaction took ${(user + system) / 1_000}ms of work`);
  } finally {
    receipt.cleanup();
  }
});

test("writeRedactedE2eReceipt redacts plural secret names and authorization", () => {
  // These values are short and have no digit, so the long-token rule cannot
  // hide them. authority, author, and tokenizer stay whole words.
  const secretFields = [
    "cookies", "credentials", "authorization", "tokens", "secrets", "passwords",
    "passphrases", "apikeys", "privatekeys", "sessions", "signatures",
    "api_keys", "private_keys", "APIKeys", "privateKeys",
  ];
  const leaks = [
    "sid=abc", "maya-secret", "Custom maya-secret", "short-token", "short-secret",
    "maya-password", "maya-passphrase", "short-apikey", "short-privatekey",
    "abc-session", "short-signature", "snake-apikey", "snake-privatekey",
    "camel-apikey", "camel-privatekey",
  ];
  const receipt = tempReceipt();
  try {
    writeRedactedE2eReceipt(receipt.path, {
      cookies: "sid=abc",
      credentials: "maya-secret",
      authorization: "Custom maya-secret",
      tokens: "short-token",
      secrets: "short-secret",
      passwords: "maya-password",
      passphrases: "maya-passphrase",
      apikeys: "short-apikey",
      privatekeys: "short-privatekey",
      sessions: "abc-session",
      signatures: "short-signature",
      api_keys: "snake-apikey",
      private_keys: "snake-privatekey",
      APIKeys: "camel-apikey",
      privateKeys: "camel-privatekey",
      homeAuthority: "signed",
      home_authority: "signed",
      author: "Maya",
      tokenizer: "plain",
      authority: "kept",
      keys: "kept-keys",
    });
    const saved = JSON.parse(readFileSync(receipt.path, "utf8"));
    for (const key of secretFields) {
      assert.equal(saved[key], "<redacted>", key);
    }
    assert.equal(saved.homeAuthority, "signed");
    assert.equal(saved.home_authority, "signed");
    assert.equal(saved.author, "Maya");
    assert.equal(saved.tokenizer, "plain");
    assert.equal(saved.authority, "kept");
    assert.equal(saved.keys, "kept-keys");
    const body = readFileSync(receipt.path, "utf8");
    for (const leak of leaks) {
      assert.equal(body.includes(leak), false, leak);
    }
    const assignments = [
      ["passwords=maya-password", "passwords=<redacted>"],
      ["tokens=short-token", "tokens=<redacted>"],
      ["secrets=short-secret", "secrets=<redacted>"],
      ["passphrases=maya-passphrase", "passphrases=<redacted>"],
      ["credentials=maya-secret", "credentials=<redacted>"],
      ["cookies=sid=abc", "cookies=<redacted>"],
      ["sessions=abc-session", "sessions=<redacted>"],
      ["signatures=short-signature", "signatures=<redacted>"],
      ["apikeys=short-apikey", "apikeys=<redacted>"],
      ["privatekeys=short-privatekey", "privatekeys=<redacted>"],
      ["api_keys=snake-apikey", "api_keys=<redacted>"],
      ["private_keys=snake-privatekey", "private_keys=<redacted>"],
      ["APIKeys=camel-apikey", "APIKeys=<redacted>"],
      ["privateKeys=camel-privatekey", "privateKeys=<redacted>"],
      ["accessTokens=s3cret", "accessTokens=<redacted>"],
      ["userPasswords=pw9", "userPasswords=<redacted>"],
      ["passwordExtraMore=maya-password", "passwordExtraMore=<redacted>"],
      ["token_extra_more=short-token", "token_extra_more=<redacted>"],
      ["sessionIdExtra=abc9", "sessionIdExtra=<redacted>"],
      ["api_key_extra=snake-apikey", "api_key_extra=<redacted>"],
      ["homeAuthorityExtra=signed", "homeAuthorityExtra=signed"],
      ["tokenizerExtra=plain", "tokenizerExtra=plain"],
      ["authorization=Custom-secret", "authorization=<redacted>"],
      ['authorization: "Custom maya-secret"', 'authorization: "<redacted>"'],
      ["home_authority=signed", "home_authority=signed"],
      ["author=Maya", "author=Maya"],
      ["tokenizer=plain", "tokenizer=plain"],
      ["authority=kept", "authority=kept"],
    ];
    for (const [input, expected] of assignments) {
      writeRedactedE2eReceipt(receipt.path, input);
      assert.equal(readFileSync(receipt.path, "utf8"), expected, input);
    }
  } finally {
    receipt.cleanup();
  }
});

test("writeRedactedE2eReceipt redacts operator paths and URL userinfo", () => {
  const cases = [
    ["/Users/Jane Doe/Home", "<path>"],
    ["/root/rootmarker", "<path>"],
    ["/Volumes/Backup Disk/volumemarker", "<path>"],
    ["~/tildemarker/key", "<path>"],
    ["C:\\Users\\Jane\\Home", "<path>"],
    ["https://urluser:urlpass@files.example/x", "https://<redacted>@files.example/x"],
    ["GET http://127.0.0.1:8090/api/health returned 503", "GET http://127.0.0.1:8090/api/health returned 503"],
    ["open \\\\fileserver\\share$\\ci person\\keys.json: denied", "open <path>/keys.json: denied"],
    ["error at /Volumes/Backup Disk/ci-person (exit 2)", "error at <path> (exit 2)"],
    ["No such file or directory: '/var/my folder/secret stuff/key.pem'", "No such file or directory: '<path>'"],
  ];
  const receipt = tempReceipt();
  try {
    for (const [input, expected] of cases) {
      writeRedactedE2eReceipt(receipt.path, input);
      assert.equal(readFileSync(receipt.path, "utf8"), expected, input);
    }
    writeRedactedE2eReceipt(receipt.path, { note: "/Users/Jane Doe/Home" });
    const saved = JSON.parse(readFileSync(receipt.path, "utf8"));
    assert.equal(saved.note, "<path>");
    assert.equal(readFileSync(receipt.path, "utf8").includes("Jane"), false);
  } finally {
    receipt.cleanup();
  }
});

test("writeRedactedE2eReceipt keeps candidate digests, cids, and screenshot basenames", () => {
  const candidate = "0123456789abcdef0123456789abcdef01234567";
  const digest = "0123456789abcdef".repeat(4);
  const cid = "bafyreiabc234567abcdefghijklmnopqrstuvwxyz234567abcdefghij";
  const screenshot = "e2e1-welcome-desktop.png";
  const token = "Abcd1234efgh5678ijkl9012";
  const receipt = tempReceipt();
  try {
    writeRedactedE2eReceipt(receipt.path, {
      candidate_sha: candidate,
      content_sha256: digest,
      cid,
      screenshot,
      screenshots: [screenshot, "e2e1-welcome-phone.png"],
      evidence: { candidate_sha: candidate },
      detail: `blob ${token}`,
    });
    const saved = JSON.parse(readFileSync(receipt.path, "utf8"));
    assert.equal(saved.candidate_sha, candidate);
    assert.equal(saved.evidence.candidate_sha, candidate);
    assert.equal(saved.content_sha256, digest);
    assert.equal(saved.cid, cid);
    assert.equal(saved.screenshot, screenshot);
    assert.deepEqual(saved.screenshots, [screenshot, "e2e1-welcome-phone.png"]);
    assert.equal(saved.detail.includes(token), false);
    assert.match(saved.detail, /<redacted>/);
    writeRedactedE2eReceipt(receipt.path, { candidate_sha: "password=maya-password" });
    const leaked = JSON.parse(readFileSync(receipt.path, "utf8"));
    assert.equal(String(leaked.candidate_sha).includes("maya-password"), false);
  } finally {
    receipt.cleanup();
  }
});

test("writeRedactedE2eReceipt redacts object keys that hold paths, DIDs, URL userinfo, or secrets", () => {
  const receipt = tempReceipt();
  try {
    writeRedactedE2eReceipt(receipt.path, {
      files: { "/Users/Jane Doe/Home/doc.md": "ok" },
      peers: { "did:key:z6MkSecret": "ok" },
      links: { "https://urluser:urlpass@files.example/x": "ok" },
      "password=maya-password": "ok",
      "Bearer fixture-token-value": "ok",
    });
    const body = readFileSync(receipt.path, "utf8");
    const leaks = [
      "Jane",
      "doc.md",
      "z6MkSecret",
      "urluser",
      "urlpass",
      "maya-password",
      "fixture-token-value",
    ];
    for (const leak of leaks) {
      assert.equal(body.includes(leak), false, leak);
    }
    const saved = JSON.parse(body);
    assert.equal(saved.files["<path>"], "ok");
    assert.equal(saved.peers["did:key:<redacted>"], "ok");
    assert.equal(saved.links["https://<redacted>@files.example/x"], "ok");
    assert.equal(saved["password=<redacted>"], "ok");
    assert.equal(saved["Bearer <redacted>"], "ok");
  } finally {
    receipt.cleanup();
  }
});

test("writeRedactedE2eReceipt keeps library_photo_sha256 and e2e1_welcome_screenshots keys", () => {
  const photo = "ab".repeat(32);
  const desktop = "cd".repeat(32);
  const weights = "ef".repeat(32);
  const token = "Abcd1234efgh5678ijkl9012";
  const shots = "e2e1_welcome_screenshots";
  assert.equal("library_photo_sha256".length, 20);
  assert.equal("welcome_desktop_sha256".length, 22);
  assert.equal("kept_weights_prefix_sha256".length, 26);
  assert.equal(shots.length, 24);
  assert.equal("e2e1_note_for_home_1".length, 20);
  const receipt = tempReceipt();
  try {
    writeRedactedE2eReceipt(receipt.path, {
      library_photo_sha256: photo,
      welcome_desktop_sha256: desktop,
      kept_weights_prefix_sha256: weights,
      [shots]: ["e2e1-welcome-desktop.png", token],
      evidence: { library_photo_sha256: photo },
      e2e1_note_for_home_1: "/Users/Jane Doe/Home",
    });
    const body = readFileSync(receipt.path, "utf8");
    const saved = JSON.parse(body);
    assert.equal(saved.library_photo_sha256, photo);
    assert.equal(saved.welcome_desktop_sha256, desktop);
    assert.equal(saved.kept_weights_prefix_sha256, weights);
    assert.deepEqual(saved[shots], ["e2e1-welcome-desktop.png", "<redacted>"]);
    assert.equal(saved.evidence.library_photo_sha256, photo);
    assert.equal(saved.e2e1_note_for_home_1, "<path>");
    assert.equal(body.includes("Jane"), false);
    assert.equal(Object.hasOwn(saved, "<redacted>"), false);
    assert.equal(body.includes(token), false);
    assert.notEqual(saved.library_photo_sha256, saved.welcome_desktop_sha256);
  } finally {
    receipt.cleanup();
  }
});

test("writeRedactedE2eReceipt keeps short snake_case parts and redacts long token keys", () => {
  const shortPart = "field_abcde12345fghij";
  const longPart = "field_abcde12345fghijk";
  const emptyPart = "field__abcde12345fghij";
  const tokenKey = "Abcd1234efgh5678ijkl9012";
  const secretKey = "session_token_sha256_extra";
  const upperKey = "Library_Photo_SHA256";
  const field64 = snakeCaseField(64);
  const field65 = snakeCaseField(65);
  assert.equal(shortPart.split("_")[1].length, 15);
  assert.equal(longPart.split("_")[1].length, 16);
  assert.equal(shortPart.length, 21);
  assert.equal(longPart.length, 22);
  assert.equal(emptyPart.split("_").some((part) => part.length === 0), true);
  assert.equal(field64.length, 64);
  assert.equal(field65.length, 65);
  assert.equal(field64.split("_").every((part) => part.length > 0 && part.length < 16), true);
  assert.equal(field65.split("_").every((part) => part.length > 0 && part.length < 16), true);
  const receipt = tempReceipt();
  try {
    writeRedactedE2eReceipt(receipt.path, {
      stage: "sign_in",
      [shortPart]: "kept-short",
      [field64]: "kept-64",
      [longPart]: "dropped-long",
      [emptyPart]: "dropped-empty",
      [tokenKey]: "ok",
      [upperKey]: "12".repeat(32),
      [field65]: "dropped-65",
      [secretKey]: "super-secret-value",
    });
    const body = readFileSync(receipt.path, "utf8");
    const saved = JSON.parse(body);
    assert.equal(saved.stage, "sign_in");
    assert.equal(saved[shortPart], "kept-short");
    assert.equal(saved[field64], "kept-64");
    const leaked = [longPart, emptyPart, tokenKey, upperKey, field65, secretKey, "super-secret-value"];
    for (const leak of leaked) {
      assert.equal(body.includes(leak), false, leak);
    }
  } finally {
    receipt.cleanup();
  }
});

test("writeRedactedE2eReceipt keeps home_authority, token_cap, and signature_verified", () => {
  const receipt = tempReceipt();
  try {
    writeRedactedE2eReceipt(receipt.path, {
      home_authority: "signed",
      homeAuthority: "signed",
      token_cap: 2000,
      signature_verified: true,
      author: "Maya",
      tokenizer: "plain",
      session_count: 3,
      password: "maya-password",
      session: "abc-session",
      home_token: "<redacted>",
    });
    const saved = JSON.parse(readFileSync(receipt.path, "utf8"));
    assert.equal(saved.home_authority, "signed");
    assert.equal(saved.homeAuthority, "signed");
    assert.equal(saved.token_cap, 2000);
    assert.equal(saved.signature_verified, true);
    assert.equal(saved.author, "Maya");
    assert.equal(saved.tokenizer, "plain");
    assert.equal(saved.session_count, 3);
    assert.equal(saved.password, "<redacted>");
    assert.equal(saved.session, "<redacted>");
    assert.equal(saved.home_token, "<redacted>");
    assert.equal(readFileSync(receipt.path, "utf8").includes("maya-password"), false);
    assert.equal(readFileSync(receipt.path, "utf8").includes("abc-session"), false);
  } finally {
    receipt.cleanup();
  }
});

test("writeRedactedE2eReceipt keeps distinct values when redacted keys collide", () => {
  const receipt = tempReceipt();
  try {
    writeRedactedE2eReceipt(receipt.path, {
      files: {
        "/Users/Jane/a.md": "A",
        "/Users/Jane/b.md": "B",
        "/Users/Jane/c.md": "C",
      },
      peers: {
        "did:key:z6MkPeerA": "peer-a",
        "did:key:z6MkPeerB": "peer-b",
      },
    });
    const body = readFileSync(receipt.path, "utf8");
    const saved = JSON.parse(body);
    assert.equal(body.includes("Jane"), false);
    assert.equal(body.includes("z6MkPeerA"), false);
    assert.equal(body.includes("z6MkPeerB"), false);
    assert.deepEqual(Object.values(saved.files).sort(), ["A", "B", "C"]);
    assert.equal(Object.keys(saved.files).length, 3);
    assert.deepEqual(Object.values(saved.peers).sort(), ["peer-a", "peer-b"]);
    assert.equal(Object.keys(saved.peers).length, 2);
    assert.equal(saved.files["<path>"], "A");
    assert.equal(saved.peers["did:key:<redacted>"], "peer-a");
  } finally {
    receipt.cleanup();
  }
});

test("writeRedactedE2eReceipt keeps cid values listed under cids", () => {
  const cid = "bafyreiabc234567abcdefghijklmnopqrstuvwxyz234567abcdefghij";
  const token = "Abcd1234efgh5678ijkl9012";
  const receipt = tempReceipt();
  try {
    writeRedactedE2eReceipt(receipt.path, {
      cids: [cid, token],
      cid: [cid],
    });
    const saved = JSON.parse(readFileSync(receipt.path, "utf8"));
    assert.deepEqual(saved.cids, [cid, "<redacted>"]);
    assert.deepEqual(saved.cid, [cid]);
  } finally {
    receipt.cleanup();
  }
});

test("writeRedactedE2eReceipt stores a Date as its JSON time string", () => {
  const receipt = tempReceipt();
  try {
    writeRedactedE2eReceipt(receipt.path, {
      recorded_at: new Date("2026-12-19T04:50:00.000Z"),
      stage: "sign_in",
    });
    const saved = JSON.parse(readFileSync(receipt.path, "utf8"));
    assert.equal(saved.recorded_at, "2026-12-19T04:50:00.000Z");
    assert.equal(saved.stage, "sign_in");
  } finally {
    receipt.cleanup();
  }
});

test("writeRedactedE2eReceipt writes a scrubbed receipt under 1 MiB", () => {
  const receipt = tempReceipt();
  try {
    writeRedactedE2eReceipt(receipt.path, {
      stage: "sign_in",
      status: "passed",
      detail: "Bearer fixture-token-value",
    });
    const body = readFileSync(receipt.path, "utf8");
    assert.equal(body.includes("fixture-token-value"), false);
    assert.match(body, /redacted/i);
    assert.ok(Buffer.byteLength(body, "utf8") < 1024 * 1024);
  } finally {
    receipt.cleanup();
  }
});

test("writeRedactedE2eReceipt rejects an oversized receipt", () => {
  const receipt = tempReceipt();
  try {
    assert.throws(
      () => writeRedactedE2eReceipt(receipt.path, { blob: "x".repeat(1024 * 1024) }),
      /1 MiB|oversized|too large/i,
    );
    assert.equal(existsSync(receipt.path), false);
  } finally {
    receipt.cleanup();
  }
});

test("writeRedactedE2eReceipt rejects an undefined payload and replaces the file atomically", () => {
  const receipt = tempReceipt();
  try {
    assert.throws(() => writeRedactedE2eReceipt(receipt.path, undefined), /payload/);
    assert.equal(existsSync(receipt.path), false);
    writeRedactedE2eReceipt(receipt.path, { stage: "sign_in", status: "passed" });
    const first = readFileSync(receipt.path);
    if (process.platform !== "win32") {
      assert.equal(statSync(receipt.path).mode & 0o777, 0o600);
    }
    assert.throws(() => writeRedactedE2eReceipt(receipt.path, undefined), /payload/);
    assert.equal(readFileSync(receipt.path).equals(first), true);
    assert.throws(
      () => writeRedactedE2eReceipt(receipt.path, { blob: "x".repeat(1024 * 1024) }),
      /oversized|1 MiB/,
    );
    assert.equal(readFileSync(receipt.path).equals(first), true);
    const leftovers = readdirSync(receipt.root).filter((name) => name.endsWith(".tmp"));
    assert.deepEqual(leftovers, []);
  } finally {
    receipt.cleanup();
  }
});

test("pressPhoneIcon puts Home's notice away before it presses the icon, and only when there is one", async () => {
  const pressed = async (shown, goes = false) => {
    const did = [];
    const at = (name) => ({
      first: () => at(name),
      locator: (inner) => at(inner),
      isVisible: async () => shown,
      waitFor: async ({ state }) => did.push(`${name} is ${state}`),
      click: async () => {
        // The browser tool waits for a button that does not show, until its time is over.
        if (goes && name === "#home-notification-dismiss") throw new Error(`${name} is not visible`);
        did.push(`press ${name}`);
      },
      dispatchEvent: async (event) => did.push(event === "click" ? `press ${name}` : event),
    });
    await pressPhoneIcon({ locator: at }, "people", { timeout: 1, state: "visible" });
    return did;
  };
  const icon = 'press #phone-home .phone-home-app[data-target="people"]';
  assert.deepEqual(await pressed(true), ["press #home-notification-dismiss", "#home-notification-toast is hidden", icon]);
  assert.deepEqual(await pressed(false), [icon]);
  // It went by itself after the look.
  assert.deepEqual(await pressed(true, true), await pressed(true));
});
