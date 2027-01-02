//! The app library inside this program, and the copy of it in a project.
//!
//! `capsule init` writes the copy to `lib/`, so a project needs no checkout and
//! no download for it. The interface packages an app can name in `wit_interfaces`
//! come with it in `wit/`, for the same reason. `lib/VERSION` names the elastos version it came from and
//! the digest of what was written. `capsule build` says when this program has a
//! newer one, and `capsule renew` replaces a copy that nobody changed.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context, Result};
use elastos_common::{named_interfaces, wit_interface_sha256, PINNED_WIT_PACKAGES};
use sha2::{Digest, Sha256};

const ELASTOS_VERSION: &str = env!("ELASTOS_VERSION");
const VERSION_FILE: &str = "lib/VERSION";
/// The one interface file of a project that a test version of 3.0 made, before
/// the packages. No other version had it.
const WHOLE_WIT: &str = "wit/elastos-bus-v2.wit";
const MANIFEST: &str = "capsule.json";
const FOLDERS: [&str; 2] = ["lib/elastos-capsule-os", "lib/elastos-frame-rules"];
/// What a paid app checks its pass with. A project from an earlier elastos has
/// none of it, and an app that sells nothing leaves it alone.
const PASS_FOLDERS: [&str; 2] = ["lib/elastos-common", "lib/elastos-pass"];

/// The language of a project's app. Each has a library of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    Rust,
    C,
}

impl Language {
    /// A project with the C library alone is one in C; every other is one in Rust.
    /// An app in Rust can have a copy of the C library for a part, which is not
    /// recorded in `lib/VERSION`.
    fn of(dir: &Path) -> Self {
        let there = |folder: &str| std::fs::symlink_metadata(dir.join(folder)).is_ok();
        if there(crate::c_apps::LIBRARY) && !there(FOLDERS[0]) {
            Self::C
        } else {
            Self::Rust
        }
    }

    /// The folders of the library in a project.
    fn folders(self) -> &'static [&'static str] {
        match self {
            Self::Rust => &FOLDERS,
            Self::C => &[crate::c_apps::LIBRARY],
        }
    }

    fn files(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Rust => &FILES,
            Self::C => &crate::c_apps::FILES,
        }
    }
}

/// Path in the project, and text.
const FILES: [(&str, &str); 29] = [
    (
        "lib/elastos-capsule-os/Cargo.toml",
        "[package]\nname = \"elastos-capsule-os\"\nversion = \"0.1.0\"\nedition = \"2021\"\nlicense = \"MIT\"\n\n\
         [dependencies]\nelastos-frame-rules = { path = \"../elastos-frame-rules\" }\n\n\
         [features]\n# A host for tests that run on your computer.\nfake = []\n",
    ),
    (
        "lib/elastos-capsule-os/src/app.rs",
        include_str!("../../elastos-capsule-os/src/app.rs"),
    ),
    (
        "lib/elastos-capsule-os/src/export.rs",
        include_str!("../../elastos-capsule-os/src/export.rs"),
    ),
    (
        "lib/elastos-capsule-os/src/fake.rs",
        include_str!("../../elastos-capsule-os/src/fake.rs"),
    ),
    (
        "lib/elastos-capsule-os/src/host.rs",
        include_str!("../../elastos-capsule-os/src/host.rs"),
    ),
    (
        "lib/elastos-capsule-os/src/lib.rs",
        include_str!("../../elastos-capsule-os/src/lib.rs"),
    ),
    (
        "lib/elastos-capsule-os/src/messages.rs",
        include_str!("../../elastos-capsule-os/src/messages.rs"),
    ),
    (
        "lib/elastos-capsule-os/src/parts.rs",
        include_str!("../../elastos-capsule-os/src/parts.rs"),
    ),
    (
        "lib/elastos-capsule-os/src/pass.rs",
        include_str!("../../elastos-capsule-os/src/pass.rs"),
    ),
    (
        "lib/elastos-capsule-os/src/seen.rs",
        include_str!("../../elastos-capsule-os/src/seen.rs"),
    ),
    (
        "lib/elastos-capsule-os/src/signed.rs",
        include_str!("../../elastos-capsule-os/src/signed.rs"),
    ),
    (
        "lib/elastos-capsule-os/src/ui.rs",
        include_str!("../../elastos-capsule-os/src/ui.rs"),
    ),
    (
        "lib/elastos-capsule-os/src/v3.rs",
        include_str!("../../elastos-capsule-os/src/v3.rs"),
    ),
    (
        "lib/elastos-capsule-os/src/v3/build.rs",
        include_str!("../../elastos-capsule-os/src/v3/build.rs"),
    ),
    (
        "lib/elastos-capsule-os/src/v3/export.rs",
        include_str!("../../elastos-capsule-os/src/v3/export.rs"),
    ),
    (
        "lib/elastos-capsule-os/src/v3/fake.rs",
        include_str!("../../elastos-capsule-os/src/v3/fake.rs"),
    ),
    (
        "lib/elastos-common/Cargo.toml",
        "[package]\nname = \"elastos-common\"\nversion = \"0.1.0\"\nedition = \"2021\"\nlicense = \"MIT\"\n\n\
         [dependencies]\nserde = { version = \"1.0\", features = [\"derive\"] }\nsha2 = \"0.10\"\nthiserror = \"1.0\"\n",
    ),
    (
        "lib/elastos-common/src/access_proof.rs",
        include_str!("../../elastos-common/src/access_proof.rs"),
    ),
    (
        "lib/elastos-common/src/lib.rs",
        "//! The one part of Home's own crate of this name that an app needs: how a\n\
         //! proof of the pass is written, and how its signature is checked.\n\
         pub mod access_proof;\n",
    ),
    (
        "lib/elastos-frame-rules/Cargo.toml",
        "[package]\nname = \"elastos-frame-rules\"\nversion = \"0.1.0\"\nedition = \"2021\"\nlicense = \"MIT\"\n\n\
         [features]\n# Home's own use of these words. An app has none for it.\nserde = []\n",
    ),
    (
        "lib/elastos-frame-rules/src/lib.rs",
        include_str!("../../elastos-frame-rules/src/lib.rs"),
    ),
    (
        "lib/elastos-frame-rules/src/picture.rs",
        include_str!("../../elastos-frame-rules/src/picture.rs"),
    ),
    (
        "lib/elastos-frame-rules/src/v3.rs",
        include_str!("../../elastos-frame-rules/src/v3.rs"),
    ),
    (
        "lib/elastos-frame-rules/src/v3/check.rs",
        include_str!("../../elastos-frame-rules/src/v3/check.rs"),
    ),
    (
        "lib/elastos-frame-rules/src/v3/model.rs",
        include_str!("../../elastos-frame-rules/src/v3/model.rs"),
    ),
    (
        "lib/elastos-frame-rules/src/v3/seen.rs",
        include_str!("../../elastos-frame-rules/src/v3/seen.rs"),
    ),
    (
        "lib/elastos-frame-rules/src/v3/services.rs",
        include_str!("../../elastos-frame-rules/src/v3/services.rs"),
    ),
    (
        "lib/elastos-pass/Cargo.toml",
        "[package]\nname = \"elastos-pass\"\nversion = \"0.1.0\"\nedition = \"2021\"\nlicense = \"MIT\"\n\n\
         [dependencies]\nelastos-capsule-os = { path = \"../elastos-capsule-os\" }\n\
         elastos-common = { path = \"../elastos-common\" }\nserde_json = \"1.0\"\n",
    ),
    (
        "lib/elastos-pass/src/lib.rs",
        include_str!("../../../app-library/elastos-pass/src/lib.rs"),
    ),
];

