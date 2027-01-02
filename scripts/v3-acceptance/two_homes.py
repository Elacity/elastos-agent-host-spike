"""Installed Homes in one community, for paths 5, 6 and 13."""
import json
import os
import shutil
import socket

from v3home import own_port

# These Homes stand for Homes on two computers, so they keep the way that such Homes have. How two Homes on one computer
# talk is tried in same_computer.py.
TWO_COMPUTERS = "same_computer_pipe = false\n"
DIRECT = {"ELASTOS_CARRIER_NETWORK": "direct", "ELASTOS_CARRIER_MDNS": "0"}  # these Homes meet on this machine only


def fixed_address(home):
    """Give this Home a direct address that stays the same when it starts again."""
    port = own_port(socket.SOCK_DGRAM)  # nobody else is given it while this Home is stopped
    (home.data / "config.toml").write_text(f'carrier_bind_addr = "127.0.0.1:{port}"\n' + TWO_COMPUTERS)


def fixed_home(case, name, edit=None):
    """An installed Home whose direct address stays the same when it starts again. `edit` is Home.install's."""
    def fixed(home):
        fixed_address(home)
        if edit:
            edit(home)
    return case.home(name).install(fixed)


def join_homes(alice, *others, first=None, later=()):
    """Put these Homes in one community, with the installed program's own commands. Nobody passes an address on.

    A person's start has one port on a machine, so the Home that starts first is the one started as a person does. `first`
    starts before the publisher's; the Homes in `later` belong to the community and are started by the test itself."""
    work = alice.folder / "community"
    work.mkdir(mode=0o700)
    alice.start(env=DIRECT)
    for words in (("create-authority-key", "--key", work / "authority.key"),
                  ("export-local-bootstrap-receipt", "--data-root", alice.data, "--runtime-kind", "gateway",
                   "--output", work / "peer.json"),
                  ("generate-initial", "--authority-key", work / "authority.key", "--network-id", "test.apps",
                   "--conversation-id", "community", "--bootstrap-peer", work / "peer.json",
                   "--output", work / "community.json")):
        alice.run("collaboration-config", *words)
    alice.stop()
    running = [home for home in (first, alice, *others) if home]
    for home in (*running, *later):
        shutil.copyfile(work / "community.json", home.data / "collaboration-network-v1.json")
        os.chmod(home.data / "collaboration-network-v1.json", 0o600)
    for home in running:
        home.start(env=DIRECT)


def publish(home, bundle):
    """`elastos publish --bundle`: the person's own Home offers the app."""
    notice = json.loads(home.run("publish", bundle, "--bundle", "--key",
                                 home.data / "publisher/signing.key").splitlines()[-1])
    return notice["payload"]
