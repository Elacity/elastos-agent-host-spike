//! Compile a program written in C: the app itself or one of its parts.
//!
//! The clang of this computer only reads the C. Every translation after that is
//! done by one linker, the one of the pinned Rust release, which has a whole
//! compiler inside. So the program does not depend on the computer that built it.
//! `c.lock` in the project records what each source gave, and a computer whose
//! clang reads the same source in another way is refused instead of quietly
//! making another app.

use std::collections::BTreeMap;
use std::path::{Component, Path};

use anyhow::{bail, ensure, Context, Result};
use elastos_server::c_apps::{self, plain_command, Tools, LIBRARY};
use sha2::{Digest, Sha256};

use super::modules::{path_text, MAX_BYTES};
use super::Core;

const READ: &[&str] = &[
    "--target=wasm32-unknown-unknown",
    "--no-default-config",
    // The WebAssembly that Home runs, named one by one: compilers differ in
    // what they take for granted.
    "-mcpu=mvp",
    "-mbulk-memory",
    "-msign-ext",
    "-mmutable-globals",
    "-mnontrapping-fptoint",
    "-std=gnu11",
    "-Os",
    "-Xclang",
    "-disable-llvm-passes",
    "-S",
    "-emit-llvm",
    "-ffreestanding",
    "-nostdinc",
    "-fno-builtin",
    "-fno-math-errno",
    "-ffp-contract=off",
    "-fno-strict-aliasing",
    "-fno-ident",
    "-fvisibility=hidden",
    "-Wall",
    "-Wextra",
    "-Werror=date-time",
    "-Werror=implicit-function-declaration",
    "-Werror=implicit-int",
    "-Werror=incompatible-pointer-types",
    "-Werror=int-conversion",
    "-Werror=return-type",
];
const PACK: &[&str] = &[
    "--target=wasm32-unknown-unknown",
    "--no-default-config",
    "-Xclang",
    "-disable-llvm-passes",
    "-c",
    "-emit-llvm",
    "-x",
    "ir",
];
/// A deep recursion ends at the bottom of the memory and stops the program; it
/// cannot reach the program's data.
const LINK: &[&str] = &[
    "-flavor",
    "wasm",
    "--no-entry",
    "--lto-O2",
    "--strip-all",
    "--stack-first",
    "-z",
    "stack-size=262144",
    "--fatal-warnings",
    "-o",
    "program.wasm",
];

/// The library's own files in an app and in a part.
const APP: &[&str] = &["check.c", "ed25519.c", "home.c", "libc.c"];
const PART: &[&str] = &["libc.c", "part.c"];

/// The interfaces an app in C can use, the same as an app in Rust. The program
/// asks for those it calls and no other.
const INTERFACES: [&str; 3] = ["elastos:core@0.1", "elastos:ui@0.2", "elastos:modules@0.1"];
const WORLD: &str = "package elastos:app; world app { include elastos:core/core@0.1.0; \
                     import elastos:ui/ui@0.2.0; import elastos:modules/modules@0.1.0; }";

/// Path in the project, with `/`, and bytes.
type Files = BTreeMap<String, Vec<u8>>;

/// Compile the C program at `program` inside the project `dir`; empty is the app.
pub(super) fn compile(dir: &Path, program: &Path, records: &mut Records) -> Result<Core> {
    c_apps::ensure_on()?;
    let tools = c_apps::tools(dir)?;
    let is_app = program.as_os_str().is_empty();
    let source = path_text(&program.join("src"))?.replace(std::path::MAIN_SEPARATOR, "/");
    let mut files = Files::new();
    read_folder(dir, &source, &mut files)?;
    let own = files.keys().filter(|path| path.ends_with(".c")).cloned();
    let library = if is_app { APP } else { PART };
    let library = library.iter().map(|name| format!("{LIBRARY}/src/{name}"));
    let units: Vec<String> = library.chain(own).collect();
    read_folder(dir, LIBRARY, &mut files)
        .context(say!("cli.the_project_has_no_c_library_copy_lib_elastos"))?;

    // The compiler sees a copy: what was read is what is built and recorded.
    let scratch = tempfile::tempdir()?;
    let work = scratch.path().canonicalize()?;
    let tree = work.join("project");
    for (path, bytes) in &files {
        let file = tree.join(path);
        std::fs::create_dir_all(file.parent().context("a file in a folder")?)?;
        std::fs::write(file, bytes)?;
    }
    let mut objects = Vec::new();
    for (index, unit) in units.iter().enumerate() {
        ensure!(files.contains_key(unit), "{unit} is missing");
        objects.push(read_unit(&tools, &tree, &source, unit, index)?);
    }
    let wasm = link(&tools, &tree, &objects)?;
    records.remember(&source, &digest(&files), &wasm, &tools.clang_version);
    let wasm = if is_app { with_interfaces(wasm)? } else { wasm };
    let mut forbidden_paths = vec![path_text(&work)?, path_text(dir)?];
    forbidden_paths.extend(super::home_folder().ok());
    Ok(Core {
        wasm,
        forbidden_paths,
    })
}

