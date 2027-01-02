//! Canonical digests and import/export lists for modular WIT packages.
//!
//! Each entry pins one independently versioned package under
//! `elastos/wit/packages/`. Callers admit a component import or require an
//! export by pin id (`"elastos:core@0.1"`) against these compiled-in bytes.

use std::collections::BTreeMap;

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
    /// The same package as the test versions of 3.0 had it, where it was
    /// another one: see [`Form::Earlier`].
    pub earlier: Option<EarlierPackage>,
}

/// A package as the test versions of 3.0 had it.
#[derive(Debug, Clone, Copy)]
pub struct EarlierPackage {
    pub imports: &'static [&'static str],
    pub wit_bytes: &'static [u8],
}

/// In which of two forms an app speaks with Home. Rights and people became
/// handles before 3.0 was released, under the same names and versions. The
/// digests that an app names tell the forms apart.
///
/// Home's own apps speak the new one. The earlier form is here only until the
/// examples and the test programs have moved too. Then
/// `elastos/wit/packages-earlier`, this type and what asks for it go. No
/// released Home has it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    Handles,
    Earlier,
}

/// What a maker reads whose app names the earlier form.
pub const MADE_FOR_A_TEST_VERSION: &str = "this app was made for a test version of ElastOS 3.0, \
    and its interfaces have changed since. In its project run `elastos capsule renew`, then build \
    it again. What a person keeps in it stays";

/// The one form of all these packages. An app that mixes the two is refused: a
/// right would be a text in one of its interfaces and a handle in another.
pub fn form_of(pins: &BTreeMap<String, String>) -> Result<Form, String> {
    let mut found: Option<(Form, &str)> = None;
    for (id, digest) in pins {
        let package = pinned_wit_package(id)
            .ok_or_else(|| format!("wit_interfaces names unknown interface \"{id}\""))?;
        let named = |bytes: &[u8]| hex::encode(Sha256::digest(bytes)) == *digest;
        let form = match package.earlier {
            // The command set still takes a right and a person as texts.
            None if named(package.wit_bytes) && id == crate::command_set::PIN => Form::Earlier,
            // Without rights and people it says the same in both forms.
            None if named(package.wit_bytes) => continue,
            Some(_) if named(package.wit_bytes) => Form::Handles,
            Some(_) if earlier_wit_interface_sha256(id).as_ref() == Some(digest) => Form::Earlier,
            _ => {
                return Err(format!(
                    "wit_interfaces digest for \"{id}\" does not match the pinned package. In the app's project, run `elastos capsule renew`, then build it again"
                ))
            }
        };
        let (first, beside) = *found.get_or_insert((form, id));
        if first != form {
            return Err(format!(
                "\"{id}\" does not fit \"{beside}\": {MADE_FOR_A_TEST_VERSION}"
            ));
        }
    }
    Ok(found.map_or(Form::Handles, |(form, _)| form))
}

impl PinnedWitPackage {
    /// Where an app's project keeps this package, for example
    /// `wit/core-0.1/package.wit`.
    pub fn project_path(&self) -> String {
        let name = self.pin_id.trim_start_matches("elastos:");
        format!("wit/{}/package.wit", name.replace('@', "-"))
    }

