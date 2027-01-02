// Home's own page for what an app may only ask for (`settings.open` in
// docs/UI_V03.md). The passphrase is not on it: Home asks for that itself.
const PAGES = Object.freeze({
  passkeys: { settings: "account" },
  recovery: { settings: "security" },
  update: { settings: "about", focus: "update" },
  storage: { settings: "storage" },
  models: { settings: "models" },
  agents: { settings: "agents" },
  connection: { settings: "about", focus: "connection" },
  numbers: { settings: "about", focus: "number" },
  licences: { settings: "about", focus: "licences" },
  permissions: { settings: "permissions" },
  language: { settings: "personalization", focus: "language" },
});

/** The query that opens this page. A name that is not known opens its start.
    Assistant opens the task. System can ask for the task or the controls. */
export function homesOwnPageQuery(page, agent, source, task = false) {
  return { view: "page", ...(Object.hasOwn(PAGES, page) ? PAGES[page] : {}),
    ...(page === "agents" && agent ? { focus: task || source === "assistant" ? `task:${agent}` : agent } : {}) };
}
