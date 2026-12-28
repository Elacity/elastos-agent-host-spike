// A press on a control of Home's top page that is drawn over a capsule frame.
//
// Home's top page and the frames under it run in different processes, and the
// browser sends a pointer event to the page it last drew at that spot. Until
// it has drawn a prompt, sheet or bar that Home has just shown, a press on it
// goes to the frame underneath and Home never hears of it; the driver still
// reports the press as done. A pointer move goes the same way as a press, so
// the pointer is put on the control until Home's own page reports a move
// there. From then on a press at that spot reaches Home.
//
// Only the move is repeated, never the press, and nothing here sleeps.

export const POINTER_REACH_TIMEOUT_MS = 3000;

// Puts the pointer on `control`, a locator in Home's top page, and returns
// once that page has seen the pointer move on it.
export async function pointerOnTopPageControl(control, {
  label = String(control),
  timeout = POINTER_REACH_TIMEOUT_MS,
  now = Date.now,
} = {}) {
  const deadline = now() + timeout;
  for (let step = 0; ; step += 1) {
    const reached = await control.evaluate((node, first) => {
      // Home can draw the control anew between two moves. The new one listens too.
      if (first || node.__pointerReached === undefined) {
        node.__pointerReached = false;
        node.addEventListener("mousemove", () => { node.__pointerReached = true; }, { once: true });
      }
      return node.__pointerReached;
    }, step === 0);
    if (reached) return;
    if (now() > deadline) {
      throw new Error(`${label}: the pointer did not reach this control of Home's page within ${timeout} ms`);
    }
    await control.hover({ timeout });
  }
}

// The same, then one press.
export async function pressTopPageControl(control, options = {}) {
  await pointerOnTopPageControl(control, options);
  await control.click();
}

// Brings one of several tabs to the front, with all of its page within reach.
//
// Full Chromium without a window, on a Mac, gives a tab that comes back to the
// front about 80 px less than its page is high. The page looks the same, but a
// frame of another process hears no pointer in that lowest strip: the press
// goes to the top page. In a visible window, in the headless shell and on Linux
// this does not happen. The same size again changes nothing, another one does.
export async function bringPageToFront(page) {
  const size = page.viewportSize();
  await page.bringToFront();
  await page.setViewportSize({ ...size, height: size.height + 1 });
  await page.setViewportSize(size);
}
