import assert from "node:assert/strict";
import test from "node:test";

import { createLibraryActions } from "./actions.js";
import { createLibraryRuntime } from "./api.js";
import { decimalIntegerToHexQuantity, isSharingBroken } from "./model.js";

function makeActions(overrides = {}) {
  return createLibraryActions({
    clearSelection() {},
    closeSelf() {},
    confirmDestructive: async () => true,
    confirmPublish: async () => true,
    currentFolderReadOnly: () => false,
    deliverToTarget: () => false,
    documentsApi: async () => ({}),
    downloadObjectRaw: async () => ({ blob: new Blob([]), filename: "item.bin" }),
    loadCurrentFolder: async () => {},
    loadRoots: async () => {},
    navigate: async () => {},
    offerDownload: async () => false,
    openTarget: () => false,
    previewObject: async () => {},
    providerApi: {},
    renderUploads() {},
    selectedObjects: () => [],
    setStatus() {},
    setUploadProgress() {},
    showMenuForObject() {},
    showObjectStatus() {},
    showProtectAndListDialog: async () => false,
    showProperties() {},
    showPublishedLink() {},
    showSharedAccessReceipt() {},
    startCreateObject() {},
    state: {},
    uploadObject: async () => {},
    writeResourceIdentifier: async () => {},
    writeResourceUri: async () => {},
    ...overrides,
  });
}

test("Library routes identifiers and resource URIs through distinct closed writers", async () => {
  const identifiers = [];
  const uris = [];
  const statuses = [];
  const actions = makeActions({
    setStatus(status) {
      statuses.push(status);
    },
    async writeResourceIdentifier(value) {
      identifiers.push(value);
    },
    async writeResourceUri(value) {
      uris.push(value);
    },
  });

  await actions.copyText(
    "bafkreihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku",
    "content CID",
    "resource.identifier",
  );
  await actions.copyText(
    "localhost://Users/smoke/Documents/Guide.md",
    "object URI",
    "resource.uri",
  );

  assert.deepEqual(identifiers, [
    "bafkreihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku",
  ]);
  assert.deepEqual(uris, [
    "localhost://Users/smoke/Documents/Guide.md",
  ]);
  assert.deepEqual(statuses, [
    "Copied.",
    "Copied.",
  ]);
  await assert.rejects(
    actions.copyText("arbitrary text", "value", "browser.text"),
    /purpose is denied/,
  );
});

test("Unpublish takes back the document that an earlier Documents published", async () => {
  const asked = [];
  const statuses = [];
  const refusal = new Error("Publishing is unavailable on this device.");
  let refuse = false;
  const actions = makeActions({
    async documentsApi(op, payload) {
      asked.push([op, payload]);
      if (refuse) throw refusal;
    },
    setStatus: (status) => statuses.push(status),
  });
  const file = { name: "notes.md", published_document: "did:key:notes" };
  await actions.unpublishDocument(file);
  assert.deepEqual(asked, [["unpublish", { doc_did: "did:key:notes" }]]);
  assert.equal(statuses.at(-1), "Unpublished notes.md. Copies others downloaded stay with them.");
  refuse = true;
  statuses.length = 0;
  await assert.rejects(actions.unpublishDocument(file), refusal);
  assert.deepEqual(statuses, ["Unpublishing notes.md..."]);
});

test("Library opens each protected item in the viewer for its kind with mint_id only", async () => {
  const cases = [
    ["localhost://Library/movie.mp4", "movie.mp4", "video/mp4", "elacity-player"],
    ["localhost://Library/song.mp3", "song.mp3", "audio/mpeg", "elacity-player"],
    ["localhost://Library/report.pdf", "report.pdf", "application/pdf", "elacity-reader"],
    ["localhost://Library/photo.png", "photo.png", "image/png", "elacity-reader"],
    ["localhost://Library/book.epub", "book.epub", "application/epub+zip", "elacity-reader"],
    [
      "localhost://Library/issue.cbz",
      "issue.cbz",
      "application/vnd.comicbook+zip",
      "elacity-reader",
    ],
  ];

  for (const [uri, name, mime, expectedViewer] of cases) {
    const launches = [];
    const previews = [];
    const actions = makeActions({
      openTarget(target, query) {
        launches.push({ target, query });
        return true;
      },
      async previewObject(object) {
        previews.push(object.uri);
      },
    });

    await actions.openObject({
      uri,
      name,
      mime,
      metadata: {
        protected_content: {
          schema: "elastos.library.protected-content-identity/v1",
          mint_id: "ab".repeat(32),
        },
      },
    });

    assert.deepEqual(
      launches,
      [{ target: expectedViewer, query: { mint_id: "ab".repeat(32) } }],
      mime,
    );
    assert.deepEqual(previews, [], mime);
  }
});

test("Library opens a protected archive in the reader instead of the archive viewer", async () => {
  const launches = [];
  const actions = makeActions({
    openTarget(target, query) {
      launches.push({ target, query });
      return true;
    },
  });

  await actions.openObject({
    uri: "localhost://Library/bundle.zip",
    name: "bundle.zip",
    mime: "application/zip",
    metadata: {
      archive_support: { family: "zip" },
      protected_content: {
        schema: "elastos.library.protected-content-identity/v1",
        mint_id: "cd".repeat(32),
      },
    },
  });

  assert.deepEqual(launches, [
    {
      target: "elacity-reader",
      query: { mint_id: "cd".repeat(32) },
    },
  ]);
});

