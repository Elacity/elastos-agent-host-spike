//! The model provider owns its journal and reads a metadata projection only.
#[cfg(any(target_os = "linux", target_os = "macos", test))]
use super::bridge::ProviderConfig;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use super::os_entry::CheckedDirectory;
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            test,
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
use super::rights::AdmittedRights;
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            test,
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
use std::collections::BTreeSet;
use std::{fs, os::unix::fs::MetadataExt, path::PathBuf};
#[cfg(any(target_os = "linux", target_os = "macos", test))]
use std::{
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::Path,
};

pub(super) struct ModelInputs {
    pub roots: [(PathBuf, u64, u64); 2],
    pub sockets: Vec<PathBuf>,
}
impl ModelInputs {
    #[cfg(any(target_os = "linux", target_os = "macos", test))]
    pub(super) fn new(config: &ProviderConfig, sockets: Vec<PathBuf>) -> Result<Self, String> {
        let base = Path::new(&config.base_path);
        if fs::canonicalize(base).ok().as_deref() != Some(base) {
            return Err("model start refused: aliased Runtime root".into());
        }
        let root = base.join("providers/model-provider");
        let journal = root.join("journal");
        if config.extra["journal_dir"].as_str() != journal.to_str() {
            return Err("model start refused: journal binding differs".into());
        }
        let mut roots = Vec::new();
        for path in [
            base.join("providers"),
            root.clone(),
            journal,
            root.join("admitted"),
        ] {
            match fs::DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.to_string()),
            }
            let meta = fs::symlink_metadata(&path).map_err(|error| error.to_string())?;
            if !meta.is_dir()
                || fs::canonicalize(&path).ok().as_ref() != Some(&path)
                || meta.uid() != unsafe { libc::geteuid() }
                || meta.mode() & 0o022 != 0
            {
                return Err("model start refused: unsafe storage root".into());
            }
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700))
                .map_err(|error| error.to_string())?;
            if path.parent() == Some(root.as_path()) {
                roots.push((path, meta.dev(), meta.ino()));
            }
        }
        Ok(Self {
            roots: roots
                .try_into()
                .map_err(|_| "model start refused: roots unavailable")?,
            sockets,
        })
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(super) fn root(&self) -> CheckedDirectory<'_> {
        CheckedDirectory {
            path: &self.roots[0].0,
            dev: self.roots[0].1,
            ino: self.roots[0].2,
        }
    }
    pub(super) fn check(&self) -> Result<(), String> {
        if self
            .sockets
            .iter()
            .any(|path| !path.is_absolute() || path.as_os_str().len() >= 104)
        {
            return Err("model start refused: invalid broker socket".into());
        }
        for entry in fs::read_dir(&self.roots[1].0).map_err(|error| error.to_string())? {
            let entry = entry.map_err(|error| error.to_string())?;
            let meta = fs::symlink_metadata(entry.path()).map_err(|error| error.to_string())?;
            if !meta.is_file()
                || meta.file_type().is_symlink()
                || meta.nlink() != 1
                || meta.len() > 4096
            {
                return Err("model start refused: projection contains a payload or link".into());
            }
            let value: serde_json::Value =
                serde_json::from_slice(&fs::read(entry.path()).map_err(|error| error.to_string())?)
                    .map_err(|_| "model start refused: projection is not metadata")?;
            let id = value["offer_id"]
                .as_str()
                .filter(|id| !id.is_empty() && id.len() <= 128)
                .ok_or("model start refused: invalid projection ID")?;
            use sha2::{Digest, Sha256};
            if value["schema"] != "elastos.model-offer-projection/v1"
                || value.as_object().is_none_or(|object| object.len() != 4)
                || entry.file_name().to_str()
                    != Some(format!("{:x}.json", Sha256::digest(id.as_bytes())).as_str())
            {
                return Err("model start refused: invalid projection binding".into());
            }
            for key in ["engine_sha256", "weight_sha256"] {
                if !value[key].is_null()
                    && value[key]
                        .as_str()
                        .and_then(|s| s.strip_prefix("sha256:"))
                        .is_none_or(|s| {
                            s.len() != 64
                                || !s
                                    .bytes()
                                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                        })
                {
                    return Err("model start refused: invalid projection digest".into());
                }
            }
        }
        for (path, dev, ino) in &self.roots {
            let meta = fs::symlink_metadata(path).map_err(|error| error.to_string())?;
            if !meta.is_dir()
                || (meta.dev(), meta.ino()) != (*dev, *ino)
                || fs::canonicalize(path).ok().as_ref() != Some(path)
            {
                return Err("model start refused: storage identity changed".into());
            }
        }
        Ok(())
    }
    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                test,
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    pub(super) fn render(
        &self,
        admitted: &AdmittedRights,
        binary: &Path,
    ) -> Result<String, String> {
        self.check()?;
        fn literal(path: &Path) -> Result<String, String> {
            let text = path
                .to_str()
                .filter(|s| !s.contains(['"', '\\', '\n', '\r', '\0']))
                .ok_or("model start refused: invalid plan path")?;
            Ok(format!("\"{text}\""))
        }
        let mut profile = String::from("(version 1)\n(deny default)\n(deny network*)\n(allow sysctl-read)\n(allow file-read-data (literal \"/\"))\n(allow file-read* (subpath \"/usr/lib\") (subpath \"/System/Library\") (literal \"/dev/urandom\") (literal \"/dev/null\"))\n(allow file-write-data (literal \"/dev/null\"))\n");
        let mut ancestors = BTreeSet::new();
        if admitted.admits("bound-executable") {
            profile.push_str(&format!(
                "(allow process-exec (literal {}))\n(allow file-read* (literal {}))\n",
                literal(binary)?,
                literal(binary)?
            ));
            ancestors.extend(binary.ancestors().skip(1));
        }
        if admitted.admits("storage") {
            for (index, (path, _, _)) in self.roots.iter().enumerate() {
                let access = if index == 0 {
                    "file-read* file-write*"
                } else {
                    "file-read*"
                };
                profile.push_str(&format!("(allow {access} (subpath {}))\n", literal(path)?));
                ancestors.extend(path.ancestors().skip(1));
            }
        }
        for path in ancestors {
            profile.push_str(&format!(
                "(allow file-read-metadata (literal {}))\n",
                literal(path)?
            ));
        }
        for path in &self.sockets {
            profile.push_str(&format!(
                "(allow network-outbound (literal {}))\n",
                literal(path)?
            ));
        }
        Ok(profile)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                test,
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    #[test]
    fn seccon_s3_model_renderers_track_admitted_rights() {
        use super::super::{rights, rights_table::RuntimeProviderId};
        let home = tempfile::tempdir().unwrap();
        let base = home.path().canonicalize().unwrap();
        let config = ProviderConfig {
            base_path: base.to_str().unwrap().into(),
            extra: serde_json::json!({"journal_dir":base.join("providers/model-provider/journal")}),
            ..Default::default()
        };
        let inputs = ModelInputs::new(&config, vec![base.join("broker.sock")]).unwrap();
        let binary = base.join("separate/bin/provider");
        for (removed, storage, executable) in [
            (None, true, true),
            (Some("storage"), false, true),
            (Some("bound-executable"), true, false),
            (Some("gpu-only"), false, false),
        ] {
            let mut authority = rights::explicit_runtime_grant(RuntimeProviderId::Model);
            authority.rights.retain(|right| {
                if removed == Some("gpu-only") {
                    right.id == "model-gpu"
                } else {
                    Some(right.id.as_str()) != removed
                }
            });
            let admitted = rights::check_rights_against_runtime_templates(
                RuntimeProviderId::Model,
                &authority,
                super::super::rights_table::RIGHTS,
            )
            .unwrap();
            let profile = inputs.render(&admitted, &binary).unwrap();
            assert_eq!(profile.contains("(allow process-exec"), executable);
            assert_eq!(
                profile.contains(&format!(
                    "(allow file-read* (literal \"{}\"))",
                    binary.display()
                )),
                executable
            );
            assert_eq!(
                profile.contains(&format!(
                    "(allow file-read-metadata (literal \"{}\"))",
                    binary.parent().unwrap().display()
                )),
                executable
            );
            for (path, _, _) in &inputs.roots {
                assert_eq!(
                    profile.contains(&format!("(subpath \"{}\")", path.display())),
                    storage
                );
                assert_eq!(
                    profile.contains(&format!(
                        "(allow file-read-metadata (literal \"{}\"))",
                        path.parent().unwrap().display()
                    )),
                    storage
                );
            }
            assert!(profile.contains("(allow network-outbound"));
            let names = super::super::seccomp_list::declared_linux_names(
                RuntimeProviderId::Model,
                &admitted,
            );
            for name in ["rename", "renameat"] {
                assert_eq!(names.contains(&name), storage);
            }
            for name in ["execve", "execveat"] {
                assert_eq!(names.contains(&name), executable);
            }
        }
    }

    #[test]
    fn r10_model_storage_ancestors_are_private_before_projection() {
        for existing in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let base = home.path().canonicalize().unwrap();
            if existing {
                fs::create_dir_all(base.join("providers/model-provider")).unwrap();
                for part in ["providers", "providers/model-provider"] {
                    fs::set_permissions(base.join(part), fs::Permissions::from_mode(0o755))
                        .unwrap();
                }
            }
            let config = ProviderConfig {
                base_path: base.to_str().unwrap().into(),
                extra: serde_json::json!({"journal_dir":base.join("providers/model-provider/journal")}),
                ..Default::default()
            };
            let plan = ModelInputs::new(&config, vec![]).unwrap();
            plan.check().unwrap();
            #[cfg(all(
                not(elastos_unsupported_os_check),
                any(
                    target_os = "macos",
                    all(
                        test,
                        target_os = "linux",
                        any(target_arch = "x86_64", target_arch = "aarch64")
                    )
                )
            ))]
            {
                let profile = plan
                    .render(
                        &super::super::rights::check_rights_against_runtime_templates(
                            super::super::rights_table::RuntimeProviderId::Model,
                            &super::super::rights::explicit_runtime_grant(
                                super::super::rights_table::RuntimeProviderId::Model,
                            ),
                            super::super::rights_table::RIGHTS,
                        )
                        .unwrap(),
                        &base.join("model-provider"),
                    )
                    .unwrap();
                assert!(profile.contains("(subpath \"/System/Library\")"));
                assert!(!profile.contains("(subpath \"/System\")"));
            }
            for part in [
                "providers",
                "providers/model-provider",
                "providers/model-provider/journal",
                "providers/model-provider/admitted",
            ] {
                assert_eq!(
                    fs::metadata(base.join(part)).unwrap().mode() & 0o777,
                    0o700,
                    "{part}"
                );
            }
        }
    }
}
