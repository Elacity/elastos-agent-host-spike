#!/usr/bin/env python3
"""Run a command that downloads, and run it again when its connection broke. Only then.

    python3 -I scripts/repeat-download.py [--limit SECONDS] [--total SECONDS] npm ci ...

A command is started at most TRIES times, WAIT seconds apart. One try may take --limit seconds
and all of them together --total. A try is repeated when it ran into its limit, or when its
output names a broken, refused or timed-out connection or a server that was busy.

What a command refuses stays refused. When any line of a try names a wrong checksum, digest or
signature, that try is the last one, whatever else it says, and its exit status is the result.
So it is with every failure that this script does not know.

What the command writes to its standard output comes out when the try has ended well, so
`$(...)` never reads a broken try. Everything else goes to standard error.

curl does not need this script: --retry N --retry-all-errors does the same. Cargo, rustup's
components and Playwright's browsers are repeated by those programs themselves.
"""
# scripts/ci-download-repeat-test.py finds a download in CI that nothing repeats.
import argparse
import os
import re
import signal
import subprocess
import sys
import threading
import time

TRIES = 5
WAIT = 5
STOPPING = 10  # seconds that a command has to end after SIGTERM
LIMIT_REACHED = 124  # as timeout(1) says it

# An address or a pinned name in a message is no reason by itself.
NAMES = re.compile(rb"https?://\S+|sha(?:256|512)[:-][0-9A-Za-z+/=]{16,}", re.I)
CHECK = rb"(?:checksum|digest|integrity|signature|hash(?: sum)?|sha-?(?:1|256|384|512))"
WRONG_FILE = re.compile(
    rb"\bEINTEGRITY\b"
    rb"|\b" + CHECK + rb"\b.{0,80}(?:mismatch|\bfail|\binvalid|\bdiffer|\bwrong|\bbad\b|\bunexpected|\bcorrupt|\bnot match)"
    rb"|(?:mismatch\w*|\binvalid|\bdifferent|\bwrong|\bbad|\bunexpected(?: commit)?|\bcorrupt\w*|\bnot verif\w*"
    rb"|\bfailed to verify|\bverification failed)\b.{0,80}\b" + CHECK + rb"\b", re.I)
BROKEN = re.compile(
    # What the system, curl, git, Go, Node, Homebrew and rustup say about a connection.
    rb"\bconnection (?:was )?(?:reset|refused|closed|aborted|lost|timed out)|\breset by peer|\b(?:recv|send) failure"
    rb"|\bunexpected EOF\b|\bearly EOF\b|: EOF$|\bhung up unexpectedly|\bsocket hang up|\bpremature close"
    rb"|\btimed[ -]?out\b|\btime-?out\b|\bdeadline exceeded|\bnot closed cleanly|\bbefore message completed"
    rb"|\b(?:could not|couldn't|failed to) (?:resolve|connect)\b|\bname resolution|\bno such host"
    rb"|\bnetwork is (?:unreachable|down)|\bE(?:CONNRESET|CONNREFUSED|TIMEDOUT|AI_AGAIN|NOTFOUND|NETUNREACH|HOSTUNREACH)\b"
    rb"|\bERR_(?:SOCKET_TIMEOUT|STREAM_PREMATURE_CLOSE)\b|\bTLS handshake|\bSSL_(?:connect|read|ERROR_SYSCALL)\b"
    rb"|\berror (?:sending request|decoding response body)"
    # What a server says that is busy or out of order for now.
    rb"|\b(?:error|code|status|HTTP)[: ]{1,2}E?(?:408|429|50[0234])\b|\btoo ?many ?requests\b|\bbad gateway"
    rb"|\bservice unavailable", re.I)


class Stopped(Exception):
    """This script was asked to end."""


def say(message):
    # On a GitHub runner a repeat stands on the run's page, not only in a job's log.
    lead = "::warning::" if os.environ.get("GITHUB_ACTIONS") == "true" else ""
    print(f"{lead}repeat-download: {message}", file=sys.stderr, flush=True)


def stop(child):
    """End the command and what it started. It has a process group of its own."""
    for number, seconds in ((signal.SIGTERM, STOPPING), (signal.SIGKILL, None)):
        try:
            os.killpg(child.pid, number)
        except (ProcessLookupError, PermissionError):  # nothing is left of the group
            pass
        try:
            child.wait(seconds)
            return
        except subprocess.TimeoutExpired:
            pass


def attempt(command, limit):
    """One try: (exit status, standard output, the line that names a broken connection, a wrong-file line)."""
    broken, wrong, output = [], [], []

    def read(stream, live):
        for line in iter(stream.readline, b""):
            said = NAMES.sub(b" ", line.rstrip())
            if WRONG_FILE.search(said):
                wrong.append(line)
            elif BROKEN.search(said):
                broken.append(line)
            if live:
                sys.stderr.buffer.write(line)
                sys.stderr.buffer.flush()
            else:
                output.append(line)

    child = subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                             start_new_session=True)
    try:
        readers = [threading.Thread(target=read, args=arguments, daemon=True)
                   for arguments in ((child.stdout, False), (child.stderr, True))]
        for reader in readers:
            reader.start()
        try:
            status = child.wait(limit)
        except subprocess.TimeoutExpired:
            stop(child)
            status = LIMIT_REACHED
            broken.append(b"it did not end within %d seconds" % limit)
        for reader in readers:
            # What the command left running may still hold the pipe; its lines are not waited for.
            reader.join(STOPPING)
    finally:
        if child.poll() is None:
            stop(child)
    return 128 - status if status < 0 else status, b"".join(output), broken, wrong


def repeat(command, limit, total):
    started = time.monotonic()
    for number in range(1, TRIES + 1):
        status, output, broken, wrong = attempt(command, min(limit, total - (time.monotonic() - started)))
        if status == 0:
            sys.stdout.buffer.write(output)
            sys.stdout.buffer.flush()
            return 0
        sys.stderr.buffer.write(output)
        sys.stderr.buffer.flush()
        if wrong or not broken:
            if number > 1 or wrong:
                say("not repeated: " + ("a file is not the expected one" if wrong else "the output names no broken connection"))
            return status
        why = " ".join(broken[-1].decode(errors="replace").split())[:200]
        if number == TRIES or time.monotonic() - started + WAIT >= total:
            say(f"{command[0]}: gave up after {number} tries: {why}")
            return status
        say(f"{command[0]}: try {number} of {TRIES} failed: {why}")
        time.sleep(WAIT)
    raise AssertionError("unreachable")


def main(arguments):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--limit", type=int, default=300, help="seconds that one try may take (300)")
    parser.add_argument("--total", type=int, default=900, help="seconds that all tries may take together (900)")
    parser.add_argument("command", nargs=argparse.REMAINDER)
    given = parser.parse_args(arguments)
    if not given.command or given.limit < 1 or given.total < 1:
        parser.error("give a command, and limits of at least one second")

    def stopped(number, _):
        raise Stopped(number)

    for number in (signal.SIGHUP, signal.SIGINT, signal.SIGTERM):
        signal.signal(number, stopped)
    try:
        return repeat(given.command, given.limit, given.total)
    except Stopped as asked:
        return 128 + asked.args[0]
    except OSError as error:  # no such program
        print(f"repeat-download: {given.command[0]}: {error.strerror}", file=sys.stderr)
        return 127


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
