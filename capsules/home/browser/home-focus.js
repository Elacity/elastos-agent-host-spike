/* A question of Home takes the keyboard. This gives it back to where it was.
   When that was an app, this page knows only the frame of the active shell, so
   the shell is asked to hand the keyboard on (home-gui-shell.js). */

export const RESTORE_FOCUS_MESSAGE = "home:restore-focus";

export function rememberFocus(doc = globalThis.document) {
  const before = doc?.activeElement;
  return () => {
    if (!before?.isConnected) return;
    before.focus({ preventScroll: true });
    before.contentWindow?.postMessage({ type: RESTORE_FOCUS_MESSAGE }, "*");
  };
}
