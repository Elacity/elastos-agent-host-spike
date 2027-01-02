// Run the path 34 command in Chromium. Only the test process substitutes a loopback origin and short waits.
import assert from "node:assert/strict";
import { execFile, execFileSync } from "node:child_process";
import { once } from "node:events";
import { createServer } from "node:http";
import { after, before, test } from "node:test";
import { promisify } from "node:util";

const cwd = new URL("../../", import.meta.url);
const html = "/developers/index.html", css = "/developers/developers.css";
const files = new Map([html, css].map(path => [path, execFileSync("git", ["show", "HEAD:website/elastos" + path], { cwd })]));
let fault, result, hook;
const server = createServer((request, response) => {
  const path = request.url;
  if (path === fault && result === "disconnect") return request.socket.destroy();
  if (path === fault && result === "timeout") return;
  if (path === fault && typeof result === "number") response.statusCode = result;
  response.setHeader("Content-Type", path === css ? "text/css" : "text/html");
  if (path === html && result === "not published") response.statusCode = 404;
  if (path === "/") return response.end(["missing link", "not published"].includes(result) ? "" : '<a href="/developers/index.html">Read the developer pages</a>');
  // Keep the committed bytes so compare() passes, but render them without a heading.
  if (path === fault && result === "missing heading") response.setHeader("Content-Type", "text/plain");
  if (path === fault && result === "changed") response.write(" ");
  response.end(files.get(path));
});

before(async () => {
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const origin = `http://127.0.0.1:${server.address().port}/`;
  hook = `import { registerHooks } from 'node:module';
    registerHooks({ load(url, context, next) {
      const loaded = next(url, context);
      if (!url.endsWith('/developer-site/public.mjs')) return loaded;
      return { ...loaded, source: loaded.source.toString()
        .replace('https://elastos.elacitylabs.com/', '${origin}')
        .replace('await browser.newPage();', '$& page.setDefaultTimeout(2000);') };
    }});`;
});
after(() => server.close());

for (const [file, problem, code, message] of [
  [null, null, 0], [html, "changed", 1, /differs from/], [css, "changed", 1, /differs from/], [html, 404, 1, /returned 404/],
  ["/", "missing link", 1, /Timeout .*exceeded/], [html, "missing heading", 1, /locator.waitFor: Timeout .*exceeded/],
  ["/", "not published", 4, /has no developer pages yet/],
  ["/", 502, 3], [html, 503, 3], [css, 504, 3], ["/", "disconnect", 3], [html, "disconnect", 3], [css, "disconnect", 3],
  [html, "timeout", 3, /Timeout .*exceeded/],
]) {
  test(`${file} ${problem}`, async () => {
    fault = file;
    result = problem;
    const args = ["--import", "data:text/javascript," + encodeURIComponent(hook), "scripts/developer-site/public.mjs", "index"];
    const done = await promisify(execFile)(process.execPath, args, { cwd, timeout: 60000 }).catch(error => error);
    assert.equal(done.code ?? 0, code, done.stderr);
    if (code === 0) assert.match(done.stdout, /^PASS 1 public pages$/m);
    if (message) assert.match(done.stderr, message);
  });
}
