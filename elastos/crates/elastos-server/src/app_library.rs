//! The app library inside this program, and the copy of it in a project.
//!
//! `capsule init` writes the copy to `lib/`, so a project needs no checkout and
//! no download for it. `lib/VERSION` names the elastos version it came from and
//! the digest of what was written. `capsule build` says when this program has a
//! newer one, and `capsule renew` replaces a copy that nobody changed.

use std::io::Write as _;
use std::path::Path;

use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};

const ELASTOS_VERSION: &str = env!("ELASTOS_VERSION");
const VERSION_FILE: &str = "lib/VERSION";
const WIT_FILE: &str = "wit/elastos-bus-v2.wit";
const MANIFEST: &str = "capsule.json";
const FOLDERS: [&str; 2] = ["lib/elastos-capsule-os", "lib/elastos-frame-rules"];

/// Path in the project, and text.
const FILES: [(&str, &str); 10] = [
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
        "lib/elastos-capsule-os/src/ui.rs",
        include_str!("../../elastos-capsule-os/src/ui.rs"),
    ),
    (
        "lib/elastos-frame-rules/Cargo.toml",
        "[package]\nname = \"elastos-frame-rules\"\nversion = \"0.1.0\"\nedition = \"2021\"\nlicense = \"MIT\"\n",
    ),
    (
        "lib/elastos-frame-rules/src/lib.rs",
        include_str!("../../elastos-frame-rules/src/lib.rs"),
    ),
    (
        "lib/elastos-frame-rules/src/picture.rs",
        include_str!("../../elastos-frame-rules/src/picture.rs"),
    ),
];

const WIT: &str = include_str!("../../../wit-bus-v2/elastos-bus-v2.wit");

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

fn own_files() -> impl Iterator<Item = (&'static str, &'static str)> {
    FILES.into_iter().chain([(WIT_FILE, WIT)])
}

/// This program's library, as an elastos of `version` would have recorded it.
fn own_digest(version: &str) -> String {
    let files = own_files().map(|(path, text)| (path, text.as_bytes()));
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

/// Write the library and the interface into a new project.
pub(crate) fn write(dir: &Path) -> Result<()> {
    for (path, text) in own_files() {
        write_new(&dir.join(path), text)?;
    }
    let version = format!("elastos {ELASTOS_VERSION}");
    let text = version_text(&version, &own_digest(&version));
    write_new(&dir.join(VERSION_FILE), &text)
}

fn write_new(path: &Path, text: &str) -> Result<()> {
    std::fs::create_dir_all(path.parent().context("missing parent")?)?;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .with_context(|| format!("cannot write {}", path.display()))?;
    Ok(file.write_all(text.as_bytes())?)
}

/// What `lib/VERSION` says about a project's copy. The digest covers the version
/// too, so with it the whole text is known.
struct Recorded {
    text: Vec<u8>,
    version: String,
    digest: String,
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
    }))
}

/// One line for `capsule build` when this program has another library.
pub fn renewal_hint(dir: &Path) -> Result<Option<String>> {
    Ok(recorded(dir)?
        .filter(|copy| copy.digest != own_digest(&copy.version))
        .map(|copy| {
            format!(
                "This app uses the app library of {}; yours is elastos {ELASTOS_VERSION}. \
                 To renew the app's copy: elastos capsule renew",
                copy.version
            )
        }))
}

