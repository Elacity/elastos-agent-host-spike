//! Runtime-owned rule text for each approved provider right.
//!
//! A provider manifest names a right by id, and `CapsuleManifest::validate`
//! caps that id to the approved list. The list caps names, not authority: a
//! manifest that names `storage` could still declare
//! `(allow file-read* file-write* (subpath "/"))` and pass validation. This
//! module holds the Runtime's own template for each approved id, so the rule
//! text has exactly one owner.
//!
//! `check_rights_against_runtime_templates` is the spawn gate. A provider gets
//! only the rights it declares: an empty list is refused, except for the worker,
//! whose whole grant is empty. The list must be the Runtime grant for that
//! Runtime provider id, read from `rights_table::RIGHTS`, or a subset of it.
//! Each declared right's rules must equal the template, and the dictionary
//! row must equal that same template in rule text and `linux_syscalls`. The
//! value returned is `AdmittedRights`: its rows are the Runtime table's rows,
//! and only this module can construct it. `os_entry::start_provider` is the
//! caller. The server does not call it yet.
//!
//! The templates are byte-for-byte the rules in the committed provider
//! manifests. Comparison normalises whitespace only; rule order and rule count
//! stay meaningful, and template text carries no `;` comments, so a declared
//! rule with a comment is refused.
//!
//! The template match is the binding. The helper manifest is compiled into the
//! signed Runtime binary. This gate does not check a second signature on those
//! bytes. A declared rule that is not the template is refused.

use super::rights_table::{self, RuntimeProviderId};
use elastos_common::ProviderAuthority;

/// The Runtime's approved rule text for one right id.
pub(crate) fn approved_right_template(id: &str) -> Option<&'static [&'static str]> {
    rights_table::RIGHTS
        .iter()
        .find(|row| row.id == id)
        .map(|row| row.rules)
}

/// Normalise a rule to its comparison form: whitespace runs collapse to one
/// space, trimmed at both ends. `;` is ordinary text here, and no template
/// carries a comment, so a commented rule never matches its template.
fn normalised(rule: &str) -> Vec<String> {
    rule.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .split(' ')
        .filter(|token| !token.is_empty())
        .map(str::to_string)
        .collect()
}

fn rules_match(declared: &[impl AsRef<str>], template: &[&str]) -> bool {
    declared.len() == template.len()
        && declared
            .iter()
            .zip(template)
            .all(|(rule, approved)| normalised(rule.as_ref()) == normalised(approved))
}

fn provider_label(provider: RuntimeProviderId) -> &'static str {
    match provider {
        RuntimeProviderId::Did => "did-provider",
        RuntimeProviderId::BundleProvider => "bundle-provider",
        RuntimeProviderId::Wallet => "wallet-provider",
        RuntimeProviderId::Model => "model-provider",
        RuntimeProviderId::Localhost => "localhost-provider",
        RuntimeProviderId::Object => "object-provider",
        RuntimeProviderId::Chain => "chain-provider",
        RuntimeProviderId::Worker => "elastos-component-worker",
    }
}

/// Rows the gate admitted from `rights_table::RIGHTS`.
///
/// The list is private. `from_table` is the only constructor, and it is private
/// to this module, so a sibling can receive the value and cannot build one.
pub(super) struct AdmittedRights {
    rows: Vec<&'static rights_table::RightRow>,
}

impl AdmittedRights {
    fn from_table(rows: Vec<&'static rights_table::RightRow>) -> Self {
        AdmittedRights { rows }
    }

    pub(super) fn rows(&self) -> &[&'static rights_table::RightRow] {
        &self.rows
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))]
    pub(super) fn admits(&self, id: &str) -> bool {
        self.rows.iter().any(|row| row.id == id)
    }
}

/// An authority that declares every right of `provider`'s Runtime grant, each
/// with its template rules.
#[cfg(test)]
pub(super) fn declared_runtime_grant(provider: RuntimeProviderId) -> ProviderAuthority {
    let rights: Vec<_> = rights_table::for_provider(provider)
        .iter()
        .map(|row| serde_json::json!({ "id": row.id, "rules": row.rules }))
        .collect();
    serde_json::from_value(serde_json::json!({
        "reason": "runtime grant",
        "capabilities": [],
        "audit_events": [],
        "rights": rights
    }))
    .expect("declared grant authority")
}

