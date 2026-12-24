// Home can have more than one question open. A dialog lies over every prompt, and
// of two prompts the later one on the page lies over the other. Escape and Tab
// belong to the one on top.
export function topQuestion(page = globalThis.document) {
  const last = (selector) => [...(page?.querySelectorAll?.(selector) || [])].at(-1) || null;
  return last("dialog[open]") || last(".home-prompt:not([hidden])");
}

export function isTopQuestion(prompt, page) {
  const top = topQuestion(page);
  return top === null || top === prompt;
}
