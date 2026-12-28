//! Canonical digests and import/export lists for modular WIT packages.
//!
//! Each entry pins one independently versioned package under
//! `elastos/wit/packages/`. Callers admit a component import or require an
//! export by pin id (`"elastos:core@0.1"`) against these compiled-in bytes.

use sha2::{Digest, Sha256};

/// One pinned modular WIT package.
#[derive(Debug, Clone, Copy)]
pub struct PinnedWitPackage {
    /// Manifest pin key, for example `"elastos:core@0.1"`.
    pub pin_id: &'static str,
    /// Full WIT package name, for example `"elastos:core@0.1.0"`.
    pub package_name: &'static str,
    /// Interfaces the host provides. A component may import these names.
    pub imports: &'static [&'static str],
    /// Interfaces the component exports. Core's export is `lifecycle`.
    pub exports: &'static [&'static str],
    /// Canonical UTF-8 package.wit bytes (LF line endings).
    pub wit_bytes: &'static [u8],
}

impl PinnedWitPackage {
    /// Where an app's project keeps this package, for example
    /// `wit/core-0.1/package.wit`.
    pub fn project_path(&self) -> String {
        let name = self.pin_id.trim_start_matches("elastos:");
        format!("wit/{}/package.wit", name.replace('@', "-"))
    }

    /// The pin whose package holds an interface such as `elastos:ui/ui@0.2.0`.
    pub fn holds(&self, interface: &str) -> bool {
        self.package_name
            .split_once('@')
            .zip(interface.split_once('@'))
            .is_some_and(|((package, version), (name, asked))| {
                version == asked
                    && name
                        .strip_prefix(package)
                        .and_then(|rest| rest.strip_prefix('/'))
                        .is_some_and(|name| self.imports.contains(&name))
            })
    }
}

/// Registry of modular WIT packages pinned by this Runtime build.
pub static PINNED_WIT_PACKAGES: &[PinnedWitPackage] = &[
    PinnedWitPackage {
        pin_id: "elastos:core@0.1",
        package_name: "elastos:core@0.1.0",
        imports: &[
            "types",
            "runtime",
            "identity",
            "capabilities",
            "providers",
            "clock",
            "random",
        ],
        exports: &["lifecycle"],
        wit_bytes: include_bytes!("../../../wit/packages/core-0.1/package.wit"),
    },
    PinnedWitPackage {
        pin_id: "elastos:ui@0.2",
        package_name: "elastos:ui@0.2.0",
        imports: &["ui"],
        exports: &[],
        wit_bytes: include_bytes!("../../../wit/packages/ui-0.2/package.wit"),
    },
    PinnedWitPackage {
        pin_id: "elastos:modules@0.1",
        package_name: "elastos:modules@0.1.0",
        imports: &["modules"],
        exports: &[],
        wit_bytes: include_bytes!("../../../wit/packages/modules-0.1/package.wit"),
    },
    PinnedWitPackage {
        pin_id: "elastos:messaging@0.1",
        package_name: "elastos:messaging@0.1.0",
        imports: &["types", "inbox"],
        exports: &[],
        wit_bytes: include_bytes!("../../../wit/packages/messaging-0.1/package.wit"),
    },
];

/// Lowercase hex SHA-256 of the pinned package bytes for `pin_id`, if known.
pub fn wit_interface_sha256(pin_id: &str) -> Option<String> {
    PINNED_WIT_PACKAGES
        .iter()
        .find(|pkg| pkg.pin_id == pin_id)
        .map(|pkg| hex::encode(Sha256::digest(pkg.wit_bytes)))
}