/// The packages of the starter app. One with parts of its own names `PARTS` too.
const STARTER: [&str; 2] = ["elastos:core@0.1", "elastos:ui@0.2"];
const PARTS: &str = "elastos:modules@0.1";

/// `wit_interfaces` of an app that `capsule init` writes: each interface package
/// it uses, by the package's own version and digest.
pub(crate) fn interfaces(with_parts: bool) -> serde_json::Value {
    let names = STARTER.into_iter().chain(with_parts.then_some(PARTS));
    serde_json::json!(named_interfaces(&names.collect::<Vec<_>>()))
}

/// Path, NUL, text digest, for each file in order.
fn digest<'a>(files: impl Iterator<Item = (&'a str, &'a [u8])>) -> String {
    let mut all = Sha256::new();
    for (path, bytes) in files {
        all.update(path.as_bytes());
        all.update([0]);
        all.update(Sha256::digest(bytes));
    }
    hex::encode(all.finalize())
}

/// Everything `init` and `renew` write, in the order of the digest.
fn own_files(language: Language) -> Vec<(String, &'static [u8])> {
    let library = language.files().iter();
    let library = library.map(|(path, text)| (path.to_string(), text.as_bytes()));
    let mut files: Vec<_> = PINNED_WIT_PACKAGES
        .iter()
        .map(|package| (package.project_path(), package.wit_bytes))
        .chain(library)
        .collect();
    files.sort();
    files
}

/// The folder of each interface package in a project, such as `wit/core-0.1`.
fn package_folders() -> impl Iterator<Item = String> {
    let paths = PINNED_WIT_PACKAGES.iter().map(|it| it.project_path());
    paths.map(|path| path.trim_end_matches("/package.wit").to_string())
}

/// This program's library, as an elastos of `version` would have recorded it.
fn own_digest(version: &str, language: Language) -> String {
    let files = own_files(language);
    let files = files.iter().map(|(path, bytes)| (path.as_str(), *bytes));
    digest(
        [(VERSION_FILE, version.as_bytes())]
            .into_iter()
            .chain(files),
    )
}

/// The rest of `lib/VERSION`. A project keeps the text of the elastos that wrote
/// it, so when this text changes, `renew` has to know the earlier one too.
const VERSION_TAIL: &str =
    "This is the app library of the version above. To replace it with the one of\n\
     your elastos: elastos capsule renew\n";

fn version_text(version: &str, digest: &str) -> String {
    format!("{version}\n{digest}\n{VERSION_TAIL}")
}

/// Write the library and the interface packages into a new project.
pub(crate) fn write(dir: &Path, language: Language) -> Result<()> {
    for (path, bytes) in own_files(language) {
        write_new(&dir.join(path), bytes)?;
    }
    let version = format!("elastos {ELASTOS_VERSION}");
    let text = version_text(&version, &own_digest(&version, language));
    write_new(&dir.join(VERSION_FILE), text.as_bytes())
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    std::fs::create_dir_all(path.parent().context("missing parent")?)?;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .with_context(|| format!("cannot write {}", path.display()))?;
    Ok(file.write_all(bytes)?)
}

/// What `lib/VERSION` says about a project's copy. The digest covers the version
/// too, so with it the whole text is known.
struct Recorded {
    text: Vec<u8>,
    version: String,
    digest: String,
    language: Language,
}

/// None: the project has no copy.
fn recorded(dir: &Path) -> Result<Option<Recorded>> {
    let missing = std::fs::symlink_metadata(dir.join(VERSION_FILE))
        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound);
    if missing {
        return Ok(None);
    }
    let text = read_file(dir, VERSION_FILE)?;
    let damaged = || format!("{VERSION_FILE} is damaged");
    let words = std::str::from_utf8(&text).with_context(damaged)?;
    let mut lines = words.lines().map(str::to_string);
    let (version, digest) = lines.next().zip(lines.next()).with_context(damaged)?;
    Ok(Some(Recorded {
        text,
        version,
        digest,
        language: Language::of(dir),
    }))
}

/// A build from source is `X.Y.Z-dev` before and after the release `X.Y.Z`, so
/// it counts as that release.
fn is_newer_release(ours: &str, written_by: &str) -> bool {
    let ours = ours.strip_suffix("-dev").unwrap_or(ours);
    crate::update::compare_release_versions(ours, written_by).is_ok_and(|order| order.is_gt())
}

impl Recorded {
    /// A newer elastos wrote this copy, and it is another library than ours.
    fn is_newer(&self) -> bool {
        let written_by = self.version.strip_prefix("elastos ").unwrap_or_default();
        self.digest != own_digest(&self.version, self.language)
            && is_newer_release(ELASTOS_VERSION, written_by)
    }

    fn newer_than_ours(&self) -> String {
        let version = &self.version;
        format!(
            say!("server.this_app_uses_the_app_library_of_version_2"),
            version = version,
            ELASTOS_VERSION = ELASTOS_VERSION
        )
    }
}

/// One line for `capsule build` when this program has another library.
pub fn renewal_hint(dir: &Path) -> Result<Option<String>> {
    Ok(recorded(dir)?
        .filter(|copy| copy.digest != own_digest(&copy.version, copy.language))
        .map(|copy| match copy.is_newer() {
            true => copy.newer_than_ours(),
            false => format!(
                say!("server.this_app_uses_the_app_library_of_version"),
                version = copy.version,
                ELASTOS_VERSION = ELASTOS_VERSION
            ),
        }))
}

/// What `renew` moves away, except `capsule.json` and `lib/VERSION`: the folders
/// of the library, and the one interface file or the packages that came with it.
fn library_places(dir: &Path) -> Vec<String> {
    let there = |path: &String| std::fs::symlink_metadata(dir.join(path)).is_ok();
    let folders = Language::of(dir).folders().iter();
    let mut places: Vec<String> = folders.map(|folder| folder.to_string()).collect();
    if Language::of(dir) == Language::Rust {
        places.extend(PASS_FOLDERS.map(String::from).into_iter().filter(there));
    }
    let whole = WHOLE_WIT.to_string();
    if there(&whole) {
        places.push(whole);
    } else {
        places.extend(package_folders().filter(there));
    }
    places
}

/// Every file in those places, in the order of the digest.
fn library_files(dir: &Path, places: &[String]) -> Result<Vec<(String, Vec<u8>)>> {
    let mut files = Vec::new();
    for place in places {
        if place == WHOLE_WIT {
            files.push((place.clone(), read_file(dir, place)?));
        } else {
            read_tree(dir, place, &mut files)?;
        }
    }
    files.sort();
    Ok(files)
}