/// The provider's Runtime grant. Tests that build a plan use this path.
#[cfg(test)]
pub(super) fn admit_runtime_grant(provider: RuntimeProviderId) -> AdmittedRights {
    let authority = declared_runtime_grant(provider);
    check_rights_against_runtime_templates(provider, &authority, rights_table::RIGHTS)
        .expect("the Runtime grant admits")
}

/// A file as it was at pin d0dd5693. The bytes stand in the tree, so the tests need no
/// history, and a changed byte fails here. `confine-tables.txt` holds the tables of the
/// wallet provider's `tests/confine.rs`; `wallet-tests-tree.txt` holds file names.
#[cfg(test)]
#[rustfmt::skip]
pub(super) fn pinned(name: &str) -> String {
    use sha2::Digest as _;
    let digest = match name {
        "confine-tables.txt" => "ebdadcc79da0194a01f8575b38038ee1d19e7fb4bf4e4961bb5c798fd32a424a",
        "did-confine.sb" => "79ec0289fc1a886aa5231586b007d17382b37648b24e64844376827268b84950",
        "did-declared-rights.json" => "821ddf4a2fcdadb9705e74ad0135d063709cceb7fbc3c22fa47369aff7c034d8",
        "model-confine.sb" => "399d0dc9d6381555c0f132d339146aed1420cc6d0395ba0ba475801b9a34bb17",
        "model-declared-rights.json" => "f885e891934e37b3a5483ebd0902dfe32dddedd284d9357329ff9703e445a3e9",
        "model-seccomp-aarch64.golden" => "212fbd71f67a1ded91fc388f339d1dae8f85e11905451325e342469a362f4e76",
        "model-seccomp-x86_64.golden" => "4632a06c9211904b838b63867c8ec35852d9eeb3bcf0cb475713a826d8083fee",
        "wallet-confine.sb" => "fbac35b5ec505eca4f80963b81783273377dc019c4719aab5957346e4dd64d4b",
        "wallet-declared-rights.json" => "2d2d99a1926ce1a9cd41591ca414bfd16a4c1ff1cabbdda9429f5e3926168fc9",
        "wallet-tests-tree.txt" => "23be2232026ebd5f6059eb4bf42ea8b96c60b1d8b00f6f9a06f48e96bc485c07",
        _ => panic!("{name} is not a file of pin d0dd5693"),
    };
    let path = format!("{}/tests/fixtures/pin-d0dd5693/{name}", env!("CARGO_MANIFEST_DIR"));
    let bytes = std::fs::read(&path).unwrap_or_else(|err| panic!("{path}: {err}"));
    assert_eq!(hex::encode(sha2::Sha256::digest(&bytes)), digest, "{path} is not the file of the pin");
    String::from_utf8(bytes).unwrap_or_else(|err| panic!("{path}: {err}"))
}

/// The committed capsule authority, through the same gate `start_provider` uses.
#[cfg(test)]
#[rustfmt::skip]
pub(super) fn admit_committed(provider: RuntimeProviderId) -> AdmittedRights {
    let name = match provider { RuntimeProviderId::BundleProvider => "bundle-provider", RuntimeProviderId::Did => "did-provider", RuntimeProviderId::Wallet => "wallet-provider", RuntimeProviderId::Model => "model-provider", RuntimeProviderId::Localhost => "localhost-provider", RuntimeProviderId::Object => "object-provider", RuntimeProviderId::Chain => "chain-provider", RuntimeProviderId::Worker => return admit_runtime_grant(provider) };
    let root = if name == "localhost-provider" { "../../capsules" } else { "../../../capsules" }; // localhost-provider lives in elastos/capsules
    let path = format!("{}/{root}/{name}/capsule.json", env!("CARGO_MANIFEST_DIR"));
    let json = std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("{path}: {err}"));
    let manifest: elastos_common::CapsuleManifest = serde_json::from_str(&json).unwrap_or_else(|err| panic!("{path}: {err}"));
    let authority = manifest.authority.unwrap_or_else(|| panic!("{path}: provider authority is missing"));
    check_rights_against_runtime_templates(provider, &authority, rights_table::RIGHTS).unwrap_or_else(|err| panic!("{name} committed authority: {err}"))
}

