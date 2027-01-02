//! Runs the built `photo-viewer.component.wasm` in `ComponentProvider`, the
//! Runtime's own Component runner (`elastos-compute/src/providers/component.rs`),
//! with a fake Runtime bridge behind the Bus hostcall. The bridge, the run,
//! the admission check and the fuel runner are the capsule kit's
//! (`examples/capsule-kit/v1-host-test`), shared with the documents viewer.
//!
//! Build the component first: `../build.sh`.

use std::path::{Path, PathBuf};

use capsule_v1_host_test::{core_imports_for, validate_component_imports_for_manifest, Bridge};
use elastos_common::CapsuleManifest;
use serde_json::{json, Value};

const ALBUM: &str = "localhost://Users/self/.AppData/App/photo-viewer/album.json";
const PLAYLIST: &str = "localhost://Users/self/.AppData/App/photo-viewer/playlist.json";
const A: &str = "localhost://Users/self/Pictures/a.png";
const B: &str = "localhost://Users/self/Pictures/b.jpg";
const C: &str = "localhost://Users/self/Pictures/c.webp";
const MAX_OBJECT_BYTES: usize = 16 * 1024 * 1024;
const MAX_ALBUM_BYTES: usize = 16 * 1024;
const MAX_ALBUM_ITEMS: usize = 64;
const MAX_JPEG_SEGMENTS: usize = 32;
const HEADER_BYTES: usize = 32;
/// Write-step fuel on both worst-case album shapes (rustc 1.95.0, Wasmtime
/// 48.0.11, serde_json 1.0.157): straight writer 2,217,940 / 2,225,826;
/// json! mutant 5,260,390 / 5,201,288 (31 segments / past the segment limit).
/// Near the midpoint of max(real) and min(mutant): at least 1,474,174 fuel
/// of margin on either side. Earlier reads and parsing cannot mask the write.
const CHEAPER_WRITE_GATE: u64 = 3_700_000;

fn capsule_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn component_path() -> PathBuf {
    let path = capsule_dir().join("photo-viewer.component.wasm");
    assert!(
        path.is_file(),
        "{} is missing; run examples/photo-viewer/build.sh first",
        path.display()
    );
    path
}

fn manifest() -> CapsuleManifest {
    let text = std::fs::read_to_string(capsule_dir().join("capsule.json")).unwrap();
    serde_json::from_str(&text).unwrap()
}

// --- the shared harness (examples/capsule-kit/v1-host-test) ---------------------

fn bridge_with<S: AsRef<str>>(objects: &[(S, Vec<u8>)]) -> Bridge {
    Bridge::with_list(ALBUM, "elastos.photo-viewer.album/v1", PLAYLIST, objects)
}

/// Loads and starts the component once. Returns the Runtime's result and the
/// bridge after the run.
async fn run(bridge: Bridge) -> (Result<(), String>, Bridge) {
    let _ = component_path();
    capsule_v1_host_test::run(&capsule_dir(), manifest(), bridge).await
}

// --- fixtures ----------------------------------------------------------------------

fn png(width: u32, height: u32, total: usize) -> Vec<u8> {
    let mut bytes = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR".to_vec();
    bytes.extend_from_slice(&width.to_be_bytes());
    bytes.extend_from_slice(&height.to_be_bytes());
    bytes.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
    bytes.resize(total.max(bytes.len()), 0x5a);
    bytes
}

fn jpeg(width: u16, height: u16) -> Vec<u8> {
    let mut bytes = vec![0xff, 0xd8, 0xff, 0xc0, 0x00, 0x11, 0x08];
    bytes.extend_from_slice(&height.to_be_bytes());
    bytes.extend_from_slice(&width.to_be_bytes());
    bytes.extend_from_slice(&[3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1, 0xff, 0xd9]);
    bytes
}