test("Library keeps ordinary video preview behavior", async () => {
  const launches = [];
  const previews = [];
  const actions = makeActions({
    openTarget(target, query) {
      launches.push({ target, query });
      return true;
    },
    async previewObject(object) {
      previews.push(object.uri);
    },
  });

  await actions.openObject({
    uri: "localhost://Library/movie.mp4",
    name: "movie.mp4",
    mime: "video/mp4",
  });

  assert.deepEqual(launches, []);
  assert.deepEqual(previews, ["localhost://Library/movie.mp4"]);
});

test("Library shows a text that is too long for Documents itself", async () => {
  const opened = [];
  const actions = makeActions({
    openTarget(target) {
      opened.push(target);
      return true;
    },
    async previewObject(object) {
      opened.push(`preview ${object.name}`);
    },
  });
  for (const [name, size] of [["short.txt", 16 * 1024], ["long.txt", 16 * 1024 + 1]]) {
    await actions.openObject({
      uri: `localhost://Users/test/Documents/${name}`,
      name,
      size,
      mime: "text/plain",
      viewers: [{ id: "documents", name: "Documents" }],
    });
  }
  assert.deepEqual(opened, ["documents", "preview long.txt"]);
});

test("Library fails closed on a malformed protected content mint_id", async () => {
  const launches = [];
  const previews = [];
  const statuses = [];
  const actions = makeActions({
    openTarget(target, query) {
      launches.push({ target, query });
      return true;
    },
    async previewObject(object) {
      previews.push(object.uri);
    },
    setStatus(status) {
      statuses.push(status);
    },
  });

  for (const [uri, name, mime] of [
    ["localhost://Library/movie.mp4", "movie.mp4", "video/mp4"],
    ["localhost://Library/report.pdf", "report.pdf", "application/pdf"],
  ]) {
    await actions.openObject({
      uri,
      name,
      mime,
      metadata: {
        protected_content: {
          schema: "elastos.library.protected-content-identity/v1",
          mint_id: "ABC123",
        },
      },
    });
  }

  assert.deepEqual(launches, []);
  assert.deepEqual(previews, []);
  assert.deepEqual(statuses, [
    "Protected content is unavailable.",
    "Protected content is unavailable.",
  ]);
});

test("Library converts positive decimal integers to canonical hex quantities", () => {
  assert.equal(decimalIntegerToHexQuantity("1"), "0x1");
  assert.equal(decimalIntegerToHexQuantity("15"), "0xf");
  assert.equal(decimalIntegerToHexQuantity("00016"), "0x10");
  assert.equal(
    decimalIntegerToHexQuantity("18446744073709551616"),
    "0x10000000000000000",
  );
  assert.equal(
    decimalIntegerToHexQuantity("115792089237316195423570985008687907853269984665640564039457584007913129639935"),
    "0xffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
  );
  assert.throws(() => decimalIntegerToHexQuantity("0"), /1 to 2\^256-1|positive whole number/);
  assert.throws(() => decimalIntegerToHexQuantity("-1"), /positive whole number/);
  assert.throws(() => decimalIntegerToHexQuantity("1.5"), /positive whole number/);
  assert.throws(() => decimalIntegerToHexQuantity(""), /positive whole number/);
  assert.throws(
    () => decimalIntegerToHexQuantity("115792089237316195423570985008687907853269984665640564039457584007913129639936"),
    /1 to 2\^256-1/,
  );
});

test("Library protect and list sends the exact runtime custody publish shape", async () => {
  const requests = [];
  const statuses = [];
  const reloads = [];
  const actions = makeActions({
    async loadCurrentFolder() {
      reloads.push("reload");
    },
    async providerApi(op, payload) {
      requests.push({ op, payload });
      return { object: { uri: payload.uri } };
    },
    setStatus(status) {
      statuses.push(status);
    },
    async showProtectAndListDialog() {
      return {
        copies: "2",
        price: "1000000000000000000",
      };
    },
  });

  await actions.protectAndListObject({
    uri: "localhost://Users/test/Videos/movie.mp4",
    revision: "rev:movie",
    name: "movie.mp4",
    mime: "video/mp4",
    capabilities: ["publish", "protect"],
  });

  assert.deepEqual(requests, [
    {
      op: "publish",
      payload: {
        uri: "localhost://Users/test/Videos/movie.mp4",
        if_revision: "rev:movie",
        protection: {
          mode: "runtime_custody",
          copies: "0x2",
          price: "0xde0b6b3a7640000",
        },
      },
    },
  ]);
  assert.deepEqual(statuses, [
    "Protecting movie.mp4 as 2 copies at 1000000000000000000 base units...",
    "Protected and listed movie.mp4.",
  ]);
  assert.deepEqual(reloads, ["reload"]);
});