/// Look up a pinned package row by pin id.
pub fn pinned_wit_package(pin_id: &str) -> Option<&'static PinnedWitPackage> {
    PINNED_WIT_PACKAGES.iter().find(|pkg| pkg.pin_id == pin_id)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::process::Command;

    use wit_parser::{PackageId, Resolve, Type, TypeDefKind, TypeOwner, WorldItem};

    use super::*;

    fn wit_text(bytes: &[u8]) -> &str {
        std::str::from_utf8(bytes).expect("pinned WIT is UTF-8")
    }

    fn repo_root() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
    }

    fn resolve_pinned_packages() -> (Resolve, [PackageId; 4]) {
        let core = pinned_wit_package("elastos:core@0.1").expect("core pin");
        let ui = pinned_wit_package("elastos:ui@0.2").expect("ui pin");
        let modules = pinned_wit_package("elastos:modules@0.1").expect("modules pin");
        let messaging = pinned_wit_package("elastos:messaging@0.1").expect("messaging pin");
        let mut resolve = Resolve::default();
        let core_id = resolve
            .push_str(
                "elastos/wit/packages/core-0.1/package.wit",
                wit_text(core.wit_bytes),
            )
            .expect("elastos:core@0.1.0 parses");
        let ui_id = resolve
            .push_str(
                "elastos/wit/packages/ui-0.2/package.wit",
                wit_text(ui.wit_bytes),
            )
            .expect("elastos:ui@0.2.0 resolves elastos:core/types@0.1.0");
        let modules_id = resolve
            .push_str(
                "elastos/wit/packages/modules-0.1/package.wit",
                wit_text(modules.wit_bytes),
            )
            .expect("elastos:modules@0.1.0 resolves elastos:core/types@0.1.0");
        let messaging_id = resolve
            .push_str(
                "elastos/wit/packages/messaging-0.1/package.wit",
                wit_text(messaging.wit_bytes),
            )
            .expect("elastos:messaging@0.1.0 parses");
        assert_eq!(resolve.packages.iter().count(), 4);
        (resolve, [core_id, ui_id, modules_id, messaging_id])
    }

    /// Every app made with ElastOS 3.0 names its packages by these values, and
    /// Home opens it only while they stand. Until 3.0 is released a changed
    /// file takes its value here along. After that neither may change: a new
    /// version stands beside it (docs/BUS_V2.md).
    #[test]
    fn the_packages_of_3_0_keep_the_digests_that_apps_name() {
        for (pin_id, sha256) in [
            (
                "elastos:core@0.1",
                "abe56a88d27a30ad51fc7aa593a77ffeefddd2a3e202fb5bd6e804722bd32477",
            ),
            (
                "elastos:ui@0.2",
                "b7ceeb4d0d106dff1d120c8978323aefc1fea5328521a28bb89cb6d1808a08a8",
            ),
            (
                "elastos:modules@0.1",
                "8a71e46c5f19e10c42f666928b75d084e977a088ba1b6af18db3b0c03a3b269d",
            ),
            (
                "elastos:messaging@0.1",
                "95b70ca8b4bc26821d362387f04cfa4b7862f15611c51d0638b6d78fdf340f07",
            ),
        ] {
            assert_eq!(
                wit_interface_sha256(pin_id).as_deref(),
                Some(sha256),
                "{pin_id} is not the package that apps of 3.0 name"
            );
        }
    }

    fn defining_interface(
        resolve: &Resolve,
        package: PackageId,
        interface: &str,
        type_name: &str,
    ) -> String {
        let interface_id = resolve.packages[package].interfaces[interface];
        let mut type_id = resolve.interfaces[interface_id].types[type_name];
        while let TypeDefKind::Type(Type::Id(next)) = resolve.types[type_id].kind {
            type_id = next;
        }
        let TypeOwner::Interface(owner) = resolve.types[type_id].owner else {
            panic!("{type_name} owner is not an interface");
        };
        resolve
            .id_of(owner)
            .unwrap_or_else(|| panic!("{type_name} interface has no id"))
    }

    fn name_set(names: &[&str]) -> BTreeSet<String> {
        let set: BTreeSet<String> = names.iter().copied().map(str::to_string).collect();
        assert_eq!(
            set.len(),
            names.len(),
            "pin table repeats an interface name"
        );
        set
    }

    fn owned_interface_names<'a>(
        resolve: &Resolve,
        package: PackageId,
        items: impl IntoIterator<Item = &'a WorldItem>,
    ) -> BTreeSet<String> {
        let mut names = BTreeSet::new();
        for item in items {
            let WorldItem::Interface { id, .. } = item else {
                continue;
            };
            let interface = &resolve.interfaces[*id];
            if interface.package != Some(package) {
                continue;
            }
            names.insert(interface.name.clone().expect("interface name"));
        }
        names
    }

    fn assert_pin_matches_package(resolve: &Resolve, pin_id: &str, package: PackageId) {
        let row = pinned_wit_package(pin_id).unwrap_or_else(|| panic!("missing {pin_id}"));
        assert_eq!(row.pin_id, pin_id);
        assert_eq!(row.package_name, resolve.packages[package].name.to_string());
        let imports = name_set(row.imports);
        let exports = name_set(row.exports);
        assert!(
            imports.is_disjoint(&exports),
            "{pin_id} lists one interface as an import and an export"
        );
        let mut world_exports = BTreeSet::new();
        let mut world_imports = BTreeSet::new();
        for world_id in resolve.packages[package].worlds.values() {
            let world = &resolve.worlds[*world_id];
            world_exports.extend(owned_interface_names(
                resolve,
                package,
                world.exports.values(),
            ));
            world_imports.extend(owned_interface_names(
                resolve,
                package,
                world.imports.values(),
            ));
        }
        assert_eq!(exports, world_exports, "{pin_id} exports");
        assert!(
            world_imports.is_subset(&imports),
            "{pin_id} world imports {world_imports:?} outside {imports:?}"
        );
        let declared: BTreeSet<String> = resolve.packages[package]
            .interfaces
            .keys()
            .cloned()
            .collect();
        let mut listed = imports.clone();
        listed.extend(exports.iter().cloned());
        assert_eq!(listed, declared, "{pin_id} import/export table");
    }

    #[test]
    fn pinned_wit_packages_resolve_versioned_core_dependency() {
        let (resolve, [core_id, ui_id, modules_id, messaging_id]) = resolve_pinned_packages();
        let ui = pinned_wit_package("elastos:ui@0.2").expect("ui pin");
        let text = wit_text(ui.wit_bytes);
        assert!(
            text.contains("use elastos:core/types@0.1.0.{bus-error, grant-id};"),
            "ui package must name core types at 0.1.0"
        );
        assert_eq!(
            resolve.packages[core_id].name.to_string(),
            "elastos:core@0.1.0"
        );
        assert_eq!(resolve.packages[ui_id].name.to_string(), "elastos:ui@0.2.0");
        assert_eq!(
            resolve.packages[messaging_id].name.to_string(),
            "elastos:messaging@0.1.0"
        );
        for (package, interface, type_name) in [
            (ui_id, "ui", "bus-error"),
            (ui_id, "ui", "grant-id"),
            (modules_id, "modules", "bus-error"),
        ] {
            assert_eq!(
                defining_interface(&resolve, package, interface, type_name),
                "elastos:core/types@0.1.0",
                "{interface} {type_name}"
            );
        }
    }

    #[test]
    fn pinned_wit_bytes_are_lf_and_gitattributes_unset_text() {
        for pkg in PINNED_WIT_PACKAGES {
            assert!(
                !pkg.wit_bytes.contains(&b'\r'),
                "{} pin bytes contain CR",
                pkg.pin_id
            );
        }
        let root = repo_root();
        let output = Command::new("git")
            .args([
                "check-attr",
                "text",
                "--",
                "elastos/wit/packages/core-0.1/package.wit",
                "elastos/wit/packages/ui-0.2/package.wit",
                "elastos/wit/packages/modules-0.1/package.wit",
                "elastos/wit/packages/messaging-0.1/package.wit",
            ])
            .current_dir(&root)
            .output()
            .expect("git check-attr");
        assert!(
            output.status.success(),
            "git check-attr failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let text = String::from_utf8(output.stdout).expect("check-attr output is UTF-8");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 4, "{text}");
        for line in lines {
            assert!(
                line.ends_with(": text: unset"),
                "modular WIT must stay raw bytes: {line}"
            );
        }
        let attributes =
            std::fs::read_to_string(root.join(".gitattributes")).expect("gitattributes");
        assert!(
            attributes
                .lines()
                .any(|line| line.trim() == "elastos/wit/packages/**/*.wit -text"),
            "gitattributes must mark modular WIT as -text"
        );
    }

    #[test]
    fn pinned_wit_package_lists_imports_and_exports() {
        let (resolve, [core_id, ui_id, modules_id, messaging_id]) = resolve_pinned_packages();
        assert_pin_matches_package(&resolve, "elastos:core@0.1", core_id);
        assert_pin_matches_package(&resolve, "elastos:ui@0.2", ui_id);
        assert_pin_matches_package(&resolve, "elastos:modules@0.1", modules_id);
        assert_pin_matches_package(&resolve, "elastos:messaging@0.1", messaging_id);
        assert!(pinned_wit_package("elastos:unknown@0.1").is_none());
        assert!(pinned_wit_package("").is_none());
        assert!(pinned_wit_package("elastos:core@0.1.0").is_none());
        let core = pinned_wit_package("elastos:core@0.1").expect("core pin");
        assert!(!core.imports.contains(&"lifecycle"));
        assert_eq!(core.exports, &["lifecycle"][..]);
    }

    #[test]
    fn pinned_packages_match_checked_in_wit_files() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../wit/packages");
        for pkg in PINNED_WIT_PACKAGES {
            let folder = match pkg.pin_id {
                "elastos:core@0.1" => "core-0.1",
                "elastos:ui@0.2" => "ui-0.2",
                "elastos:modules@0.1" => "modules-0.1",
                "elastos:messaging@0.1" => "messaging-0.1",
                other => panic!("unexpected pin id {other}"),
            };
            assert_eq!(pkg.project_path(), format!("wit/{folder}/package.wit"));
            let path = root.join(folder).join("package.wit");
            let disk =
                std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
            assert_eq!(
                disk.as_slice(),
                pkg.wit_bytes,
                "{} must match include_bytes!",
                path.display()
            );
            assert_eq!(
                wit_interface_sha256(pkg.pin_id).as_deref(),
                Some(hex::encode(Sha256::digest(&disk)).as_str())
            );
        }
        assert!(wit_interface_sha256("elastos:unknown@0.1").is_none());
    }

    #[test]
    fn a_package_holds_its_own_interfaces_only() {
        let holder = |interface: &str| {
            let mut rows = PINNED_WIT_PACKAGES.iter();
            rows.find(|pkg| pkg.holds(interface)).map(|pkg| pkg.pin_id)
        };
        assert_eq!(holder("elastos:ui/ui@0.2.0"), Some("elastos:ui@0.2"));
        assert_eq!(
            holder("elastos:modules/modules@0.1.0"),
            Some("elastos:modules@0.1")
        );
        for other in [
            "elastos:ui/ui@0.1.0",
            "elastos:ui/other@0.2.0",
            "elastos:uix/ui@0.2.0",
            "elastos:bus/ui@2.0.0",
            "elastos:core/lifecycle@0.1.0",
            "elastos:ui/ui",
        ] {
            assert_eq!(holder(other), None, "{other}");
        }
    }
}
