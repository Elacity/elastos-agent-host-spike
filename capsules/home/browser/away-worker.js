/* The worker that shows the away page when Home is silent.

   It answers two things and nothing else:
   1. Opening Home (a navigation to /home/), and only when no answer came from
      Home: then it shows the page this device keeps. Home's answer always wins.
   2. The parts of that page, under /home/kept/, where Home serves nothing.

   Every other request goes past it, so a page never runs older code of Home.
   It keeps the files below and no answer of Home's: no file, no message. Its
   address names the version of Home, so with a new Home the page comes anew. */
const KEPT = "elastos-away-1";
const KEPT_AT = "/home/kept/";
const PARTS = ["away.html", "away.js", "words.js", "home-language.js", "home-link-status.js", "elastos-ui.css", "style.css", "elastos-logo.svg",
  "elastos-home-icon.svg", "assets/fonts/Inter-latin-var.woff2"];
// Home's stock picture, never the person's own.
const PICTURE = "/apps/home/gui/wallpaper.webp";
// Without an answer after this long the page is shown; it goes on asking.
const PATIENCE_MS = 6_000;
// Somebody in front of Home answers for it while it is gone (home-link-status.js).
const GONE = new Set([502, 503, 504, 520, 521, 522, 523, 524, 530]);
const POLICY = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; font-src 'self'; "
  + "connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

async function part(address) {
  const answer = await fetch(address, { cache: "no-store", credentials: "omit" });
  if (!answer.ok) throw new Error(`Home has no ${address}`);
  const headers = {
    "content-type": answer.headers.get("content-type") || "application/octet-stream",
    "cache-control": "no-store",
    "cross-origin-opener-policy": "same-origin",
    "cross-origin-embedder-policy": "require-corp",
    "cross-origin-resource-policy": "same-origin",
    "referrer-policy": "no-referrer",
    "x-content-type-options": "nosniff",
  };
  if (address.endsWith(".html")) headers["content-security-policy"] = POLICY;
  return new Response(await answer.arrayBuffer(), { headers });
}

// All parts or none: a page of two versions would be worse than an old one.
async function keep() {
  const parts = await Promise.all(PARTS.map(async (name) => [name, await part(`/home/${name}`)]));
  const picture = await part(PICTURE).catch(() => null);
  if (picture) parts.push(["wallpaper.webp", picture]);
  const kept = await caches.open(KEPT);
  await Promise.all(parts.map(([name, answer]) => kept.put(KEPT_AT + name, answer)));
}

async function openHome(event) {
  const answer = (async () => (await event.preloadResponse) || fetch(event.request))();
  event.waitUntil(answer.catch(() => null));
  let timer;
  const patience = new Promise((resolve) => { timer = setTimeout(resolve, PATIENCE_MS); });
  const first = await Promise.race([answer.catch(() => null), patience]);
  clearTimeout(timer);
  if (first && !GONE.has(first.status)) return first;
  const page = await (await caches.open(KEPT)).match(`${KEPT_AT}away.html`);
  // Nothing kept: what the browser shows without this worker.
  return page || answer;
}

self.addEventListener("install", (event) => {
  event.waitUntil(keep().then(() => self.skipWaiting()));
});

self.addEventListener("activate", (event) => {
  event.waitUntil((async () => {
    const others = (await caches.keys()).filter((key) => key.startsWith("elastos-away-") && key !== KEPT);
    await Promise.all(others.map((key) => caches.delete(key)));
    // Home's page is asked for while this worker is still waking up.
    await self.registration.navigationPreload?.enable();
  })());
});

self.addEventListener("fetch", (event) => {
  const { request } = event;
  const { origin, pathname } = new URL(request.url);
  if (origin !== self.location.origin || request.method !== "GET") return;
  if (request.mode === "navigate") {
    if (pathname === "/home/" || pathname === "/home/index.html") event.respondWith(openHome(event));
  } else if (pathname.startsWith(KEPT_AT)) {
    event.respondWith(caches.open(KEPT).then((kept) => kept.match(pathname)).then((part) => part || Response.error()));
  }
});