test("Library protect and list accepts non-media files", async () => {
  const cases = [
    ["report.pdf", "application/pdf"],
    ["photo.png", "image/png"],
    ["book.epub", "application/epub+zip"],
    ["issue.cbz", "application/vnd.comicbook+zip"],
  ];

  for (const [name, mime] of cases) {
    const requests = [];
    const actions = makeActions({
      async providerApi(op, payload) {
        requests.push({ op, payload });
        return { object: { uri: payload.uri } };
      },
      async showProtectAndListDialog() {
        return { copies: "1", price: "5" };
      },
    });

    await actions.protectAndListObject({
      uri: `localhost://Users/test/Documents/${name}`,
      revision: `rev:${name}`,
      name,
      mime,
      capabilities: ["publish", "protect"],
    });

    assert.deepEqual(
      requests,
      [
        {
          op: "publish",
          payload: {
            uri: `localhost://Users/test/Documents/${name}`,
            if_revision: `rev:${name}`,
            protection: { mode: "runtime_custody", copies: "0x1", price: "0x5" },
          },
        },
      ],
      mime,
    );
  }
});

test("Library opens a published file from its local copy", async () => {
  const launches = [];
  const actions = makeActions({
    openTarget(target, query) {
      launches.push({ target, query });
      return true;
    },
  });

  await actions.openObject({
    uri: "localhost://Users/test/Documents/guide.md",
    name: "guide.md",
    mime: "text/markdown",
    published: true,
    published_cid: "bafkreihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku",
    viewers: [{ id: "documents", label: "Documents" }],
  });

  assert.deepEqual(launches, [
    {
      target: "documents",
      query: {
        objectUri: "localhost://Users/test/Documents/guide.md",
        uri: "localhost://Users/test/Documents/guide.md",
        name: "guide.md",
        mime: "text/markdown",
      },
    },
  ]);
});

test("Library offers a PDF with no viewer as a download, never as a preview or Documents", async () => {
  const offers = [];
  const previews = [];
  const launches = [];
  const downloads = [];
  const statuses = [];
  const clicks = [];
  const previousDocument = globalThis.document;
  globalThis.document = {
    body: { appendChild() {} },
    createElement: () => ({ click() { clicks.push(this.download); }, remove() {} }),
  };
  try {
    const pdf = {
      uri: "localhost://Users/test/Documents/letter.pdf",
      name: "letter.pdf",
      mime: "application/pdf",
      capabilities: ["open", "read", "download"],
    };
    for (const accept of [false, true]) {
      const actions = makeActions({
        async downloadObjectRaw(payload) {
          downloads.push(payload.uri);
          return { blob: new Blob(["%PDF-1.4"]), filename: "letter.pdf" };
        },
        async offerDownload(object) {
          offers.push(object.uri);
          return accept;
        },
        openTarget(target) {
          launches.push(target);
          return true;
        },
        async previewObject(object) {
          previews.push(object.uri);
        },
        setStatus(status) {
          statuses.push(status);
        },
      });
      await actions.openObject(pdf);
    }
  } finally {
    globalThis.document = previousDocument;
  }
  assert.deepEqual(offers, [
    "localhost://Users/test/Documents/letter.pdf",
    "localhost://Users/test/Documents/letter.pdf",
  ]);
  assert.deepEqual(previews, []);
  assert.deepEqual(launches, []);
  assert.deepEqual(downloads, ["localhost://Users/test/Documents/letter.pdf"]);
  assert.deepEqual(clicks, ["letter.pdf"]);
  assert.deepEqual(statuses, ["Downloaded letter.pdf."]);
});

test("Library protect and list ignores ineligible objects", async () => {
  const requests = [];
  const dialogCalls = [];
  const actions = makeActions({
    async providerApi(op, payload) {
      requests.push({ op, payload });
      return {};
    },
    async showProtectAndListDialog(object) {
      dialogCalls.push(object?.uri || "");
      return { copies: "1", price: "1" };
    },
  });

  const cases = [
    {
      uri: "localhost://Users/test/Documents/folder",
      kind: "directory",
      name: "folder",
      mime: "inode/directory",
      capabilities: ["publish"],
    },
    {
      uri: "localhost://Users/test/Documents/notes.xyz",
      kind: "file",
      name: "notes.xyz",
      mime: "application/octet-stream",
      capabilities: ["publish"],
    },
    {
      uri: "localhost://WebSpaces/Cloud/movie.mp4",
      kind: "file",
      name: "movie.mp4",
      mime: "video/mp4",
      capabilities: ["publish"],
    },
    {
      uri: "localhost://Users/test/.Trash/movie.mp4",
      kind: "file",
      name: "movie.mp4",
      mime: "video/mp4",
      capabilities: ["publish"],
    },
    {
      uri: "localhost://Users/test/Documents/locked.mp4",
      kind: "file",
      name: "locked.mp4",
      mime: "video/mp4",
      capabilities: ["publish"],
      metadata: { readonly: true },
    },
    {
      uri: "localhost://Users/test/Documents/published.mp4",
      kind: "file",
      name: "published.mp4",
      mime: "video/mp4",
      capabilities: ["publish"],
      published: true,
    },
    {
      uri: "localhost://Users/test/Documents/protected.mp4",
      kind: "file",
      name: "protected.mp4",
      mime: "video/mp4",
      capabilities: ["publish"],
      metadata: { protected_content: { schema: "elastos.library.protected-content-identity/v1" } },
    },
    {
      uri: "localhost://Users/test/Documents/missing-capability.mp4",
      kind: "file",
      name: "missing-capability.mp4",
      mime: "video/mp4",
    },
    {
      uri: "localhost://Users/test/Documents/protection-not-released.mp4",
      kind: "file",
      name: "protection-not-released.mp4",
      mime: "video/mp4",
      capabilities: ["publish"],
    },
  ];

  for (const object of cases) {
    await actions.protectAndListObject(object);
  }

  assert.deepEqual(dialogCalls, []);
  assert.deepEqual(requests, []);
});

