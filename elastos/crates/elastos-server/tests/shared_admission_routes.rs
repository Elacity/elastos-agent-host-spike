//! CORE-1 acceptance on the built `elastos` program in an installed Home.
//!
//! One Home holds a signed release: a component and a page that both need the
//! capsule `dep`, and `ipfs-provider`, which starts the release's `kubo`. Every
//! route below is first admitted. Then one byte is changed, the publisher is replaced
//! by an unknown one, or a dependency is removed, and the same command must
//! refuse, name the reason and start or store nothing.
//!
//! This is the quick test. It does not show:
//!
//! - a person installing an app through Home and opening it from the launcher,
//!   the owner's approval with a passkey, or a Bus v2 app. The fixtures are Bus
//!   v1 programs, because `run --bundle` ends with its program. Path 2 of the
//!   v3 table (`scripts/v3-acceptance`) covers those on the release build.
//! - Home's own decision to start the second Runtime process. The test starts
//!   that process itself, with the environment Home gives it.
//! - setup and its downloads: the media test lays out what setup writes.
//! - updates, agents, the supervisor VM, Browser or sharing.
//!
//! `cargo test` builds `elastos` with this package's test-only features on. To
//! test the program as it ships, build it alone and name it from the repo root:
//!
//! ```text
//! cd elastos
//! cargo build --release --locked -p elastos-server --bin elastos --target-dir ../target/acceptance
//! ELASTOS_ACCEPTANCE_PROGRAM=target/acceptance/release/elastos \
//!   cargo test --locked -p elastos-server --test shared_admission_routes
//! ```
//!
//! `ELASTOS_ACCEPTANCE_PROVIDERS` names a folder with release builds of the
//! providers in the same way. Without it the test takes the ones
//! `just prepare-providers` built.

#![cfg(any(target_os = "macos", target_os = "linux"))]

use elastos_common::test_process::TestCommand as _;
use std::collections::BTreeMap;
use std::fs;
use std::io::Read as _;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use elastos_runtime::signature::SigningKey;
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};

#[path = "fixtures/app_worker.rs"]
mod app_worker;
#[path = "fixtures/copied_program.rs"]
mod copied_program;
#[path = "fixtures/held_port.rs"]
mod held_port;

const LIMIT: Duration = Duration::from_secs(120);

fn hex_sha(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn raw_cid(bytes: &[u8]) -> String {
    let hash = cid::multihash::Multihash::<64>::wrap(0x12, &Sha256::digest(bytes)).unwrap();
    cid::Cid::new_v1(0x55, hash).to_string()
}

fn signed(key: &SigningKey, domain: &str, payload: &Value) -> Value {
    let (signature, signer_did) = elastos_server::crypto::domain_separated_sign(
        key,
        domain,
        &serde_json::to_vec(payload).unwrap(),
    );
    json!({"payload": payload, "signature": signature, "signer_did": signer_did})
}

fn write(path: &Path, bytes: &[u8], mode: u32) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let _ = fs::remove_file(path);
    if mode & 0o111 != 0 {
        return app_worker::write_from_child(path, bytes, mode);
    }
    fs::write(path, bytes).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn component() -> Vec<u8> {
    wat::parse_str(
        r#"(component
          (import "elastos:bus/types@1.0.0" (instance $types
            (type $error (variant
              (case "denied" string) (case "not-found" string) (case "invalid" string)
              (case "unavailable" string) (case "timeout" string) (case "internal" string)))
            (export "bus-error" (type (eq $error)))))
          (alias export $types "bus-error" (type $bus-error))
          (core module $m
            (memory (export "memory") 1)
            (func (export "run") (result i32) (i32.const 0)))
          (core instance $i (instantiate $m))
          (func $run (result (result (error $bus-error)))
            (canon lift (core func $i "run") (memory $i "memory")))
          (instance $lifecycle (export "run" (func $run)))
          (export "elastos:bus/lifecycle@1.0.0" (instance $lifecycle)))"#,
    )
    .unwrap()
}

type Files = BTreeMap<&'static str, Vec<u8>>;

fn app(name: &str, requires: &[&str]) -> Files {
    let manifest = json!({
        "schema": "elastos.capsule/v1", "name": name, "version": "0.1.0",
        "role": "app", "type": "wasm", "runtime_abi": "elastos.component/v1",
        "bus_contract": "elastos:bus@v1",
        "wit_world_sha256": elastos_common::elastos_bus_v1_wit_sha256(),
        "execution": "component", "projections": ["cli"], "entrypoint": "app.component.wasm",
        "requires": requires.iter().map(|name| json!({"name": name, "kind": "capsule"})).collect::<Vec<_>>(),
    });
    Files::from([
        ("capsule.json", serde_json::to_vec(&manifest).unwrap()),
        ("app.component.wasm", component()),
    ])
}

fn content(name: &str, entrypoint: &'static str, bytes: &[u8], requires: &[&str]) -> Files {
    let manifest = json!({
        "schema": "elastos.capsule/v1", "name": name, "version": "0.1.0",
        "role": "content", "type": "data", "projections": ["content"], "entrypoint": entrypoint,
        "requires": requires.iter().map(|name| json!({"name": name, "kind": "capsule"})).collect::<Vec<_>>(),
    });
    Files::from([
        ("capsule.json", serde_json::to_vec(&manifest).unwrap()),
        (entrypoint, bytes.to_vec()),
    ])
}

/// An installed Home whose release `publisher` signed.
struct Home {
    dir: tempfile::TempDir,
    data: PathBuf,
    program: PathBuf,
    publisher: SigningKey,
    stranger: SigningKey,
    cids: BTreeMap<&'static str, String>,
}

/// The program under test: the one named for acceptance, else Cargo's.
fn elastos_program() -> PathBuf {
    let Some(named) = std::env::var_os("ELASTOS_ACCEPTANCE_PROGRAM") else {
        return env!("CARGO_BIN_EXE_elastos").into();
    };
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join(named);
    assert!(path.is_file(), "{} is not a file", path.display());
    eprintln!("testing {}", path.display());
    path
}

/// The provider `just prepare-providers` built from this source.
fn provider_program(name: &str) -> Vec<u8> {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    if let Some(named) = std::env::var_os("ELASTOS_ACCEPTANCE_PROVIDERS") {
        let path = repo.join(named).join(name);
        return fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    }
    let target = if name == "localhost-provider" {
        "fence-localhost-provider"
    } else {
        "provider-fence-tests"
    };
    let path = repo.join("target").join(target).join("debug").join(name);
    fs::read(&path).unwrap_or_else(|error| {
        panic!(
            "{name} is not at {}: {error}. Run `just prepare-providers` before this test.",
            path.display()
        )
    })
}

/// The providers a child Runtime starts, with what each provides.
const CHILD_PROVIDERS: [(&str, &str); 3] = [
    ("localhost-provider", "localhost://*"),
    ("did-provider", "elastos://did/*"),
    ("wallet-provider", "elastos://wallet/meta/status"),
];

impl Home {
    fn new() -> Self {
        Self::with_providers(&[])
    }

