// A server for tests of Home's page that need no real desktop. Home's page asks its
// server for the view of the Desktop and draws it from /apps/home/gui/desk/here.js.
// This server answers both itself: the view starts and shows nothing, and in the place
// of the desktop stands a page that the test serves at /apps/home/gui/, in a frame
// with the ID active-shell-frame. All else goes to the test's own handler.
//   import { createServer } from "./lib/home-desk-server.mjs";
// A test that answers without a server takes HERE and VIEW.
// `realDesktop` is the same server with the desktop itself: its view is the program
// (home-desk-view.mjs), and the test serves the files of Home.
import http from "node:http";
import { createServer as standIn } from "./stand-in.mjs";
import { Readable } from "node:stream";
import { createDeskView } from "./home-desk-view.mjs";

export const HERE = `export async function openDesktop(place, { home, homeToken, homeOrigin }) {
  const frame = document.createElement("iframe");
  frame.id = "active-shell-frame";
  frame.className = "active-shell-frame";
  frame.title = "Active Home shell";
  frame.style.cssText = "display:block;width:100%;height:100%;border:0";
  frame.setAttribute("sandbox", "allow-downloads allow-forms allow-modals allow-pointer-lock allow-scripts");
  frame.setAttribute("allow", "autoplay; fullscreen *");
  // What it says to Home goes the way of the desktop, and not twice.
  const hears = (event) => {
    if (event.source !== frame.contentWindow) return;
    event.stopImmediatePropagation();
    home.post(event.data);
  };
  addEventListener("message", hears, true);
  home.hear((message) => frame.contentWindow?.postMessage(message, "*", message?.reply instanceof MessagePort ? [message.reply] : []));
  const loaded = new Promise((resolve) => { frame.onload = resolve; });
  frame.src = "/apps/home/gui/?" + new URLSearchParams({ home_origin: homeOrigin }) + "#" + new URLSearchParams({ home_token: homeToken });
  place.append(frame);
  await loaded;
  return () => { removeEventListener("message", hears, true); frame.remove(); };
}`;
export const VIEW = { target: "home-desk", title: "Desktop", attach_kind: "component", role: "shell", launch_status: "launched", capsule_id: "home-desk", route: "" };

/** `view(body)` can answer the start of the view otherwise: [status, answer]. */
export function createServer(handler, { view = () => [200, VIEW], desk = null } = {}) {
  const server = standIn(async (request, response) => {
    const { pathname } = new URL(request.url, "http://localhost");
    const send = (status, type, body = "") => response.writeHead(status, {
      "content-type": type, "cache-control": "no-store", "access-control-allow-origin": "*" }).end(body);
    if (desk && pathname === "/api/apps/home/desk") {
      const { status, headers = {}, body = "" } = await desk.answer(request.method, new URL(request.url, "http://localhost"), async () => {
        const parts = [];
        for await (const part of request) parts.push(part);
        return Buffer.concat(parts).toString();
      });
      return response.writeHead(status, headers).end(body);
    }
    if (!desk && pathname === "/apps/home/gui/desk/here.js") return send(200, "text/javascript", HERE);
    if (pathname === "/api/apps/home/desk") {
      request.resume();
      if (request.method === "GET") await new Promise((resolve) => setTimeout(resolve, 900));
      return send(204, "application/json");
    }
    if (pathname !== "/api/apps/home/launch" || request.method !== "POST") return handler(request, response);
    const parts = [];
    for await (const part of request) parts.push(part);
    const body = Buffer.concat(parts);
    let asked = null;
    try { asked = JSON.parse(body); } catch { /* the test's own handler says so */ }
    if (asked?.target === "home-desk") {
      const [status, answer] = await view(asked);
      if (status === 200) desk?.start();
      return send(status, "application/json", JSON.stringify(answer));
    }
    // The handler reads the body as if nobody had.
    const { method, url, headers, socket } = request;
    return handler(Object.assign(Readable.from(body.length ? [body] : []), { method, url, headers, socket }), response);
  });
  if (desk) server.on("close", () => desk.end());
  return server;
}

/** node:http with this server, for a test that names its parts. */
export default { ...http, createServer };
export const realDesktop = { ...http, createServer: (handler, more) => createServer(handler, { desk: createDeskView(), ...more }) };
