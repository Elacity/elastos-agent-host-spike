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

fn own_digest() -> String {
    digest(own_files().map(|(path, text)| (path, text.as_bytes())))
}

fn version_text() -> String {
    format!(
        "elastos {ELASTOS_VERSION}\n{}\n\
         This is the app library of the version above. To replace it with the one of\n\
         your elastos: elastos capsule renew\n",
        own_digest()
    )
}

/// Write the library and the interface into a new project.
pub(crate) fn write(dir: &Path) -> Result<()> {
    for (path, text) in own_files() {
        write_new(&dir.join(path), text)?;
    }
    write_new(&dir.join(VERSION_FILE), &version_text())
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

/// The version and digest a project's copy was written with. None: the project
/// has no copy.
fn recorded(dir: &Path) -> Result<Option<(String, String)>> {
    let text = match std::fs::read_to_string(dir.join(VERSION_FILE)) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).context(VERSION_FILE),
    };
    let mut lines = text.lines();
    let (Some(version), Some(digest)) = (lines.next(), lines.next()) else {
        anyhow::bail!("{VERSION_FILE} is damaged");
    };
    Ok(Some((version.to_string(), digest.to_string())))
}

/// One line for `capsule build` when this program has another library.
pub fn renewal_hint(dir: &Path) -> Result<Option<String>> {
    Ok(recorded(dir)?
        .filter(|(_, digest)| *digest != own_digest())
        .map(|(version, _)| {
            format!(
                "This app uses the app library of {version}; yours is elastos {ELASTOS_VERSION}. \
                 To renew the app's copy: elastos capsule renew"
            )
        }))
}

/// Replace an unchanged copy with this program's library and interface. Returns
/// the version it replaced, or None when the copy is this program's already.
pub fn renew(dir: &Path) -> Result<Option<String>> {
    let dir = dir.canonicalize()?;
    let (version, digest_then) = recorded(&dir)?
        .context("this folder has no app library to renew; `elastos capsule init` writes one")?;
    if digest_then == own_digest() {
        return Ok(None);
    }
    let mut now = Vec::new();
    for folder in FOLDERS {
        read_tree(&dir, folder, &mut now)?;
    }
    let old_wit = std::fs::read(dir.join(WIT_FILE)).context(WIT_FILE)?;
    now.sort();
    now.push((WIT_FILE.to_string(), old_wit.clone()));
    let digest_now = digest(
        now.iter()
            .map(|(path, bytes)| (path.as_str(), bytes.as_slice())),
    );
    ensure!(
        digest_now == digest_then,
        "lib/ or {WIT_FILE} was changed by hand, and renewing would lose that. \
         Move your change to src/, or keep this copy"
    );

    // The manifest names the interface by its digest.
    let manifest_path = dir.join("capsule.json");
    let manifest = std::fs::read_to_string(&manifest_path)?;
    let [old_pin, new_pin] =
        [&old_wit[..], WIT.as_bytes()].map(|wit| hex::encode(Sha256::digest(wit)));
    ensure!(
        manifest.matches(&old_pin).count() == 1,
        "capsule.json does not name the interface in {WIT_FILE}"
    );

    // Everything new is on disk before the first old folder moves.
    let work = tempfile::Builder::new()
        .prefix(".renew-")
        .tempdir_in(&dir)?;
    write(&work.path().join("new"))?;
    std::fs::write(
        work.path().join("new/capsule.json"),
        manifest.replace(&old_pin, &new_pin),
    )?;
    let swap = || -> std::io::Result<()> {
        std::fs::create_dir_all(work.path().join("old/lib"))?;
        for folder in FOLDERS {
            std::fs::rename(dir.join(folder), work.path().join("old").join(folder))?;
            std::fs::rename(work.path().join("new").join(folder), dir.join(folder))?;
        }
        for file in [WIT_FILE, "capsule.json", VERSION_FILE] {
            std::fs::rename(work.path().join("new").join(file), dir.join(file))?;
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
    Ok(Some(version))
}

/// Every file under `folder`, without following a link.
fn read_tree(dir: &Path, folder: &str, files: &mut Vec<(String, Vec<u8>)>) -> Result<()> {
    for entry in std::fs::read_dir(dir.join(folder)).with_context(|| folder.to_string())? {
        let entry = entry?;
        let name = entry.file_name();
        let path = format!("{folder}/{}", name.to_string_lossy());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            read_tree(dir, &path, files)?;
        } else {
            ensure!(kind.is_file(), "{path} is not a regular file");
            ensure!(
                files.len() < 64,
                "{folder} holds files that elastos did not write"
            );
            files.push((path, std::fs::read(entry.path())?));
        }
    }
    Ok(())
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
        let mut files = Vec::new();
        for folder in FOLDERS {
            read_tree(&dir, folder, &mut files).unwrap();
        }
        files.sort();
        files.push((WIT_FILE.into(), b"// earlier\n".to_vec()));
        let digest = digest(
            files
                .iter()
                .map(|(path, bytes)| (path.as_str(), bytes.as_slice())),
        );
        fs::write(dir.join(VERSION_FILE), format!("elastos 1.0\n{digest}\n")).unwrap();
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
            assert_eq!(recorded(&dir).unwrap().unwrap().0, "elastos 1.0");
        }
        let temp = tempfile::tempdir().unwrap();
        assert!(renew(temp.path())
            .unwrap_err()
            .to_string()
            .contains("no app library"));
    }
}