/// Every file below `folder`, without links.
fn read_folder(dir: &Path, folder: &str, files: &mut Files) -> Result<()> {
    let place = dir.join(folder);
    let meta = std::fs::symlink_metadata(&place).with_context(|| folder.to_owned())?;
    ensure!(meta.is_dir(), "{folder} is not a folder of its own");
    ensure!(folder.matches('/').count() < 16, "{folder} is too deep");
    for entry in std::fs::read_dir(&place)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name
            .to_str()
            .filter(|name| !name.contains(['\\', '\n', '"']))
            .with_context(|| format!("{folder} has a file whose name a build cannot use"))?;
        if name.starts_with('.') {
            continue;
        }
        let path = format!("{folder}/{name}");
        let kind = entry.file_type()?;
        if kind.is_dir() {
            read_folder(dir, &path, files)?;
            continue;
        }
        ensure!(kind.is_file(), "{path} is not a regular file");
        files.insert(path, std::fs::read(entry.path())?);
        let size: usize = files.values().map(Vec::len).sum();
        ensure!(
            files.len() <= 4096 && size as u64 <= MAX_BYTES,
            "{folder} holds more than a build reads"
        );
    }
    Ok(())
}

/// Let clang read one file and write down what it means, in the linker's form.
fn read_unit(tools: &Tools, tree: &Path, source: &str, unit: &str, index: usize) -> Result<String> {
    let [text, uses, object] = ["ll", "d", "bc"].map(|kind| format!("{index}.{kind}"));
    let read = plain_command(&tools.clang, tree)
        .args(READ)
        .arg(format!("-I{LIBRARY}/include"))
        .arg(format!("-I{source}"))
        .args(["-MD", "-MF", &uses, "-x", "c", unit, "-o", &text])
        .output()?;
    let said = String::from_utf8_lossy(&read.stderr);
    ensure!(
        read.status.success(),
        say!("cli.the_c_compiler_stopped_said"),
        said = said.trim()
    );
    if !said.trim().is_empty() {
        eprintln!("{}", said.trim());
    }
    if let Some(path) = outside(&std::fs::read_to_string(tree.join(&uses))?) {
        bail!("{unit} includes {path}, which is not in the project");
    }
    let meaning = std::fs::read_to_string(tree.join(&text))?;
    std::fs::write(tree.join(&text), one_reading(&meaning))?;
    let packed = plain_command(&tools.clang, tree)
        .args(PACK)
        .args([&text, "-o", &object])
        .output()?;
    ensure!(
        packed.status.success(),
        "the C compiler could not write {unit} for the linker: {}",
        String::from_utf8_lossy(&packed.stderr).trim()
    );
    Ok(object)
}

/// The first file that a unit read from outside the project. The list is one
/// make rule, whose paths are relative for everything inside.
fn outside(uses: &str) -> Option<&str> {
    let (_, files) = uses.split_once(": ")?;
    files
        .split_whitespace()
        .filter(|path| *path != "\\")
        .find(|path| {
            !Path::new(path)
                .components()
                .all(|part| matches!(part, Component::Normal(_) | Component::CurDir))
        })
}

