// Home owns the read. The desktop owns the URL until a replacement is ready.
// `home` is the way to Home's page for what is no frame of it (desk/here.js).
export function createHomeBackgroundImage({ homeOrigin, homeToken, apply, onError = () => {}, home = null }) {
  let shown = "";
  let pending = null;
  let objectUrl = "";

  function replace(key, url) {
    const previous = objectUrl;
    shown = key;
    objectUrl = url;
    apply(url);
    if (previous) URL.revokeObjectURL(previous);
  }

  function cancel() {
    if (!pending) return;
    clearTimeout(pending.timer);
    if (pending.url) URL.revokeObjectURL(pending.url);
    pending = null;
  }

  function fail() {
    cancel(); // A later summary can retry the read.
    onError();
  }

  const { post, hear } = home || {
    post: (message) => window.top.postMessage(message, homeOrigin),
    hear: (act) => window.addEventListener("message", (event) => {
      if (event.source === window.top && event.origin === homeOrigin) act(event.data);
    }),
  };
  hear((data) => {
    if (data?.type !== "home:background-image-result"
      || !pending || data.requestId !== pending.id || pending.url) return;
    const blob = data.blob;
    if (!(blob instanceof Blob) || !blob.size || blob.size > 5 * 1024 * 1024
      || !["image/png", "image/jpeg", "image/webp", "image/gif"].includes(blob.type)) {
      fail();
      return;
    }
    // A type and a size do not tell us whether the page can show these bytes.
    const request = pending;
    const image = new window.Image();
    image.onload = () => {
      if (pending !== request) return;
      clearTimeout(request.timer);
      pending = null;
      replace(request.key, request.url);
    };
    image.onerror = () => { if (pending === request) fail(); };
    request.url = URL.createObjectURL(blob);
    image.src = request.url;
  });

  // Home versions each person's picture within a separate cache scope.
  function scope(key) {
    return /^\/api\/apps\/home\/appearance\/background-image\?scope=([^&]+)&v=/.exec(key)?.[1];
  }

  function update(imageKey) {
    const next = typeof imageKey === "string" ? imageKey : "";
    if (next === pending?.key) return;
    cancel();
    if (next === shown) return;
    if (shown && (!scope(next) || scope(next) !== scope(shown))) replace("", "");
    if (!next) return;
    const id = window.crypto.randomUUID();
    pending = { id, key: next, timer: setTimeout(fail, 15_000) };
    post({ type: "home:background-image", requestId: id, homeToken });
  }

  function forget() {
    cancel();
    replace("", "");
  }
  window.addEventListener("pagehide", forget);
  return {
    update, setHomeToken(value) { homeToken = value; },
    /** What showed the picture goes, and the page stays. */
    dispose() {
      window.removeEventListener("pagehide", forget);
      forget();
    },
  };
}
