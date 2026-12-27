// A browser is several processes. When one of its helpers stands still, a step gets no answer, and a test's own limit can end first.
// Then nobody learns what the test waited for. That fits what GitHub showed on 19 and 27 Dec 2026: 50 s, and no other word.

// One question for each process a step needs. The browser remembers what it knows about the graphics, so only a picture asks that process.
async function silentProcesses(browser, wait) {
  if (browser.browserType().name() !== "chromium") return "not asked, this is not Chromium";
  const answer = async (name, question) => {
    let timer;
    const late = new Promise(resolve => { timer = setTimeout(resolve, wait, "no answer"); });
    try { return `${name}: ${await Promise.race([question().then(() => "answers"), late])}`; }
    catch (error) { return `${name}: ${error.message.split("\n")[0]}`; }
    finally { clearTimeout(timer); }
  };
  const page = browser.contexts().flatMap(context => context.pages())[0];
  const ofBrowser = browser.newBrowserCDPSession(), ofPage = page ? page.context().newCDPSession(page) : Promise.reject(new Error("no page yet"));
  return (await Promise.all([
    answer("main process", async () => (await ofBrowser).send("Browser.getVersion")),
    answer("network process", async () => (await ofBrowser).send("Storage.getCookies")),
    answer("page", async () => (await ofPage).send("Runtime.evaluate", { expression: "1" })),
    answer("picture of the page", async () => (await ofPage).send("Page.captureScreenshot")),
  ])).join(", ");
}

// Names each Playwright step that stands still, while the browser is still there to be asked. It changes no limit and ends no step.
export function watchSteps(browser, { after = 20_000, wait = 2_000, say = console.error } = {}) {
  const open = [];
  let asked = false; // Once is enough, and the questions are steps as well.
  const begin = name => {
    if (asked) return;
    const step = { name, timer: setTimeout(() => {
      if (asked) return;
      asked = true;
      say(`Browser standstill: ${name} has had no answer for ${after / 1000} s`);
      void silentProcesses(browser, wait).then(text => say(`Browser standstill: ${text}`), error => say(`Browser standstill: could not ask: ${error.message}`));
    }, after) };
    step.timer.unref();
    open.push(step);
  };
  const end = name => {
    const at = open.findIndex(step => step.name === name);
    if (at >= 0) clearTimeout(open.splice(at, 1)[0].timer);
  };
  return {
    // Playwright's own logger option: "=> page.evaluate started", then "<= page.evaluate succeeded" or "failed".
    logger: { isEnabled: name => name === "api", log(_name, _severity, message) {
      const [, arrow, name] = /^(=>|<=) (.+) (?:started|succeeded|failed)$/.exec(message) ?? [];
      if (arrow) (arrow === "=>" ? begin : end)(name);
    } },
    async step(name, promise) { begin(name); try { return await promise; } finally { end(name); } },
  };
}
