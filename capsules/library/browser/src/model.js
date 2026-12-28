import "../yes-no-sheet.js?v=yes-no-sheet-1";
import { formatBytes } from "../byte-format.js?v=download-progress-20261112";
export function escapeHtml(value) {
  return String(value || "")
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

// A name from outside stays in its own element on a yes-or-no sheet.
// Direction marks become a visible sign. The stored name does not change.
export const outsideNameHtml = elastosSheet.nameHtml;

export function shortUri(uri) {
  if (!uri) return "";
  if (uri.length <= 44) return uri;
  return uri.slice(0, 24) + "..." + uri.slice(-14);
}

export function baseName(uri) {
  const clean = String(uri || "").replace(/\/+$/, "");
  return clean.split("/").pop() || "Library";
}

export function parentUri(uri) {
  const clean = String(uri || "").replace(/\/+$/, "");
  const index = clean.lastIndexOf("/");
  return index > "localhost://".length ? clean.slice(0, index) : clean;
}

// Home keeps a name as the person wrote it.
export function childUri(parent, name) {
  if (/[/\\]/.test(name)) throw new Error("A name cannot contain / or \\.");
  return String(parent || "").replace(/\/+$/, "") + "/" + name;
}

// The longest place root that holds the URI, or null.
export function matchRoot(roots, uri) {
  const value = String(uri || "");
  return (Array.isArray(roots) ? roots : [])
    .filter((root) => value === root.uri || value.startsWith(root.uri + "/"))
    .sort((left, right) => right.uri.length - left.uri.length)[0] || null;
}

// The place path to a URI as the breadcrumbs show it: the root's label, then
// each decoded segment. Empty when no root holds the URI.
export function pathCrumbs(roots, uri) {
  const root = matchRoot(roots, uri);
  if (!root) return [];
  const crumbs = [{ label: root.label, uri: root.uri }];
  let cursor = root.uri;
  for (const segment of String(uri).slice(root.uri.length + 1).split("/").filter(Boolean)) {
    cursor += "/" + segment;
    crumbs.push({ label: decodeSegment(segment), uri: cursor });
  }
  return crumbs;
}

function decodeSegment(segment) {
  try {
    return decodeURIComponent(segment);
  } catch {
    return segment;
  }
}

// A Mac's disks and ZIPs write "ä" as an "a" and a mark; both spellings are one name.
export function nameKey(name) {
  return String(name || "").normalize("NFC").toLowerCase();
}

export function nextObjectName(objects, base, extension = "") {
  const existing = new Set(objects.map((object) => nameKey(object.name)));
  const initial = `${base}${extension}`;
  if (!existing.has(nameKey(initial))) return initial;
  for (let index = 2; index < 1000; index += 1) {
    const candidate = `${base} ${index}${extension}`;
    if (!existing.has(nameKey(candidate))) return candidate;
  }
  return `${base} ${Date.now()}${extension}`;
}

// The end of a file name that says what kind of file it is, or "".
export function nameEnding(name) {
  return String(name || "").match(/(?<=.)(?:\.tar)?\.(?=[^.]*[a-z])[a-z0-9]{1,10}$/i)?.[0] || "";
}

// A name that nobody else has, cut because a name has at most 255 bytes.
export function nameOfItsOwn(name) {
  const ending = nameEnding(name), start = [...name.slice(0, name.length - ending.length)];
  return `${start.slice(0, 40).join("")} ${crypto.randomUUID()}${ending}`;
}

// A window stands there, or somebody types a name.
export const isTaken = (dialog) => !dialog.classList.contains("hidden") || dialog.ownerDocument.activeElement?.matches(".rename-input");

export function isDirectory(object) {
  return object && object.kind === "directory";
}

// A link is shown and can be moved or deleted. Library never follows it.
export function isLink(object) {
  return !!object && object.kind === "link";
}

export const LINK_TEXT = "This is a link. Library does not open links. Open the file or folder where it really is.";

export function copiedText(message, results) {
  const links = results.reduce((sum, result) => sum + Number(result?.links_left_out || 0), 0);
  if (!links) return message;
  return `${message} ${links === 1 ? "1 link was" : `${links} links were`} not copied.`;
}

// Where an earlier try was stopped, Library does not know what is missing: it says
// where to look. Places in different folders are named with their folder.
function secondPlaceText(result, done) {
  const { object, stopped_in: earlier } = result || {};
  if (!earlier?.length) return "";
  const beside = earlier.every((place) => parentUri(place) === parentUri(object.uri));
  const shown = (place) => beside ? baseName(place) : place.replace(/^localhost:\/\/[^/]+\/[^/]+\//, "");
  return `${done} as ${shown(object.uri)}. An earlier try was stopped. If something is missing, look in ${earlier.map(shown).join(" and ")} too.`;
}

export function movedText(message, results, done = "Moved") {
  const second = results.map((result) => secondPlaceText(result, done)).filter(Boolean);
  if (second.length) message = [...(results.length > 1 ? [message] : []), ...second].join(" ");
  const links = results.reduce((sum, result) => sum + Number(result?.links_left_behind || 0), 0);
  if (!links) return message;
  return `${message} ${links === 1 ? "1 link" : `${links} links`} stayed in the old folder.`;
}

export function inTrash(object) {
  return isTrashUri(object?.uri);
}

export function isTrashUri(uri) {
  const value = String(uri || "");
  return value.includes("/.Trash/");
}

export function isTrashRootUri(uri) {
  return String(uri || "").endsWith("/.Trash");
}

export function isBlockedObject(object) {
  return !!object?.blocked_reason;
}

const PROTECTION_LABELS = {
  protected_principal_root_object_damaged: "Damaged or not readable here",
  protected_principal_root_object_not_encrypted: "Not encrypted",
};

export function protectionLabel(object) {
  const reason = object?.blocked_reason;
  if (!reason) return "ok";
  return PROTECTION_LABELS[reason] || reason;
}

export function hasCapability(object, capability) {
  const capabilities = object && object.capabilities;
  return !Array.isArray(capabilities) || capabilities.includes(capability);
}

export function isWebSpaceUri(uri) {
  const value = String(uri || "").replace(/\/+$/, "");
  return value === "localhost://WebSpaces" || value.startsWith("localhost://WebSpaces/");
}

// Documents reads a text of up to 16 KiB. Library shows a longer one itself.
const DOCUMENTS_MAX_BYTES = 16 * 1024;

export function viewerOptions(object) {
  const viewers = Array.isArray(object && object.viewers) ? object.viewers : [];
  return Number(object?.size || 0) > DOCUMENTS_MAX_BYTES ? viewers.filter((viewer) => viewer?.id !== "documents") : viewers;
}

export function isArchiveObject(object) {
  if (!object || isDirectory(object)) return false;
  const capabilities = Array.isArray(object.capabilities) ? object.capabilities : [];
  const archiveSupport = object.metadata?.archive_support;
  const name = String(object.name || object.uri || "").toLowerCase();
  const mime = String(object.mime || "").toLowerCase();
  return viewerOptions(object).some((viewer) => viewer?.id === "archive-manager") ||
    !!archiveSupport ||
    capabilities.includes("extract_archive") ||
    isArchiveName(name) ||
    ["application/zip", "application/x-tar", "application/gzip", "application/x-7z-compressed"].includes(mime);
}

export function contentCid(object) {
  return String(object?.content_cid || "").trim();
}

export function publishedCid(object) {
  return String(object?.published_cid || "").trim();
}

// The link names the published version, never the file's current bytes.
export function publishedLink(object) {
  const cid = publishedCid(object);
  return cid ? `elastos://${cid}` : "";
}

// Names on each file the document of it that an earlier release published.
// That publication is apart from what Library shares. True when one changed.
export function markPublishedDocuments(objects, documents) {
  const published = new Map((documents || [])
    .filter((document) => document.latest_published_cid)
    .map((document) => [document.working_copy_uri, document.doc_did]));
  let changed = false;
  for (const object of objects) {
    const docDid = published.get(object.uri) || "";
    if (docDid === (object.published_document || "")) continue;
    object.published_document = docDid;
    changed = true;
  }
  return changed;
}

export const PUBLISH_CONFIRM_BODY = "Your contacts can get it while your Home is open.";

// A shared file whose last repair could not pin it again, as last known.
export function isSharingBroken(object) {
  const availability = object?.availability;
  const status = typeof availability === "string" ? availability : availability?.status;
  return !!object?.published && status === "repair_needed";
}

export function isProtectedContent(object) {
  return !!(object?.metadata?.protected_content || object?.protected_content);
}

export function canPublishObject(object) {
  return !!object &&
    !isDirectory(object) &&
    !inTrash(object) &&
    !isBlockedObject(object) &&
    !object.published &&
    hasCapability(object, "publish");
}

const LIBRARY_ERROR_TEXT = {
  empty_file: "Empty files can't be shared.",
  too_large: "This file is too large to share. Files up to 8 MiB can be shared.",
  stale_revision: "This file changed. Refresh Library and try again.",
  not_enough_space: "There is not enough free space on this computer. Make room, then upload again.",
  name_taken: "Something with this name is already there. Choose another name, or try again.",
  unsupported: "This file can't be shared from here.",
  unavailable: "Sharing isn't available right now. Try again.",
  changed_since_publish: "This file changed after you shared it. Stop sharing it first, then share it again.",
  copy_record_failed: "Home could not save the previous stored copy record.",
  copy_record_unreadable: "Home could not read the previous publication. Save a copy under a new name to share it.",
  published_withdraw_first: "Stop sharing this file before deleting it.",
  document_published: "This document is still published. In the Documents folder, choose Unpublish in its menu. Then you can rename, move or delete it.",
};

// Why the provider refused with `unsupported`, in plain words.
const UNSUPPORTED_REASON_TEXT = {
  folder: "Folders can't be shared.",
  protected: "Protected files can't be shared.",
  too_many_links: "This folder holds more than 4,096 links. Move the folders in it one by one.",
  link: "This is a link, or it is in a linked folder. Library does not open or copy it.",
};

// Plain words for a Library error code; empty for an unknown code.
export function libraryErrorText(error) {
  const code = String(error?.code || "");
  if (code === "unsupported") {
    return UNSUPPORTED_REASON_TEXT[String(error?.reason || "")] || LIBRARY_ERROR_TEXT.unsupported;
  }
  return LIBRARY_ERROR_TEXT[code] || "";
}

const TECHNICAL_TEXT = /\b(schema|projection|provider|adapter|capability|affordance|runtime|runtime-owned|launch token|hostcall|objects?|request failed|failed to fetch|unauthorized|forbidden|[45]\d\d)\b|engine_[a-z_]+/i;

// What a person reads when Home refused: known codes and Home's plain sentences
// as they are, a technical text as one general sentence. Home names the file
// that is in the way, and a name says nothing about the text around it.
export function homeErrorText(error, fallback = "Library action failed.") {
  const message = libraryErrorText(error) || String(error?.message || "").trim() || fallback;
  const judged = message.replace(/^(Home cannot open ).*(, so nothing )/s, "$1$2")
    .replace(/^((?:Extraction stopped: )?A file or folder named ").*(", so )|( Files extracted before this stay in ).*$/gs, "$1$2$3");
  return TECHNICAL_TEXT.test(judged) ? "Library action could not be completed." : message;
}

export function publishFailureText(error, name) {
  return libraryErrorText(error) || `${name || "This file"} could not be shared. Try again.`;
}

export function visibilityContract(object) {
  const visibility = object?.metadata?.visibility;
  if (visibility && typeof visibility === "object") return visibility;
  return { placement: inTrash(object) ? "trash" : "private_folder" };
}

export function previewKind(object) {
  if (!object || isDirectory(object)) return "";
  const mime = String(object.mime || "");
  const name = String(object.name || "").toLowerCase();
  if (mime.startsWith("image/")) return "image";
  if (mime.startsWith("video/")) return "video";
  if (mime.startsWith("audio/")) return "audio";
  if (
    mime.startsWith("text/") ||
    [
      ".txt",
      ".md",
      ".json",
      ".csv",
      ".log",
      ".html",
      ".css",
      ".js",
      ".ts",
      ".rs",
      ".toml",
      ".yaml",
      ".yml",
    ].some((ext) => name.endsWith(ext))
  ) {
    return "text";
  }
  return "";
}

export function canPreviewObject(object) {
  return !!previewKind(object);
}

// The publish side refuses this type, so Library does not offer it either.
const UNPLACEABLE_PROTECTED_CONTENT_MIME = "application/octet-stream";

// Which protected item a file becomes once it is listed: "media" is the
// transcoded audio/video rendition, "object" is everything else.
export function protectedContentKindFor(mime) {
  const value = String(mime || "");
  return value.startsWith("video/") || value.startsWith("audio/") ? "media" : "object";
}

export function isRuntimeCustodyProtectable(object) {
  const capabilities = Array.isArray(object?.capabilities) ? object.capabilities : null;
  const mime = String(object?.mime || "");
  return !!(
    object &&
    !isDirectory(object) &&
    !inTrash(object) &&
    !isWebSpaceUri(object.uri) &&
    !object.published &&
    !object?.metadata?.readonly &&
    !object?.metadata?.protected_content &&
    mime !== "" &&
    mime !== UNPLACEABLE_PROTECTED_CONTENT_MIME &&
    capabilities?.includes("publish") &&
    capabilities.includes("protect")
  );
}

// A minted item's own mime is that of its capsule. The gateway records the
// asset's real one; what is older than capsules has only its own.
export function assetMimeForProtectedContent(object) {
  const recorded = object?.metadata?.protected_content?.asset_mime;
  return typeof recorded === "string" && recorded.trim() !== ""
    ? recorded
    : String(object?.mime || "");
}

export function viewerForProtectedContent(object) {
  return protectedContentKindFor(assetMimeForProtectedContent(object)) === "media"
    ? "elacity-player"
    : "elacity-reader";
}

export function iconFor(object) {
  if (inTrash(object)) return "icons/trash.svg";
  if (isDirectory(object)) return "icons/folder.svg";
  const mime = String(object.mime || "");
  const name = String(object.name || "").toLowerCase();
  if (mime.startsWith("image/")) return "icons/file-image.svg";
  if (mime.startsWith("video/")) return "icons/file-video.svg";
  if (mime.startsWith("audio/")) return "icons/file-audio.svg";
  if (mime.includes("pdf")) return "icons/file-pdf.svg";
  if (isArchiveName(name)) return "icons/file-zip.svg";
  if (name.endsWith(".json")) return "icons/file-json.svg";
  if (name.endsWith(".md")) return "icons/file-md.svg";
  if (mime.startsWith("text/")) return "icons/file-text.svg";
  return "icons/file.svg";
}

function isArchiveName(name) {
  return [
    ".zip",
    ".tar",
    ".tar.gz",
    ".tgz",
    ".tar.xz",
    ".txz",
    ".tar.bz2",
    ".tbz2",
    ".tar.zst",
    ".tzst",
    ".7z",
    ".rar",
    ".xz",
    ".bz2",
    ".zst",
    ".lz4",
    ".gz",
  ].some((extension) => name.endsWith(extension));
}

const KIND_WORDS = [
  ["PDF", /\/pdf$/, /\.pdf$/],
  ["Photo", /^image\//, /\.(jpe?g|png|gif|webp|heic|heif|avif|tiff?|bmp|svg)$/],
  ["Video", /^video\//, /\.(mp4|m4v|mov|mkv|webm|avi)$/],
  ["Music", /^audio\//, /\.(mp3|m4a|aac|flac|ogg|opus|wav)$/],
  ["Table", /spreadsheet|ms-excel|\/csv$/, /\.(xlsx?|ods|csv|numbers)$/],
  ["Slides", /presentation|ms-powerpoint/, /\.(pptx?|odp|key)$/],
  ["Document", /wordprocessing|msword|opendocument\.text|\/rtf$/, /\.(docx?|odt|rtf|pages)$/],
];

export const itemsText = (count) => `${count} item${count === 1 ? "" : "s"}`;

/** What a file is, in a word a person uses. Its exact type stands under Properties. */
export function kindWord(object) {
  if (isDirectory(object)) return "Folder";
  if (isLink(object)) return "Link";
  const mime = String(object?.mime || "").toLowerCase();
  const name = String(object?.name || "").toLowerCase();
  if (isArchiveName(name) || /\/(zip|gzip|x-tar|x-7z-compressed)$/.test(mime)) return "Packed files";
  const known = KIND_WORDS.find(([, type]) => type.test(mime)) || KIND_WORDS.find(([, , ending]) => ending.test(name));
  if (known) return known[0];
  return mime.startsWith("text/") ? "Text" : "File";
}

/** The day something was changed, as a person says it. The exact time stands under Properties. */
export function dayWord(timestamp, now = new Date()) {
  const value = Number(timestamp || 0);
  if (!value) return "-";
  const then = new Date(value * 1000);
  const midnight = (date) => Date.UTC(date.getFullYear(), date.getMonth(), date.getDate());
  const days = (midnight(now) - midnight(then)) / 86_400_000;
  if (days === 0) return "Today";
  if (days === 1) return "Yesterday";
  if (days > 1 && days < 7) return then.toLocaleDateString("en-GB", { weekday: "long" });
  return then.toLocaleDateString("en-GB", { day: "numeric", month: "long",
    ...(then.getFullYear() === now.getFullYear() ? {} : { year: "numeric" }) });
}

export function formatTime(timestamp) {
  const value = Number(timestamp || 0);
  if (!value) return "-";
  return new Date(value * 1000).toLocaleString();
}

export function base64ToBlob(data, mime) {
  const binary = atob(data || "");
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) {
    bytes[i] = binary.charCodeAt(i);
  }
  return new Blob([bytes], { type: mime || "application/octet-stream" });
}

export { formatBytes };
