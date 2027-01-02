import { spawn } from "node:child_process";
import { existsSync } from "node:fs";
import { productSmokeLaunchOptions } from "../product-smoke-browser.mjs";
import { CLOSE_WAIT_MS, shortTemporaryFolder } from "./browser-launch-recovery.mjs";

// A Chromium that only the test itself is connected to, as in Browser's machine.
//
// Chromium holds a window that a website opens until somebody connected to it
// says "go on". Browser says that last, when the window has what every page of
// Browser has. Playwright stays connected to a browser that it starts and says
// it too, often before Browser has told the window anything. Such a window had
// no Wallet and asked for its page in the language of the machine, in a test only.
const ARGS = [
  "--headless=new", "--remote-debugging-port=0", "--no-sandbox", "--no-first-run", "--no-default-browser-check", "--disable-gpu",
  "--disable-background-networking", "--disable-component-update", "--disable-extensions", "--disable-sync", "--mute-audio",
  "--password-store=basic", "--use-mock-keychain",
];
const START_WAIT_MS = 30_000;

/** Starts it with this profile; `port` is where its control answers. */
export async function startChromiumAlone(chromium, profile, { args = [], env = process.env } = {}) {
  const program = productSmokeLaunchOptions().executablePath || chromium.executablePath();
  if (!existsSync(program)) throw new Error(`this test needs the full Chromium, and it is not here: ${program}`);
  const child = spawn(program, [...ARGS, ...args, `--user-data-dir=${profile}`], {
    env: shortTemporaryFolder(chromium, { env }, process.platform).env, stdio: ["ignore", "ignore", "pipe"],
  });
  const kill = () => child.kill("SIGKILL");
  process.once("exit", kill);
  const gone = new Promise((resolve) => child.once("close", resolve)).finally(() => process.off("exit", kill));
  let said = "";
  const port = await new Promise((resolve, reject) => {
    const stop = (why) => { kill(); reject(new Error(`Chromium ${why}: ${said.slice(-2000)}`)); };
    const timer = setTimeout(stop, START_WAIT_MS, `did not start in ${START_WAIT_MS / 1000} s`);
    child.once("error", (error) => stop(`did not start, ${error.message}`));
    child.once("close", (code, signal) => stop(`ended with ${signal || code}`));
    child.stderr.setEncoding("utf8").on("data", (text) => {
      said = (said + text).slice(-20_000);
      const at = /DevTools listening on ws:\/\/127\.0\.0\.1:(\d+)\//.exec(said);
      if (at) { clearTimeout(timer); resolve(at[1]); }
    });
    gone.then(() => clearTimeout(timer));
  });
  return {
    port,
    async close() {
      child.kill();
      const timer = setTimeout(kill, CLOSE_WAIT_MS);
      await gone;
      clearTimeout(timer);
    },
  };
}
