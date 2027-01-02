// What real_browser.mjs takes for "the website stands in Browser's window".

// The address that Browser's machine names itself, and the title of that page. What a person typed into the address
// field and a moving picture are there for the website before it too. Home answers for the machine with Browser's
// screen, and only a screen that came after `from()` counts.
export function machineAddress(page) {
  let asked = new WeakSet();
  let counts = false, told = null;
  let run = "", revision = 0;
  const elements = new Map();
  const isView = (request) => new URL(request.url()).pathname === "/api/apps/browser/screen/view";
  page.on("request", (request) => {
    if (counts && isView(request)) asked.add(request);
  });
  // Answers are read in the order they came, as each builds on the one before.
  let reading = Promise.resolve();
  page.on("response", (response) => {
    const request = response.request();
    if (!isView(request) || !response.ok()) return;
    const view = response.json().catch(() => null);
    reading = reading.then(async () => read(request, await view));
  });
  function read(request, view) {
    const own = view?.windows?.find((window) => window.id === 0);
    if (!own) return;
    const query = new URL(request.url()).searchParams;
    const after = Number(query.get("after") || 0);
    if (query.get("run") !== run) {
      if (after !== 0) return;
      run = query.get("run");
      revision = 0;
      elements.clear();
    }
    // Each answer holds what changed since the one before it.
    if (after > revision || view.revision < revision) return;
    if (after === 0) elements.clear();
    if (own.order) {
      const now = new Set(own.order);
      for (const id of [...elements.keys()]) if (!now.has(id)) elements.delete(id);
    }
    for (const element of own.elements || []) elements.set(element.id, element.body);
    revision = view.revision;
    if (!asked.has(request)) return;
    const surface = elements.get("picture")?.surface;
    const address = elements.get("address")?.field?.value || "";
    const wrong = elements.has("failed") || ["bad", "warning"].includes(elements.get("word-text")?.status?.tone);
    const loaded = surface?.shows && address && !elements.has("stop") && !wrong;
    const title = loaded ? surface.label.replace(/^Website(: )?/, "").replace(/[\u2068\u2069]/g, "") : "";
    // Without a title of its own, Browser names the website by its address.
    const site = address.split("://").at(-1).split(/[/?#]/)[0].split("@").at(-1).replace(/^www\./, "");
    told = loaded ? { address, title: title === site ? "" : title, page: surface.shows } : null;
  }
  return {
    from() { counts = true; told = null; asked = new WeakSet(); },
    told: () => told,
    // The page that Browser shows now, whenever Home named it.
    page: () => elements.get("picture")?.surface?.shows || "",
  };
}

// The address field of Browser's screen, while it takes an address.
export const ADDRESS = '[data-id="address"] input:enabled';

// What Browser's screen shows now. It runs inside that screen.
export function lookAtBrowser() {
  const part = (id) => document.querySelector(`[data-id="${id}"]`);
  const surface = part("picture");
  const picture = surface?.querySelector("video");
  const said = part("word-text") || part("failed");
  const small = Object.assign(document.createElement("canvas"), { width: 320, height: 200 }).getContext("2d");
  if (picture?.videoWidth) small.drawImage(picture, 0, 0, 320, 200);
  return {
    address: part("address")?.querySelector("input")?.value || "",
    surface: Boolean(surface),
    picture: !picture || picture.hidden || !picture.videoWidth ? 0 : picture.currentTime,
    pixels: [...small.getImageData(0, 0, 320, 200).data],
    said: said && !said.hidden && /s-tone-(bad|warning)/.test(said.className) ? said.innerText : "",
  };
}

export function websiteStands(shown, told, url, words) {
  return Boolean(shown.address === url && shown.page && shown.picture && told?.address === url && told.page === shown.page && told.title.includes(words));
}

// Whether a picture (red, green, blue, alpha of each point) shows more than one plain colour, as before the first drawing.
export function somethingIsDrawn(pixels) {
  return pixels.some((value, at) => at % 4 !== 3 && Math.abs(value - pixels[at % 4]) > 48);
}