    /// What an app of this form may import from the package.
    pub fn imports_in(&self, form: Form) -> &'static [&'static str] {
        match self.earlier {
            Some(earlier) if form == Form::Earlier => earlier.imports,
            _ => self.imports,
        }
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

/// The proof that a paid app asks Home for. A manifest names it only beside the
/// item that the app sells.
pub const ACCESS_WIT_PIN: &str = "elastos:access@0.1";

/// Why an app is refused that could ask for a proof and says not of what.
pub const ACCESS_PACKAGE_WITHOUT_ITEM: &str =
    "access_item_missing: wit_interfaces names elastos:access@0.1, and access names no item that the app sells";

/// The packages of an app that sells no item: not the one for the proof.
pub(crate) fn without_a_paid_item(pins: &BTreeMap<String, String>) -> Result<(), String> {
    match pins.contains_key(ACCESS_WIT_PIN) {
        true => Err(ACCESS_PACKAGE_WITHOUT_ITEM.to_string()),
        false => Ok(()),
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
            "handles",
            "providers",
            "clock",
            "random",
        ],
        exports: &["lifecycle"],
        wit_bytes: include_bytes!("../../../wit/packages/core-0.1/package.wit"),
        earlier: Some(EarlierPackage {
            imports: &[
                "types",
                "runtime",
                "identity",
                "capabilities",
                "providers",
                "clock",
                "random",
            ],
            wit_bytes: include_bytes!("../../../wit/packages-earlier/core-0.1/package.wit"),
        }),
    },
    PinnedWitPackage {
        pin_id: "elastos:ui@0.2",
        package_name: "elastos:ui@0.2.0",
        imports: &["ui"],
        exports: &[],
        wit_bytes: include_bytes!("../../../wit/packages/ui-0.2/package.wit"),
        earlier: Some(EarlierPackage {
            imports: &["ui"],
            wit_bytes: include_bytes!("../../../wit/packages-earlier/ui-0.2/package.wit"),
        }),
    },
    PinnedWitPackage {
        pin_id: "elastos:ui@0.3",
        package_name: "elastos:ui@0.3.0",
        imports: &[
            "types", "elements", "screen", "texts", "pictures", "files", "tasks", "home", "desk",
            "media",
        ],
        exports: &[],
        wit_bytes: include_bytes!("../../../wit/packages/ui-0.3/package.wit"),
        earlier: Some(EarlierPackage {
            imports: &[
                "types", "elements", "screen", "texts", "pictures", "files", "tasks", "home",
                "desk", "media",
            ],
            wit_bytes: include_bytes!("../../../wit/packages-earlier/ui-0.3/package.wit"),
        }),
    },
    PinnedWitPackage {
        pin_id: "elastos:modules@0.1",
        package_name: "elastos:modules@0.1.0",
        imports: &["modules"],
        exports: &[],
        wit_bytes: include_bytes!("../../../wit/packages/modules-0.1/package.wit"),
        earlier: None,
    },
    PinnedWitPackage {
        pin_id: "elastos:messaging@0.1",
        package_name: "elastos:messaging@0.1.0",
        imports: &["types", "inbox", "people"],
        exports: &[],
        wit_bytes: include_bytes!("../../../wit/packages/messaging-0.1/package.wit"),
        earlier: Some(EarlierPackage {
            imports: &["types", "inbox"],
            wit_bytes: include_bytes!("../../../wit/packages-earlier/messaging-0.1/package.wit"),
        }),
    },
    PinnedWitPackage {
        pin_id: "elastos:webspace@0.1",
        package_name: "elastos:webspace@0.1.0",
        imports: &["files"],
        exports: &[],
        wit_bytes: include_bytes!("../../../wit/packages/webspace-0.1/package.wit"),
        earlier: None,
    },
    PinnedWitPackage {
        pin_id: "elastos:carrier@0.1",
        package_name: "elastos:carrier@0.1.0",
        imports: &["call"],
        exports: &[],
        wit_bytes: include_bytes!("../../../wit/packages/carrier-0.1/package.wit"),
        earlier: None,
    },
    PinnedWitPackage {
        pin_id: ACCESS_WIT_PIN,
        package_name: "elastos:access@0.1.0",
        imports: &["proof"],
        exports: &[],
        wit_bytes: include_bytes!("../../../wit/packages/access-0.1/package.wit"),
        earlier: None,
    },
    PinnedWitPackage {
        pin_id: HOME_VIEW_PIN,
        package_name: "elastos:home-view@0.1.0",
        imports: &["desk"],
        exports: &[],
        wit_bytes: include_bytes!("../../../wit/packages/home-view-0.1/package.wit"),
        earlier: None,
    },
];

/// The package that only a view of Home may name.
pub const HOME_VIEW_PIN: &str = "elastos:home-view@0.1";

/// Lowercase hex SHA-256 of the pinned package bytes for `pin_id`, if known.
pub fn wit_interface_sha256(pin_id: &str) -> Option<String> {
    pinned_wit_package(pin_id).map(|pkg| hex::encode(Sha256::digest(pkg.wit_bytes)))
}