/// Resolve declared rights to the rows the OS entry installs.
///
/// An empty list is refused and names the provider; only the worker, whose
/// grant is empty, starts with none. A list must be the grant or a subset. The
/// declared rules and the dictionary row's rules must equal the template, and
/// the dictionary row's `linux_syscalls` must equal the template's. The
/// returned rows are those template rows. The check finishes before a process
/// is created.
pub(super) fn check_rights_against_runtime_templates(
    provider: RuntimeProviderId,
    authority: &ProviderAuthority,
    dictionary: &[rights_table::RightRow],
) -> Result<AdmittedRights, String> {
    if matches!(provider, RuntimeProviderId::BundleProvider)
        && !authority
            .rights
            .iter()
            .any(|right| right.id == "bound-executable")
    {
        return Err("bundle provider requires explicit bound-executable authority".into());
    }
    if authority.rights.is_empty() && !provider.rights().is_empty() {
        return Err(format!(
            "provider start is refused: {} declares no rights, and the Runtime grants only declared rights",
            provider_label(provider)
        ));
    }
    let mut admitted = Vec::with_capacity(authority.rights.len());
    for (index, right) in authority.rights.iter().enumerate() {
        if authority.rights[..index]
            .iter()
            .any(|earlier| earlier.id == right.id)
        {
            return Err(format!(
                "provider authority right \"{}\" is declared more than once",
                right.id
            ));
        }
        let Some(row) = dictionary.iter().find(|row| row.id == right.id) else {
            return Err(format!(
                "provider authority right \"{}\" is not an approved right id",
                right.id
            ));
        };
        if !provider.rights().contains(&right.id.as_str()) {
            return Err(format!(
                "provider right \"{}\" is not in the {} Runtime grant",
                right.id,
                provider_label(provider)
            ));
        }
        let Some(template_rules) = approved_right_template(&right.id) else {
            return Err(format!(
                "provider authority right \"{}\" is not an approved right id",
                right.id
            ));
        };
        let template = rights_table::RIGHTS
            .iter()
            .find(|item| item.id == right.id)
            .expect("approved template text is a Runtime table row");
        if !rules_match(&right.rules, template_rules) {
            return Err(format!(
                "provider right \"{}\" rule text differs from the Runtime template",
                right.id
            ));
        }
        if !rules_match(row.rules, template.rules) {
            return Err(format!(
                "provider right \"{}\" is not the Runtime table row",
                right.id
            ));
        }
        if row.linux_syscalls != template.linux_syscalls {
            return Err(format!(
                "provider right \"{}\" linux syscalls differ from the Runtime template",
                right.id
            ));
        }
        admitted.push(template);
    }
    Ok(AdmittedRights::from_table(admitted))
}

/// The signed engine row is independent of the provider's grant. Absence refuses
/// the engine before a plan or child exists; provider admission stays unchanged.
pub(super) fn admit_engine(authority: &ProviderAuthority) -> Result<AdmittedRights, String> {
    admit_engine_from_table(authority, rights_table::ENGINE_RIGHTS)
}

