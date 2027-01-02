// A stand-in for Home around the real Chat page: a page that opens Chat in the
// closed frame that the desktop gives an app, and the answers of Home for one
// person with their friends. Used by chat-friends.test.mjs.
import { readFile } from "node:fs/promises";
import { createServer } from "./stand-in.mjs";
import { extname, join, resolve } from "node:path";
import { checkArtifacts } from "../check-chat-ui-artifacts.mjs";

const root = resolve(new URL("../..", import.meta.url).pathname);
const DIRECT = "/api/apps/chat-room/direct";
const TYPES = {
  ".css": "text/css", ".html": "text/html; charset=utf-8", ".js": "text/javascript",
  ".wasm": "application/wasm", ".woff2": "font/woff2", ".png": "image/png",
};

// What Home allows an app's page, in the words of its own test (`browser_capsules.rs`).
const policyOf = async (origin) => {
  const source = await readFile(join(root, "elastos/crates/elastos-server/src/api/browser_capsules.rs"), "utf8");
  const [, policy] = /let expected = "(sandbox allow-scripts [^"]+)";/.exec(source);
  return policy.replaceAll("http://localhost:61180", origin).replaceAll("ws://localhost:61180", origin.replace("http", "ws"));
};

/** Home with these friends. Each has an id, a name, and messages in the form
 *  of `details`; a file also has `bytes` and `type`. */