test("Library renders pending, denied, unavailable, and failed protection states", async () => {
  const cases = [
    ["Runtime custody creator mint is pending exact Wallet or Chain settlement", "Protection for movie.mp4 is pending approval or confirmation."],
    ["Runtime custody creator mint was denied", "Protection for movie.mp4 was denied."],
    ["Runtime custody composition is unavailable", "Protection for movie.mp4 is unavailable."],
    ["unexpected failure", "Protection for movie.mp4 failed."],
    ["record", "Home could not read the previous publication. Save a copy under a new name to share it.", "copy_record_unreadable"],
    ["save", "Home could not save the previous stored copy record.", "copy_record_failed"],
  ];

  for (const [message, expected, code] of cases) {
    const statuses = [];
    const reloads = [];
    const actions = makeActions({
      async loadCurrentFolder() {
        reloads.push("reload");
      },
      async providerApi() {
        throw Object.assign(new Error(message), { code });
      },
      setStatus(status) {
        statuses.push(status);
      },
      async showProtectAndListDialog() {
        return { copies: "1", price: "5" };
      },
    });

    await actions.protectAndListObject({
      uri: "localhost://Users/test/Videos/movie.mp4",
      revision: "rev:movie",
      name: "movie.mp4",
      mime: "video/mp4",
      capabilities: ["publish", "protect"],
    });

    assert.equal(statuses.at(-1), expected);
    assert.deepEqual(reloads, []);
  }
});

test("Library coalesces repeated protect and list clicks for one object", async () => {
  const requests = [];
  const statuses = [];
  const reloads = [];
  let releaseRequest;
  const requestPending = new Promise((resolve) => {
    releaseRequest = resolve;
  });
  let dialogCalls = 0;
  const actions = makeActions({
    async loadCurrentFolder() {
      reloads.push("reload");
    },
    async providerApi(op, payload) {
      requests.push({ op, payload });
      return requestPending;
    },
    setStatus(status) {
      statuses.push(status);
    },
    async showProtectAndListDialog() {
      dialogCalls += 1;
      return { copies: "1", price: "5" };
    },
  });
  const object = {
    uri: "localhost://Users/test/Videos/movie.mp4",
    revision: "rev:movie",
    name: "movie.mp4",
    mime: "video/mp4",
    capabilities: ["publish", "protect"],
  };

  const first = actions.protectAndListObject(object);
  await Promise.resolve();
  const second = actions.protectAndListObject(object);
  await Promise.resolve();

  assert.equal(dialogCalls, 1);
  assert.equal(requests.length, 1);
  assert(statuses.includes("Protection for movie.mp4 is already in progress."));

  releaseRequest({ object: { uri: object.uri } });
  await Promise.all([first, second]);
  assert.equal(requests.length, 1);
  assert.deepEqual(reloads, ["reload"]);
  assert.equal(statuses.at(-1), "Protected and listed movie.mp4.");
});

const DOCS = "localhost://Users/test/Documents";

function file(name, extra = {}) {
  return {
    uri: `${DOCS}/${name}`,
    name,
    kind: "file",
    revision: `rev:${name}`,
    capabilities: ["publish", "unpublish", "download"],
    ...extra,
  };
}

function publishHarness({ confirm = true, failures = {}, clipboardFails = false, selection = [] } = {}) {
  const requests = [];
  const statuses = [];
  const confirmations = [];
  const linkDialogs = [];
  const clipboard = [];
  const actions = makeActions({
    async confirmPublish(request) {
      confirmations.push(request);
      return confirm;
    },
    async providerApi(op, payload) {
      requests.push({ op, payload });
      const failure = failures[payload.uri];
      if (failure) {
        const { code, reason } = typeof failure === "string" ? { code: failure } : failure;
        throw Object.assign(new Error(`provider said ${code}`), { code, reason });
      }
      return { uri: "elastos://bafkreipublished" };
    },
    // A folder reload writes its own status, as Library's does.
    async loadCurrentFolder() {
      statuses.push("3 items");
    },
    selectedObjects: () => selection,
    setStatus(status) {
      statuses.push(status);
    },
    showPublishedLink(request) {
      linkDialogs.push(request);
    },
    async writeResourceUri(value) {
      if (clipboardFails) throw new Error("Clipboard write was denied.");
      clipboard.push(value);
    },
  });
  return { actions, clipboard, confirmations, linkDialogs, requests, statuses };
}

test("Library Publish asks once and sends nothing when cancelled", async () => {
  const one = publishHarness({ confirm: false });
  await one.actions.publishObject(file("Guide.md"));
  assert.equal(one.confirmations.length, 1);
  assert.deepEqual(one.confirmations[0].files.map((object) => object.name), ["Guide.md"]);
  assert.deepEqual(one.requests, []);

  const many = publishHarness({ confirm: false, selection: [file("A.md"), file("B.md")] });
  await many.actions.publishSelectedObjects();
  assert.equal(many.confirmations.length, 1);
  assert.deepEqual(many.requests, []);
});

