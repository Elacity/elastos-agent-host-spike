use super::*;

pub(super) fn sha(bytes: &[u8]) -> String {
    hex::encode(<sha2::Sha256 as sha2::Digest>::digest(bytes))
}

pub(super) fn fixture(rootfs: &[u8]) -> Vec<(String, Vec<u8>)> {
    fixture_for_platform(rootfs, &super::super::detect_platform())
}

pub(super) fn fixture_for_platform(rootfs: &[u8], platform: &str) -> Vec<(String, Vec<u8>)> {
    let target = guest_platform(platform).unwrap();
    let mut receipt = json!({
        "schema":"elastos.browser.vm-rootfs-build/v1", "ok":true, "target_platform":target,
        "inputs_sha256":"c".repeat(64),
        "recipe_options":{"target_platform":target, "rootfs_size":"8192M",
            "debian_suite":"bookworm", "debian_mirror":"https://deb.debian.org/debian",
            "cdp_timeout_ms":"20000"},
        "size":rootfs.len(), "sha256":sha(rootfs),
        "kernel":{"size":6,"sha256":sha(b"kernel")},
        "initrd":{"size":6,"sha256":sha(b"initrd")},
        "preflight":{"ok":true,"audio_default_ready":true,"missing":[],"manifest_errors":[],"script_errors":[],
            "manifest":{"schema":"elastos.browser.vm-target/v1","engine":"chromium_microvm","network_mode":"runtime_net_only","direct_network":false,"wallet_injection":false,"media_transport":"runtime_relay","display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm","control_transport":"vsock_relay","control_port":19092,"runtime_exit_transport":"vsock_relay","display_backend":"vm_selkies_gstreamer_webrtc"}}
    });
    for (group, names) in [
        (
            "required",
            "manifest init native_proxy runtime_relay guest_control_bridge control_service selkies_start node chromium xvfb python3 gst_inspect",
        ),
        (
            "optional_audio",
            "pipewire pipewire_pulse wireplumber pw_cli",
        ),
    ] {
        receipt["preflight"][group] = names
            .split_whitespace()
            .map(|name| (name.to_owned(), json!({"ok": true})))
            .collect::<serde_json::Map<_, _>>()
            .into();
    }
    vec![
        (RECEIPT.into(), serde_json::to_vec(&receipt).unwrap()),
        ("rootfs.ext4".into(), rootfs.into()),
        ("vmlinux".into(), b"kernel".to_vec()),
        ("initrd".into(), b"initrd".to_vec()),
    ]
}

pub(super) fn archive(files: &[(String, Vec<u8>)]) -> (Vec<u8>, PlatformInfo) {
    let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::fast(),
    ));
    for (name, bytes) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, format!("{NAME}/{name}"), &bytes[..])
            .unwrap();
    }
    let bytes = builder.into_inner().unwrap().finish().unwrap();
    let info = serde_json::from_value(json!({"install_path":INSTALL_PATH,"extract_path":NAME,"strategy":NAME,"release_path":"test/browser-image.tar.gz","checksum":format!("sha256:{}",sha(&bytes)),"size":bytes.len()})).unwrap();
    (bytes, info)
}

#[cfg(test)]
pub(crate) fn install_signed_browser_vm_image_fixture(data: &Path) {
    let (info, platform) = install_signed_browser_vm_image_files(data);
    verify_installed(data, &info, &platform).unwrap();
}

pub(crate) fn install_signed_browser_vm_image_files(data: &Path) -> (PlatformInfo, String) {
    let rootfs = b"signed-image";
    let (archive, mut info) = archive(&fixture(rootfs));
    info.cid = Some(super::super::catalog_head_cid(&archive).unwrap());
    info.extra.insert(
        "vm_image".into(),
        json!({
            "path":"rootfs.ext4", "size":rootfs.len(), "sha256":sha(rootfs),
            "image_cid":super::super::catalog_head_cid(rootfs).unwrap(),
            "kernel":{"path":"vmlinux","size":6,"sha256":sha(b"kernel")},
            "initrd":{"path":"initrd","size":6,"sha256":sha(b"initrd")}
        }),
    );
    let platform = super::super::detect_platform();
    let manifest_path = data.join("components.json");
    let mut components: Value = if manifest_path.exists() {
        serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap()
    } else {
        json!({"external":{},"profiles":{}})
    };
    components["external"][NAME] = json!({
        "install_path":INSTALL_PATH,"platforms":{(platform.clone()):info}
    });
    fs::write(&manifest_path, serde_json::to_vec(&components).unwrap()).unwrap();
    let record_key = ed25519_dalek::SigningKey::from_bytes(&[0x71; 32]);
    // Every complete row of this platform has its signed record, as in a release.
    let mut records = Vec::new();
    for (name, component) in components["external"].as_object().unwrap() {
        let row = &component["platforms"][platform.as_str()];
        let (Some(checksum), Some(cid)) = (row["checksum"].as_str(), row["cid"].as_str()) else {
            continue;
        };
        records.push(crate::capsule_record::signed_record_v2(
            &record_key,
            json!({
                "schema": "elastos.capsule.record/v2",
                "name": name,
                "platform": platform.clone(),
                "capsule_version": serde_json::Value::Null,
                "sha256": checksum.strip_prefix("sha256:").unwrap(),
                "size": row["size"],
                "cid": cid,
                "bundle_cid": cid,
                "release_path": row["release_path"],
                "signer_did": crate::crypto::encode_signing_key_did(&record_key),
            }),
        ));
    }
    crate::installed_release::sign_recorded_test_install(
        data,
        Some(crate::capsule_record::record_release_fields(
            &record_key,
            records,
        )),
    );
    install_archive(data, &archive, &info, &platform).unwrap();
    (info, platform)
}

/// Drops the admission `install_archive` stored in this process.
///
/// The joined gateways then admit the installed files themselves.
#[cfg(all(
    feature = "browser-vm-joined-launch",
    target_os = "macos",
    target_arch = "aarch64"
))]
pub(crate) fn discard_process_admission_cache() {
    super::verified_sets()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .clear();
}
