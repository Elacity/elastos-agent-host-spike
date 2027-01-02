// The keys of Home that also work inside an app that did not use them itself
// (docs/HOME_FOR_EVERYBODY.md). The pages of apps pass the same ones on
// (elastos-keyboard.js).
export const writes = (node) => Boolean(node?.closest?.("input:not([type=checkbox],[type=radio],[type=button],[type=range]),textarea,select,[contenteditable=true]"));
export function homeKey({ key, code, altKey: alt, ctrlKey: ctrl, metaKey: meta, shiftKey: shift }, inText) {
  const primary = (ctrl || meta) && !(ctrl && meta);
  if (key === "F6" && !alt && !ctrl && !meta) return shift ? "previous-area" : "next-area";
  if (key === "Tab" && alt && !primary) return "windows";
  if (code === "Space" && primary && !alt && !shift) return "search";
  if (key === "`" && primary && !alt && !shift) return "next-window";
  if (key === "/" && primary && !alt && !shift) return "shortcuts";
  // These also mean something to a person who is writing.
  if (inText) return "";
  if (key === "F3" && !alt && !primary) return "overview";
  if (primary && alt && !shift) return { ArrowLeft: "window-left", ArrowRight: "window-right", ArrowUp: "window-larger", ArrowDown: "window-smaller" }[key] || "";
  if (primary && !alt && !shift) return { w: "close-window", W: "close-window", m: "minimize-window", M: "minimize-window" }[key] || "";
  return "";
}
