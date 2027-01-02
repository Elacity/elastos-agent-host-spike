"""CC-1's clean machine: a program that runs in it finds the system, Rust and one folder, and nothing else of this
computer. No checkout, no build output, no Home, no crate that somebody fetched before, nobody's files.

Linux: this file starts each command under a new, empty root that holds only those places, as a container does. It needs
no container engine and no rights of an administrator.
Mac: a new account needs an administrator, so each command runs in a box that cannot read or write any other place where
people keep files. The preview cannot start in a box, because it puts the app into one and a Mac allows no box in a box.
So the test notes every file that the preview's program looks at, and judges the list by the same rule.
Standard library only; macOS ships Python 3.9.
"""
import ctypes
import os
import platform
import pwd
import shutil
import subprocess
import sys
from pathlib import Path

ASKED = os.umask(0o077)  # what the caller gave; v3home sets its own while it is read, and that is nothing of the machine
os.umask(ASKED)
from v3home import NoResult, Outside, let_macos_check  # noqa: E402

if not __debug__:
    raise SystemExit("Python runs without assertions here, so no test could fail; unset PYTHONOPTIMIZE")

NO_BOX = 97  # this machine cannot make the box; no program ended with it
SYSTEM = ("/usr", "/bin", "/sbin", "/lib", "/lib64", "/etc", "/dev", "/proc", "/sys")
# Where people, and tools that are not part of macOS, keep files on a Mac.
PEOPLE = ("/Users", "/Volumes", "/opt", "/usr/local", "/private/tmp", "/private/var/tmp", "/private/var/folders")
SPY = r"""
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <stdarg.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>
static void note(int fd, const char *asked) {
    int before = errno;
    char line[PATH_MAX + 1] = "";
    const char *log = getenv("V3_LOOKED_AT");
    if (fd < 0 || fcntl(fd, F_GETPATH, line) != 0) strlcpy(line, asked ? asked : "", PATH_MAX);
    int out = log ? open(log, O_WRONLY | O_APPEND | O_CREAT | O_CLOEXEC, 0600) : -1;
    if (out >= 0) {
        strlcat(line, "\n", sizeof line);
        write(out, line, strlen(line));
        close(out);
    }
    errno = before;
}
#define MODE int mode = 0; if (flags & O_CREAT) { va_list more; va_start(more, flags); mode = va_arg(more, int); va_end(more); }
static int my_open(const char *path, int flags, ...) { MODE int fd = open(path, flags, mode); note(fd, path); return fd; }
static int my_openat(int at, const char *path, int flags, ...) { MODE int fd = openat(at, path, flags, mode); note(fd, path); return fd; }
static int my_stat(const char *path, struct stat *out) { int done = stat(path, out); note(-1, path); return done; }
static int my_lstat(const char *path, struct stat *out) { int done = lstat(path, out); note(-1, path); return done; }
static int my_access(const char *path, int how) { int done = access(path, how); note(-1, path); return done; }
#define SWAP(mine, real) __attribute__((used, section("__DATA,__interpose"))) \
    static const struct { const void *a, *b; } swap_##real = { (const void *)mine, (const void *)real };
SWAP(my_open, open) SWAP(my_openat, openat) SWAP(my_stat, stat) SWAP(my_lstat, lstat) SWAP(my_access, access)
"""


def rust():
    """Rust as its installer leaves it: (the folder with its programs, the folder with its toolchains)."""
    cargo = shutil.which("cargo")
    home = Path(os.environ.get("RUSTUP_HOME") or Path.home() / ".rustup")
    if not cargo or not home.is_dir():
        raise Outside("tool", "this machine has no Rust")
    return Path(cargo).parent.resolve(), home.resolve()


