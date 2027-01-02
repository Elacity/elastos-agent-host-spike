use super::*;
use elastos_runtime::signature::{generate_keypair, SigningKey};

// This named fixture owns a disposable, memory-only key. Files contain only
// signed public metadata and harmless candidate bytes; candidates stay inert.
struct SignedGatewayPublication {
    _temporary: tempfile::TempDir,
    base: std::path::PathBuf,
    root: std::path::PathBuf,
    installer: Vec<u8>,
    release: Vec<u8>,
    head: Vec<u8>,
    binary: Vec<u8>,
}

fn gateway_fixture_digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn gateway_fixture_cid(bytes: &[u8]) -> String {
    let hash = cid::multihash::Multihash::<64>::wrap(0x12, &Sha256::digest(bytes)).unwrap();
    cid::Cid::new_v1(0x55, hash).to_string()
}

fn gateway_fixture_descriptor(bytes: &[u8]) -> Value {
    json!({"cid":gateway_fixture_cid(bytes),"sha256":gateway_fixture_digest(bytes),"size":bytes.len()})
}

fn gateway_fixture_envelope(key: &SigningKey, domain: &str, payload: Value) -> Vec<u8> {
    let bytes = serde_json::to_vec(&payload).unwrap();
    let (signature, signer_did) = crate::crypto::domain_separated_sign(key, domain, &bytes);
    serde_json::to_vec(&json!({"payload":payload,"signature":signature,"signer_did":signer_did}))
        .unwrap()
}

impl SignedGatewayPublication {
    fn new() -> Self {
        let temporary = tempfile::tempdir().unwrap();
        let base = temporary.path().canonicalize().unwrap();
        let root = elastos_common::localhost::publisher_root_path(&base);
        let artifacts = root.join("artifacts");
        std::fs::create_dir_all(&artifacts).unwrap();
        let (key, _) = generate_keypair();
        let did = crate::crypto::encode_signing_key_did(&key);
        let binary =
            b"#!/bin/sh\ncat /custodian/unopened-signing.pem > candidate-executed\n".to_vec();
        let installer = b"#!/bin/sh\n# Frozen public bytes: __PUBLISHER_GATEWAY__\n".to_vec();
        let support = b"public qualified support bytes";
        let mut support_ref = gateway_fixture_descriptor(support);
        support_ref["release_path"] = json!("home.tar.gz");
        support_ref["checksum"] = json!(format!("sha256:{}", gateway_fixture_digest(support)));
        support_ref.as_object_mut().unwrap().remove("sha256");
        let components = serde_json::to_vec(
            &json!({"schema":"elastos.components/v1","capsules":{},"profiles":{},
            "external":{"home":{"platforms":{"*":support_ref}}}}),
        )
        .unwrap();
        let record = crate::capsule_record::signed_record_v2(
            &key,
            json!({
                "schema":"elastos.capsule.record/v2", "name":"home", "platform":"*",
                "capsule_version":null, "sha256":gateway_fixture_digest(support),
                "size":support.len(), "cid":gateway_fixture_cid(support),
                "bundle_cid":gateway_fixture_cid(b"fixture folder"),
                "release_path":"home.tar.gz", "signer_did":did
            }),
        );
        let release = gateway_fixture_envelope(
            &key,
            "elastos.release.v1",
            crate::capsule_record::with_record_fields(
                json!({
            "schema":"elastos.release/v1","version":"0.7.1","channel":"canary",
            "source":{"commit":"a".repeat(40),"tree":"b".repeat(40)},"released_at":1,
            "prev_release_cid":null,"installer_sha256":gateway_fixture_digest(&installer),
            "platforms":{"aarch64-darwin":{"binary":gateway_fixture_descriptor(&binary),
                "components":gateway_fixture_descriptor(&components)}}}),
                crate::capsule_record::record_release_fields(&key, vec![record]),
            ),
        );
        let head = gateway_fixture_envelope(
            &key,
            "elastos.release.head.v1",
            json!({
            "schema":"elastos.release.head/v1","version":"0.7.1","channel":"canary","signer_did":did,
            "updated_at":2,"prev_head_cid":null,"latest_release_cid":gateway_fixture_cid(&release),
            "release_sha256":gateway_fixture_digest(&release)}),
        );
        for (name, bytes) in [
            ("install.sh", &installer),
            ("release.json", &release),
            ("release-head.json", &head),
        ] {
            std::fs::write(root.join(name), bytes).unwrap();
        }
        for (name, bytes) in [
            ("elastos-aarch64-darwin", binary.as_slice()),
            ("components-aarch64-darwin.json", components.as_slice()),
            ("home.tar.gz", &support[..]),
        ] {
            std::fs::write(artifacts.join(name), bytes).unwrap();
        }
        std::fs::write(root.join("publish-state.json"),serde_json::to_vec(&json!({
            "publisher_did":did,"last_release_cid":gateway_fixture_cid(&release),
            "last_head_cid":gateway_fixture_cid(&head),"last_version":"0.7.1","last_published_at":2})).unwrap()).unwrap();
        Self {
            _temporary: temporary,
            base,
            root,
            installer,
            release,
            head,
            binary,
        }
    }

    fn change_receipt(&self, field: &str, value: Value) {
        let path = self.root.join("publish-state.json");
        let mut receipt: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        receipt[field] = value;
        std::fs::write(path, serde_json::to_vec(&receipt).unwrap()).unwrap();
    }

    async fn response(&self, path: &str) -> Response {
        gateway_router(test_state(&self.base))
            .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
            .await
            .unwrap()
    }
}

#[test]
fn test_content_type_mapping() {
    assert_eq!(content_type("index.html"), "text/html; charset=utf-8");
    assert_eq!(content_type("style.css"), "text/css");
    assert_eq!(content_type("app.js"), "application/javascript");
    assert_eq!(content_type("module.mjs"), "application/javascript");
    assert_eq!(content_type("data.json"), "application/json");
    assert_eq!(
        content_type("manifest.webmanifest"),
        "application/manifest+json"
    );
    assert_eq!(content_type("README.md"), "text/markdown; charset=utf-8");
    assert_eq!(content_type("image.png"), "image/png");
    assert_eq!(content_type("photo.jpg"), "image/jpeg");
    assert_eq!(content_type("photo.jpeg"), "image/jpeg");
    assert_eq!(content_type("wallpaper.webp"), "image/webp");
    assert_eq!(content_type("icon.svg"), "image/svg+xml");
    assert_eq!(content_type("module.wasm"), "application/wasm");
    assert_eq!(content_type("unknown.xyz"), "application/octet-stream");
    assert_eq!(content_type("noext"), "application/octet-stream");
}

#[test]
fn test_validate_file_path() {
    assert!(validate_file_path("index.html").is_ok());
    assert!(validate_file_path("sub/dir/file.js").is_ok());
    assert!(validate_file_path("a.b.c.txt").is_ok());

    assert!(validate_file_path("../etc/passwd").is_err());
    assert!(validate_file_path("foo/../../etc/passwd").is_err());
    assert!(validate_file_path("/absolute/path").is_err());
    assert!(validate_file_path("foo\\bar").is_err());
    assert!(validate_file_path("\\windows\\path").is_err());
}

#[test]
fn test_validate_file_path_encoded() {
    assert!(validate_file_path("%2e%2e/etc/passwd").is_err());
    assert!(validate_file_path("%2E%2E/etc/passwd").is_err());
    assert!(validate_file_path("foo%2F..%2Fetc/passwd").is_err());
    assert!(validate_file_path("foo/%2e%2e/bar").is_err());
}

#[test]
fn test_advertised_gateway_urls_for_specific_host() {
    let urls = advertised_gateway_urls("77.42.19.31:18090");
    assert_eq!(urls, vec!["http://77.42.19.31:18090/"]);
}

#[test]
fn test_advertised_gateway_urls_for_wildcard_bind_starts_with_loopback() {
    let urls = advertised_gateway_urls("0.0.0.0:18090");
    assert_eq!(
        urls.first().map(String::as_str),
        Some("http://127.0.0.1:18090/")
    );
}

