# What an app in JavaScript needs

This proposal builds on [apps in C](CAPSULE_LANGUAGES.md). It has yet to be implemented.

**An app needs its own engine.** No JavaScript engine is available
in this repository, in `elastos/Cargo.lock`, or in the package folders of the
build machines. The Node on those machines and the engine of a browser belong to
the computer and not to the app, so they do not fit: an app has to bring its own.
`elastos capsule init --language javascript` says this and writes nothing.

## The engine is one more library in C

The way for C carries it: the engine is C source in the project, the same build
compiles it, and `c.lock` keeps the content ID the same.

| Question | Proposal |
| --- | --- |
| **Which engine?** | QuickJS, MIT licence. It reports errors through return values. Duktape and MuJS jump out of functions with `setjmp`, which our C library does not have. Boa is in Rust and would bring back the fixed builder. |
| **Where does it run?** | In the app's program, not in a part. A part starts with fresh memory each time and may take 16 MiB, 2 seconds and 1 MiB of input. The program keeps its memory and has up to 128 MiB. |
| **Where is the script?** | Inside the program, as bytes that the build puts there. The app's signed record then covers it. |
| **What does a script see?** | The same calls as C: draw, show, wait, ask, read, run a part. No `fetch`, no files, no timers but `sleep`. |

## Steps

1. **Decide on the engine.** It is a new outside package, so the owner of the
   project has to agree. Pin one commit, keep its licence, and record the SHA-256
   of every file.
2. **Fill the gaps in the C library.** By our knowledge of QuickJS, not by a trial:
   the rest of `math.h` (about 30 functions such as `sin`, `exp`, `log`, `pow` and
   `fmod`), `strtod`, `%e` and `%g`, and `gettimeofday` and `localtime_r` for
   `Date`. The functions of `math.h` need a source of their own, because each
   computer's own gives slightly different digits.
3. **Write the bridge** `lib/elastos-js/home.c`: JavaScript objects for the screen
   and the events, and one function per call to Home. An error in the script ends
   the app with its text and line.
4. **Teach `init` and `build`:** `src/app.js`, a starter with a part, and the
   script as bytes in the program.
5. **Measure** the size, the time and the computing budget of a start, and a
   build's time. Refuse a script that does not parse during the build, not in Home.
6. **Test** with the engine's own tests inside the app's walls, the same content ID
   on a Mac and on Linux, and the starter from `init` to a running app.

Java would take the same road: a small virtual machine in C as the library, and
the classes as bytes. We have not looked for one.
