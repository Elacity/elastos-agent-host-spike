/* The language that a person chose on this Home, kept in this browser, so that
 * the sign-in speaks it before Home has answered. Home's own page loads this
 * before its words. */
(() => {
  const CHOSEN = "elastos.ui.language";
  try {
    window.elastosHomeLanguage = window.localStorage.getItem(CHOSEN) || "";
  } catch {
    window.elastosHomeLanguage = "";
  }
  // "auto" forgets the choice: the browser decides again.
  window.elastosKeepHomeLanguage = (language) => {
    try {
      if (language && language !== "auto") window.localStorage.setItem(CHOSEN, language);
      else window.localStorage.removeItem(CHOSEN);
    } catch {
      // A browser may keep nothing. Home tells the language again after sign-in.
    }
  };
})();