fn admit_engine_from_table(
    authority: &ProviderAuthority,
    dictionary: &[rights_table::RightRow],
) -> Result<AdmittedRights, String> {
    if authority.engine_rights.is_empty() {
        return Err("engine start refused: signed engine right is missing".into());
    }
    for right in &authority.engine_rights {
        if right.id != "engine" {
            return Err(format!(
                "engine start refused: engine_rights id \"{}\" is not approved for the engine",
                right.id
            ));
        }
    }
    if authority.engine_rights.len() != 1 {
        return Err("engine start refused: signed engine right is declared more than once".into());
    }
    let template = rights_table::ENGINE_RIGHTS
        .iter()
        .find(|row| row.id == "engine")
        .ok_or("engine start refused: Runtime engine template is missing")?;
    let row = dictionary
        .iter()
        .find(|row| row.id == "engine")
        .ok_or("engine start refused: Runtime engine row is missing")?;
    if !rules_match(&authority.engine_rights[0].rules, template.rules)
        || !rules_match(row.rules, template.rules)
        || authority.engine_rights[0].rules != template.rules
        || row.rules != template.rules
    {
        return Err(
            "engine start refused: engine rule text differs from the Runtime template".into(),
        );
    }
    if row.linux_syscalls != template.linux_syscalls {
        return Err(
            "engine start refused: engine linux_syscalls differ from the Runtime template".into(),
        );
    }
    Ok(AdmittedRights::from_table(vec![template]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use elastos_common::CapsuleManifest;

    #[test]
    fn engine_row_is_explicit_and_provider_grants_stay_separate() {
        assert!(approved_right_template("engine").is_none());
        let mut authority = committed_authority("model");
        let admitted = admit_engine(&authority).unwrap();
        assert_eq!(admitted.rows().len(), 1);
        assert!(std::ptr::eq(
            admitted.rows()[0],
            rights_table::ENGINE_RIGHTS
                .iter()
                .find(|row| row.id == "engine")
                .unwrap()
        ));
        assert_eq!(authority.rights.len(), 3);
        authority.engine_rights.clear();
        assert_eq!(
            admit_engine(&authority).err().unwrap(),
            "engine start refused: signed engine right is missing"
        );
        assert_eq!(
            row_ids(RuntimeProviderId::Model, &authority, rights_table::RIGHTS).unwrap(),
            ["storage", "bound-executable", "model-gpu"]
        );
    }

    #[test]
    fn engine_changed_rule_byte_unknown_id_and_duplicate_are_named_refusals() {
        let authority = committed_authority("model");
        let mut changed = authority.clone();
        changed.engine_rights[0].rules[0] =
            changed.engine_rights[0].rules[0].replace("process-exec", "process-exeX");
        assert!(admit_engine(&changed)
            .err()
            .unwrap()
            .contains("engine rule text"));
        let mut whitespace = authority.clone();
        whitespace.engine_rights[0].rules[0].push(' ');
        assert!(admit_engine(&whitespace)
            .err()
            .unwrap()
            .contains("engine rule text"));
        let mut unknown = authority.clone();
        unknown.engine_rights[0].id = "foreign-engine".into();
        let error = admit_engine(&unknown).err().unwrap();
        assert!(
            error.contains("engine") && error.contains("foreign-engine"),
            "{error}"
        );
        let mut duplicate = authority.clone();
        duplicate
            .engine_rights
            .push(authority.engine_rights[0].clone());
        assert!(admit_engine(&duplicate)
            .err()
            .unwrap()
            .contains("engine right is declared more than once"));
        let mut misplaced = authority;
        misplaced.rights.push(misplaced.engine_rights[0].clone());
        assert!(
            row_ids(RuntimeProviderId::Model, &misplaced, rights_table::RIGHTS)
                .unwrap_err()
                .contains("engine\" is not an approved right id")
        );
    }

    #[test]
    fn engine_dictionary_missing_rule_byte_and_syscall_byte_are_refused() {
        let authority = committed_authority("model");
        let mut missing = rights_table::ENGINE_RIGHTS.to_vec();
        missing.retain(|row| row.id != "engine");
        assert!(admit_engine_from_table(&authority, &missing)
            .err()
            .unwrap()
            .contains("Runtime engine row is missing"));
        let mut rule = rights_table::ENGINE_RIGHTS.to_vec();
        rule.iter_mut()
            .find(|row| row.id == "engine")
            .unwrap()
            .rules = &["(allow process-exeX)"];
        assert!(admit_engine_from_table(&authority, &rule)
            .err()
            .unwrap()
            .contains("engine rule text"));
        let mut syscalls = rights_table::ENGINE_RIGHTS.to_vec();
        syscalls.iter_mut().find(|row| row.id == "engine").unwrap().linux_syscalls = "execvX execveat openat2 openat read pread64 fstat newfstatat getdents64 bind listen accept4";
        assert!(admit_engine_from_table(&authority, &syscalls)
            .err()
            .unwrap()
            .contains("engine linux_syscalls"));
    }

    fn bundle_gate(authority: &ProviderAuthority) -> Result<AdmittedRights, String> {
        check_rights_against_runtime_templates(
            RuntimeProviderId::BundleProvider,
            authority,
            rights_table::RIGHTS,
        )
    }
    #[test]
    fn bundle_provider_key_is_runtime_owned() {
        assert!(matches!(
            RuntimeProviderId::from_component_key("bundle-provider"),
            Some(RuntimeProviderId::BundleProvider)
        ));
    }
    #[test]
    fn bundle_provider_requires_exec_and_grants_only_explicit_storage() {
        let mut authority = did_authority();
        authority.rights.clear();
        assert!(bundle_gate(&authority)
            .err()
            .unwrap()
            .contains("explicit bound-executable"));
        authority = did_authority();
        authority.rights.retain(|right| right.id == "storage");
        assert!(bundle_gate(&authority).is_err());
        authority = did_authority();
        authority
            .rights
            .retain(|right| right.id == "bound-executable");
        assert_eq!(
            bundle_gate(&authority)
                .unwrap()
                .rows()
                .iter()
                .map(|row| row.id)
                .collect::<Vec<_>>(),
            ["bound-executable"]
        );
    }
    #[test]
    fn bundle_provider_has_did_floor_and_refuses_gpu() {
        assert_eq!(
            RuntimeProviderId::BundleProvider.measured_syscalls(),
            RuntimeProviderId::Did.measured_syscalls()
        );
        let mut model = committed_authority("model");
        assert!(bundle_gate(&model).is_err());
        model.rights.retain(|right| right.id != "model-gpu");
        assert!(bundle_gate(&model).is_ok());
    }

    fn gate(authority: &ProviderAuthority) -> Result<(), String> {
        check_rights_against_runtime_templates(
            RuntimeProviderId::Did,
            authority,
            rights_table::RIGHTS,
        )
        .map(|_| ())
    }

    fn committed_authority(name: &str) -> ProviderAuthority {
        let path = format!(
            "{}/../../../capsules/{name}-provider/capsule.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let json = std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("{path}: {err}"));
        let manifest: CapsuleManifest =
            serde_json::from_str(&json).unwrap_or_else(|err| panic!("{path}: {err}"));
        manifest
            .authority
            .unwrap_or_else(|| panic!("{path}: provider authority is missing"))
    }

    fn did_authority() -> ProviderAuthority {
        committed_authority("did")
    }

    fn storage_rules(authority: &ProviderAuthority) -> Vec<String> {
        authority
            .rights
            .iter()
            .find(|right| right.id == "storage")
            .unwrap()
            .rules
            .clone()
    }

    fn rules_mut<'a>(authority: &'a mut ProviderAuthority, id: &str) -> &'a mut Vec<String> {
        authority
            .rights
            .iter_mut()
            .find(|right| right.id == id)
            .map(|right| &mut right.rules)
            .unwrap_or_else(|| panic!("provider right \"{id}\" is missing"))
    }

    #[test]
    fn committed_provider_manifests_match_runtime_templates() {
        for (name, provider) in [
            ("did", RuntimeProviderId::Did),
            ("wallet", RuntimeProviderId::Wallet),
            ("model", RuntimeProviderId::Model),
        ] {
            let authority = committed_authority(name);
            check_rights_against_runtime_templates(provider, &authority, rights_table::RIGHTS)
                .unwrap_or_else(|err| panic!("{name}-provider: {err}"));
        }
    }

    #[test]
    fn widened_storage_rule_is_refused() {
        let mut authority = did_authority();
        let template = approved_right_template("storage").unwrap();
        let mut rules = vec![r#"(allow file-read* file-write* (subpath "/"))"#.to_string()];
        rules.push(template[1].to_string());
        *rules_mut(&mut authority, "storage") = rules;
        assert_eq!(
            gate(&authority),
            Err(
                "provider right \"storage\" rule text differs from the Runtime template"
                    .to_string()
            )
        );
    }

    #[test]
    fn swapped_storage_rules_are_refused() {
        let mut authority = did_authority();
        let mut rules = storage_rules(&authority);
        rules.swap(0, 1);
        *rules_mut(&mut authority, "storage") = rules;
        assert_eq!(
            gate(&authority),
            Err(
                "provider right \"storage\" rule text differs from the Runtime template"
                    .to_string()
            )
        );
    }

    #[test]
    fn whitespace_still_matches() {
        let mut authority = did_authority();
        let template = approved_right_template("storage").unwrap();
        *rules_mut(&mut authority, "storage") = vec![
            "  (allow\n file-read*    (literal   (param \"STORAGE_PARENT\")))".to_string(),
            "(allow file-read* file-write*\n (subpath (param \"STORAGE_ROOT\")))\t".to_string(),
        ];
        assert_eq!(template.len(), 2);
        gate(&authority).unwrap();
    }

    #[test]
    fn semicolon_smuggled_rule_is_refused() {
        let mut authority = did_authority();
        let smuggled = "  (allow process-exec (literal (param \"PROVIDER_EXECUTABLE\"))) ;x\n\
                        (allow process-exec (subpath \"/\"))";
        *rules_mut(&mut authority, "bound-executable") = vec![smuggled.to_string()];
        assert_eq!(
            gate(&authority),
            Err(
                "provider right \"bound-executable\" rule text differs from the Runtime template"
                    .to_string()
            )
        );
    }

    #[test]
    fn widened_bound_executable_rule_is_refused() {
        let mut authority = did_authority();
        *rules_mut(&mut authority, "bound-executable") =
            vec![r#"(allow process-exec (subpath "/"))"#.to_string()];
        assert_eq!(
            gate(&authority),
            Err(
                "provider right \"bound-executable\" rule text differs from the Runtime template"
                    .to_string()
            )
        );
    }

    #[test]
    fn unknown_right_id_is_refused() {
        let mut value = serde_json::json!({"reason": "unknown right", "capabilities": [], "audit_events": [], "rights": []});
        value["rights"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"id": "network", "rules": ["(allow network*)"]}));
        let authority: ProviderAuthority = serde_json::from_value(value).unwrap();
        assert_eq!(
            gate(&authority),
            Err("provider authority right \"network\" is not an approved right id".to_string())
        );
    }

    fn row_ids(
        provider: RuntimeProviderId,
        authority: &ProviderAuthority,
        dictionary: &[rights_table::RightRow],
    ) -> Result<Vec<&'static str>, String> {
        check_rights_against_runtime_templates(provider, authority, dictionary)
            .map(|admitted| admitted.rows().iter().map(|row| row.id).collect())
    }

    fn with_extra_dictionary_id() -> Vec<rights_table::RightRow> {
        let mut dictionary = rights_table::RIGHTS.to_vec();
        dictionary.push(rights_table::RightRow {
            id: "future-only",
            rules: &["(allow file-read*)"],
            linux_syscalls: "",
        });
        dictionary
    }

    #[test]
    fn a_provider_gets_only_the_rights_it_declares() {
        let dictionary = with_extra_dictionary_id();
        for provider in [
            RuntimeProviderId::Did,
            RuntimeProviderId::Wallet,
            RuntimeProviderId::Model,
            RuntimeProviderId::Localhost,
            RuntimeProviderId::Object,
            RuntimeProviderId::Chain,
        ] {
            let mut authority = declared_runtime_grant(provider);
            assert_eq!(
                row_ids(provider, &authority, &dictionary).unwrap(),
                provider.rights().to_vec()
            );
            authority.rights.clear();
            assert_eq!(
                row_ids(provider, &authority, &dictionary),
                Err(format!(
                    "provider start is refused: {} declares no rights, and the Runtime grants only declared rights",
                    provider_label(provider)
                ))
            );
        }
        let worker = declared_runtime_grant(RuntimeProviderId::Worker);
        assert!(worker.rights.is_empty());
        assert!(row_ids(RuntimeProviderId::Worker, &worker, &dictionary)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn narrower_equal_and_wider_than_the_grant() {
        let mut narrower = did_authority();
        narrower.rights.retain(|right| right.id == "storage");
        assert_eq!(
            row_ids(RuntimeProviderId::Did, &narrower, rights_table::RIGHTS).unwrap(),
            vec!["storage"]
        );
        assert_eq!(
            row_ids(
                RuntimeProviderId::Did,
                &did_authority(),
                rights_table::RIGHTS
            )
            .unwrap(),
            RuntimeProviderId::Did.rights().to_vec()
        );
        let dictionary = with_extra_dictionary_id();
        let mut wider = serde_json::to_value(did_authority()).unwrap();
        wider["rights"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "id": "future-only",
                "rules": ["(allow file-read*)"]
            }));
        let wider: ProviderAuthority = serde_json::from_value(wider).unwrap();
        assert_eq!(
            row_ids(RuntimeProviderId::Did, &wider, &dictionary),
            Err(
                "provider right \"future-only\" is not in the did-provider Runtime grant"
                    .to_string()
            )
        );
    }

    #[test]
    fn dictionary_only_id_is_refused() {
        let dictionary = with_extra_dictionary_id();
        let mut value = serde_json::to_value(did_authority()).unwrap();
        value["rights"] = serde_json::json!([{
            "id": "future-only",
            "rules": ["(allow file-read*)"]
        }]);
        let authority: ProviderAuthority = serde_json::from_value(value).unwrap();
        assert_eq!(
            row_ids(RuntimeProviderId::Did, &authority, &dictionary),
            Err(
                "provider right \"future-only\" is not in the did-provider Runtime grant"
                    .to_string()
            )
        );
        assert_eq!(
            row_ids(RuntimeProviderId::Wallet, &authority, &dictionary),
            Err(
                "provider right \"future-only\" is not in the wallet-provider Runtime grant"
                    .to_string()
            )
        );
    }

    #[test]
    fn admitted_rows_are_the_runtime_table_rows() {
        let dictionary = rights_table::RIGHTS.to_vec();
        let admitted = check_rights_against_runtime_templates(
            RuntimeProviderId::Did,
            &did_authority(),
            &dictionary,
        )
        .unwrap();
        for row in admitted.rows() {
            assert!(
                rights_table::RIGHTS
                    .iter()
                    .any(|template| std::ptr::eq(*row, template)),
                "admitted {} must be the Runtime table row, not the caller's copy",
                row.id
            );
        }
        assert_eq!(
            admitted.rows().len(),
            RuntimeProviderId::Did.rights().len(),
            "every declared right is admitted"
        );
    }

    #[test]
    fn widened_linux_syscalls_are_refused() {
        let mut dictionary = rights_table::RIGHTS.to_vec();
        let storage = dictionary
            .iter_mut()
            .find(|row| row.id == "storage")
            .unwrap();
        storage.linux_syscalls = "socket";
        assert_eq!(
            check_rights_against_runtime_templates(
                RuntimeProviderId::Did,
                &did_authority(),
                &dictionary
            )
            .map(|_| ()),
            Err(
                "provider right \"storage\" linux syscalls differ from the Runtime template"
                    .to_string()
            )
        );
    }

    #[test]
    fn only_rights_constructs_admitted_rights() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut struct_literals = Vec::new();
        let mut constructors = Vec::new();
        let mut stack = vec![root];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().and_then(|ext| ext.to_str()) != Some("rs") {
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap();
                if text.contains("AdmittedRights { rows") {
                    struct_literals.push(path.clone());
                }
                if text.contains("fn from_table") {
                    constructors.push(path);
                }
            }
        }
        let rights =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/provider/rights.rs");
        struct_literals.sort();
        constructors.sort();
        assert_eq!(struct_literals, vec![rights.clone()]);
        assert_eq!(constructors, vec![rights.clone()]);
        let source = std::fs::read_to_string(&rights).unwrap();
        let production = source.split("#[cfg(test)]").next().unwrap();
        assert_eq!(production.matches("AdmittedRights { rows").count(), 1);
        assert_eq!(production.matches("fn from_table").count(), 1);
        assert!(!production.contains("pub fn from_table"));
        assert!(!production.contains("pub(super) fn from_table"));
        assert!(!production.contains("pub(crate) fn from_table"));
        let start = production.find("struct AdmittedRights").unwrap();
        let open = production[start..].find('{').unwrap() + start;
        let close = production[open..].find('}').unwrap() + open;
        let body = &production[open + 1..close];
        assert!(!body.contains("pub"), "AdmittedRights fields stay private");
    }

    #[test]
    fn duplicate_declared_right_is_refused() {
        let mut authority = did_authority();
        let storage = authority
            .rights
            .iter()
            .find(|right| right.id == "storage")
            .unwrap()
            .clone();
        authority.rights.push(storage);
        assert_eq!(
            gate(&authority),
            Err("provider authority right \"storage\" is declared more than once".to_string())
        );
    }
}
