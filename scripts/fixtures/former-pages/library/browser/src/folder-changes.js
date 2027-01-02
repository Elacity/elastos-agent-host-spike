// What Home says about a change is enough to show it: the open folder is not
// listed again because one of its files changed.
import { parentUri } from "./model.js?v=home-sixth-1";

/** The items of these changes that are no longer at their old place. */
const GONE = {
  rename: (event) => event.details?.old_uri,
  move: (event) => event.details?.old_uri,
  trash: (event) => event.details?.original_uri,
  restore: (event) => event.details?.trash_uri,
  delete_permanently: (event) => event.uri,
};
/** The changes that carry the item as it is now. */
const CARRIES = new Set([
  "write", "mkdir", "rename", "move", "copy", "trash", "restore", "publish", "unpublish", "repair", "compress_archive",
  "share_with_person", "stop_sharing_with_person",
]);
/** What a row shows and offers. An item where all of this is the same did not change. */
const SHOWN = [
  "revision", "kind", "name", "mime", "size", "modified_at", "content_cid", "published", "published_cid", "shared", "shared_with",
  "availability", "blocked_reason", "capabilities", "viewers",
];
/** With more at once, some may have been left out. */
const MOST_CHANGES = 64;

const clean = (uri) => String(uri || "").replace(/\/+$/, "");

/**
 * The folder's items after these changes, or null when only a new listing can
 * tell: for a change that is not known here, for one that carries another item
 * than the one it is about, and for one below a folder that is listed, because
 * that folder has a new revision then.
 */
export function itemsAfter(objects, folderUri, events) {
  if (events.length > MOST_CHANGES) return null;
  const folder = clean(folderUri);
  const changed = new Map();
  for (const event of events) {
    const item = event.details?.object;
    const now = CARRIES.has(event.op) ? clean(item?.uri) : "";
    const gone = clean(GONE[event.op]?.(event));
    if (!gone && !now) return null;
    if (CARRIES.has(event.op) && (item?.schema !== "elastos.library.object/v1" || !item.revision)) return null;
    // A protected file is told with the new item that was made from it. How the file itself is now is not in that.
    if (now && now !== clean(event.uri)) return null;
    for (const uri of [gone, now]) {
      if (uri === folder || (uri.startsWith(`${folder}/`) && parentUri(uri) !== folder)) return null;
    }
    if (gone && parentUri(gone) === folder) changed.set(gone, null);
    if (now && parentUri(now) === folder) changed.set(now, item);
  }
  if (!changed.size) return objects;
  const next = [];
  let differs = false;
  for (const object of objects) {
    if (!changed.has(object.uri)) {
      next.push(object);
      continue;
    }
    const item = changed.get(object.uri);
    changed.delete(object.uri);
    if (item && SHOWN.every((field) => JSON.stringify(item[field]) === JSON.stringify(object[field]))) {
      next.push(object);
      continue;
    }
    differs = true;
    if (item) next.push(item);
  }
  for (const item of changed.values()) {
    if (!item) continue;
    differs = true;
    next.push(item);
  }
  return differs ? next : objects;
}
