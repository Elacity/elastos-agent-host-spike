// The words of the view, in the language of the person. The view writes English
// and puts every name, search and text of somebody's own choosing between two
// marks. Those stay as they are, also when they are spelled like a word of Home
// (docs/WORDS.md).
import "./view-words.js";

const VIEW = "home-desk";

export const said = (text) => say.marked(text, VIEW);

// The menus of an app: its own words, and the ones that Home adds to them.
export const saidMenu = (text) => {
  const words = said(text);
  return words === text ? say.again(text, "home-gui") : words;
};

/** A text without the marks, for a field that a person writes in. */
export const plain = (text) => text.replace(/[⁨⁩]/g, "");
