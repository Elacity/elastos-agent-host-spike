#[test]
fn a_larger_payload_budget_keeps_the_manifest_limit() {
    let bytes =
        vec![b' '; elastos_common::capsule_manifest_file::MAX_CAPSULE_MANIFEST_BYTES as usize + 1];
    assert!(
        matches!(super::check_manifest(&bytes), Err(super::Refusal::ManifestInvalid(reason)) if reason == "capsule.json exceeds 64 MiB")
    );
}