/// A JPEG whose frame header follows APPn segments of these payload sizes.
fn jpeg_after(segments: &[usize], width: u16, height: u16) -> Vec<u8> {
    let mut bytes = vec![0xff, 0xd8];
    for (index, size) in segments.iter().enumerate() {
        bytes.extend_from_slice(&[0xff, 0xe1 + (index % 14) as u8]);
        bytes.extend_from_slice(&((size + 2) as u16).to_be_bytes());
        bytes.extend(std::iter::repeat_n(0x45u8, *size));
    }
    bytes.extend_from_slice(&jpeg(width, height)[2..]);
    bytes
}

fn webp_vp8l(width: u32, height: u32) -> Vec<u8> {
    let bits = (width - 1) | (height - 1) << 14;
    let mut bytes = b"RIFF\x11\x00\x00\x00WEBPVP8L\x05\x00\x00\x00\x2f".to_vec();
    bytes.extend_from_slice(&bits.to_le_bytes());
    bytes
}

// --- artifact ---------------------------------------------------------------------

#[test]
fn component_imports_only_the_elastos_bus() {
    let (imports, exports) = capsule_v1_host_test::imports_and_exports(&component_path());
    println!("imports: {imports:?}");
    println!("exports: {exports:?}");
    assert!(!imports.is_empty());
    let core = core_imports_for(&manifest());
    for import in &imports {
        assert!(
            core.contains(import),
            "import {import} is outside elastos:core@0.1"
        );
        assert!(!import.to_ascii_lowercase().contains("wasi"));
    }
    assert_eq!(exports, vec!["elastos:core/lifecycle@0.1.0".to_string()]);
}

#[test]
fn component_passes_the_runtime_admission_import_check() {
    let bytes = std::fs::read(component_path()).unwrap();
    validate_component_imports_for_manifest(&bytes, &manifest())
        .expect("Runtime would admit these imports");
}

#[test]
fn the_runtime_admission_check_refuses_a_core_module() {
    // A plain core module (version 1, no component layer) is not admissible.
    let err = validate_component_imports_for_manifest(b"\0asm\x01\0\0\0", &manifest()).unwrap_err();
    assert!(err.contains("must be a WebAssembly component"), "{err}");
}

#[test]
fn manifest_is_a_valid_component_capsule_with_narrow_asks() {
    let manifest = manifest();
    manifest.validate().expect("manifest validates");
    assert!(manifest.is_component_capsule());
    assert_eq!(manifest.entrypoint, "photo-viewer.component.wasm");
    // The ceiling is the asks and nothing else: each resource with its
    // actions. No storage permission and no capability stands beside them.
    let bounds: Vec<String> = manifest
        .resource_authority_bounds()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        bounds,
        [
            "localhost://launch/content/* [read]",
            "localhost://launch/output/* [write]",
            "localhost://Users/self/Pictures/* [read]",
            "localhost://Users/self/.AppData/App/photo-viewer/* [read, write]",
        ]
    );
    assert!(manifest.permissions.storage.is_empty());
    assert!(manifest.capabilities.is_empty());
}

// --- runs in the Runtime's ComponentProvider ------------------------------------------

fn playlist(bridge: &Bridge) -> Value {
    serde_json::from_str(&bridge.written[PLAYLIST]).expect("playlist written")
}