test("Library Publish sends the plain publish shape after one confirmation", async () => {
  const harness = publishHarness();
  await harness.actions.publishObject(file("Guide.md"));
  assert.deepEqual(harness.requests, [
    { op: "publish", payload: { uri: `${DOCS}/Guide.md`, if_revision: "rev:Guide.md" } },
  ]);
  assert.equal(harness.statuses.at(-1), "Shared Guide.md with your contacts.");
});

test("Library Publish Selected lists eligible files and leaves folders and published files out", async () => {
  const folder = { uri: `${DOCS}/Projects`, name: "Projects", kind: "directory", capabilities: ["publish"] };
  const published = file("Shared.md", { published: true, published_cid: "bafkreishared" });
  const harness = publishHarness({ selection: [file("A.md"), folder, published, file("B.md")] });
  await harness.actions.publishSelectedObjects();
  assert.equal(harness.confirmations.length, 1);
  assert.deepEqual(harness.confirmations[0].files.map((object) => object.name), ["A.md", "B.md"]);
  assert.deepEqual(harness.confirmations[0].excluded.map((object) => object.name), ["Projects", "Shared.md"]);
  assert.deepEqual(harness.requests.map(({ payload }) => payload.uri), [`${DOCS}/A.md`, `${DOCS}/B.md`]);
  assert.equal(harness.statuses.at(-1), "Shared 2 files with your contacts.");
});

test("Library Publish Selected with only folders asks nothing and says why", async () => {
  const folder = { uri: `${DOCS}/Projects`, name: "Projects", kind: "directory" };
  const harness = publishHarness({ selection: [folder] });
  await harness.actions.publishSelectedObjects();
  assert.deepEqual(harness.confirmations, []);
  assert.deepEqual(harness.requests, []);
  assert.equal(harness.statuses.at(-1), "Select files to share. Folders can't be shared.");
});

test("Library Publish Selected reports partial success in plain words", async () => {
  const harness = publishHarness({
    selection: [file("A.md"), file("Empty.md"), file("C.md")],
    failures: { [`${DOCS}/Empty.md`]: "empty_file" },
  });
  await harness.actions.publishSelectedObjects();
  assert.equal(harness.requests.length, 3);
  assert.equal(harness.statuses.at(-1), "Shared 2 of 3 files. Empty.md: Empty files can't be shared.",
    "the result must stay visible after the folder reloads");

  const two = publishHarness({
    selection: [file("A.md"), file("Big.bin"), file("Old.md")],
    failures: { [`${DOCS}/Big.bin`]: "too_large", [`${DOCS}/Old.md`]: "stale_revision" },
  });
  await two.actions.publishSelectedObjects();
  assert.equal(
    two.statuses.at(-1),
    "Shared 1 of 3 files. Big.bin: This file is too large to share. Files up to 8 MiB can be shared. Old.md: This file changed. Refresh Library and try again.",
  );
});

test("Library Publish maps each error code to plain words", async () => {
  const expected = {
    empty_file: "Empty files can't be shared.",
    too_large: "This file is too large to share. Files up to 8 MiB can be shared.",
    stale_revision: "This file changed. Refresh Library and try again.",
    unsupported: "This file can't be shared from here.",
    unavailable: "Sharing isn't available right now. Try again.",
    changed_since_publish: "This file changed after you shared it. Stop sharing it first, then share it again.",
    copy_record_unreadable: "Home could not read the previous publication. Save a copy under a new name to share it.",
    library_error: "Guide.md could not be shared. Try again.",
  };
  for (const [code, text] of Object.entries(expected)) {
    const harness = publishHarness({ failures: { [`${DOCS}/Guide.md`]: code } });
    await harness.actions.publishObject(file("Guide.md"));
    assert.equal(harness.statuses.at(-1), text, code);
  }
  for (const [reason, text] of [
    ["folder", "Folders can't be shared."],
    ["protected", "Protected files can't be shared."],
    ["symlink", "This file can't be shared from here."],
  ]) {
    const harness = publishHarness({ failures: { [`${DOCS}/Guide.md`]: { code: "unsupported", reason } } });
    await harness.actions.publishObject(file("Guide.md"));
    assert.equal(harness.statuses.at(-1), text, reason);
  }
  const ok = publishHarness();
  await ok.actions.publishObject(file("Guide.md"));
  assert.equal(ok.statuses.at(-1), "Shared Guide.md with your contacts.", "success must stay visible after the folder reloads");
});

test("Library Copy Link copies the recorded publication, never the current file CID", async () => {
  const harness = publishHarness();
  await harness.actions.copyPublishedLink(file("Guide.md", {
    published: true,
    published_cid: "bafkreirecorded",
    content_cid: "bafkreicurrentbytes",
  }));
  assert.deepEqual(harness.clipboard, ["elastos://bafkreirecorded"]);
  assert.deepEqual(harness.linkDialogs, []);
  assert.equal(harness.statuses.at(-1), "Copied the link to Guide.md.");
});