#[tokio::test]
async fn test_landing_page_is_plain_home_page() {
    let dir = tempfile::tempdir().unwrap();
    let state = test_state(dir.path());
    let app = gateway_router(state);

    let resp = app
        .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let content_type = resp
        .headers()
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    assert!(content_type.starts_with("text/html"), "{content_type}");
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(text.contains("This is an ElastOS Home. No public website is available here."));
    assert!(text.contains(r#"<a href="https://elastos.elacitylabs.com/">About ElastOS</a>"#));
    assert!(!text.contains(GATEWAY_VERSION));
    assert!(!text.contains("/s/"));
    assert!(!text.contains("healthz"));
    assert!(!text.contains("<script"));
}

#[tokio::test]
async fn test_root_serves_mywebsite_when_staged() {
    let dir = tempfile::tempdir().unwrap();
    let site_root = elastos_common::localhost::my_website_root_path(dir.path());
    std::fs::create_dir_all(&site_root).unwrap();
    std::fs::write(site_root.join("index.html"), "<html>home site</html>").unwrap();

    let state = test_state(dir.path());
    let app = gateway_router(state);

    let resp = app
        .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get("x-elastos-site-origin")
            .and_then(|v| v.to_str().ok()),
        Some("localhost://MyWebSite")
    );
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(&body[..], b"<html>home site</html>");
}

#[tokio::test]
async fn staged_home_downloads_reach_the_public_gateway() {
    use elastos_common::test_process::TestCommand as _;
    let dir = tempfile::tempdir().unwrap();
    let site = elastos_common::localhost::my_website_root_path(dir.path());
    let downloads = site.join("downloads");
    std::fs::create_dir_all(&downloads).unwrap();
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    for name in ["index.html", "site.js"] {
        std::fs::copy(repo.join("website/elastos").join(name), site.join(name)).unwrap();
    }
    let files = [
        "elastos-home-3.1.0-mac.dmg",
        "elastos-home-3.1.0-linux-amd64.deb",
    ];
    for name in files {
        std::fs::write(downloads.join(name), name).unwrap();
    }
    let built = std::process::Command::new("python3")
        .arg("-I")
        .arg(repo.join("scripts/home-icon/package.py"))
        .args(["index", "--version", "3.1.0", "--output"])
        .arg(downloads)
        .test_output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );

    let app = gateway_router(test_state(dir.path()));
    let read = |path: String| {
        let router = app.clone();
        async move {
            let policy = match path.as_str() {
                "/" | "/index.html" => {
                    "sandbox allow-scripts allow-forms allow-popups allow-downloads; connect-src 'none'"
                }
                _ => "sandbox allow-scripts allow-forms allow-popups; connect-src 'none'",
            };
            let response = router
                .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()["content-security-policy"], policy);
            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            String::from_utf8(body.to_vec()).unwrap()
        }
    };
    assert!(read("/".into()).await.contains("./site.js"));
    assert!(read("/index.html".into()).await.contains("./site.js"));
    assert!(read("/site.js".into())
        .await
        .contains("./downloads/home.js"));
    let list = read("/downloads/home.js".into()).await;
    for name in files {
        assert!(list.contains(name));
        assert_eq!(read(format!("/downloads/{name}")).await, name);
    }

    std::fs::write(site.join("index.html"), "<html>older site</html>").unwrap();
    assert_eq!(
        gateway_get(&app, "/downloads/home.js").await.0,
        StatusCode::CONFLICT
    );
}

