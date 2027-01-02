// Home can have more than one question open. A modal dialog lies over every prompt
// (the face of a locked Home is none), and of two prompts the later one on the page
// lies over the other. Escape and Tab belong to the one on top.
export function topQuestion(page = globalThis.document) {
  const last = (selector) => [...(page?.querySelectorAll?.(selector) || [])].at(-1) || null;
  return last("dialog:modal") || last(".home-prompt:not([hidden])");
}

export function isTopQuestion(prompt, page) {
  const top = topQuestion(page);
  return top === null || top === prompt;
}

/** Tab goes round the buttons of a question. Behind them it would reach what the question covers. */
export function keepTab(event, prompt) {
  // elastos-keyboard.js has brought it round already.
  if (event?.key !== "Tab" || event.defaultPrevented) return;
  event.preventDefault();
  const buttons = [...prompt.querySelectorAll("button")].filter((button) => !button.disabled && !button.closest("[hidden]"));
  const at = buttons.indexOf(prompt.ownerDocument.activeElement);
  buttons.at(event.shiftKey ? Math.max(at, 0) - 1 : (at + 1) % buttons.length)?.focus();
}
