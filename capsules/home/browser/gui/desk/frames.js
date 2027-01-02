// What stands for an app in a window: the frame of its page, or in Home's own
// page the element in which Home draws it (screen-here.js).
export const FRAMES = "iframe, [data-frame]";

/** The one that this node is, or is in, or null. */
export const frameOf = (node) => node?.closest?.(FRAMES) ?? null;

/** Takes the keyboard out of an app and gives it to nobody on the desktop. Safari
    leaves it in a frame that is only told to let go, so `root` has it for a moment. */
export function letGo(root) {
  root.tabIndex = -1;
  root.focus({ preventScroll: true });
  root.blur();
}