/// The manifest with the interfaces of this program. A project from before the
/// packages named one whole file; it names each package instead.
fn renewed_manifest(
    dir: &Path,
    manifest: &[u8],
    old: &[(String, Vec<u8>)],
    current: bool,
) -> Result<Vec<u8>> {
    let mut json: serde_json::Value = serde_json::from_slice(manifest).context(MANIFEST)?;
    let keys = json.as_object_mut().context(MANIFEST)?;
    let digest_in = |path: &str| {
        let file = old.iter().find(|(known, _)| known == path);
        file.map(|(_, bytes)| hex::encode(Sha256::digest(bytes)))
    };
    let named = |found: Option<&serde_json::Value>, path: &str| -> Result<()> {
        let same = found.and_then(|it| it.as_str()) == digest_in(path).as_deref();
        ensure!(
            found.is_some() && same,
            "{MANIFEST} does not name the interface in {path}"
        );
        Ok(())
    };
    if digest_in(WHOLE_WIT).is_some() {
        named(keys.get("wit_world_sha256"), WHOLE_WIT)?;
        keys.remove("wit_world_sha256");
        keys.remove("bus_contract");
        let parts = ["parts", "modules"].map(|folder| dir.join(folder).is_dir());
        keys.insert("wit_interfaces".into(), interfaces(parts.contains(&true)));
    } else {
        let mut changed = false;
        let pins = keys.get_mut("wit_interfaces");
        let pins = pins.and_then(|pins| pins.as_object_mut());
        for (id, digest) in pins.with_context(|| format!("{MANIFEST} names no interface"))? {
            // A name this program does not know stays, and the build says so.
            // One that is not in every project stays, too.
            if let Some(package) = PINNED_WIT_PACKAGES.iter().find(|it| it.pin_id == id) {
                // During an upgrade the pin must match the library we replace.
                // A verified current library already supplies the correct bytes.
                if !current {
                    named(Some(digest), &package.project_path())?;
                }
                let wanted = wit_interface_sha256(id).context(MANIFEST)?;
                if digest.as_str() != Some(wanted.as_str()) {
                    *digest = wanted.into();
                    changed = true;
                }
            }
        }
        if !changed {
            return Ok(manifest.to_vec());
        }
    }
    Ok((serde_json::to_string_pretty(&json)? + "\n").into_bytes())
}

/// A source file that speaks the interface itself, without the app library.
fn own_bindings(folder: &Path) -> Result<Option<PathBuf>> {
    let named = |path: &Path| path.display().to_string();
    for entry in std::fs::read_dir(folder).with_context(|| named(folder))? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            if let Some(found) = own_bindings(&path)? {
                return Ok(Some(found));
            }
            continue;
        }
        ensure!(!path.is_dir(), "{} is a link to a folder", named(&path));
        if path.extension().is_some_and(|kind| kind == "rs") {
            let bytes = std::fs::read(&path).with_context(|| named(&path))?;
            let text = String::from_utf8_lossy(&bytes);
            if ["wit_bindgen", "product-capsule-v2"]
                .iter()
                .any(|word| text.contains(word))
            {
                return Ok(Some(path));
            }
        }
    }
    Ok(None)
}

fn digest_of(version: &str, files: &[(String, Vec<u8>)]) -> String {
    let files = files
        .iter()
        .map(|(path, bytes)| (path.as_str(), &bytes[..]));
    digest(
        [(VERSION_FILE, version.as_bytes())]
            .into_iter()
            .chain(files),
    )
}

/// The file that somebody changed, added or took away, when that can be known:
/// one that is new in any copy, and every other one in a copy of our own library.
fn changed_file(copy: &Recorded, files: &[(String, Vec<u8>)]) -> Option<String> {
    if copy.text != version_text(&copy.version, &copy.digest).as_bytes() {
        return Some(VERSION_FILE.into());
    }
    for (added, _) in files {
        let mut others = files.to_vec();
        others.retain(|(path, _)| path != added);
        if digest_of(&copy.version, &others) == copy.digest {
            return Some(added.clone());
        }
    }
    let own = (copy.digest == own_digest(&copy.version, copy.language))
        .then(|| own_files(copy.language))?;
    let same = |path: &str, bytes: &[u8]| own.iter().any(|it| it.0 == path && it.1 == bytes);
    let there = |path: &str| files.iter().any(|it| it.0 == path);
    let changed = files.iter().find(|(path, bytes)| !same(path, bytes));
    let changed = changed.map(|(path, _)| path);
    let gone = own.iter().map(|(path, _)| path).find(|path| !there(path));
    changed.or(gone).cloned()
}

/// Replace an unchanged copy with this program's library and interfaces. Returns
/// the version it replaced, or None when the copy is this program's already.
///
/// What it takes away is looked at again before it is deleted. A file that
/// somebody saved in the meantime stays in a folder that the error names.
pub fn renew(dir: &Path) -> Result<Option<String>> {
    renew_with(dir, || ())
}

fn renew_with(dir: &Path, before_the_swap: impl FnOnce()) -> Result<Option<String>> {
    let dir = dir.canonicalize()?;
    // Before anything is read: a link here leads to files of another place.
    for parent in ["lib", "wit"] {
        let found = std::fs::symlink_metadata(dir.join(parent));
        ensure!(
            found.map_or(true, |meta| meta.is_dir()),
            "{parent} is not a folder of its own"
        );
    }
    let copy = recorded(&dir)?
        .context("this folder has no app library to renew; `elastos capsule init` writes one")?;
    ensure!(
        !copy.is_newer(),
        say!("server.newer_than_ours_nothing_was_changed"),
        newer_than_ours = copy.newer_than_ours()
    );
    let places = library_places(&dir);
    let old = library_files(&dir, &places)?;
    if copy.text != version_text(&copy.version, &copy.digest).as_bytes()
        || digest_of(&copy.version, &old) != copy.digest
    {
        let file = changed_file(&copy, &old);
        let file = file.map_or(String::new(), |file| {
            format!(say!("server.the_first_changed_file_is_file"), file = file)
        });
        anyhow::bail!(
            "lib/ or wit/ was changed by hand, and renewing would lose that.{file} \
             Move your change to src/, or keep this copy"
        );
    }
    let language = copy.language;
    let current = copy.digest == own_digest(&copy.version, language);
    if places.iter().any(|place| place == WHOLE_WIT) {
        if let Some(file) = own_bindings(&dir.join("src"))? {
            anyhow::bail!(
                "{} uses {WHOLE_WIT} itself, and renewing would take that file away. \
                 Nothing was changed. First write that source with the app library",
                file.display()
            );
        }
    }

    // The manifest names the interfaces by their digest.
    let manifest = read_file(&dir, MANIFEST)?;
    let renewed = renewed_manifest(&dir, &manifest, &old, current)?;
    if current && renewed == manifest {
        return Ok(None);
    }
    let pass: &[&str] = match language {
        Language::Rust => &PASS_FOLDERS,
        Language::C => &[],
    };
    let own: Vec<String> = (language.folders().iter().chain(pass))
        .map(|folder| folder.to_string())
        .chain(package_folders())
        .collect();
    for place in own.iter().filter(|place| !places.contains(place)) {
        ensure!(
            std::fs::symlink_metadata(dir.join(place)).is_err(),
            "{place} is where the renewed library goes; move yours away first"
        );
    }

    // Everything new is on disk before the first old file moves.
    let work = tempfile::Builder::new()
        .prefix(".renew-")
        .tempdir_in(&dir)?;
    let [new, aside] = ["new", "old"].map(|name| work.path().join(name));
    // A pin repair uses the same swap and concurrent edit check, but moves
    // only capsule.json. Leave the verified library in place.
    let mut shared = vec![MANIFEST.to_string()];
    let (replaced, replacements) = if current {
        std::fs::create_dir(&new)?;
        (&[][..], &[][..])
    } else {
        write(&new, language)?;
        shared.push(VERSION_FILE.to_string());
        (places.as_slice(), own.as_slice())
    };
    std::fs::write(new.join(MANIFEST), renewed)?;
    for folder in ["lib", "wit"] {
        std::fs::create_dir_all(aside.join(folder))?;
    }
    before_the_swap();
    let swap = || -> std::io::Result<()> {
        for path in replaced.iter().chain(&shared) {
            std::fs::rename(dir.join(path), aside.join(path))?;
        }
        for path in replacements.iter().chain(&shared) {
            std::fs::rename(new.join(path), dir.join(path))?;
        }
        Ok(())
    };
    if let Err(error) = swap() {
        let kept = work.keep();
        anyhow::bail!(
            "could not finish: {error}. The old and the new library are both in {}",
            kept.display()
        );
    }
    let same = read_file(&aside, MANIFEST).is_ok_and(|now| now == manifest)
        && (current
            || (library_files(&aside, &places).is_ok_and(|now| now == old)
                && read_file(&aside, VERSION_FILE).is_ok_and(|now| now == copy.text)));
    if !same {
        let kept = work.keep();
        anyhow::bail!(
            "the app library is renewed, but a file changed while this ran. \
             Nothing is lost: the files from before are in {}",
            kept.join("old").display()
        );
    }
    Ok(Some(copy.version))
}

