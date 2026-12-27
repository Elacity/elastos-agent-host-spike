"""Ports for Homes that a journey or a test starts by itself.

A port that the system chose is let go before Home takes it, and the system can
give the same number to any other program in between. These numbers lie below
the ones that Linux (from 32768) and macOS (from 49152) give out by themselves.
A Home uses the number for TCP or for UDP. The socket of the other kind stays
bound here until this process ends, so another journey on the same machine sees
that the number is taken, also while Home is stopped between two starts.
A shell script asks with `python3 scripts/fixture_port.py [udp]`. Nothing stays
bound for it, but the system still gives the number to nobody.
"""
import errno
import random
import socket
import sys

NUMBERS = range(20000, 32768)


def own_port(kind=socket.SOCK_STREAM):
    other = socket.SOCK_DGRAM if kind == socket.SOCK_STREAM else socket.SOCK_STREAM
    for number in random.SystemRandom().sample(NUMBERS, len(NUMBERS)):
        sign = socket.socket(socket.AF_INET, other)
        try:
            sign.bind(("127.0.0.1", number))
            with socket.socket(socket.AF_INET, kind) as probe:
                probe.bind(("127.0.0.1", number))
        except OSError as error:
            sign.close()
            if error.errno != errno.EADDRINUSE:
                raise
            continue
        sign.detach()  # no object closes it, only the end of this process
        return number
    raise RuntimeError("every port for a fixture Home is taken")


if __name__ == "__main__":
    print(own_port(socket.SOCK_DGRAM if sys.argv[1:] == ["udp"] else socket.SOCK_STREAM))
