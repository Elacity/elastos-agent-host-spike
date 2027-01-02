// The pictures of the desktop. A view names one; the bytes are Home's own or
// the icon that an app brought along.
import { mountGlyph } from "../shell-core.js?v=home-20261101d";
import { visibleTargets } from "./facts.js";

const ROUTE = /^\/apps\/[A-Za-z0-9_.-]+\/[A-Za-z0-9_./-]+\.png$/;
const line = (body, box = 16) =>
  `<svg viewBox="0 0 ${box} ${box}" aria-hidden="true" fill="none" stroke="currentColor" ` +
  `stroke-width="${box === 16 ? 1.4 : 1.75}" stroke-linecap="round" stroke-linejoin="round">${body}</svg>`;

// Written here, never taken from a view: a name that is not in this list gets
// an empty place.
const DRAWN = {
  info: line('<circle cx="8" cy="8" r="5.5"/><path d="M8 7.25V11M8 5.25h.01"/>'),
  settings: line('<circle cx="8" cy="8" r="2"/><path d="M8 2.5v1.2M8 12.3v1.2M2.5 8h1.2M12.3 8h1.2M4.1 4.1l.85.85M11.05 11.05l.85.85M4.1 11.9l.85-.85M11.05 4.95l.85-.85"/>'),
  market: line('<path d="M3 6.2 4 3.2h8l1 3M3 6.2h10M3.8 6.2v6a1 1 0 0 0 1 1h6.4a1 1 0 0 0 1-1v-6M6 9h4"/>'),
  desktop: line('<rect x="2.5" y="3.5" width="11" height="7.5" rx="1.2"/><path d="M5.5 13.5h5M8 11v2.5"/>'),
  keyboard: line('<rect x="2.5" y="4" width="11" height="8" rx="1.2"/><path d="M5 10h2.2M8.8 10H11M5.5 7h5"/>'),
  key: line('<circle cx="5.5" cy="10.5" r="2.5"/><path d="m7.4 8.6 5.1-5.1M10.5 5.5l1.6 1.6"/>'),
  lock: line('<rect x="3.5" y="7" width="9" height="6.5" rx="1.2"/><path d="M5.5 7V5.2a2.5 2.5 0 0 1 5 0V7"/>'),
  leave: line('<path d="M6.5 3.5H4.2A1.7 1.7 0 0 0 2.5 5.2v5.6a1.7 1.7 0 0 0 1.7 1.7h2.3M7 8h6.5M11.2 5.5 13.5 8l-2.3 2.5"/>'),
  list: line('<path d="M3 4.5h10M3 8h10M3 11.5h10"/>'),
  grid: line('<rect x="3" y="3" width="4" height="4" rx="1"/><rect x="9" y="3" width="4" height="4" rx="1"/><rect x="3" y="9" width="4" height="4" rx="1"/><rect x="9" y="9" width="4" height="4" rx="1"/>'),
  refresh: line('<path d="M13 8a5 5 0 1 1-1.5-3.5M13 2.5V5h-2.5"/>'),
  eye: line('<path d="M1.75 8S4.25 4.25 8 4.25 14.25 8 14.25 8 11.75 11.75 8 11.75 1.75 8 1.75 8Z"/><circle cx="8" cy="8" r="1.75"/>'),
  activity: line('<rect x="3.25" y="2.5" width="9.5" height="11" rx="1.5"/><path d="M5.5 5.5h5M5.5 8h5M5.5 10.5h3"/>'),
  window: line('<rect x="2.5" y="3.5" width="11" height="9" rx="1.4"/><path d="M2.5 6h11"/>'),
  close: line('<path d="m4.5 4.5 7 7M11.5 4.5l-7 7"/>'),
  add: line('<path d="M8 3.5v9M3.5 8h9"/>'),
  check: line('<path d="M3.5 8.5 6.5 11.5 12.5 5"/>'),
  search: line('<circle cx="7" cy="7" r="4"/><path d="m10 10 3.2 3.2"/>'),
  inbox: line('<rect x="2.5" y="3.5" width="11" height="9" rx="1.6"/><path d="m3.2 5 3.9 3a1.5 1.5 0 0 0 1.8 0l3.9-3"/>'),
  wallet: line('<path d="M2.7 5.4A1.4 1.4 0 0 1 4.1 4h7.8a1.4 1.4 0 0 1 1.4 1.4v5.2a1.4 1.4 0 0 1-1.4 1.4H4.1a1.4 1.4 0 0 1-1.4-1.4ZM11.3 6.8h2v2.4h-2a1.2 1.2 0 0 1 0-2.4Z"/>'),
  overview: line('<rect x="2.5" y="3" width="5" height="4" rx=".9"/><rect x="8.5" y="3" width="5" height="4" rx=".9"/><rect x="2.5" y="9" width="5" height="4" rx=".9"/><rect x="8.5" y="9" width="5" height="4" rx=".9"/>'),
  full_screen: line('<path d="M6 3H3v3M10 3h3v3M6 13H3v-3M10 13h3v-3"/>'),
  status: line('<path d="M3 5h6M12 5h1M3 11h1M7 11h6"/><circle cx="10.5" cy="5" r="1.4"/><circle cx="5.5" cy="11" r="1.4"/>'),
};
const GLYPHS = { folder: "file-folder", file: "documents" };
// The pictures that Library has for the kinds of files.
const KINDS = { file_text: "file-text", file_pdf: "file-pdf", file_image: "file-image", file_video: "file-video",
  file_audio: "file-audio", file_zip: "file-zip" };