/// `wit_interfaces` of an app that uses these packages. An id that this build
/// does not know is left out, and the manifest's own check then says so.
pub fn named_interfaces(ids: &[&str]) -> BTreeMap<String, String> {
    let named = |id: &&str| Some((id.to_string(), wit_interface_sha256(id)?));
    ids.iter().filter_map(named).collect()
}

/// The same for a guest of a test that still speaks [`Form::Earlier`].
#[cfg(any(test, feature = "test-hooks"))]
pub fn earlier_interfaces(ids: &[&str]) -> BTreeMap<String, String> {
    let digest = |id: &str| earlier_wit_interface_sha256(id).or_else(|| wit_interface_sha256(id));
    let named = |id: &&str| Some((id.to_string(), digest(id)?));
    ids.iter().filter_map(named).collect()
}

/// The packages that an app with a screen and parts of its own names, as most
/// guests of the tests speak them.
#[cfg(any(test, feature = "test-hooks"))]
pub fn app_interfaces() -> BTreeMap<String, String> {
    earlier_interfaces(&["elastos:core@0.1", "elastos:ui@0.2", "elastos:modules@0.1"])
}

/// Makes a test's manifest name [`app_interfaces`] instead of a whole file.
#[cfg(any(test, feature = "test-hooks"))]
pub fn name_app_interfaces(manifest: &mut crate::CapsuleManifest) {
    manifest.bus_contract = None;
    manifest.wit_world_sha256 = None;
    manifest.wit_interfaces = app_interfaces();
}

/// The same for a manifest that is still JSON.
#[cfg(any(test, feature = "test-hooks"))]
pub fn name_app_interfaces_in(manifest: &mut serde_json::Value) {
    if let Some(keys) = manifest.as_object_mut() {
        keys.remove("bus_contract");
        keys.remove("wit_world_sha256");
        keys.insert("wit_interfaces".into(), serde_json::json!(app_interfaces()));
    }
}

/// The digest of the earlier form of this package, where it had another one.
pub fn earlier_wit_interface_sha256(pin_id: &str) -> Option<String> {
    let earlier = pinned_wit_package(pin_id)?.earlier?;
    Some(hex::encode(Sha256::digest(earlier.wit_bytes)))
}