/// Every file that `renew` replaces, except `capsule.json` and `lib/VERSION`,
/// in the order of the digest.
fn library_files(dir: &Path) -> Result<Vec<(String, Vec<u8>)>> {
    let mut files = Vec::new();
    for folder in FOLDERS {
        read_tree(dir, folder, &mut files)?;
    }
    files.sort();
    files.push((WIT_FILE.to_string(), read_file(dir, WIT_FILE)?));
    Ok(files)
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

/// Replace an unchanged copy with this program's library and interface. Returns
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
    let old = library_files(&dir)?;
    ensure!(
        copy.text == version_text(&copy.version, &copy.digest).as_bytes()
            && digest_of(&copy.version, &old) == copy.digest,
        "lib/ or {WIT_FILE} was changed by hand, and renewing would lose that. \
         Move your change to src/, or keep this copy"
    );
    if copy.digest == own_digest(&copy.version) {
        return Ok(None);
    }

    // The manifest names the interface by its digest.
    let manifest = String::from_utf8(read_file(&dir, MANIFEST)?).context(MANIFEST)?;
    let old_wit = &old.last().context("missing interface")?.1;
    let [old_pin, new_pin] =
        [&old_wit[..], WIT.as_bytes()].map(|wit| hex::encode(Sha256::digest(wit)));
    ensure!(
        manifest.matches(&old_pin).count() == 1,
        "{MANIFEST} does not name the interface in {WIT_FILE}"
    );

    // Everything new is on disk before the first old file moves.
    let work = tempfile::Builder::new()
        .prefix(".renew-")
        .tempdir_in(&dir)?;
    let [new, aside] = ["new", "old"].map(|name| work.path().join(name));
    write(&new)?;
    std::fs::write(new.join(MANIFEST), manifest.replace(&old_pin, &new_pin))?;
    for folder in ["lib", "wit"] {
        std::fs::create_dir_all(aside.join(folder))?;
    }
    before_the_swap();
    let swap = || -> std::io::Result<()> {
        for path in FOLDERS.iter().chain(&[WIT_FILE, MANIFEST, VERSION_FILE]) {
            std::fs::rename(dir.join(path), aside.join(path))?;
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
    let same = library_files(&aside).is_ok_and(|now| now == old)
        && read_file(&aside, MANIFEST).is_ok_and(|now| now == manifest.as_bytes())
        && read_file(&aside, VERSION_FILE).is_ok_and(|now| now == copy.text);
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

    /// A project whose library an earlier elastos wrote.
    fn earlier_project() -> (tempfile::TempDir, std::path::PathBuf) {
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
        fs::write(dir.join(WIT_FILE), "// earlier\n").unwrap();
        let manifest = fs::read_to_string(dir.join("capsule.json")).unwrap();
        let [new, old] = [WIT, "// earlier\n"].map(|wit| hex::encode(Sha256::digest(wit)));
        fs::write(dir.join("capsule.json"), manifest.replace(&new, &old)).unwrap();
        let digest = digest_of("elastos 1.0", &library_files(&dir).unwrap());
        let text = version_text("elastos 1.0", &digest);
        fs::write(dir.join(VERSION_FILE), text).unwrap();
        (temp, dir)
    }

    #[test]
    fn embedded_files_are_in_order_and_cover_the_library() {
        assert!(FILES.windows(2).all(|pair| pair[0].0 < pair[1].0));
        for (name, folder) in [
            ("elastos-capsule-os", "lib/elastos-capsule-os/src/"),
            ("elastos-frame-rules", "lib/elastos-frame-rules/src/"),
        ] {
            let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(name);
            for entry in fs::read_dir(source.join("src")).unwrap() {
                let file = entry.unwrap().file_name().into_string().unwrap();
                let path = format!("{folder}{file}");
                assert!(FILES.iter().any(|(known, _)| *known == path), "{path}");
            }
            // The copy's manifest must ask for what the crate itself asks for.
            let own: toml::Value =
                toml::from_str(&fs::read_to_string(source.join("Cargo.toml")).unwrap()).unwrap();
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
    fn renew_replaces_an_unchanged_copy_and_the_interface() {
        let (_temp, dir) = earlier_project();
        let hint = renewal_hint(&dir).unwrap().unwrap();
        assert!(
            hint.contains("elastos 1.0") && hint.contains("elastos capsule renew"),
            "{hint}"
        );
        fs::write(dir.join("src/lib.rs"), "// mine").unwrap();
        assert_eq!(renew(&dir).unwrap().as_deref(), Some("elastos 1.0"));
        for (path, text) in own_files() {
            assert_eq!(fs::read_to_string(dir.join(path)).unwrap(), text, "{path}");
        }
        assert!(!dir.join("lib/elastos-capsule-os/src/gone.rs").exists());
        assert_eq!(
            fs::read_to_string(dir.join("src/lib.rs")).unwrap(),
            "// mine"
        );
        let manifest: elastos_common::CapsuleManifest =
            serde_json::from_slice(&fs::read(dir.join("capsule.json")).unwrap()).unwrap();
        manifest.validate().unwrap();
        assert_eq!(renewal_hint(&dir).unwrap(), None);
        assert_eq!(renew(&dir).unwrap(), None);
        let left = fs::read_dir(&dir).unwrap().filter(|entry| {
            let name = entry.as_ref().unwrap().file_name();
            name.to_string_lossy().starts_with(".renew-")
        });
        assert_eq!(left.count(), 0);
    }

    #[test]
    fn a_file_saved_while_renew_works_is_kept() {
        for path in [
            "lib/elastos-capsule-os/src/ui.rs",
            "lib/elastos-frame-rules/mine.rs",
            WIT_FILE,
            MANIFEST,
            VERSION_FILE,
        ] {
            let (_temp, dir) = earlier_project();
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
        let (_temp, dir) = earlier_project();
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
        for path in [
            "lib",
            "wit",
            FOLDERS[0],
            "lib/elastos-capsule-os/src/ui.rs",
            WIT_FILE,
            MANIFEST,
            VERSION_FILE,
        ] {
            let (temp, dir) = earlier_project();
            let real = temp.path().join("real");
            fs::rename(dir.join(path), &real).unwrap();
            symlink(&real, dir.join(path)).unwrap();
            renew(&dir).unwrap_err();
            assert!(dir.join(path).is_symlink(), "{path}");
            let changes = fs::read_dir(&dir).unwrap().flatten();
            let work = changes.filter(|e| e.file_name().to_string_lossy().starts_with(".renew-"));
            assert_eq!(work.count(), 0, "{path}");
        }
        let (_temp, dir) = earlier_project();
        let empty = dir.join("lib/elastos-frame-rules/mine");
        fs::create_dir(&empty).unwrap();
        assert!(renew(&dir).unwrap_err().to_string().contains("is empty"));
        assert!(empty.is_dir());
    }

    #[test]
    fn renew_leaves_a_copy_that_somebody_changed() {
        for path in [
            "lib/elastos-capsule-os/src/ui.rs",
            "lib/elastos-capsule-os/new.rs",
            WIT_FILE,
        ] {
            let (_temp, dir) = earlier_project();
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
}