test("Library Copy Link shows the link as selectable text when the clipboard fails", async () => {
  const harness = publishHarness({ clipboardFails: true });
  await harness.actions.copyPublishedLink(file("Guide.md", { published: true, published_cid: "bafkreirecorded" }));
  assert.deepEqual(harness.linkDialogs, [{ name: "Guide.md", link: "elastos://bafkreirecorded" }]);
  assert.equal(harness.statuses.at(-1), "Copying didn't work. Select the link to copy it.");
});

test("Library gives Chat the file's address and revision, and Browser the file's bytes", async () => {
  const deliveries = [];
  const downloads = [];
  const harness = (returnTarget) => makeActions({
    closeSelf() {},
    async deliverToTarget(target, payload) {
      deliveries.push({ target, payload });
      return true;
    },
    async downloadObjectRaw({ uri }) {
      downloads.push(uri);
      return { blob: new Blob(["hello"], { type: "text/plain" }), filename: "Note.txt" };
    },
    state: { mode: "attach", returnTarget },
  });
  const note = file("Note.txt", { mime: "text/plain", size: 5 });
  await harness("chat-room").attachObject(note);
  const chat = deliveries.at(-1);
  assert.equal(chat.target, "chat-room");
  assert.equal(chat.payload.type, "chat-room:attach-library-item");
  assert.equal(chat.payload.objectUri, `${DOCS}/Note.txt`);
  assert.equal(chat.payload.revision, "rev:Note.txt");
  assert.equal(chat.payload.fileName, "Note.txt");
  assert.equal(chat.payload.sizeBytes, 5);

  const big = file("Big.bin", { size: 8 * 1024 * 1024 + 1 });
  await harness("chat-room").attachObject(big);
  assert.deepEqual(downloads, [`${DOCS}/Note.txt`], "Library must not read a file over Chat's limit");
  assert.equal(deliveries.at(-1).payload.blob, undefined);
  assert.equal(deliveries.at(-1).payload.sizeBytes, 8 * 1024 * 1024 + 1);

  await harness("browser").attachObject(note);
  const browser = deliveries.at(-1);
  assert.equal(browser.payload.type, "browser:file-picker-selection");
  assert.equal(await browser.payload.blob.text(), "hello");
  assert.equal(browser.payload.revision, undefined);
});

test("Library saves a download under the name it shows", async (t) => {
  const saved = [];
  let disposition = "";
  const put = (name, value) => {
    const before = Object.getOwnPropertyDescriptor(globalThis, name);
    Object.defineProperty(globalThis, name, { value, configurable: true, writable: true });
    t.after(() => (before ? Object.defineProperty(globalThis, name, before) : delete globalThis[name]));
  };
  put("window", { location: { search: "", origin: "https://home.test" } });
  put("document", {
    body: { appendChild() {} },
    createElement: () => ({ click() { saved.push(this.download); }, remove() {} }),
  });
  put("fetch", async () => new Response("bytes", { headers: { "content-disposition": disposition } }));
  const { downloadObjectRaw } = createLibraryRuntime({ getHomeToken: () => "test" });
  const actions = makeActions({ downloadObjectRaw });

  for (const name of ["Rechnung März.pdf", "Отчёт 2026.pdf", "写真.jpg", "🌅 sea.jpg"]) {
    // Also when the answer has only the plain name.
    disposition = 'attachment; filename="_____ 2026.pdf"';
    await actions.downloadObject(file(name));
    assert.equal(saved.at(-1), name);
    disposition = `attachment; filename="____.tar.gz"; filename*=UTF-8''${encodeURIComponent(`${name}.tar.gz`)}`;
    await actions.downloadObject(file(name, { kind: "directory" }));
    assert.equal(saved.at(-1), `${name}.tar.gz`);
    disposition = disposition.replaceAll("tar.gz", "zip");
    await actions.downloadObjectAsZip(file(name, { kind: "directory" }));
    assert.equal(saved.at(-1), `${name}.zip`);
  }
  disposition = `attachment; filename="Letter.zip"; filename*=UTF-8''%E0%A4%A`;
  await actions.downloadObjectAsZip(file("Letter", { kind: "directory" }));
  assert.equal(saved.at(-1), "Letter.zip");
});

test("Library treats only a failed last repair as broken sharing", () => {
  const shared = (availability) => file("Guide.md", { published: true, published_cid: "bafkreirecorded", availability });
  assert.equal(isSharingBroken(shared("local_pinned")), false);
  assert.equal(isSharingBroken(shared("unknown")), false);
  assert.equal(isSharingBroken(shared("repair_needed")), true);
  assert.equal(isSharingBroken(shared({ status: "repair_needed" })), true);
  assert.equal(isSharingBroken(file("Guide.md", { availability: "repair_needed" })), false);
});

test("Library Share again runs the repair and says whether the file is shared again", async () => {
  for (const [repairStatus, expected] of [
    ["local_pinned", "Guide.md is shared again."],
    ["repair_needed", "Guide.md couldn't be shared again. Try again later."],
  ]) {
    const ops = [];
    const statuses = [];
    const actions = makeActions({
      async providerApi(op) {
        ops.push(op);
        return { availability: { status: repairStatus } };
      },
      setStatus(status) {
        statuses.push(status);
      },
    });
    await actions.shareAgain(file("Guide.md", { published: true, published_cid: "bafkreirecorded", availability: "repair_needed" }));
    assert.deepEqual(ops, ["repair"], repairStatus);
    assert.equal(statuses.at(-1), expected, repairStatus);
  }
});