export async function friendChatHome({ friends, quietHours = null, home = "" } = {}) {
  checkArtifacts();
  const state = {
    friends, quietHours, home,
    calls: [], kept: new Map(), refuse: {}, now: () => Math.floor(Date.now() / 1000), next: 1,
  };
  const chatOf = (id) => state.friends.find((friend) => friend.id === id);
  const headers = { "access-control-allow-origin": "null" };
  const json = (response, value, status = 200) => {
    response.writeHead(status, { ...headers, "content-type": "application/json" });
    response.end(JSON.stringify(value));
  };
  const words = (message) => message.text
    || (message.files.length > 1 ? `${message.files.length} files`
      : message.files[0].photo ? "Photo" : message.files[0].name);
  // What the page of today gets: words, and one word for the delivery.
  const plain = (message) => ({
    message_id: message.message_id,
    ...(message.state === "received" ? {} : { request_id: `request:${message.message_id}` }),
    direction: message.state === "received" ? "incoming" : "outgoing",
    text: words(message),
    created_at: message.at,
    delivery_state: { received: "received", waiting: "pending", arrived: "receipt_settled", ended: "expired" }[message.state],
  });
  const shown = (message) => ({
    ...message,
    ...(message.files ? { files: message.files.map(({ id, name, size, photo }) => ({ id, name, size, photo })) } : {}),
  });
  const unreadOf = (friend) => friend.unread || [];

  async function answer(request, response, url) {
    const chunks = [];
    for await (const chunk of request) chunks.push(chunk);
    const bytes = Buffer.concat(chunks);
    const path = url.pathname;
    const call = { method: request.method, path, bytes, token: request.headers["x-elastos-home-token"], query: Object.fromEntries(url.searchParams) };
    state.calls.push(call);
    const body = () => JSON.parse(bytes.toString("utf8"));
    if (call.token !== "frame-key") return json(response, { error: "no" }, 403);
    if (path.endsWith("/chat-room/summary")) {
      return json(response, { room_slug: "chat-room", pending_count: 0, active_session_count: 1, transport: state.transport() });
    }
    if (path.endsWith("/session/start")) return json(response, { poll: state.poll(), expires_at: state.now() + 3600 });
    if (path.endsWith("/chat-room/poll")) return json(response, state.poll());
    if (path === `${DIRECT}/conversations`) {
      return json(response, {
        conversations: state.friends.map((friend) => ({
          conversation_id: friend.id, display_name: friend.name, removed: Boolean(friend.removed),
          unread: unreadOf(friend).length > 0 && !friend.markedHere,
        })),
        community_unread: false,
      });
    }
    if (path === `${DIRECT}/overview`) {
      return json(response, {
        conversations: state.friends.map((friend) => ({ conversation_id: friend.id, unread: unreadOf(friend).length, waiting: 0 })),
        ...(state.quietHours ? { quiet_hours: state.quietHours } : {}),
      });
    }
    if (path === `${DIRECT}/quiet-hours`) {
      state.quietHours = body().hours;
      return json(response, { quiet_hours: state.quietHours });
    }
    const [, id, rest] = /\/direct\/conversations\/([^/]+)\/(.+)$/.exec(path) || [];
    const friend = chatOf(decodeURIComponent(id || ""));
    if (!friend) return json(response, { error: "unavailable" }, 403);
    if (state.refuse[rest]) return json(response, state.refuse[rest].body || { error: "no" }, state.refuse[rest].status);
    const place = (message) => friend.messages.findIndex((other) => other.message_id === message);
    if (rest === "messages") {
      return json(response, { conversation_id: friend.id, messages: friend.messages.slice(-200).map(plain) });
    }
    if (rest === "details") {
      const around = url.searchParams.get("around");
      const from = around ? Math.max(0, place(around) - 8) : Math.max(0, friend.messages.length - 200);
      const until = around ? place(around) + 9 : undefined;
      const unread = unreadOf(friend);
      return json(response, {
        conversation_id: friend.id, unread: unread.length,
        ...(unread.length ? { first_unread: unread[0] } : {}),
        messages: friend.messages.slice(from, until).map(shown),
      });
    }
    if (rest === "search") {
      const wanted = url.searchParams.get("words").toLowerCase();
      const found = friend.messages.filter((message) => words(message).toLowerCase().includes(wanted)).reverse();
      return json(response, { count: found.length, messages: found.slice(0, 50).map((message) => ({
        message_id: message.message_id, own: message.state !== "received", at: message.at, text: words(message),
      })) });
    }
    if (rest === "mark") {
      const mark = body();
      if (mark.do === "read") Object.assign(friend, { unread: [], markedHere: false });
      if (mark.do === "unread_from") {
        friend.unread = friend.messages.slice(place(mark.message_id))
          .filter((message) => message.state === "received").map((message) => message.message_id);
        friend.markedHere = true;
      }
      if (mark.do === "delete") friend.messages.splice(place(mark.message_id), 1);
      return json(response, { status: "ok" });
    }
    if (rest === "files" || rest === "files/from-library") {
      const library = rest === "files/from-library";
      const file = library
        ? { name: body().uri.split("/").pop(), size: 48_000, photo: false }
        : { name: call.query.name, size: bytes.length, photo: bytes[0] === 0xff || bytes[0] === 0x89 };
      file.id = String(state.next++).padStart(32, "0");
      state.kept.set(file.id, { ...file, bytes, type: bytes[0] === 0x89 ? "image/png" : "image/jpeg" });
      return json(response, file);
    }
    if (rest === "send") {
      const sent = body();
      const answered = sent.reply_to && friend.messages[place(sent.reply_to)];
      friend.messages.push({
        message_id: `sent:${state.next++}`, state: "waiting", waits_for: "friends_home",
        text: sent.text, at: state.now(),
        ...(answered ? { answers: { own: answered.state !== "received", message_id: sent.reply_to, text: words(answered) } } : {}),
        ...(sent.files.length ? { files: sent.files.map((file) => state.kept.get(file)) } : {}),
      });
      return json(response, { status: "waiting" }, 202);
    }
    const [, message, fileId] = /^messages\/([^/]+)\/files\/([^/]+)$/.exec(rest) || [];
    const file = friend.messages[place(decodeURIComponent(message || ""))]?.files
      ?.find((other) => other.id === fileId);
    if (!file) return json(response, { error: "gone" }, 400);
    response.writeHead(200, { ...headers, "content-type": file.photo ? file.type : "application/octet-stream" });
    return response.end(file.bytes);
  }

  state.transport = () => ({ configured: true, available: true, community_joined: true, community_state: "connected", status: "" });
  state.poll = () => ({ room_slug: "chat-room", display_name: "You", latest_seq: 0, participants: [], objects: [], transport: state.transport() });

  const server = createServer(async (request, response) => {
    const url = new URL(request.url, "http://home");
    try {
      if (request.method === "OPTIONS") {
        response.writeHead(204, {
          ...headers,
          "access-control-allow-headers": "content-type,x-elastos-home-token",
          "access-control-allow-methods": "GET,POST,PUT",
        });
        return response.end();
      }
      if (url.pathname === "/") {
        const first = url.searchParams.get("chat");
        const chat = `/apps/chat-room/?home_origin=${encodeURIComponent(origin)}`
          + `${first ? `&conversation_id=${encodeURIComponent(first)}` : ""}`
          + `${url.searchParams.has("words") ? `&words=${encodeURIComponent(url.searchParams.get("words"))}` : ""}#home_token=frame-key`;
        response.writeHead(200, { "content-type": "text/html" });
        return response.end(`<!doctype html><html><head><meta name="viewport" content="width=device-width, initial-scale=1">${state.home}</head><body style="margin:0">
          <iframe id="chat" title="Chat" src="${chat}" sandbox="allow-scripts allow-forms allow-downloads"
            style="border:0;width:100vw;height:100vh;display:block"></iframe><script>
          const frame = document.getElementById("chat");
          window.layout = { visible: true, formFactor: new URLSearchParams(location.search).get("form") || "desktop" };
          window.asked = [];
          window.tellLayout = () => frame.contentWindow.postMessage({ type: "elastos:shell-layout", layout: window.layout }, "*");
          addEventListener("message", (event) => {
            if (event.source !== frame.contentWindow) return;
            if (event.data?.type === "elastos:shell-layout" && event.data.request) window.tellLayout();
            if (event.data?.type?.startsWith("home:")) window.asked.push(event.data);
          });
          window.giveFile = (file) => {
            const wish = window.asked.findLast((data) => data.type === "home:open-target");
            frame.contentWindow.postMessage({ type: "chat-room:attach-library-item", requestId: wish.requestId,
              documentNonce: wish.documentNonce, pickerId: "picker", deliveryId: "delivery", ...file }, "*");
          };
          </script></body></html>`);
      }
      if (url.pathname.startsWith("/api/")) return await answer(request, response, url);
      const folder = url.pathname.startsWith("/apps/chat-room/") ? "scripts/fixtures/former-pages" : "capsules";
      const path = url.pathname.replace(/^\/apps\/([^/]+)\//, "$1/browser/");
      const file = join(root, folder, path.endsWith("/") ? `${path}index.html` : path);
      if (!file.startsWith(`${root}/${folder}/`)) throw new Error("no such file");
      const bytes = await readFile(file.endsWith("/chat_room_ui_bg.wasm") ? file + ".fixture" : file);
      response.writeHead(200, {
        ...headers, "content-type": TYPES[extname(file)] || "application/octet-stream",
        ...(extname(file) === ".html" ? { "content-security-policy": policy } : {}),
      });
      return response.end(bytes);
    } catch {
      if (!response.headersSent) response.writeHead(404, headers);
      return response.end();
    }
  });
  await new Promise((ready) => server.listen(0, "127.0.0.1", ready));
  const origin = `http://127.0.0.1:${server.address().port}`;
  const policy = await policyOf(origin);
  return {
    state, origin,
    close: () => new Promise((done) => { server.closeAllConnections(); server.close(done); }),
  };
}
