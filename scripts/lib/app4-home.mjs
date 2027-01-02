// One observer per Home page. Install before goto. A frame that vanishes in
// the same turn is still an attachment. A popup is a different Page.
import assert from "node:assert/strict";

export class NotConnected extends Error {}

export function tabLaunch(id, answer, openings) {
  if (answer.destination !== "tab") throw new NotConnected(`Home does not offer ${id} as a tab`);
  assert.equal(answer.viewer || answer.target, id, `wrong destination for ${id}`);
  assert(typeof answer.title === "string" && answer.title.trim(), `${id} needs a title`);
  const key = answer.opening;
  assert(typeof key === "string" && /^[a-zA-Z0-9_-]+$/.test(key) && !openings.has(key),
    `${id} needs a new opening`);
  openings.add(key);
}

export function watchHome(page, base, cdp) {
  const context = page.context();
  const targets = new Map(), parsers = [], documents = [], scripts = [], children = [];
  let first = 0, may = false;
  const source = (address) => {
    const url = new URL(address, base);
    return url.origin === base ? url.pathname : "outside Home";
  };
  page.on("frameattached", (frame) => children.push(frame));
  page.on("framenavigated", (frame) => {
    if (frame === page.mainFrame() && source(frame.url()) !== "/home/") documents.push(source(frame.url()));
  });
  page.on("request", (request) => {
    const type = request.resourceType();
    if (type === "script") scripts.push(source(request.url()));
    if (type === "document") documents.push(source(request.url()));
  });
  // Also catch scripts served from cache or imported without a new request.
  cdp?.on("Debugger.scriptParsed", ({ url }) => {
    if (url) scripts.push(source(url));
  });
  context.on("page", (tab) => targets.set(tab, null));
  context.on("request", (request) => {
    if (request.resourceType() === "document" && source(request.url()).startsWith("/apps/file-viewer/reading/")) {
      const frame = request.frame();
      parsers.push(frame.page());
    }
  });

  function check() {
    if (children.length) throw new NotConnected(`Home attached ${children.length} child frame(s)`);
    if (!may || documents.length > first) {
      assert.equal(documents.length - first, 1, "Home needs exactly one top-level document");
      assert.equal(documents[first], "/home/", "another document replaced Home");
    }
    // words.js loads Home's answers from its capsule URL.
    const foreign = scripts.find((path) => !/^\/(?:apps\/)?home\//.test(path));
    assert.equal(foreign, undefined, "Home ran an app script or a script from another origin");
    for (const tab of parsers) assert.equal(targets.get(tab), "file-viewer", "Viewer parser in the wrong target");
    for (const name of targets.values()) assert(name, "unrequested browser target");
  }
  return {
    check,
    /** Home loads itself again, once. `perhaps`: only when it closed its keys. */
    reload(perhaps = false) {
      check();
      first = documents.length;
      may = perhaps;
    },
    opened(name, tab) {
      assert(tab !== page && targets.get(tab) === null, `${name} needs a new browser target`);
      targets.set(tab, name);
    },
  };
}

export function failed(error, watch, step) {
  // A transient frame may have prevented the next control from appearing.
  try { watch.check(); } catch (problem) { error = problem; }
  if (error instanceof NotConnected) {
    console.error("NOT CONNECTED", step, error.message);
    process.exitCode = 2;
  } else {
    console.error(step, error.message);
    process.exitCode = 1;
  }
}
