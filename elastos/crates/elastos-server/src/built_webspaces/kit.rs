//! A new WebSpace project, with a copy of the library that it needs.

use std::path::{Path, PathBuf};

use anyhow::{ensure, Context, Result};

/// Path in the project and text. `@NAME@`, `@TITLE@` and `@CRATE@` are filled in.
const FILES: [(&str, &str); 11] = [
    ("about.json", include_str!("starter/about.json.in")),
    ("README.md", include_str!("starter/README.md.in")),
    ("src/lib.rs", include_str!("starter/lib.rs.in")),
    (".gitignore", "/target/\n/*.wasm\n"),
    (
        "Cargo.toml",
        "[package]\nname = \"@CRATE@\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n\n\
         [lib]\ncrate-type = [\"cdylib\", \"rlib\"]\n\n\
         [dependencies]\nelastos-webspace = { path = \"lib/elastos-webspace\" }\n\n\
         [profile.release]\nopt-level = \"s\"\nlto = true\ncodegen-units = 1\npanic = \"abort\"\nstrip = true\n",
    ),
    (
        "lib/elastos-webspace/Cargo.toml",
        "[package]\nname = \"elastos-webspace\"\nversion = \"0.1.0\"\nedition = \"2021\"\nlicense = \"MIT\"\n\n\
         [dependencies]\nserde = { version = \"1.0\", features = [\"derive\"] }\nserde_json = \"1.0\"\n",
    ),
    (
        "lib/elastos-webspace/src/lib.rs",
        include_str!("../../../elastos-webspace/src/lib.rs"),
    ),
    (
        "lib/elastos-webspace/src/about.rs",
        include_str!("../../../elastos-webspace/src/about.rs"),
    ),
    (
        "lib/elastos-webspace/src/carry.rs",
        include_str!("../../../elastos-webspace/src/carry.rs"),
    ),
    (
        "lib/elastos-webspace/src/program.rs",
        include_str!("../../../elastos-webspace/src/program.rs"),
    ),
    (
        "lib/elastos-webspace/src/words.rs",
        include_str!("../../../elastos-webspace/src/words.rs"),
    ),
];

/// The files of a project for the WebSpace `name`.
pub(super) fn files(name: &str) -> Vec<(&'static str, String)> {
    let krate = name.replace(['.', '-'], "_");
    // A crate's name does not start with a digit.
    let krate = match krate.starts_with(|first: char| first.is_ascii_digit()) {
        true => format!("space_{krate}"),
        false => krate,
    };
    let mut title = name.replace(['.', '-'], " ");
    title[..1].make_ascii_uppercase();
    let fill = |text: &str| {
        text.replace("@NAME@", name)
            .replace("@TITLE@", &title)
            .replace("@CRATE@", &krate)
    };
    FILES
        .iter()
        .map(|(path, text)| (*path, fill(text)))
        .collect()
}

/// Write a project for the WebSpace `name` into a new folder below `parent`.
pub fn new_project(parent: &Path, name: &str) -> Result<PathBuf> {
    // The name becomes a folder only after this.
    ensure!(
        name.is_ascii() && !name.is_empty(),
        "a WebSpace's name has small letters"
    );
    let files = files(name);
    elastos_webspace::About::read(files[0].1.as_bytes()).map_err(anyhow::Error::msg)?;
    let folder = parent.join(name);
    std::fs::create_dir(&folder).with_context(|| format!("{} cannot be made", folder.display()))?;
    for (path, text) in files {
        let path = folder.join(path);
        if let Some(above) = path.parent() {
            std::fs::create_dir_all(above)?;
        }
        std::fs::write(path, text)?;
    }
    Ok(folder)
}
