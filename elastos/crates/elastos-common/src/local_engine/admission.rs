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
        self.held_cancellable(&std::sync::atomic::AtomicBool::new(false))
    }
    pub fn held_cancellable(
        &self,
        cancelled: &std::sync::atomic::AtomicBool,
    ) -> Result<fs::File, String> {
        self.held_cancellable_by(cancelled, sha256_of)
    }
    /// The same with the caller's SHA-256. A model's weights are some GB, and the Runtime's
    /// version of `sha2` reads them with the instructions of an ARM processor.
    pub fn held_cancellable_by(
        &self,
        cancelled: &std::sync::atomic::AtomicBool,
        sha256: fn(&mut dyn Read) -> std::io::Result<[u8; 32]>,
    ) -> Result<fs::File, String> {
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
        let digest = sha256(&mut Cancellable(&mut file, cancelled));
        let digest = digest.map_err(|error| error.to_string())?;
        if format!("sha256:{}", hex::encode(digest)) != self.digest {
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

/// Reads until the start is cancelled.
struct Cancellable<'a, R>(&'a mut R, &'a std::sync::atomic::AtomicBool);

impl<R: Read> Read for Cancellable<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if self.1.load(std::sync::atomic::Ordering::Acquire) {
            let refusal = "engine ensure refused: launch cancelled";
            return Err(std::io::Error::other(refusal));
        }
        let count = self.0.read(buffer)?;
        #[cfg(feature = "test-hooks")]
        if count > 0 {
            test_hooks::after_chunk(&buffer[..count]);
        }
        Ok(count)
    }
}

fn sha256_of(file: &mut dyn Read) -> std::io::Result<[u8; 32]> {
    let mut hash = Sha256::new();
    std::io::copy(file, &mut hash)?;
    Ok(hash.finalize().into())
}

