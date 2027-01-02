// Shows a picture, a film or a sound. The browser itself decodes them; what it
// cannot decode is said, not shown as an empty frame.

import { add } from "./flow.js";

const starts = (bytes, signs, at = 0) => signs.every((sign, index) => bytes[at + index] === sign);
const letters = (bytes, from, to) => String.fromCharCode(...bytes.subarray(from, to));

/** What a picture is, from its first bytes. A wrong ending of the name does no harm. */
export function pictureType(bytes, extension = "") {
  if (starts(bytes, [0x89, 0x50, 0x4e, 0x47])) return "image/png";
  if (starts(bytes, [0xff, 0xd8, 0xff])) return "image/jpeg";
  if (letters(bytes, 0, 4) === "GIF8") return "image/gif";
  if (letters(bytes, 0, 4) === "RIFF" && letters(bytes, 8, 12) === "WEBP") return "image/webp";
  if (letters(bytes, 0, 2) === "BM") return "image/bmp";
  if (starts(bytes, [0, 0, 1, 0])) return "image/x-icon";
  if (starts(bytes, [0x49, 0x49, 0x2a, 0]) || starts(bytes, [0x4d, 0x4d, 0, 0x2a])) return "image/tiff";
  if (letters(bytes, 4, 8) === "ftyp") {
    const brand = letters(bytes, 8, 12);
    if (brand === "avif" || brand === "avis") return "image/avif";
    if (/^(?:hei|hev|mif1|msf1)/.test(brand)) return "image/heic";
  }
  if (extension === "svg" && /<svg[\s>]/i.test(letters(bytes, 0, Math.min(bytes.length, 4096)))) {
    return "image/svg+xml";
  }
  return "";
}

const failure = (why) => Object.assign(new Error(why), { why });

export async function showPicture({ stage, bytes, extension, tell }) {
  const type = pictureType(bytes, extension);
  if (!type) throw failure("damaged");
  const address = URL.createObjectURL(new Blob([bytes], { type }));
  const image = document.createElement("img");
  image.alt = "";
  image.decoding = "async";
  image.src = address;
  try {
    await image.decode();
  } catch {
    // An SVG without a size of its own does not decode, and still shows.
    if (type !== "image/svg+xml" || !image.complete || !image.naturalWidth) {
      URL.revokeObjectURL(address);
      throw failure(["image/heic", "image/tiff", "image/avif"].includes(type) ? "picture-kind" : "damaged");
    }
  }
  const box = add(stage, "div", "picture");
  box.tabIndex = 0;
  const sheet = add(box, "div", "picture-sheet");
  sheet.append(image);
  let wish = "page";
  let scale = 1;
  let turned = 0;

  function layout() {
    const across = turned % 2 ? image.naturalHeight : image.naturalWidth;
    const down = turned % 2 ? image.naturalWidth : image.naturalHeight;
    const wide = Math.max(box.clientWidth, 40);
    const high = Math.max(box.clientHeight, 40);
    const fit = Math.min(wide / across, high / down);
    // A small picture is not blown up; a drawing has no size of its own.
    const next = wish === "page" ? (type === "image/svg+xml" ? fit : Math.min(fit, 1)) : wish;
    const middle = [(box.scrollLeft + wide / 2) / Math.max(box.scrollWidth, 1),
      (box.scrollTop + high / 2) / Math.max(box.scrollHeight, 1)];
    scale = next;
    sheet.style.width = `${Math.round(across * scale)}px`;
    sheet.style.height = `${Math.round(down * scale)}px`;
    image.style.width = `${Math.round(image.naturalWidth * scale)}px`;
    image.style.height = `${Math.round(image.naturalHeight * scale)}px`;
    image.style.transform = `translate(-50%, -50%) rotate(${turned * 90}deg)`;
    box.scrollLeft = middle[0] * box.scrollWidth - wide / 2;
    box.scrollTop = middle[1] * box.scrollHeight - high / 2;
    tell({ is: "zoom", percent: Math.round(scale * 100) });
  }

  function zoom(by) {
    if (by === "page" || by === "width") wish = "page";
    else if (by === "in" || by === "out") {
      wish = Math.min(Math.max(scale * (by === "in" ? 1.25 : 0.8), 0.02), 16);
    } else if (typeof by === "number" && by > 0) wish = Math.min(by, 16);
    layout();
  }

  let held = null;
  box.addEventListener("dblclick", () => zoom(wish === "page" ? Math.max(1, scale * 2) : "page"));
  box.addEventListener("pointerdown", (event) => {
    if (event.pointerType !== "mouse" || event.button !== 0) return;
    held = { x: event.clientX + box.scrollLeft, y: event.clientY + box.scrollTop };
    box.setPointerCapture(event.pointerId);
    event.preventDefault();
    box.focus({ preventScroll: true });
  });
  box.addEventListener("pointermove", (event) => {
    if (!held) return;
    box.scrollLeft = held.x - event.clientX;
    box.scrollTop = held.y - event.clientY;
  });
  const drop = () => { held = null; };
  box.addEventListener("pointerup", drop);
  box.addEventListener("pointercancel", drop);
  const sizes = new ResizeObserver(layout);
  sizes.observe(box);
  layout();
  return {
    zoom,
    turn() {
      turned = (turned + 1) % 4;
      layout();
    },
    focus: () => box.focus({ preventScroll: true }),
    release() {
      sizes.disconnect();
      URL.revokeObjectURL(address);
      box.remove();
    },
  };
}

// The name of the kind that browsers know. They look into the file anyway.
const FILM = { webm: "video/webm", ogv: "video/ogg", mkv: "video/webm", mk3d: "video/webm" };
const SOUND = {
  mp3: "audio/mpeg", mp2: "audio/mpeg", m2a: "audio/mpeg", mpa: "audio/mpeg", m4a: "audio/mp4",
  m4b: "audio/mp4", aac: "audio/aac", wav: "audio/wav", flac: "audio/flac", ogg: "audio/ogg",
  oga: "audio/ogg", opus: "audio/ogg", mka: "audio/webm", aif: "audio/aiff", aiff: "audio/aiff",
};

export async function showMedia({ stage, bytes, extension, kind }) {
  const isFilm = kind === "film";
  const type = isFilm ? FILM[extension] || "video/mp4" : SOUND[extension] || "";
  const address = URL.createObjectURL(new Blob([bytes], { type }));
  const box = add(stage, "div", isFilm ? "film" : "sound");
  if (!isFilm) add(box, "div", "sound-sign").setAttribute("aria-hidden", "true");
  const media = add(box, isFilm ? "video" : "audio");
  media.controls = true;
  media.playsInline = true;
  media.preload = "auto";
  try {
    await new Promise((ready, failed) => {
      media.addEventListener("loadedmetadata", ready, { once: true });
      media.addEventListener("error", failed, { once: true });
      media.src = address;
    });
    // A film whose picture the browser cannot decode would only be heard.
    if (isFilm && !media.videoWidth) throw failure("media-kind");
  } catch {
    URL.revokeObjectURL(address);
    box.remove();
    throw failure("media-kind");
  }
  return {
    focus: () => media.focus({ preventScroll: true }),
    release() {
      media.pause();
      media.removeAttribute("src");
      media.load();
      URL.revokeObjectURL(address);
      box.remove();
    },
  };
}