/// Clang 20 and later add a promise to the address of a field, which older ones
/// do not know, and the linker uses it. Without it both write the same program.
/// Taking a promise back is always right.
fn one_reading(meaning: &str) -> String {
    let mut out = String::with_capacity(meaning.len());
    for line in meaning.split_inclusive('\n') {
        // A text of the program stays as it is.
        if line.contains("c\"") {
            out.push_str(line);
            continue;
        }
        let line = line
            .replace("getelementptr inbounds nuw ", "getelementptr inbounds ")
            .replace("getelementptr nuw ", "getelementptr ")
            .replace("trunc nuw ", "trunc ");
        out.push_str(&line);
    }
    out
}

fn link(tools: &Tools, tree: &Path, objects: &[String]) -> Result<Vec<u8>> {
    let linked = plain_command(&tools.linker, tree)
        .args(LINK)
        .args(objects)
        .output()?;
    let said = String::from_utf8_lossy(&linked.stderr);
    if !linked.status.success() {
        bail!(link_failed(&said, &tools.clang_version));
    }
    Ok(std::fs::read(tree.join("program.wasm"))?)
}

/// Say what is missing in the words of a C program.
fn link_failed(said: &str, clang_version: &str) -> String {
    let undefined: std::collections::BTreeSet<&str> = said
        .lines()
        .filter_map(|line| line.split_once("undefined symbol: "))
        .map(|(_, name)| name.trim())
        .collect();
    if undefined.contains("elastos_main") {
        return "the program has no main. Write int main(void) in a file that includes \
                <elastos.h>, or <elastos_part.h> for a part"
            .into();
    }
    if !undefined.is_empty() {
        let names: Vec<_> = undefined.into_iter().collect();
        return format!(
            "the program calls {}, which is neither in src/ nor in its C library ({LIBRARY})",
            names.join(", ")
        );
    }
    format!(
        "the linker stopped. The compiler may be too new for it ({clang_version}):\n{}",
        said.trim()
    )
}

/// Tell the component encoder which interfaces the program was written for.
fn with_interfaces(mut wasm: Vec<u8>) -> Result<Vec<u8>> {
    let mut resolve = wit_parser::Resolve::default();
    for id in INTERFACES {
        let package = elastos_common::pinned_wit_package(id).context("a known package")?;
        let text = std::str::from_utf8(package.wit_bytes)?;
        resolve.push_str(package.project_path(), text)?;
    }
    let app = resolve.push_str("app.wit", WORLD)?;
    let world = resolve.select_world(&[app], Some("app"))?;
    wit_component::embed_component_metadata(
        &mut wasm,
        &resolve,
        world,
        wit_component::StringEncoding::UTF8,
    )?;
    Ok(wasm)
}

/// Everything that decides what a program becomes, but the compiler.
fn digest(files: &Files) -> String {
    let mut all = Sha256::new();
    let flags = [READ, PACK, LINK].concat().join("\n");
    all.update(Sha256::digest(flags));
    for (path, bytes) in files {
        all.update(path.as_bytes());
        all.update([0]);
        all.update(Sha256::digest(bytes));
    }
    hex::encode(all.finalize())
}

const LOCK: &str = "c.lock";
const LOCK_SCHEMA: &str = "elastos.c-lock/v1";

/// What the sources of one program gave when they were last built.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Built {
    source_sha256: String,
    program_sha256: String,
    compiler: String,
}

#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Lock {
    schema: String,
    programs: BTreeMap<String, Built>,
}

/// The app and its parts share one record. Nothing reaches disk during compilation.
#[derive(Default)]
pub(super) struct Records(BTreeMap<String, Built>);

impl Records {
    fn remember(&mut self, source: &str, files: &str, wasm: &[u8], compiler: &str) {
        let built = Built {
            source_sha256: files.to_owned(),
            program_sha256: hex::encode(Sha256::digest(wasm)),
            compiler: compiler.to_owned(),
        };
        self.0.insert(source.to_owned(), built);
    }

