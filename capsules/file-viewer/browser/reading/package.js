// An office file is a packed folder of XML files and pictures. This opens one
// part of it at a time, and never more than a set number of bytes in all.

import "../words.js";
import { MAX_UNPACKED_BYTES } from "./limits.js";
import { attribute, children, DamagedFile, tree } from "./xml.js";
import { listEntries, readEntry } from "./zip.js";

const PICTURES = {
  png: "image/png", jpg: "image/jpeg", jpeg: "image/jpeg", gif: "image/gif",
  bmp: "image/bmp", webp: "image/webp", svg: "image/svg+xml",
};

export class LockedFile extends Error {
  constructor() {
    super(say("file-viewer.this_file_is_locked_with_a_password"));
    this.name = "LockedFile";
  }
}

// An office file with a password is no packed folder. It begins like the
// office files of before 2007.
function isOlderContainer(bytes) {
  const signs = [0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1];
  return signs.every((sign, at) => bytes[at] === sign);
}

function decode(bytes) {
  if (bytes[0] === 0xff && bytes[1] === 0xfe) return new TextDecoder("utf-16le").decode(bytes);
  if (bytes[0] === 0xfe && bytes[1] === 0xff) return new TextDecoder("utf-16be").decode(bytes);
  return new TextDecoder("utf-8").decode(bytes);
}

/** `xl/worksheets/sheet1.xml` for `worksheets/sheet1.xml` named in `xl/workbook.xml`. */
export function resolvePart(from, target) {
  const parts = target.startsWith("/") ? [] : from.split("/").slice(0, -1);
  for (const part of target.split("/")) {
    if (part === "" || part === ".") continue;
    if (part === "..") parts.pop();
    else parts.push(part);
  }
  return parts.join("/");
}

export function openPackage(bytes) {
  if (isOlderContainer(bytes)) throw new LockedFile();
  const entries = new Map();
  for (const entry of listEntries(bytes)) {
    entries.set(entry.name, entry);
    entries.set(entry.name.toLowerCase(), entry);
  }
  let left = MAX_UNPACKED_BYTES;

  async function read(name) {
    const entry = entries.get(name) || entries.get(name.toLowerCase());
    if (!entry) return null;
    if (entry.uncompressedSize > left) throw new DamagedFile(say("file-viewer.this_file_is_too_large_to_show"));
    left -= entry.uncompressedSize;
    return readEntry(bytes, entry);
  }

  async function text(name) {
    const part = await read(name);
    return part && decode(part);
  }

  async function xml(name) {
    // OpenDocument can mark the content as locked inside an ordinary archive.
    if (name === "content.xml") {
      const manifest = await text("META-INF/manifest.xml");
      if (manifest?.includes("encryption-data")) {
        const root = children(tree(manifest), "manifest")[0];
        for (const entry of children(root, "file-entry")) {
          if (attribute(entry.attributes, "full-path") === name && children(entry, "encryption-data").length) {
            throw new LockedFile();
          }
        }
      }
    }
    const words = await text(name);
    return words === null ? null : tree(words);
  }

  return {
    has: (name) => entries.has(name) || entries.has(name.toLowerCase()),
    read,
    text,
    xml,
    /** What the names `rId1`, `rId2` of one part stand for. */
    async links(name) {
      const slash = name.lastIndexOf("/");
      const at = `${name.slice(0, slash + 1)}_rels/${name.slice(slash + 1)}.rels`;
      const found = new Map();
      const top = await xml(at);
      for (const link of children(children(top, "Relationships")[0], "Relationship")) {
        const id = attribute(link.attributes, "Id");
        const target = attribute(link.attributes, "Target") || "";
        const outside = attribute(link.attributes, "TargetMode") === "External";
        if (id) {
          found.set(id, {
            type: (attribute(link.attributes, "Type") || "").split("/").pop(),
            target: outside ? target : resolvePart(name, target),
            outside,
          });
        }
      }
      return found;
    },
    /** `{type, bytes}` of a picture a page can show, or null. */
    async picture(name) {
      const type = PICTURES[name.slice(name.lastIndexOf(".") + 1).toLowerCase()];
      if (!type) return null;
      const found = await read(name);
      return found && { type, bytes: found };
    },
  };
}
