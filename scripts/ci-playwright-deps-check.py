#!/usr/bin/env python3
"""Verify Playwright's own apt dependency list against installed packages, rootless."""
import argparse
import re
import shlex
import subprocess
import sys
from pathlib import Path


def packages_from_dry_run(output, depth=0):
    if depth > 8:
        raise ValueError("too many shell wrappers")
    output = re.sub(r"\\\r?\n", " ", output)
    lexer = shlex.shlex(output, posix=True, punctuation_chars=";&|\n")
    lexer.whitespace = " \t\r"
    lexer.whitespace_split = True
    lexer.commenters = ""
    commands = [[]]
    for token in lexer:
        if token and all(c in ";&|\n" for c in token):
            commands.append([])
        else:
            commands[-1].append(token)
    packages = set()
    for command in commands:
        if not command:
            continue
        if command[0] == "sudo":
            command = command[1:]
            if command and command[0] == "--":
                command = command[1:]
        if not command:
            continue
        if Path(command[0]).name in ("sh", "bash") and command[1:2] == ["-c"]:
            if len(command) != 3:
                raise ValueError("malformed shell wrapper")
            packages.update(packages_from_dry_run(command[2], depth + 1))
            continue
        if Path(command[0]).name != "apt-get":
            continue
        args = iter(command[1:])
        installing = False
        found = set()
        for arg in args:
            if arg in ("-o", "-t", "--option", "--target-release"):
                if next(args, None) is None:
                    raise ValueError("apt option has no argument")
            elif arg.startswith("-"):
                continue
            elif not installing:
                if arg != "install":
                    break
                installing = True
            elif re.fullmatch(r"[a-z0-9][a-z0-9+.-]*", arg):
                found.add(arg)
            else:
                raise ValueError(f"invalid apt package: {arg!r}")
        if installing and not found:
            raise ValueError("apt install has no packages")
        packages.update(found)
    if not packages:
        raise ValueError("dry-run contains no apt install packages")
    return packages


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--node", help="Node binary for a Playwright CLI JavaScript file")
    parser.add_argument("playwright_cli")
    parser.add_argument("browsers", nargs="+")
    args = parser.parse_args()
    command = ([args.node] if args.node else []) + [args.playwright_cli, "install-deps", "--dry-run", *args.browsers]
    try:
        dry_run = subprocess.run(command, capture_output=True, text=True, check=False, timeout=60)
        if dry_run.returncode != 0:
            detail = (dry_run.stdout + "\n" + dry_run.stderr).strip()[:4096]
            raise ValueError(f"dependency check exited {dry_run.returncode}: {detail}")
        lines = [line.strip() for line in dry_run.stdout.splitlines() if line.strip()]
        if lines == ["All system dependencies are installed."]:
            print("Playwright system library parity: all system dependencies installed")
            return 0
        packages = packages_from_dry_run(dry_run.stdout)
        missing = []
        for package in sorted(packages):
            status = subprocess.run(["dpkg-query", "-W", "-f=${Status}\n", "--", package],
                                    capture_output=True, text=True, timeout=30)
            if status.returncode != 0 or "install ok installed" not in status.stdout.splitlines():
                missing.append(package)
        if missing:
            raise ValueError("missing installed packages: " + " ".join(missing))
    except (OSError, subprocess.TimeoutExpired, ValueError) as error:
        print(f"Playwright system library parity: {error}", file=sys.stderr)
        return 1
    print(f"Playwright system library parity: {len(packages)} packages installed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