    fn with_providers(providers: &[(&'static str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let program = root.join("elastos");
        // Cargo can hard-link its output; an installed Runtime has one name.
        copied_program::copy_program(&elastos_program(), &program, 0o755);
        let data = if cfg!(target_os = "macos") {
            root.join("Library/Application Support/elastos")
        } else {
            root.join("data/elastos")
        };
        fs::create_dir_all(&data).unwrap();
        fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
        let mut home = Self {
            dir,
            data,
            program,
            publisher: SigningKey::from_bytes(&[43; 32]),
            stranger: SigningKey::from_bytes(&[44; 32]),
            cids: BTreeMap::new(),
        };
        home.install_release(providers);
        home
    }

    fn root(&self) -> PathBuf {
        fs::canonicalize(self.dir.path()).unwrap()
    }

    fn report(&self) -> PathBuf {
        self.root().join("provider-report")
    }

    /// A program that appends `label` and its arguments to the report.
    fn recording_program(&self, label: &str) -> Vec<u8> {
        let report = self.report();
        format!("#!/bin/sh\necho \"{label} $*\" >> '{}'\n", report.display()).into_bytes()
    }

    /// Where a stand-in kubo reports: the one folder of this Home that the
    /// box of the storage engine lets it write to.
    fn kubo_report(&self) -> PathBuf {
        let data = self.data.canonicalize().unwrap();
        data.join("ipfs-repo/calls-of-kubo")
    }

    /// The stand-in storage engine of the box tests, which first records each
    /// call. It is compiled, because the box lets the engine start and no
    /// shell. It answers its provider, so that one ends with its owner and
    /// gives the start lock back to the next. The provider leaves its engine
    /// running for the next one, so this one ends by itself after a minute.
    fn recording_kubo(&self, label: &str) -> Vec<u8> {
        let scratch = tempfile::tempdir().unwrap();
        let (source, program) = (scratch.path().join("kubo.c"), scratch.path().join("kubo"));
        let text = concat!(
            "#define main engine\n",
            include_str!("../src/ipfs_exchange/engine.c"),
            r#"
#undef main
int main(int count, char **words) {
    life = 60;
    FILE *report = fopen(REPORT, "a");
    if (report) {
        fputs(LABEL, report);
        for (int n = 1; n < count; n++) fprintf(report, " %s", words[n]);
        fputc('\n', report);
        fclose(report);
    }
    return engine(count, words);
}
"#
        );
        fs::write(&source, text).unwrap();
        let built = Command::new("cc")
            .arg(format!("-DLABEL={label:?}"))
            .arg(format!("-DREPORT={:?}", self.kubo_report()))
            .args(["-pthread", "-o"])
            .args([&program, &source])
            .test_status()
            .unwrap();
        assert!(built.success());
        fs::read(&program).unwrap()
    }

    /// Install one capsule folder as setup does, and return its signed row.
    fn install(&mut self, name: &'static str, files: &Files, executable: Option<&str>) -> Value {
        let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut tar = tar::Builder::new(encoder);
        for (path, bytes) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            tar.append_data(&mut header, format!("{name}/{path}"), bytes.as_slice())
                .unwrap();
        }
        let archive = tar.into_inner().unwrap().finish().unwrap();
        let (sha, cid) = (hex_sha(&archive), raw_cid(&archive));
        let folder = self.data.join("capsules").join(name);
        for (path, bytes) in files {
            write(&folder.join(path), bytes, 0o644);
        }
        write(
            &folder.join(".elastos-cid"),
            format!("{cid}\n").as_bytes(),
            0o644,
        );
        write(
            &folder.join(".elastos-artifact-sha256"),
            format!("{sha}\n").as_bytes(),
            0o644,
        );
        if let Some(executable) = executable {
            let receipt = format!("{}\n", hex_sha(&files[executable]));
            write(
                &folder.join(".elastos-executable-sha256"),
                receipt.as_bytes(),
                0o644,
            );
        }
        write(
            &self.data.join("capsules/.archives").join(&sha),
            &archive,
            0o644,
        );
        let bundle = elastos_bundle_identity::folder_cid_within(
            &folder,
            elastos_bundle_identity::Budget::RELEASE,
        )
        .unwrap()
        .to_string();
        self.cids.insert(name, bundle);
        json!({
            "release_path": format!("{name}.tar.gz"), "extract_path": name,
            "install_path": format!("capsules/{name}"),
            "checksum": format!("sha256:{sha}"), "size": archive.len(), "cid": cid,
        })
    }

    /// Install a real provider: its program in `bin` and its capsule folder.
    fn install_provider(&mut self, name: &'static str, provides: &str, platform: &str) -> Value {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let source = ["capsules", "elastos/capsules"]
            .map(|folder| repo.join(folder).join(name).join("capsule.json"));
        // media-provider ships as a program alone.
        let manifest = source.iter().find_map(|path| fs::read(path).ok());
        assert!(manifest.is_some() || name == "media-provider");
        let metadata = manifest
            .map(|manifest| self.install(name, &Files::from([("capsule.json", manifest)]), None));
        let program = provider_program(name);
        write(&self.data.join("bin").join(name), &program, 0o755);
        let mut runtime = json!({"role": "provider", "substrate": "native",
            "runtime_abi": "elastos.provider-stdio/v1", "execution": "native-provider",
            "provides": provides});
        if name == "media-provider" {
            runtime["runtime_only"] = json!(true);
        }
        let mut row = json!({
            "install_path": format!("bin/{name}"),
            "provider_runtime": runtime,
            "platforms": {(platform): {
                "release_path": name, "install_path": format!("bin/{name}"),
                "checksum": format!("sha256:{}", hex_sha(&program)),
                "size": program.len(), "cid": raw_cid(&program)}},
        });
        if let Some(metadata) = metadata {
            row["capsule_metadata"] = json!({"install_path": format!("capsules/{name}"),
                "platforms": {"*": metadata}});
        }
        row
    }

    fn install_release(&mut self, providers: &[(&'static str, &str)]) {
        let platform = elastos_server::setup::detect_platform();
        let mut external = serde_json::Map::new();
        for (name, files) in [
            ("dep", app("dep", &[])),
            ("member", app("member", &["dep"])),
            (
                "page",
                content("page", "index.html", b"<p>signed page</p>", &["dep"]),
            ),
        ] {
            let row = self.install(name, &files, None);
            external.insert(name.into(), json!({"platforms": {(&platform): row}}));
        }

        // kubo has the shape of the shipped row: one program out of a signed
        // archive, whose whole tree is also the capsule folder `kubo`.
        // The test needs no real kubo: what matters is which file the shipped
        // provider executes, up to and including the daemon.
        let kubo = self.recording_kubo("signed kubo");
        let kubo = kubo.as_slice();
        let metadata = self.install("kubo", &content("kubo", "ipfs", kubo, &[]), Some("ipfs"));
        write(&self.data.join("bin/kubo"), kubo, 0o755);
        let mut row = metadata.clone();
        row["extract_path"] = json!("kubo/ipfs");
        row["install_path"] = json!("bin/kubo");
        external.insert(
            "kubo".into(),
            json!({"platforms": {(&platform): row}, "capsule_metadata": {
                "role": "content", "type": "data", "install_path": "capsules/kubo",
                "platforms": {(&platform): metadata}}}),
        );

        // The program that every app of this Home runs in.
        app_worker::install_binary(&self.data);
        let (name, worker) = (app_worker::WORKER, app_worker::worker_binary());
        let row = json!({"release_path": format!("{name}-{platform}"), "size": worker.len(),
            "install_path": format!("bin/{name}"), "cid": raw_cid(worker),
            "checksum": format!("sha256:{}", hex_sha(worker))});
        external.insert(name.into(), json!({"platforms": {(&platform): row}}));

        // The provider this source builds. It looks for kubo and starts it.
        let row = self.install_provider("ipfs-provider", "elastos://ipfs/*", &platform);
        external.insert("ipfs-provider".into(), row);
        for (name, provides) in providers {
            let row = self.install_provider(name, provides, &platform);
            external.insert((*name).into(), row);
        }
        let mut host = Vec::new();
        if providers
            .iter()
            .any(|(name, _)| *name == "browser-engine-adapter")
        {
            for (name, row) in self.install_browser_host() {
                external.insert(
                    name.into(),
                    json!({"platforms": {(platform.as_str()): row}}),
                );
                host.push(name);
            }
        }
        self.publish(&platform, external, &host);
        let keys = [&self.publisher, &self.stranger]
            .map(|key| hex::encode(key.verifying_key().to_bytes()));
        write(
            &self.data.join("config.toml"),
            format!(
                "dev_mode = false\ncarrier_bind_addr = \"127.0.0.1:0\"\ntrusted_keys = {}\n",
                json!(keys)
            )
            .as_bytes(),
            0o600,
        );
    }

    /// Stand-ins for the programs the shipped adapter makes run: two at their
    /// own path, and the others out of an archive with their link in `bin`.
    fn install_browser_host(&self) -> Vec<(&'static str, Value)> {
        let mut rows = Vec::new();
        for name in [
            "browser-vm-engine-supervisor",
            "browser-vz-engine-supervisor",
        ] {
            let program = self.recording_program(name);
            let path = format!("bin/{name}");
            write(&self.data.join(&path), &program, 0o755);
            let row = json!({"release_path": name, "install_path": path, "size": program.len(),
                "checksum": format!("sha256:{}", hex_sha(&program)), "cid": raw_cid(&program)});
            rows.push((name, row));
        }
        for name in ["node", "python3", "turnserver", "debugfs"] {
            let program = self.recording_program(name);
            let path = self.data.join(format!("libexec/{name}/bin/{name}"));
            write(&path, &program, 0o755);
            std::os::unix::fs::symlink(&path, self.data.join("bin").join(name)).unwrap();
            // Beside the program: one more file, and the package's list of both.
            let root = self.data.join(format!("libexec/{name}"));
            write(&root.join("lib/part"), name.as_bytes(), 0o644);
            let list = serde_json::to_vec(&json!({"files": [
                {"path": format!("bin/{name}"), "sha256": hex_sha(&program), "size": program.len()},
                {"path": "lib/part", "sha256": hex_sha(name.as_bytes()), "size": name.len()},
            ]}))
            .unwrap();
            write(&root.join("_elastos_object.json"), &list, 0o644);
            let archive = format!("the archive {name} came in").into_bytes();
            rows.push((
                name,
                json!({"release_path": format!("{name}.tar.gz"),
                    "install_path": format!("libexec/{name}"), "extract_path": name,
                    "binary_path": format!("bin/{name}"), "size": archive.len(),
                    "checksum": format!("sha256:{}", hex_sha(&archive)), "cid": raw_cid(&archive),
                    "files_checksum": format!("sha256:{}", hex_sha(&list)),
                    "executable_checksum": format!("sha256:{}", hex_sha(&program))}),
            ));
        }
        rows
    }

    fn publish(&self, platform: &str, external: serde_json::Map<String, Value>, host: &[&str]) {
        let did = elastos_server::crypto::encode_signing_key_did(&self.publisher);
        let (mut v1, mut v2) = (Vec::new(), Vec::new());
        for (name, component) in &external {
            let metadata = &component["capsule_metadata"]["platforms"];
            let rows = [
                (platform, &component["platforms"][platform]),
                (platform, &metadata[platform]),
                ("*", &metadata["*"]),
            ];
            let mut seen = Vec::new();
            for (platform, row) in rows.into_iter().filter(|(_, row)| row.is_object()) {
                // One archive can serve both rows. It has one signed record.
                if seen.contains(&&row["release_path"]) {
                    continue;
                }
                seen.push(&row["release_path"]);
                let folder = row["extract_path"].is_string();
                let mut payload = json!({
                    "schema": "elastos.capsule.record/v1", "name": name, "platform": platform,
                    "capsule_version": null, "signer_did": did,
                    "release_path": row["release_path"],
                    "sha256": row["checksum"].as_str().unwrap().trim_start_matches("sha256:"),
                    "size": row["size"], "cid": row["cid"],
                });
                v1.push(signed(
                    &self.publisher,
                    "elastos.capsule.record.v1",
                    &payload,
                ));
                payload["schema"] = json!("elastos.capsule.record/v2");
                payload["bundle_cid"] = match self.cids.get(name.as_str()) {
                    Some(cid) if folder => json!(cid),
                    _ => row["cid"].clone(),
                };
                v2.push(signed(
                    &self.publisher,
                    "elastos.capsule.record.v2",
                    &payload,
                ));
            }
        }
        let components = serde_json::to_vec(&json!({
            "schema": "elastos.components/v1", "external": external, "capsules": {},
            "profiles": {"browser-host": {"components": host}}
        }))
        .unwrap();
        let program = fs::read(&self.program).unwrap();
        let entry = |bytes: &[u8]| json!({"cid": raw_cid(bytes), "sha256": hex_sha(bytes), "size": bytes.len()});
        let release = serde_json::to_vec(&signed(
            &self.publisher,
            "elastos.release.v1",
            &json!({
                "schema": "elastos.release/v1", "version": "0.7.0", "channel": "stable",
                "platforms": {(elastos_server::update::detect_release_platform()): {
                    "binary": entry(&program), "components": entry(&components)}},
                "capsule_records": v1, "capsule_records_v2": v2,
            }),
        ))
        .unwrap();
        let head = serde_json::to_vec(&signed(
            &self.publisher,
            "elastos.release.head.v1",
            &json!({
                "schema": "elastos.release.head/v1", "version": "0.7.0", "channel": "stable",
                "latest_release_cid": raw_cid(&release), "release_sha256": hex_sha(&release),
            }),
        ))
        .unwrap();
        write(&self.data.join("components.json"), &components, 0o600);
        write(
            &elastos_common::localhost::installation_release_head_path(&self.data),
            &head,
            0o600,
        );
        write(
            &elastos_common::localhost::installation_release_manifest_path(&self.data),
            &release,
            0o600,
        );
        fs::set_permissions(
            self.data.join("installation"),
            fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        self.trust(&self.publisher, &raw_cid(&head));
    }

    /// Name `publisher` as the one whose releases this Home accepts.
    fn trust(&self, publisher: &SigningKey, head_cid: &str) {
        let source = elastos_server::sources::TrustedSource {
            name: "installed".into(),
            publisher_dids: vec![elastos_server::crypto::encode_signing_key_did(publisher)],
            channel: "stable".into(),
            discovery_uri: String::new(),
            connect_ticket: String::new(),
            gateways: Vec::new(),
            install_path: self.program.to_str().unwrap().into(),
            installed_version: "0.7.0".into(),
            head_cid: head_cid.into(),
            publisher_node_id: String::new(),
            ipns_name: String::new(),
        };
        let config = elastos_server::sources::TrustedSourcesConfig {
            schema: "elastos.trusted-sources/v1".into(),
            default_source: source.name.clone(),
            sources: vec![source],
        };
        elastos_server::sources::save_trusted_sources(&self.data, &config).unwrap();
    }

    /// Start Home with `settings` in its environment, wait until its log holds
    /// one of `words`, stop it, and return the log.
    fn serve_until(&self, words: [&str; 2], settings: &[(&str, &str)]) -> String {
        let log = self.root().join("serve.log");
        let output = fs::File::create(&log).unwrap();
        let mut process = Run {
            child: self
                .command(&args(["serve", "--addr", "127.0.0.1:0"]))
                .envs(settings.iter().copied())
                .stdout(output.try_clone().unwrap())
                .stderr(output)
                .spawn()
                .unwrap(),
            stopped: false,
            stdout: None,
            stderr: None,
        };
        let read = || fs::read_to_string(&log).unwrap();
        let deadline = Instant::now() + LIMIT;
        while !words.iter().any(|word| read().contains(word)) {
            assert!(
                process.child.try_wait().unwrap().is_none() && Instant::now() < deadline,
                "Home said none of {words:?}:\n{}",
                read()
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        process.stop();
        read()
    }

    fn signature(&self, cid: &str, key: &SigningKey) -> Vec<u8> {
        let (signature, signer_did) = elastos_server::crypto::domain_separated_sign(
            key,
            "elastos.capsule.bundle.v1",
            cid.as_bytes(),
        );
        serde_json::to_vec(&json!({
            "schema": "elastos.capsule.bundle-signature/v1", "cid": cid,
            "signer_did": signer_did, "signature": signature,
        }))
        .unwrap()
    }

    fn slot_signature(&self, name: &str) -> PathBuf {
        self.data
            .join("capsules/by-cid")
            .join(format!("{}.sig.json", self.cids[name]))
    }

    fn command(&self, args: &[String]) -> Command {
        let mut command = Command::new(&self.program);
        command
            .args(args)
            .env_clear()
            .env("HOME", self.root())
            .env("XDG_DATA_HOME", self.root().join("data"))
            .env("PATH", "/usr/bin:/bin")
            .env("TMPDIR", self.root())
            // A kubo named by the environment must lose to the checked one.
            .env("ELASTOS_IPFS_KUBO_PATH", self.root().join("planted-kubo"))
            .current_dir(self.root())
            .stdin(Stdio::null())
            .process_group(0);
        command
    }

    fn spawn(&self, args: &[String]) -> Run {
        let mut child = self
            .command(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        let read = |mut pipe: Box<dyn std::io::Read + Send>| {
            std::thread::spawn(move || {
                let mut bytes = Vec::new();
                let _ = pipe.read_to_end(&mut bytes);
                String::from_utf8_lossy(&bytes).into_owned()
            })
        };
        Run {
            child,
            stopped: false,
            stdout: Some(read(Box::new(stdout))),
            stderr: Some(read(Box::new(stderr))),
        }
    }
}

struct Run {
    child: Child,
    stopped: bool,
    stdout: Option<std::thread::JoinHandle<String>>,
    stderr: Option<std::thread::JoinHandle<String>>,
}

impl Run {
    /// Wait for the command to end, or for `ready` to hold and then stop it.
    /// Returns whether it succeeded and what it printed.
    fn finish(mut self, ready: impl Fn() -> bool) -> (bool, String) {
        let deadline = Instant::now() + LIMIT;
        let ok = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status.success();
            }
            if ready() {
                break true;
            }
            // A command that hangs refused nothing.
            if Instant::now() > deadline {
                self.stop();
                panic!("the command neither ended nor became ready in {LIMIT:?}");
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        self.stop();
        let mut text = self.stdout.take().unwrap().join().unwrap();
        text.push_str(&self.stderr.take().unwrap().join().unwrap());
        (ok, text)
    }

    fn stop(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        let group = -(self.child.id() as i32);
        // SAFETY: the child leads its own process group.
        unsafe { libc::kill(group, libc::SIGTERM) };
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.child.try_wait().unwrap().is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        unsafe { libc::kill(group, libc::SIGKILL) };
        let _ = self.child.wait();
    }
}

/// A failed assertion must not leave a program of this test running.
impl Drop for Run {
    fn drop(&mut self) {
        self.stop();
    }
}

fn flip(path: &Path) {
    let mode = fs::metadata(path).unwrap().permissions().mode();
    fs::set_permissions(path, fs::Permissions::from_mode(mode | 0o600)).unwrap();
    let mut bytes = fs::read(path).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(path, bytes).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

/// Change `path`, run `check`, and put the original back.
fn with_change(path: &Path, change: impl FnOnce(&Path), check: impl FnOnce()) {
    let kept = path.with_extension("kept-by-test");
    if path.is_dir() {
        let status = Command::new("cp")
            .arg("-Rp")
            .args([path, &kept])
            .test_status()
            .unwrap();
        assert!(status.success());
    } else if path.exists() {
        fs::copy(path, &kept).unwrap();
    }
    // The copy sits outside every scanned folder.
    let shelf = tempfile::tempdir().unwrap();
    let aside = shelf.path().join("kept");
    if kept.exists() {
        let status = Command::new("mv")
            .args([&kept, &aside])
            .test_status()
            .unwrap();
        assert!(status.success());
    }
    change(path);
    check();
    if path.is_dir() {
        fs::remove_dir_all(path).unwrap();
    } else {
        let _ = fs::remove_file(path);
    }
    if aside.exists() {
        let status = Command::new("mv")
            .args([&aside, &path.to_path_buf()])
            .test_status()
            .unwrap();
        assert!(status.success());
    }
}

fn remove(path: &Path) {
    if path.is_dir() {
        fs::remove_dir_all(path).unwrap();
    } else {
        fs::remove_file(path).unwrap();
    }
}

fn refused((ok, text): (bool, String), route: &str, reasons: &[&str]) {
    assert!(!ok, "{route} was accepted:\n{text}");
    assert!(
        reasons.iter().any(|reason| text.contains(reason)),
        "{route} refused for another reason than {reasons:?}:\n{text}"
    );
}

fn args<const N: usize>(words: [&str; N]) -> Vec<String> {
    words.map(str::to_owned).to_vec()
}

/// Installing: a stage stores nothing it did not admit.
/// Launching: from the store, from a folder.
#[test]
fn a_component_is_refused_on_every_install_and_start_route() {
    let home = Home::new();
    let store = home.data.join("capsules/by-cid");
    let folder = home.data.join("capsules/member");
    let source = home.root().join("offered");
    let copied = Command::new("cp")
        .arg("-Rp")
        .args([&folder, &source])
        .test_status()
        .unwrap();
    assert!(copied.success());
    let cid = home.cids["member"].clone();
    let offered = home.root().join("offered.sig.json");
    let stranger = home.root().join("stranger.sig.json");
    write(&offered, &home.signature(&cid, &home.publisher), 0o600);
    write(&stranger, &home.signature(&cid, &home.stranger), 0o600);
    let stage = |signature: &Path| {
        home.spawn(&args([
            "stage-bundle",
            source.to_str().unwrap(),
            "--signature",
            signature.to_str().unwrap(),
        ]))
        .finish(|| false)
    };
    let stored = || fs::read_dir(&store).map_or(0, |entries| entries.count());

    with_change(&source.join("app.component.wasm"), flip, || {
        refused(
            stage(&offered),
            "stage, changed byte",
            &["bundle_signature_names_another_cid"],
        );
    });
    refused(
        stage(&stranger),
        "stage, unknown publisher",
        &["bundle_signature_not_accepted"],
    );
    with_change(&home.data.join("capsules/dep"), remove, || {
        refused(
            stage(&offered),
            "stage, missing dependency",
            &["bundle_release_bytes"],
        );
    });
    assert_eq!(stored(), 0, "a refused stage stored something");
    let (ok, text) = stage(&offered);
    assert!(ok, "the signed member did not stage:\n{text}");
    assert_eq!(stored(), 2, "one slot and its signature");

    let slot = store.join(&cid).join("app.component.wasm");
    for (route, command, changed) in [
        ("run --bundle", args(["run", "--bundle", &cid]), slot),
        (
            "run <folder>",
            args(["run", folder.to_str().unwrap()]),
            folder.join("app.component.wasm"),
        ),
    ] {
        let run = || home.spawn(&command).finish(|| false);
        let (ok, text) = run();
        assert!(
            ok && text.contains("member"),
            "{route} did not run:\n{text}"
        );
        with_change(&changed, flip, || {
            refused(
                run(),
                &format!("{route}, changed byte"),
                &["bundle_cid_mismatch", "bundle_missing"],
            );
        });
        with_change(
            &home.slot_signature("member"),
            |path| write(path, &home.signature(&cid, &home.stranger), 0o600),
            || {
                refused(
                    run(),
                    &format!("{route}, unknown publisher"),
                    &["bundle_signature_not_accepted"],
                );
            },
        );
        with_change(&home.data.join("capsules/dep"), remove, || {
            refused(
                run(),
                &format!("{route}, missing dependency"),
                &["(requirement dep)"],
            );
        });
        let (ok, text) = run();
        assert!(ok, "{route} did not recover:\n{text}");
    }
}

/// An app the release does not list, from a publisher the owner approved. The
/// approval row is written as Home writes it after the owner's passkey.
#[test]
fn an_approved_publishers_app_is_held_to_the_same_checks() {
    let home = Home::new();
    let maker = SigningKey::from_bytes(&[45; 32]);
    let write_app = |folder: &str, name: &str, requires: Value| {
        let folder = home.root().join(folder);
        for (path, bytes) in app(name, &[]) {
            let bytes = if path == "capsule.json" {
                let mut manifest: Value = serde_json::from_slice(&bytes).unwrap();
                manifest["requires"] = requires.clone();
                serde_json::to_vec(&manifest).unwrap()
            } else {
                bytes
            };
            write(&folder.join(path), &bytes, 0o600);
        }
        let cid = elastos_server::stage_cmd::bundle_cid(&folder).unwrap();
        (folder, cid)
    };
    let stage = |(folder, cid): &(PathBuf, String), key: &SigningKey| {
        let signature = home.root().join("guest.sig.json");
        write(&signature, &home.signature(cid, key), 0o600);
        home.spawn(&args([
            "stage-bundle",
            folder.to_str().unwrap(),
            "--signature",
            signature.to_str().unwrap(),
        ]))
        .finish(|| false)
    };

    let part = write_app("offered-part", "guest-part", json!([]));
    // Home would ask its owner about this publisher. No Home runs here, so the
    // command says so and stores nothing.
    let asks_home = |app: &(PathBuf, String), key: &SigningKey, route: &str| {
        let answer = stage(app, key);
        let log = answer.1.clone();
        refused(answer, route, &["Error: Start Home first."]);
        let stored = home.data.join("capsules/by-cid").join(&app.1);
        assert!(!stored.exists(), "{route} was stored");
        log
    };
    let route = "stage, before the owner approved the publisher";
    let log = asks_home(&part, &maker, route);
    let line = format!("bundle {}: signature not accepted", part.1);
    assert!(log.contains(&line), "{log}");
    let config = home.data.join("config.toml");
    let before = fs::read_to_string(&config).unwrap();
    let approved = format!(
        "{before}\n[[trusted_publishers]]\ndid = {:?}\nfingerprint = {:?}\napproved_at = 1\n",
        elastos_server::crypto::encode_signing_key_did(&maker),
        elastos_server::publisher_key::fingerprint(&maker.verifying_key()),
    );
    write(&config, approved.as_bytes(), 0o600);
    let (ok, text) = stage(&part, &maker);
    assert!(ok, "the approved publisher's app did not stage:\n{text}");
    let requires = json!([{"name": "guest-part", "kind": "capsule", "cid": part.1}]);
    let guest = write_app("offered-guest", "guest", requires);
    let (ok, text) = stage(&guest, &maker);
    assert!(ok, "the approved publisher's app did not stage:\n{text}");

    let run = || {
        home.spawn(&args(["run", "--bundle", &guest.1]))
            .finish(|| false)
    };
    let (ok, text) = run();
    assert!(ok && text.contains("guest"), "it did not run:\n{text}");
    let slot = |cid: &str| home.data.join("capsules/by-cid").join(cid);
    with_change(&slot(&guest.1).join("app.component.wasm"), flip, || {
        refused(run(), "run, changed byte", &["bundle_cid_mismatch"])
    });
    with_change(&slot(&part.1), remove, || {
        refused(run(), "run, missing dependency", &["bundle_missing"]);
    });

    // The release keeps its names, and a trusted key alone is no approval.
    refused(
        stage(&write_app("posing", "member", json!([])), &maker),
        "stage, a name of the release",
        &["bundle_not_release_row"],
    );
    let unlisted = write_app("unlisted", "unlisted", json!([]));
    asks_home(
        &unlisted,
        &home.stranger,
        "stage, a trusted key outside the release",
    );
    // An approval covers apps. A provider stays with the release.
    let provider = home.root().join("offered-provider");
    let manifest = fs::read(home.data.join("capsules/ipfs-provider/capsule.json")).unwrap();
    let mut manifest: Value = serde_json::from_slice(&manifest).unwrap();
    manifest["name"] = json!("guest-provider");
    let entrypoint = manifest["entrypoint"].as_str().unwrap().to_owned();
    write(
        &provider.join("capsule.json"),
        manifest.to_string().as_bytes(),
        0o600,
    );
    write(&provider.join(entrypoint), b"guest provider", 0o700);
    let cid = elastos_server::stage_cmd::bundle_cid(&provider).unwrap();
    let answer = stage(&(provider, cid), &maker);
    let told = "This Home takes services only from its release";
    assert!(answer.1.contains(told), "{}", answer.1);
    refused(
        answer,
        "stage, a provider outside the release",
        &["bundle_not_release_row"],
    );
    write(&config, before.as_bytes(), 0o600);
    refused(
        run(),
        "run, approval withdrawn",
        &["bundle_signature_not_accepted"],
    );
}

/// The launch request a client sends to a running Home.
#[test]
fn an_http_launch_is_held_to_the_same_checks() {
    let home = Home::with_providers(&CHILD_PROVIDERS[..1]);
    let folder = home.data.join("capsules/member");
    // A Home starts a release app it holds as installed.
    let signature = home.root().join("member.sig.json");
    let signed = home.signature(&home.cids["member"], &home.publisher);
    write(&signature, &signed, 0o600);
    let (ok, text) = home
        .spawn(&args([
            "stage-bundle",
            folder.to_str().unwrap(),
            "--signature",
            signature.to_str().unwrap(),
        ]))
        .finish(|| false);
    assert!(ok, "the signed member did not stage:\n{text}");
    let port = held_port::HeldPort::new();
    let mut serve = home.spawn(&args(["serve", "--addr", &port.addr().to_string()]));
    let coords = home.data.join("runtime-coords.json");
    let client = tokio::runtime::Runtime::new().unwrap();
    let opened = || {
        client.block_on(async {
            use elastos_server::runtime_control::{attach_to_runtime, read_runtime_coords};
            let coords = read_runtime_coords(&coords).await?;
            let token = attach_to_runtime(&coords).await.ok()?.shell_token;
            Some((coords.api_url, token))
        })
    };
    // Home keeps its address and this session while it runs, so nothing below
    // looks for Home again: that has a limit of two seconds for each answer.
    let deadline = Instant::now() + LIMIT;
    let (api, token) = loop {
        if let Some(opened) = opened() {
            break opened;
        }
        assert!(
            serve.child.try_wait().unwrap().is_none() && Instant::now() < deadline,
            "Home did not open"
        );
        std::thread::sleep(Duration::from_millis(200));
    };
    let launch = || {
        client.block_on(async {
            let answer = elastos_server::tls_provider::reqwest_loopback_client_builder()
                .build()
                .unwrap()
                .post(format!("{api}/api/capsules"))
                .bearer_auth(&token)
                .json(&json!({"path": folder}))
                .send()
                .await
                .unwrap();
            let ok = answer.status().is_success();
            (ok, answer.text().await.unwrap())
        })
    };

    // The answer says that the app is starting. Its row says how it ended.
    let ran = || {
        let (ok, text) = launch();
        assert!(ok, "it did not launch: {text}");
        let started: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(started["name"], "member", "{text}");
        let deadline = Instant::now() + LIMIT;
        loop {
            let row = client.block_on(async {
                let answer = elastos_server::tls_provider::reqwest_loopback_client_builder()
                    .build()
                    .unwrap()
                    .get(format!("{api}/api/capsules"))
                    .bearer_auth(&token)
                    .send()
                    .await
                    .unwrap();
                let listed: Value = answer.json().await.unwrap();
                let rows = listed["capsules"].as_array().unwrap().clone();
                rows.into_iter().find(|row| row["id"] == started["id"])
            });
            let row = row.expect("the launched app is listed");
            if !row["cause"].is_null() {
                assert_eq!(row["cause"], "completed", "the app did not run: {row}");
                break;
            }
            assert!(Instant::now() < deadline, "the app did not end: {row}");
            std::thread::sleep(Duration::from_millis(200));
        }
    };
    ran();
    with_change(&folder.join("app.component.wasm"), flip, || {
        refused(launch(), "launch, changed byte", &["bundle_cid_mismatch"]);
    });
    let cid = home.cids["member"].clone();
    with_change(
        &home.slot_signature("member"),
        |path| write(path, &home.signature(&cid, &home.stranger), 0o600),
        || {
            refused(
                launch(),
                "launch, unknown publisher",
                &["bundle_signature_not_accepted"],
            );
        },
    );
    with_change(&home.data.join("capsules/dep"), remove, || {
        refused(
            launch(),
            "launch, missing dependency",
            &["(requirement dep)"],
        );
    });
    let worker = home.data.join("bin").join(app_worker::WORKER);
    with_change(&worker, flip, || {
        refused(
            launch(),
            "launch, changed worker",
            &["app_worker_unavailable"],
        );
    });
    ran();
    serve.stop();
}

/// A page served from its installed folder: the control is its own bytes over
/// HTTP, and a refused page is never answered.
#[test]
fn a_page_is_refused_before_it_is_served() {
    let home = Home::with_providers(&CHILD_PROVIDERS[..1]);
    let folder = home.data.join("capsules/page");
    // One port for all the starts below, also while none of them listens.
    let held = held_port::HeldPort::new();
    let port = held.addr().port();
    let answered = std::cell::Cell::new(false);
    let answers = || {
        use std::io::Write as _;
        let Ok(mut stream) = std::net::TcpStream::connect(("127.0.0.1", port)) else {
            return false;
        };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = stream.write_all(
            format!(
                "GET /index.html HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
            )
            .as_bytes(),
        );
        let mut answer = String::new();
        let _ = stream.read_to_string(&mut answer);
        if answer.starts_with("HTTP/1.1 200") && answer.contains("signed page") {
            answered.set(true);
        }
        answered.get()
    };
    let serve = || {
        answered.set(false);
        home.spawn(&args([
            "serve",
            "--capsule",
            folder.to_str().unwrap(),
            "--addr",
            &format!("127.0.0.1:{port}"),
        ]))
        .finish(answers)
    };
    let (_, text) = serve();
    assert!(answered.get(), "the signed page was not served:\n{text}");
    let refused_page = |fault: &str, reasons: &[&str]| {
        let answer = serve();
        assert!(!answered.get(), "{fault} was served:\n{}", answer.1);
        refused(answer, fault, reasons);
    };
    with_change(&folder.join("index.html"), flip, || {
        refused_page("serve, changed byte", &["bundle_cid_mismatch"]);
    });
    with_change(
        &home.slot_signature("page"),
        |path| {
            let signature = home.signature(&home.cids["page"], &home.stranger);
            write(path, &signature, 0o600);
        },
        || {
            refused_page(
                "serve, unknown publisher",
                &["bundle_signature_not_accepted"],
            )
        },
    );
    with_change(&home.data.join("capsules/dep"), remove, || {
        refused_page("serve, missing dependency", &["bundle_release_bytes"]);
    });
}

/// The shipped `ipfs-provider`, and the release program it starts itself. The
/// provider is the one this source builds; kubo is a stand-in that records its
/// run. Another kubo is named in the environment, and must never run.
#[test]
fn a_provider_is_refused_with_its_own_program_or_the_one_it_starts() {
    let home = Home::new();
    let planted = home.recording_kubo("planted kubo");
    write(&home.root().join("planted-kubo"), &planted, 0o755);
    let report = home.kubo_report();
    let kubo_ran = || fs::read_to_string(&report).unwrap_or_default();
    let run = || {
        let _ = fs::remove_file(&report);
        home.spawn(&args(["run", "ipfs-provider"]))
            .finish(|| kubo_ran().contains("kubo daemon"))
    };
    let (ok, text) = run();
    assert!(ok, "the signed provider did not start its kubo:\n{text}");
    let ran = kubo_ran();
    let _ = fs::remove_file(&report);
    let copy = home.root().join("elsewhere/bin/ipfs-provider");
    write(&copy, &provider_program("ipfs-provider"), 0o755);
    refused(
        home.spawn(&args(["run", copy.to_str().unwrap()]))
            .finish(|| !kubo_ran().is_empty()),
        "run <provider path> outside this Home",
        &["provider path"],
    );
    assert_eq!(kubo_ran(), "", "a provider outside this Home ran");
    assert!(
        ran.starts_with("signed kubo init")
            && ran.contains("signed kubo daemon")
            && !ran.contains("planted"),
        "the provider ran another kubo: {ran}\n{text}"
    );

    let sources = home.data.join("sources.json");
    let bin = home.data.join("bin");
    type Change<'a> = Box<dyn Fn(&Path) + 'a>;
    let cases: [(&str, PathBuf, Change, &[&str]); 6] = [
        (
            "changed provider",
            bin.join("ipfs-provider"),
            Box::new(flip),
            &["checksum", "digest"],
        ),
        (
            "changed kubo",
            bin.join("kubo"),
            Box::new(flip),
            &["kubo was refused"],
        ),
        (
            "missing kubo",
            bin.join("kubo"),
            Box::new(remove),
            &["kubo is not installed"],
        ),
        (
            "changed kubo record",
            home.data.join("capsules/kubo/ipfs"),
            Box::new(flip),
            &["kubo was refused"],
        ),
        (
            "kubo from an unknown publisher",
            home.slot_signature("kubo"),
            Box::new(|path| {
                write(
                    path,
                    &home.signature(&home.cids["kubo"], &home.stranger),
                    0o600,
                )
            }),
            &["bundle_signature_not_accepted"],
        ),
        (
            "release from an unknown publisher",
            sources,
            Box::new(|_| home.trust(&home.stranger, "")),
            &["signature", "signer", "publisher", "trusted"],
        ),
    ];
    for (case, path, change, reasons) in cases {
        with_change(&path, change, || {
            refused(run(), case, reasons);
            assert_eq!(kubo_ran(), "", "{case}: a kubo ran");
        });
    }
    let (ok, text) = run();
    assert!(ok, "the restored provider did not start:\n{text}");
}

/// `media-provider` starts the two media tools setup imported. Setup writes down
/// what they hash to; a changed tool or a missing record refuses the provider.
/// That the provider runs those copies is shown by its own process test,
/// `process_prepare_runs_the_tools_beside_it`.
#[test]
fn a_media_provider_starts_only_with_the_tools_setup_imported() {
    let home = Home::with_providers(&[CHILD_PROVIDERS[0], ("media-provider", "media")]);
    let config = home.data.join("config.toml");
    let text = fs::read_to_string(&config).unwrap();
    write(
        &config,
        format!("protected_content = true\n{text}").as_bytes(),
        0o600,
    );
    // What `elastos setup` leaves behind. Setup itself asks the release source
    // first, which this Home has not.
    let root = home.data.join("protected-content/media-provider");
    let mut record = json!({"schema": "elastos.protected-content.media-tool-pins/v1"});
    for tool in ["ffmpeg", "ffprobe"] {
        let program = home.recording_program(tool);
        write(&root.join("tools").join(tool), &program, 0o500);
        record[tool] = json!(hex_sha(&program));
    }
    fs::create_dir_all(root.join("staging")).unwrap();
    for folder in ["..", ".", "tools", "staging"] {
        fs::set_permissions(root.join(folder), fs::Permissions::from_mode(0o700)).unwrap();
    }
    let record = record.to_string();
    write(&root.join("tools.sha256.json"), record.as_bytes(), 0o600);
    let imported = json!({
        "schema": "elastos.protected-content.media-provider-config/v1",
        "ffmpeg_path": root.join("tools/ffmpeg"), "ffprobe_path": root.join("tools/ffprobe"),
        "staging_root": root.join("staging"), "output_profile": "browser_fmp4_h264_v1",
        "timeout_ms": 1000, "max_stdio_bytes": 1024, "max_input_bytes": 1024,
        "max_output_part_bytes": 1024, "max_duration_secs": 1, "max_source_width": 1,
        "max_source_height": 1, "max_source_fps": 1, "max_segment_count": 1,
        "max_total_output_bytes": 1024,
    });
    write(
        &root.join("config.json"),
        imported.to_string().as_bytes(),
        0o600,
    );
    let started = "media-provider capsule from verified install";
    let start = || home.serve_until([started, "Could not prepare media-provider"], &[]);

    let text = start();
    assert!(text.contains(started), "it did not start:\n{text}");
    for (path, change) in [
        (root.join("tools/ffmpeg"), flip as fn(&Path)),
        (root.join("tools/ffprobe"), flip),
        (root.join("tools.sha256.json"), remove),
    ] {
        with_change(&path, change, || {
            let text = start();
            assert!(
                !text.contains(started) && text.contains("Could not prepare media-provider"),
                "it started with a changed {}:\n{text}",
                path.display()
            );
            // An owner whose Home has no record yet reads how to get one.
            if !path.exists() {
                assert!(
                    text.contains("elastos setup --with media-provider"),
                    "{text}"
                );
            }
        });
    }
    let text = start();
    assert!(text.contains(started), "it did not recover:\n{text}");
}

/// Home starts the shipped Browser adapter, and the adapter starts the
/// supervisor, only when the host programs, the link between them and the
/// selection are what the release signed. Browser has an Engine on these two
/// systems.
#[cfg(target_arch = "aarch64")]
#[test]
fn the_browser_adapter_starts_only_with_the_host_programs_of_the_release() {
    let home = Home::with_providers(&[
        CHILD_PROVIDERS[0],
        ("browser-engine-adapter", "elastos://browser-engine/*"),
    ]);
    let bin = home.data.join("bin");
    let config = home.data.join("config/browser-engine-adapter.json");
    let select = |program: &Path, args: &[&str], setting: Option<(&str, &str)>| {
        let mut env = json!({
            "ELASTOS_BROWSER_VM_CONTROL_LAUNCHER": bin.join("browser-vz-engine-supervisor"),
            "ELASTOS_BROWSER_VM_DATA_DIR": home.data,
            "ELASTOS_BROWSER_VM_PLATFORM": elastos_server::setup::detect_platform(),
            "ELASTOS_BROWSER_VM_PREWARM_CONTROL_SERVICE": "1",
            "ELASTOS_BROWSER_VM_PYTHON": bin.join("python3"),
            "ELASTOS_BROWSER_VM_TURN_PROGRAM": bin.join("turnserver"),
            "ELASTOS_DEBUGFS_BIN": bin.join("debugfs"),
        });
        if let Some((name, value)) = setting {
            env[name] = json!(value);
        }
        let selection = json!({"adapters": [{"id": "browser-vm-product",
            "kind": "chromium_microvm", "network_mode": "runtime_net_only",
            "display_modes": ["webrtc_remote_display"],
            "supervisor": {"program": program, "args": args, "env": env}}]});
        write(&config, selection.to_string().as_bytes(), 0o600);
    };
    let supervisor = bin.join("browser-vm-engine-supervisor");
    let started = "browser-engine-adapter capsule from";
    let skipped = "Skipping browser-engine-adapter";
    let start = |settings: &[(&str, &str)]| {
        let _ = fs::remove_file(home.report());
        home.serve_until([started, skipped], settings)
    };
    let runs = || {
        let text = start(&[]);
        assert!(text.contains(started), "it did not start:\n{text}");
        let ran = fs::read_to_string(home.report()).unwrap();
        assert!(ran.contains("browser-vm-engine-supervisor"), "{ran}");
    };
    let refuses_with = |settings: &[(&str, &str)], reason: &str| {
        let text = start(settings);
        assert!(
            !text.contains(started) && text.contains(reason),
            "expected {reason}:\n{text}"
        );
        assert!(!home.report().exists(), "a host program ran");
    };
    let refuses = |reason: &str| refuses_with(&[], reason);

    select(&supervisor, &[], None);
    runs();
    let node = home.data.join("libexec/node/bin/node");
    let launcher = bin.join("browser-vz-engine-supervisor");
    for path in [&supervisor, &launcher, &node] {
        let name = path.file_name().unwrap().to_str().unwrap();
        with_change(path, flip, || {
            refuses(&format!(
                "{name} is missing or differs from its signed release digest"
            ))
        });
    }
    // What came with a program is part of it. The refusal names both.
    for name in ["node", "python3", "turnserver", "debugfs"] {
        let said = format!("{name} is missing or differs from its signed release digest: lib/");
        let beside = home.data.join(format!("libexec/{name}/lib/part"));
        with_change(&beside, flip, || {
            refuses(&format!("{said}part was changed"))
        });
        let more = beside.with_file_name("more");
        write(&more, b"", 0o644);
        refuses(&format!("{said}more was added"));
        fs::remove_file(more).unwrap();
    }
    // The same bytes at another path: only the link is wrong.
    let planted = home.root().join("planted-node");
    fs::copy(&node, &planted).unwrap();
    let link = bin.join("node");
    fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink(&planted, &link).unwrap();
    refuses("bin/node does not lead to the program of this Home's release");
    fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink(&node, &link).unwrap();

    select(&planted, &[], None);
    refuses("is not this Home's installed supervisor");
    select(&supervisor, &["--import"], None);
    refuses("Browser Engine program takes no arguments");
    for (name, value) in [
        (
            "ELASTOS_BROWSER_VM_CONTROL_LAUNCHER",
            planted.to_str().unwrap(),
        ),
        (
            "ELASTOS_BROWSER_VM_CONTROL_SERVICE",
            planted.to_str().unwrap(),
        ),
        ("ELASTOS_BROWSER_VM_DATA_DIR", "/tmp"),
        ("ELASTOS_BROWSER_VM_PYTHON", ""),
        ("NODE_OPTIONS", "--import=/tmp/other"),
    ] {
        select(&supervisor, &[], Some((name, value)));
        refuses(&format!("Browser Engine setting {name} "));
    }
    select(&supervisor, &[], None);
    // The adapter would hand Home's own environment on.
    refuses_with(
        &[(
            "ELASTOS_BROWSER_VM_CONTROL_SERVICE",
            planted.to_str().unwrap(),
        )],
        "Browser Engine setting ELASTOS_BROWSER_VM_CONTROL_SERVICE ",
    );
    runs();
}

/// The Runtime that runs apps is a child of Home with its own data folder. It
/// holds the projected release and no capsule folders, so each provider it
/// starts is admitted from the owning Home's signed folder, and refused when
/// that folder or program changed. The child here is the built program with the
/// environment Home gives it. This test lays out the projected folder itself:
/// `signed_home_child_admits_did_and_wallet_from_the_owner` covers the code
/// that projects it, and Home's own decision to start a child needs a
/// signed-in owner, which neither test drives.
#[test]
fn a_child_runtime_starts_its_providers_only_from_the_signed_home() {
    let home = Home::with_providers(&CHILD_PROVIDERS);
    let child_home = home.data.join("managed-runtimes/home/home");
    let child = if cfg!(target_os = "macos") {
        child_home.join("Library/Application Support/elastos")
    } else {
        child_home.join(".local/share/elastos")
    };
    for file in [
        "components.json",
        "sources.json",
        "installation/release-head.json",
        "installation/release.json",
    ] {
        let bytes = fs::read(home.data.join(file)).unwrap();
        write(&child.join(file), &bytes, 0o600);
    }
    for folder in [child.clone(), child.join("installation")] {
        fs::set_permissions(folder, fs::Permissions::from_mode(0o700)).unwrap();
    }
    write(
        &child.join("managed-home-capsule-parent.json"),
        &serde_json::to_vec(&home.data).unwrap(),
        0o600,
    );
    // Any free port, so tests on one machine do not meet.
    let config = b"dev_mode = false\ncarrier_bind_addr = \"127.0.0.1:0\"\n";
    write(&child.join("config.toml"), config, 0o600);
    // Home copies these two into the child. The rest stay in the owner's `bin`.
    let project = || {
        for name in ["localhost-provider", "did-provider"] {
            let bytes = fs::read(home.data.join("bin").join(name)).unwrap();
            write(&child.join("bin").join(name), &bytes, 0o755);
        }
    };
    project();
    let log = home.root().join("child.log");
    let run = || {
        let _ = fs::remove_file(&log);
        let output = fs::File::create(&log).unwrap();
        let mut command = Command::new(&home.program);
        command
            .args(["serve", "--addr", "127.0.0.1:0"])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("TMPDIR", home.root())
            .env("NO_COLOR", "1");
        // Home's own code gives the child its environment.
        elastos_server::runtime_control::configure_subordinate_runtime(
            &mut command,
            &home.data,
            &child_home,
        );
        let process = command
            .env("ELASTOS_RUNTIME_KIND", "managed-home")
            .env(
                "ELASTOS_RUNTIME_COORDS_FILE",
                home.data.join("home-runtime-coords.json"),
            )
            .current_dir(home.root())
            .stdin(Stdio::null())
            .stdout(output.try_clone().unwrap())
            .stderr(output)
            .process_group(0)
            .spawn()
            .unwrap();
        let read = || fs::read_to_string(&log).unwrap();
        let mut process = Run {
            child: process,
            stopped: false,
            stdout: None,
            stderr: None,
        };
        // Wallet is the last of the three, so its line means all were decided.
        let deadline = Instant::now() + LIMIT;
        while !read().contains("wallet-provider v2 capsule from")
            && !read().contains("Skipping wallet-provider")
            && process.child.try_wait().unwrap().is_none()
        {
            assert!(
                Instant::now() < deadline,
                "the child decided nothing in {LIMIT:?}:\n{}",
                read()
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        process.stop();
        read()
    };
    let started = |log: &str, name: &str| match name {
        "did-provider" => log.contains("did-provider capsule from"),
        _ => log.contains("wallet-provider v2 capsule from"),
    };

    let text = run();
    for name in ["did-provider", "wallet-provider"] {
        assert!(started(&text, name), "{name} did not start:\n{text}");
    }
    assert!(
        !child.join("capsules/did-provider").exists()
            && !child.join("capsules/wallet-provider").exists(),
        "the child holds no signed folder of its own"
    );

    for (name, other) in [
        ("did-provider", "wallet-provider"),
        ("wallet-provider", "did-provider"),
    ] {
        // The child looks in the owner's `bin` first, for both.
        let program = home.data.join("bin").join(name);
        let manifest = home.data.join("capsules").join(name).join("capsule.json");
        for path in [program, manifest] {
            with_change(&path, flip, || {
                let text = run();
                let case = format!("{name} with a changed {}", path.display());
                assert!(!started(&text, name), "{case} started:\n{text}");
                assert!(
                    text.contains(&format!("Skipping {name}")),
                    "{case} was not refused by name:\n{text}"
                );
                assert!(
                    started(&text, other),
                    "{case} also stopped {other}:\n{text}"
                );
            });
        }
    }
}
