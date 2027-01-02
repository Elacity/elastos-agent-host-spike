import { custodyDeliveryLabel } from "./dialog.js";
import assert from "node:assert/strict";
import test from "node:test";

import { setFlagsFromString } from "node:v8";
import { runInNewContext } from "node:vm";

import {
  buildCreatorHandoffQuery,
  createLibraryActions,
  creatorHandoffQueryWithinHomeBounds,
  creatorHandoffUriWithinBounds,
} from "./actions.js";
import { createLibraryRuntime } from "./api.js";
// Creator makes the copies now; only it still turns their number into the chain's form.
import { decimalIntegerToHexQuantity } from "../../../../../../capsules/creator/browser/creator.js";
import { isSharingBroken } from "./model.js";
import { createLibraryPreview } from "./preview.js";

function makeActions(overrides = {}) {
  return createLibraryActions({
    clearSelection() {},
    closeSelf() {},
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
    whileAwaited(saying, work) {
      if (saying) overrides.setStatus?.(saying);
      return work();
    },
    writeResourceIdentifier: async () => {},
    writeResourceUri: async () => {},
    ...overrides,
    // As dialog.js does: the words come from Home, and without any the window closes.
    async confirmDestructive({ look, ...question }) {
      const found = look && await look().catch(() => ({}));
      if (look && !found.messageHtml) return null;
      return (overrides.confirmDestructive || (async () => true))(look ? { ...question, message: "", ...found } : question);
    },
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

test("Library previews small Space text files even when Documents is installed", async () => {
  const opened = [];
  const actions = makeActions({
    openTarget(target) {
      opened.push(target);
      return true;
    },
    async previewObject(object) {
      opened.push(object.uri);
    },
  });
  const uri = "localhost://WebSpaces/Team/notes.txt";
  await actions.openObject({
    uri, name: "notes.txt", size: 8, mime: "text/plain",
    viewers: [{ id: "documents", name: "Documents" }],
  });
  assert.deepEqual(opened, [uri]);
});

test("Library offers the fallback once after Archive refuses to start", async () => {
  const shown = [];
  const actions = makeActions({
    async openTarget(target) { shown.push(target); return false; },
    async offerDownload() { shown.push("download"); return false; },
  });
  await actions.openObject({
    uri: "localhost://Users/test/Documents/Trip.tar", name: "Trip.tar", mime: "application/x-tar",
    viewers: [{ id: "archive-manager" }], capabilities: ["download"],
  });
  assert.deepEqual(shown, ["archive-manager", "download"]);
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

test("What an app of Library answers after the person has left the folder opens nothing", async () => {
  const note = {
    uri: "localhost://Users/test/Documents/note.txt",
    name: "note.txt",
    mime: "text/plain",
    viewers: [{ id: "documents", name: "Documents" }],
  };
  const homeToken = Buffer.from(JSON.stringify({
    payload: { principal_id: "person:test" },
  })).toString("base64url");
  for (const ask of ["openObject", "showStatusObject", "checkMyAccess"]) {
    for (const leaves of [false, true]) {
      const shown = [];
      const line = { textContent: "" };
      const setStatus = (text) => { line.textContent = text; };
      let answer;
      const later = (value) => new Promise((resolve) => { answer = () => resolve(value); });
      const preview = createLibraryPreview({
        dialog: { classList: { contains: () => true, remove: () => shown.push("openObject") }, dataset: {}, innerHTML: "",
          ownerDocument: { querySelector: () => line } },
        providerApi: async () => ({ data: "" }),
        setStatus,
        showProperties() {},
        state: {},
      });
      const actions = makeActions({
        ...preview,
        openTarget: () => later(false),
        providerApi: () => later({}),
        setStatus,
        showObjectStatus: () => shown.push("showStatusObject"),
        showSharedAccessReceipt: () => shown.push("checkMyAccess"),
        state: { homeToken },
      });
      const done = actions[ask](note);
      if (leaves) preview.leaveFolder();
      answer();
      await done;
      assert.deepEqual(shown, leaves ? [] : [ask]);
      if (leaves) assert.equal(line.textContent, "", "nothing is on its way any more");
    }
  }
});

test("What opens nothing in Library takes no picture away that was opened before it", async () => {
  const DOCS = "localhost://Users/test/Documents";
  const photo = { uri: `${DOCS}/photo.txt`, name: "photo.txt", mime: "text/plain", size: 1 };
  const other = (more) => ({ uri: `${DOCS}/other.txt`, name: "other.txt", mime: "text/plain", size: 1, ...more });
  const link = other({ published: true, published_cid: "bafkreirecorded" });
  const dropped = [{ name: "new.txt", size: 1 }];
  for (const [what, press, answer, stands, comes] of [
    // Nothing of these stands in Library, so the picture comes, whoever is answered first.
    ["a link is copied", (actions) => actions.copyPublishedLink(link), true, "photo.txt"],
    ["a file opens in its app", (actions) => actions.openObject(other({ viewers: [{ id: "notes" }] })), true, "photo.txt"],
    ["a file goes into a folder", (actions) => actions.uploadFiles(dropped, `${DOCS}/Folder`), [], "photo.txt"],
    // Only previews have an order: of two, the last one stands.
    ["no app opens the file", (actions) => actions.openObject(other({ viewers: [{ id: "notes" }] })), false, "other.txt"],
    // These say what came of them in any case, and the picture opens over neither of them.
    ["a link is not copied", (actions) => actions.copyPublishedLink(link), new Error("denied"), "the link", true],
    ["the name is taken there", (actions) => actions.uploadFiles(dropped, `${DOCS}/Folder`), [{ name: "new.txt" }], "the question", true],
  ]) for (const first of ["photo", "press"]) {
    const shown = [], uploads = [], answers = {};
    const later = (name) => new Promise((resolve, reject) => { answers[name] = (value) => value instanceof Error ? reject(value) : resolve(value); });
    let hidden = true;
    const show = (name) => { hidden = false; shown.push(name); };
    const dialog = { classList: { contains: () => hidden, remove: () => { hidden = false; } }, dataset: {},
      set innerHTML(html) { shown.push(/other\.txt|photo\.txt/.exec(html)[0]); }, ownerDocument: { querySelector: () => null } };
    const providerApi = async (op, { uri }) => op === "list" ? { objects: await later("press") }
      : uri === photo.uri ? later("photo") : { data: "" };
    const preview = createLibraryPreview({ dialog, providerApi, setStatus() {}, showProperties: () => show("properties"), state: {} });
    const previousWindow = globalThis.window;
    globalThis.window = { setTimeout() {} };
    try {
      const actions = makeActions({ ...preview, providerApi, state: { uploads: [], roots: [], currentUri: DOCS },
        askSameName: async () => { show("the question"); return ""; }, currentFolderReadOnly: () => false, renderUploads() {}, setUploadProgress() {},
        openTarget: () => later("press"), showPublishedLink: () => show("the link"), writeResourceUri: () => later("press"),
        uploadObject: async ({ uri }) => { uploads.push(uri); return { object: { uri, revision: "r" } }; } });
      const turns = async () => { for (let turn = 0; turn < 20; turn += 1) await new Promise((done) => setTimeout(done)); };
      const photoOpens = actions.openObject(photo);
      await turns();
      const pressed = press(actions);
      await turns();
      for (const name of first === "photo" ? ["photo", "press"] : ["press", "photo"]) {
        answers[name](name === "photo" ? { data: "" } : answer);
        await turns();
      }
      await Promise.all([photoOpens, pressed]);
      assert.deepEqual(shown, comes && first === "photo" ? ["photo.txt", stands] : [stands], `${what}; first the ${first}`);
      assert.deepEqual(uploads, what === "a file goes into a folder" ? [`${DOCS}/Folder/new.txt`] : []);
    } finally {
      globalThis.window = previousWindow;
    }
  }
});

test("A refusal that comes after the person has left the folder opens nothing, and only a link is still shown", async () => {
  const movie = (more) => ({ uri: "localhost://Users/test/Documents/movie.mp4", name: "movie.mp4", mime: "video/mp4", ...more });
  const mintId = "ab".repeat(32);
  const cases = [
    ["openObject", movie({
      metadata: { protected_content: { schema: "elastos.library.protected-content-identity/v1", mint_id: mintId } },
    }), "Protected content is unavailable.", []],
    ["protectAndListObject", movie({ revision: "rev:movie", capabilities: ["publish", "protect"] }),
      "Could not open Creator for movie.mp4. Open Creator from Home and protect this file there.", []],
    ["copyPublishedLink", movie({ published: true, published_cid: "bafkreirecorded" }),
      "Copying didn't work. Select the link to copy it.", ["link"]],
    ["showArchiveSupport", movie({ viewers: [{ id: "archive-manager", name: "Archive" }] }), "", ["properties"]],
  ];
  for (const [ask, object, sentence, windows] of cases) {
    for (const leaves of [false, true]) {
      const shown = [];
      const line = { textContent: "" };
      const setStatus = (text) => { line.textContent = text; };
      let refuse, asked;
      const isAsked = new Promise((resolve) => { asked = resolve; });
      const later = (answer) => new Promise((...ends) => { refuse = () => answer(...ends); asked(); });
      const preview = createLibraryPreview({
        dialog: { classList: { contains: () => true }, innerHTML: "", ownerDocument: { querySelector: () => line } },
        setStatus,
        state: {},
      });
      const actions = makeActions({
        ...preview,
        openTarget: () => later((resolve) => resolve(false)),
        setStatus,
        showProperties: () => shown.push("properties"),
        showProtectAndListDialog: async () => true,
        showPublishedLink: () => shown.push("link"),
        writeResourceUri: () => later((_, reject) => reject(new Error("Clipboard write was denied."))),
      });
      const done = actions[ask](object);
      await isAsked;
      if (leaves) preview.leaveFolder();
      refuse();
      await done;
      // What was not copied is still missing in the other folder. The rest was given up.
      const givenUp = leaves && ask !== "copyPublishedLink";
      assert.equal(line.textContent, givenUp ? "" : sentence, ask);
      assert.deepEqual(shown, givenUp ? [] : windows, ask);
    }
  }
});

// Two presses of one button. `give(n)` answers what the nth of them asked Home.
function samePresses(overrides) {
  const line = { textContent: "" }, answers = [];
  const setStatus = (text) => { line.textContent = text; };
  const preview = createLibraryPreview({
    dialog: { classList: { contains: () => true }, innerHTML: "", ownerDocument: { querySelector: () => line } }, setStatus, state: {},
  });
  const later = () => new Promise((resolve, reject) => answers.push({ resolve, reject }));
  const turns = async () => { for (let turn = 0; turn < 20; turn += 1) await new Promise((done) => setTimeout(done)); };
  return { actions: makeActions({ ...preview, setStatus, ...overrides(later) }), answers, line, preview, turns };
}

test("Each press on Copy link says what came of it, also after a later one", async () => {
  const link = { uri: "localhost://Users/test/Documents/a.txt", name: "a.txt", published: true, published_cid: "bafkreirecorded" };
  for (const leaves of [false, true]) {
    const shown = [];
    const { actions, answers, line, preview, turns } = samePresses((later) => ({ writeResourceUri: later, showPublishedLink: () => shown.push("link") }));
    const presses = [actions.copyPublishedLink(link), actions.copyPublishedLink(link)];
    await turns();
    if (leaves) preview.leaveFolder();
    answers[1].resolve();
    await turns();
    assert.equal(line.textContent, "Copied the link to a.txt.");
    assert.deepEqual(shown, []);
    answers[0].reject(new Error("denied"));
    await Promise.all(presses);
    assert.equal(line.textContent, "Copying didn't work. Select the link to copy it.");
    assert.deepEqual(shown, ["link"]);
  }
});

test("Library keeps nothing of the presses that have ended", async () => {
  setFlagsFromString("--expose-gc");
  const collect = runInNewContext("gc");
  const { preview } = samePresses(() => ({}));
  const presses = async (count) => { for (let press = 0; press < count; press += 1) await preview.whileAwaited("", () => press % 2 === 0); };
  const used = () => { collect(); return process.memoryUsage().heapUsed; };
  await presses(1_000);
  const before = used();
  await presses(100_000);
  const more = used() - before;
  assert.ok(more < 1_000_000, `${more} bytes more after 100,000 presses`);
  // What still waits gives way to a press after it, as before.
  let answer;
  const waits = preview.whileAwaited("", () => new Promise((resolve) => { answer = resolve; }));
  assert.equal(await preview.whileAwaited("", () => "opens"), "opens");
  answer("opens");
  assert.equal(await waits, null);
  assert.equal(await preview.whileAwaited("", () => "opens", true), null, "what Library was opened with is older");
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

test("Creator handoff URI accepts 512 characters and rejects 513", () => {
  const ok512 = `localhost://${"x".repeat(500)}`;
  assert.equal(ok512.length, 512);
  assert.equal(creatorHandoffUriWithinBounds(ok512), true);
  const bad513 = `localhost://${"x".repeat(501)}`;
  assert.equal(bad513.length, 513);
  assert.equal(creatorHandoffUriWithinBounds(bad513), false);
});

test("Creator handoff URI accepts spaces in file and folder names", () => {
  assert.equal(
    creatorHandoffUriWithinBounds("localhost://home/Documents/My Video.mp4"),
    true,
  );
  assert.equal(
    creatorHandoffUriWithinBounds("localhost://home/My Clips/Summer 2026.mp4"),
    true,
  );
  assert.equal(creatorHandoffUriWithinBounds("localhost://home/../secret"), false);
  assert.equal(creatorHandoffUriWithinBounds("localhost://home/file\tname.mp4"), false);
  assert.equal(creatorHandoffUriWithinBounds("localhost://home/file\rname.mp4"), false);
  assert.equal(creatorHandoffUriWithinBounds("localhost://home/file\nname.mp4"), false);
  assert.equal(
    buildCreatorHandoffQuery({
      uri: "localhost://home/Documents/My Video.mp4",
      revision: "rev:1",
      name: "My Video.mp4",
    })?.library_uri,
    "localhost://home/Documents/My Video.mp4",
  );
});

test("creatorHandoffQueryWithinHomeBounds matches Home handoff limits", () => {
  assert.deepEqual(
    creatorHandoffQueryWithinHomeBounds({
      library_uri: "localhost://Users/test/Videos/movie.mp4",
      library_revision: "rev:movie",
      library_name: "movie.mp4",
    }),
    {
      library_uri: "localhost://Users/test/Videos/movie.mp4",
      library_revision: "rev:movie",
      library_name: "movie.mp4",
    },
  );
  assert.equal(
    creatorHandoffQueryWithinHomeBounds({
      library_uri: "localhost://Users/test/Videos/movie.mp4",
      library_name: "movie.mp4",
    }),
    null,
    "library_revision is required",
  );
  const longName = "n".repeat(257);
  assert.equal(
    creatorHandoffQueryWithinHomeBounds({
      library_uri: "localhost://Users/test/Videos/movie.mp4",
      library_revision: "rev:movie",
      library_name: longName,
    }),
    null,
  );
  const longRevision = "r".repeat(129);
  assert.equal(
    creatorHandoffQueryWithinHomeBounds({
      library_uri: "localhost://Users/test/Videos/movie.mp4",
      library_revision: longRevision,
    }),
    null,
  );
});

test("Library buildCreatorHandoffQuery carries Library object context for Creator", () => {
  assert.deepEqual(
    buildCreatorHandoffQuery({
      uri: "localhost://Users/test/Videos/movie.mp4",
      revision: "rev:movie",
      name: "movie.mp4",
    }),
    {
      library_uri: "localhost://Users/test/Videos/movie.mp4",
      library_revision: "rev:movie",
      library_name: "movie.mp4",
    },
  );
  assert.equal(buildCreatorHandoffQuery({ uri: "ftp://bad" }), null);
  assert.equal(
    buildCreatorHandoffQuery({
      uri: "localhost://Users/test/Videos/movie.mp4",
      name: "movie.mp4",
    }),
    null,
    "library_revision is required",
  );
});

test("Library protect and list opens Creator with the handoff query", async () => {
  const requests = [];
  const opens = [];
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
    openTarget(target, query) {
      opens.push({ target, query });
      return true;
    },
    setStatus(status) {
      statuses.push(status);
    },
    async showProtectAndListDialog() {
      return { confirmed: true };
    },
  });

  await actions.protectAndListObject({
    uri: "localhost://Users/test/Videos/movie.mp4",
    revision: "rev:movie",
    name: "movie.mp4",
    mime: "video/mp4",
    capabilities: ["publish", "protect"],
  });

  assert.deepEqual(requests, []);
  assert.deepEqual(opens, [
    {
      target: "creator",
      query: {
        library_uri: "localhost://Users/test/Videos/movie.mp4",
        library_revision: "rev:movie",
        library_name: "movie.mp4",
      },
    },
  ]);
  assert.deepEqual(statuses, [
    "Opening Creator for movie.mp4...",
    "Creator opened for movie.mp4. Finish protect and list in Creator.",
  ]);
  assert.deepEqual(reloads, []);
});

test("Library protect and list does not claim Creator opened when Home rejects the open", async () => {
  const statuses = [];
  const actions = makeActions({
    openTarget() {
      return Promise.resolve(false);
    },
    setStatus(status) {
      statuses.push(status);
    },
    async showProtectAndListDialog() {
      return { confirmed: true };
    },
  });

  await actions.protectAndListObject({
    uri: "localhost://Users/test/Videos/movie.mp4",
    revision: "rev:movie",
    name: "movie.mp4",
    mime: "video/mp4",
    capabilities: ["publish", "protect"],
  });

  assert.deepEqual(statuses, [
    "Opening Creator for movie.mp4...",
    "Could not open Creator for movie.mp4. Open Creator from Home and protect this file there.",
  ]);
});

test("Library protect and list does not claim Creator is open when the handoff exceeds Home bounds", async () => {
  const statuses = [];
  const actions = makeActions({
    openTarget() {
      return true;
    },
    setStatus(status) {
      statuses.push(status);
    },
    async showProtectAndListDialog() {
      return { confirmed: true };
    },
  });

  await actions.protectAndListObject({
    uri: "localhost://Users/test/Videos/movie.mp4",
    revision: "rev:movie",
    name: "n".repeat(257),
    mime: "video/mp4",
    capabilities: ["publish", "protect"],
  });

  assert.ok(
    statuses.some((status) => /failed/i.test(status)),
    JSON.stringify(statuses),
  );
  assert.ok(
    !statuses.some((status) => /Creator is open/i.test(status)),
    JSON.stringify(statuses),
  );
});

test("Library protect and list handoffs non-media files the same way", async () => {
  const cases = [
    ["report.pdf", "application/pdf"],
    ["photo.png", "image/png"],
    ["book.epub", "application/epub+zip"],
    ["issue.cbz", "application/vnd.comicbook+zip"],
  ];

  for (const [name, mime] of cases) {
    const opens = [];
    const actions = makeActions({
      openTarget(target, query) {
        opens.push({ target, query });
        return true;
      },
      async showProtectAndListDialog() {
        return { confirmed: true };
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
      opens,
      [
        {
          target: "creator",
          query: {
            library_uri: `localhost://Users/test/Documents/${name}`,
            library_revision: `rev:${name}`,
            library_name: name,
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

test("Library reports when Creator cannot open from Library", async () => {
  const statuses = [];
  const actions = makeActions({
    openTarget() {
      return false;
    },
    setStatus(status) {
      statuses.push(status);
    },
    async showProtectAndListDialog() {
      return { confirmed: true };
    },
  });

  await actions.protectAndListObject({
    uri: "localhost://Users/test/Videos/movie.mp4",
    revision: "rev:movie",
    name: "movie.mp4",
    mime: "video/mp4",
    capabilities: ["publish", "protect"],
  });

  assert.equal(
    statuses.at(-1),
    "Could not open Creator for movie.mp4. Open Creator from Home and protect this file there.",
  );
});

test("Library coalesces repeated protect and list clicks for one object", async () => {
  const requests = [];
  const statuses = [];
  const reloads = [];
  let releaseOpen;
  const openPending = new Promise((resolve) => {
    releaseOpen = resolve;
  });
  let dialogCalls = 0;
  const actions = makeActions({
    async loadCurrentFolder() {
      reloads.push("reload");
    },
    openTarget(target, query) {
      requests.push({ target, query });
      return openPending;
    },
    setStatus(status) {
      statuses.push(status);
    },
    async showProtectAndListDialog() {
      dialogCalls += 1;
      return { confirmed: true };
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

  releaseOpen(true);
  await Promise.all([first, second]);
  assert.equal(requests.length, 1);
  assert.deepEqual(reloads, []);
  assert.equal(
    statuses.at(-1),
    "Creator opened for movie.mp4. Finish protect and list in Creator.",
  );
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
  // Who got the file one by one keeps it, and the words say so.
  file.shared_with = ["Jonas", "Aino"];
  await actions.unpublishObject(file);
  assert.equal(status, "Stopped sharing Road map: 🌙. " + note + " Still shared with Jonas, Aino. Copies others downloaded stay with them.");
  await actions.unpublishSelectedObjects();
  assert.equal(status, "Stopped sharing 1 item. " + note + " Still shared with Jonas, Aino. Copies others downloaded stay with them.");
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
    state: { clipboard: { op: "", items: [] } },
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

test("A restore or move under a second name after a stop says where else to look", async () => {
  const shown = [];
  const root = "localhost://Users/me";
  const tour = { name: "tour", uri: `${root}/.Trash/tour`, revision: "rev:1", kind: "directory", metadata: { trash: {} }, capabilities: ["move"] };
  let selected = [tour];
  let answer;
  const actions = makeActions({
    loadCurrentFolder: async () => shown.push(""),
    providerApi: async () => answer,
    selectedObjects: () => selected,
    setStatus: (status) => shown.push(status),
    state: { clipboard: { op: "", uris: [] } },
  });
  const went = (to, ...earlier) => ({ object: { uri: `${root}/${to}` }, stopped_in: earlier.map((place) => `${root}/${place}`) });

  answer = went("Documents/tour (7)", "Documents/tour");
  const restored = "Restored as tour (7). An earlier try was stopped. If something is missing, look in tour too.";
  await actions.restoreObject(tour);
  assert.equal(shown.at(-1), restored);
  await actions.restoreSelectedObjects();
  assert.equal(shown.at(-1), restored);
  selected = [tour, tour];
  await actions.restoreSelectedObjects();
  assert.equal(shown.at(-1), `Restored 2 items. ${restored} ${restored}`);
  answer = { ...went("Documents/tour (9)", "Documents/tour", "Documents/tour (7)"), links_left_behind: 1 };
  await actions.restoreObject(tour);
  assert.equal(shown.at(-1), "Restored as tour (9). An earlier try was stopped. If something is missing, look in tour and tour (7) too. 1 link stayed in the old folder.");
  // Two folders with one name: their places tell them apart.
  selected = [{ ...tour, uri: `${root}/Documents/tour` }];
  answer = went("Music/tour", "Pictures/tour");
  await actions.moveSelectedObjectsTo(`${root}/Music`);
  assert.equal(shown.at(-1), "Moved as Music/tour. An earlier try was stopped. If something is missing, look in Pictures/tour too.");
  answer = { object: { uri: `${root}/Documents/tour` } };
  await actions.restoreObject(tour);
  assert.equal(shown.at(-1), "Restored tour.");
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

test("Library awaits async viewer launches and falls back cleanly on refusal", async () => {
  const properties = [];
  const statuses = [];
  const actions = makeActions({
    async openTarget() {
      return false;
    },
    showProperties(object) {
      properties.push(object.uri);
    },
    setStatus(status) {
      statuses.push(status);
    },
  });

  await actions.openObject({
    uri: "localhost://Library/bundle.zip",
    name: "bundle.zip",
    mime: "application/zip",
    capabilities: [],
    metadata: { archive_support: { family: "zip" } },
  });

  assert.deepEqual(properties, ["localhost://Library/bundle.zip"]);
  assert.equal(statuses.at(-1), "No installed app can open this item.");
});

test("Library availability reads confirmed custody delivery for the selected protected item", async () => {
  const mint = { acknowledged: 2, total: 3, state: "reduced", observed_at: "mint" };
  const object = { name: "item", uri: "localhost://home/item" };
  const calls = [];
  const shown = [];
  let published = { content_security: { mint_id: "m", custody_redundancy: mint } };
  let confirmed = true;
  const actions = makeActions({
    async providerApi(op, payload) {
      calls.push([op, payload]);
      if (op === "status") return { object, published };
      if (confirmed) return { custody_redundancy: { ...mint, catch_up: "delivered" } };
      throw new Error("holders unavailable");
    },
    showObjectStatus(status) { shown.push(custodyDeliveryLabel(status.custody_redundancy)); },
  });
  await actions.showStatusObject(object);
  assert.deepEqual(calls[1], ["publish_progress", { uri: object.uri, custody_mint_id: "m" }]);
  assert.match(shown.pop(), /third Home confirmed/);
  confirmed = false;
  await actions.showStatusObject(object);
  assert.match(shown.pop(), /latest delivery status is unavailable/);
  published = { content_security: { mint_id: "legacy" } };
  calls.length = 0;
  await actions.showStatusObject(object);
  assert.deepEqual(calls.map(([op]) => op), ["status"]);
  assert.equal(shown.pop(), "");
});

test("Empty Trash deletes what its question named, and asks again when something else came", async () => {
  const uri = "localhost://Users/a/.Trash";
  let items = ["old.txt"];
  const asked = [];
  const statuses = [];
  const revision = () => `rev:${items.join()}`;
  const actions = makeActions({
    state: { roots: [{ id: "trash", uri }] },
    setStatus: (status) => statuses.push(status),
    async providerApi(op, payload) {
      if (op === "stat") return { object: { uri, revision: revision() } };
      if (op === "list") return { objects: items.map((name) => ({ name, uri: `${uri}/${name}` })) };
      assert.equal(op, "empty_trash");
      if (payload.if_revision !== revision()) throw Object.assign(new Error("changed"), { code: "stale_revision" });
      const deleted_count = items.length;
      items = [];
      return { deleted_count };
    },
    async confirmDestructive({ title, messageHtml }) {
      asked.push([title, messageHtml.replace(/<[^>]*>/g, "")]);
      // While the first question stands, a window replaces a file.
      if (asked.length === 1) items.push("work.txt");
      return asked.length < 3;
    },
  });

  await actions.emptyTrash();
  assert.deepEqual(asked, [
    ["Empty Trash?", "1 item (old.txt) will be permanently deleted. This cannot be restored."],
    ["Trash changed meanwhile. Empty it?", "2 items (old.txt, work.txt) will be permanently deleted. This cannot be restored."],
  ]);
  assert.deepEqual(statuses, ["Emptied Trash (2 items)."]);

  await actions.emptyTrash();
  assert.equal(asked.length, 2);
  assert.equal(statuses.at(-1), "Trash is empty.");
  items = ["last.txt"];
  await actions.emptyTrash();
  assert.deepEqual([asked.length, items], [3, ["last.txt"]]);
});

test("An earlier Empty Trash that Home refuses late denies nothing that a later one did", async () => {
  const uri = "localhost://Users/a/.Trash";
  // The refusal comes after the second press has emptied Trash, or while its state is on its way.
  for (const refusedLast of [true, false]) {
    let items = ["old.txt"], held = [], hold = "";
    const asked = [], statuses = [];
    const revision = () => `rev:${items.join()}`;
    const turns = async () => { for (let turn = 0; turn < 20; turn += 1) await new Promise((done) => setTimeout(done)); };
    const actions = makeActions({
      state: { roots: [{ id: "trash", uri }] },
      setStatus: (status) => statuses.push(status),
      async providerApi(op, payload) {
        const stale = op === "empty_trash" && payload.if_revision !== revision();
        if (op === hold) {
          hold = "";
          await new Promise((done) => held.push(done));
        }
        if (stale) throw Object.assign(new Error("changed"), { code: "stale_revision" });
        if (op === "stat") return { object: { uri, revision: revision() } };
        if (op === "list") return { objects: items.map((name) => ({ name, uri: `${uri}/${name}` })) };
        const deleted_count = items.length;
        items = [];
        return { deleted_count };
      },
      async confirmDestructive({ title }) {
        asked.push(title);
        // Another window has a file for Trash before the first yes is at Home.
        if (asked.length === 1) [items, hold] = [["old.txt", "work.txt"], "empty_trash"];
        return true;
      },
    });
    const first = actions.emptyTrash();
    await turns();
    if (!refusedLast) hold = "stat";
    const second = actions.emptyTrash();
    await turns();
    if (refusedLast) assert.equal(statuses.at(-1), "Emptied Trash (2 items).");
    held[0]();
    await turns();
    if (!refusedLast) assert.equal(statuses.at(-1), "Emptied Trash (2 items).");
    held[1]?.();
    await Promise.all([first, second]);
    assert.deepEqual(asked, ["Empty Trash?", refusedLast ? "Empty Trash?" : "Trash changed meanwhile. Empty it?"]);
    assert.deepEqual(statuses, ["Emptied Trash (2 items).", "Trash is empty."], "the other one finds nothing more, and says that");
  }
});

test("Library calls no Trash empty that it shows, whatever came after the look", async () => {
  const uri = "localhost://Users/a/.Trash";
  // The person can also go into Trash, or into a folder there, while Library reads again.
  for (const [open, then, said] of [
    [uri, uri, ""], ["localhost://Users/a/Documents", uri, ""], [uri, `${uri}/Album`, ""],
    [uri, "localhost://Users/a/Documents", "Trash is empty."],
  ]) {
    const state = { roots: [{ id: "trash", uri }], currentUri: open }, statuses = [];
    const actions = makeActions({
      state,
      setStatus: (status) => statuses.push(status),
      providerApi: async (op) => op === "stat" ? { object: { uri, revision: "r" } } : { objects: [] },
      loadCurrentFolder: async () => { state.currentUri = then; },
    });
    await actions.emptyTrash();
    assert.deepEqual(statuses, [said], `${open}, then ${then}`);
  }
});

test("Paste takes the file that was cut or copied, not a later one with its name", async () => {
  const documents = "localhost://Users/a/Documents";
  const pictures = "localhost://Users/a/Pictures";
  const item = (name) => ({ uri: `${documents}/${name}`, name, revision: `rev:${name}`, capabilities: ["move", "copy"] });
  for (const [op, said] of [
    ["move", "Moved 1 item. Invoice.pdf changed meanwhile, so not moved. Cut again to continue."],
    ["copy", "Copied 1 item. Invoice.pdf changed meanwhile, so not copied. Copy again to continue."],
  ]) {
    const calls = [];
    const statuses = [];
    const state = {};
    const actions = makeActions({
      state,
      setStatus: (status) => statuses.push(status),
      async providerApi(asked, payload) {
        if (asked === "stat") return { object: { uri: payload.uri, revision: "rev:later" } };
        calls.push([asked, payload.uri, payload.target_parent_uri, payload.if_revision]);
        if (payload.uri.endsWith("Invoice.pdf")) throw Object.assign(new Error("changed"), { code: "stale_revision" });
        return {};
      },
    });
    actions.setClipboard(op, [item("Invoice.pdf"), item("note.txt")]);
    await actions.pasteClipboardTo(pictures);
    assert.deepEqual(calls, ["Invoice.pdf", "note.txt"].map((name) => [op, `${documents}/${name}`, pictures, `rev:${name}`]));
    assert.equal(statuses.at(-1), said);
    // The later file is in no Paste after this one either.
    assert.deepEqual(state.clipboard.items.map(({ name }) => name), op === "move" ? [] : ["note.txt"]);

    actions.setClipboard(op, [item("Invoice.pdf")]);
    await actions.pasteClipboardTo(pictures);
    assert.equal(statuses.at(-1), said.replace(/^.*? item\. /, ""));
    assert.equal(actions.canPasteInto(pictures), false);
  }
});

test("Paste keeps a file whose new place changed, and does not say that the file changed", async () => {
  const from = "localhost://Users/a/Documents", to = "localhost://Users/a/Pictures", statuses = [], state = {};
  let taken = true;
  const actions = makeActions({
    state,
    setStatus: (status) => statuses.push(status),
    async providerApi(asked, { uri }) {
      if (asked === "stat") return { object: { uri, revision: "rev:1" } };
      // Home keeps the old file when a folder came in place of its copy.
      if (taken) throw Object.assign(new Error("changed"), { code: "stale_revision" });
      return {};
    },
  });
  actions.setClipboard("move", [{ uri: `${from}/a.txt`, name: "a.txt", revision: "rev:1", capabilities: ["move"] }]);
  await actions.pasteClipboardTo(to);
  assert.equal(statuses.at(-1), "The new place of a.txt changed meanwhile, so not moved. Paste again to continue.");
  taken = false;
  await actions.pasteClipboardTo(to);
  assert.equal(statuses.at(-1), "Moved 1 item.");
  assert.deepEqual(state.clipboard.items, []);
});

test("Paste keeps a file that Library could not look at again, and does not say that it changed", async () => {
  const from = "localhost://Users/a/Documents", to = "localhost://Users/a/Pictures";
  for (const [op, done] of [["move", "moved"], ["copy", "copied"]]) {
    const statuses = [], state = {};
    let answer = new Error("Library request failed: 503");
    const actions = makeActions({
      state,
      setStatus: (status) => statuses.push(status),
      async providerApi(asked) {
        if (asked === "stat" && answer) throw answer;
        if (answer) throw Object.assign(new Error("changed"), { code: "stale_revision" });
        return {};
      },
    });
    actions.setClipboard(op, [{ uri: `${from}/a.txt`, name: "a.txt", revision: "rev:1", capabilities: ["move", "copy"] }]);
    await actions.pasteClipboardTo(to);
    assert.equal(statuses.at(-1), `Library could not look at a.txt again, so not ${done}. Paste again to continue.`);
    assert.equal(state.clipboard.items.length, 1, "it waits on the clipboard");
    answer = null;
    await actions.pasteClipboardTo(to);
    assert.equal(statuses.at(-1), `${op === "move" ? "Moved" : "Copied"} 1 item.`);
  }
});

test("Paste sends nobody to paste again what is not on the clipboard any more", async () => {
  const from = "localhost://Users/a/Documents", to = "localhost://Users/a/Pictures";
  const item = (name) => ({ uri: `${from}/${name}`, name, revision: "rev:1", capabilities: ["move", "copy"] });
  // The other file is cut while Library looks again, or while the folder is read after that.
  for (const during of ["stat", "reload"]) for (const [now, said] of [
    [null, "Library could not look at a.txt again, so not moved. Cut again to continue."],
    ["rev:1", "The new place of a.txt changed meanwhile, so not moved. Cut again to continue."],
  ]) {
    const statuses = [], state = {}, cutOther = (where) => { if (where === during) actions.setClipboard("move", [item("b.txt")]); };
    const actions = makeActions({
      state,
      setStatus: (status) => statuses.push(status),
      loadCurrentFolder: async () => cutOther("reload"),
      async providerApi(asked) {
        if (asked !== "stat") throw Object.assign(new Error("changed"), { code: "stale_revision" });
        cutOther("stat");
        if (!now) throw new Error("Library request failed: 503");
        return { object: { revision: now } };
      },
    });
    actions.setClipboard("move", [item("a.txt"), { ...item("Pictures"), uri: to }]);
    await actions.pasteClipboardTo(to);
    assert.equal(statuses.at(-1), said, during);
    assert.deepEqual(state.clipboard.items.map(({ name }) => name), ["b.txt"]);
  }
});

test("Paste says nothing of a file that another Paste has moved meanwhile", async () => {
  const from = "localhost://Users/a/Documents", to = "localhost://Users/a/Pictures", statuses = [], state = {};
  const item = (uri, name) => ({ uri, name, revision: "rev:1", capabilities: ["move"] });
  let taken = true, again = null;
  const actions = makeActions({
    state,
    setStatus: (status) => statuses.push(status),
    // The folder is read after the first Paste, and the person pastes once more before it is there.
    loadCurrentFolder: async () => {
      if (again) return;
      taken = false;
      again = actions.pasteClipboardTo(to);
      await again;
    },
    async providerApi(asked) {
      if (asked === "stat") return { object: { revision: "rev:1" } };
      if (taken) throw Object.assign(new Error("changed"), { code: "stale_revision" });
      return {};
    },
  });
  actions.setClipboard("move", [item(`${from}/a.txt`, "a.txt"), item(to, "Pictures")]);
  statuses.length = 0;
  await actions.pasteClipboardTo(to);
  assert.equal(statuses[0], "Moved 1 item. 1 item cannot go here and can be pasted elsewhere.");
  assert.equal(statuses.at(-1), "1 item cannot go here and can be pasted elsewhere.");
});

test("An answer that nobody can read is none: Paste keeps the file, and Trash is not called empty", async () => {
  const before = [globalThis.window, globalThis.fetch];
  try {
    const uri = "localhost://Users/a/.Trash";
    globalThis.window = { location: { origin: "http://home.test", search: "" }, addEventListener() {} };
    let stale = true;
    globalThis.fetch = async (url) => url.endsWith("/move") && stale
      ? Response.json({ status: "error", code: "stale_revision", message: "changed" }) : new Response("<html>");
    const { providerApi } = createLibraryRuntime({ getHomeToken: () => "token" });
    const statuses = [], state = { roots: [{ id: "trash", uri }] };
    const actions = makeActions({ state, setStatus: (status) => statuses.push(status), providerApi });
    actions.setClipboard("move", [{ uri: "localhost://Users/a/Documents/a.txt", name: "a.txt", revision: "rev:1", capabilities: ["move"] }]);
    await actions.pasteClipboardTo("localhost://Users/a/Pictures");
    assert.equal(statuses.at(-1), "Library could not look at a.txt again, so not moved. Paste again to continue.");
    stale = false;
    await assert.rejects(actions.pasteClipboardTo("localhost://Users/a/Pictures"), /could not read what Home answered/);
    assert.equal(state.clipboard.items.length, 1, "it waits on the clipboard");
    await assert.rejects(actions.emptyTrash(), /could not read what Home answered/);
  } finally {
    [globalThis.window, globalThis.fetch] = before;
  }
});

test("Paste says what it moved, and what cannot go there waits for another folder", async () => {
  const home = "localhost://Users/a";
  const item = (place) => ({ uri: `${home}/${place}`, name: place.split("/").at(-1), revision: "rev:1", capabilities: ["move", "copy"] });
  const calls = [];
  const statuses = [];
  let refuse = "";
  const state = {};
  const actions = makeActions({
    state,
    setStatus: (status) => statuses.push(status),
    async providerApi(op, { uri }) {
      if (uri.endsWith(refuse || "\n")) throw new Error("Home is busy.");
      calls.push([op, uri.slice(home.length + 1)]);
      return {};
    },
  });
  const waiting = () => state.clipboard.items.map(({ name }) => name);

  actions.setClipboard("move", [item("Photos")]);
  for (const nowhere of ["", "/Photos", "/Photos/2026"]) {
    assert.equal(actions.canPasteInto(home + nowhere), false, nowhere);
    await actions.pasteClipboardTo(home + nowhere);
  }
  assert.deepEqual([calls, statuses, waiting()], [[], ["Cut 1 item."], ["Photos"]]);
  // A name that begins the same is another folder.
  assert.equal(actions.canPasteInto(`${home}/Photos 2`), true);

  actions.setClipboard("move", [item("Photos"), item("note.txt")]);
  await actions.pasteClipboardTo(`${home}/Photos`);
  assert.deepEqual(calls.splice(0), [["move", "note.txt"]]);
  assert.equal(statuses.at(-1), "Moved 1 item. 1 item cannot go here and can be pasted elsewhere.");
  assert.deepEqual(waiting(), ["Photos"]);
  await actions.pasteClipboardTo(`${home}/Documents`);
  assert.equal(statuses.at(-1), "Moved 1 item.");
  assert.deepEqual([calls.splice(0), waiting()], [[["move", "Photos"]], []]);

  // One that Home refuses waits too, and what went before is not asked for again.
  actions.setClipboard("move", [item("a.txt"), item("b.txt")]);
  refuse = "b.txt";
  await assert.rejects(actions.pasteClipboardTo(`${home}/Documents`), /busy/);
  assert.deepEqual([calls.splice(0), waiting()], [[["move", "a.txt"]], ["b.txt"]]);

  // A copy may lie beside its original, and can be pasted again.
  refuse = "";
  actions.setClipboard("copy", [item("a.txt")]);
  await actions.pasteClipboardTo(home);
  assert.deepEqual([calls, statuses.at(-1), waiting()], [[["copy", "a.txt"]], "Copied 1 item.", ["a.txt"]]);
});

test("A folder that Home cannot call whole stays when Trash is emptied, and Library says no more than that", async () => {
  const uri = "localhost://Users/a/.Trash";
  const item = (name, metadata) => ({ name, uri: `${uri}/${name}`, revision: "r", capabilities: ["restore", "delete_permanently"], metadata });
  const part = item("Holiday", { part: true });
  const old = item("old.txt", {});
  // The mark stands on a whole folder too, when Home cannot read its note: nothing here says that a file is missing.
  const STAYS = "A folder stays, because Home could not tell whether it is whole. Restore it.";
  const LEFT = "Holiday: Empty Trash left this folder, because Home could not tell whether it is whole. Restore it.";
  let items = [old, part];
  let selected = [];
  let look = async () => ({ objects: items });
  const asked = [];
  const ops = [];
  const statuses = [];
  const actions = makeActions({
    state: { roots: [{ id: "trash", uri }] },
    selectedObjects: () => selected,
    setStatus: (status) => statuses.push(status),
    async providerApi(op, payload) {
      if (op === "stat") return { object: { uri, revision: "r" } };
      if (op === "list") return look();
      ops.push([op, payload.uri]);
      if (op !== "empty_trash") return {};
      // Home gets the promise too: by now it may take the folder for a whole one.
      assert.deepEqual(payload.stays, ["Holiday"]);
      items = [part];
      return { deleted_count: 1, kept: ["Holiday"] };
    },
    async confirmDestructive({ message, messageHtml }) {
      asked.push((message || messageHtml).replace(/<[^>]*>/g, ""));
      return true;
    },
  });
  await actions.emptyTrash();
  assert.deepEqual(asked.splice(0), [`1 item (old.txt) will be permanently deleted. This cannot be restored. ${STAYS}`]);
  assert.equal(statuses.at(-1), `Emptied Trash (1 item). ${LEFT}`);
  // Nothing else is there: nothing is asked and nothing is deleted.
  await actions.emptyTrash();
  assert.deepEqual([asked, ops.length, statuses.at(-1)], [[], 1, LEFT]);
  // Library could not look: it does not say that everything goes.
  look = async () => { throw new Error("no answer"); };
  await assert.rejects(actions.emptyTrash(), /no answer/);
  assert.deepEqual([asked, ops.length], [[], 1]);

  const MAYBE_LAST = "cannot be restored. Home could not tell whether a folder here is whole. To keep its files, restore it instead.";
  await actions.deleteObject(part);
  selected = [old, part];
  await actions.deleteSelectedObjects();
  await actions.deleteObject(old);
  assert.deepEqual(asked, [
    `Holiday will be removed from Trash and ${MAYBE_LAST}`,
    `2 items (old.txt, Holiday) will be removed from Trash and ${MAYBE_LAST}`,
    "old.txt will be removed from Trash and cannot be restored.",
  ]);
});

test("A file whose note Home cannot read stays in Trash, Library says why, and one question for it alone deletes it", async () => {
  const uri = "localhost://Users/a/.Trash";
  const item = (name, part) => ({ name, uri: `${uri}/${name}`, kind: "file", revision: `rev:${name}`, capabilities: ["restore", "delete_permanently"], metadata: part ? { part } : {} });
  const LEFT = "photo.jpg: Empty Trash left this file, because Home could not read its note about it. Restore it, or delete it alone.";
  let items = [item("photo.jpg", true), item("old.txt", false)];
  const asked = [], calls = [], statuses = [];
  const actions = makeActions({
    state: { roots: [{ id: "trash", uri }] },
    setStatus: (status) => statuses.push(status),
    async providerApi(op, payload) {
      if (op === "stat") return { object: { uri, revision: "r" } };
      if (op === "list") return { objects: items };
      calls.push([op, payload]);
      if (op === "empty_trash") items = items.filter((one) => payload.stays.includes(one.name));
      return { deleted_count: 1, kept: ["photo.jpg"] };
    },
    confirmDestructive: async ({ messageHtml }) => asked.push(messageHtml.replace(/<[^>]*>/g, "")),
  });
  await actions.emptyTrash();
  assert.deepEqual(asked.splice(0), ["1 item (old.txt) will be permanently deleted. This cannot be restored. A file stays, because Home could not read its note about it. Restore it, or delete it alone."]);
  assert.deepEqual(calls.splice(0), [["empty_trash", { if_revision: "r", stays: ["photo.jpg"] }]]);
  assert.equal(statuses.at(-1), `Emptied Trash (1 item). ${LEFT}`);
  // Again: nothing is asked, so no question comes back for ever.
  await actions.emptyTrash();
  assert.deepEqual([asked, calls, statuses.at(-1)], [[], [], LEFT]);
  await actions.deleteObject(items[0]);
  assert.deepEqual(asked, ["photo.jpg will be removed from Trash and cannot be restored."]);
  assert.deepEqual(calls, [["delete_permanently", { uri: `${uri}/photo.jpg`, if_revision: "rev:photo.jpg" }]]);
  items = [item("a", true), item("b", true), { ...item("Tour", true), kind: "directory" }];
  await actions.emptyTrash();
  assert.equal(statuses.at(-1), "Tour: Empty Trash left this folder, because Home could not tell whether it is whole. Restore it. "
    + "Empty Trash left 2 files, because Home could not read its note about them. Restore them, or delete them alone.");
  // A link is no folder that could be whole or not.
  items = [{ ...item("way", true), kind: "link" }];
  asked.length = 0;
  await actions.emptyTrash();
  assert.equal(statuses.at(-1), "way: Empty Trash left this link, because Home could not read its note about it. Restore it, or delete it alone.");
  await actions.deleteObject(items[0]);
  assert.deepEqual(asked, ["way will be removed from Trash and cannot be restored."]);
});

test("Library does not say that it emptied Trash when Home left all of it, and counts the folders that stay", async () => {
  const uri = "localhost://Users/a/.Trash";
  const folder = (name, part) => ({ name, uri: `${uri}/${name}`, metadata: part ? { part } : {} });
  let items = [folder("Holiday", false)];
  let kept = ["Holiday"];
  const asked = [];
  const statuses = [];
  const actions = makeActions({
    state: { roots: [{ id: "trash", uri }] },
    setStatus: (status) => statuses.push(status),
    providerApi: async (op) => (op === "stat" ? { object: { revision: "r" } } : op === "list" ? { objects: items } : { deleted_count: 0, kept }),
    confirmDestructive: async ({ messageHtml }) => asked.push(messageHtml),
  });
  // Home could not read the note of this folder any more when the yes came.
  await actions.emptyTrash();
  assert.equal(statuses.at(-1), "Holiday: Empty Trash left this folder, because Home could not tell whether it is whole. Restore it.");
  items = [folder("Holiday", true), folder("Tour", true), folder("old", false)];
  kept = ["Holiday", "Tour"];
  await actions.emptyTrash();
  assert.match(asked.at(-1), /restored\. 2 folders stay, because Home could not tell whether they are whole\. Restore them\.$/);
  assert.equal(statuses.at(-1), "Empty Trash left 2 folders, because Home could not tell whether they are whole. Restore them.");
});
