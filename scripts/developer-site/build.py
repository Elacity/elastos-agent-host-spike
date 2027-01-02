#!/usr/bin/env python3
"""Build the developer site: plain pages from docs/developers, the example apps and the interface files.

  python3 scripts/developer-site/build.py            write website/elastos/developers
  python3 scripts/developer-site/build.py --check    write nothing; fail when those pages are not what this would write
  python3 scripts/developer-site/build.py --out DIR  write a new folder of its own, to look at or to serve elsewhere

The pages have no script, ask no other server for anything, and need nothing but a browser. Standard library only.
"""
import argparse
import html
import re
import shutil
import sys
import tempfile
from pathlib import Path

import pages
import refusals
from pages import ROOT, Wrong

SITE = ROOT / "website/elastos/developers"
REPOSITORY = "https://github.com/elastos/elastos-runtime"
# Files that a project of `elastos capsule init` does not bring, by their address on the site. The pages offer them for
# download. Every interface comes with the project, so there is none now.
FILES = {}
OUTSIDE = ("https://rustup.rs", f"{REPOSITORY}/")
POLICY = "default-src 'none'; style-src 'self'; font-src 'self'; img-src 'self'; base-uri 'none'; form-action 'none'"


def link(target, where, targets):
    """An address on a page: another page, a file of the site, or one of the few places outside."""
    if target.startswith("https://"):
        if not target.startswith(OUTSIDE):
            raise Wrong(f"{where}: {target} is outside, and not one of {OUTSIDE}")
        return target
    page, _, place = target.partition("#")
    if target in FILES:
        return target
    name = page[:-3] if page.endswith(".md") else page
    name = name or where.split("/")[-1].split(".md")[0]
    if name not in targets or (place and place not in targets[name]):
        raise Wrong(f"{where}: there is no {target}")
    return ("" if not page else f"{name}.html") + (f"#{place}" if place else "")


def words(text, where, targets):
    """A line of text with `code`, **strong** and [links](page.md)."""
    out, at = [], 0
    for found in re.finditer(r"`([^`]+)`|\*\*(.+?)\*\*|\[([^\]]+)\]\(([^)\s]+)\)", text):
        out.append(html.escape(text[at:found.start()], quote=False))
        if found[1]:
            out.append(f"<code>{html.escape(found[1], quote=False)}</code>")
        elif found[2]:
            out.append(f"<strong>{words(found[2], where, targets)}</strong>")
        else:
            target = html.escape(link(found[4], where, targets))
            out.append(f'<a href="{target}">{words(found[3], where, targets)}</a>')
        at = found.end()
    rest = text[at:]
    if re.search(r"`|\*\*|\]\(", rest) or re.search(r"<[a-z/]", re.sub(r"`[^`]*`", "", text)):
        raise Wrong(f"{where}: this line has a sign that belongs to no text, link or code: {text[:80]}")
    return "".join(out) + html.escape(rest, quote=False)


CAPTION = {("sh", "preview"): "Terminal", ("sh", "run"): "Terminal", ("sh", "owner"): "Terminal", ("sh", "setup"): "Terminal",
           ("sh", "install"): "Terminal", ("text", "says"): "It prints", ("json", "merge"): "In {merge}",
           ("rust", "replace"): "In {replace}, change this", ("rust", "with"): "to this", ("wit", "from"): "The interface"}


def body(page, targets):
    out = []
    for kind, value, line in page.items:
        where = f"docs/developers/{page.name}.md:{line}"
        if kind == "heading":
            level, text = value
            name = pages.anchor(text)
            out.append(f'<h{level} id="{name}"><a href="#{name}">{words(text, where, targets)}</a></h{level}>')
        elif kind == "text":
            out.append(f"<p>{words(value, where, targets)}</p>")
        elif kind == "list":
            tag = "ol" if value[0] else "ul"
            rows = "".join(f"<li>{words(row, where, targets)}</li>" for row in value[1])
            out.append(f"<{tag}>{rows}</{tag}>")
        elif kind == "table":
            head = "".join(f'<th scope="col">{words(cell, where, targets)}</th>' for cell in value[0])
            rows = "".join("<tr>" + "".join(f"<td>{words(cell, where, targets)}</td>" for cell in row) + "</tr>\n" for row in value[1])
            out.append(f'<div class="table" tabindex="0"><table><thead><tr>{head}</tr></thead><tbody>\n{rows}</tbody></table></div>')
        elif kind == "said":
            rows = "".join(f"<li><code>{html.escape(text, quote=False)}</code></li>" for text in value)
            out.append(f'<ul class="said">{rows}</ul>')
        elif kind == "code":
            said = CAPTION.get((value.language, value.kind), "").format(**value.words)
            title = f"<figcaption>{html.escape(said)}</figcaption>" if said else ""
            text = html.escape(value.text.rstrip("\n"), quote=False)
            out.append(f'<figure class="{value.kind}">{title}<pre tabindex="0"><code>{text}</code></pre></figure>')
    return "\n".join(out)


