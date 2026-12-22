#!/usr/bin/env python3
"""Only on the measuring branch. Does Home lose its app Runtime when the page
closes at the moment Home first says that it runs? Two ways to close, in turn:
early, at that moment, and settled, after the page's own start request ended."""
from pathlib import Path
import os
from runpy import run_path
import shutil
import subprocess
import sys
import tempfile
import time

ROOT = Path.cwd()
gate = run_path(str(ROOT / "scripts/perf-gate.py"))
journey = run_path(str(ROOT / "scripts/ci-installed-journeys.py"))
home, data = Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve()
source = (ROOT / "scripts/perf-gate-home.mjs").read_text()
wait = source[source.index("  const started = await ensured;"):source.index("  return { context, page, shell, credentials")]
tight = """  ensured.catch(() => {});
  await page.evaluate(async () => {
    const { fetchJson } = await import("/apps/home/shell-core.js?v=home-wallpaper-20261030b");
    while (!(await fetchJson("/api/apps/home/summary")).runtime?.running);
  });
"""
end = source.index('  say({ step: "idle" });')
settled = source[:end] + '  say({ step: "closed" });\n} finally { await browser.close(); process.exit(0); }\n'
settled = settled.replace("  const credentials = await first.credentials();\n", "")
scripts = {"early": settled.replace(wait, tight), "settled": settled}
lost = {"early": 0, "settled": 0}
for number in range(int(sys.argv[3])):
    way = ("early", "settled")[number % 2]
    script = ROOT / "scripts" / f".early-close-{way}.mjs"
    script.write_text(scripts[way])
    scratch = Path(tempfile.mkdtemp(prefix="early-close-"))
    copied = journey["prepare_documents_fixture"](home, data, scratch / "home")
    port = journey["free_port"]()
    environment = dict(os.environ, HOME=str(scratch / "home"), XDG_DATA_HOME=str(copied.parent))
    with (scratch / "home.log").open("wb") as log:
        child = subprocess.Popen([str(copied / "bin/elastos"), "gateway", "--addr", f"127.0.0.1:{port}"],
                                 env=environment, stdout=log, stderr=log, start_new_session=True)
        try:
            journey["wait_healthy"](child, f"localhost:{port}", "Home")
            page = subprocess.run(["node", str(script), f"http://localhost:{port}"], capture_output=True, text=True, timeout=240)
            time.sleep(3)
            programs = [path.name for path in gate["family"](child.pid).values()]
            starts = gate["runtime_starts"](scratch / "home.log")
            serving = subprocess.run(["ps", "-axo", "args="], capture_output=True, text=True).stdout.count(" serve --addr ")
            lost[way] += serving == 0
            print(f"{way}: app Runtime started {starts} times, running 3 s after closing: {serving}, programs {len(programs)}, page {page.stdout.strip()[-30:]!r} {page.stderr.strip()[-160:]!r}", flush=True)
        finally:
            journey["cleanup_runtime"](child, copied)
            shutil.rmtree(scratch, ignore_errors=True)
            script.unlink()
print(f"early close: lost {lost['early']}; settled close: lost {lost['settled']}")