fn safe_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains('/')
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
            if (name == "engine"
                && (!(path.starts_with(base.join("bin"))
                    || path.starts_with(base.join("libexec")))
                    || path
                        .as_os_str()
                        .as_encoded_bytes()
                        .split(|byte| *byte == b'/')
                        .any(|part| part == b"." || part == b"..")))
                || !path.starts_with(base)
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
        let entries = row["entries"]
            .as_array()
            .ok_or("engine admission refused: invalid inventory")?;
        let mut inventory = std::collections::BTreeMap::new();
        for entry in entries {
            let name = entry["path"]
                .as_str()
                .ok_or("engine admission refused: bundle path unavailable")?;
            if inventory.insert(name, entry).is_some() {
                return Err(format!("engine admission refused: duplicate entry: {name}"));
            }
        }
        let engine_name = engine
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("engine admission refused: engine name unavailable")?;
        if inventory.get(engine_name).is_none_or(|entry| {
            entry["type"] != "file" || entry["sha256"].as_str() != Some(&engine.digest)
        }) {
            return Err(format!(
                "engine admission refused: engine receipt mismatch: {engine_name}"
            ));
        }
        let mut libraries = Vec::new();
        for (&name, entry) in &inventory {
            let checked = || -> Result<Artifact, String> {
                if name.starts_with("licenses/") {
                    if Path::new(name)
                        .components()
                        .any(|part| !matches!(part, std::path::Component::Normal(_)))
                        || entry["type"] != "file"
                    {
                        return Err("unsafe license path".into());
                    }
                } else if !safe_name(name) {
                    return Err("unsupported library path".into());
                }
                let mut current = name;
                let mut hops = 0;
                loop {
                    let entry = inventory.get(current).ok_or("unlisted library target")?;
                    let path = bundle.join(current);
                    let meta =
                        fs::symlink_metadata(&path).map_err(|_| "bundle entry unavailable")?;
                    match entry["type"].as_str() {
                        Some("file") => {
                            if !meta.is_file()
                                || fs::canonicalize(&path).ok().as_ref() != Some(&path)
                            {
                                return Err("unsafe bundle file".into());
                            }
                            let artifact = Artifact {
                                path,
                                digest: entry["sha256"]
                                    .as_str()
                                    .ok_or("bundle digest unavailable")?
                                    .into(),
                            };
                            artifact.held()?;
                            return Ok(artifact);
                        }
                        Some("symlink") => {
                            let target = entry["target"]
                                .as_str()
                                .ok_or("library target unavailable")?;
                            if !meta.file_type().is_symlink()
                                || !safe_name(target)
                                || fs::read_link(&path).ok().as_deref() != Some(Path::new(target))
                            {
                                return Err("library symlink mismatch".into());
                            }
                            hops += 1;
                            if hops > 8 {
                                return Err("library symlink chain too long".into());
                            }
                            current = target;
                        }
                        _ => return Err("unsupported entry type".into()),
                    }
                }
            };
            let artifact = checked()
                .map_err(|reason| format!("engine admission refused: {name}: {reason}"))?;
            if name.starts_with("lib") && (name.contains(".so") || name.ends_with(".dylib")) {
                libraries.push((name.to_string(), artifact));
            }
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

/// Installed only by tests. Product builds do not compile this module.
#[cfg(feature = "test-hooks")]
pub mod test_hooks {
    use std::sync::Mutex;

    #[derive(Clone, Copy)]
    struct ChunkHook {
        call: fn(&[u8]),
    }

    static HOOK: Mutex<Option<ChunkHook>> = Mutex::new(None);

    #[must_use = "dropping this removes the admission hash hook"]
    pub struct AdmissionHashChunkHook {
        _installed: (),
    }

    pub fn install_admission_hash_chunk_hook(hook: fn(&[u8])) -> AdmissionHashChunkHook {
        *HOOK.lock().expect("admission hash hook") = Some(ChunkHook { call: hook });
        AdmissionHashChunkHook { _installed: () }
    }

    impl Drop for AdmissionHashChunkHook {
        fn drop(&mut self) {
            if let Ok(mut hook) = HOOK.lock() {
                *hook = None;
            }
        }
    }

    pub(super) fn after_chunk(chunk: &[u8]) {
        let hook = {
            let guard = HOOK.lock().expect("admission hash hook");
            *guard
        };
        if let Some(hook) = hook {
            (hook.call)(chunk);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::os::unix::fs::{symlink, PermissionsExt};

    fn digest(path: &Path) -> String {
        format!("sha256:{:x}", Sha256::digest(fs::read(path).unwrap()))
    }
    #[test]
    fn engine_requires_an_installed_artifact_path() {
        let root = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(root.path()).unwrap();
        for relative in [
            "bundle/engine",
            "provider-copies/copy/engine",
            "libexec/../engine",
            "libexec/./engine",
            "bin-other/engine",
        ] {
            let value = json!({"id":"a","adapter":{
                "engine":{"path":base.join(relative),"sha256":format!("sha256:{}", "0".repeat(64))},
                "model":{"path":base.join("models/weights.gguf"),"sha256":format!("sha256:{}", "0".repeat(64))}}});
            let error = Offer::admit(&value, "unused", &base, "alias".into())
                .err()
                .unwrap();
            assert_eq!(
                error, "engine admission refused: invalid artifact binding",
                "{relative}"
            );
        }
    }

    #[test]
    fn receipt_checks_every_symlink_hop_and_entry_type_by_name() {
        let root = tempfile::tempdir().unwrap();
        let home = fs::canonicalize(root.path()).unwrap();
        let base = home.join("libexec");
        fs::create_dir(&base).unwrap();
        let engine = base.join("engine");
        fs::write(&engine, b"engine").unwrap();
        let library = base.join("libprobe.so.0.1");
        fs::write(&library, b"library").unwrap();
        fs::write(base.join("libother.so"), b"other").unwrap();
        symlink("libprobe.so.0.1", base.join("libprobe.so.0")).unwrap();
        symlink("libprobe.so.0", base.join("libprobe.so")).unwrap();
        let entries = json!([
            {"path":"engine","type":"file","sha256":digest(&engine)},
            {"path":"libprobe.so.0.1","type":"file","sha256":digest(&library)},
            {"path":"libother.so","type":"file","sha256":digest(&base.join("libother.so"))},
            {"path":"libprobe.so.0","type":"symlink","target":"libprobe.so.0.1"},
            {"path":"libprobe.so","type":"symlink","target":"libprobe.so.0"}
        ]);
        let value = json!({"id":"a","adapter":{
            "engine":{"path":engine,"sha256":digest(&engine)},
            "model":{"path":engine,"sha256":digest(&engine)},
            "settings":{"context_size":256,"parallel":1,"threads":1,"batch_threads":1,
                "gpu_layers":0,"health_timeout_ms":1000,"shutdown_timeout_ms":1000,"enable_thinking":false}}});
        let admit = |entries| {
            let receipt = base.join(".elastos-engine.json");
            if receipt.exists() {
                fs::remove_file(&receipt).unwrap();
            }
            fs::write(
                &receipt,
                serde_json::to_vec(
                    &json!({"schema":"elastos.local-model-engine/v2","entries":entries}),
                )
                .unwrap(),
            )
            .unwrap();
            fs::set_permissions(&receipt, fs::Permissions::from_mode(0o400)).unwrap();
            Offer::admit(&value, &digest(&receipt), &home, "alias".into())
        };
        assert_eq!(admit(entries.clone()).unwrap().libraries.len(), 4);
        let refuses = |entries, name: &str, reason: &str| {
            let error = admit(entries).err().expect("receipt must be refused");
            assert!(error.contains(name) && error.contains(reason), "{error}");
        };
        let mut changed = entries.clone();
        changed.as_array_mut().unwrap().remove(3);
        refuses(changed, "libprobe.so", "unlisted");
        fs::remove_file(base.join("libprobe.so")).unwrap();
        symlink("libother.so", base.join("libprobe.so")).unwrap();
        refuses(entries.clone(), "libprobe.so", "symlink mismatch");
        let mut changed = entries.clone();
        changed[4]["type"] = json!("file");
        refuses(changed, "libprobe.so", "unsafe bundle file");
        let mut changed = entries.clone();
        changed[4]["type"] = json!("directory");
        refuses(changed, "libprobe.so", "unsupported entry type");
        let mut changed = entries.clone();
        changed[4]["target"] = json!("../escape");
        refuses(changed, "libprobe.so", "symlink mismatch");
        let mut changed = entries.clone();
        changed.as_array_mut().unwrap().push(entries[0].clone());
        refuses(changed, "engine", "duplicate");
        let mut changed = entries;
        changed[0]["sha256"] = json!("sha256:bad");
        refuses(changed, "engine", "receipt mismatch");
    }
}

#[cfg(test)]
mod r24_tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    #[test]
    fn r24_hash_cancellation_is_checked_between_bounded_reads() {
        struct SlowWeight<'a> {
            cancelled: &'a AtomicBool,
            reads: usize,
        }
        impl Read for SlowWeight<'_> {
            fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
                assert!(bytes.len() <= 1024 * 1024);
                self.reads += 1;
                if self.reads > 1 {
                    panic!("hash continued after cancellation");
                }
                bytes.fill(1);
                self.cancelled.store(true, Ordering::Release);
                Ok(bytes.len())
            }
        }
        let cancelled = AtomicBool::new(false);
        let mut reader = SlowWeight {
            cancelled: &cancelled,
            reads: 0,
        };
        assert!(sha256_of(&mut Cancellable(&mut reader, &cancelled))
            .unwrap_err()
            .to_string()
            .contains("cancelled"));
        assert_eq!(reader.reads, 1);
    }

    /// A signal in the middle of a read does not refuse a start, and it does not hide a Stop.
    #[test]
    fn an_interrupted_read_goes_on_and_still_sees_a_cancellation() {
        struct Interrupted<'a>(&'a [u8], bool, Option<&'a AtomicBool>);
        impl Read for Interrupted<'_> {
            fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
                self.1 = !self.1;
                if self.1 {
                    if let Some(cancelled) = self.2 {
                        cancelled.store(true, Ordering::Release);
                    }
                    return Err(std::io::ErrorKind::Interrupted.into());
                }
                let first = self.0.len().min(1);
                self.0.read(&mut bytes[..first])
            }
        }
        let cancelled = AtomicBool::new(false);
        let mut reader = Interrupted(b"abc", false, None);
        let digest = sha256_of(&mut Cancellable(&mut reader, &cancelled)).unwrap();
        assert_eq!(digest[..], Sha256::digest(b"abc")[..]);
        let mut reader = Interrupted(b"abc", false, Some(&cancelled));
        let refusal = sha256_of(&mut Cancellable(&mut reader, &cancelled)).unwrap_err();
        assert_eq!(
            refusal.to_string(),
            "engine ensure refused: launch cancelled"
        );
        assert_eq!(reader.0, b"abc");
    }
}