    pub(super) fn publish<T>(
        self,
        dir: &Path,
        place_build: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        if self.0.is_empty() {
            return place_build();
        }
        // Even a byte-identical record can still be rolled back. Hold the
        // project through placement and recovery, across renames of c.lock.
        #[cfg(not(windows))]
        let project = std::fs::File::open(dir)?;
        #[cfg(not(windows))]
        project
            .try_lock()
            .context(say!("cli.could_not_lock_this_project_check_for"))?;
        #[cfg(windows)]
        let _project = {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .share_mode(0)
                .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
                .open(dir.join(".c.lock.publishing"))
                .context(say!("cli.could_not_lock_this_project_check_for"))?
        };
        let place = dir.join(LOCK);
        let old = current(dir)?;
        let mut lock = match &old {
            None => Lock {
                schema: LOCK_SCHEMA.into(),
                programs: BTreeMap::new(),
            },
            Some(bytes) => serde_json::from_slice::<Lock>(bytes)
                .ok()
                .filter(|lock| lock.schema == LOCK_SCHEMA)
                .with_context(|| format!("{LOCK} is not a file that a build wrote"))?,
        };
        let mut changed = false;
        for (source, built) in self.0 {
            if let Some(before) = lock.programs.get(&source) {
                if before.source_sha256 == built.source_sha256 {
                    ensure!(
                        before.program_sha256 == built.program_sha256,
                        say!("cli.source_did_not_change_but_this_computers"),
                        source = source,
                        compiler = before.compiler,
                        compiler_2 = built.compiler,
                        LOCK = LOCK
                    );
                    continue;
                }
            }
            lock.programs.insert(source, built);
            changed = true;
        }
        if !changed {
            return place_build();
        }
        lock.programs.retain(|source, _| dir.join(source).is_dir());
        let text = serde_json::to_string_pretty(&lock)? + "\n";
        let next = prepared(dir, text.as_bytes())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            next.as_file()
                .set_permissions(std::fs::Permissions::from_mode(0o644))?;
        }
        // Reserve the space for recovery before either name changes.
        let earlier = if let Some(bytes) = &old {
            let copy = prepared(dir, bytes)?;
            copy.as_file()
                .set_permissions(std::fs::symlink_metadata(&place)?.permissions())?;
            Some(copy)
        } else {
            None
        };
        ensure!(
            current(dir)? == old,
            say!("server.this_file_changed_reload_and_try_again")
        );
        if earlier.is_some() {
            next.persist(&place)?;
        } else {
            next.persist_noclobber(&place)?;
        }
        let restore = || -> Result<()> {
            if current(dir)?.as_deref() != Some(text.as_bytes()) {
                return Ok(());
            }
            if let Some(file) = earlier {
                file.persist(&place)?;
            } else {
                std::fs::remove_file(&place)?;
            }
            Ok(())
        };
        place_build().map_err(|error| match restore() {
            Ok(()) => error,
            Err(rollback) => error.context(format!("restoring {LOCK}: {rollback:#}")),
        })
    }
}

fn current(dir: &Path) -> Result<Option<Vec<u8>>> {
    use std::io::Read;
    match std::fs::symlink_metadata(dir.join(LOCK)) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        found => ensure!(found?.is_file(), "{LOCK} is not a file that a build wrote"),
    }
    let mut file = super::bundle_file(dir, Path::new(LOCK), false)?;
    ensure!(
        file.metadata()?.is_file(),
        "{LOCK} is not a file that a build wrote"
    );
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

