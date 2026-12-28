#!/usr/bin/env python3
"""Hold one Browser ownership writer for a complete operator smoke command."""
import os
import signal
import subprocess
import sys

reader, writer = os.pipe()
stat = os.fstat(reader)
env = dict(os.environ, ELASTOS_UPDATE_PARENT_PIPE=f"{reader}:{stat.st_dev}:{stat.st_ino}")
# A shell starts its background jobs with SIGINT ignored, and children inherit that.
# This owner passes SIGINT on, so the command has to hear it.
if signal.getsignal(signal.SIGINT) is signal.SIG_IGN:
    signal.signal(signal.SIGINT, signal.default_int_handler)
try:
    child = subprocess.Popen(sys.argv[1:], env=env, pass_fds=(reader,))
    os.close(reader)
    def stop(signum, _frame):
        child.send_signal(signum)
    signal.signal(signal.SIGTERM, stop)
    signal.signal(signal.SIGINT, stop)
    result = child.wait()
finally:
    os.close(writer)
raise SystemExit(result if result >= 0 else 128 - result)