def shell(page, inside, every):
    menu = []
    for title, names in pages.MENU:
        rows = "".join(f'<li><a href="{name}.html"{" aria-current=" + chr(34) + "page" + chr(34) if name == page.name else ""}>'
                       f"{html.escape(every[name].facts.get('short', every[name].title), quote=False)}</a></li>" for name in names)
        menu.append(f"<h2>{html.escape(title)}</h2><ul>{rows}</ul>")
    heads = [text for kind, value, _ in page.items if kind == "heading" and value[0] == 2 for text in [value[1]]]
    here = ""
    if len(heads) > 2:
        rows = "".join(f'<li><a href="#{pages.anchor(text)}">{html.escape(re.sub("[`*]", "", text), quote=False)}</a></li>' for text in heads)
        here = f'<nav class="here" aria-label="On this page"><ul>{rows}</ul></nav>'
    at = pages.ORDER.index(page.name)
    turn = "".join(f'<a class="{word}" href="{pages.ORDER[n]}.html">{html.escape(every[pages.ORDER[n]].title, quote=False)}</a>'
                   for word, n in (("before", at - 1), ("next", at + 1)) if 0 <= n < len(pages.ORDER))
    return f"""<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <meta http-equiv="Content-Security-Policy" content="{html.escape(POLICY)}">
  <meta name="referrer" content="no-referrer">
  <title>{html.escape(re.sub("[`*]", "", page.title), quote=False)} | ElastOS for developers</title>
  <link rel="icon" href="../assets/elastos-mark.svg" type="image/svg+xml">
  <link rel="stylesheet" href="developers.css">
</head>
<body>
  <a class="skip" href="#main">Skip to content</a>
  <header><a href="index.html"><img src="../assets/elastos-mark.svg" width="28" height="28" alt="">ElastOS for developers</a></header>
  <div class="sides">
    <nav class="menu" aria-label="Pages">
{chr(10).join(menu)}
    </nav>
    <main id="main">
      <h1>{words(page.title, page.name, {})}</h1>
{here}
{inside}
      <nav class="turn" aria-label="Pages before and after">{turn}</nav>
    </main>
  </div>
  <footer>Built from the ElastOS source. These pages load nothing from other places and count nobody.</footer>
</body>
</html>
"""


def site():
    """{file name: its bytes} of the whole site."""
    every = {page.name: page for page in pages.every_page()}
    every["refusals"].items += refusals.items()
    targets = {}
    for page in every.values():
        names = [pages.anchor(value[1]) for kind, value, _ in page.items if kind == "heading"]
        twice = {name for name in names if names.count(name) > 1}
        if twice:
            raise Wrong(f"docs/developers/{page.name}.md: two headings give the same address: {sorted(twice)}")
        targets[page.name] = set(names)
    files = {f"{page.name}.html": shell(page, body(page, targets), every).encode() for page in every.values()}
    files.update({name: (ROOT / source).read_bytes() for name, source in FILES.items()})
    files["developers.css"] = (pages.SOURCE / "developers.css").read_bytes()
    return files


def there(folder):
    return {str(path.relative_to(folder)): path.read_bytes() for path in sorted(folder.rglob("*")) if path.is_file()}


def write(files, folder):
    """All of it or nothing: a new folder takes the place of the old one when it is whole."""
    folder.parent.mkdir(parents=True, exist_ok=True)
    made = Path(tempfile.mkdtemp(prefix=".developers-", dir=folder.parent))
    made.chmod(0o755)
    for name, content in files.items():
        (made / name).parent.mkdir(exist_ok=True)
        (made / name).write_bytes(content)
    if folder.exists():
        shutil.rmtree(folder)
    made.rename(folder)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true")
    parser.add_argument("--out", type=Path)
    options = parser.parse_args()
    try:
        files = site()
    except Wrong as why:
        sys.exit(f"the developer site is not built. {why}")
    if options.check:
        found = there(SITE) if SITE.is_dir() else {}
        wrong = sorted(name for name in {*files, *found} if files.get(name) != found.get(name))
        if wrong:
            sys.exit(f"website/elastos/developers is not what its source gives now: {', '.join(wrong[:8])}. "
                     "Run python3 scripts/developer-site/build.py and commit what it writes.")
        print(f"[developer-site] {len(files)} files are what their source gives")
        return
    if options.out and options.out.exists():
        sys.exit(f"{options.out} exists; choose a new folder")
    write(files, options.out or SITE)
    print(f"[developer-site] wrote {len(files)} files to {options.out or SITE.relative_to(ROOT)}")


if __name__ == "__main__":
    main()
