// Which files Viewer opens, and as what. The name decides which reader is
// asked; the reader then looks at the bytes themselves.
//
// The same list stands in capsule.json, and Home's own copy of it is
// `file_viewer.rs`. `kinds.test.mjs` and a test of Home keep the three equal.

import "./words.js";
const KINDS = {
  pdf: ["pdf"],
  picture: [
    "png", "jpg", "jpeg", "jfif", "gif", "webp", "avif", "bmp", "ico", "svg",
    "heic", "heif", "tif", "tiff",
  ],
  film: [
    "mp4", "m4v", "mov", "webm", "ogv", "mkv", "mk3d", "3gp", "3g2", "avi",
    "mpg", "mpeg", "vob", "m2t", "m2ts", "mts", "wmv", "asf", "flv", "f4v",
  ],
  sound: [
    "mp3", "mp2", "m2a", "mpa", "m4a", "m4b", "aac", "wav", "flac", "ogg",
    "oga", "opus", "mka", "wma", "aif", "aiff",
  ],
  table: ["csv", "tsv", "xlsx", "xlsm", "ods"],
  words: ["docx", "docm", "odt"],
  slides: ["pptx", "pptm", "ppsx", "odp"],
  text: [
    "json", "log", "xml", "yaml", "yml", "toml", "ini", "srt", "vtt",
    "html", "htm", "css", "js", "mjs", "rs", "py", "sh", "sql",
  ],
};

const BY_EXTENSION = new Map(
  Object.entries(KINDS).flatMap(([kind, extensions]) => extensions.map((name) => [name, kind])),
);

export const EXTENSIONS = Object.freeze([...BY_EXTENSION.keys()]);

export function extensionOf(name) {
  const text = String(name || "").toLowerCase();
  const dot = text.lastIndexOf(".");
  return dot > 0 || (dot === 0 && text.length > 1) ? text.slice(dot + 1) : "";
}

/** `pdf`, `picture`, `film`, `sound`, `table`, `words`, `slides`, `text`, or "". */
export function kindOf(name) {
  return BY_EXTENSION.get(extensionOf(name)) || "";
}

/** The kind in a person's words. */
export function kindInWords(name) {
  switch (kindOf(name)) {
    case "pdf": return "PDF";
    case "picture": return say("file-viewer.picture");
    case "film": return say("file-viewer.film");
    case "sound": return say("file-viewer.sound");
    case "table": return say("file-viewer.table");
    case "words": return say("file-viewer.document");
    case "slides": return say("file-viewer.slides");
    case "text": return say("file-viewer.text");
    default: return say("file-viewer.file");
  }
}

/** Kinds whose view leaves out how the original page is laid out. */
export function isReadingView(name) {
  const extension = extensionOf(name);
  return ["words", "slides"].includes(kindOf(name))
    || ["xlsx", "xlsm", "ods"].includes(extension);
}