test("Library reads a shared file with this Home's token", async () => {
  const requests = [];
  const originalFetch = globalThis.fetch;
  const originalDocument = globalThis.document;
  const originalUrl = globalThis.URL;
  globalThis.fetch = async (url, init) => {
    requests.push({ url, init });
    return new Response("hello");
  };
  globalThis.document = { createElement: () => ({ click() {}, remove() {} }), body: { appendChild() {} } };
  globalThis.URL = Object.assign(class extends originalUrl {}, { createObjectURL: () => "blob:x", revokeObjectURL() {} });
  try {
    await makeActions({ state: { homeToken: "home-token" } }).downloadSharedFile("bafkreishared", "notes.txt");
  } finally {
    globalThis.fetch = originalFetch;
    globalThis.document = originalDocument;
    globalThis.URL = originalUrl;
  }
  assert.equal(requests[0].url, "/content/bafkreishared");
  assert.equal(requests[0].init.headers["x-elastos-home-token"], "home-token");
});

test("Library access queries read legacy and v1 launch payloads with strict version selection", async () => {
  const encode = (value) => Buffer.from(JSON.stringify(value)).toString("base64url");
  const payload = { principal_id: "person:test" };
  const legacy = { payload };
  const v1 = { v: 1, payload_b64: encode(payload) };
  for (const [envelope, accepted] of [
    [legacy, true],
    [v1, true],
    [{ ...legacy, v: 1 }, false],
    [{ ...legacy, v: null }, false],
    [{ ...v1, v: 2 }, false],
  ]) {
    const calls = [];
    const actions = makeActions({
      state: { homeToken: encode(envelope) },
      providerApi: async (method, args) => { calls.push({ method, args }); return {}; },
    });
    await actions.checkMyAccess({ name: "test", uri: "localhost://test" });
    assert.deepEqual(calls, accepted ? [{
      method: "shared_access", args: { uri: "localhost://test", recipient: "person:test" },
    }] : []);
  }
});

test("Unpublish explains a kept stored copy after refresh for one file and a selection", async () => {
  const file = { name: "Road map: 🌙", uri: "localhost://Documents/map", revision: "v1",
    published: true, capabilities: ["unpublish"] };
  const note = "Home kept the stored copy because another item uses it.";
  let status;
  const actions = makeActions({
    selectedObjects: () => [file],
    setStatus: text => { status = text; },
    loadCurrentFolder: async () => { status = "Ready."; },
    async providerApi(op, body) {
      assert.equal(op, "unpublish");
      assert.deepEqual(body, { uri: file.uri, if_revision: "v1" });
      return { availability: { note } };
    },
  });
  await actions.unpublishObject(file);
  assert.equal(status, "Stopped sharing Road map: 🌙. " + note + " Copies others downloaded stay with them.");
  await actions.unpublishSelectedObjects();
  assert.equal(status, "Stopped sharing 1 item. " + note + " Copies others downloaded stay with them.");
});

test("Unpublish keeps individual and mixed results when the folder cannot reload", async () => {
  const plain = { name: "Road map: 🌙", uri: "localhost://Documents/map", published: true, capabilities: ["unpublish"] };
  const protectedFile = { ...plain, uri: "localhost://Documents/book" };
  const note = "Home deleted the stored copy.";
  let status;
  let selection;
  const actions = makeActions({
    selectedObjects: () => selection,
    setStatus: text => { status = text; },
    loadCurrentFolder: async () => { status = "Reloading"; throw new Error("refresh failed"); },
    providerApi: async (_, { uri }) => uri === plain.uri ? { availability: { note } } : {},
  });
  await assert.rejects(actions.unpublishObject(plain), /refresh failed/);
  assert.equal(status, "Stopped sharing Road map: 🌙. Home deleted the stored copy. Copies others downloaded stay with them.");
  for (selection of [[plain, protectedFile], [protectedFile, plain]]) {
    await assert.rejects(actions.unpublishSelectedObjects(), /refresh failed/);
    assert.equal(status, "Stopped sharing 2 items. Home could not confirm deletion for every item. Copies others downloaded stay with them.");
  }
});

test("Unpublish distinguishes confirmed mixed results from an unknown result", async () => {
  const file = (uri) => ({ uri, published: true, capabilities: ["unpublish"] });
  const deleted = "Home deleted the stored copy.";
  const kept = "Home kept the stored copy because another item uses it.";
  let status;
  for (const notes of [[deleted, kept], [kept, deleted, kept], [deleted, kept, ""]]) {
    const actions = makeActions({
      selectedObjects: () => notes.map((_, i) => file(`localhost://Documents/${i}`)),
      setStatus: text => { status = text; },
      providerApi: async (_, { uri }) => ({ availability: { note: notes[uri.split("/").at(-1)] } }),
    });
    await actions.unpublishSelectedObjects();
    const result = notes.includes("") ? "Home could not confirm deletion for every item." : "Home deleted some stored copies and kept others because another item uses them.";
    assert.equal(status, `Stopped sharing ${notes.length} items. ${result} Copies others downloaded stay with them.`);
  }
});

