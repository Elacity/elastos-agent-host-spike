import { pageFolder } from "./lib/app-page-folder.mjs";
import assert from "node:assert/strict";
import { createServer } from "./lib/stand-in.mjs";
import { once } from "node:events";
import { readFile } from "node:fs/promises";
import { extname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { chromium } from "./system-uiux-fixture.mjs";
import { savedDocument } from "./lib/assistant-workspace-save.mjs";

// The real Assistant page in Chromium, framed as Home frames it; only the
// answers of Home are made up. `ctl` changes them while a test runs.
const root = resolve(fileURLToPath(new URL("../", import.meta.url)));
const schema = "elastos.assistant.workspace/v2";
const types = { ".html": "text/html", ".js": "text/javascript", ".mjs": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml" };

export const offerId = "offer:page-fixture";
/** A model on this Home, as Home describes the ones it keeps. */
export const localOffer = { id: offerId, title: "Local model", operation: "text.generate",
  context: { context_window_tokens: 4096, max_output_tokens: 1024 }, policy: { input_bytes_limit: 32768 },
  input_schemas: ["elastos.model.input.text/v2"], input_modalities: ["text/plain"], output_modalities: ["text/plain"] };

export async function until(predicate, label) {
  for (const deadline = Date.now() + 8000; !(await predicate());) {
    assert.ok(Date.now() < deadline, `Timed out: ${label}`);
    await new Promise(done => setTimeout(done, 25));
  }
}

export async function openAssistant(t, { reply = n => `Reply ${n}`, offer = localOffer, others = [], sessions = [], unread = false } = {}) {
  let stored = { schema, revision: 0, document: { v: 1, liveOfferId: offerId, sessions, activeSessionId: sessions[0]?.id ?? null } };
  const creates = [], cancels = [], errors = [], looks = [];
  // hold: a run keeps writing ("silent": it has no text yet). failCreate: no run starts.
  // approval: Inbox asks first. gone: Home no longer
  // has the run. fullAt: the largest document Home saves, in characters.
  // named: Home names a new run only when this promise is done. listed: the same for the list of models.
  // unread: Home cannot give the saved chats. unsure: nobody can say whether a stopped run has ended.
  // silent: these runs have no text, whatever the others do.
  const ctl = { hold: false, failCreate: null, gone: false, approval: false, fullAt: 0, named: null, listed: null, unread, unsure: false, silent: [] };
  const server = createServer(async (req, res) => {
    const url = new URL(req.url, "http://fixture");
    const headers = { "access-control-allow-origin": "null", "access-control-allow-headers": "content-type,x-elastos-home-token",
      "access-control-allow-methods": "GET,POST,PUT,OPTIONS", "cache-control": "no-store" };
    const json = (value, status = 200) => { res.writeHead(status, { ...headers, "content-type": "application/json" }); res.end(JSON.stringify(value)); };
    try {
      if (req.method === "OPTIONS") { res.writeHead(204, headers); res.end(); return; }
      if (url.pathname === "/") {
        const origin = `http://127.0.0.1:${server.address().port}`;
        res.writeHead(200, { "content-type": "text/html" });
        res.end(`<!doctype html><meta name="viewport" content="width=device-width, initial-scale=1"><style>html,body,iframe{width:100%;height:100%;margin:0;border:0}</style>
          <iframe sandbox="allow-scripts allow-forms allow-modals" src="/apps/assistant/?home_origin=${encodeURIComponent(origin)}#home_token=fixture"></iframe>
          <script>addEventListener('message',event=>{if(event.data?.type==='home-agent:ready'){
            event.source.postMessage({type:'home-agent:open'},'*');
            event.source.postMessage({type:'home-agent:shelf-handover',on:true},'*');}});</script>`);
        return;
      }
      if (url.pathname.startsWith("/api/")) {
        const chunks = []; for await (const chunk of req) chunks.push(chunk);
        const body = chunks.length ? JSON.parse(Buffer.concat(chunks).toString("utf8")) : null;
        const op = url.pathname.split("/").pop();
        if (url.pathname === "/api/apps/assistant/workspace-v2") {
          if (ctl.unread) { json({ code: "unavailable" }, 503); return; }
          if (req.method === "PUT") {
            if (ctl.fullAt && JSON.stringify(body.document).length > ctl.fullAt) {
              json({ schema: "elastos.assistant.workspace.error/v1", code: "assistant_workspace_full", message: "full" }, 413); return;
            }
            if (body.if_revision !== stored.revision) { json({ code: "assistant_workspace_revision_conflict" }, 409); return; }
            stored = { schema, revision: stored.revision + 1, document: savedDocument(body, stored.document) };
          }
          json(stored); return;
        }
        if (["offers_list", "catalog"].includes(op)) looks.push(op);
        if (op === "offers_list") { await ctl.listed; json({ offers: [offer, ...others] }); return; }
        if (op === "catalog") { json({ schema: "elastos.capsules.catalog/v1", capsules: [] }); return; }
        if (op === "runs_create") {
          if (ctl.approval) { json({ status: "error", code: "approval_required", message: "Approval required" }, 403); return; }
          if (ctl.failCreate) {
            json({ status: "ok", data: { schema: "elastos.model.run/v1", run_id: `run:failed:${Date.now()}`, offer_id: body.offer_id, operation: "text.generate",
              status: "failed", sequence_cursor: 1, terminal: { status: "failed", error: ctl.failCreate } } }); return;
          }
          const run = creates.push(body);
          await ctl.named;
          json({ status: "ok", data: { schema: "elastos.model.run/v1", run_id: `run:${run}`, offer_id: body.offer_id,
            operation: "text.generate", status: "running", sequence_cursor: 0 } }); return;
        }
        if (op === "runs_cancel") { cancels.push(body.run_id); json({ status: "ok", data: { run_id: body.run_id, status: "cancelling" } }); return; }
        if (op === "runs_get") {
          if (ctl.gone) { json({ status: "error", code: "run_not_found", message: "model run is not available for the current caller" }, 404); return; }
          json({ status: "ok", data: { run_id: body.run_id, offer_id: creates[Number(body.run_id.split(":").at(-1)) - 1]?.offer_id,
            status: "running", sequence_cursor: 0 } }); return;
        }
        if (op === "runs_events") {
          const text = reply(Number(body.run_id.split(":").at(-1)));
          const half = Math.ceil(text.length / 2);
          const quiet = ctl.silent.includes(body.run_id);
          const events = quiet ? [] : [{ sequence: 1, kind: "text_delta", data: { text: text.slice(0, half) } }];
          if (cancels.includes(body.run_id)) events.push({ sequence: 2, kind: ctl.unsure ? "settlement_unknown" : "cancelled", terminal: true, data: {} });
          else if (!ctl.hold && !quiet) events.push({ sequence: 2, kind: "text_delta", data: { text: text.slice(half) } },
            { sequence: 3, kind: "completed", terminal: true, data: {} });
          const page = ctl.hold === "silent" ? [] : events.filter(event => event.sequence > body.after_sequence);
          json({ status: "ok", data: { schema: "elastos.model.run-events/v1", run_id: body.run_id,
            next_cursor: page.at(-1)?.sequence ?? body.after_sequence, has_more: false, events: page } }); return;
        }
        throw new Error(`Unexpected API operation: ${req.method} ${url.pathname}`);
      }
      const match = url.pathname.match(/^\/apps\/(assistant|home)\/(.*)$/);
      assert.ok(match, `Unexpected asset: ${url.pathname}`);
      const base = resolve(root, pageFolder(match[1]));
      const path = resolve(base, match[2] || "index.html");
      assert.ok(path.startsWith(`${base}/`));
      const bytes = await readFile(path);
      // As a real Home serves it: no allow-modals, so the page cannot ask with confirm().
      const csp = match[1] === "assistant" && path === resolve(base, "index.html")
        ? { "content-security-policy": "sandbox allow-scripts allow-forms allow-downloads" } : {};
      res.writeHead(200, { ...headers, ...csp, "content-type": types[extname(path)] || "application/octet-stream" });
      res.end(bytes);
    } catch (error) { errors.push(String(error)); res.writeHead(500); res.end(); }
  });
  server.listen(0, "127.0.0.1"); await once(server, "listening");
  const browser = await chromium.launch({ headless: true });
  t.after(async () => {
    await browser.close();
    server.closeAllConnections();
    await new Promise(done => server.close(done));
  });

  /** One window of Home with Assistant open in it. */
  async function openWindow({ phone = false } = {}) {
    const page = await browser.newPage(phone ? { viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true }
      : { viewport: { width: 1280, height: 900 } });
    page.on("pageerror", error => errors.push(String(error)));
    await page.goto(`http://127.0.0.1:${server.address().port}/`);
    const frame = page.frameLocator("iframe");
    const composer = frame.locator("#agent-composer-input");
    const ready = async () => {
      await composer.waitFor({ state: "visible" });
      await until(async () => (await frame.locator(".agent-model-name").textContent()) === offer.title, "the model is ready");
    };
    await ready();
    // DOM text: rows use content-visibility:auto, so rendered text can be empty.
    const texts = async selector => (await frame.locator(selector).allTextContents()).map(text => text.trim());
    const idle = () => until(async () => (await frame.locator("#agent-composer-send").getAttribute("data-mode")) === "send", "the answer has ended");
    return {
      page, frame, composer, idle,
      status: frame.locator("[data-agent-stream-status]"),
      rows: frame.locator(".agent-harness-session-title"),
      questions: () => texts(".agent-msg-user .agent-msg-user-text"),
      answers: () => texts(".agent-msg-agent .agent-msg-body"),
      send: async (question, answer) => {
        await composer.fill(question);
        await composer.press("Enter");
        if (answer) {
          await frame.locator(".agent-msg-agent").filter({ hasText: answer }).last().waitFor({ state: "attached" });
          await idle();
        }
      },
      attach: async (name, mimeType, content) => {
        await frame.locator("#agent-attach-input").setInputFiles({ name, mimeType, buffer: Buffer.from(content) });
        await frame.locator(".agent-attach-chip").first().waitFor();
      },
      paste: async text => {
        await composer.focus();
        await composer.evaluate((field, value) => {
          const data = new DataTransfer();
          data.setData("text/plain", value);
          field.dispatchEvent(new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true }));
        }, text);
        await frame.locator(".agent-attach-chip").first().waitFor();
      },
      reload: async () => { await page.reload(); await ready(); },
      chatMenu: async (title, item) => {
        await frame.getByRole("button", { name: `Chat actions for ${title}`, exact: true }).click();
        if (item) await frame.getByRole("menuitem", { name: item, exact: true }).click();
      },
    };
  }
  return {
    ...(await openWindow()), openWindow, creates, cancels, errors, looks, ctl,
    /** What the model was asked in run N, counted from 1. */
    sent: n => creates[n - 1].input.messages,
    chats: () => stored.document.sessions,
    document: () => stored.document,
    messages: (index = 0) => stored.document.sessions[index]?.messages.map(message => [message.role, message.text]),
    saved: async (check, label) => until(() => check(stored.document), `saved: ${label}`),
  };
}
