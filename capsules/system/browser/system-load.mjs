// System's document can arrive before its signed modules. An update restart
// refuses those fetches once; the same signed files load on the next try.
export const SYSTEM_MODULE_SPECIFIERS = Object.freeze([
  "./system-tabs.js?v=download-progress-20261112",
  "./model-management.js?v=download-progress-20261112",
  "./system.js?v=home-outside-name-2",
]);

export const MODULE_ATTEMPTS = 4;
export const SYSTEM_CUTOVER_ATTEMPTS = 2;
export const SYSTEM_CUTOVER_RELOAD_LIMIT = 2;

export function moduleRetryDelayMs(attempt) {
  return Math.min(500 * (attempt + 1), 5000);
}

// A failed dynamic import stays in the document's module map. The next try
// needs a different URL so the browser fetches the signed file again.
export function moduleAttemptSpecifier(specifier, generation, attempt) {
  if (generation === 0 && attempt === 0) {
    return specifier;
  }
  const separator = specifier.includes("?") ? "&" : "?";
  return `${specifier}${separator}retry=${generation}-${attempt}`;
}

export async function loadSystemModules(importModule, wait, generation = 0) {
  for (const specifier of SYSTEM_MODULE_SPECIFIERS) {
    let failure;
    for (let attempt = 0; attempt < MODULE_ATTEMPTS; attempt += 1) {
      if (attempt > 0) {
        await wait(moduleRetryDelayMs(attempt - 1));
      }
      const url = moduleAttemptSpecifier(specifier, generation, attempt);
      try {
        await importModule(url);
        failure = undefined;
        break;
      } catch (error) {
        failure = error;
      }
    }
    if (failure) {
      throw failure;
    }
  }
}

function waitForModule(delay) {
  return new Promise((resolve) => {
    setTimeout(resolve, delay);
  });
}

export function startSystemAfterCutover(generation = 0) {
  return loadSystemModules(
    (specifier) => import(specifier),
    waitForModule,
    generation,
  );
}