#[tokio::test]
async fn only_the_published_home_index_allows_downloads_from_the_bundle() {
    let dir = tempfile::tempdir().unwrap();
    serve_as_seed(dir.path());
    write_bundle_site_head(dir.path());
    let index = include_bytes!("../../../../../../website/elastos/index.html");
    let mut changed = index.to_vec();
    *changed.last_mut().unwrap() = b' ';
    assert_ne!(changed.as_slice(), index.as_slice());
    let listing = br#"offer({"schema":"elastos.home-downloads/v1"});"#;
    let content = "sandbox allow-scripts allow-forms allow-popups; connect-src 'none'";
    let downloads =
        "sandbox allow-scripts allow-forms allow-popups allow-downloads; connect-src 'none'";
    for (bytes, site_policy) in [(index.as_slice(), downloads), (changed.as_slice(), content)] {
        let (state, _holder) = verified_store_state(
            dir.path(),
            &[
                (TEST_CIDV1, "index.html", bytes),
                (TEST_CIDV1, "downloads/home.js", listing),
            ],
        )
        .await;
        let app = gateway_router(state);
        for (path, policy) in [
            ("/".to_string(), site_policy),
            ("/index.html".to_string(), site_policy),
            (format!("/s/{TEST_CIDV1}/"), content),
            (format!("/ipfs/{TEST_CIDV1}/index.html"), content),
        ] {
            let response = app
                .clone()
                .oneshot(Request::builder().uri(&path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{path}");
            assert_eq!(
                response.headers()["content-security-policy"],
                policy,
                "{path}"
            );
            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            assert_eq!(&body[..], bytes, "{path}");
        }
        let (status, body) = gateway_get(&app, "/downloads/home.js").await;
        if bytes == index.as_slice() {
            assert_eq!(status, StatusCode::OK);
            assert_eq!(body.as_slice(), listing.as_slice());
        } else {
            assert_eq!(status, StatusCode::CONFLICT);
        }
    }
}

#[tokio::test]
async fn test_healthz_200() {
    let dir = tempfile::tempdir().unwrap();
    let state = test_state(dir.path());
    let app = gateway_router(state);

    let resp = app
        .oneshot(
            Request::builder()
                .uri("/healthz")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_invalid_cid_400() {
    let dir = tempfile::tempdir().unwrap();
    let state = test_state(dir.path());
    let app = gateway_router(state);

    let resp = app
        .oneshot(
            Request::builder()
                .uri("/s/not-a-cid/")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn test_cid_without_trailing_slash_redirects() {
    let dir = tempfile::tempdir().unwrap();
    let state = test_state(dir.path());
    let app = gateway_router(state);

    let resp = app
        .oneshot(
            Request::builder()
                .uri(format!("/s/{}", TEST_CIDV1))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::PERMANENT_REDIRECT);
    let location = resp
        .headers()
        .get("location")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    assert_eq!(location, format!("/s/{}/", TEST_CIDV1));
}

#[tokio::test]
async fn test_ipfs_cid_root_serves_raw_file_without_redirect() {
    let dir = tempfile::tempdir().unwrap();
    serve_as_seed(dir.path());
    let (state, _holder) =
        verified_store_state(dir.path(), &[(TEST_CIDV1, "", b"raw-binary")]).await;
    let app = gateway_router(state);

    let resp = app
        .oneshot(
            Request::builder()
                .uri(format!("/ipfs/{}", TEST_CIDV1))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let ct = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    assert_eq!(ct, "application/octet-stream");
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(&body[..], b"raw-binary");
}

#[tokio::test]
async fn test_ipfs_cid_root_serves_directory_index_when_cid_is_not_a_file() {
    let dir = tempfile::tempdir().unwrap();
    serve_as_seed(dir.path());
    let (state, _holder) = verified_store_state(
        dir.path(),
        &[(TEST_CIDV1, "index.html", b"<html>ok</html>")],
    )
    .await;
    let app = gateway_router(state);

    let resp = app
        .oneshot(
            Request::builder()
                .uri(format!("/ipfs/{}", TEST_CIDV1))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let ct = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    assert_eq!(ct, "text/html; charset=utf-8");
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(&body[..], b"<html>ok</html>");
}

#[tokio::test]
async fn test_cid_file_fetches_through_content_provider() {
    let dir = tempfile::tempdir().unwrap();
    serve_as_seed(dir.path());
    let state = content_test_state(dir.path()).await;
    let app = gateway_router(state);

    let resp = app
        .oneshot(
            Request::builder()
                .uri(format!("/s/{}/index.html", TEST_CIDV1))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let ct = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    assert_eq!(ct, "text/html; charset=utf-8");
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(&body[..], b"<html>content provider</html>");
}

#[tokio::test]
async fn test_content_cid_root_fetches_raw_file_through_content_provider() {
    let dir = tempfile::tempdir().unwrap();
    serve_as_seed(dir.path());
    let state = content_test_state(dir.path()).await;
    let app = gateway_router(state);

    let resp = app
        .oneshot(
            Request::builder()
                .uri(format!("/content/{}", TEST_CIDV1))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let ct = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    assert_eq!(ct, "application/octet-stream");
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(&body[..], b"raw-content-provider-bytes");
}

#[tokio::test]
async fn test_ipfs_cid_root_without_provider_registry_fails_closed() {
    let dir = tempfile::tempdir().unwrap();
    let state = test_state(dir.path());
    let app = gateway_router(state);

    let resp = app
        .oneshot(
            Request::builder()
                .uri(format!("/ipfs/{}", TEST_CIDV1))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

async fn gateway_get(app: &Router, path: &str) -> (StatusCode, Vec<u8>) {
    let response = app
        .clone()
        .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, body.to_vec())
}

/// Publish this Home's site as the bundle `TEST_CIDV1`.
fn write_bundle_site_head(dir: &std::path::Path) {
    let head_path = edge_site_head_path(dir, MY_WEBSITE_URI);
    std::fs::create_dir_all(head_path.parent().unwrap()).unwrap();
    std::fs::write(
        head_path,
        serde_json::to_vec(&json!({
            "payload": {"schema": "elastos.site.head.v1", "target": MY_WEBSITE_URI,
                "bundle_cid": TEST_CIDV1, "content_digest": "sha256:fixture",
                "entry_count": 1, "total_bytes": 1, "activated_at": 1},
            "signature": "fixture", "signer_did": "did:key:fixture"
        }))
        .unwrap(),
    )
    .unwrap();
}

/// The request path for `prefix` followed by the literal file `path`, each
/// segment percent-encoded on its own.
fn literal_route(prefix: &[&str], path: &str) -> String {
    // Every byte outside the unreserved set is escaped; `url` path segment
    // pushing drops tabs and newlines, so it cannot carry every literal name.
    let encode = |segment: &str| -> String {
        segment
            .bytes()
            .map(|byte| match byte {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                    char::from(byte).to_string()
                }
                _ => format!("%{byte:02X}"),
            })
            .collect()
    };
    prefix
        .iter()
        .copied()
        .chain(path.split('/'))
        .map(|segment| format!("/{}", encode(segment)))
        .collect()
}

#[tokio::test]
async fn gateway_serves_literal_file_paths_exactly_on_every_cid_route() {
    let dir = tempfile::tempdir().unwrap();
    serve_as_seed(dir.path());
    write_bundle_site_head(dir.path());
    let paths = elastos_common::test_fixtures::literal_content_paths();
    let expected = |path: &str| format!("content of {path:?}").into_bytes();
    let files: Vec<(String, Vec<u8>)> = paths
        .iter()
        .map(|path| (path.clone(), expected(path)))
        .collect();
    let files: Vec<(&str, &str, &[u8])> = files
        .iter()
        .map(|(path, bytes)| (TEST_CIDV1, path.as_str(), bytes.as_slice()))
        .collect();
    let (state, _holder) = verified_store_state(dir.path(), &files).await;
    let app = gateway_router(state);

    let mut failures = Vec::new();
    let routes: [(&str, &[&str]); 3] = [
        ("/s", &["s", TEST_CIDV1]),
        ("/ipfs", &["ipfs", TEST_CIDV1]),
        ("published site", &[]),
    ];
    for attempt in ["first", "repeat"] {
        for (route, prefix) in routes {
            for path in &paths {
                let (status, body) = gateway_get(&app, &literal_route(prefix, path)).await;
                if status != StatusCode::OK || body != expected(path) {
                    failures.push(format!(
                        "{attempt} {route}: {path:?} -> {status} {:?}",
                        String::from_utf8_lossy(&body)
                    ));
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} literal path requests changed:\n{}",
        failures.len(),
        paths.len() * routes.len() * 2,
        failures.join("\n")
    );
}

#[tokio::test]
async fn gateway_reads_ask_the_local_store_for_at_most_the_gateway_file_limit() {
    let limit = MAX_GATEWAY_FILE_SIZE as u64;
    let dir = tempfile::tempdir().unwrap();
    serve_as_seed(dir.path());
    write_bundle_site_head(dir.path());
    let over = vec![b'x'; MAX_GATEWAY_FILE_SIZE + 1];
    let (state, _holder, store) = local_store_state(
        dir.path(),
        &[
            (TEST_CIDV1, "", over.as_slice()),
            (TEST_CIDV1, "big.bin", over.as_slice()),
            (TEST_CIDV1, "small.txt", b"small"),
        ],
    )
    .await;
    let app = gateway_router(state);

    for path in [
        format!("/content/{TEST_CIDV1}"),
        format!("/s/{TEST_CIDV1}/big.bin"),
        format!("/ipfs/{TEST_CIDV1}/big.bin"),
        "/big.bin".to_string(),
    ] {
        let (status, _) = gateway_get(&app, &path).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }
    let (status, body) = gateway_get(&app, &format!("/s/{TEST_CIDV1}/small.txt")).await;
    assert_eq!((status, body.as_slice()), (StatusCode::OK, &b"small"[..]));
    let limits = store.whole_limits.lock().unwrap().clone();
    assert!(!limits.is_empty());
    assert!(
        limits.iter().all(|requested| *requested == Some(limit)),
        "every gateway read carries the gateway file limit: {limits:?}"
    );
}

#[tokio::test]
async fn gateway_serves_cid_content_only_from_the_verified_local_store() {
    let dir = tempfile::tempdir().unwrap();
    serve_as_seed(dir.path());
    write_bundle_site_head(dir.path());
    let (state, holder) = verified_store_state(dir.path(), &[]).await;
    let app = gateway_router(state);

    for path in [
        format!("/content/{TEST_CIDV1}"),
        format!("/ipfs/{TEST_CIDV1}"),
        format!("/ipfs/{TEST_CIDV1}/"),
        format!("/ipfs/{TEST_CIDV1}/index.html"),
        format!("/s/{TEST_CIDV1}/"),
        format!("/s/{TEST_CIDV1}/index.html"),
        // A published site whose head names the bundle CID.
        "/index.html".to_string(),
    ] {
        let (status, body) = gateway_get(&app, &path).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        assert_ne!(body, HOLDER_BYTES, "{path}");
    }
    assert_eq!(
        holder.reads.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "a local miss never reaches availability holders"
    );
    for cached in [
        dir.path().join(TEST_CIDV1),
        dir.path().join(format!("{TEST_CIDV1}.raw")),
    ] {
        assert!(!cached.exists(), "{}", cached.display());
    }
}

#[tokio::test]
async fn gateway_never_serves_entries_in_the_cache_directory() {
    let dir = tempfile::tempdir().unwrap();
    serve_as_seed(dir.path());
    // Entries in the cache directory itself, the layout earlier releases wrote.
    let unverified = b"unverified cache entry";
    std::fs::write(dir.path().join(format!("{TEST_CIDV1}.raw")), unverified).unwrap();
    std::fs::create_dir_all(dir.path().join(TEST_CIDV1)).unwrap();
    std::fs::write(dir.path().join(TEST_CIDV1).join("page.html"), unverified).unwrap();
    let (state, holder) = verified_store_state(
        dir.path(),
        &[
            (TEST_CIDV1, "", b"verified file"),
            (TEST_CIDV1, "page.html", b"verified page"),
        ],
    )
    .await;
    let app = gateway_router(state);

    for (path, expected) in [
        (format!("/content/{TEST_CIDV1}"), &b"verified file"[..]),
        (format!("/s/{TEST_CIDV1}/page.html"), &b"verified page"[..]),
    ] {
        let (status, body) = gateway_get(&app, &path).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert_eq!(body, expected, "{path}");
    }
    assert_eq!(holder.reads.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[tokio::test]
async fn test_traversal_400() {
    let dir = tempfile::tempdir().unwrap();
    serve_as_seed(dir.path());
    let state = test_state(dir.path());
    let app = gateway_router(state);

    let resp = app
        .oneshot(
            Request::builder()
                .uri(format!("/s/{}/../etc/passwd", TEST_CIDV0))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn test_missing_file_404() {
    let dir = tempfile::tempdir().unwrap();
    serve_as_seed(dir.path());
    let (state, _holder) =
        verified_store_state(dir.path(), &[(TEST_CIDV1, "index.html", b"<html></html>")]).await;
    let app = gateway_router(state);

    let resp = app
        .oneshot(
            Request::builder()
                .uri(format!("/s/{}/no-such-file.txt", TEST_CIDV1))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}
#[cfg(unix)]
#[tokio::test]
async fn test_signed_release_metadata_and_artifacts_200_exact_bytes() {
    let fixture = SignedGatewayPublication::new();
    for (path, expected, media_type) in [
        (
            "/release-head.json",
            fixture.head.as_slice(),
            "application/json",
        ),
        (
            "/release.json",
            fixture.release.as_slice(),
            "application/json",
        ),
        (
            "/install.sh",
            fixture.installer.as_slice(),
            "text/x-shellscript",
        ),
        (
            "/artifacts/elastos-aarch64-darwin",
            fixture.binary.as_slice(),
            "application/octet-stream",
        ),
    ] {
        let response = fixture.response(path).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        assert_eq!(response.headers().get("content-type").unwrap(), media_type);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(body.as_ref(), expected, "{path}");
    }
    assert!(!fixture.root.join("candidate-executed").exists());
}
#[cfg(unix)]
#[tokio::test]
async fn test_missing_release_publication_404() {
    let temporary = tempfile::tempdir().unwrap();
    for path in [
        "/release-head.json",
        "/release.json",
        "/install.sh",
        "/artifacts/elastos-aarch64-darwin",
    ] {
        let response = gateway_router(test_state(temporary.path()))
            .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
    }
}

#[tokio::test]
async fn test_unsigned_release_publication_503() {
    let temporary = tempfile::tempdir().unwrap();
    let path = elastos_common::localhost::publisher_release_head_path(temporary.path());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, br#"{"payload":{"schema":"elastos.release.head/v1"}}"#).unwrap();
    let response = gateway_router(test_state(temporary.path()))
        .oneshot(
            Request::builder()
                .uri("/release-head.json")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
}
#[cfg(unix)]
#[tokio::test]
async fn test_install_script_frozen_across_host_and_forwarded_headers() {
    let fixture = SignedGatewayPublication::new();
    // Call the handler directly so this test concerns signed byte ownership,
    // while gateway origin admission keeps its own route-level test coverage.
    for host in [
        "localhost:61180",
        "mirror.example.invalid",
        "hostile.example.invalid",
    ] {
        let mut headers = HeaderMap::new();
        headers.insert("host", host.parse().unwrap());
        headers.insert(
            "x-forwarded-host",
            "changed.example.invalid".parse().unwrap(),
        );
        headers.insert("x-forwarded-proto", "https".parse().unwrap());
        let response = super::super::gateway_site::serve_install_script(
            AxumState(test_state(&fixture.base)),
            Extension(super::super::gateway_site::ReleaseReadGate::new()),
            headers,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(body.as_ref(), fixture.installer.as_slice());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn app_catalog_shares_the_release_read_limit() {
    let home = tempfile::tempdir().unwrap();
    let gate = ReleaseReadGate::new();
    let reads = gate.blocking_reads.clone();
    let permits = reads
        .clone()
        .try_acquire_many_owned(reads.available_permits() as u32)
        .unwrap();
    let app = Router::new()
        .route("/app-catalog.json", get(serve_app_catalog))
        .layer(Extension(gate))
        .with_state(test_state(home.path()));
    let request = || {
        app.clone().oneshot(
            Request::get("/app-catalog.json")
                .body(Body::empty())
                .unwrap(),
        )
    };
    assert_eq!(
        request().await.unwrap().status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    drop(permits);
    assert_eq!(request().await.unwrap().status(), StatusCode::NOT_FOUND);
}

fn publication_test_router(
    fixture: &SignedGatewayPublication,
    gate: super::super::gateway_site::ReleaseReadGate,
) -> Router {
    use super::super::gateway_site::{
        healthz, serve_artifact_file, serve_install_script, serve_release_head,
        serve_release_manifest,
    };
    Router::new()
        .route("/release-head.json", get(serve_release_head))
        .route("/release.json", get(serve_release_manifest))
        .route("/install.sh", get(serve_install_script))
        .route("/artifacts/*path", get(serve_artifact_file))
        .route("/healthz", get(healthz))
        .layer(Extension(gate))
        .with_state(test_state(&fixture.base))
}
#[cfg(unix)]
#[tokio::test]
async fn test_oversized_http_artifact_retains_admitted_publication() {
    use super::super::gateway_site::ReleaseReadGate;
    let fixture = SignedGatewayPublication::new();
    let default_gate = ReleaseReadGate::new();
    let mut small_gate = default_gate.clone();
    // Exercise the real size-policy boundary with inert fixture bytes.
    small_gate.max_http_artifact_bytes = 32;
    assert!(fixture.binary.len() > 32);
    let app = publication_test_router(&fixture, small_gate);
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/artifacts/elastos-aarch64-darwin")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    for path in [
        "/release-head.json",
        "/release.json",
        "/install.sh",
        "/artifacts/home.tar.gz",
    ] {
        let response = app
            .clone()
            .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{path}");
    }
    let response = publication_test_router(&fixture, default_gate.clone())
        .oneshot(
            Request::builder()
                .uri("/artifacts/elastos-aarch64-darwin")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .as_ref(),
        fixture.binary.as_slice()
    );
    assert_eq!(
        default_gate
            .admissions
            .load(std::sync::atomic::Ordering::Relaxed),
        1
    );
    assert_eq!(default_gate.full_check_count(), 0);
}
#[cfg(unix)]
#[tokio::test]
async fn test_concurrent_release_reads_wait_health_works_and_scan_once() {
    use super::super::gateway_site::ReleaseReadGate;
    let fixture = SignedGatewayPublication::new();
    let gate = ReleaseReadGate::new();
    let app = publication_test_router(&fixture, gate.clone());
    let permit = gate.permit.clone().try_acquire_owned().unwrap();
    let mut requests = Vec::new();
    for path in [
        "/release-head.json",
        "/release.json",
        "/install.sh",
        "/artifacts/elastos-aarch64-darwin",
    ] {
        let router = app.clone();
        requests.push(tokio::spawn(async move {
            router
                .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
                .await
                .unwrap()
        }));
    }
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(20), &mut requests[0])
            .await
            .is_err()
    );
    assert!(requests.iter().all(|request| !request.is_finished()));
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/healthz")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    drop(permit);
    for (request, expected) in requests.into_iter().zip([
        &fixture.head,
        &fixture.release,
        &fixture.installer,
        &fixture.binary,
    ]) {
        let response = tokio::time::timeout(std::time::Duration::from_secs(5), request)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(body.as_ref(), expected.as_slice());
    }
    for _ in 0..3 {
        assert_eq!(
            app.clone()
                .oneshot(
                    Request::builder()
                        .uri("/release-head.json")
                        .body(Body::empty())
                        .unwrap()
                )
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
    }
    assert_eq!(gate.permit.available_permits(), 1);
    assert_eq!(
        gate.admissions.load(std::sync::atomic::Ordering::Relaxed),
        1
    );
}
#[cfg(unix)]
#[tokio::test]
async fn test_cached_publication_tamper_refused_until_new_receipt_commit() {
    use super::super::gateway_site::ReleaseReadGate;
    for name in [
        "release.json",
        "install.sh",
        "artifacts/elastos-aarch64-darwin",
        "artifacts/home.tar.gz",
    ] {
        let fixture = SignedGatewayPublication::new();
        let gate = ReleaseReadGate::new();
        let app = publication_test_router(&fixture, gate.clone());
        let request = || {
            Request::builder()
                .uri("/release-head.json")
                .body(Body::empty())
                .unwrap()
        };
        assert_eq!(
            app.clone().oneshot(request()).await.unwrap().status(),
            StatusCode::OK
        );
        let path = fixture.root.join(name);
        let original = std::fs::read(&path).unwrap();
        let mut tampered = original.clone();
        tampered[0] ^= 1;
        std::fs::write(&path, tampered).unwrap();
        for route in [
            "/release-head.json",
            "/release.json",
            "/install.sh",
            "/artifacts/elastos-aarch64-darwin",
        ] {
            assert_eq!(
                app.clone()
                    .oneshot(Request::builder().uri(route).body(Body::empty()).unwrap())
                    .await
                    .unwrap()
                    .status(),
                StatusCode::SERVICE_UNAVAILABLE,
                "{name} {route}"
            );
        }
        std::fs::write(path, original).unwrap();
        assert_eq!(
            app.clone().oneshot(request()).await.unwrap().status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            gate.admissions.load(std::sync::atomic::Ordering::Relaxed),
            1
        );
        let receipt = fixture.root.join("publish-state.json");
        let next = fixture.root.join("next-receipt.json");
        std::fs::write(&next, std::fs::read(&receipt).unwrap()).unwrap();
        std::fs::rename(next, receipt).unwrap();
        assert_eq!(
            app.clone().oneshot(request()).await.unwrap().status(),
            StatusCode::OK,
            "{name}"
        );
        assert_eq!(
            gate.admissions.load(std::sync::atomic::Ordering::Relaxed),
            2
        );
    }
}
#[cfg(unix)]
#[tokio::test]
async fn test_restored_publication_reactivates_after_backup_cleanup_and_head_commit() {
    use super::super::gateway_site::ReleaseReadGate;
    let fixture = SignedGatewayPublication::new();
    let gate = ReleaseReadGate::new();
    let app = publication_test_router(&fixture, gate.clone());
    let request = || {
        Request::builder()
            .uri("/release-head.json")
            .body(Body::empty())
            .unwrap()
    };
    assert_eq!(
        app.clone().oneshot(request()).await.unwrap().status(),
        StatusCode::OK
    );
    let binary = fixture.root.join("artifacts/elastos-aarch64-darwin");
    let backup = fixture.base.join("rollback-binary");
    std::fs::hard_link(&binary, &backup).unwrap();
    assert_eq!(
        app.clone().oneshot(request()).await.unwrap().status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    std::fs::remove_file(backup).unwrap();
    assert_eq!(
        app.clone().oneshot(request()).await.unwrap().status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    let head = fixture.root.join("release-head.json");
    let recovered = fixture.root.join("recovered-head.json");
    std::fs::write(&recovered, &fixture.head).unwrap();
    std::fs::rename(recovered, head).unwrap();
    for (route, expected) in [
        ("/release-head.json", &fixture.head),
        ("/install.sh", &fixture.installer),
        ("/artifacts/elastos-aarch64-darwin", &fixture.binary),
    ] {
        let response = app
            .clone()
            .oneshot(Request::builder().uri(route).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(body.as_ref(), expected.as_slice());
    }
    assert_eq!(
        gate.admissions.load(std::sync::atomic::Ordering::Relaxed),
        2
    );
}
#[cfg(unix)]
#[tokio::test]
async fn test_receipt_before_head_refusal_recovers_on_final_head_commit() {
    use super::super::gateway_site::ReleaseReadGate;
    let old = SignedGatewayPublication::new();
    let new = SignedGatewayPublication::new();
    let gate = ReleaseReadGate::new();
    let app = publication_test_router(&old, gate.clone());
    let request = || {
        Request::builder()
            .uri("/release-head.json")
            .body(Body::empty())
            .unwrap()
    };
    assert_eq!(
        app.clone().oneshot(request()).await.unwrap().status(),
        StatusCode::OK
    );
    for name in [
        "release.json",
        "install.sh",
        "publish-state.json",
        "artifacts/elastos-aarch64-darwin",
        "artifacts/components-aarch64-darwin.json",
        "artifacts/home.tar.gz",
    ] {
        std::fs::copy(new.root.join(name), old.root.join(name)).unwrap();
    }
    for _ in 0..2 {
        assert_eq!(
            app.clone().oneshot(request()).await.unwrap().status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
    }
    assert_eq!(
        gate.admissions.load(std::sync::atomic::Ordering::Relaxed),
        2
    );
    let staged_head = old.root.join("next-head.json");
    std::fs::write(&staged_head, &new.head).unwrap();
    std::fs::rename(staged_head, old.root.join("release-head.json")).unwrap();
    let response = app.clone().oneshot(request()).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(body.as_ref(), new.head.as_slice());
    assert_eq!(
        gate.admissions.load(std::sync::atomic::Ordering::Relaxed),
        3
    );
}
#[cfg(unix)]
#[tokio::test]
async fn test_refused_publication_is_not_rescanned_for_same_receipt() {
    use super::super::gateway_site::ReleaseReadGate;
    let fixture = SignedGatewayPublication::new();
    std::fs::write(fixture.root.join("artifacts/home.tar.gz"), b"tampered").unwrap();
    let gate = ReleaseReadGate::new();
    let app = publication_test_router(&fixture, gate.clone());
    for _ in 0..3 {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/release-head.json")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    }
    assert_eq!(
        gate.admissions.load(std::sync::atomic::Ordering::Relaxed),
        1
    );
}

/// Home has no free file descriptor for a moment. The request of that moment
/// is refused and the next one is served. Files that stay unreadable are not
/// read again for every request, a file that differs stays refused, and the
/// log names each cause once.
#[cfg(unix)]
#[tokio::test]
async fn a_release_is_served_again_after_a_read_that_failed() {
    use super::super::gateway_site::ReleaseReadGate;
    use crate::release_publication::few_descriptors;
    use std::sync::atomic::Ordering;
    const REFUSED: StatusCode = StatusCode::SERVICE_UNAVAILABLE;
    if let Some(printed) = few_descriptors::in_own_process(concat!(
        "api::gateway::gateway_tests::site_publication::",
        "a_release_is_served_again_after_a_read_that_failed"
    )) {
        let causes = printed
            .lines()
            .filter_map(|line| line.split_once("Release page refused a request: "))
            .map(|(_, cause)| cause)
            .collect::<Vec<_>>();
        assert_eq!(causes.len(), 4, "{causes:?}");
        for cause in &causes[..3] {
            assert!(cause.contains("Too many open files"), "{causes:?}");
        }
        assert!(causes[3].contains("hash differs"), "{causes:?}");
        return;
    }
    tracing_subscriber::fmt().with_ansi(false).init();
    let fixture = SignedGatewayPublication::new();
    let status = |app: &Router, path: &'static str| {
        let request = Request::builder().uri(path).body(Body::empty()).unwrap();
        let answer = app.clone().oneshot(request);
        async move { answer.await.unwrap().status() }
    };
    let head = "/release-head.json";
    let artifact = "/artifacts/home.tar.gz";

    // The first check of a release: enough descriptors to find it, too few to
    // check all of it.
    let gate = ReleaseReadGate::new();
    let admissions = |gate: &ReleaseReadGate| gate.admissions.load(Ordering::Relaxed);
    let app = publication_test_router(&fixture, gate.clone());
    let held = few_descriptors::hold_all_but(6);
    assert_eq!(status(&app, head).await, REFUSED);
    assert_eq!(admissions(&gate), 1);
    drop(held);
    assert_eq!(status(&app, head).await, StatusCode::OK);
    assert_eq!(admissions(&gate), 2);

    let gate = ReleaseReadGate::new();
    let app = publication_test_router(&fixture, gate.clone());
    let held = few_descriptors::hold_all_but(6);
    for _ in 0..4 {
        assert_eq!(status(&app, head).await, REFUSED);
    }
    assert_eq!(admissions(&gate), 2, "one more check at once, then a pause");
    drop(held);
    gate.expire_content_check();
    assert_eq!(status(&app, head).await, StatusCode::OK);
    assert_eq!(admissions(&gate), 3);

    // A release that is served already, with and without its full check.
    for full_check in [false, true] {
        let buffer = gate.hold_artifact_buffer();
        let waiting = tokio::spawn(status(&app, artifact));
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while gate.artifact_waiters() == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        if full_check {
            gate.expire_content_check();
        }
        let held = few_descriptors::hold_all_but(0);
        drop(buffer);
        assert_eq!(waiting.await.unwrap(), REFUSED);
        drop(held);
        for path in [artifact, head] {
            assert_eq!(status(&app, path).await, StatusCode::OK, "{path}");
        }
    }

    // One hidden edit, found by a full check. The later requests are due none:
    // only the lasting refusal keeps the release from them.
    let name = "artifacts/home.tar.gz";
    edit_publication_with_restored_mtime(&fixture, name);
    gate.model_coarse_ctime(name);
    gate.expire_content_check();
    for _ in 0..3 {
        assert_eq!(status(&app, head).await, REFUSED);
    }
    assert_eq!(admissions(&gate), 3);
}

#[tokio::test]
async fn test_wrong_public_pin_receipt_cid_version_and_mixed_receipt_503() {
    for field in [
        "publisher_did",
        "last_release_cid",
        "last_head_cid",
        "last_version",
    ] {
        let fixture = SignedGatewayPublication::new();
        let (other, _) = generate_keypair();
        let value = match field {
            "publisher_did" => json!(crate::crypto::encode_signing_key_did(&other)),
            "last_version" => json!("0.7.2"),
            _ => json!(gateway_fixture_cid(b"different public metadata")),
        };
        fixture.change_receipt(field, value);
        for path in [
            "/release-head.json",
            "/release.json",
            "/install.sh",
            "/artifacts/home.tar.gz",
        ] {
            assert_eq!(
                fixture.response(path).await.status(),
                StatusCode::SERVICE_UNAVAILABLE,
                "{field} {path}"
            );
        }
    }
    let old = SignedGatewayPublication::new();
    let new = SignedGatewayPublication::new();
    std::fs::copy(
        old.root.join("publish-state.json"),
        new.root.join("publish-state.json"),
    )
    .unwrap();
    assert_eq!(
        new.response("/install.sh").await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    let fixture = SignedGatewayPublication::new();
    fixture.change_receipt("last_head_cid", json!("malformed-cid"));
    assert_eq!(
        fixture.response("/release-head.json").await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
}
#[cfg(unix)]
#[tokio::test]
async fn test_invalid_signature_metadata_and_artifact_tamper_503() {
    for name in [
        "release-head.json",
        "release.json",
        "install.sh",
        "artifacts/elastos-aarch64-darwin",
        "artifacts/home.tar.gz",
    ] {
        let fixture = SignedGatewayPublication::new();
        std::fs::write(fixture.root.join(name), b"tampered public bytes").unwrap();
        for path in [
            "/release-head.json",
            "/release.json",
            "/install.sh",
            "/artifacts/elastos-aarch64-darwin",
        ] {
            let response = fixture.response(path).await;
            assert_eq!(
                response.status(),
                StatusCode::SERVICE_UNAVAILABLE,
                "{name} {path}"
            );
            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            assert_eq!(body.as_ref(), b"Release publication unavailable");
        }
    }
    let fixture = SignedGatewayPublication::new();
    let mut head: Value = serde_json::from_slice(&fixture.head).unwrap();
    head["signature"] = json!("00".repeat(64));
    std::fs::write(
        fixture.root.join("release-head.json"),
        serde_json::to_vec(&head).unwrap(),
    )
    .unwrap();
    assert_eq!(
        fixture.response("/release-head.json").await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
}
#[cfg(unix)]
#[tokio::test]
async fn test_unadvertised_and_stale_artifacts_404_and_nested_paths_400() {
    let fixture = SignedGatewayPublication::new();
    std::fs::write(fixture.root.join("artifacts/old-platform"), b"stale bytes").unwrap();
    for path in [
        "/artifacts/old-platform",
        "/artifacts/unadvertised",
        "/artifacts/install.sh",
    ] {
        assert_eq!(
            fixture.response(path).await.status(),
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
    for path in [
        "/artifacts/sub/file",
        "/artifacts/hidden..file",
        "/artifacts/.hidden",
    ] {
        assert_eq!(
            fixture.response(path).await.status(),
            StatusCode::BAD_REQUEST,
            "{path}"
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn test_linked_receipt_metadata_and_artifacts_503() {
    use std::os::unix::fs::symlink;
    for name in [
        "publish-state.json",
        "release.json",
        "install.sh",
        "artifacts/home.tar.gz",
    ] {
        let fixture = SignedGatewayPublication::new();
        let path = fixture.root.join(name);
        let marker = fixture.base.join("public-marker");
        std::fs::rename(&path, &marker).unwrap();
        symlink(&marker, &path).unwrap();
        assert_eq!(
            fixture.response("/install.sh").await.status(),
            StatusCode::SERVICE_UNAVAILABLE,
            "{name}"
        );
    }
    let fixture = SignedGatewayPublication::new();
    std::fs::hard_link(
        fixture.root.join("publish-state.json"),
        fixture.base.join("receipt-link"),
    )
    .unwrap();
    assert_eq!(
        fixture.response("/release.json").await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    for directory in ["artifacts", "publisher"] {
        let fixture = SignedGatewayPublication::new();
        let path = if directory == "publisher" {
            fixture.root.clone()
        } else {
            fixture.root.join(directory)
        };
        let retained = fixture.base.join("retained-public-directory");
        std::fs::rename(&path, &retained).unwrap();
        symlink(&retained, &path).unwrap();
        assert_eq!(
            fixture.response("/install.sh").await.status(),
            StatusCode::SERVICE_UNAVAILABLE,
            "{directory}"
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn test_unsafe_or_oversized_receipt_503() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = SignedGatewayPublication::new();
    let path = fixture.root.join("publish-state.json");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666)).unwrap();
    assert_eq!(
        fixture.response("/release.json").await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    let fixture = SignedGatewayPublication::new();
    std::fs::write(
        fixture.root.join("publish-state.json"),
        vec![b' '; 64 * 1024 + 1],
    )
    .unwrap();
    assert_eq!(
        fixture.response("/install.sh").await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
}

#[tokio::test]
async fn test_domain_binding_serves_bound_root() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("config.toml"),
        "gateway_allowed_hosts = [\"docs.example.com\"]\n",
    )
    .unwrap();
    let public_site = dir.path().join("Public").join("docs");
    std::fs::create_dir_all(&public_site).unwrap();
    std::fs::write(public_site.join("index.html"), "<html>bound site</html>").unwrap();

    let binding_path = edge_binding_path(dir.path(), "docs.example.com");
    std::fs::create_dir_all(binding_path.parent().unwrap()).unwrap();
    std::fs::write(
        &binding_path,
        r#"{"domain":"docs.example.com","target":"localhost://Public/docs"}"#,
    )
    .unwrap();

    let state = test_state(dir.path());
    let app = gateway_router(state);

    let resp = app
        .oneshot(
            Request::builder()
                .uri("/")
                .header("host", "docs.example.com")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get("x-elastos-site-origin")
            .and_then(|v| v.to_str().ok()),
        Some("localhost://Public/docs")
    );
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(&body[..], b"<html>bound site</html>");
}

#[tokio::test]
async fn test_site_head_document_and_headers() {
    let dir = tempfile::tempdir().unwrap();
    let site_root = elastos_common::localhost::my_website_root_path(dir.path());
    std::fs::create_dir_all(&site_root).unwrap();
    std::fs::write(site_root.join("index.html"), "<html>home site</html>").unwrap();
    let head_path = edge_site_head_path(dir.path(), MY_WEBSITE_URI);
    std::fs::create_dir_all(head_path.parent().unwrap()).unwrap();
    std::fs::write(
            &head_path,
            r#"{"payload":{"schema":"elastos.site.head.v1","target":"localhost://MyWebSite","bundle_cid":"bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi","release_name":"v1","channel_name":"live","content_digest":"sha256:abc123","entry_count":1,"total_bytes":21,"activated_at":123},"signature":"deadbeef","signer_did":"did:key:z6Mkexample"}"#,
        )
        .unwrap();

    let (state, _holder) = verified_store_state(
        dir.path(),
        &[(TEST_CIDV1, "index.html", b"<html>published bundle</html>")],
    )
    .await;
    let app = gateway_router(state);

    let root_resp = app
        .clone()
        .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(root_resp.status(), StatusCode::OK);
    assert_eq!(
        root_resp
            .headers()
            .get("x-elastos-site-head-schema")
            .and_then(|v| v.to_str().ok()),
        Some("elastos.site.head.v1")
    );
    assert_eq!(
        root_resp
            .headers()
            .get("x-elastos-site-head-digest")
            .and_then(|v| v.to_str().ok()),
        Some("sha256:abc123")
    );
    assert_eq!(
        root_resp
            .headers()
            .get("x-elastos-site-head-cid")
            .and_then(|v| v.to_str().ok()),
        Some(TEST_CIDV1)
    );
    assert_eq!(
        root_resp
            .headers()
            .get("x-elastos-site-head-release")
            .and_then(|v| v.to_str().ok()),
        Some("v1")
    );
    assert_eq!(
        root_resp
            .headers()
            .get("x-elastos-site-head-channel")
            .and_then(|v| v.to_str().ok()),
        Some("live")
    );

    let head_resp = app
        .oneshot(
            Request::builder()
                .uri("/.well-known/elastos/site-head.json")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(head_resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(head_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(text.contains("\"schema\":\"elastos.site.head.v1\""));
    assert!(text.contains("\"target\":\"localhost://MyWebSite\""));
    assert!(text.contains(&format!("\"bundle_cid\":\"{}\"", TEST_CIDV1)));
    assert!(text.contains("\"release_name\":\"v1\""));
    assert!(text.contains("\"channel_name\":\"live\""));
}

/// The file that names the published version is there and names none: visitors
/// get neither the page nor any other file of the working folder.
#[tokio::test]
async fn a_site_whose_published_version_is_unreadable_shows_nothing_of_the_working_folder() {
    let dir = tempfile::tempdir().unwrap();
    let site_root = elastos_common::localhost::my_website_root_path(dir.path());
    std::fs::create_dir_all(&site_root).unwrap();
    std::fs::write(site_root.join("index.html"), "<html>working page</html>").unwrap();
    std::fs::write(site_root.join("draft.html"), "working draft").unwrap();
    let (state, _holder) = verified_store_state(
        dir.path(),
        &[(TEST_CIDV1, "index.html", b"<html>published page</html>")],
    )
    .await;
    let app = gateway_router(state);
    let paths = ["/", "/draft.html", "/.well-known/elastos/site-head.json"];

    // Never published: the folder is the site.
    let (status, body) = gateway_get(&app, "/draft.html").await;
    assert_eq!((status, &body[..]), (StatusCode::OK, &b"working draft"[..]));

    write_bundle_site_head(dir.path());
    let head = edge_site_head_path(dir.path(), MY_WEBSITE_URI);
    let whole = std::fs::read(&head).unwrap();
    let published = [StatusCode::OK, StatusCode::NOT_FOUND, StatusCode::OK];
    for (path, expected) in paths.into_iter().zip(published) {
        assert_eq!(gateway_get(&app, path).await.0, expected, "{path}");
    }

    let refused = |name: &'static str| {
        let app = app.clone();
        async move {
            for path in paths {
                let (status, body) = gateway_get(&app, path).await;
                let text = String::from_utf8_lossy(&body);
                assert_eq!(
                    status,
                    StatusCode::SERVICE_UNAVAILABLE,
                    "{name} {path}: {text}"
                );
                assert!(!text.contains("working"), "{name} {path}: {text}");
            }
        }
    };
    std::fs::write(&head, &whole[..whole.len() / 2]).unwrap();
    refused("half").await;
    std::fs::write(&head, b"").unwrap();
    refused("empty").await;
    std::fs::remove_file(&head).unwrap();
    std::fs::create_dir(&head).unwrap();
    refused("not a file").await;

    std::fs::remove_dir(&head).unwrap();
    std::fs::write(&head, &whole).unwrap();
    let (status, body) = gateway_get(&app, "/").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"<html>published page</html>");
}

#[tokio::test]
async fn test_active_site_head_prefers_bundle_cid() {
    let dir = tempfile::tempdir().unwrap();
    let site_root = elastos_common::localhost::my_website_root_path(dir.path());
    std::fs::create_dir_all(&site_root).unwrap();
    std::fs::write(site_root.join("index.html"), "<html>working tree</html>").unwrap();

    let head_path = edge_site_head_path(dir.path(), MY_WEBSITE_URI);
    std::fs::create_dir_all(head_path.parent().unwrap()).unwrap();
    std::fs::write(
            &head_path,
            format!(
                r#"{{"payload":{{"schema":"elastos.site.head.v1","target":"localhost://MyWebSite","bundle_cid":"{}","release_name":"v2","channel_name":"live","content_digest":"sha256:abc123","entry_count":1,"total_bytes":28,"activated_at":123}},"signature":"deadbeef","signer_did":"did:key:z6Mkexample"}}"#,
                TEST_CIDV1
            ),
        )
        .unwrap();

    let (state, _holder) = verified_store_state(
        dir.path(),
        &[(TEST_CIDV1, "index.html", b"<html>published bundle</html>")],
    )
    .await;
    let app = gateway_router(state);
    let resp = app
        .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get("x-elastos-site-head-cid")
            .and_then(|v| v.to_str().ok()),
        Some(TEST_CIDV1)
    );
    assert_eq!(
        resp.headers()
            .get("x-elastos-site-head-release")
            .and_then(|v| v.to_str().ok()),
        Some("v2")
    );
    assert_eq!(
        resp.headers()
            .get("x-elastos-site-head-channel")
            .and_then(|v| v.to_str().ok()),
        Some("live")
    );
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(&body[..], b"<html>published bundle</html>");
}
#[cfg(unix)]
#[tokio::test]
async fn an_ordinary_home_serves_its_local_store_over_http_only_to_its_own_sessions() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _holder) =
        verified_store_state(dir.path(), &[(TEST_CIDV1, "", b"a file Bob shared")]).await;
    let app = gateway_router(state);
    let authority = passkey_authority_with_name(dir.path(), Some("owner"));
    let token = app_token_for_authority(dir.path(), LIBRARY_CAPSULE_ID, &authority);
    let routes = [
        format!("/content/{TEST_CIDV1}"),
        format!("/ipfs/{TEST_CIDV1}"),
        format!("/s/{TEST_CIDV1}/index.html"),
    ];

    // Published, then no longer shared: a read without a session gets
    // nothing either way, since sharing happens over Carrier with contacts.
    crate::library::publish_cid_for_contacts_for_test(dir.path(), "did:key:z6MkOwner", TEST_CIDV1);
    for path in &routes {
        let (status, body) = gateway_get(&app, path).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        assert_ne!(body, b"a file Bob shared", "{path}");
    }
    crate::library::withdraw_cid_for_test(dir.path(), TEST_CIDV1);
    for path in &routes {
        let (status, _) = gateway_get(&app, path).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }
    // This Home's own apps still read what it holds: from their opaque frame
    // the browser preflights the token header first, then reads.
    let preflight = |path: String, method: &'static str| {
        app.clone().oneshot(
            Request::builder()
                .method("OPTIONS")
                .uri(path)
                .header("host", "localhost:61180")
                .header("origin", "null")
                .header("access-control-request-method", method)
                .header("access-control-request-headers", "x-elastos-home-token")
                .body(Body::empty())
                .unwrap(),
        )
    };
    let allowed = preflight(format!("/content/{TEST_CIDV1}"), "GET")
        .await
        .unwrap();
    assert_eq!(allowed.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        allowed
            .headers()
            .get("access-control-allow-origin")
            .unwrap(),
        "null"
    );
    assert_eq!(
        allowed
            .headers()
            .get("access-control-allow-methods")
            .unwrap(),
        "GET, HEAD",
        "a content read is advertised as a read only"
    );
    let refused = preflight(format!("/content/{TEST_CIDV1}"), "POST")
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    let read = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri(format!("/content/{TEST_CIDV1}"))
                .header("x-elastos-home-token", token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(read.status(), StatusCode::OK);
    assert_eq!(
        read.headers().get("access-control-allow-origin").unwrap(),
        "null",
        "the opaque frame may read the answer"
    );
    let body = axum::body::to_bytes(read.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(&body[..], b"a file Bob shared");
}

/// Ann and Bo have accounts on this Home. A file that Ann shares is not here for
/// Bo, however its address is written, until a contact sends it to him too. One
/// that nobody is noted for stays readable for both.
#[cfg(unix)]
#[tokio::test]
async fn a_shared_file_is_served_only_to_the_people_of_this_home_that_it_is_for() {
    use crate::content::SharedContentGet;
    const BYTES: &[u8] = b"a file Ann shares";
    let hash = *cid::Cid::try_from(TEST_CIDV1).unwrap().hash();
    let written_otherwise = cid::Cid::new_v0(hash).unwrap().to_string();
    let dir = tempfile::tempdir().unwrap();
    let files = [
        (TEST_CIDV1, "", BYTES),
        (TEST_CIDV1, "index.html", BYTES),
        (written_otherwise.as_str(), "", BYTES),
    ];
    let (state, _holder) = verified_store_state(dir.path(), &files).await;
    let app = gateway_router(state);
    let ann = passkey_authority_with_name(dir.path(), Some("ann"));
    let guest = crate::auth::RuntimePrincipalRole::Guest;
    let bo = passkey_authority_with_name_role(dir.path(), Some("bo"), guest);
    let paths = [
        format!("/content/{TEST_CIDV1}"),
        format!("/ipfs/{TEST_CIDV1}"),
        format!("/s/{TEST_CIDV1}/"),
        format!("/s/{TEST_CIDV1}/index.html"),
        format!("/content/{written_otherwise}"),
    ];
    let reads = |person: &TestPasskeyAuthority, reads: bool, when: &'static str| {
        let token = app_token_for_authority(dir.path(), LIBRARY_CAPSULE_ID, person);
        let requests = paths.clone().map(|path| {
            let request = test_browser_request("localhost:61180", "null")
                .uri(&path)
                .header("x-elastos-home-token", &token);
            (path, request.body(Body::empty()).unwrap())
        });
        let app = app.clone();
        async move {
            for (path, request) in requests {
                let answer = app.clone().oneshot(request).await.unwrap();
                let status = answer.status();
                let body = axum::body::to_bytes(answer.into_body(), usize::MAX);
                let body = body.await.unwrap();
                assert_eq!(status == StatusCode::OK, reads, "{when} {path}: {status}");
                assert_eq!(body == BYTES, reads, "{when} {path}");
                assert!(reads || status == StatusCode::NOT_FOUND, "{when} {path}");
            }
        }
    };
    reads(&ann, true, "nobody is noted").await;
    reads(&bo, true, "nobody is noted").await;

    let (home, publisher) = (dir.path(), &ann.principal_id);
    crate::library::publish_cid_for_contacts_for_test(home, publisher, TEST_CIDV1);
    reads(&ann, true, "Ann shares it").await;
    reads(&bo, false, "Ann shares it").await;

    let came = async { Ok(SharedContentGet::Local) };
    let got = crate::library::store_for_person(home, TEST_CIDV1, &bo.principal_id, came).await;
    assert_eq!(got.unwrap(), SharedContentGet::Local);
    reads(&ann, true, "it came for Bo").await;
    reads(&bo, true, "it came for Bo").await;

    crate::library::break_published_index_for_test(home);
    reads(&ann, false, "the notes are unreadable").await;
    reads(&bo, false, "the notes are unreadable").await;
}

/// Only a file that the file store says is not here loses its note. One that is
/// here, one that nobody can tell about, and one that somebody shares now stay
/// what they were for everybody else.
#[cfg(unix)]
#[tokio::test]
async fn only_a_file_that_is_not_here_loses_its_note() {
    for case in ["not here", "here", "no answer", "shared now"] {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let file: (&str, &str, &[u8]) = (TEST_CIDV1, "", b"a file for somebody else");
        let files = if case == "here" { vec![file] } else { vec![] };
        let (state, holder) = verified_store_state(home, &files).await;
        if case == "no answer" {
            let registry = state.provider_registry.as_ref().unwrap();
            registry.unregister_sub_provider("ipfs").await.unwrap();
        }
        let app = gateway_router(state);
        let bo = passkey_authority_with_name(home, Some("bo"));
        let token = app_token_for_authority(home, LIBRARY_CAPSULE_ID, &bo);
        if case == "shared now" {
            let ann = "person:local:ann";
            crate::library::publish_cid_for_contacts_for_test(home, ann, TEST_CIDV1);
        } else {
            let failed = async { Err(anyhow::anyhow!("the file store failed")) };
            let ann = "person:local:ann";
            let got = crate::library::store_for_person(home, TEST_CIDV1, ann, failed).await;
            assert!(got.is_err());
        }
        let may_read = || crate::library::may_read_here(home, TEST_CIDV1, &bo.principal_id);
        assert_eq!(may_read(), Some(false), "{case}");

        let request = test_browser_request("localhost:61180", "null")
            .uri(format!("/content/{TEST_CIDV1}"))
            .header("x-elastos-home-token", &token)
            .body(Body::empty())
            .unwrap();
        let status = app.oneshot(request).await.unwrap().status();
        // Whoever may read it here is also led to the Homes that have it.
        let asked = holder.reads.load(std::sync::atomic::Ordering::SeqCst) > 0;
        assert_eq!(asked, case == "not here", "{case}: {status}");
        assert!(asked || status == StatusCode::NOT_FOUND, "{case}: {status}");
        // Nor does a look at a file that is shared now open it once that ends.
        crate::library::withdraw_cid_for_test(home, TEST_CIDV1);
        assert_eq!(may_read(), Some(asked), "{case}");
    }
}

#[tokio::test]
async fn an_ordinary_home_serves_a_file_inside_a_cid_bundle_only_to_its_own_app_token() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _holder) = verified_store_state(
        dir.path(),
        &[(TEST_CIDV1, "metadata.json", b"{\"title\":\"Cover\"}")],
    )
    .await;
    let app = gateway_router(state);
    let authority = passkey_authority_with_name(dir.path(), Some("owner"));
    let token = app_token_for_authority(dir.path(), LIBRARY_CAPSULE_ID, &authority);
    let path = format!("/content/{TEST_CIDV1}/metadata.json");

    let (status, body) = gateway_get(&app, &path).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_ne!(body, b"{\"title\":\"Cover\"}");

    let read = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri(path)
                .header("x-elastos-home-token", token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(read.status(), StatusCode::OK);
    let body = axum::body::to_bytes(read.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(&body[..], b"{\"title\":\"Cover\"}");
}

/// A CID carries no name, so its content type comes from its bytes.
///
/// Answering `application/octet-stream` for everything is what sent every
/// channel cover to the browser's downloads tray instead of onto the card.
#[test]
fn test_cid_content_type_comes_from_the_bytes() {
    let png = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13];
    assert_eq!(sniffed_cid_content_type(&png), "image/png");
    assert_eq!(
        sniffed_cid_content_type(&[0xff, 0xd8, 0xff, 0xe0, 0, 16, b'J', b'F', b'I', b'F', 0, 1]),
        "image/jpeg"
    );
    assert_eq!(
        sniffed_cid_content_type(b"GIF89a\x01\x00\x01\x00\x00\x00"),
        "image/gif"
    );
    let mut webp = b"RIFF\x24\x00\x00\x00WEBP".to_vec();
    webp.extend_from_slice(b"VP8 ");
    assert_eq!(sniffed_cid_content_type(&webp), "image/webp");
    assert_eq!(
        sniffed_cid_content_type(b"%PDF-1.7\n1 0 obj"),
        "application/pdf"
    );
    assert_eq!(
        sniffed_cid_content_type(b"\x00\x00\x00\x20ftypisom\x00\x00\x02\x00"),
        "video/mp4"
    );
    assert_eq!(
        sniffed_cid_content_type(b"\x00\x00\x00\x20ftypM4A \x00\x00\x02\x00"),
        "audio/mp4"
    );
    assert_eq!(
        sniffed_cid_content_type(&[0x1a, 0x45, 0xdf, 0xa3, 1, 0, 0, 0, 0, 0, 0, 0x1f]),
        "video/webm"
    );
    assert_eq!(
        sniffed_cid_content_type(b"OggS\x00\x02\x00\x00\x00\x00\x00\x00\x00\x00"),
        "audio/ogg"
    );
    assert_eq!(
        sniffed_cid_content_type(b"ID3\x04\x00\x00\x00\x00\x00\x23TAG\x00"),
        "audio/mpeg"
    );
    // Too few bytes to recognise anything is not a guess.
    assert_eq!(
        sniffed_cid_content_type(b"ID3\x04"),
        "application/octet-stream"
    );

    // A document that can carry script is never typed as one from an unnamed
    // blob: this origin serves the Home's own pages.
    assert_eq!(
        sniffed_cid_content_type(b"<svg xmlns=\"http://www.w3.org/2000/svg\"><script/></svg>"),
        "application/octet-stream"
    );
    assert_eq!(
        sniffed_cid_content_type(b"<!DOCTYPE html><html><script>alert(1)</script>"),
        "application/octet-stream"
    );
    // Anything else stays what it always was.
    assert_eq!(
        sniffed_cid_content_type(b"{\"schema\":\"whatever\"}"),
        "application/octet-stream"
    );
    assert_eq!(sniffed_cid_content_type(b""), "application/octet-stream");
    assert_eq!(
        sniffed_cid_content_type(b"RIFF"),
        "application/octet-stream"
    );
}

#[cfg(unix)]
fn edit_publication_with_restored_mtime(fixture: &SignedGatewayPublication, name: &str) {
    use std::os::unix::fs::FileExt;
    let path = fixture.root.join(name);
    let before = std::fs::metadata(&path).unwrap();
    let mut bytes = std::fs::read(&path).unwrap();
    if name == "publish-state.json" {
        // Equal-length valid JSON with a changed committed version.
        let offset = bytes.windows(5).position(|part| part == b"0.7.1").unwrap();
        bytes[offset + 4] = b'2';
    } else {
        bytes[0] ^= 1;
    }
    let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.write_all_at(&bytes, 0).unwrap();
    file.set_times(std::fs::FileTimes::new().set_modified(before.modified().unwrap()))
        .unwrap();
    file.sync_all().unwrap();
    let after = std::fs::metadata(&path).unwrap();
    assert_eq!(after.len(), before.len());
    assert_eq!(after.modified().unwrap(), before.modified().unwrap());
}

#[cfg(unix)]
#[tokio::test]
async fn test_cached_publication_refuses_same_size_same_mtime_before_serving() {
    use super::super::gateway_site::ReleaseReadGate;
    for (name, route) in [
        ("publish-state.json", "/release-head.json"),
        ("release-head.json", "/release-head.json"),
        ("release.json", "/release.json"),
        ("install.sh", "/install.sh"),
        (
            "artifacts/elastos-aarch64-darwin",
            "/artifacts/elastos-aarch64-darwin",
        ),
        (
            "artifacts/components-aarch64-darwin.json",
            "/artifacts/components-aarch64-darwin.json",
        ),
        ("artifacts/home.tar.gz", "/artifacts/home.tar.gz"),
    ] {
        let fixture = SignedGatewayPublication::new();
        let gate = ReleaseReadGate::new();
        let app = publication_test_router(&fixture, gate.clone());
        let request = || Request::builder().uri(route).body(Body::empty()).unwrap();
        assert_eq!(
            app.clone().oneshot(request()).await.unwrap().status(),
            StatusCode::OK
        );
        edit_publication_with_restored_mtime(&fixture, name);
        // Model only OS-owned coarse ctime; real mtime was restored above.
        gate.model_coarse_ctime(name);
        let response = app.clone().oneshot(request()).await.unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE, "{name}");
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(body.as_ref(), b"Release publication unavailable", "{name}");
        if name != "publish-state.json" {
            assert_eq!(
                gate.full_check_count(),
                0,
                "served-file verification: {name}"
            );
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn test_cached_publication_scans_only_on_interval_and_refuses_unrequested_tamper() {
    use super::super::gateway_site::ReleaseReadGate;
    let fixture = SignedGatewayPublication::new();
    let gate = ReleaseReadGate::new();
    let app = publication_test_router(&fixture, gate.clone());
    for (route, status) in [
        ("/release-head.json", StatusCode::OK),
        ("/release.json", StatusCode::OK),
        ("/install.sh", StatusCode::OK),
        ("/artifacts/home.tar.gz", StatusCode::OK),
        ("/artifacts/absent", StatusCode::NOT_FOUND),
    ] {
        assert_eq!(
            app.clone()
                .oneshot(Request::builder().uri(route).body(Body::empty()).unwrap())
                .await
                .unwrap()
                .status(),
            status
        );
        assert_eq!(gate.full_check_count(), 0);
    }
    gate.expire_content_check();
    let request = || {
        Request::builder()
            .uri("/release-head.json")
            .body(Body::empty())
            .unwrap()
    };
    assert_eq!(
        app.clone().oneshot(request()).await.unwrap().status(),
        StatusCode::OK
    );
    assert_eq!(gate.full_check_count(), 1);
    assert_eq!(
        app.clone().oneshot(request()).await.unwrap().status(),
        StatusCode::OK
    );
    assert_eq!(gate.full_check_count(), 1);
    edit_publication_with_restored_mtime(&fixture, "artifacts/home.tar.gz");
    gate.model_coarse_ctime("artifacts/home.tar.gz");
    // Until the interval expires, an unrelated stealth edit does not change
    // these independently verified head bytes. Requesting the edited file is
    // covered by the before-serving refusal row above.
    let response = app.clone().oneshot(request()).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .as_ref(),
        fixture.head.as_slice()
    );
    assert_eq!(gate.full_check_count(), 1);
    gate.expire_content_check();
    assert_eq!(
        app.clone().oneshot(request()).await.unwrap().status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(gate.full_check_count(), 2);
    assert_eq!(
        app.clone().oneshot(request()).await.unwrap().status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(gate.full_check_count(), 2);
}

#[cfg(unix)]
#[tokio::test]
async fn test_concurrent_cached_publication_reserves_one_interval_scan() {
    use super::super::gateway_site::ReleaseReadGate;
    let fixture = SignedGatewayPublication::new();
    let gate = ReleaseReadGate::new();
    let app = publication_test_router(&fixture, gate.clone());
    let request = || {
        Request::builder()
            .uri("/release-head.json")
            .body(Body::empty())
            .unwrap()
    };
    assert_eq!(
        app.clone().oneshot(request()).await.unwrap().status(),
        StatusCode::OK
    );
    gate.expire_content_check();
    // A busy artifact buffer leaves metadata and the interval scan available.
    let (held_tx, held_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let buffer_gate = gate.clone();
    let buffer = std::thread::spawn(move || {
        let _held = buffer_gate.hold_artifact_buffer();
        held_tx.send(()).unwrap();
        // Disconnect also releases the guard if the test fails.
        let _released = release_rx.recv();
    });
    held_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap();
    let mut requests = Vec::new();
    for _ in 0..8 {
        requests.push(tokio::spawn(app.clone().oneshot(request())));
    }
    for request in requests {
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(5), request)
                .await
                .unwrap()
                .unwrap()
                .unwrap()
                .status(),
            StatusCode::OK
        );
    }
    assert_eq!(
        gate.admissions.load(std::sync::atomic::Ordering::Relaxed),
        1
    );
    assert_eq!(gate.full_check_count(), 1);
    assert_eq!(gate.permit.available_permits(), 1);
    release_tx.send(()).unwrap();
    buffer.join().unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn test_concurrent_artifact_requests_bound_blocking_tasks_and_artifact_buffer() {
    use super::super::gateway_site::{ReleaseReadGate, MAX_CONCURRENT_RELEASE_BLOCKING_READS};
    let fixture = SignedGatewayPublication::new();
    let mut gate = ReleaseReadGate::new();
    gate.blocking_read_delay = std::time::Duration::from_millis(15);
    let app = publication_test_router(&fixture, gate.clone());

    let mut requests = Vec::new();
    for index in 0..12 {
        let artifact_router = app.clone();
        requests.push((
            tokio::spawn(async move {
                artifact_router
                    .oneshot(
                        Request::builder()
                            .uri("/artifacts/elastos-aarch64-darwin")
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap()
            }),
            fixture.binary.as_slice(),
        ));
        let (meta_path, meta_expected) = match index % 3 {
            0 => ("/release-head.json", fixture.head.as_slice()),
            1 => ("/release.json", fixture.release.as_slice()),
            _ => ("/install.sh", fixture.installer.as_slice()),
        };
        let meta_router = app.clone();
        requests.push((
            tokio::spawn(async move {
                meta_router
                    .oneshot(
                        Request::builder()
                            .uri(meta_path)
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap()
            }),
            meta_expected,
        ));
    }

    for (request, expected) in requests {
        let response = tokio::time::timeout(std::time::Duration::from_secs(10), request)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(body.as_ref(), expected);
    }

    assert_eq!(
        gate.admissions.load(std::sync::atomic::Ordering::Relaxed),
        1
    );
    assert_eq!(gate.peak_artifact_reads(), 1);
    assert!(
        gate.peak_blocking_tasks() >= 2
            && gate.peak_blocking_tasks() <= MAX_CONCURRENT_RELEASE_BLOCKING_READS,
        "peak blocking tasks {} must stay in 2..={}",
        gate.peak_blocking_tasks(),
        MAX_CONCURRENT_RELEASE_BLOCKING_READS
    );
    assert_eq!(gate.active_blocking_tasks(), 0);
    assert_eq!(gate.active_artifact_reads(), 0);
    assert_eq!(gate.permit.available_permits(), 1);
    assert_eq!(
        gate.blocking_reads.available_permits(),
        MAX_CONCURRENT_RELEASE_BLOCKING_READS
    );
    assert_eq!(gate.artifact_buffer.available_permits(), 1);

    // Waiting artifact requests must suspend asynchronously without occupying
    // Tokio blocking threads, leaving metadata routes responsive.
    let held = gate.hold_artifact_buffer();
    let mut queued_requests = Vec::new();
    for _ in 0..12 {
        let router = app.clone();
        queued_requests.push(tokio::spawn(async move {
            router
                .oneshot(
                    Request::builder()
                        .uri("/artifacts/elastos-aarch64-darwin")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap()
        }));
    }
    let queued = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while gate.artifact_waiters() < 12 || gate.active_blocking_tasks() != 0 {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await;
    assert!(
        queued.is_ok(),
        "queued artifact requests should wait asynchronously without holding blocking threads"
    );
    assert!(queued_requests.iter().all(|request| !request.is_finished()));
    let head = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        app.clone().oneshot(
            Request::builder()
                .uri("/release-head.json")
                .body(Body::empty())
                .unwrap(),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(head.status(), StatusCode::OK);
    let head_body = axum::body::to_bytes(head.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(head_body.as_ref(), fixture.head.as_slice());

    drop(held);
    for request in queued_requests {
        let response = tokio::time::timeout(std::time::Duration::from_secs(10), request)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(body.as_ref(), fixture.binary.as_slice());
    }

    assert_eq!(gate.peak_artifact_reads(), 1);
    assert!(gate.peak_blocking_tasks() <= MAX_CONCURRENT_RELEASE_BLOCKING_READS);
    assert_eq!(gate.active_blocking_tasks(), 0);
    assert_eq!(gate.active_artifact_reads(), 0);
    assert_eq!(gate.artifact_waiters(), 0);
    assert_eq!(gate.permit.available_permits(), 1);
    assert_eq!(
        gate.blocking_reads.available_permits(),
        MAX_CONCURRENT_RELEASE_BLOCKING_READS
    );
    assert_eq!(gate.artifact_buffer.available_permits(), 1);
}
