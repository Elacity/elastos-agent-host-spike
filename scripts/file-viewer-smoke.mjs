#!/usr/bin/env node
//
// Runs Viewer in its own tab and in the existing Home frame. Both have
// a separate frame that reads the file.
// The page rules are the ones of Home, read from `file_viewer.rs`.
//
// Covered: a PDF of thirty pages (made by this browser, with words, a link and
// a found word far down), a PDF with a password (made by macOS), a picture, a
// film, a sound, long and wide tables, an Excel, a Word and a PowerPoint file,
// a damaged file, the way out to a program of the device, and that the frame
// that reads can reach neither Home, nor another address, nor the page around.
//
// PICTURES=<folder> keeps pictures of the screens.

import assert from "node:assert/strict";
import { createServer } from "./lib/stand-in.mjs";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import { extname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { runInNewContext } from "node:vm";
import { deflateSync } from "node:zlib";
import { buildStoredZip, text } from "../capsules/elacity-reader/browser/zip-fixture.test-helper.mjs";
import { firstRequest } from "./lib/first-request.mjs";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";

const repoRoot = resolve(fileURLToPath(new URL("../", import.meta.url)));
const app = join(repoRoot, "capsules/file-viewer/browser");
const fixtures = join(repoRoot, "scripts/fixtures/file-viewer");
const pictures = process.env.PICTURES || "";
const { chromium } = requireProductSmokePlaywright();

// ---------------------------------------------------------------------------
// The rules of Home
// ---------------------------------------------------------------------------

const rust = await readFile(join(repoRoot, "elastos/crates/elastos-server/src/file_viewer.rs"), "utf8");
const rules = (name, home) => {
  const found = new RegExp(`const ${name}: &str = "([^"]+)";`).exec(rust);
  assert(found, `${name} is not in file_viewer.rs`);
  return found[1].replaceAll("HOME", home);
};

// ---------------------------------------------------------------------------
// Files
// ---------------------------------------------------------------------------

function crc32(bytes) {
  let crc = 0xffffffff;
  for (const byte of bytes) {
    crc ^= byte;
    for (let bit = 0; bit < 8; bit += 1) crc = crc & 1 ? (crc >>> 1) ^ 0xedb88320 : crc >>> 1;
  }
  return (crc ^ 0xffffffff) >>> 0;
}

function pngBytes(width, height, colour) {
  const chunk = (type, data) => {
    const body = Buffer.concat([Buffer.from(type, "latin1"), data]);
    const whole = Buffer.alloc(body.length + 8);
    whole.writeUInt32BE(data.length, 0);
    body.copy(whole, 4);
    whole.writeUInt32BE(crc32(body), body.length + 4);
    return whole;
  };
  const head = Buffer.alloc(13);
  head.writeUInt32BE(width, 0);
  head.writeUInt32BE(height, 4);
  head.set([8, 2, 0, 0, 0], 8);
  const rows = Buffer.alloc((width * 3 + 1) * height);
  for (let y = 0; y < height; y += 1) {
    for (let x = 0; x < width; x += 1) rows.set(colour(x / width, y / height), y * (width * 3 + 1) + 1 + x * 3);
  }
  return Buffer.concat([Buffer.from([0x89, 0x50, 0x4e, 0x47, 13, 10, 26, 10]),
    chunk("IHDR", head), chunk("IDAT", deflateSync(rows)), chunk("IEND", Buffer.alloc(0))]);
}

const evening = (x, y) => (y > 0.62 + Math.sin(x * 9) * 0.05
  ? [40, 90 + Math.round(60 * x), 70] : [255 - Math.round(90 * y), 150 + Math.round(70 * y), 110 + Math.round(120 * y)]);

function wavBytes(seconds) {
  const rate = 8000;
  const data = Buffer.alloc(rate * seconds * 2);
  for (let at = 0; at < data.length / 2; at += 1) data.writeInt16LE(Math.round(6000 * Math.sin(at / 6)), at * 2);
  const head = Buffer.alloc(44);
  head.write("RIFF", 0);
  head.writeUInt32LE(36 + data.length, 4);
  head.write("WAVEfmt ", 8);
  head.writeUInt32LE(16, 16);
  head.writeUInt16LE(1, 20);
  head.writeUInt16LE(1, 22);
  head.writeUInt32LE(rate, 24);
  head.writeUInt32LE(rate * 2, 28);
  head.writeUInt16LE(2, 32);
  head.writeUInt16LE(16, 34);
  head.write("data", 36);
  head.writeUInt32LE(data.length, 40);
  return Buffer.concat([head, data]);
}

const RELATIONS = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const relations = (list) => `<Relationships>${list.map(([id, type, target, outside]) =>
  `<Relationship Id="${id}" Type="${RELATIONS}/${type}" Target="${target}"${outside ? " TargetMode=\"External\"" : ""}/>`).join("")}</Relationships>`;

const MONTHS = ["January", "February", "March", "April", "May", "June"];
function budget() {
  const cell = (name, words, style) => (typeof words === "number"
    ? `<c r="${name}"${style ? ` s="${style}"` : ""}><v>${words}</v></c>` : `<c r="${name}" t="inlineStr"${style ? ` s="${style}"` : ""}><is><t>${words}</t></is></c>`);
  const rows = [["Month", "Rent", "Food", "Travel", "Paid on"]
    .map((words, at) => cell(`${"ABCDE"[at]}1`, words, 3)).join("")];
  MONTHS.forEach((month, at) => rows.push([month, 1200, 410.5 + at * 7, at * 90, 46388 + at * 31]
    .map((words, column) => cell(`${"ABCDE"[column]}${at + 2}`, words, column === 4 ? 1 : column ? 2 : 0)).join("")));
  const sheet = (inside) => `<worksheet><cols><col min="1" max="1" width="16"/></cols><sheetData>${inside}</sheetData></worksheet>`;
  return buildStoredZip({
    "_rels/.rels": relations([["rId1", "officeDocument", "xl/workbook.xml"]]),
    "xl/workbook.xml": "<workbook><sheets><sheet name=\"Spending\" r:id=\"rId1\"/><sheet name=\"Savings\" r:id=\"rId2\"/></sheets></workbook>",
    "xl/_rels/workbook.xml.rels": relations([["rId1", "worksheet", "worksheets/sheet1.xml"], ["rId2", "worksheet", "worksheets/sheet2.xml"], ["rId3", "styles", "styles.xml"]]),
    "xl/styles.xml": "<styleSheet><fonts><font/><font><b/></font></fonts><numFmts><numFmt numFmtId=\"170\" formatCode=\"#,##0.00\\ &quot;€&quot;\"/><numFmt numFmtId=\"171\" formatCode=\"d\\ mmm\\ yyyy\"/></numFmts><cellXfs><xf numFmtId=\"0\"/><xf numFmtId=\"171\"/><xf numFmtId=\"170\"/><xf numFmtId=\"0\" fontId=\"1\"/></cellXfs></styleSheet>",
    "xl/worksheets/sheet1.xml": sheet(rows.map((row, at) => `<row r="${at + 1}">${row}</row>`).join("")),
    "xl/worksheets/sheet2.xml": sheet(`<row r="1">${cell("A1", "For the garden")}${cell("B1", 350, 2)}</row>`),
  });
}

function letter() {
  const p = (inside, wish = "") => `<w:p>${wish ? `<w:pPr>${wish}</w:pPr>` : ""}${inside}</w:p>`;
  const r = (words, look = "") => `<w:r>${look ? `<w:rPr>${look}</w:rPr>` : ""}<w:t xml:space="preserve">${words}</w:t></w:r>`;
  const numbered = "<w:numPr><w:ilvl w:val=\"0\"/><w:numId w:val=\"1\"/></w:numPr>";
  const cell = (words) => `<w:tc>${p(r(words))}</w:tc>`;
  return buildStoredZip({
    "_rels/.rels": relations([["rId1", "officeDocument", "word/document.xml"]]),
    "word/_rels/document.xml.rels": relations([["rId1", "styles", "styles.xml"], ["rId2", "numbering", "numbering.xml"],
      ["rId3", "image", "media/house.png"], ["rId4", "hyperlink", "https://example.org/house", true]]),
    "word/styles.xml": "<w:styles><w:style w:styleId=\"Title\"><w:name w:val=\"Title\"/></w:style><w:style w:styleId=\"H2\"><w:name w:val=\"heading 2\"/></w:style></w:styles>",
    "word/numbering.xml": "<w:numbering><w:abstractNum w:abstractNumId=\"0\"><w:lvl w:ilvl=\"0\"><w:start w:val=\"1\"/><w:numFmt w:val=\"decimal\"/><w:lvlText w:val=\"§ %1\"/></w:lvl></w:abstractNum><w:num w:numId=\"1\"><w:abstractNumId w:val=\"0\"/></w:num></w:numbering>",
    "word/media/house.png": pngBytes(640, 260, evening),
    "word/document.xml": `<w:document><w:body>${
      p(r("Rent contract"), "<w:pStyle w:val=\"Title\"/>")}${
      p(`${r("Between ")}${r("Elena Ruiz", "<w:b/>")}${r(" and ")}${r("Tom Baker", "<w:b/>")}${r(", for the house on the hill. &lt;script&gt;alert(1)&lt;/script&gt;")}`)}${
      p("<w:r><w:drawing><wp:docPr descr=\"The house\"/><a:blip r:embed=\"rId3\"/></w:drawing></w:r>")}${
      p(r("What we agree"), "<w:pStyle w:val=\"H2\"/>")}${
      p(r("The rent is 1.200 € a month, due on the third."), numbered)}${
      p(r("The garden belongs to the house."), numbered)}${
      p(r("Either side may end this with three months’ notice."), numbered)
    }<w:tbl><w:tr>${cell("From")}${cell("Rent")}</w:tr><w:tr>${cell("1 January 2027")}${cell("1.200,00 €")}</w:tr></w:tbl>${
      p(`${r("More about ")}<w:hyperlink r:id="rId4">${r("the house")}</w:hyperlink>${r(".")}`)}</w:body></w:document>`,
  });
}

function talk() {
  const shape = (y, words, title = false) => `<p:sp><p:nvPr>${title ? "<p:ph type=\"title\"/>" : ""}</p:nvPr><a:off x="0" y="${y}"/><p:txBody>${
    words.map((one) => `<a:p><a:r><a:t>${one}</a:t></a:r></a:p>`).join("")}</p:txBody></p:sp>`;
  const slide = (inside) => `<p:sld><p:cSld><p:spTree>${inside}</p:spTree></p:cSld></p:sld>`;
  return buildStoredZip({
    "_rels/.rels": relations([["rId1", "officeDocument", "ppt/presentation.xml"]]),
    "ppt/presentation.xml": "<p:presentation><p:sldIdLst><p:sldId id=\"256\" r:id=\"rId1\"/><p:sldId id=\"257\" r:id=\"rId2\"/><p:sldId id=\"258\" r:id=\"rId3\"/></p:sldIdLst></p:presentation>",
    "ppt/_rels/presentation.xml.rels": relations([1, 2, 3].map((at) => [`rId${at}`, "slide", `slides/slide${at}.xml`])),
    "ppt/slides/slide1.xml": slide(shape(0, ["Summer in Portugal"], true) + shape(900000, ["Two weeks, four friends, one small car."])),
    "ppt/slides/slide2.xml": slide(shape(0, ["Where we sleep"], true) + shape(900000, ["Porto, three nights", "Coimbra, two nights", "Lisbon, five nights"])),
    "ppt/slides/slide3.xml": slide(shape(0, ["What it costs"], true) + shape(900000, ["About 640 € for each of us."])),
  });
}

// Nine hundred paragraphs, and only the last one names the garden shed.
const MANY = Array.from({ length: 900 }, (_, at) => (at === 899 ? "The key hangs in the garden shed." : `Paragraph ${at + 1}.`));
const longLetter = () => buildStoredZip({
  "_rels/.rels": relations([["rId1", "officeDocument", "word/document.xml"]]),
  "word/document.xml": `<w:document><w:body>${MANY.map((one) => `<w:p><w:r><w:t>${one}</w:t></w:r></w:p>`).join("")}</w:body></w:document>`,
});
const longSlide = () => buildStoredZip({
  "_rels/.rels": relations([["rId1", "officeDocument", "ppt/presentation.xml"]]),
  "ppt/presentation.xml": "<p:presentation><p:sldIdLst><p:sldId id=\"256\" r:id=\"rId1\"/></p:sldIdLst></p:presentation>",
  "ppt/_rels/presentation.xml.rels": relations([["rId1", "slide", "slides/slide1.xml"]]),
  "ppt/slides/slide1.xml": `<p:sld><p:cSld><p:spTree><p:sp><p:txBody>${
    MANY.map((one) => `<a:p><a:r><a:t>${one}</a:t></a:r></a:p>`).join("")}</p:txBody></p:sp></p:spTree></p:cSld></p:sld>`,
});

async function pdfBytes(browser, title = "Rent contract 2027", pages = 30) {
  const page = await browser.newPage();
  const paragraphs = Array.from({ length: pages }, (_, at) => `<section><h1>${at === 0 ? title : `Part ${at + 1}`}</h1>
    <p>${at === 0 ? "Between <b>Elena Ruiz</b> and <b>Tom Baker</b>, for the house on the hill. See <a href=\"https://example.org/house\">the house</a> or go to <a href=\"#part20\">part 20</a>."
    : "The rent is due on the third of each month. The garden belongs to the house."}</p>
    ${at === 16 ? "<p>The key lies under the flowerpot.</p>" : ""}
    ${at === 19 ? "<p id=\"part20\">Here is part 20.</p>" : ""}
    <p>${"Both sides keep one signed copy of this contract. ".repeat(12)}</p></section>`).join("");
  await page.setContent(`<style>section{break-after:page;font:15px/1.6 Georgia,serif}h1{color:#23408e}</style>${paragraphs}`);
  const bytes = await page.pdf({ format: "A4", margin: { top: "24mm", bottom: "24mm", left: "22mm", right: "22mm" }, printBackground: true });
  await page.close();
  return bytes;
}

// A scanned page is often one JPEG 2000 picture (made by macOS) in a PDF.
async function scanBytes() {
  const scan = await readFile(join(fixtures, "two.jp2"));
  const parts = [
    "<< /Type /Catalog /Pages 2 0 R >>",
    "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 300] /Resources << /XObject << /I 5 0 R >> >> /Contents 4 0 R >>",
    "<< /Length 28 >>\nstream\nq 400 0 0 300 0 0 cm /I Do Q \nendstream",
  ].map((part) => Buffer.from(part, "latin1"));
  parts.push(Buffer.concat([
    Buffer.from(`<< /Type /XObject /Subtype /Image /Width 64 /Height 40 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /JPXDecode /Length ${scan.length} >>\nstream\n`),
    scan, Buffer.from("\nendstream")]));
  let all = Buffer.from("%PDF-1.5\n");
  const places = parts.map((part, index) => {
    const at = all.length;
    all = Buffer.concat([all, Buffer.from(`${index + 1} 0 obj\n`), part, Buffer.from("\nendobj\n")]);
    return at;
  });
  return Buffer.concat([all, Buffer.from(`xref\n0 6\n0000000000 65535 f \n${places.map((at) => `${String(at).padStart(10, "0")} 00000 n \n`).join("")}`
    + `trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n${all.length}\n%%EOF\n`)]);
}

async function filmBytes(browser) {
  const page = await browser.newPage();
  const encoded = await page.evaluate(async () => {
    const canvas = document.createElement("canvas");
    canvas.width = 320;
    canvas.height = 180;
    const context = canvas.getContext("2d");
    const recorder = new MediaRecorder(canvas.captureStream(25), { mimeType: "video/webm" });
    const parts = [];
    recorder.ondataavailable = (event) => parts.push(event.data);
    const ended = new Promise((done) => { recorder.onstop = done; });
    recorder.start();
    for (let at = 0; at < 20; at += 1) {
      context.fillStyle = `hsl(${at * 18} 60% 50%)`;
      context.fillRect(0, 0, 320, 180);
      await new Promise((next) => { requestAnimationFrame(next); });
    }
    recorder.stop();
    await ended;
    const bytes = new Uint8Array(await new Blob(parts).arrayBuffer());
    return btoa(Array.from(bytes, (byte) => String.fromCharCode(byte)).join(""));
  });
  await page.close();
  return Buffer.from(encoded, "base64");
}

const longTable = () => Buffer.from(`Name;Town;Amount\n${Array.from({ length: 120_000 }, (_, at) =>
  `Person ${at + 1};${["Vienna", "Porto", "Käse, green"][at % 3]};${at},50`).join("\n")}\n`);

// ---------------------------------------------------------------------------
// Home
// ---------------------------------------------------------------------------

const TYPES = { ".css": "text/css", ".html": "text/html; charset=utf-8", ".js": "text/javascript", ".mjs": "text/javascript", ".png": "image/png", ".woff2": "font/woff2" };
const HEADERS = {
  "access-control-allow-origin": "null",
  "cache-control": "no-store",
  "cross-origin-embedder-policy": "require-corp",
  "cross-origin-opener-policy": "same-origin",
  "cross-origin-resource-policy": "cross-origin",
  "referrer-policy": "no-referrer",
  "x-content-type-options": "nosniff",
};

const files = new Map();
const asked = [];
// The 5b smoke owns this fixture and runs its own suite at module scope.
// Load just its stand-in, so both smokes exercise the same start and visit.
const tabSmoke = await readFile(new URL("./home-tab-smoke.mjs", import.meta.url), "utf8");
const model = tabSmoke.match(/^function runtime\(\) \{[\s\S]*?^\}/m);
assert(model, "Home's tab stand-in");
const tabs = runInNewContext(model[0] + "\nruntime()", { assert, crypto });
const homeFiles = new Set(["home-tab.js", "tab-client.js", "words-client.js", "words.js", "answers.js", "yes-no-sheet.js", "style.css",
  "home-outside-copy.js", "home-external-link.js", "home-top-question.js", "byte-format.js", "home-focus.js"]);
const homeHtml = await readFile(join(repoRoot, "capsules/home/browser/index.html"), "utf8");
const linkSheet = homeHtml.match(/<section\s+id="home-link-prompt"[\s\S]*?<\/section>/)[0];
const tabHome = `<!doctype html><meta name="viewport" content="width=device-width, initial-scale=1">
  <link rel="icon" href="data:,"><link rel="stylesheet" href="/apps/home/style.css">
  <button id="source">Library</button>${linkSheet}
  <script type="module">
    import { openHomeTab } from "/apps/home/home-tab.js";
    import { createHomeOutsideCopy, OUTSIDE_COPY_GUARD_MS } from "/apps/home/home-outside-copy.js";
    import { createHomeExternalLinkPrompt, EXTERNAL_LINK_OPEN_GUARD_MS } from "/apps/home/home-external-link.js";
    const source = document.getElementById("source");
    window.openFile = (answer, from) => {
      window.returned = null;
      source.textContent = from;
      source.focus();
      window.ready = openHomeTab(answer, { source: { control: source }, onReturn: choice => window.returned = choice });
    };
    window.actions = [];
    const copy = createHomeOutsideCopy({ navigatorRef: {
      canShare: () => true,
      async share({ files }) {
        const [file] = files;
        actions.push({ name: file.name, bytes: [...new Uint8Array(await file.arrayBuffer())] });
      },
    } });
    const node = id => document.getElementById("home-link-" + id);
    const link = createHomeExternalLinkPrompt({
      root: node("prompt"), appName: node("app"), host: node("host"), address: node("address"),
      openButton: node("open"), cancelButton: node("cancel"), browserAvailable: () => true,
      openInBrowser: url => actions.push(url),
    });
    // The stand-in delivers the pending action when Home comes forward.
    window.deliver = ({ opening, url, name, bytes }) => {
      if (document.hidden) throw Error("Home is in the background");
      if (url) {
        const id = link.begin({ homeToken: opening, appId: "file-viewer" });
        if (!link.show(id, { schema: "elastos.home.external-link.result/v1",
          app_id: "file-viewer", app_title: "File Viewer", url })) throw Error("Missing link sheet");
      } else {
        const blob = new Blob([new Uint8Array(bytes)], { type: "application/pdf" });
        if (!copy.offer({ owner: opening, name, load: async () => blob })) throw Error("Missing copy sheet");
      }
      window.pressAfter = performance.now() + (url ? EXTERNAL_LINK_OPEN_GUARD_MS : OUTSIDE_COPY_GUARD_MS);
    };
  </script>`;
let tabPreflights = 0;
async function tabRequest(request, send) {
  if (request.method === "OPTIONS") {
    assert.equal(request.headers.origin, "null");
    assert.equal(request.headers["access-control-request-method"], "POST");
    assert.equal(request.headers["access-control-request-headers"], "content-type,x-elastos-home-token");
    tabPreflights++;
    return send(204, "application/json", Buffer.alloc(0), {
      "access-control-allow-methods": "POST", "access-control-allow-headers": "content-type, x-elastos-home-token",
    });
  }
  assert.equal(request.method, "POST");
  assert.equal(request.headers["content-type"], "application/json");
  let body = "";
  for await (const chunk of request) body += chunk;
  const input = JSON.parse(body);
  if (["start", "ready", "request"].includes(input.action)) assert.equal(request.headers.origin, "null");
  if (request.headers.origin === "null") assert.equal(request.headers["x-elastos-home-token"], input.opening, "the tab names its own opening");
  const row = tabs.rows.get(input.opening);
  const reply = (state, status = 200) => send(status, "application/json", Buffer.from(JSON.stringify(state)));
  if (input.action === "ready") await row.hold;
  if (input.action !== "request") return reply(tabs.call(input));
  // 5b models the lifecycle only. Stand in for the pending request
  // separately, with the same opening/status/acknowledged reply.
  assert.equal(input.visit, row.visit);
  if (row.refusal) return reply({}, row.refusal);
  if (row.status === "ended" || row.status === "failed") return reply(tabs.call({ ...input, action: "status" }));
  assert.equal(row.status, "ready");
  assert(!row.pending);
  if (input.operation === "home:open-outside" && files.get(row.start.file) !== row.revision) {
    return reply({}, 409);
  }
  row.pending = input;
  const state = tabs.call({ opening: input.opening, action: "status" });
  return reply(state);
}

const server = createServer(async (request, response) => {
  const url = new URL(request.url, "http://localhost");
  const home = `http://${request.headers.host}`;
  const send = (status, type, body, more = {}) => response
    .writeHead(status, { ...HEADERS, "content-type": type, "content-length": body.length, ...more }).end(body);
  try {
    if (url.pathname === "/home/") {
      send(200, TYPES[".html"], Buffer.from(tabHome));
    } else if (url.pathname.startsWith("/apps/home/") && homeFiles.has(url.pathname.slice("/apps/home/".length))) {
      const path = url.pathname.slice("/apps/home/".length);
      send(200, TYPES[extname(path)], await readFile(join(repoRoot, "capsules/home/browser", path)));
    } else if (url.pathname === "/api/apps/home/tab") {
      await tabRequest(request, send);
    } else if (request.method === "OPTIONS") {
      response.writeHead(204, { ...HEADERS, "access-control-allow-headers": "x-elastos-home-token", "access-control-allow-methods": "GET" }).end();
    } else if (url.pathname.startsWith("/apps/file-viewer/")) {
      const path = url.pathname.slice("/apps/file-viewer/".length) || "index.html";
      const at = join(app, path);
      assert(at.startsWith(`${app}/`), "a path outside the app");
      const type = TYPES[extname(at)] || "application/octet-stream";
      send(200, type, await readFile(at), type === TYPES[".html"]
        ? { "content-security-policy": rules(path === "index.html" ? "PAGE_RULES" : "READING_RULES", home) } : {});
    } else if (url.pathname.startsWith("/api/viewers/file-viewer/opened-file")) {
      const token = String(request.headers["x-elastos-home-token"] || "");
      asked.push({ path: url.pathname, search: url.search, token });
      const row = tabs.rows.get(token);
      if (row) {
        assert(row.visit);
        assert.equal(request.method, "GET");
        assert(["/api/viewers/file-viewer/opened-file", "/api/viewers/file-viewer/opened-file/content"].includes(request.url));
        const path = row.start.file;
        const bytes = files.get(path);
        if (!bytes) send(404, "application/json", Buffer.from("{}"));
        else if (url.pathname.endsWith("/content") && row.changed) send(409, "application/json", Buffer.from("{}"));
        else if (url.pathname.endsWith("/content")) {
          row.revision ??= bytes;
          send(200, "application/octet-stream", row.revision);
        } else send(200, "application/json", Buffer.from(JSON.stringify({
          name: path.split("/").at(-1), size: bytes.length, media_type: path.endsWith(".pdf") ? "application/pdf" : "application/octet-stream", modified_at: 0,
        })));
        return;
      }
      send(403, "application/json", Buffer.from("{}"));
    } else {
      asked.push({ path: url.pathname, search: url.search, token: "" });
      send(404, "text/plain", Buffer.from("not found"));
    }
  } catch (error) {
    if (error.code === "ERR_ASSERTION") complaints.push(error.message);
    if (!response.headersSent) send(error?.code === "ENOENT" ? 404 : 500, "text/plain", Buffer.from(String(error)));
  }
});

// ---------------------------------------------------------------------------
// The run
// ---------------------------------------------------------------------------

let base = "";
const complaints = [];

async function open(context, name, prepare) {
  const page = await context.newPage();
  if (prepare) await page.addInitScript(prepare);
  page.on("pageerror", (error) => complaints.push(`${name}: ${error.message}`));
  page.on("console", (message) => {
    if (message.type() === "error") complaints.push(`${name}: ${message.text()}`);
  });
  const { opening } = tabs.launch("file-viewer", { file: name }, "File Viewer");
  const row = tabs.rows.get(opening);
  await page.goto(`${base}/apps/file-viewer/#opening=${opening}`);
  const outer = page;
  const inner = page.frameLocator("#room iframe");
  return {
    page,
    outer,
    inner,
    frame: () => page.frames().find((one) => one.url().includes("/reading/index.html")),
    /** What this tab asked of Home, once it did. */
    async asks() {
      await page.locator("#handoff[open]").waitFor();
      return row.pending;
    },
    row,
    picture: async (label) => {
      if (pictures) await writeFile(join(pictures, `${label}.png`), await page.screenshot());
    },
  };
}

const pageIs = (outer, wanted) => outer.locator("#page-now").evaluate((field, number) => new Promise((done) => {
  const look = () => (field.value === String(number) ? done() : requestAnimationFrame(look));
  look();
}), wanted);

const steps = [];
const step = (name, run) => steps.push([name, run]);

async function tabSource(context) {
  const home = await context.newPage();
  home.on("pageerror", error => complaints.push(error.message));
  await home.goto(base + "/home/");
  return home;
}

async function openTab(home, file, from = "Library", prepared) {
  assert(files.has(file));
  const answer = tabs.launch("file-viewer", { file }, "File Viewer");
  await home.bringToFront();
  await home.evaluate(({ answer, from }) => openFile(answer, from), { answer, from });
  prepared?.(tabs.rows.get(answer.opening));
  const opened = home.context().waitForEvent("page");
  await home.getByRole("link", { name: "Open File Viewer in a new tab" }).click();
  const page = await opened;
  page.on("pageerror", error => complaints.push(error.message));
  page.on("download", () => complaints.push("Viewer started a download"));
  page.on("popup", () => complaints.push("Viewer opened a window"));
  await page.waitForURL(base + "/apps/file-viewer/#opening=" + answer.opening);
  assert.equal(page.url(), base + "/apps/file-viewer/#opening=" + answer.opening);
  assert.equal(home.frames().length, 1);
  assert.equal(await page.evaluate(() => window.opener === null), true);
  assert.notEqual(await page.locator("#told-title").textContent(), "Open a file from Library");
  await home.locator("dialog").waitFor({ state: "hidden" });
  assert.equal(await home.evaluate(() => window.ready), true);
  await page.bringToFront();
  return { page, inner: page.frameLocator("#room iframe"), row: tabs.rows.get(answer.opening) };
}

async function visit(context, file, prepare) {
  const { opening } = tabs.launch("file-viewer", { file }, "File Viewer");
  const row = tabs.rows.get(opening);
  const page = await context.newPage();
  page.on("pageerror", error => complaints.push(error.message));
  await prepare?.(row, page);
  await page.goto(base + "/apps/file-viewer/#opening=" + opening);
  return { page, row };
}

step("Home actions wait for the ready reply", async context => {
  for (const [file, control, title] of [
    ["missing.pdf", "#library", "This file is not there any more"],
    ["Broken.pdf", "#told-outside", "This file could not be opened"],
    ["first/report.pdf", "#outside"],
  ]) {
    const { promise, resolve } = Promise.withResolvers();
    const { page, row } = await visit(context, file, row => { row.hold = promise; });
    try {
      if (title) await page.getByText(title).waitFor();
      else {
        const link = page.frameLocator("#room iframe").locator('button.page-link[title="https://example.org/house"]').first();
        await link.click();
      }
      assert.equal(row.status, "pending");
      assert(await page.locator(control).isHidden(), control);
      assert(await page.locator("#outside").isHidden());
      assert(await page.locator("#back").isHidden());
    } finally {
      resolve();
    }
    await page.locator(control).waitFor();
    assert.equal(row.status, "ready");
    assert(!row.pending);
    assert(await page.locator("#handoff").isHidden());
    if (control === "#told-outside") {
      await page.locator(control).click();
      await page.getByText("Switch to Home to continue.").waitFor();
      assert.equal(row.pending.operation, "home:open-outside");
    }
    await page.close();
  }
});

step("a refused or retired handoff closes the reader immediately", async context => {
  for (const refusal of [401, 403, 423, "ended", "failed"]) {
    const { page, row } = await visit(context, "first/report.pdf");
    await page.locator("#back").waitFor();
    await page.locator("#room iframe").waitFor();
    if (typeof refusal === "number") row.refusal = refusal;
    else row.status = refusal;
    await page.locator("#outside").click();
    await page.getByText("Reopen this item from Home.").waitFor({ timeout: 3000 });
    assert.equal(await page.locator("iframe, #handoff").count(), 0);
    assert(!row.pending);
    await page.close();
  }
});

step("retry after the tab module fails reloads the opening", async context => {
  const { page, row } = await visit(context, "first/report.pdf", (_, page) =>
    firstRequest(page, "**/apps/home/tab-client.js", route => route.abort()));
  await page.getByText("Your Home did not answer").waitFor();
  assert.equal(row.reads, 0);
  await page.getByRole("button", { name: "Try again" }).click();
  await page.locator("#back").waitFor();
  await page.frameLocator("#room iframe").getByText("Rent contract 2027").first().waitFor();
  assert.equal(row.reads, 1);
});

step("two tabs keep different reports with the same name, including on reload", async context => {
  const home = await tabSource(context);
  const first = await openTab(home, "first/report.pdf");
  const heading = (tab, title) => tab.inner.locator(".textLayer span", { hasText: title }).first().waitFor();
  await heading(first, "Rent contract 2027");
  const second = await openTab(home, "second/report.pdf");
  await heading(second, "Second report");
  await first.page.bringToFront();
  await first.page.reload();
  await heading(first, "Rent contract 2027");
  assert.equal(first.row.reads, 2);
  for (const tab of [first, second]) {
    assert.equal(tab.row.request.successes, 1);
    assert.equal(tab.page.frames().length, 2);
    assert.equal(await tab.page.title(), "report.pdf - ElastOS");
  }
  await first.page.locator("#find-open").click();
  await first.page.locator("#find-words").fill("flowerpot");
  await first.page.locator("#find-words").press("Enter");
  await first.page.locator("#find-count", { hasText: "1 of 1" }).waitFor();
  await first.page.waitForFunction(() => document.getElementById("page-now").value === "17");
  assert.equal(await second.page.locator("#page-now").inputValue(), "1");
  await handoff(home, first, false);
});

async function returnToViewer(page) {
  await page.bringToFront();
  // Headless tabs can stay visible together. Drive the resume event as in 5b.
  await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
  await page.locator("#handoff").waitFor({ state: "hidden" });
}

async function handoff(home, { page, row }, phone) {
  const button = page.getByRole("button", { name: phone ? "Open in another app" : "Open in another program" });
  const before = await page.locator("#page-now").inputValue();
  const downloads = [];
  home.on("download", item => downloads.push(item));
  const openSheet = async () => {
    await page.bringToFront();
    if (phone) await button.tap();
    else await button.click();
    await page.getByText("Switch to Home to continue.").waitFor();
    const opening = row.answer.opening;
    assert.deepEqual(row.pending, { opening, action: "request", visit: row.visit, operation: "home:open-outside" });
    assert.equal(await home.locator(".home-outside-copy").count(), 0);
    assert.deepEqual(downloads, []);
    assert.deepEqual(await home.evaluate(() => actions), []);
    await home.bringToFront();
    assert.equal(row.revision, files.get(row.start.file));
    await home.evaluate(data => deliver(data), {
      opening, name: row.start.file.split("/").at(-1), bytes: [...row.revision],
    });
    row.pending = null;
    await home.locator("#home-outside-title", { hasText: "report.pdf" }).waitFor();
  };
  await openSheet();
  await home.getByRole("button", { name: "Cancel" }).click();
  await returnToViewer(page);
  assert.equal(await page.locator("#page-now").inputValue(), before);
  await openSheet();
  await home.waitForFunction(() => performance.now() >= pressAfter);
  assert.deepEqual(downloads, []);
  assert.deepEqual(await home.evaluate(() => actions), []);
  if (phone) {
    await home.getByRole("button", { name: "Choose an app" }).tap();
    await home.waitForFunction(() => actions.length === 1);
    const [shared] = await home.evaluate(() => actions);
    assert.equal(shared.name, "report.pdf");
    assert.deepEqual(Buffer.from(shared.bytes), files.get(row.start.file));
    assert.deepEqual(downloads, []);
  } else {
    const saved = home.waitForEvent("download");
    await home.getByRole("button", { name: "Save a copy" }).click();
    const item = await saved;
    assert.equal(item.suggestedFilename(), "report.pdf");
    assert.deepEqual(await readFile(await item.path()), files.get(row.start.file));
    assert.equal(downloads.length, 1);
    await home.getByRole("button", { name: "Done" }).click();
  }
  await returnToViewer(page);
  assert.equal(await page.locator("#page-now").inputValue(), before);
}

step("a file resolved by Library from a message, a confirmed link, and a changed copy", async context => {
  const home = await tabSource(context);
  const file = "messages/report.pdf";
  const { page, inner, row } = await openTab(home, file, "Library");
  const url = "https://example.org/house";
  await inner.locator(`button.page-link[title="${url}"]`).first().click();
  await page.getByText("Switch to Home to continue.").waitFor();
  assert.deepEqual(row.pending, { opening: row.answer.opening, action: "request", visit: row.visit, operation: "home:open-external", url });
  assert.equal(await home.locator("#home-link-prompt").isHidden(), true);
  assert.equal(context.pages().length, 2);
  await home.bringToFront();
  await home.evaluate(data => deliver(data), row.pending);
  row.pending = null;
  assert.equal(await home.locator("#home-link-address").innerText(), url);
  await home.waitForFunction(() => performance.now() >= pressAfter);
  assert.deepEqual(await home.evaluate(() => actions), []);
  await home.getByRole("button", { name: "Open in Browser" }).click();
  assert.deepEqual(await home.evaluate(() => actions), [url]);
  await returnToViewer(page);
  files.set(file, files.get("second/report.pdf"));
  await page.locator("#outside").click();
  await page.getByText("This file changed. Open it again from Library.").waitFor();
  assert.equal(row.pending, null);
  assert.equal(await home.locator(".home-outside-copy").count(), 0);
  await page.getByRole("button", { name: "Back to Library" }).click();
  await home.bringToFront();
  await home.waitForFunction(() => window.returned?.target === "library");
});

step("removal and retry keep the original selection", async context => {
  const home = await tabSource(context);
  const moved = "moved/report.pdf";
  files.set(moved, files.get("first/report.pdf"));
  const gone = await openTab(home, moved, "Library", () => files.delete(moved));
  await gone.page.getByText("This file is not there any more").waitFor();
  await gone.page.getByRole("button", { name: "Back to Library" }).click();
  await home.bringToFront();
  await home.waitForFunction(() => window.returned?.target === "library");
  const changed = await openTab(home, "first/report.pdf", "Library", row => { row.changed = true; });
  await changed.page.getByText("This file changed. Open it again from Library.").waitFor();
  await changed.page.getByRole("button", { name: "Back to Library" }).click();
  await home.bringToFront();
  await home.waitForFunction(() => window.returned?.target === "library");
  await firstRequest(context, "**/opened-file/content", route => route.abort());
  const retry = await openTab(home, "desktop/report.pdf", "Desktop");
  await retry.page.getByRole("button", { name: "Try again" }).click();
  await retry.inner.locator(".textLayer span", { hasText: "Second report" }).first().waitFor();
  assert.equal(retry.row.reads, 1);
  await retry.page.getByRole("button", { name: "Back", exact: true }).click();
  await home.bringToFront();
  await home.waitForFunction(() => window.returned === "done");
  assert.equal(await home.evaluate(() => document.activeElement.textContent), "Desktop");
});

step("a PDF: pages, words, links and a found word", async (context) => {
  const { outer, inner, asks, picture, frame } = await open(context, "Rent contract 2027.pdf");
  await outer.locator("#page-all", { hasText: "of 30" }).waitFor();
  await inner.locator(".page[data-index='0'] canvas").waitFor();
  await inner.locator(".page[data-index='0'] .textLayer span", { hasText: "Rent contract 2027" }).first().waitFor();
  assert.equal(await inner.locator(".page").count(), 30);
  const ink = await inner.locator(".page[data-index='0'] canvas").evaluate((canvas) => {
    const data = canvas.getContext("2d").getImageData(0, 0, canvas.width, canvas.height).data;
    let dark = 0;
    for (let at = 0; at < data.length; at += 4) if (data[at] < 120) dark += 1;
    return { dark, all: data.length / 4, width: canvas.width };
  });
  assert(ink.dark > ink.all / 400, `the page is drawn, not blank: ${JSON.stringify(ink)}`);
  await picture("pdf-1-pdf");

  await outer.locator("#page-next").click();
  await pageIs(outer, 2);
  await outer.locator("#page-now").fill("12");
  await outer.locator("#page-now").press("Enter");
  await inner.locator(".page[data-index='11'] canvas").waitFor();
  assert((await inner.locator(".page canvas").count()) <= 8, "only the pages near the view are drawn");

  await outer.locator("#find-open").click();
  await outer.locator("#find-words").fill("under the  FLOWERPOT");
  await outer.locator("#find-words").press("Enter");
  await outer.locator("#find-count", { hasText: "1 of 1" }).waitFor();
  await inner.locator(".page[data-index='16'] canvas").waitFor();
  assert.equal(await frame().evaluate(() => [...CSS.highlights.get("found-now")].map(String).join("|")), "under the flowerpot");
  await picture("pdf-2-found");
  await outer.locator("#find-words").fill("signed copy");
  await outer.locator("#find-words").press("Enter");
  await outer.locator("#find-count", { hasText: "of 360" }).waitFor();
  await outer.locator("#find-words").fill("no such words");
  await outer.locator("#find-words").press("Enter");
  await outer.locator("#find-count", { hasText: "Not found" }).waitFor();
  // Escape gives the keyboard back to the file, whose frame takes it a moment later. What is typed in the same moment goes there.
  await frame().evaluate(() => {
    const pages = document.querySelector(".pages");
    pages.focus = (...given) => {
      delete pages.focus;
      pages.focus(...given);
      window.handedBack = true;
    };
  });
  await outer.locator("#find-words").press("Escape");
  await outer.locator("#find").waitFor({ state: "hidden" });
  await frame().waitForFunction(() => window.handedBack);
  assert(await frame().evaluate(() => document.hasFocus() && document.activeElement === document.querySelector(".pages")), "after a search the keyboard is in the file");

  await outer.locator("#page-now").fill("1");
  await outer.locator("#page-now").press("Enter");
  await inner.locator(".page[data-index='0'] canvas").waitFor();
  const zoom = Number.parseInt(await outer.locator("#size-fit").textContent(), 10);
  await outer.locator("#size-in").click();
  await outer.locator("#size-fit").evaluate((button, before) => new Promise((done) => {
    const look = () => (Number.parseInt(button.textContent, 10) > before ? done() : requestAnimationFrame(look));
    look();
  }), zoom);
  await outer.locator("#size-fit").click();
  await inner.locator("button.page-link[aria-label='Go to another page']").first().click();
  await inner.locator(".page[data-index='19'] canvas").waitFor();
  await outer.locator("#page-now").fill("1");
  await outer.locator("#page-now").press("Enter");
  await inner.locator("button.page-link[title='https://example.org/house']").first().click();
  const link = await asks();
  assert.deepEqual([link.operation, link.url], ["home:open-external", "https://example.org/house"]);
});

step("the frame that reads can reach nothing", async (context) => {
  const { page, frame, row, inner, outer } = await open(context, "Rent contract 2027.pdf");
  await inner.locator(".page[data-index='0'] canvas").waitFor();
  const before = complaints.length;
  const seen = asked.length;
  const tried = await frame().evaluate(async () => {
    const attempt = async (run) => {
      try {
        return `did: ${await run()}`;
      } catch (error) {
        return `no: ${error.name}`;
      }
    };
    const loaded = (element, address) => new Promise((done) => {
      element.onload = () => done("loaded");
      element.onerror = () => done("refused");
      element.src = address;
      document.body.append(element);
    });
    const home = new URL(location.href).origin === "null" ? location.href : location.origin;
    const at = (path) => new URL(path, home).href;
    return {
      origin: self.origin,
      home: await attempt(() => fetch(at("/api/viewers/file-viewer/opened-file"))),
      elsewhere: await attempt(() => fetch("https://example.org/")),
      beacon: await attempt(() => navigator.sendBeacon(at("/leak"), "x")),
      socket: await attempt(() => new Promise((done, failed) => {
        const socket = new WebSocket(at("/leak").replace("http", "ws"));
        socket.onopen = () => done("open");
        socket.onerror = () => failed(new DOMException("closed", "Closed"));
      })),
      image: await attempt(() => loaded(document.createElement("img"), at("/leak.png?words"))),
      film: await attempt(() => loaded(document.createElement("video"), at("/leak.mp4"))),
      frame: await attempt(() => new Promise((done) => {
        document.addEventListener("securitypolicyviolation", (event) => done(`refused ${event.effectiveDirective}`), { once: true });
        const inside = document.createElement("iframe");
        inside.src = at("/leak.html");
        document.body.append(inside);
      })),
      storage: await attempt(() => localStorage.length),
      cookie: await attempt(() => document.cookie),
      database: await attempt(() => new Promise((done, failed) => {
        const wish = indexedDB.open("x");
        wish.onsuccess = () => done("open");
        wish.onerror = () => failed(wish.error);
      })),
      around: await attempt(() => parent.document.title),
      top: await attempt(() => top.location.href),
      window: await attempt(() => String(open("https://example.org/"))),
      token: location.href.includes("home_token"),
      style: await attempt(() => new Promise((done) => {
        const sheet = document.createElement("style");
        sheet.textContent = "body{outline:7px solid red}";
        document.head.append(sheet);
        done(getComputedStyle(document.body).outlineWidth === "7px");
      })),
    };
  });
  assert.equal(tried.origin, "null");
  for (const name of ["home", "elsewhere", "socket", "storage", "cookie", "database", "around", "top"]) {
    assert.match(tried[name], /^no: /, `${name}: ${tried[name]}`);
  }
  assert.equal(tried.image, "did: refused");
  assert.equal(tried.film, "did: refused");
  assert.match(tried.frame, /refused frame-src/);
  assert.equal(tried.window, "did: null");
  assert.equal(tried.token, false);
  assert.equal(tried.style, "did: false");
  assert.deepEqual(asked.slice(seen), [], "nothing of it reached Home");
  complaints.splice(before);

  // It cannot leave for another address with the file's words in it either.
  await frame().evaluate(() => { location.href = "https://example.org/?words=secret"; });
  await page.waitForFunction(() => true);
  // And what it says to the pages around it, in their own words, counts for nothing.
  const { frame: second, row: rowAgain, inner: innerAgain, outer: outerAgain } = await open(context, "Rent contract 2027.pdf");
  await innerAgain.locator(".page[data-index='0'] canvas").waitFor();
  await second().evaluate(() => {
    for (const target of [parent, top]) {
      target.postMessage({ type: "home:open-external", url: "https://example.org/", homeToken: "guess" }, "*");
      target.postMessage({ is: "link", url: "https://example.org/" }, "*");
      target.postMessage({ is: "failed", why: "damaged" }, "*");
    }
  });
  await innerAgain.locator(".page[data-index='1'] canvas").waitFor();
  assert.equal(await outerAgain.locator("#told").isHidden(), true);
  assert.equal(rowAgain.pending, undefined);
  complaints.splice(before);
  assert.equal(row.pending, undefined);
  assert.equal(await outer.locator("body").count(), 1);
});

step("a PDF with a password asks for it", async (context) => {
  const { outer, inner, picture } = await open(context, "Statement.pdf");
  await outer.getByText("This PDF has a password").waitFor();
  await picture("pdf-3-password");
  await outer.locator("#password-words").fill("wrong");
  await outer.locator("#password-words").press("Enter");
  await outer.getByText("That is not the password").waitFor();
  await outer.locator("#password-words").fill("open sesame");
  await outer.locator("#password-words").press("Enter");
  await inner.locator(".textLayer span", { hasText: "Bank statement" }).waitFor();
  assert.equal(await outer.locator("#page-tools").isHidden(), true, "one page needs no page buttons");
});

step("a scanned page is drawn, and a phone's picture is refused in plain words", async (context) => {
  const scan = await open(context, "Scan.pdf");
  const canvas = scan.inner.locator(".page canvas");
  await canvas.waitFor();
  assert.deepEqual(await canvas.evaluate((sheet) => [10, sheet.height - 10]
    .map((y) => [...sheet.getContext("2d").getImageData(10, y, 1, 1).data].map((value) => Math.round(value / 20)))),
  [[10, 3, 2, 13], [2, 5, 8, 13]], "red above blue, as in the scan");
  const heic = await open(context, "IMG_4210.HEIC");
  await heic.outer.getByText("This browser cannot show this picture").waitFor();
  await heic.outer.getByText("The file is fine.", { exact: false }).waitFor();
  assert.equal(await heic.outer.getByRole("button", { name: "Open in another program" }).count(), 2);
});

step("a picture: fitted, larger, turned", async (context) => {
  const { outer, inner, picture } = await open(context, "Evening.png");
  const sheet = inner.locator(".picture-sheet");
  await sheet.locator("img").waitFor();
  const box = async () => sheet.evaluate((element) => [element.offsetWidth, element.offsetHeight]);
  const [wide, high] = await box();
  assert(wide > high);
  await picture("pdf-4-picture");
  await outer.locator("#turn").click();
  await sheet.evaluate((element) => new Promise((done) => {
    const look = () => (element.offsetHeight > element.offsetWidth ? done() : requestAnimationFrame(look));
    look();
  }));
  await outer.locator("#size-in").click();
  assert.equal(await outer.locator("#find-open").isHidden(), true);
});

step("a film and a sound play, one that the browser does not know says so", async (context) => {
  const film = await open(context, "Garden.webm");
  await film.inner.locator("video").waitFor();
  assert.equal(await film.inner.locator("video").evaluate(async (video) => {
    video.muted = true;
    await video.play();
    video.pause();
    return video.videoWidth;
  }), 320);
  const sound = await open(context, "Bell.wav");
  await sound.inner.locator("audio").waitFor();
  assert.equal(await sound.inner.locator("audio").evaluate((audio) => Math.round(audio.duration)), 2);
  await sound.picture("pdf-5-sound");
  const strange = await open(context, "Old film.avi");
  await strange.outer.getByText("This browser cannot play this file").waitFor();
  await strange.picture("pdf-6-cannot-play");
});

step("a long table scrolls to its last row and finds a word", async (context) => {
  const { outer, inner, frame, picture } = await open(context, "People.csv");
  await inner.locator(".grid-row.first .grid-cell", { hasText: "Town" }).waitFor();
  assert((await inner.locator(".grid-row").count()) < 80, "only rows in view stand on the page");
  await inner.locator(".grid").focus();
  await frame().evaluate(() => { document.querySelector(".grid").scrollTop = 1e9; });
  await inner.locator(".grid-cell", { hasText: /^Person 120000$/ }).waitFor();
  assert.equal(await inner.locator(".grid").getAttribute("aria-rowcount"), "120001");
  await outer.locator("#find-open").click();
  await outer.locator("#find-words").fill("person 77123");
  await outer.locator("#find-words").press("Enter");
  await outer.locator("#find-count", { hasText: "1 of 1" }).waitFor();
  await inner.locator(".grid-cell.chosen", { hasText: /^Person 77123$/ }).waitFor();
  assert.equal(await inner.locator(".cell-bar strong").textContent(), "A77124");
  await inner.locator(".grid").press("ArrowRight");
  assert.equal(await inner.locator(".cell-bar span").textContent(), "Porto");
  await picture("pdf-7-long-table");
});

step("an Excel file: its sheets, money and dates", async (context) => {
  const { outer, inner, picture } = await open(context, "Budget 2027.xlsx");
  await inner.locator(".grid-cell", { hasText: "1,200.00 €" }).first().waitFor();
  await inner.locator(".grid-cell", { hasText: "1 Jan 2027" }).waitFor();
  await outer.getByText("Reading view: words, tables and pictures.").waitFor();
  await inner.locator(".grid-cell.bold", { hasText: "Rent" }).waitFor();
  await inner.locator(".grid-cell", { hasText: "March" }).click();
  await picture("pdf-8-excel");
  await inner.getByRole("tab", { name: "Savings" }).click();
  await inner.locator(".grid-cell", { hasText: "For the garden" }).waitFor();
});

step("a Word file: headings, numbers, a table, a picture, and no markup", async (context) => {
  const { outer, inner, asks, picture, frame } = await open(context, "Rent contract.docx");
  await inner.locator("h2", { hasText: "Rent contract" }).waitFor();
  await inner.locator(".entry .mark", { hasText: "§ 3" }).waitFor();
  await inner.getByText("<script>alert(1)</script>").waitFor();
  // The page's own two scripts, and none from the file.
  assert.deepEqual(await frame().evaluate(() => [...document.querySelectorAll("script")].map((one) => one.getAttribute("src"))),
    ["../words.js", "reading.js?v=file-viewer-1"]);
  await inner.locator("figure:not(.waiting) img").waitFor();
  assert.equal(await inner.locator("figure img").evaluate((image) => image.naturalWidth), 640);
  await picture("pdf-9-word");
  await inner.getByRole("button", { name: "the house" }).click();
  assert.equal((await asks()).operation, "home:open-external");
  await outer.locator("#handoff-back").click();
  await outer.locator("#find-open").click();
  await outer.locator("#find-words").fill("garden");
  await outer.locator("#find-words").press("Enter");
  await outer.locator("#find-count", { hasText: "1 of 1" }).waitFor();
});

step("slides, one below the other", async (context) => {
  const { outer, inner, picture } = await open(context, "Summer.pptx");
  await outer.locator("#page-all", { hasText: "of 3" }).waitFor();
  assert.equal(await outer.locator("#page-word").textContent(), "Slide");
  await pageIs(outer, 1);
  await inner.locator(".slide h3", { hasText: "Where we sleep" }).waitFor();
  await outer.locator("#page-next").click();
  await pageIs(outer, 2);
  await picture("pdf-10-slides");
  await outer.locator("#page-next").click();
  await pageIs(outer, 3);
  assert.equal(await outer.locator("#page-next").isDisabled(), true);
});

// The page draws a long file part by part. Here the second part is held back
// until the test lets it go, so the words are searched while they are not there.
for (const name of ["Long letter.docx", "Long slide.pptx"]) {
  step(`words far down are found while the file is still being drawn: ${name}`, async (context) => {
    const { outer, inner, frame } = await open(context, name, () => {
      const later = window.setTimeout.bind(window);
      const held = [];
      window.setTimeout = (run, after, ...more) => (after === 0 ? held.push(run) : later(run, after, ...more));
      window.drawTheRest = () => {
        window.setTimeout = later;
        for (const run of held) run();
      };
    });
    await inner.getByText("Paragraph 400.", { exact: true }).waitFor();
    assert.equal(await inner.getByText("Paragraph 401.", { exact: true }).count(), 0, "the second part is held back");
    await outer.locator("#find-open").click();
    await outer.locator("#find-words").fill("garden shed");
    await outer.locator("#find-words").press("Enter");
    // Orders are taken in turn: with the answer to this one, an answer about the words would be here too.
    await outer.locator("#size-in").click();
    await outer.locator("#size-fit", { hasText: "115%" }).waitFor();
    assert.equal(await outer.locator("#find-count").textContent(), "…");
    await frame().evaluate(() => window.drawTheRest());
    await outer.locator("#find-count", { hasText: "1 of 1" }).waitFor();
    assert.equal(await frame().evaluate(() => [...CSS.highlights.get("found-now")].map(String).join("|")), "garden shed");
  });
}

step("a text file, and an empty one", async (context) => {
  const { inner } = await open(context, "settings.json");
  await inner.locator("pre", { hasText: "\"garden\": true" }).waitFor();
  const empty = await open(context, "nothing.csv");
  await empty.outer.getByText("This file is empty").waitFor();
});

step("a damaged file says so, and Home is asked for the way out", async (context) => {
  const { outer, asks, row, picture } = await open(context, "Broken.pdf");
  await outer.getByText("This file could not be opened").waitFor();
  await picture("pdf-11-damaged");
  await outer.getByRole("button", { name: "Open in another program" }).last().click();
  const said = await asks();
  assert.deepEqual(Object.keys(said).sort(), ["action", "opening", "operation", "visit"], "the tab hands on no bytes and no name");
  assert.deepEqual([said.operation, row.revision], ["home:open-outside", files.get("Broken.pdf")]);
});

step("a file that is gone, and a sitting that is over", async (context) => {
  const gone = await open(context, "Moved.pdf");
  await gone.outer.getByText("This file is not there any more").waitFor();
  complaints.splice(0, complaints.length, ...complaints.filter((one) => !/Moved\.pdf: Failed to load resource/.test(one)));
});

step("the light look reaches the frame that reads", async (context) => {
  const { page, inner, frame } = await open(context, "settings.json");
  await inner.locator("pre").waitFor();
  await page.evaluate(() => { document.documentElement.dataset.elTheme = "light"; });
  await frame().waitForFunction(() => document.documentElement.dataset.look === "light");
});

async function phone(browser) {
  files.set("hundred.pdf", await pdfBytes(browser, "Long report", 100));
  for (const locale of ["en-US", "de-DE"]) {
    const mobile = await browser.newContext({ locale, viewport: { width: 375, height: 780 }, hasTouch: true, isMobile: true });
    const { page } = await visit(mobile, "hundred.pdf");
    await page.locator("#back").waitFor();
    await page.locator("#page-all", { hasText: locale === "de-DE" ? "von 100" : "of 100" }).waitFor();
    for (const width of [375, 390]) {
      await page.setViewportSize({ width, height: 780 });
      const bar = await page.locator("#bar").evaluate(bar => ({
        coarse: matchMedia("(pointer: coarse)").matches,
        scrollWidth: bar.scrollWidth, clientWidth: bar.clientWidth,
        buttons: Object.fromEntries([...bar.querySelectorAll("button")].filter(b => b.offsetWidth)
          .map(b => [b.id, [b.offsetWidth, b.offsetHeight]])),
      }));
      console.log(locale, width, bar);
      assert(bar.coarse);
      assert.equal(bar.clientWidth, width);
      assert(bar.scrollWidth <= bar.clientWidth);
      for (const id of ["back", "page-back", "page-next", "size-out", "size-in", "find-open", "outside"]) {
        const [w, h] = bar.buttons[id];
        assert(w >= 44 && h >= 44, id);
      }
    }
    await mobile.close();
  }
  const context = await browser.newContext({ viewport: { width: 390, height: 780 }, deviceScaleFactor: 2, hasTouch: true, isMobile: true });
  const home = await tabSource(context);
  const tab = await openTab(home, "desktop/report.pdf", "Desktop");
  await tab.inner.locator(".textLayer span", { hasText: "Second report" }).first().waitFor();
  assert(await tab.page.locator("#bar").evaluate(bar => bar.scrollWidth <= bar.clientWidth));
  await handoff(home, tab, true);
  await tab.page.close();
  await home.close();
  for (const [name, label, ready] of [
    ["Rent contract 2027.pdf", "pdf-1-pdf-phone", ".page[data-index='0'] .textLayer span"],
    ["Budget 2027.xlsx", "pdf-8-excel-phone", ".grid-cell"],
    ["Rent contract.docx", "pdf-9-word-phone", "figure:not(.waiting) img"],
    ["Evening.png", "pdf-4-picture-phone", ".picture-sheet img"],
    ["Summer.pptx", "pdf-10-slides-phone", ".slide h3"],
  ]) {
    const { page, outer, inner, picture } = await open(context, name);
    await inner.locator(ready).first().waitFor();
    const over = await outer.locator("#bar").evaluate((bar) => bar.scrollWidth - bar.clientWidth);
    assert(over <= 0, `${name}: the bar is ${over} px wider than a phone`);
    assert.equal(await outer.locator("#outside").getAttribute("aria-label"), "Open in another app");
    const small = await outer.locator("#bar button:visible").evaluateAll((all) => all
      .filter((button) => button.offsetHeight < 40 || button.offsetWidth < 40).map((button) => button.id));
    assert.deepEqual(small, [], `${name}: buttons that are small for a finger`);
    await picture(label);
    await page.close();
  }
  await context.close();
}

const browser = await chromium.launch({ ...productSmokeLaunchOptions(), headless: true });
try {
  if (pictures) await mkdir(pictures, { recursive: true });
  const pdf = await pdfBytes(browser);
  for (const [name, bytes] of [
    ["Rent contract 2027.pdf", pdf],
    ["first/report.pdf", pdf],
    ["second/report.pdf", await pdfBytes(browser, "Second report")],
    ["Broken.pdf", pdf.subarray(0, 40)],
    ["Statement.pdf", await readFile(join(fixtures, "locked.pdf"))],
    ["Scan.pdf", await scanBytes()],
    ["IMG_4210.HEIC", await readFile(join(fixtures, "two.heic"))],
    ["Evening.png", pngBytes(1600, 1000, evening)],
    ["Garden.webm", await filmBytes(browser)],
    ["Bell.wav", wavBytes(2)],
    ["Old film.avi", Buffer.from("RIFF\u0010\u0000\u0000\u0000AVI LIST no film at all")],
    ["People.csv", longTable()],
    ["Budget 2027.xlsx", Buffer.from(budget())],
    ["Rent contract.docx", Buffer.from(letter())],
    ["Summer.pptx", Buffer.from(talk())],
    ["Long letter.docx", Buffer.from(longLetter())],
    ["Long slide.pptx", Buffer.from(longSlide())],
    ["settings.json", Buffer.from(text("{\n  \"garden\": true\n}\n"))],
    ["nothing.csv", Buffer.alloc(0)],
  ]) files.set(name, bytes);
  files.set("messages/report.pdf", pdf);
  files.set("desktop/report.pdf", files.get("second/report.pdf"));
  await new Promise((ready) => { server.listen(0, "127.0.0.1", ready); });
  base = `http://localhost:${server.address().port}`;
  const context = await browser.newContext({ viewport: { width: 1040, height: 720 }, deviceScaleFactor: 1 });
  context.setDefaultTimeout(20_000);
  for (const [name, run] of steps) {
    complaints.length = 0;
    await run(context);
    assert.deepEqual(complaints, [], `${name}: the browser complained`);
    for (const page of context.pages()) await page.close();
    console.log(`ok - ${name}`);
  }
  await context.close();
  await phone(browser);
  assert(tabPreflights > 0, "the sandboxed Viewer preflighted the tab POST");
  assert.deepEqual(complaints, []);
  console.log("ok - on a phone nothing is cut off");
  for (const one of asked) {
    assert(!one.search && one.path.startsWith("/api/viewers/file-viewer/opened-file"), `asked for ${one.path}${one.search}`);
  }
  console.log(`file-viewer-smoke: OK (${steps.length + 1} parts)`);
} finally {
  await browser.close();
  server.close();
}
