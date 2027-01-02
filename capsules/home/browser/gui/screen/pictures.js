// The pictures of one window: asked for once, kept while they are of use, and
// let go with the window. An address made here is one of Home's own page, so
// what stands behind it is a picture, whatever the answer calls itself.
import { Refused } from "./link.js";

const KINDS = new Set(["image/png", "image/jpeg", "image/webp", "image/gif"]);
// All pictures of an app together, as in the contract (elastos-frame-rules, v3).
const MOST = 64 * 1024 * 1024;
const MANY = 600;

export function createPictures({ link, life }) {
  // What was asked for last stands last.
  const kept = new Map();
  let whole = 0;

  function letGo(name) {
    const picture = kept.get(name);
    if (!picture) return;
    kept.delete(name);
    picture.gone = true;
    if (picture.url) URL.revokeObjectURL(picture.url);
    whole -= picture.size;
  }

  function get(kind, name) {
    const key = `${kind}:${name}`;
    const known = kept.get(key);
    if (known) {
      kept.delete(key);
      kept.set(key, known);
      return known.address;
    }
    const own = { url: "", size: 0, gone: false, address: null };
    own.address = link.picture(kind, name).then((blob) => {
      if (!KINDS.has(blob.type)) throw new Refused("invalid", "");
      // There is a newer one, or nobody looks any more.
      if (own.gone) throw new DOMException("", "AbortError");
      own.url = URL.createObjectURL(blob);
      own.size = blob.size;
      whole += blob.size;
      for (const other of kept.keys()) {
        if (whole <= MOST && kept.size <= MANY) break;
        if (other !== key) letGo(other);
      }
      return own.url;
    });
    own.address.catch(() => { if (kept.get(key) === own) kept.delete(key); });
    kept.set(key, own);
    return own.address;
  }

  life.ends(() => { for (const name of [...kept.keys()]) letGo(name); });
  return {
    get,
    /** The app changed these pictures of its own. */
    changed: (names) => { for (const name of names) letGo(`own:${name}`); },
  };
}