fn prepared(dir: &Path, bytes: &[u8]) -> Result<tempfile::NamedTempFile> {
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    std::io::Write::write_all(&mut file, bytes)?;
    file.as_file().sync_all()?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn remember(dir: &Path, source: &str, files: &str, wasm: &[u8], compiler: &str) -> Result<()> {
        let mut records = Records::default();
        records.remember(source, files, wasm, compiler);
        records.publish(dir, || Ok(()))
    }

    #[test]
    fn a_second_build_cannot_adopt_a_provisional_record() -> Result<()> {
        let project = tempfile::tempdir()?;
        let dir = project.path();
        fs::create_dir(dir.join("src"))?;
        let bundle = dir.join("bundle");
        let build = || {
            let mut records = Records::default();
            records.remember("src", "s", b"w", "clang");
            records
        };
        let place = || {
            fs::create_dir(&bundle)?;
            fs::copy(dir.join(LOCK), bundle.join("record"))?;
            Ok(())
        };
        let failed: Result<()> = build().publish(dir, || {
            assert!(dir.join(LOCK).is_file());
            let error = build().publish(dir, place).unwrap_err();
            assert!(error.to_string().contains("another build"), "{error:#}");
            assert!(!bundle.exists());
            bail!("swap failed")
        });
        assert_eq!(failed.unwrap_err().to_string(), "swap failed");
        assert!(!dir.join(LOCK).exists());
        build().publish(dir, place)?;
        assert!(build().publish(dir, place).is_err());
        assert_eq!(fs::read(dir.join(LOCK))?, fs::read(bundle.join("record"))?);
        Ok(())
    }

    #[test]
    fn failed_publication_restores_the_exact_record() -> Result<()> {
        let project = tempfile::tempdir()?;
        let dir = project.path();
        let path = dir.join(LOCK);
        fs::create_dir(dir.join("src"))?;
        let prior = br#"{"schema":"elastos.c-lock/v1","programs":{}}"#;
        for previous in [None, Some(prior.to_vec())] {
            if let Some(bytes) = &previous {
                fs::write(&path, bytes)?;
            }
            let mut records = Records::default();
            records.remember("src", "s", b"w", "clang");
            let failed: Result<()> = records.publish(dir, || bail!("swap failed"));
            assert_eq!(failed.unwrap_err().to_string(), "swap failed");
            assert_eq!(fs::read(&path).ok(), previous);
        }
        Ok(())
    }

    #[test]
    fn failed_rollback_keeps_the_publication_error() -> Result<()> {
        let project = tempfile::tempdir()?;
        let dir = project.path();
        let path = dir.join(LOCK);
        fs::create_dir(dir.join("src"))?;
        let mut records = Records::default();
        records.remember("src", "s", b"w", "clang");
        let failed: Result<()> = records.publish(dir, || {
            fs::remove_file(&path)?;
            fs::create_dir(&path)?;
            bail!("swap failed, earlier build at bundle.kept-1")
        });
        let error = failed.unwrap_err();
        assert_eq!(
            error.root_cause().to_string(),
            "swap failed, earlier build at bundle.kept-1"
        );
        assert!(error
            .to_string()
            .contains("c.lock is not a file that a build wrote"));
        Ok(())
    }

    #[test]
    fn the_same_source_never_becomes_another_program_unseen() {
        let project = tempfile::tempdir().unwrap();
        let dir = project.path();
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::create_dir_all(dir.join("parts/words/src")).unwrap();
        let build = |source: &str, files: &str, wasm: &[u8], compiler: &str| {
            remember(dir, source, files, wasm, compiler).map_err(|error| error.to_string())
        };
        build("src", "s1", b"one", "clang 18").unwrap();
        build("parts/words/src", "p1", b"part", "clang 18").unwrap();
        let first = fs::read_to_string(dir.join(LOCK)).unwrap();
        // Another compiler that makes the same program is welcome.
        build("src", "s1", b"one", "clang 21").unwrap();
        assert_eq!(fs::read_to_string(dir.join(LOCK)).unwrap(), first);
        // One that makes another program is not, and the record stays.
        let said = build("src", "s1", b"two", "clang 21").unwrap_err();
        for text in [
            "clang 18",
            "clang 21",
            "another content ID",
            "delete c.lock",
        ] {
            assert!(said.contains(text), "{text}: {said}");
        }
        assert_eq!(fs::read_to_string(dir.join(LOCK)).unwrap(), first);
        // A changed source is a new program, and only its own record changes.
        build("src", "s2", b"two", "clang 21").unwrap();
        build("parts/words/src", "p1", b"part", "clang 21").unwrap();
        assert!(build("parts/words/src", "p1", b"other", "clang 21").is_err());
        // The record of a part that is gone goes with it.
        fs::remove_dir_all(dir.join("parts")).unwrap();
        build("src", "s3", b"three", "clang 21").unwrap();
        let lock: Lock = serde_json::from_slice(&fs::read(dir.join(LOCK)).unwrap()).unwrap();
        assert_eq!(lock.programs.keys().collect::<Vec<_>>(), ["src"]);
    }

    #[test]
    fn a_damaged_record_stops_the_build_and_stays() {
        for text in ["", "{}", "{\"schema\":\"other\",\"programs\":{}}"] {
            let project = tempfile::tempdir().unwrap();
            fs::write(project.path().join(LOCK), text).unwrap();
            let said = remember(project.path(), "src", "s", b"w", "clang").unwrap_err();
            assert!(said.to_string().contains("not a file that a build wrote"));
            assert_eq!(fs::read_to_string(project.path().join(LOCK)).unwrap(), text);
        }
    }

    #[test]
    fn a_program_reads_only_files_of_its_project() {
        let rule = "0.ll: src/app.c lib/elastos-c/include/elastos.h \\\n  src/sub/a.h\n";
        assert_eq!(outside(rule), None);
        for path in ["/usr/include/stdio.h", "../other/a.h", "src/../../a.h"] {
            let rule = format!("0.ll: src/app.c \\\n  {path}\n");
            assert_eq!(outside(&rule), Some(path));
        }
    }

    #[test]
    fn only_the_promise_of_newer_compilers_is_taken_back() {
        let meaning = "  %3 = getelementptr inbounds nuw %struct.a, ptr %2, i32 0, i32 1\n\
                       @t = constant [32 x i8] c\"getelementptr inbounds nuw trunc nuw \"\n\
                       \x20 %4 = trunc nuw i8 %3 to i1\n  %5 = add nuw nsw i32 %4, 1\n";
        let read = one_reading(meaning);
        assert!(read.contains("getelementptr inbounds %struct.a"));
        assert!(read.contains("c\"getelementptr inbounds nuw trunc nuw \""));
        assert!(read.contains("trunc i8 %3 to i1") && read.contains("add nuw nsw"));
    }

    #[test]
    fn what_the_linker_misses_is_said_in_words() {
        let none = "rust-lld: error: 0.bc: undefined symbol: elastos_main\n";
        assert!(link_failed(none, "clang").contains("int main(void)"));
        let two = "rust-lld: error: a: undefined symbol: pow\nrust-lld: error: b: undefined symbol: fopen\n\
                   rust-lld: error: c: undefined symbol: pow\n";
        assert!(link_failed(two, "clang").contains("calls fopen, pow, which"));
        let other = link_failed("rust-lld: error: 0.bc: Unknown attribute kind", "clang 99");
        assert!(other.contains("clang 99") && other.contains("Unknown attribute kind"));
    }

    #[cfg(unix)]
    #[test]
    fn sources_come_without_links() {
        let project = tempfile::tempdir().unwrap();
        let dir = project.path();
        fs::create_dir_all(dir.join("src/more")).unwrap();
        fs::write(dir.join("src/app.c"), "a").unwrap();
        fs::write(dir.join("src/more/b.h"), "b").unwrap();
        fs::write(dir.join("src/.hidden"), "h").unwrap();
        let mut files = Files::new();
        read_folder(dir, "src", &mut files).unwrap();
        assert_eq!(
            files.keys().collect::<Vec<_>>(),
            ["src/app.c", "src/more/b.h"]
        );
        std::os::unix::fs::symlink("/etc/hosts", dir.join("src/more/hosts.h")).unwrap();
        let said = read_folder(dir, "src", &mut Files::new()).unwrap_err();
        assert!(said
            .to_string()
            .contains("src/more/hosts.h is not a regular file"));
    }

    #[test]
    fn an_app_is_written_for_the_same_interfaces_as_one_in_rust() {
        let rust = include_str!("../../../elastos-capsule-os/src/export.rs");
        assert!(rust.contains(&format!("inline: \"{WORLD}\"")));
        let wasm = with_interfaces(b"\0asm\x01\0\0\0".to_vec()).unwrap();
        assert!(memchr::memmem::find(&wasm, b"component-type").is_some());
        for id in INTERFACES {
            let name = elastos_common::pinned_wit_package(id).unwrap().package_name;
            let name = name.split('@').next().unwrap();
            assert!(memchr::memmem::find(&wasm, name.as_bytes()).is_some());
        }
    }
}