test("Unpublish says when an older copy of a file stays, for one file and for several", async () => {
  const older = "An older copy of this file stays on this computer.";
  const deleted = "Home deleted the stored copy.";
  const kept = "Home kept the stored copy because another item uses it.";
  const several = "An older copy of at least one of these files stays on this computer.";
  const unknown = "Home could not confirm deletion for every item.";
  for (const [notes, said] of [
    [[older], older], [[older, older], several], [[older, deleted], several], [[deleted, older], several],
    [[kept, older, deleted], several], [[older, ""], unknown], [["", older], unknown],
  ]) {
    let status;
    const file = (i) => ({ name: "photo", uri: `localhost://Documents/${i}`, published: true, capabilities: ["unpublish"] });
    const actions = makeActions({
      selectedObjects: () => notes.map((_, i) => file(i)),
      setStatus: text => { status = text; },
      providerApi: async (_, { uri }) => ({ availability: { note: notes[uri.split("/").at(-1)] } }),
    });
    await actions.unpublishSelectedObjects();
    assert.equal(status, `Stopped sharing ${notes.length} item${notes.length === 1 ? "" : "s"}. ${said} Copies others downloaded stay with them.`);
    if (notes.length > 1) continue;
    await actions.unpublishObject(file(0));
    assert.equal(status, `Stopped sharing photo. ${older} Copies others downloaded stay with them.`);
  }
});

test("A link is shown and deleted, and a copy says how many links it left out", async () => {
  const statuses = [];
  const calls = [];
  const link = { uri: "localhost://Users/me/Documents/way", name: "way", kind: "link", revision: "rev:link:1", capabilities: ["rename", "move", "trash", "properties"] };
  const folder = { uri: "localhost://Users/me/Documents/album", name: "album", kind: "directory", revision: "rev:1" };
  let selected = [folder];
  const actions = makeActions({
    downloadObjectRaw: async () => assert.fail("a link was read"),
    openTarget: () => assert.fail("a link was opened"),
    providerApi: async (op, body) => {
      calls.push([op, body.uri]);
      return op === "copy" ? { links_left_out: 2 } : { links_left_behind: 1 };
    },
    selectedObjects: () => selected,
    setStatus: (status) => statuses.push(status),
    state: { clipboard: { op: "", uris: [] } },
  });

  await actions.openObject(link);
  assert.equal(statuses.pop(), "This is a link. Library does not open links. Open the file or folder where it really is.");
  await actions.trashObject(link);
  assert.equal(statuses.pop(), "Moved way to Trash. 1 link stayed in the old folder.");
  await actions.restoreObject(link);
  assert.equal(statuses.pop(), "Restored way. 1 link stayed in the old folder.");
  await actions.copySelectedObjectsTo("localhost://Users/me/Pictures");
  assert.equal(statuses.pop(), "Copied 1 item. 2 links were not copied.");
  selected = [link];
  await actions.copySelectedObjectsTo("localhost://Users/me/Pictures");
  assert.deepEqual(calls, [["trash", link.uri], ["restore", link.uri], ["copy", folder.uri]]);
});

test("A restore says that an item without a known place is in Documents", async () => {
  const shown = [];
  const item = (name, trash) => ({
    name, uri: `localhost://Users/me/.Trash/${name}`, revision: "rev:1", metadata: trash ? { trash: {} } : {},
  });
  const known = item("known.txt", true);
  const lost = item("lost.txt", false);
  // The listing says nothing of its old place, but Home knows it.
  const quiet = item("quiet.txt", false);
  let selected = [known, lost];
  const actions = makeActions({
    // A reload of the folder clears the line, so what is said comes after it.
    loadCurrentFolder: async () => shown.push(""),
    providerApi: async (_op, { uri }) => ({
      object: { uri: uri.replace(".Trash", uri === quiet.uri ? "Pictures" : "Documents") },
    }),
    selectedObjects: () => selected,
    setStatus: (status) => shown.push(status),
  });
  await actions.restoreObject(known);
  assert.equal(shown.at(-1), "Restored known.txt.");
  await actions.restoreObject(lost);
  assert.equal(shown.at(-1), "Restored lost.txt to Documents.");
  await actions.restoreObject(quiet);
  assert.equal(shown.at(-1), "Restored quiet.txt.");
  await actions.restoreSelectedObjects();
  assert.equal(shown.at(-1), "Restored 2 items, 1 of them to Documents.");
  selected = [quiet];
  await actions.restoreSelectedObjects();
  assert.equal(shown.at(-1), "Restored 1 item.");
});

test("Extract Here says when the names of a ZIP may look wrong", async () => {
  const note = "This ZIP writes its names in an older way, so some letters may look wrong.";
  for (const [answer, last] of [[{ note }, `Extracted Old.zip. ${note}`], [{ note: null }, "Extracted Old.zip."], [{}, "Extracted Old.zip."]]) {
    const statuses = [];
    const actions = makeActions({
      providerApi: async () => answer,
      loadCurrentFolder: async () => { statuses.push("Ready."); },
      setStatus: (status) => statuses.push(status),
    });
    await actions.extractArchiveObject({ uri: "localhost://Users/test/Documents/Old.zip", name: "Old.zip", revision: "1" });
    assert.equal(statuses.at(-1), last);
  }
});