// A person without a picture: their letter on a colour of their own.
function monogram(name) {
  const clean = String(name || "").replace(/[\u2068\u2069]/g, "").trim();
  let hash = 0;
  for (const letter of clean) hash = (hash * 31 + letter.codePointAt(0)) % 360;
  return { letter: ([...clean][0] || "").toUpperCase(), colour: `linear-gradient(145deg, hsl(${hash} 52% 46%), hsl(${(hash + 28) % 360} 58% 36%))` };
}

export function createPictures({ summary, doc = document }) {
  function ofApp(place, app) {
    const target = visibleTargets(summary()).find((entry) => entry.target === app);
    const icons = (Array.isArray(target?.icon) ? target.icon : []).filter((icon) =>
      Number.isFinite(icon?.size) && typeof icon?.route === "string" && ROUTE.test(icon.route));
    if (icons.length === 0) return mountGlyph(place, app);
    const image = doc.createElement("img");
    image.className = "app-icon-img";
    image.alt = "";
    image.draggable = false;
    image.sizes = "(max-width: 640px) 48px, 64px";
    image.srcset = icons.map((icon) => `${icon.route} ${icon.size}w`).join(", ");
    image.src = (icons.find((icon) => icon.size === 128) || icons[icons.length - 1]).route;
    // A picture that does not come leaves no hole: then the app has its sign.
    image.onerror = () => {
      if (image.parentElement !== place) return;
      delete place.dataset.tone;
      mountGlyph(place, app);
    };
    place.dataset.tone = "raster";
    place.replaceChildren(image);
    return undefined;
  }
  return {
    // Draws an icon of the scene into its place, once for each icon.
    draw(place, icon, name = "") {
      const app = typeof icon?.app === "string" ? icon.app : "";
      const named = typeof icon?.named === "string" ? icon.named : "";
      const key = app ? `app:${app}` : named === "person" ? `person:${name}` : named ? `named:${named}` : "";
      if (place.dataset.icon === key) return;
      place.replaceChildren();
      delete place.dataset.tone;
      delete place.dataset.place;
      place.style.removeProperty("background");
      place.dataset.icon = key;
      if (app) return void ofApp(place, app);
      if (named === "bin" || named === "full_bin") {
        place.dataset.tone = "raster";
        place.dataset.place = "bin";
      } else if (named === "apps") {
        place.dataset.tone = "raster";
        place.dataset.place = "apps";
      } else if (named === "assistant" || named === "home") {
        place.dataset.tone = "raster";
        place.dataset.place = named;
      } else if (named === "person") {
        const { letter, colour } = monogram(name);
        place.dataset.tone = "person";
        place.textContent = letter;
        place.style.background = colour;
      } else if (Object.hasOwn(KINDS, named)) {
        const image = doc.createElement("img");
        image.className = "desk-file-icon";
        image.alt = "";
        image.draggable = false;
        image.src = `/apps/home/gui/assets/files/${KINDS[named]}.svg`;
        place.dataset.tone = "file";
        place.replaceChildren(image);
      } else if (GLYPHS[named]) {
        mountGlyph(place, GLYPHS[named]);
      } else if (Object.hasOwn(DRAWN, named)) {
        place.dataset.tone = "line";
        place.innerHTML = DRAWN[named];
      }
    },
  };
}