/// Look up a pinned package row by pin id. The command set is one only while
/// it is on. It is not in the list above, so nothing that goes through the
/// list hands it out.
pub fn pinned_wit_package(pin_id: &str) -> Option<&'static PinnedWitPackage> {
    PINNED_WIT_PACKAGES
        .iter()
        .chain(crate::command_set::package())
        .find(|pkg| pkg.pin_id == pin_id)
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

    fn resolve_pinned_packages() -> (Resolve, [PackageId; 9]) {
        let core = pinned_wit_package("elastos:core@0.1").expect("core pin");
        let ui = pinned_wit_package("elastos:ui@0.2").expect("ui pin");
        let ui3 = pinned_wit_package("elastos:ui@0.3").expect("ui 0.3 pin");
        let modules = pinned_wit_package("elastos:modules@0.1").expect("modules pin");
        let messaging = pinned_wit_package("elastos:messaging@0.1").expect("messaging pin");
        let view = pinned_wit_package(HOME_VIEW_PIN).expect("home view pin");
        let access = pinned_wit_package("elastos:access@0.1").expect("access pin");
        let webspace = pinned_wit_package("elastos:webspace@0.1").expect("webspace pin");
        let carrier = pinned_wit_package("elastos:carrier@0.1").expect("carrier pin");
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
        let ui3_id = resolve
            .push_str(
                "elastos/wit/packages/ui-0.3/package.wit",
                wit_text(ui3.wit_bytes),
            )
            .expect("elastos:ui@0.3.0 resolves elastos:core/types@0.1.0");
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
            .expect("elastos:messaging@0.1.0 resolves elastos:core/handles@0.1.0");
        let webspace_id = resolve
            .push_str(
                "elastos/wit/packages/webspace-0.1/package.wit",
                wit_text(webspace.wit_bytes),
            )
            .expect("elastos:webspace@0.1.0 resolves elastos:core/handles@0.1.0");
        let carrier_id = resolve
            .push_str(
                "elastos/wit/packages/carrier-0.1/package.wit",
                wit_text(carrier.wit_bytes),
            )
            .expect("elastos:carrier@0.1.0 resolves elastos:core/handles@0.1.0");
        let view_id = resolve
            .push_str(
                "elastos/wit/packages/home-view-0.1/package.wit",
                wit_text(view.wit_bytes),
            )
            .expect("elastos:home-view@0.1.0 resolves elastos:core/types@0.1.0");
        let access_id = resolve
            .push_str(
                "elastos/wit/packages/access-0.1/package.wit",
                wit_text(access.wit_bytes),
            )
            .expect("elastos:access@0.1.0 parses");
        assert_eq!(resolve.packages.iter().count(), PINNED_WIT_PACKAGES.len());
        let ids = [
            core_id,
            ui_id,
            ui3_id,
            modules_id,
            messaging_id,
            access_id,
            webspace_id,
            carrier_id,
            view_id,
        ];
        (resolve, ids)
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
                "0debcb613a5885b67cdd6cfc38dc176b7322cad5d199e2d044089d5fb5bfe8b5",
            ),
            (
                "elastos:ui@0.2",
                "22a057ab77e0e97813e41d865f99f3220ae433ac1f3a804e09a9dc929f05c235",
            ),
            (
                "elastos:modules@0.1",
                "513b9e697283a1ee0cfbf210febb00de0278f545ec51d914059b458cd3f5c421",
            ),
            (
                "elastos:access@0.1",
                "def3f1dd9c8604801aebbc6d3b0863400f2538fb1c5a1c07b205b8e71aa66db7",
            ),
            (
                "elastos:messaging@0.1",
                "d8daf6edc36d5a8857219dc7215cb60ff59afa0847077095de6ae65218dd5fc6",
            ),
            (
                "elastos:carrier@0.1",
                "e2c8c216e56ff3dce86695f99cd88ad2931f350bd13f99fd6ffc5152a9b80184",
            ),
            (
                "elastos:webspace@0.1",
                "8bb5d1c9bb83288535ac9b81d45df59d54d3bece6ea0989f3c2875e4f4ddf5d0",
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
        let (
            resolve,
            [core_id, ui_id, ui3_id, modules_id, messaging_id, _, webspace_id, carrier_id, view_id],
        ) = resolve_pinned_packages();
        let ui = pinned_wit_package("elastos:ui@0.2").expect("ui pin");
        let text = wit_text(ui.wit_bytes);
        assert!(
            text.contains("use elastos:core/types@0.1.0.{bus-error};")
                && text.contains("use elastos:core/handles@0.1.0.{grant};"),
            "ui package must name core types and handles at 0.1.0"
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
        for (package, interface, type_name, owner) in [
            (ui_id, "ui", "bus-error", "types"),
            (ui_id, "ui", "grant", "handles"),
            (ui3_id, "screen", "bus-error", "types"),
            (ui3_id, "types", "grant", "handles"),
            (ui3_id, "files", "grant", "handles"),
            (ui3_id, "tasks", "invoke-request", "providers"),
            (modules_id, "modules", "bus-error", "types"),
            (messaging_id, "inbox", "grant", "handles"),
            (messaging_id, "types", "person", "handles"),
            (view_id, "desk", "bus-error", "types"),
            (webspace_id, "files", "bus-error", "types"),
            (webspace_id, "files", "grant", "handles"),
            (carrier_id, "call", "bus-error", "types"),
            (carrier_id, "call", "grant", "handles"),
            (carrier_id, "call", "person", "handles"),
        ] {
            assert_eq!(
                defining_interface(&resolve, package, interface, type_name),
                format!("elastos:core/{owner}@0.1.0"),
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
                "elastos/wit/packages/ui-0.3/package.wit",
                "elastos/wit/packages/modules-0.1/package.wit",
                "elastos/wit/packages/messaging-0.1/package.wit",
                "elastos/wit/packages/home-view-0.1/package.wit",
                "elastos/wit/packages/access-0.1/package.wit",
                "elastos/wit/packages/webspace-0.1/package.wit",
                "elastos/wit/packages/carrier-0.1/package.wit",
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
        assert_eq!(lines.len(), PINNED_WIT_PACKAGES.len(), "{text}");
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

    /// Tests cut these files at line ends. Git writes LF for them in every
    /// checkout, or leaves their bytes as they are.
    #[test]
    fn sources_that_tests_read_have_lf_in_every_checkout() {
        let output = Command::new("git")
            .args(["ls-files", "--eol", "--", "*.rs", "*.py", "*.sb", "*.sh"])
            .current_dir(repo_root())
            .output()
            .expect("git ls-files");
        assert!(
            output.status.success(),
            "git ls-files failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let text = String::from_utf8(output.stdout).expect("ls-files output is UTF-8");
        for kind in [".rs", ".py", ".sb", ".sh"] {
            assert!(text.lines().any(|line| line.ends_with(kind)), "no {kind}");
        }
        let other: Vec<&str> = text
            .lines()
            .filter(|line| !line.contains("attr/text eol=lf") && !line.contains("attr/-text"))
            .collect();
        assert!(other.is_empty(), "name them in .gitattributes: {other:#?}");
    }

    #[test]
    fn pinned_wit_package_lists_imports_and_exports() {
        let (
            resolve,
            [core_id, ui_id, ui3_id, modules_id, messaging_id, access_id, webspace_id, carrier_id, view_id],
        ) = resolve_pinned_packages();
        assert_pin_matches_package(&resolve, "elastos:core@0.1", core_id);
        assert_pin_matches_package(&resolve, "elastos:ui@0.2", ui_id);
        assert_pin_matches_package(&resolve, "elastos:ui@0.3", ui3_id);
        assert_pin_matches_package(&resolve, "elastos:modules@0.1", modules_id);
        assert_pin_matches_package(&resolve, "elastos:messaging@0.1", messaging_id);
        assert_pin_matches_package(&resolve, HOME_VIEW_PIN, view_id);
        assert_pin_matches_package(&resolve, "elastos:access@0.1", access_id);
        assert_pin_matches_package(&resolve, "elastos:webspace@0.1", webspace_id);
        assert_pin_matches_package(&resolve, "elastos:carrier@0.1", carrier_id);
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
                "elastos:ui@0.3" => "ui-0.3",
                "elastos:modules@0.1" => "modules-0.1",
                "elastos:messaging@0.1" => "messaging-0.1",
                HOME_VIEW_PIN => "home-view-0.1",
                "elastos:access@0.1" => "access-0.1",
                "elastos:webspace@0.1" => "webspace-0.1",
                "elastos:carrier@0.1" => "carrier-0.1",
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

    /// The digests of an app, with some of them in the earlier form.
    fn named(ids: &[&str], earlier: &[&str]) -> BTreeMap<String, String> {
        let digest = |id: &str| {
            let package = pinned_wit_package(id).unwrap();
            let bytes = match earlier.contains(&id) {
                true => package.earlier.unwrap().wit_bytes,
                false => package.wit_bytes,
            };
            hex::encode(Sha256::digest(bytes))
        };
        ids.iter().map(|id| (id.to_string(), digest(id))).collect()
    }

    #[test]
    fn the_digests_of_an_app_say_which_form_it_speaks() {
        const CORE: &str = "elastos:core@0.1";
        for other in ["elastos:ui@0.2", "elastos:ui@0.3", "elastos:messaging@0.1"] {
            let both = [CORE, other, "elastos:modules@0.1"];
            assert_eq!(form_of(&named(&both, &[])), Ok(Form::Handles));
            assert_eq!(form_of(&named(&both, &[CORE, other])), Ok(Form::Earlier));
            for one in [CORE, other] {
                let why = form_of(&named(&both, &[one])).unwrap_err();
                assert!(why.contains(MADE_FOR_A_TEST_VERSION), "{why}");
            }
        }
        // What names no right and no person is one file in both.
        for id in ["elastos:modules@0.1", HOME_VIEW_PIN, ACCESS_WIT_PIN] {
            assert_eq!(form_of(&named(&[CORE, id], &[])), Ok(Form::Handles));
            assert_eq!(form_of(&named(&[CORE, id], &[CORE])), Ok(Form::Earlier));
        }
        let mut wrong = named(&[CORE], &[]);
        wrong.insert(CORE.into(), "0".repeat(64));
        assert!(form_of(&wrong).unwrap_err().contains(CORE));
    }

    /// Every field and parameter of a package whose name speaks of a right or a
    /// person, with whether it is a text.
    fn rights_and_people(resolve: &Resolve, package: PackageId) -> Vec<(String, bool)> {
        fn is_text(resolve: &Resolve, ty: &Type) -> bool {
            match ty {
                Type::String => true,
                Type::Id(id) => match &resolve.types[*id].kind {
                    TypeDefKind::Type(inner)
                    | TypeDefKind::Option(inner)
                    | TypeDefKind::List(inner) => is_text(resolve, inner),
                    _ => false,
                },
                _ => false,
            }
        }
        let mut found = Vec::new();
        for id in resolve.packages[package].interfaces.values() {
            let interface = &resolve.interfaces[*id];
            let fields = interface.types.values().filter_map(|id| {
                let TypeDefKind::Record(record) = &resolve.types[*id].kind else {
                    return None;
                };
                Some(record.fields.iter().map(|field| (&field.name, field.ty)))
            });
            let params = interface.functions.values().flat_map(|it| &it.params);
            let params = params.map(|param| (&param.name, param.ty));
            for (name, ty) in fields.flatten().chain(params) {
                let words = ["grant", "on", "file", "to", "from", "sender", "person"];
                if words.contains(&name.as_str()) || name == "permission" {
                    found.push((name.clone(), is_text(resolve, &ty)));
                }
            }
        }
        found
    }

    /// An app can copy a text. So the agreed packages have none for a right or
    /// for a person, and the test finds one where the earlier form had it.
    #[test]
    fn no_agreed_package_takes_a_right_or_a_person_as_a_text() {
        let (resolve, ids) = resolve_pinned_packages();
        let all: Vec<_> = ids
            .iter()
            .flat_map(|id| {
                // Here `file` is the address of a file, beside the right to it.
                let files = resolve.packages[*id].name.name == "webspace";
                let found = rights_and_people(&resolve, *id).into_iter();
                found.filter(move |(name, _)| !(files && name == "file"))
            })
            .collect();
        for name in ["grant", "on", "file", "to", "sender", "permission"] {
            assert!(all.iter().any(|(known, _)| known == name), "no {name}");
        }
        assert!(all.iter().all(|(_, text)| !text), "{all:?}");

        let mut earlier = Resolve::default();
        let mut texts = |id: &str| {
            let package = pinned_wit_package(id).unwrap().earlier.unwrap();
            let id = earlier.push_str(id, wit_text(package.wit_bytes)).unwrap();
            let found = rights_and_people(&earlier, id);
            found.iter().any(|(_, text)| *text)
        };
        let forms = [
            "elastos:core@0.1",
            "elastos:ui@0.2",
            "elastos:messaging@0.1",
        ];
        assert_eq!(forms.map(&mut texts), [true; 3]);
    }

    #[test]
    fn a_package_holds_its_own_interfaces_only() {
        let holder = |interface: &str| {
            let mut rows = PINNED_WIT_PACKAGES.iter();
            rows.find(|pkg| pkg.holds(interface)).map(|pkg| pkg.pin_id)
        };
        assert_eq!(holder("elastos:ui/ui@0.2.0"), Some("elastos:ui@0.2"));
        assert_eq!(holder("elastos:ui/screen@0.3.0"), Some("elastos:ui@0.3"));
        assert_eq!(
            holder("elastos:modules/modules@0.1.0"),
            Some("elastos:modules@0.1")
        );
        for other in [
            "elastos:ui/ui@0.1.0",
            "elastos:ui/other@0.2.0",
            "elastos:ui/screen@0.2.0",
            "elastos:ui/ui@0.3.0",
            "elastos:uix/ui@0.2.0",
            "elastos:bus/ui@2.0.0",
            "elastos:core/lifecycle@0.1.0",
            "elastos:ui/ui",
        ] {
            assert_eq!(holder(other), None, "{other}");
        }
    }
}
