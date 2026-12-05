//! Trusted local-engine admission and held artifact verification.
use super::Settings;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};
pub struct Offer {
    pub id: String,
    pub engine: Artifact,
    pub weight: Artifact,
    pub receipt: Artifact,
    pub libraries: Vec<(String, Artifact)>,
    pub settings: Settings,
    pub alias: String,
    pub base: PathBuf,
}
pub struct Artifact {
    pub path: PathBuf,
    pub digest: String,
}
impl Artifact {
    pub fn held(&self) -> Result<fs::File, String> {
        let mut file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
            .open(&self.path)
            .map_err(|_| "engine start refused: artifact unavailable")?;
        let meta = file.metadata().map_err(|error| error.to_string())?;
        if !meta.is_file()
            || meta.len() == 0
            || meta.uid() != unsafe { libc::geteuid() }
            || meta.nlink() != 1
            || meta.mode() & 0o022 != 0
            || fs::canonicalize(&self.path).ok().as_ref() != Some(&self.path)
        {
            return Err("engine start refused: unsafe artifact".into());
        }
        let mut hash = Sha256::new();
        std::io::copy(&mut file, &mut hash).map_err(|error| error.to_string())?;
        if format!("sha256:{:x}", hash.finalize()) != self.digest {
            return Err("engine start refused: changed artifact digest".into());
        }
        let now = fs::symlink_metadata(&self.path).map_err(|error| error.to_string())?;
        if (
            meta.dev(),
            meta.ino(),
            meta.len(),
            meta.mtime(),
            meta.mtime_nsec(),
            meta.ctime(),
            meta.ctime_nsec(),
        ) != (
            now.dev(),
            now.ino(),
            now.len(),
            now.mtime(),
            now.mtime_nsec(),
            now.ctime(),
            now.ctime_nsec(),
        ) {
            return Err("engine start refused: changed artifact identity".into());
        }
        Ok(file)
    }
}

impl Offer {
    pub fn admit(
        value: &serde_json::Value,
        receipt_digest: &str,
        base: &Path,
        alias: String,
    ) -> Result<Self, String> {
        let id = value["id"]
            .as_str()
            .ok_or("engine admission refused: offer unavailable")?;
        let artifact = |name: &str| -> Result<Artifact, String> {
            let descriptor = &value["adapter"][name];
            let path = PathBuf::from(
                descriptor["path"]
                    .as_str()
                    .ok_or("engine admission refused: artifact path unavailable")?,
            );
            let digest = descriptor["sha256"]
                .as_str()
                .ok_or("engine admission refused: artifact digest unavailable")?
                .to_string();
            if !path.starts_with(base)
                || !path.is_absolute()
                || digest.strip_prefix("sha256:").is_none_or(|hex| {
                    hex.len() != 64
                        || !hex
                            .bytes()
                            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                })
            {
                return Err("engine admission refused: invalid artifact binding".into());
            }
            Ok(Artifact { path, digest })
        };
        let engine = artifact("engine")?;
        let weight = artifact("model")?;
        let bundle = engine
            .path
            .parent()
            .ok_or("engine admission refused: bundle unavailable")?;
        let receipt_path = bundle.join(".elastos-engine.json");
        let receipt_meta = fs::symlink_metadata(&receipt_path)
            .map_err(|_| "engine admission refused: receipt unavailable")?;
        if !receipt_meta.is_file()
            || receipt_meta.uid() != unsafe { libc::geteuid() }
            || receipt_meta.mode() & 0o7777 != 0o400
            || receipt_meta.nlink() != 1
            || receipt_meta.len() > 256 * 1024
        {
            return Err("engine admission refused: unsafe receipt".into());
        }
        let digest = receipt_digest.to_string();
        let receipt = Artifact {
            path: receipt_path,
            digest,
        };
        let mut bytes = Vec::new();
        // held() hashes to EOF; read again through the verified descriptor.
        use std::io::{Seek, SeekFrom};
        let mut held = receipt.held()?;
        held.seek(SeekFrom::Start(0))
            .map_err(|error| error.to_string())?;
        held.read_to_end(&mut bytes)
            .map_err(|error| error.to_string())?;
        let row: serde_json::Value = serde_json::from_slice(&bytes)
            .map_err(|_| "engine admission refused: invalid receipt")?;
        if row["schema"] != "elastos.local-model-engine/v2" {
            return Err("engine admission refused: invalid receipt schema".into());
        }
        let mut libraries = Vec::new();
        for entry in row["entries"]
            .as_array()
            .ok_or("engine admission refused: invalid inventory")?
        {
            let name = entry["path"]
                .as_str()
                .ok_or("engine admission refused: library path unavailable")?;
            if name.starts_with("licenses/") {
                if std::path::Path::new(name)
                    .components()
                    .any(|part| !matches!(part, std::path::Component::Normal(_)))
                    || entry["type"] != "file"
                {
                    return Err("engine admission refused: unsafe license path".into());
                }
                Artifact {
                    path: bundle.join(name),
                    digest: entry["sha256"]
                        .as_str()
                        .ok_or("engine admission refused: license digest unavailable")?
                        .into(),
                }
                .held()?;
                continue;
            }
            if name.contains('/') || name == "." || name == ".." {
                return Err("engine admission refused: unsupported library path".into());
            }
            if bundle.join(name) == engine.path {
                continue;
            }
            let path = fs::canonicalize(bundle.join(name))
                .map_err(|_| "engine admission refused: library unavailable")?;
            if path.parent() != Some(bundle) {
                return Err("engine admission refused: library alias escaped bundle".into());
            }
            let target = row["entries"]
                .as_array()
                .unwrap()
                .iter()
                .find(|entry| {
                    entry["path"].as_str() == path.file_name().and_then(|name| name.to_str())
                        && entry["type"] == "file"
                })
                .ok_or("engine admission refused: unlisted library target")?;
            if !(name.starts_with("lib") && (name.contains(".so") || name.ends_with(".dylib"))) {
                Artifact {
                    path,
                    digest: target["sha256"]
                        .as_str()
                        .ok_or("engine admission refused: bundle digest unavailable")?
                        .into(),
                }
                .held()?;
                continue;
            }
            libraries.push((
                name.to_string(),
                Artifact {
                    path,
                    digest: target["sha256"]
                        .as_str()
                        .ok_or("engine admission refused: library digest unavailable")?
                        .into(),
                },
            ));
        }
        let settings: Settings = serde_json::from_value(value["adapter"]["settings"].clone())
            .map_err(|_| "engine admission refused: invalid settings")?;
        settings.validate()?;

        Ok(Self {
            id: id.into(),
            engine,
            weight,
            receipt,
            libraries,
            settings,
            alias,
            base: base.to_path_buf(),
        })
    }
}

pub fn ready_response(bytes: &[u8], alias: &str) -> bool {
    if bytes.len() > 16384 {
        return false;
    }
    let Some(at) = bytes.windows(4).position(|w| w == b"\r\n\r\n") else {
        return false;
    };
    let Ok(body) = serde_json::from_slice::<serde_json::Value>(&bytes[at + 4..]) else {
        return false;
    };
    body["data"]
        .as_array()
        .is_some_and(|models| models.iter().any(|model| model["id"] == alias))
}
