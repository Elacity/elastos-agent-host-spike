// Path 34 follows the site's own links in menu order. Compare the responses that the browser actually used.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { importProductSmokePlaywright, productSmokeLaunchOptions } from "../product-smoke-browser.mjs";

const root = "https://elastos.elacitylabs.com/";
const names = process.argv.slice(2);
assert.equal(names[0], "index");
const git = (...args) => execFileSync("git", args, { cwd: new URL("../../", import.meta.url) });
const commit = git("rev-parse", "HEAD").toString().trim();

class Unavailable extends Error {}

function checkStatus(response, file) {
  const status = response.status();
  if (status >= 500 && status < 600) throw new Unavailable(`${file} returned ${status}`);
  assert.equal(status, 200, `${file} returned ${status}`);
}

async function compare(response, file) {
  assert.equal(response.url(), `${root}developers/${file}`);
  checkStatus(response, file);
  // The commit names the bytes of its files, so a record of it without the files is enough.
  const committed = git("rev-parse", `${commit}:website/elastos/developers/${file}`).toString().trim();
  const bytes = await response.body();
  const given = createHash("sha1").update(`blob ${bytes.length}\0`).update(bytes).digest("hex");
  assert.equal(given, committed, `The public ${file} differs from ${commit}`);
}

let browser;
try {
  const { chromium } = await importProductSmokePlaywright();
  browser = await chromium.launch({ ...productSmokeLaunchOptions(), headless: true });
} catch (error) {
  console.error("BROWSER DID NOT START", error);
  process.exit(1);
}
let fetching = false;
try {
  const page = await browser.newPage();
  fetching = true;
  const landing = await page.goto(root);
  checkStatus(landing, root);
  // Before a release puts the pages there, the site has neither the page nor the link to it. Only both together say so:
  // a lost link, or a link to nothing, is a fault of the site.
  const link = page.getByRole("link", { name: "Read the developer pages" });
  if (await link.count() === 0 && (await page.request.get(`${root}developers/index.html`)).status() === 404) {
    console.error(`${root} has no developer pages yet, and no link to them`);
    process.exitCode = 4;
  } else {
    // A missing link or heading can also time out. Only a navigation that actually started counts.
    page.on("request", request => {
      if (request.isNavigationRequest() && request.frame() === page.mainFrame()) fetching = true;
    });
    for (const name of names) {
      fetching = false;
      const next = name === "index" ? link : page.locator("nav.turn a.next");
      const [response] = await Promise.all([
        page.waitForResponse(r => r.request().isNavigationRequest() && r.frame() === page.mainFrame()),
        next.click(),
      ]);
      await compare(response, `${name}.html`);
      fetching = false;
      await page.locator("main h1").waitFor({ state: "visible" });
    }
    fetching = true;
    await compare(await page.request.get(`${root}developers/developers.css`), "developers.css");
    console.log(`PASS ${names.length} public pages`);
  }
} catch (error) {
  if (error instanceof assert.AssertionError) throw error;
  const network = /net::ERR_(NAME_NOT_RESOLVED|CONNECTION_(REFUSED|TIMED_OUT|RESET|CLOSED|ABORTED)|ADDRESS_UNREACHABLE|INTERNET_DISCONNECTED|TIMED_OUT|EMPTY_RESPONSE|NETWORK_CHANGED)\b/;
  const socket = /\b(ENOTFOUND|EAI_AGAIN|ECONNREFUSED|ECONNRESET|ETIMEDOUT|ENETUNREACH|EHOSTUNREACH|UND_ERR_(SOCKET|CONNECT_TIMEOUT|HEADERS_TIMEOUT|BODY_TIMEOUT))\b|socket hang up/i;
  const interrupted = error.name === "TimeoutError" || /apiRequestContext\.get: (aborted|Request timed out)/.test(error.message)
    || socket.test(error.message) || socket.test(error.code) || socket.test(error.cause?.code);
  if (!(error instanceof Unavailable || network.test(error.message) || (fetching && interrupted))) throw error;
  console.error(error.message);
  process.exitCode = 3;
} finally {
  await browser.close();
}