/// Every file under `folder`. A link, an empty folder and whatever else elastos
/// does not write are errors, because renewing would take them away unseen.
fn read_tree(dir: &Path, folder: &str, files: &mut Vec<(String, Vec<u8>)>) -> Result<()> {
    let place = dir.join(folder);
    let meta = std::fs::symlink_metadata(&place).with_context(|| folder.to_string())?;
    ensure!(meta.is_dir(), "{folder} is not a folder of its own");
    ensure!(folder.matches('/').count() < 8, "{folder} is too deep");
    let before = files.len();
    for entry in std::fs::read_dir(&place)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name
            .to_str()
            .with_context(|| format!("{folder} holds a file that elastos did not write"))?;
        let path = format!("{folder}/{name}");
        // The Finder of a Mac leaves this one in each folder that a person opens.
        if name == ".DS_Store" && entry.file_type()?.is_file() {
            continue;
        }
        if entry.file_type()?.is_dir() {
            read_tree(dir, &path, files)?;
        } else {
            ensure!(
                files.len() < 64,
                "{folder} holds files that elastos did not write"
            );
            files.push((path.clone(), read_file(dir, &path)?));
        }
    }
    ensure!(
        files.len() > before,
        "{folder} is empty; elastos did not make it"
    );
    Ok(())
}