class CleanMachine:
    """`folder` is all that the developer has. `away` are places of this computer that no command may find."""

    def __init__(self, folder, away):
        self.folder, self.rust, self.mac = folder.resolve(), rust(), sys.platform == "darwin"
        self.seen, self.spy = self.folder / "looked-at", self.folder / "spy.dylib"
        if self.mac:
            made = subprocess.run(["cc", "-dynamiclib", "-w", "-o", str(self.spy), "-x", "c", "-"], input=SPY, text=True,
                                  capture_output=True)
            if made.returncode:
                raise Outside("tool", f"this machine cannot compile the list of files: {made.stderr[-300:]}")
            let_macos_check(self.spy)
        for place, there in ((self.folder, True), *((Path(place).resolve(), False) for place in away if Path(place).exists())):
            tried = subprocess.run([*self.before(), "/bin/ls", "-d", str(place)], cwd=self.folder, capture_output=True, text=True)
            if tried.returncode == NO_BOX:
                raise Outside("tool", f"this machine lets no program make a box of its own: {tried.stderr[-300:]}")
            if (tried.returncode == 0) != there:
                raise NoResult(f"in the clean machine {place} {'is missing' if there else 'is still there'}: {tried.stderr[-300:]}")

    def environment(self, toolchain):
        """What a shell of a new account has, and where Rust is."""
        (self.folder / "tmp").mkdir(exist_ok=True)
        programs, toolchains = self.rust
        return dict(PATH=f"{programs}:/usr/bin:/bin:/usr/sbin:/sbin", LANG="C.UTF-8", HOME=str(self.folder / "home"),
                    TMPDIR=str(self.folder / "tmp"), CARGO_HOME=str(self.folder / "cargo"), RUSTUP_HOME=str(toolchains),
                    RUSTUP_TOOLCHAIN=toolchain, RUSTUP_AUTO_INSTALL="0")

    def before(self, preview=False):
        """The words in front of a command that put it into the clean machine."""
        if not self.mac:
            # As -I, but Python still finds v3home beside this file; and it writes nothing there.
            return [sys.executable, "-EsB", str(Path(__file__).resolve()), str(self.folder), *map(str, self.rust), "--"]
        return [] if preview else ["/usr/bin/sandbox-exec", "-p", self.rules()]

    def rules(self):
        def places(kind, paths):
            return " ".join(f'({kind} "{path}")' for path in paths)
        own = (self.folder, *self.rust)
        # `capsule sign` opens each folder above its own, up to the root. macOS has one rule for opening a folder and for
        # listing it, so the names in these folders can be seen; whatever has such a name cannot be found or opened.
        above = dict.fromkeys(str(up) for path in own for up in path.parents)
        return (f"(version 1)(allow default)(deny file-read* file-write* {places('subpath', PEOPLE)})"
                f"(allow file-read* {places('literal', above)} {places('subpath', own)})"
                f"(allow file-write* {places('subpath', own[:1])})")

    def notes(self):
        """The settings that make the preview's program on a Mac note each file that it looks at."""
        return dict(DYLD_INSERT_LIBRARIES=str(self.spy), V3_LOOKED_AT=str(self.seen)) if self.mac else {}

    def judge(self, used):
        """What the preview's program looked at on a Mac. `used` is a file that it cannot do without."""
        if not self.mac:
            return
        looked = set(self.seen.read_text(errors="replace").splitlines()) if self.seen.is_file() else set()
        if str(used) not in looked:
            raise NoResult(f"the list of files that the preview looked at lacks {used}, so it proves nothing")
        # macOS itself makes this file (which letters a person writes with) in every account, and reads it in the home folder
        # that the account has, whatever HOME says.
        above = {str(up) for up in self.folder.parents} | {f"{pwd.getpwuid(os.getuid()).pw_dir}/.CFUserTextEncoding"}
        wrong = sorted(path for path in looked - above if path.startswith(tuple(f"{place}/" for place in (*PEOPLE, "/tmp", "/var")))
                       and not path.startswith((f"{self.folder}/", "/private/var/db/", "/var/db/")) and path != str(self.folder))
        assert not wrong, f"the preview looks at files that a clean machine does not have: {wrong[:5]}"


def enter(folder, *own):
    """Linux: give this process a new root with only the system, Rust and `folder`, and no rights beyond its user's."""
    libc, here = ctypes.CDLL(None, use_errno=True), os.getcwd()
    user, group, new = os.getuid(), os.getgid(), "/tmp"
    bind, all_below, private, detach = 0x1000, 0x4000, 0x40000, 2

    def call(name, *words):
        words = [word.encode() if isinstance(word, str) else ctypes.c_ulong(word) if isinstance(word, int) else word for word in words]
        if getattr(libc, name)(*words) != 0:
            raise OSError(ctypes.get_errno(), f"{name}: {os.strerror(ctypes.get_errno())}")

    call("unshare", 0x10000000 | 0x20000)  # a user namespace and a mount namespace
    for name, text in (("setgroups", "deny"), ("uid_map", f"{user} {user} 1"), ("gid_map", f"{group} {group} 1")):
        Path("/proc/self", name).write_text(text)
    call("mount", None, "/", None, all_below | private, None)
    names = os.path.realpath("/etc/resolv.conf")  # how this computer finds others by name; often not in /etc
    places = [place for place in (*SYSTEM, *([] if names.startswith("/etc/") else [os.path.dirname(names)])) if os.path.isdir(place)]
    held = {place: os.open(place, os.O_PATH) for place in (*places, *own, folder) if not os.path.islink(place)}
    links = {place: os.readlink(place) for place in places if os.path.islink(place)}  # /bin is often a name for /usr/bin

    def show(place, handle):
        os.makedirs(new + place, exist_ok=True)
        call("mount", f"/proc/self/fd/{handle}", new + place, None, bind | all_below, None)

    # As on every real machine, only the system may write in the folders above the program loader; a new one is open to all.
    asked = os.umask(0o022)
    call("mount", "none", new, "tmpfs", 0, "mode=755")
    for place in places:
        if place in links:
            os.symlink(links[place], new + place)
        else:
            show(place, held[place])
    call("mount", "none", f"{new}/usr/local", "tmpfs", 0, "mode=755")  # what somebody added to the system
    for place in (*own, folder):
        show(place, held[place])
    os.makedirs(f"{new}/tmp", exist_ok=True)
    os.chmod(f"{new}/tmp", 0o1777)
    os.umask(asked)
    for handle in held.values():
        os.close(handle)
    os.chdir(new)
    call("syscall", {"x86_64": 155, "aarch64": 41}[platform.machine()], ".", ".")  # pivot_root: the old root lies below
    call("umount2", ".", detach)
    os.chdir(here)


def main():
    split = sys.argv.index("--")
    try:
        enter(*sys.argv[1:split])
    except (OSError, KeyError) as error:
        print(f"no clean machine here: {error}", file=sys.stderr)
        sys.exit(NO_BOX)
    os.umask(ASKED)
    os.execv(sys.argv[split + 1], sys.argv[split + 1:])


if __name__ == "__main__":
    main()
