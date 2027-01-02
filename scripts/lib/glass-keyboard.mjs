/** The keyboard of glass, as Home's own page meets it: the screen loses its lower
    part, and the page stays as high as it is. `height` 0 puts it away. Home hears of
    it through home-keyboard-inset.js, which has to be at work in the page. */
export const glassKeyboard = (page, height) => page.evaluate((covered) => {
  Object.defineProperty(visualViewport, "height", { configurable: true, value: innerHeight - covered });
  visualViewport.dispatchEvent(new Event("resize"));
}, height);