/// One file of the size elastos writes, never through a link.
fn read_file(dir: &Path, path: &str) -> Result<Vec<u8>> {
    let place = dir.join(path);
    let meta = std::fs::symlink_metadata(&place).with_context(|| path.to_string())?;
    ensure!(meta.is_file(), "{path} is not a regular file");
    ensure!(
        meta.len() <= 1024 * 1024,
        "{path} is larger than any file that elastos writes"
    );
    std::fs::read(place).with_context(|| path.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const CORE_WIT: &str = "wit/core-0.1/package.wit";

    fn json(dir: &Path) -> serde_json::Value {
        serde_json::from_slice(&fs::read(dir.join(MANIFEST)).unwrap()).unwrap()
    }

    /// A new app learns its names here, so no name in the library is one that Home only still
    /// accepts. The library's own tests may use one, and the starters have no other source. The
    /// comments of the interface packages, which come with the library, teach names too.
    #[test]
    fn the_app_library_uses_the_present_name_of_everything_local() {
        let starters = [
            ("src/lib.rs", include_str!("init/starter.rs.in")),
            (
                "src/lib.rs, with a part",
                include_str!("init/starter_with_part.rs.in"),
            ),
            ("the part", include_str!("init/part.rs.in")),
        ];
        let packages = PINNED_WIT_PACKAGES.iter().map(|package| {
            let text = std::str::from_utf8(package.wit_bytes).unwrap();
            (package.pin_id, text)
        });
        for (path, text) in FILES.into_iter().chain(starters).chain(packages) {
            let product = text.split("#[cfg(test)]").next().unwrap();
            for (at, _) in product.match_indices("elastos://") {
                let name = product[at..]
                    .split(|end: char| end.is_whitespace() || "\"`".contains(end))
                    .next()
                    .unwrap();
                // The pattern of the names of Home's own services, by one of them.
                let name = &name.replace(
                    "<service>",
                    elastos_common::localhost::HOME_SERVICE_NAMES[0],
                );
                let present = elastos_common::localhost::canonicalize_resource_uri(name);
                assert_eq!(&present, name, "{path} teaches an old name");
            }
        }
    }

    /// A project whose library an earlier elastos wrote. `whole`: it is from
    /// before the packages, with one interface file that the manifest names.
    fn earlier_project(whole: bool) -> (tempfile::TempDir, std::path::PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        crate::init::init_bus2_capsule_in(temp.path(), "hello").unwrap();
        let dir = temp.path().join("hello");
        fs::write(
            dir.join("lib/elastos-frame-rules/src/lib.rs"),
            "// earlier\n",
        )
        .unwrap();
        fs::write(
            dir.join("lib/elastos-capsule-os/src/gone.rs"),
            "// earlier\n",
        )
        .unwrap();
        let mut manifest = json(&dir);
        let old: serde_json::Value = hex::encode(Sha256::digest("// earlier\n")).into();
        if whole {
            fs::remove_dir_all(dir.join("wit")).unwrap();
            fs::create_dir(dir.join("wit")).unwrap();
            fs::write(dir.join(WHOLE_WIT), "// earlier\n").unwrap();
            manifest.as_object_mut().unwrap().remove("wit_interfaces");
            manifest["bus_contract"] = "elastos:bus@2.0.0".into();
            manifest["wit_world_sha256"] = old;
        } else {
            fs::write(dir.join(CORE_WIT), "// earlier\n").unwrap();
            manifest["wit_interfaces"]["elastos:core@0.1"] = old;
        }
        fs::write(dir.join(MANIFEST), manifest.to_string()).unwrap();
        let files = library_files(&dir, &library_places(&dir)).unwrap();
        let digest = digest_of("elastos 1.0", &files);
        let text = version_text("elastos 1.0", &digest);
        fs::write(dir.join(VERSION_FILE), text).unwrap();
        (temp, dir)
    }

    #[test]
    fn embedded_files_are_in_order_and_cover_the_library() {
        assert!(FILES.windows(2).all(|pair| pair[0].0 < pair[1].0));
        for (name, place, folder) in [
            (
                "elastos-capsule-os",
                "crates",
                "lib/elastos-capsule-os/src/",
            ),
            (
                "elastos-frame-rules",
                "crates",
                "lib/elastos-frame-rules/src/",
            ),
            ("elastos-pass", "app-library", "lib/elastos-pass/src/"),
        ] {
            let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
            let source = source.join(place).join(name);
            let mut folders = vec![String::new()];
            while let Some(inside) = folders.pop() {
                for entry in fs::read_dir(source.join("src").join(&inside)).unwrap() {
                    let entry = entry.unwrap();
                    let file = format!("{inside}{}", entry.file_name().into_string().unwrap());
                    if entry.file_type().unwrap().is_dir() {
                        folders.push(format!("{file}/"));
                    } else if !file.ends_with("/tests.rs") {
                        // The library's own tests stay here; an app has its own.
                        let path = format!("{folder}{file}");
                        assert!(FILES.iter().any(|(known, _)| *known == path), "{path}");
                    }
                }
            }
            // The copy's manifest must ask for what the crate itself asks for, but
            // for what only Home turns on: the lock file of an app does not name
            // it, neither of a new app nor of one that renews its copy.
            // In a project all of them lie side by side.
            let own = fs::read_to_string(source.join("Cargo.toml")).unwrap();
            let mut own: toml::Value =
                toml::from_str(&own.replace("../../crates/", "../")).unwrap();
            if name == "elastos-frame-rules" {
                let serde = own["dependencies"].as_table_mut().unwrap().remove("serde");
                assert_eq!(serde.unwrap()["optional"].as_bool(), Some(true));
                own["features"]["serde"] = toml::Value::Array(Vec::new());
            }
            let path = format!("lib/{name}/Cargo.toml");
            let copy = FILES.iter().find(|(known, _)| *known == path).unwrap().1;
            let copy: toml::Value = toml::from_str(copy).unwrap();
            assert_eq!(copy.get("features"), own.get("features"));
            let empty = toml::Value::Table(Default::default());
            assert_eq!(
                copy.get("dependencies").unwrap_or(&empty),
                own.get("dependencies").unwrap_or(&empty)
            );
        }
    }

    #[test]
    fn renew_replaces_an_unchanged_copy_and_the_interfaces() {
        for whole in [false, true] {
            renews(whole);
        }
    }

    /// A project from before paid apps has no check of a pass, and gets it.
    #[test]
    fn renew_brings_the_check_of_a_pass_to_an_older_project() {
        for whole in [false, true] {
            let (_temp, dir) = earlier_project(whole);
            for folder in PASS_FOLDERS {
                fs::remove_dir_all(dir.join(folder)).unwrap();
            }
            if !whole {
                fs::remove_dir_all(dir.join("wit/access-0.1")).unwrap();
            }
            let files = library_files(&dir, &library_places(&dir)).unwrap();
            let text = version_text("elastos 1.0", &digest_of("elastos 1.0", &files));
            fs::write(dir.join(VERSION_FILE), text).unwrap();
            assert_eq!(renew(&dir).unwrap().as_deref(), Some("elastos 1.0"));
            for (path, bytes) in own_files(Language::Rust) {
                assert_eq!(fs::read(dir.join(&path)).unwrap(), bytes, "{path}");
            }
            // It sells nothing, so its manifest names nothing new.
            assert_eq!(json(&dir)["wit_interfaces"], interfaces(false));
            // A folder of the maker's with that name is not written over.
            let (_temp, dir) = earlier_project(whole);
            let mine = dir.join(PASS_FOLDERS[1]).join("mine.rs");
            fs::write(&mine, "// mine").unwrap();
            assert!(renew(&dir).is_err());
            assert_eq!(fs::read_to_string(mine).unwrap(), "// mine");
        }
    }

    fn renews(whole: bool) {
        let (_temp, dir) = earlier_project(whole);
        let hint = renewal_hint(&dir).unwrap().unwrap();
        assert!(
            hint.contains("elastos 1.0") && hint.contains("elastos capsule renew"),
            "{hint}"
        );
        fs::write(dir.join("src/lib.rs"), "// mine").unwrap();
        assert_eq!(renew(&dir).unwrap().as_deref(), Some("elastos 1.0"));
        for (path, bytes) in own_files(Language::Rust) {
            assert_eq!(fs::read(dir.join(&path)).unwrap(), bytes, "{path}");
        }
        assert!(!dir.join(WHOLE_WIT).exists());
        assert!(!dir.join("lib/elastos-capsule-os/src/gone.rs").exists());
        assert_eq!(
            fs::read_to_string(dir.join("src/lib.rs")).unwrap(),
            "// mine"
        );
        let manifest: elastos_common::CapsuleManifest =
            serde_json::from_slice(&fs::read(dir.join("capsule.json")).unwrap()).unwrap();
        manifest.validate().unwrap();
        assert_eq!(json(&dir)["wit_interfaces"], interfaces(false));
        assert_eq!(json(&dir)["name"], "hello");
        assert_eq!(renewal_hint(&dir).unwrap(), None);
        assert_eq!(renew(&dir).unwrap(), None);
        let left = fs::read_dir(&dir).unwrap().filter(|entry| {
            let name = entry.as_ref().unwrap().file_name();
            name.to_string_lossy().starts_with(".renew-")
        });
        assert_eq!(left.count(), 0);
    }

    /// Everything that `renew` could touch in a project.
    fn all_of(dir: &Path) -> Vec<(String, Vec<u8>)> {
        let mut files = vec![(MANIFEST.into(), fs::read(dir.join(MANIFEST)).unwrap())];
        for folder in ["lib", "wit"] {
            read_tree(dir, folder, &mut files).unwrap();
        }
        files
    }

    /// A newer elastos wrote this copy, and brought an interface that this one
    /// does not know. `build` and `renew` say what helps, and nothing changes.
    #[test]
    fn renew_never_puts_an_older_library_over_a_newer_one() {
        let (_temp, dir) = earlier_project(false);
        for interface in [None, Some("wit/later-0.1/package.wit")] {
            let mut files = library_files(&dir, &library_places(&dir)).unwrap();
            if let Some(path) = interface {
                files.push((path.into(), b"// later\n".to_vec()));
                fs::create_dir(dir.join(path).parent().unwrap()).unwrap();
                fs::write(dir.join(path), "// later\n").unwrap();
            }
            files.sort();
            let digest = digest_of("elastos 99.0.0", &files);
            let text = version_text("elastos 99.0.0", &digest);
            fs::write(dir.join(VERSION_FILE), text).unwrap();
            let before = all_of(&dir);
            let hint = renewal_hint(&dir).unwrap().unwrap();
            let said = renew(&dir).unwrap_err().to_string();
            for told in [hint, said] {
                assert!(told.contains("elastos 99.0.0"), "{told}");
                assert!(told.contains("Update elastos first."), "{told}");
                assert!(!told.contains("capsule renew"), "{told}");
            }
            assert!(all_of(&dir) == before);
        }
    }

    /// The release of this number wrote the copy, and the library in the source is
    /// another one by now: `build` offers to renew, and `renew` does it.
    #[test]
    fn a_build_from_source_renews_a_copy_of_the_release_of_its_number() {
        let (_temp, dir) = earlier_project(false);
        let number = ELASTOS_VERSION.trim_end_matches("-dev");
        let release = format!("elastos {number}");
        let files = library_files(&dir, &library_places(&dir)).unwrap();
        let text = version_text(&release, &digest_of(&release, &files));
        fs::write(dir.join(VERSION_FILE), text).unwrap();
        let hint = renewal_hint(&dir).unwrap().unwrap();
        assert!(hint.contains("elastos capsule renew"), "{hint}");
        assert_eq!(renew(&dir).unwrap(), Some(release));
        assert_eq!(renewal_hint(&dir).unwrap(), None);
    }

    #[test]
    fn a_build_from_source_counts_as_the_release_of_its_number() {
        for (ours, written_by, newer) in [
            ("2.0.2-dev", "2.0.2", false),
            ("2.0.2-dev", "2.0.2-rc.1", false),
            ("2.0.2-dev", "2.0.2-dev", false),
            ("2.0.2-dev", "2.0.3", true),
            ("2.0.2-dev", "2.0.3-rc.1", true),
            ("2.0.2-dev", "2.0.3-dev", true),
            ("2.0.2-rc.1", "2.0.2", true),
            ("2.0.2", "2.0.3-dev", true),
            ("2.0.2", "2.0.2-dev", false),
        ] {
            let found = is_newer_release(ours, written_by);
            assert_eq!(found, newer, "{ours} and {written_by}");
        }
    }

    /// Finder leaves its own file in a folder that a person opened on a Mac.
    #[test]
    fn a_file_that_finder_left_does_not_stop_renewing() {
        let (_temp, dir) = earlier_project(false);
        for folder in [
            "lib",
            FOLDERS[0],
            "lib/elastos-capsule-os/src",
            "wit/core-0.1",
        ] {
            fs::write(dir.join(folder).join(".DS_Store"), "Bud1").unwrap();
        }
        assert_eq!(renew(&dir).unwrap().as_deref(), Some("elastos 1.0"));
        for (path, bytes) in own_files(Language::Rust) {
            assert_eq!(fs::read(dir.join(&path)).unwrap(), bytes, "{path}");
        }
        fs::write(dir.join(FOLDERS[1]).join(".DS_Store"), "Bud1").unwrap();
        assert_eq!(renew(&dir).unwrap(), None);
    }

    #[test]
    fn renew_names_the_file_that_somebody_changed() {
        let named = |dir: &Path| {
            let said = renew(dir).unwrap_err().to_string();
            assert!(said.contains("changed by hand"), "{said}");
            let named = said.split_once("The first changed file is ");
            named.map(|(_, rest)| rest.split_once(". ").unwrap().0.to_string())
        };
        let ui = "lib/elastos-capsule-os/src/ui.rs";
        let new = "lib/elastos-frame-rules/src/new.rs";
        let temp = tempfile::tempdir().unwrap();
        crate::init::init_bus2_capsule_in(temp.path(), "hello").unwrap();
        let dir = temp.path().join("hello");
        let own = fs::read(dir.join(ui)).unwrap();
        fs::write(dir.join(ui), "// mine").unwrap();
        assert_eq!(named(&dir).as_deref(), Some(ui));
        fs::remove_file(dir.join(ui)).unwrap();
        assert_eq!(named(&dir).as_deref(), Some(ui));
        fs::write(dir.join(ui), own).unwrap();
        fs::write(dir.join(new), "// mine").unwrap();
        assert_eq!(named(&dir).as_deref(), Some(new));
        fs::remove_file(dir.join(new)).unwrap();
        let text = fs::read_to_string(dir.join(VERSION_FILE)).unwrap();
        fs::write(dir.join(VERSION_FILE), text + "my note\n").unwrap();
        assert_eq!(named(&dir).as_deref(), Some(VERSION_FILE));

        // Another elastos wrote this copy. A new file is known there too; which
        // of the others changed is not, and then no file is named.
        let (_temp, dir) = earlier_project(false);
        fs::write(dir.join(new), "// mine").unwrap();
        assert_eq!(named(&dir).as_deref(), Some(new));
        fs::remove_file(dir.join(new)).unwrap();
        fs::write(dir.join(ui), "// mine").unwrap();
        assert_eq!(named(&dir), None);
    }

    /// The library of a project in C is another one, under the same rules.
    #[test]
    fn renew_replaces_the_library_of_a_project_in_c() {
        let temp = tempfile::tempdir().unwrap();
        crate::init::init_c_capsule_in(temp.path(), "hello", true).unwrap();
        let dir = temp.path().join("hello");
        assert_eq!(renewal_hint(&dir).unwrap(), None);
        assert_eq!(renew(&dir).unwrap(), None);
        let home = dir.join("lib/elastos-c/src/home.c");
        fs::write(&home, "/* earlier */").unwrap();
        fs::write(dir.join("lib/elastos-c/src/gone.c"), "/* earlier */").unwrap();
        let said = renew(&dir).unwrap_err().to_string();
        assert!(said.contains("changed by hand"), "{said}");
        let files = library_files(&dir, &library_places(&dir)).unwrap();
        let digest = digest_of("elastos 1.0", &files);
        fs::write(dir.join(VERSION_FILE), version_text("elastos 1.0", &digest)).unwrap();
        fs::write(dir.join("src/app.c"), "/* mine */").unwrap();
        assert!(renewal_hint(&dir).unwrap().unwrap().contains("elastos 1.0"));
        assert_eq!(renew(&dir).unwrap().as_deref(), Some("elastos 1.0"));
        for (path, bytes) in own_files(Language::C) {
            assert_eq!(fs::read(dir.join(&path)).unwrap(), bytes, "{path}");
        }
        assert!(!dir.join("lib/elastos-c/src/gone.c").exists());
        assert!(!dir.join(FOLDERS[0]).exists());
        assert_eq!(fs::read(dir.join("src/app.c")).unwrap(), b"/* mine */");
        assert_eq!(json(&dir)["wit_interfaces"], interfaces(true));
    }

    /// An app in Rust with a part in C keeps the library that `lib/VERSION` is
    /// about, and its maker's copy of the other one stays as it is.
    #[test]
    fn a_c_library_beside_the_one_in_rust_stays_when_the_app_is_renewed() {
        let temp = tempfile::tempdir().unwrap();
        crate::init::init_bus2_capsule_with_part_in(temp.path(), "hello").unwrap();
        let dir = temp.path().join("hello");
        let mine = dir.join("lib/elastos-c/src/libc.c");
        fs::create_dir_all(mine.parent().unwrap()).unwrap();
        fs::write(&mine, "/* mine */").unwrap();
        assert_eq!(renewal_hint(&dir).unwrap(), None);
        assert_eq!(renew(&dir).unwrap(), None);
        fs::write(dir.join("lib/elastos-capsule-os/src/lib.rs"), "// earlier").unwrap();
        let files = library_files(&dir, &library_places(&dir)).unwrap();
        let digest = digest_of("elastos 1.0", &files);
        fs::write(dir.join(VERSION_FILE), version_text("elastos 1.0", &digest)).unwrap();
        assert_eq!(renew(&dir).unwrap().as_deref(), Some("elastos 1.0"));
        for (path, bytes) in own_files(Language::Rust) {
            assert_eq!(fs::read(dir.join(&path)).unwrap(), bytes, "{path}");
        }
        assert_eq!(fs::read(&mine).unwrap(), b"/* mine */");
    }

    #[test]
    fn renew_names_the_parts_interface_for_an_app_with_parts() {
        for folder in ["parts", "modules"] {
            let (_temp, dir) = earlier_project(true);
            fs::create_dir(dir.join(folder)).unwrap();
            renew(&dir).unwrap();
            assert_eq!(json(&dir)["wit_interfaces"], interfaces(true));
        }
    }

    #[test]
    fn renew_leaves_a_project_whose_source_needs_the_whole_file() {
        for (path, text) in [
            (
                "src/lib.rs",
                "wit_bindgen::generate!({ path: \"wit\", world: \"product-capsule-v2\" });",
            ),
            ("src/host/mod.rs", "wit_bindgen::generate!();"),
            (
                "src/lib.rs",
                "bindings::generate!({ world: \"product-capsule-v2\" });",
            ),
        ] {
            let (_temp, dir) = earlier_project(true);
            let source = dir.join(path);
            fs::create_dir_all(source.parent().unwrap()).unwrap();
            fs::write(&source, text).unwrap();
            let project = || {
                let mut files = Vec::new();
                for folder in ["lib", "src", "wit"] {
                    read_tree(&dir, folder, &mut files).unwrap();
                }
                files.push((MANIFEST.into(), fs::read(dir.join(MANIFEST)).unwrap()));
                files.sort();
                files
            };
            let before = project();
            let said = renew(&dir).unwrap_err().to_string();
            assert!(said.contains(path) && said.contains(WHOLE_WIT), "{said}");
            assert!(project() == before, "{path}");
        }
        // The packages stay in a project, so its own bindings do not matter there.
        let (_temp, dir) = earlier_project(false);
        fs::write(dir.join("src/lib.rs"), "wit_bindgen::generate!();").unwrap();
        assert!(renew(&dir).unwrap().is_some());
    }

    #[test]
    fn renew_repairs_only_the_wrong_pins_of_a_current_project() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        crate::init::init_bus2_capsule_with_part_in(dir, "mine").unwrap();
        let dir = &dir.join("mine");
        let original = json(dir);
        let mut wrong = original.clone();
        for id in ["elastos:core@0.1", PARTS] {
            wrong["wit_interfaces"][id] = "0".repeat(64).into();
        }
        fs::write(dir.join(MANIFEST), wrong.to_string()).unwrap();
        assert!(renew(dir).unwrap().is_some());
        assert_eq!(json(dir), original);
        let repaired: elastos_common::CapsuleManifest = serde_json::from_value(json(dir)).unwrap();
        repaired.validate().unwrap();
        let compact = original.to_string();
        fs::write(dir.join(MANIFEST), &compact).unwrap();
        assert_eq!(renew(dir).unwrap(), None);
        assert_eq!(fs::read_to_string(dir.join(MANIFEST)).unwrap(), compact);
        fs::write(dir.join(MANIFEST), "{").unwrap();
        assert!(renew(dir).is_err());
    }

    #[test]
    fn renew_keeps_the_names_an_app_chose() {
        let (_temp, dir) = earlier_project(false);
        let mut manifest = json(&dir);
        let pins = manifest["wit_interfaces"].as_object_mut().unwrap();
        pins.remove("elastos:ui@0.2");
        pins.insert("elastos:later@0.1".into(), "of a later elastos".into());
        fs::write(dir.join(MANIFEST), manifest.to_string()).unwrap();
        renew(&dir).unwrap();
        manifest["wit_interfaces"]["elastos:core@0.1"] =
            interfaces(false)["elastos:core@0.1"].clone();
        assert_eq!(json(&dir), manifest);
    }

    /// The command set is in no new project. An app that brings it along keeps
    /// it, whether this program knows the package or not.
    #[cfg(unix)]
    #[test]
    fn renew_leaves_the_command_set_as_the_app_has_it() {
        use crate::collaboration_direct_messages::commands::tests::alone;
        use elastos_common::command_set;
        if !alone(
            module_path!(),
            "renew_leaves_the_command_set_as_the_app_has_it",
        ) {
            return;
        }
        for on in [false, true] {
            if on {
                command_set::turn_on();
            }
            let (_temp, dir) = earlier_project(false);
            let mut manifest = json(&dir);
            manifest["wit_interfaces"][command_set::PIN] = "its digest".into();
            fs::write(dir.join(MANIFEST), manifest.to_string()).unwrap();
            let own = dir.join("wit/commands-0.1/package.wit");
            fs::create_dir(own.parent().unwrap()).unwrap();
            fs::write(&own, "// the app's").unwrap();
            assert!(renew(&dir).unwrap().is_some());
            let pins = &json(&dir)["wit_interfaces"];
            assert_eq!(pins[command_set::PIN], "its digest", "on: {on}");
            let core = &interfaces(false)["elastos:core@0.1"];
            assert_eq!(&pins["elastos:core@0.1"], core, "the others are renewed");
            assert_eq!(fs::read_to_string(own).unwrap(), "// the app's");
        }
    }

    #[test]
    fn renew_refuses_a_manifest_that_names_another_interface() {
        for whole in [false, true] {
            let (_temp, dir) = earlier_project(whole);
            let text = fs::read_to_string(dir.join(MANIFEST)).unwrap();
            let named = hex::encode(Sha256::digest("// earlier\n"));
            let other = text.replace(&named, &"0".repeat(64));
            assert_ne!(text, other);
            fs::write(dir.join(MANIFEST), &other).unwrap();
            let said = renew(&dir).unwrap_err().to_string();
            assert!(
                said.contains("does not name the interface in wit/"),
                "{said}"
            );
            assert_eq!(fs::read_to_string(dir.join(MANIFEST)).unwrap(), other);
        }
    }

    #[test]
    fn renew_never_writes_over_a_folder_of_yours() {
        let (_temp, dir) = earlier_project(true);
        let mine = dir.join("wit/ui-0.2/mine.wit");
        fs::create_dir(mine.parent().unwrap()).unwrap();
        fs::write(&mine, "// mine").unwrap();
        let said = renew(&dir).unwrap_err().to_string();
        assert!(said.contains("move yours away first"), "{said}");
        assert_eq!(fs::read_to_string(mine).unwrap(), "// mine");
        assert!(dir.join(WHOLE_WIT).is_file());
    }

    #[test]
    fn a_file_saved_while_renew_works_is_kept() {
        for (whole, path) in [
            (false, "lib/elastos-capsule-os/src/ui.rs"),
            (false, "lib/elastos-frame-rules/mine.rs"),
            (false, CORE_WIT),
            (true, WHOLE_WIT),
            (true, MANIFEST),
            (false, MANIFEST),
            (false, VERSION_FILE),
        ] {
            let (_temp, dir) = earlier_project(whole);
            let save = || fs::write(dir.join(path), "// mine").unwrap();
            let said = renew_with(&dir, save).unwrap_err().to_string();
            let kept = said.rsplit(" are in ").next().unwrap();
            let kept = fs::read_to_string(Path::new(kept).join(path)).unwrap();
            assert_eq!(kept, "// mine", "{path}: {said}");
            assert_eq!(renewal_hint(&dir).unwrap(), None);
        }
    }

    #[test]
    fn any_change_to_the_version_file_stops_renewing() {
        let (_temp, dir) = earlier_project(false);
        let text = fs::read_to_string(dir.join(VERSION_FILE)).unwrap();
        for changed in [
            text.clone() + "my note\n",
            text.replacen("elastos 1.0", "elastos 1.0 my note", 1),
            text.replacen("elastos 1.0", "elastos 1.1", 1),
            text.replace("the version above", "my version"),
            text.replace('\n', "\r\n"),
        ] {
            fs::write(dir.join(VERSION_FILE), &changed).unwrap();
            let said = renew(&dir).unwrap_err().to_string();
            assert!(said.contains("changed by hand"), "{said}");
            let now = fs::read_to_string(dir.join(VERSION_FILE)).unwrap();
            assert_eq!(now, changed);
        }
    }

    #[test]
    fn a_changed_copy_of_this_elastos_is_not_called_its_own() {
        let temp = tempfile::tempdir().unwrap();
        crate::init::init_bus2_capsule_in(temp.path(), "hello").unwrap();
        let dir = temp.path().join("hello");
        assert_eq!(renew(&dir).unwrap(), None);
        fs::write(dir.join(FILES[1].0), "// mine").unwrap();
        assert!(renew(&dir).unwrap_err().to_string().contains("changed"));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_or_an_empty_folder_stops_renewing() {
        use std::os::unix::fs::symlink;
        for (whole, path) in [
            (false, "lib"),
            (false, "wit"),
            (false, FOLDERS[0]),
            (false, "lib/elastos-capsule-os/src/ui.rs"),
            (false, "wit/core-0.1"),
            (false, CORE_WIT),
            (true, WHOLE_WIT),
            (false, MANIFEST),
            (false, VERSION_FILE),
        ] {
            let (temp, dir) = earlier_project(whole);
            let real = temp.path().join("real");
            fs::rename(dir.join(path), &real).unwrap();
            symlink(&real, dir.join(path)).unwrap();
            renew(&dir).unwrap_err();
            assert!(dir.join(path).is_symlink(), "{path}");
            let changes = fs::read_dir(&dir).unwrap().flatten();
            let work = changes.filter(|e| e.file_name().to_string_lossy().starts_with(".renew-"));
            assert_eq!(work.count(), 0, "{path}");
        }
        let (_temp, dir) = earlier_project(false);
        let empty = dir.join("lib/elastos-frame-rules/mine");
        fs::create_dir(&empty).unwrap();
        assert!(renew(&dir).unwrap_err().to_string().contains("is empty"));
        assert!(empty.is_dir());
    }

    #[test]
    fn renew_leaves_a_copy_that_somebody_changed() {
        for (whole, path) in [
            (false, "lib/elastos-capsule-os/src/ui.rs"),
            (false, "lib/elastos-capsule-os/new.rs"),
            (false, CORE_WIT),
            (false, "wit/ui-0.2/new.wit"),
            (true, WHOLE_WIT),
        ] {
            let (_temp, dir) = earlier_project(whole);
            fs::write(dir.join(path), "// mine").unwrap();
            let error = renew(&dir).unwrap_err().to_string();
            assert!(error.contains("changed by hand"), "{path}: {error}");
            assert_eq!(fs::read_to_string(dir.join(path)).unwrap(), "// mine");
            assert_eq!(recorded(&dir).unwrap().unwrap().version, "elastos 1.0");
        }
        let temp = tempfile::tempdir().unwrap();
        assert!(renew(temp.path())
            .unwrap_err()
            .to_string()
            .contains("no app library"));
    }

    #[test]
    fn packaged_library_instructions_refresh_cargo_lock_and_test_them() {
        use elastos_common::test_process::TestCommand as _;
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let packager = fs::read_to_string(root.join("scripts/app-library-package.py")).unwrap();
        let test_script =
            fs::read_to_string(root.join("scripts/app-library-package-test.py")).unwrap();
        let sh_block = packager
            .split("```sh\n")
            .nth(1)
            .and_then(|rest| rest.split("```").next())
            .unwrap_or("");
        assert!(
            sh_block
                .lines()
                .any(|line| line.trim() == "cargo generate-lockfile"),
            "scripts/app-library-package.py README must include `cargo generate-lockfile`"
        );
        assert!(
            !test_script.contains("Cargo.lock\").unlink()"),
            "scripts/app-library-package-test.py must follow the README without silently unlinking Cargo.lock"
        );
        assert!(
            test_script.contains("```sh\\n"),
            "scripts/app-library-package-test.py must run the shell block from the packaged README"
        );

        // Prove on a real project that replacing lib/ without refreshing Cargo.lock
        // breaks a --locked invocation, and `cargo generate-lockfile` repairs it in place.
        let temp = tempfile::tempdir().unwrap();
        let app = temp.path().join("notes");
        fs::create_dir_all(app.join("src")).unwrap();
        write(&app, Language::Rust).unwrap();
        fs::write(app.join("src/lib.rs"), "").unwrap();
        fs::write(
            app.join("Cargo.toml"),
            "[package]\nname = \"notes\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
             [workspace]\n\n[dependencies]\n\
             elastos-capsule-os = { path = \"lib/elastos-capsule-os\" }\n",
        )
        .unwrap();
        let run_cargo = |args: &[&str]| {
            std::process::Command::new("cargo")
                .args(args)
                .current_dir(&app)
                .env("RUSTUP_AUTO_INSTALL", "0")
                .test_output()
                .unwrap()
        };
        let initial = run_cargo(&["generate-lockfile", "--offline"]);
        assert!(
            initial.status.success(),
            "{}",
            String::from_utf8_lossy(&initial.stderr)
        );
        let ok_before = run_cargo(&["metadata", "--locked", "--offline", "--format-version", "1"]);
        assert!(
            ok_before.status.success(),
            "{}",
            String::from_utf8_lossy(&ok_before.stderr)
        );

        let pkg = temp.path().join("pkg");
        for name in ["elastos-capsule-os", "elastos-frame-rules"] {
            let dst = pkg.join(name);
            fs::create_dir_all(dst.join("src")).unwrap();
            let src = app.join("lib").join(name);
            let manifest = fs::read_to_string(src.join("Cargo.toml"))
                .unwrap()
                .replace("version = \"0.1.0\"", "version = \"3.0.0\"");
            fs::write(dst.join("Cargo.toml"), manifest).unwrap();
            for entry in fs::read_dir(src.join("src")).unwrap() {
                let entry = entry.unwrap();
                let from = entry.path();
                let to = dst.join("src").join(entry.file_name());
                if from.is_dir() {
                    fs::create_dir_all(&to).unwrap();
                    for nested in fs::read_dir(&from).unwrap() {
                        let nested = nested.unwrap();
                        fs::copy(nested.path(), to.join(nested.file_name())).unwrap();
                    }
                } else {
                    fs::copy(&from, &to).unwrap();
                }
            }
        }
        fs::remove_dir_all(app.join("lib")).unwrap();
        fs::write(
            app.join("Cargo.toml"),
            format!(
                "[package]\nname = \"notes\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
                 [workspace]\n\n[dependencies]\n\
                 elastos-capsule-os = {{ version = \"=3.0.0\", path = {:?} }}\n",
                pkg.join("elastos-capsule-os")
            ),
        )
        .unwrap();

        let stale = run_cargo(&["metadata", "--locked", "--offline", "--format-version", "1"]);
        assert!(
            !stale.status.success(),
            "stale Cargo.lock must fail --locked"
        );
        let stale_err = String::from_utf8_lossy(&stale.stderr);
        assert!(stale_err.contains("--locked"), "{stale_err}");

        let refreshed = run_cargo(&["generate-lockfile", "--offline"]);
        assert!(
            refreshed.status.success(),
            "{}",
            String::from_utf8_lossy(&refreshed.stderr)
        );
        let ok_after = run_cargo(&["metadata", "--locked", "--offline", "--format-version", "1"]);
        assert!(
            ok_after.status.success(),
            "{}",
            String::from_utf8_lossy(&ok_after.stderr)
        );
        let lock = fs::read_to_string(app.join("Cargo.lock")).unwrap();
        assert!(lock.contains("version = \"3.0.0\""), "{lock}");
    }

    #[test]
    fn cc1_installed_home_check_uses_launcher_and_both_controls() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let path11 =
            fs::read_to_string(root.join("scripts/v3-acceptance/path-11-developer-tools.py"))
                .unwrap();
        assert!(
            !path11.contains("home.launch(cid)"),
            "CC-1 must open the installed app from Home's launcher, not by direct CID launch"
        );
        assert!(
            path11.contains("home.add_app(bundle, cid)"),
            "CC-1 must install the staged app into Home"
        );
        assert!(
            path11.contains("home.open_from_launcher("),
            "CC-1 must open the app through Home's launcher"
        );
        assert!(
            path11.contains("/api/apps/home/press"),
            "CC-1 must exercise the button control in Home"
        );
        assert!(
            path11.contains("/api/apps/home/frame/submit"),
            "CC-1 must exercise the note composer control in Home"
        );
    }
}
