# Write an app in C

A first version for review, switched off by default. It is not part of ElastOS
3.0, and nobody has accepted it yet. [How to show it](../examples/c-app/README.md),
[what JavaScript needs](CAPSULE_JAVASCRIPT.md).

## The idea

A DigitCapsule should run on different processors. It can carry the libraries
for a Java, JavaScript, C, web or database app. It can also supply its own
real-time operating system. The capsule controls the language and programming
model, linker, loader, threads, locks and memory management.

One possible design uses a common start program, as SuperExe.exe did, with the
app logic in separate DLLs. The loader checks the signature and hash of each
executable dependency. It asks ElastOS to run only the code that passed.

## What Home has today

Apps are written in Rust. `elastos capsule init`, `build`, `sign`, `dev` and
`publish` lead from an empty folder to an app that others can install. An app can
bring parts, each a program of its own. Home checks every part by its name and
content when it installs the app and at every start. The app checks them itself
too: the app library in Rust has the same loader as the one in C. Two computers of
different kinds make the same Rust app only in a fixed builder, which needs Docker
or Podman.

## What this adds

| | |
| --- | --- |
| **The switch** | `elastos config set c_apps true`. It decides whether `init` and `build` accept C. Home is unchanged: an app in C is an app like any other. |
| **The way** | `elastos capsule init my-app --language c`, then the same `build`, `sign`, `dev`, `publish` and `renew`. `--with-part` adds a part. An app in C can bring parts in Rust. An app in Rust can bring parts in C: copy `lib/elastos-c` into it, which `renew` then leaves alone. |
| **The app** | A C program with `int main(void)`. It draws, shows, waits, and goes round again. Calls to Home wait for their answer. |
| **Its own library** | `lib/elastos-c` in the project: a small C library, the calls to Home and the loader, as source. An app that uses it all is about 24 KB. |
| **The loader** | Before the first part runs, the app itself checks the maker's signature and every part by name and SHA-256. It refuses all parts when one is missing, added, given twice or changed, and names that part. Home makes the same check. An app in Rust does the same. |
| **One content ID** | The computer's `clang` only reads the C. The linker of Rust 1.95.0 does every translation after that, so each computer makes the same app. `c.lock` records the result. If a compiler ever reads the same source in another way, the build stops and says so. |

The build needs `clang` with its WebAssembly part and Rust 1.95.0. It downloads
nothing. The interfaces of 3.0 are used as they are.

**Not there yet:** tabs, quotes, lists inside lists and messages to people; `sin`,
`exp`, `pow`, reading a decimal number from text, `%e`, `setjmp`, threads and
files in the C library; Windows; `--hermetic` for C. An app cannot ask beforehand
whether Home will show a picture, and a screen that Home refuses ends the app.

**Test result.** A Mac with clang 21 and Linux with clang 18, both ARM,
make the same app with the same content ID. Nobody has compared x86-64.

## Open questions

1. **Library or module?** Our C library is linked into each app. Should it be a
   signed module of its own, like a DLL, that the loader brings in by name?
2. **One start program?** Should all apps use a common start program?
   Here each app includes its own loader.
3. **Whose library is it?** An app copies ours today. May a maker of a language
   sign its library, so that apps name it instead of copying it?
4. **Which language comes next,** JavaScript or Java?