fn denied(err: &str) -> bool {
    err.starts_with("the app ended: denied: ")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn album_plays_and_the_playlist_is_written() {
    let objects = [
        (A, png(640, 480, 2048)),
        (B, jpeg(1920, 1080)),
        (C, webp_vp8l(300, 200)),
    ];
    let (result, bridge) = run(bridge_with(&objects)).await;
    result.expect("component run succeeds");
    let read = bridge
        .lines
        .iter()
        .find(|line| line["request"]["uri"] == A)
        .unwrap();
    let body = &read["request"]["body"];
    assert_eq!(body["ranged"], true);
    assert_eq!(body["check_revision"], true);
    assert_eq!(body["length"], HEADER_BYTES);
    let playlist = playlist(&bridge);
    println!("playlist: {playlist}");
    let items: Vec<_> = playlist["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| {
            (
                item["uri"].as_str().unwrap(),
                item["mime"].as_str().unwrap(),
                item["width"].as_u64().unwrap(),
                item["height"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        items,
        vec![
            (A, "image/png", 640, 480),
            (B, "image/jpeg", 1920, 1080),
            (C, "image/webp", 300, 200),
        ]
    );
    assert_eq!(playlist["skipped"], json!([]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_photo_sized_jpeg_plays_from_its_headers() {
    // 12 MiB, frame header after 64 KiB of EXIF and a 40 KiB ICC profile.
    let mut bytes = jpeg_after(&[65_000, 40_000], 6000, 4000);
    bytes.resize(12 * 1024 * 1024, 0x11);
    let (result, bridge) = run(bridge_with(&[(B, bytes)])).await;
    result.expect("component run succeeds");
    let item = &playlist(&bridge)["items"][0];
    assert_eq!(
        (item["width"].clone(), item["height"].clone()),
        (json!(6000), json!(4000))
    );
    println!("bytes served for a 12 MiB JPEG: {}", bridge.bytes_served[B]);
    assert!(bridge.bytes_served[B] < 100);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn content_failures_are_skipped_and_listed_through_the_runtime() {
    let objects = [
        ("localhost://Users/self/Pictures/ok.png", png(10, 10, 64)),
        (
            "localhost://Users/self/Pictures/note.png",
            b"GIF89a....".to_vec(),
        ),
        (
            "localhost://Users/self/Pictures/cut.png",
            b"\x89PNG\r\n\x1a\n\x00\x00".to_vec(),
        ),
        (
            "localhost://Users/self/Pictures/huge.png",
            png(10, 10, MAX_OBJECT_BYTES + 1),
        ),
        (
            "localhost://Users/self/Pictures/wide.png",
            png(9000, 10, 64),
        ),
        ("localhost://Users/self/Pictures/zero.png", png(0, 10, 64)),
    ];
    let (result, bridge) = run(bridge_with(&objects)).await;
    result.expect("content failures do not stop the run");
    let playlist = playlist(&bridge);
    assert_eq!(playlist["items"].as_array().unwrap().len(), 1);
    assert_eq!(playlist["items"][0]["uri"], objects[0].0);
    let skipped: Vec<_> = playlist["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .map(|skip| {
            (
                skip["order"].as_u64().unwrap(),
                skip["reason"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        skipped,
        vec![
            (1, "wrong_type"),
            (2, "truncated"),
            (3, "oversize"),
            (4, "dimensions"),
            (5, "malformed"),
        ]
    );
    assert_eq!(bridge.bytes_served[objects[3].0], HEADER_BYTES + 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_whole_object_store_can_refuse_size_before_the_header() {
    let mut bridge = bridge_with(&[(A, png(10, 10, MAX_OBJECT_BYTES + 1)), (B, jpeg(320, 240))]);
    bridge.whole_object_store = true;
    let (result, bridge) = run(bridge).await;
    result.unwrap();
    assert_eq!(bridge.invokes_on(A), 1);
    assert!(!bridge.bytes_served.contains_key(A));
    let playlist = playlist(&bridge);
    assert_eq!(playlist["skipped"][0]["uri"], A);
    assert_eq!(playlist["skipped"][0]["reason"], "oversize");
    assert_eq!(playlist["items"][0]["uri"], B);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_grant_stops_the_run_through_the_runtime() {
    let mut bridge = bridge_with(&[(A, png(1, 1, 64)), (B, jpeg(2, 2))]);
    bridge.deny(A, "read");
    let (result, bridge) = run(bridge).await;
    let err = result.unwrap_err();
    assert!(denied(&err), "{err}");
    assert!(
        err.contains(&format!("has no grant for {A}: no read grant for {A}")),
        "the run must stop at the refused grant, not at a later read: {err}"
    );
    assert_eq!(bridge.invokes_on(A), 0);
    assert_eq!(bridge.invokes_on(B), 0);
    assert!(bridge.written.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn provider_error_stops_the_run_through_the_runtime() {
    let mut bridge = bridge_with(&[(A, png(1, 1, 64)), (B, jpeg(2, 2))]);
    bridge
        .provider_errors
        .insert(A.to_string(), "disk gone".to_string());
    let (result, bridge) = run(bridge).await;
    let err = result.unwrap_err();
    assert!(
        err.starts_with("the app ended: internal error: ") && err.contains("disk gone"),
        "{err}"
    );
    assert_eq!(bridge.invokes_on(B), 0);
    assert!(bridge.written.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn write_without_grant_is_denied_through_the_runtime() {
    let mut bridge = bridge_with(&[(A, png(1, 1, 64))]);
    bridge.deny(PLAYLIST, "write");
    let (result, bridge) = run(bridge).await;
    let err = result.unwrap_err();
    assert!(denied(&err) && err.contains(PLAYLIST), "{err}");
    assert_eq!(bridge.invokes_on(PLAYLIST), 0);
}

/// The two albums that cost the most fuel within the guest's own limits:
/// the album object near its 16 KiB cap with 64 items, each a JPEG whose
/// frame header sits after the most segments the guest walks.
fn worst_case_albums() -> Vec<(&'static str, Bridge)> {
    let name_len = MAX_ALBUM_BYTES / MAX_ALBUM_ITEMS - 64;
    let walked: Vec<(String, Vec<u8>)> = (0..MAX_ALBUM_ITEMS)
        .map(|index| {
            (
                format!(
                    "localhost://Users/self/Pictures/{index:02}{}.jpg",
                    "x".repeat(name_len)
                ),
                jpeg_after(&[0; MAX_JPEG_SEGMENTS - 2], 10, 10),
            )
        })
        .collect();
    let skipped: Vec<(String, Vec<u8>)> = walked
        .iter()
        .map(|(uri, _)| (uri.clone(), jpeg_after(&[0; MAX_JPEG_SEGMENTS], 10, 10)))
        .collect();
    vec![
        ("64 JPEGs, 31 segments each", bridge_with(&walked)),
        ("64 JPEGs past the segment limit", bridge_with(&skipped)),
    ]
}

#[test]
fn the_worst_case_album_object_is_near_its_cap() {
    for (name, bridge) in worst_case_albums() {
        let size = bridge.objects[ALBUM].len();
        assert!(
            size <= MAX_ALBUM_BYTES && size > MAX_ALBUM_BYTES * 3 / 4,
            "{name}: album is {size} bytes"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worst_case_albums_run_in_the_runtime_component_provider() {
    for (name, bridge) in worst_case_albums() {
        let (result, bridge) = run(bridge).await;
        result.unwrap_or_else(|err| panic!("{name}: {err}"));
        assert!(bridge.written.contains_key(PLAYLIST), "{name}");
    }
}

#[test]
fn worst_case_albums_stay_under_80_percent_of_the_runtime_fuel() {
    for (name, bridge) in worst_case_albums() {
        let (outcome, used) = measure::run(bridge, measure::RUNTIME_FUEL);
        outcome.unwrap_or_else(|err| panic!("{name}: {err}"));
        let percent = used as f64 * 100.0 / measure::RUNTIME_FUEL as f64;
        println!("{name}: {used} fuel ({percent:.1}% of the Runtime budget)");
        assert!(percent <= 80.0, "{name} uses {percent:.1}% of the fuel");
    }
}

/// Measure only the guest interval from its write grant to its write call.
/// Both worst-case shapes use 2,217,940 / 2,225,826 fuel with the straight
/// writer, versus 5,260,390 / 5,201,288 with the json! mutant. Their total-run
/// fuel is 58,754,928 / 59,079,818 versus 61,867,659 / 62,127,285, so the 80%
/// budget gate alone accepts either writer. Require exactly one measured
/// write, then compare it with the separate 3,700,000 write-step gate.
#[test]
fn the_worst_case_album_is_written_without_a_value_per_byte() {
    for (name, bridge) in worst_case_albums() {
        let (outcome, fuel) = measure::run_detailed(bridge, measure::RUNTIME_FUEL);
        outcome.unwrap_or_else(|err| panic!("{name}: {err}"));
        println!(
            "{name}: {} total fuel, write steps {:?}",
            fuel.total, fuel.write_steps
        );
        assert_eq!(fuel.write_steps.len(), 1, "{name}: {fuel:?}");
        let used = fuel.write_steps[0];
        assert!(
            0 < used && used < CHEAPER_WRITE_GATE,
            "{name}: write uses {used} fuel; gate {CHEAPER_WRITE_GATE}; \
             measured real 2,217,940 / 2,225,826, json! 5,260,390 / 5,201,288"
        );
    }
}

// --- a content launch ---------------------------------------------------------------

const LAUNCH_CONTENT: &str = "localhost://launch/content/";
const LAUNCH_PLAYLIST: &str = "localhost://launch/output/playlist.json";

/// A bridge that plays a content launch of these files (path, bytes): the
/// Runtime's listing at the bare content name, each file under it, and the
/// two launch grants the core asks for. Nothing of the person's.
fn launch_with(files: &[(String, Vec<u8>)]) -> Bridge {
    let mut sorted: Vec<&(String, Vec<u8>)> = files.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    let listing: Vec<Value> = sorted
        .iter()
        .map(|(path, bytes)| json!({ "path": path, "size": bytes.len() }))
        .collect();
    let mut bridge = Bridge {
        launch: true,
        ..Bridge::default()
    };
    bridge.put(
        LAUNCH_CONTENT,
        serde_json::to_vec(&json!({
            "schema": "elastos.launch.content-listing/v1",
            "files": listing,
        }))
        .unwrap(),
    );
    for (path, bytes) in files {
        bridge.put(&format!("{LAUNCH_CONTENT}{path}"), bytes.clone());
    }
    bridge.allow("localhost://launch/content/*", "read");
    bridge.allow("localhost://launch/output/*", "write");
    bridge
}

/// The built component, launched with a photo set, plays it from the launch:
/// the playlist goes to the launch's output and nothing to the person's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_launched_photo_set_plays_through_the_runtime() {
    let files = vec![
        ("images/00.png".to_string(), png(1, 1, MAX_OBJECT_BYTES + 1)),
        ("images/01.png".to_string(), png(640, 480, 2048)),
        ("images/02.jpg".to_string(), jpeg(1920, 1080)),
        ("notes.txt".to_string(), b"not in the album".to_vec()),
    ];
    let (result, bridge) = run(launch_with(&files)).await;
    result.unwrap();
    assert_eq!(bridge.written.keys().collect::<Vec<_>>(), [LAUNCH_PLAYLIST]);
    let playlist: Value = serde_json::from_str(&bridge.written[LAUNCH_PLAYLIST]).unwrap();
    assert_eq!(playlist["album"], LAUNCH_CONTENT);
    let large = "localhost://launch/content/images/00.png";
    assert_eq!(bridge.bytes_served[large], MAX_OBJECT_BYTES + 1);
    assert_eq!(playlist["skipped"].as_array().unwrap().len(), 1);
    assert_eq!(playlist["skipped"][0]["uri"], large);
    assert_eq!(playlist["skipped"][0]["reason"], "oversize");
    let uris: Vec<&str> = playlist["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["uri"].as_str().unwrap())
        .collect();
    assert_eq!(
        uris,
        [
            "localhost://launch/content/images/01.png",
            "localhost://launch/content/images/02.jpg"
        ]
    );
    assert_eq!(bridge.invokes_on("localhost://launch/content/notes.txt"), 0);
    for uri in [LAUNCH_CONTENT, large, uris[0], uris[1]] {
        assert_eq!(bridge.invokes_on(uri), 1, "one whole read of {uri}");
        let body = &bridge
            .lines
            .iter()
            .find(|line| line["request"]["uri"] == uri)
            .unwrap()["request"]["body"];
        assert_eq!(body["check_revision"], true);
        assert!(body.get("ranged").is_none());
        assert_eq!(body["offset"], 0);
    }
}

/// The launched sets that cost the most fuel within the core's limits: the
/// listing near its cap (the album's, 16 KiB) with 64 files under `images/`,
/// each a JPEG whose frame header sits after the most segments the core walks.
fn worst_case_launched_sets() -> Vec<(&'static str, Bridge)> {
    let name_len = MAX_ALBUM_BYTES / MAX_ALBUM_ITEMS - 48;
    let set = |segments: usize| -> Vec<(String, Vec<u8>)> {
        (0..MAX_ALBUM_ITEMS)
            .map(|index| {
                (
                    format!("images/{index:02}{}.jpg", "x".repeat(name_len)),
                    jpeg_after(&vec![0; segments], 10, 10),
                )
            })
            .collect()
    };
    vec![
        (
            "a launched set of 64 JPEGs, 31 segments each",
            launch_with(&set(MAX_JPEG_SEGMENTS - 2)),
        ),
        (
            "a launched set of 64 JPEGs past the segment limit",
            launch_with(&set(MAX_JPEG_SEGMENTS)),
        ),
    ]
}

#[test]
fn the_worst_case_listing_is_near_its_cap() {
    for (name, bridge) in worst_case_launched_sets() {
        let size = bridge.objects[LAUNCH_CONTENT].len();
        assert!(
            size <= MAX_ALBUM_BYTES && size > MAX_ALBUM_BYTES * 3 / 4,
            "{name}: listing is {size} bytes"
        );
    }
}

#[test]
fn worst_case_launched_sets_stay_under_80_percent_of_the_runtime_fuel() {
    for (name, bridge) in worst_case_launched_sets() {
        let (outcome, used) = measure::run(bridge, measure::RUNTIME_FUEL);
        outcome.unwrap_or_else(|err| panic!("{name}: {err}"));
        let percent = used as f64 * 100.0 / measure::RUNTIME_FUEL as f64;
        println!("{name}: {used} fuel ({percent:.1}% of the Runtime budget)");
        assert!(percent <= 80.0, "{name} uses {percent:.1}% of the fuel");
    }
}

// --- fuel measurement (the shared runner) --------------------------------------------

mod measure {
    use super::Bridge;
    pub use capsule_v1_host_test::measure::RUNTIME_FUEL;

    /// Runs the built component once with `fuel`. Returns the outcome and the
    /// fuel used.
    pub fn run_detailed(
        bridge: Bridge,
        fuel: u64,
    ) -> (Result<(), String>, capsule_v1_host_test::measure::RunFuel) {
        capsule_v1_host_test::measure::run_detailed(
            bridge,
            &super::component_path(),
            "photo-viewer",
            fuel,
        )
    }

    pub fn run(bridge: Bridge, fuel: u64) -> (Result<(), String>, u64) {
        capsule_v1_host_test::measure::run(bridge, &super::component_path(), "photo-viewer", fuel)
    }
}

/// Named objects for one album.
type Objects = Vec<(String, Vec<u8>)>;

/// Measurement, not a gate: fuel per album shape. Run with
/// `cargo test --locked -- --ignored --nocapture fuel_probe`.
#[test]
#[ignore]
fn fuel_probe() {
    let shapes: Vec<(String, Objects)> = vec![
        ("1 PNG".into(), vec![(A.to_string(), png(10, 10, 64))]),
        (
            "1 PNG of 12 MiB".into(),
            vec![(A.to_string(), png(10, 10, 12 << 20))],
        ),
        (
            "1 JPEG, 31 segments".into(),
            vec![(B.to_string(), jpeg_after(&[0; 30], 10, 10))],
        ),
        (
            "64 PNGs".into(),
            (0..64)
                .map(|index| {
                    (
                        format!("localhost://Users/self/Pictures/{index}.png"),
                        png(10, 10, 64),
                    )
                })
                .collect(),
        ),
    ];
    for (name, objects) in shapes {
        let (outcome, used) = measure::run(bridge_with(&objects), u64::MAX / 2);
        println!(
            "fuel_probe {name}: {used} fuel ({:.1}% of the Runtime budget), {}",
            used as f64 * 100.0 / measure::RUNTIME_FUEL as f64,
            if outcome.is_ok() {
                "ok".to_string()
            } else {
                format!("{outcome:?}")
            }
        );
    }
}
