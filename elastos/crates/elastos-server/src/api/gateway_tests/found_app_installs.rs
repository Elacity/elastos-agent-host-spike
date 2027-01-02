//! A person installs, updates and removes an app that another person published,
//! and something else happens meanwhile. Two Homes, each with its own device.
use super::*;
use crate::{
    app_install::{list_installed_apps, publisher_source, remember_publisher, told_to_owner},
    carrier::{self, CarrierNode},
    marketplace_capsule_discovery::CapsuleAnnouncementV1,
    marketplace_capsule_publish::publish_signed_third_party_bundle,
    third_party_install::{hold, install_discovered_capsule},
};
use anyhow::{ensure, Context, Result};
use std::{fs, path::PathBuf, time::Duration};

struct Publisher {
    _files: tempfile::TempDir,
    dir: PathBuf,
    key: [u8; 32],
    node: CarrierNode,
    did: String,
}

struct Owner {
    _files: tempfile::TempDir,
    dir: PathBuf,
    node: CarrierNode,
    state: GatewayState,
    marketplace: String,
    home: String,
    /// It reaches no other computer.
    alone: bool,
}

/// A device of a Home with these files. Each call makes another device.
async fn device(dir: &std::path::Path) -> Result<CarrierNode> {
    device_of(dir, rand::random()).await
}

/// The device of this key, with an address of its own at each start.
async fn device_of(dir: &std::path::Path, key: [u8; 32]) -> Result<CarrierNode> {
    let (key, did) = elastos_identity::derive_did(&key);
    carrier::start_isolated_carrier_node_with_registry(&key, &did, dir.into(), None).await
}

fn address(device: &iroh::Endpoint) -> iroh::EndpointAddr {
    let mut sockets = device.bound_sockets().into_iter();
    let port = sockets.find(|socket| socket.is_ipv4()).unwrap().port();
    let address = iroh::EndpointAddr::new(device.id());
    address.with_ip_addr(([127, 0, 0, 1], port).into())
}

/// The folder of one version, as its maker built it.
fn draft(dir: &std::path::Path, version: &str, asks: Value) -> Result<PathBuf> {
    let folder = dir.join("drafts").join(version);
    fs::create_dir_all(&folder)?;
    let mut app: Value =
        serde_json::from_str(&crate::runtime::tests::component_manifest_json("notes"))?;
    app["version"] = json!(version);
    app["asks"] = asks;
    elastos_common::name_app_interfaces_in(&mut app);
    fs::write(folder.join("capsule.json"), app.to_string())?;
    let wat = include_str!("../../../../../tests/fixtures/components/v2-resident.wat");
    fs::write(folder.join("app.component.wasm"), wat::parse_str(wat)?)?;
    Ok(folder)
}

/// The publisher signs a version and offers it from this device.
fn publish(
    dir: &std::path::Path,
    device: &CarrierNode,
    version: &str,
) -> Result<CapsuleAnnouncementV1> {
    let folder = draft(dir, version, json!([]))?;
    let holder = carrier::public_key_to_did(&device.endpoint.id())?;
    publish_signed_third_party_bundle(dir, holder, &folder)
}

impl Publisher {
    fn publish(&self, version: &str) -> Result<CapsuleAnnouncementV1> {
        publish(&self.dir, &self.node, version)
    }

    /// Another computer of this publisher, with a copy of their key. A computer
    /// offers one version of an app, so two of them can offer two.
    async fn another_computer(&self) -> Result<Publisher> {
        let files = tempfile::tempdir()?;
        let dir = files.path().canonicalize()?;
        // This makes the folder as a Home has it. The key in it is replaced.
        crate::publisher_key::open_publisher_key(&dir)?;
        for file in fs::read_dir(self.dir.join("publisher"))? {
            let file = file?;
            fs::copy(file.path(), dir.join("publisher").join(file.file_name()))?;
        }
        let key = crate::publisher_key::open_publisher_key(&dir)?;
        ensure!(key.did() == self.did, "the copied key is another one");
        let device_key = rand::random();
        Ok(Publisher {
            key: device_key,
            node: device_of(&dir, device_key).await?,
            did: self.did.clone(),
            _files: files,
            dir,
        })
    }
}

impl Owner {
    fn router(&self) -> Router {
        crate::api::gateway::gateway_router(GatewayState {
            carrier_endpoint: (!self.alone).then(|| self.node.endpoint.clone()),
            ..self.state.clone()
        })
    }

    /// The device finds this one, as it would on its own network.
    fn finds(&self, device: &CarrierNode) {
        let address = address(&device.endpoint);
        self.node.memory_lookup.add_endpoint_info(address);
    }

    /// The answer of Home to one press in Marketplace.
    fn press(
        &self,
        path: &str,
        body: Value,
    ) -> impl std::future::Future<Output = Result<(u16, Value)>> + 'static {
        let request = Request::builder()
            .method(if path.is_empty() { "GET" } else { "POST" })
            .uri(format!("/api/apps/marketplace/capsules{path}"))
            .header(HOST, "localhost")
            .header("origin", "null")
            .header("x-elastos-home-token", self.marketplace.as_str())
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()));
        answer(self.router(), request)
    }

    async fn install(&self, offer: &CapsuleAnnouncementV1) -> Result<()> {
        let (status, body) = self.press("/install", json!(offer)).await?;
        ensure!(status == 200, "{body}");
        Ok(())
    }

    /// Remove the one installed app, as the details of the app do.
    async fn remove(&self) -> Result<()> {
        let app = list_installed_apps(&self.dir)?.pop().context("no app")?;
        let app = json!({"publisher_did": app.publisher_did, "app_name": app.app_name,
            "install_number": app.install_number});
        let (status, body) = self.press("/remove", app).await?;
        ensure!(status == 200 && body["saved_data"] == "kept", "{body}");
        Ok(())
    }

    async fn refresh(&self, publisher: &str) -> Result<(u16, Value)> {
        let request = Request::post("/api/home/catalog/refresh")
            .header(HOST, "localhost")
            .header("origin", "http://localhost")
            .header("sec-fetch-site", "same-origin")
            .header("referer", "http://localhost/home/")
            .header("x-elastos-home-token", self.home.as_str())
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(json!({"publisher_did": publisher}).to_string()));
        answer(self.router(), request).await
    }

    /// The installed apps, as Marketplace reads them.
    async fn catalog(&self) -> Result<Value> {
        let request = Request::get("/api/capsules/catalog")
            .header(HOST, "localhost")
            .header("origin", "null")
            .header("x-elastos-home-token", self.marketplace.as_str())
            .body(Body::empty());
        let response = self.router().oneshot(request?).await?;
        ensure!(response.status() == StatusCode::OK, "{}", response.status());
        let bytes = axum::body::to_bytes(response.into_body(), 4 << 20).await?;
        Ok(serde_json::from_slice(&bytes)?)
    }

    /// What Marketplace offers now.
    async fn offers(&self) -> Result<Vec<Value>> {
        let (status, body) = self.press("", json!({})).await?;
        ensure!(status == 200, "{body}");
        Ok(body["capsules"].as_array().context("no list")?.clone())
    }

    fn installed(&self) -> Result<Vec<(String, String, u64)>> {
        let apps = list_installed_apps(&self.dir)?.into_iter();
        let apps = apps.map(|app| (app.app_name, app.active_version, app.install_number));
        Ok(apps.collect())
    }
}

async fn answer(
    router: Router,
    request: axum::http::Result<Request<Body>>,
) -> Result<(u16, Value)> {
    let response = router.oneshot(request?).await?;
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), 131_072).await?;
    let body = serde_json::from_slice(&bytes)
        .with_context(|| format!("{status}: {}", String::from_utf8_lossy(&bytes)))?;
    Ok((status, body))
}

/// An event that has to come. Without it the test fails and does not hang.
async fn soon(event: tokio::sync::oneshot::Receiver<()>) -> Result<()> {
    Ok(tokio::time::timeout(Duration::from_secs(30), event).await??)
}

/// A publisher, and an owner who approved them and found their device.
async fn homes() -> Result<(Publisher, Owner)> {
    let files = tempfile::tempdir()?;
    let dir = files.path().canonicalize()?;
    let key = crate::publisher_key::open_publisher_key(&dir)?;
    let device_key = rand::random();
    let publisher = Publisher {
        key: device_key,
        node: device_of(&dir, device_key).await?,
        did: key.did().into(),
        _files: files,
        dir,
    };

    let person = r8d_passkey_rows::passkey_person(MARKETPLACE_CAPSULE_ID);
    let dir = person.parent.path().canonicalize()?;
    let token = |app| issue_home_projection_launch_token_with_context(&dir, app, app, &person.ctx);
    let (marketplace, home) = (token(MARKETPLACE_CAPSULE_ID)?, token("home")?);
    let state = GatewayState {
        data_dir: dir.clone(),
        cache_dir: dir.clone(),
        ..person.child_state()
    };
    fs::write(
        dir.join("components.json"),
        r#"{"external":{},"profiles":{}}"#,
    )?;
    let trust = format!(
        "[[trusted_publishers]]\ndid = '{}'\nfingerprint = '{}'\napproved_at = 1\n",
        key.did(),
        key.fingerprint()
    );
    fs::write(dir.join("config.toml"), trust)?;
    let owner = Owner {
        node: device(&dir).await?,
        _files: person.parent,
        dir,
        state,
        marketplace,
        home,
        alone: false,
    };
    owner.finds(&publisher.node);
    Ok((publisher, owner))
}

/// The owner presses Update, and removes the app while the update loads. It
/// stays removed, and one that they installed again meanwhile stays as it is.
#[tokio::test]
async fn an_app_removed_while_its_update_loads_stays_removed() -> Result<()> {
    let (publisher, owner) = homes().await?;
    let newer = publisher.another_computer().await?;
    owner.finds(&newer.node);
    let first = publisher.publish("0.1.0")?;
    let update = newer.publish("0.2.0")?;
    for installed_again in [false, true] {
        owner.install(&first).await?;
        let (loaded, go_on) = hold::next_install(&owner.dir);
        let meanwhile = async {
            soon(loaded).await?;
            owner.remove().await?;
            if installed_again {
                owner.install(&first).await?;
            }
            go_on.send(()).ok().context("the update did not wait")?;
            owner.installed()
        };
        let (answer, meanwhile) = tokio::join!(owner.press("/install", json!(update)), meanwhile);
        let ((status, body), meanwhile) = (answer?, meanwhile?);
        assert_eq!(owner.installed()?, meanwhile, "{body}");
        assert_eq!(meanwhile.len(), usize::from(installed_again));
        assert_eq!(status, 400, "{body}");
        let told = match installed_again {
            false => "You removed this app while its update was loading. It stays removed.",
            true => "This app was installed again since you asked. Look at it and ask again.",
        };
        assert_eq!(body["message"], told);
    }
    // An update that nothing disturbs is the same installation.
    let before = owner.installed()?;
    owner.install(&update).await?;
    let after = owner.installed()?;
    assert_eq!(
        (before[0].1.as_str(), after[0].1.as_str()),
        ("0.1.0", "0.2.0")
    );
    assert_eq!(before[0].2, after[0].2);
    Ok(())
}

/// Two windows install the same new app. The owner removes it while the slower
/// one still loads. It stays removed, and it can be installed again.
#[tokio::test]
async fn an_app_removed_while_another_window_installs_it_stays_removed() -> Result<()> {
    let (publisher, owner) = homes().await?;
    let offer = publisher.publish("0.1.0")?;
    let (loaded, go_on) = hold::next_install(&owner.dir);
    let meanwhile = async {
        soon(loaded).await?;
        owner.install(&offer).await?;
        owner.remove().await?;
        go_on.send(()).ok().context("the install did not wait")?;
        Ok::<_, anyhow::Error>(())
    };
    let (answer, meanwhile) = tokio::join!(owner.press("/install", json!(offer)), meanwhile);
    meanwhile?;
    let (status, body) = answer?;
    assert!(owner.installed()?.is_empty(), "{body}");
    assert_eq!(status, 400, "{body}");
    assert_eq!(
        body["message"],
        "You removed this app while another window was loading it. It stays removed."
    );
    owner.install(&offer).await?;
    assert_eq!(owner.installed()?.len(), 1);
    Ok(())
}

/// A Home that reaches no other computer. Its owner still removes an app and
/// asks for its publisher again; only looking for apps and installing wait.
#[tokio::test]
async fn a_home_that_reaches_nobody_still_removes_an_app() -> Result<()> {
    let (publisher, mut owner) = homes().await?;
    let offer = publisher.publish("0.1.0")?;
    owner.install(&offer).await?;
    owner.alone = true;
    assert_eq!(owner.press("", Value::Null).await?.0, 503);
    assert_eq!(owner.press("/install", json!(offer)).await?.0, 503);
    let app = json!({"publisher_did": publisher.did, "app_name": "notes"});
    let (status, body) = owner.press("/ask-publisher", app).await?;
    assert_eq!((status, &body["asked"]), (200, &json!("notes")), "{body}");
    owner.remove().await?;
    assert!(owner.installed()?.is_empty());
    Ok(())
}

/// The owner presses Install and closes Marketplace. The app is there later.
#[tokio::test]
async fn an_install_goes_on_when_its_page_closes() -> Result<()> {
    let (publisher, owner) = homes().await?;
    let offer = publisher.publish("0.1.0")?;
    let (listed, written) = tokio::sync::oneshot::channel();
    let hooks = crate::auth_state_files::AUTH_STATE_WRITE_HOOKS.get_or_init(Default::default);
    let ledger = owner.dir.join("ElastOS/System/Auth/installed-apps.json");
    let hook: crate::auth_state_files::AuthStateWriteHook = Box::new(|_| {
        listed
            .send(())
            .map_err(|()| anyhow::anyhow!("nobody waits"))
    });
    hooks.lock().unwrap().insert(ledger, hook);

    let (loaded, go_on) = hold::next_install(&owner.dir);
    let page = tokio::spawn(owner.press("/install", json!(offer)));
    soon(loaded).await?;
    page.abort();
    assert!(page.await.unwrap_err().is_cancelled());
    go_on
        .send(())
        .ok()
        .context("the install ended with its page")?;
    soon(written).await?;
    assert_eq!(owner.installed()?[0].0, "notes");
    Ok(())
}

/// The stored files of an app were changed, by Finder or by a disk error. The
/// owner removes the app and installs it again, and it opens.
#[tokio::test]
async fn an_app_whose_stored_files_changed_is_installed_again() -> Result<()> {
    let (publisher, owner) = homes().await?;
    let offer = publisher.publish("0.1.0")?;
    let cid = offer.bundle_cid();
    let store = owner.dir.join("capsules/by-cid");
    let slot = store.join(cid);
    for (file, bytes) in [
        (".DS_Store", "by Finder"),
        ("app.component.wasm", "damaged"),
    ] {
        owner.install(&offer).await?;
        // Files of the store are read-only, so this one takes the other's place.
        fs::write(store.join("other"), bytes)?;
        fs::rename(store.join("other"), slot.join(file))?;
        assert_ne!(
            crate::stage_cmd::bundle_cid(&slot).ok().as_deref(),
            Some(cid)
        );
        owner.remove().await?;
        // An install opens the stored app once, so this one opens.
        owner.install(&offer).await?;
        assert_eq!(crate::stage_cmd::bundle_cid(&slot)?, cid);
        assert_eq!(slot.join(file).exists(), file == "app.component.wasm");
        // The changed folder is still there, as it was found.
        let names = fs::read_dir(&store)?.map(|entry| Ok(entry?.path()));
        let names = names.collect::<Result<Vec<_>>>()?.into_iter();
        let mut kept = names.map(|aside| aside.join(cid).join(file));
        assert!(kept.any(|kept| fs::read(kept).is_ok_and(|found| found == bytes.as_bytes())));
        owner.remove().await?;
    }
    Ok(())
}

#[tokio::test]
async fn only_an_admitted_app_stores_and_repairs_its_dependency() -> Result<()> {
    use crate::bundle_admission::BundleRefusal;
    use crate::marketplace_capsule_publish::tests::built_from_init;
    use crate::third_party_install::fetch_offered;

    let (publisher, owner) = homes().await?;
    let holder = carrier::public_key_to_did(&publisher.node.endpoint.id())?;
    let offer = |folder: &std::path::Path| {
        publish_signed_third_party_bundle(&publisher.dir, holder.clone(), folder)
    };
    let work = tempfile::tempdir()?;
    let part = offer(&built_from_init(work.path(), "notes-tools")?)?;
    let pin = part.bundle_cid();
    let app = |name: &str, paid: bool| -> Result<_> {
        let folder = built_from_init(work.path(), name)?;
        let file = folder.join("capsule.json");
        let mut card: Value = serde_json::from_slice(&fs::read(&file)?)?;
        card["requires"] = json!([{"kind":"capsule","name":"notes-tools","cid":pin}]);
        if paid {
            card["access"] = json!({"chain":"base-mainnet","contract":listing_object::LISTING_LEDGER,"item_id":"7"});
        }
        fs::write(file, card.to_string())?;
        offer(&folder)
    };
    let paid = app("paid-notes", true)?;
    let runtime = installing_runtime(&owner.dir).await?;
    let endpoint = &owner.node.endpoint;
    let store = owner.dir.join("capsules/by-cid");
    fetch_offered(&runtime, endpoint, &owner.dir, &paid.payload, true).await?;
    assert!(!store.exists());
    let refused = install_discovered_capsule(&runtime, endpoint, &owner.dir, &paid).await;
    let error = refused.err().context("installed without a pass")?;
    assert!(
        matches!(
            error.downcast_ref::<BundleRefusal>(),
            Some(BundleRefusal::PaidAppNotInstallable)
        ),
        "{error:#}"
    );
    assert!(!store.exists());

    let free = app("notes", false)?;
    let slot = store.join(pin);
    fs::create_dir_all(&slot)?;
    fs::write(slot.join("damaged"), "old")?;
    owner.install(&free).await?;
    assert_eq!(crate::stage_cmd::bundle_cid(&slot)?, pin);
    assert!(fs::read_dir(&store)?.flatten().any(|entry| {
        fs::read(entry.path().join(pin).join("damaged")).is_ok_and(|bytes| bytes == b"old")
    }));
    Ok(())
}

/// Home opens a new app once before it installs it. When Home has no time or no
/// program for that, it does not say that the app is broken.
#[tokio::test]
async fn an_app_that_home_could_not_try_is_not_called_broken() -> Result<()> {
    use elastos_common::worker_load::Outcome;
    use elastos_compute::providers::{ComponentProvider, DriverCause, WorkerLauncher, WorkerStart};
    type Tried = std::result::Result<Outcome, DriverCause>;
    let (publisher, owner) = homes().await?;
    let offer = publisher.publish("0.1.0")?;
    let try_with = |launcher: WorkerLauncher| {
        let (owner, offer) = (&owner, &offer);
        async move {
            let storage = elastos_storage::providers::LocalFSProvider::new(&owner.dir).await?;
            let runtime = crate::runtime::Runtime::with_providers_and_component(
                Arc::new(storage),
                Vec::new(),
                Some(Arc::new(ComponentProvider::in_workers(launcher))),
            );
            runtime
                .configure_home_capsule_admission(&owner.dir, &[], false)
                .await?;
            let tried =
                install_discovered_capsule(&runtime, &owner.node.endpoint, &owner.dir, offer).await;
            tried.err().context("it was installed")
        }
    };
    let ends = |tried: Tried| -> WorkerLauncher {
        Arc::new(move |_, _| {
            let tried = tried.clone();
            let start: WorkerStart = Box::new(move |_| Box::pin(async move { tried }));
            Box::pin(async move { Ok(start) })
        })
    };
    // The words of a check that ran out of time, as the worker's driver has them.
    let late = tokio::time::timeout(Duration::ZERO, std::future::pending::<()>()).await;
    let late = crate::worker_load_home::resident_result(Err(late.unwrap_err().into()));
    let missing: WorkerLauncher =
        Arc::new(|_, _| Box::pin(async { Err("the app worker is not installed".into()) }));
    for home_is_the_reason in [ends(late), ends(Err(DriverCause::LostChild)), missing] {
        let error = try_with(home_is_the_reason).await?;
        assert_eq!(
            told_to_owner(&error).as_deref(),
            Some("Home could not check this app now. It was not installed. Try again."),
            "{error:#}"
        );
        assert_ne!(error.to_string(), "app_cannot_open");
    }
    let too_large = DriverCause::Failed("app_too_large: over 32 MiB".into());
    for app_is_the_reason in [Ok(Outcome::Trapped), Ok(Outcome::Limited), Err(too_large)] {
        let error = try_with(ends(app_is_the_reason)).await?;
        assert_eq!(error.to_string(), "app_cannot_open");
    }
    assert!(owner.installed()?.is_empty() && !owner.dir.join("capsules/by-cid").exists());
    Ok(())
}

/// The publisher's Home got another address, and later it moved to another
/// computer. A withdrawal still arrives, and Home keeps where it came from.
#[tokio::test]
async fn a_withdrawal_arrives_from_the_publishers_new_place() -> Result<()> {
    let (publisher, owner) = homes().await?;
    let first = publisher.publish("0.1.0")?;
    owner.install(&first).await?;
    let saved = || -> Result<_> {
        let source = publisher_source(&owner.dir, first.publisher_did())?.context("not saved")?;
        let ticket = carrier::decode_ticket_endpoints(&source.connect_ticket);
        ticket.into_iter().next().context("no device")
    };
    let known = saved()?;
    let old_device = publisher.node.endpoint.id();
    assert!(known.id == old_device && !known.addrs.is_empty());
    // A device that Home reaches without an address of its own is saved by its
    // name, and that name alone does not take the place of known addresses.
    let named = carrier::known_peer_ticket(&publisher.node.endpoint, old_device).await;
    let device = carrier::decode_ticket_endpoints(&named).remove(0);
    assert!(device.id == old_device && device.addrs.is_empty());
    remember_publisher(&owner.dir, &publisher.did, named)?;
    assert_eq!(saved()?, known);

    let withdraw = |cid: &str| {
        crate::app_catalog::publish_catalog_revocation(&publisher.dir, cid, "A fault").map(|_| ())
    };
    let arrived = |cid: &str| -> Result<bool> {
        let key = (publisher.did.clone(), cid.to_owned());
        Ok(crate::bundle_revocation::load_revocations(&owner.dir)?.contains_key(&key))
    };
    // The same device has another address, and Home has no offer from it yet.
    publisher.node.shutdown().await;
    let readdressed = device_of(&publisher.dir, publisher.key).await?;
    owner.finds(&readdressed);
    let another = crate::bundle_admission::tests::CID_A;
    withdraw(another)?;
    let (status, body) = owner.refresh(&publisher.did).await?;
    assert_eq!(status, 200, "{body}");
    assert!(arrived(another)?);

    // Another device has the publisher's files now, and offers the next version.
    readdressed.shutdown().await;
    let moved = self::device(&publisher.dir).await?;
    owner.finds(&moved);
    let offer = publish(&publisher.dir, &moved, "0.2.0")?;
    let market = carrier::market(&owner.node.endpoint).await?;
    let text = serde_json::to_string(&offer)?;
    market.0.lock().await.receive(&text)?;
    withdraw(first.bundle_cid())?;
    let (status, body) = owner.refresh(&publisher.did).await?;
    assert_eq!(status, 200, "{body}");
    assert!(arrived(first.bundle_cid())?);
    assert_eq!(owner.installed()?[0].1, "0.2.0");
    let now = saved()?;
    assert!(now.id == moved.endpoint.id() && !now.addrs.is_empty());

    // Without that offer Home asks the device that it saved.
    market.0.lock().await.forget_for_test();
    withdraw(offer.bundle_cid())?;
    let (status, body) = owner.refresh(&publisher.did).await?;
    assert_eq!(status, 200, "{body}");
    assert!(arrived(offer.bundle_cid())?);
    Ok(())
}

/// `elastos catalog refresh` asks the running Home, so a withdrawal arrives
/// from the same devices as for Home's own page.
#[tokio::test]
async fn the_refresh_command_finds_the_publisher_as_the_running_home_does() -> Result<()> {
    use crate::api::gateway_local_control::start_gateway_local_control_with_home_url;
    use crate::app_catalog_sync::{refresh_by_running_home, REFRESH_PATH};
    let (publisher, owner) = homes().await?;
    let did = publisher.did.as_str();
    let first = publisher.publish("0.1.0")?;
    owner.install(&first).await?;
    let withdraw = |cid: &str| {
        crate::app_catalog::publish_catalog_revocation(&publisher.dir, cid, "A fault").map(|_| ())
    };
    let arrived = |cid: &str| -> Result<bool> {
        let key = (publisher.did.clone(), cid.to_owned());
        Ok(crate::bundle_revocation::load_revocations(&owner.dir)?.contains_key(&key))
    };

    // The publisher moved to another device and offers the next version there.
    publisher.node.shutdown().await;
    let moved = device(&publisher.dir).await?;
    owner.finds(&moved);
    let offer = publish(&publisher.dir, &moved, "0.2.0")?;
    let market = carrier::market(&owner.node.endpoint).await?;
    let text = serde_json::to_string(&offer)?;
    market.0.lock().await.receive(&text)?;
    withdraw(first.bundle_cid())?;
    let command = || refresh_by_running_home(&owner.dir, did);
    assert_eq!(command().await?, None, "no Home runs yet");
    let endpoint = &owner.node.endpoint;
    let _home = start_gateway_local_control_with_home_url(
        &owner.dir,
        Default::default(),
        None,
        String::new(),
        Some(endpoint.clone()),
    )
    .await?;

    // Only this person's own command may ask.
    let coords = crate::runtime_control::running_home(&owner.dir).await;
    let coords = coords.context("Home does not answer")?;
    let app = crate::runtime_control::attach_to_runtime(&coords).await?;
    for (token, status) in [("", 401), (app.client_token.as_str(), 403)] {
        let answer = reqwest::Client::new()
            .post(format!("{}{REFRESH_PATH}", coords.api_url))
            .bearer_auth(token)
            .json(&json!({"publisher_did": did}))
            .send()
            .await?;
        assert_eq!(answer.status().as_u16(), status);
    }
    assert!(!arrived(first.bundle_cid())?);
    assert!(command().await?.is_some());
    assert!(arrived(first.bundle_cid())?);
    assert_eq!(owner.installed()?[0].1, "0.2.0");

    // The owner also has a source for this publisher, with an older device.
    let app = publisher_source(&owner.dir, did)?.context("not saved")?;
    let older = iroh::SecretKey::from_bytes(&rand::random()).public();
    let mut listed = app.clone();
    listed.name = "publisher".into();
    listed.connect_ticket = carrier::known_peer_ticket(endpoint, older).await;
    let list = |source: &crate::sources::TrustedSource| {
        let mut sources = crate::sources::TrustedSourcesConfig::empty();
        sources.upsert_source(source.clone());
        crate::sources::save_trusted_sources(&owner.dir, &sources)
    };
    list(&listed)?;
    // The device of the newest offer comes first. Without an offer Home goes on
    // to the device that it saved with the app.
    let devices = carrier::publisher_devices(endpoint, did, &[&listed, &app]).await;
    let devices: Vec<_> = devices.iter().map(|device| device.id).collect();
    assert_eq!(devices, [moved.endpoint.id(), older]);
    market.0.lock().await.forget_for_test();
    withdraw(offer.bundle_cid())?;
    assert!(command().await?.is_some());
    assert!(arrived(offer.bundle_cid())?);

    // A withdrawal from that source arrives also when the list of apps is damaged.
    listed.connect_ticket = app.connect_ticket;
    list(&listed)?;
    let another = crate::bundle_admission::tests::CID_A;
    withdraw(another)?;
    let apps = owner.dir.join("ElastOS/System/Auth/installed-apps.json");
    fs::write(apps, "{")?;
    let error = command().await.unwrap_err();
    assert!(error.to_string().contains("unavailable"), "{error}");
    assert!(arrived(another)?);
    Ok(())
}

/// The publisher works on a new computer, and an older one still answers with the
/// catalog that Home read last. A withdrawal arrives, whichever of the two is
/// saved with the app and which ones are sources of the owner. It is the same for
/// the command while no Home runs.
#[tokio::test]
async fn a_withdrawal_arrives_while_an_older_computer_still_answers() -> Result<()> {
    use crate::app_catalog_sync::{refresh_publisher_catalog, saved_places};
    use crate::sources::{save_trusted_sources, TrustedSourcesConfig};
    let (publisher, owner) = homes().await?;
    let did = publisher.did.as_str();
    owner.install(&publisher.publish("0.1.0")?).await?;
    let files = tempfile::tempdir()?;
    let old_dir = files.path().canonicalize()?;
    let old_device = device(&old_dir).await?;
    owner.finds(&old_device);
    let catalog = |dir: &std::path::Path| {
        elastos_common::localhost::publisher_root_path(dir).join("app-catalog.json")
    };
    fs::create_dir_all(catalog(&old_dir).parent().context("no folder")?)?;
    let both_have_the_same = || fs::copy(catalog(&publisher.dir), catalog(&old_dir));
    let withdraw = |number: u8| -> Result<String> {
        let hash = cid::multihash::Multihash::<64>::wrap(0x12, &[number; 32])?;
        let cid = cid::Cid::new_v1(0x55, hash).to_string();
        crate::app_catalog::publish_catalog_revocation(&publisher.dir, &cid, "A fault")?;
        Ok(cid)
    };
    let arrived = |cid: String| -> Result<bool> {
        let key = (publisher.did.clone(), cid);
        Ok(crate::bundle_revocation::load_revocations(&owner.dir)?.contains_key(&key))
    };

    let computers = [&publisher.node, &old_device].map(|node| address(&node.endpoint));
    let ids = [computers[0].id, computers[1].id];
    let tickets = computers.map(carrier::tests::encode_ticket_for);
    let (new, old) = (0, 1);
    let saved_with_app = || -> Result<_> {
        let source = publisher_source(&owner.dir, did)?.context("not saved")?;
        Ok(carrier::decode_ticket_endpoints(&source.connect_ticket)[0].id)
    };
    let keep = |app: usize, sources: &[&str]| -> Result<()> {
        save_trusted_sources(&owner.dir, &TrustedSourcesConfig::empty())?;
        remember_publisher(&owner.dir, did, tickets[app].clone())?;
        assert_eq!(saved_with_app()?, ids[app]);
        let mut listed = TrustedSourcesConfig::empty();
        for (number, ticket) in sources.iter().enumerate() {
            let mut source = publisher_source(&owner.dir, did)?.context("not saved")?;
            source.name = format!("source-{number}");
            source.connect_ticket = ticket.to_string();
            listed.upsert_source(source);
        }
        save_trusted_sources(&owner.dir, &listed)
    };
    let runtime = app_admission_runtime(&owner.dir).await?;
    let refresh = |home_runs: bool| {
        let (runtime, owner) = (&runtime, &owner);
        Box::pin(async move {
            if home_runs {
                let request = serde_json::from_value(json!({"publisher_did": did}))?;
                return refresh_catalog(&owner.dir, Some(&owner.node.endpoint), &request).await;
            }
            let saved = saved_places(&owner.dir, did, None)?;
            refresh_publisher_catalog(runtime, &owner.dir, did, &saved).await
        })
    };

    let mut number = 0;
    for (app, sources) in [
        (new, &[tickets[old].as_str()][..]),
        (old, &[tickets[old].as_str(), tickets[new].as_str()]),
    ] {
        keep(app, sources)?;
        for home_runs in [true, false] {
            both_have_the_same()?;
            refresh(home_runs).await?;
            number += 1;
            let cid = withdraw(number)?;
            refresh(home_runs).await?;
            assert!(arrived(cid)?, "place {app}, Home runs: {home_runs}");
            assert_eq!(saved_with_app()?, ids[app]);
        }
    }

    // A source without a ticket is read too, over a connection of its own.
    keep(old, &[""])?;
    both_have_the_same()?;
    let cid = withdraw(10)?;
    crate::bundle_start_tests::CATALOG_LOOPBACK
        .scope(publisher.dir.clone(), refresh(true))
        .await?;
    assert!(arrived(cid)?);

    // The newest offer names the old computer. Home keeps the one with the newest
    // catalog.
    keep(new, &[])?;
    let offer = publish(&publisher.dir, &old_device, "0.2.0")?;
    let market = carrier::market(&owner.node.endpoint).await?;
    let text = serde_json::to_string(&offer)?;
    market.0.lock().await.receive(&text)?;
    both_have_the_same()?;
    let cid = withdraw(20)?;
    refresh(true).await?;
    assert!(arrived(cid)?);
    assert_eq!(saved_with_app()?, ids[new]);
    market.0.lock().await.forget_for_test();

    // The new computer is off for one refresh. Home keeps it, and asks it again.
    keep(new, &[&tickets[old]])?;
    both_have_the_same()?;
    publisher.node.shutdown().await;
    refresh(true).await?;
    assert_eq!(saved_with_app()?, ids[new]);
    let again = device_of(&publisher.dir, publisher.key).await?;
    owner.finds(&again);
    let cid = withdraw(11)?;
    refresh(true).await?;
    assert!(arrived(cid)?);

    // Each computer withdrew another app, and both catalogs have one number.
    let files = [
        publisher.dir.join("publisher/catalog-state.json"),
        catalog(&publisher.dir),
    ];
    let before = [fs::read(&files[0])?, fs::read(&files[1])?];
    let on_the_old = withdraw(12)?;
    both_have_the_same()?;
    fs::write(&files[0], &before[0])?;
    fs::write(&files[1], &before[1])?;
    let on_the_new = withdraw(13)?;
    refresh(true).await?;
    assert!(arrived(on_the_old)? && arrived(on_the_new)?);
    Ok(())
}

/// One saved computer sends its catalog so slowly that it does not end. What
/// another one has already answered does not wait for it.
#[tokio::test]
async fn a_slow_computer_does_not_hold_a_withdrawal_back() -> Result<()> {
    let (publisher, owner) = homes().await?;
    let did = publisher.did.as_str();
    let app = publisher.publish("0.1.0")?;
    owner.install(&app).await?;
    let slow = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
        .alpns(vec![b"elastos/carrier/1".to_vec()])
        .bind()
        .await?;
    let mut source = publisher_source(&owner.dir, did)?.context("not saved")?;
    source.name = "slow".into();
    source.connect_ticket = carrier::tests::encode_ticket_for(address(&slow));
    let mut sources = crate::sources::TrustedSourcesConfig::empty();
    sources.upsert_source(source);
    crate::sources::save_trusted_sources(&owner.dir, &sources)?;
    let (asked, was_asked) = tokio::sync::oneshot::channel();
    let serving = tokio::spawn(async move {
        let connection = slow.accept().await.unwrap().await.unwrap();
        let (mut send, _recv) = connection.accept_bi().await.unwrap();
        send.write_all(&60_000u64.to_be_bytes()).await.unwrap();
        asked.send(()).unwrap();
        while send.write_all(b" ").await.is_ok() {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    });

    crate::app_catalog::publish_catalog_revocation(&publisher.dir, app.bundle_cid(), "A fault")?;
    let refresh = tokio::time::timeout(Duration::from_secs(45), owner.refresh(did));
    let (status, body) = refresh.await.context("the refresh waits")??;
    assert_eq!(status, 200, "{body}");
    let key = (publisher.did.clone(), app.bundle_cid().to_owned());
    assert!(crate::bundle_revocation::load_revocations(&owner.dir)?.contains_key(&key));
    soon(was_asked).await?;
    serving.abort();
    Ok(())
}

/// Home finds an app, stops and starts again. The app is there at once, and
/// before the first one was found Home says that it is still looking.
#[tokio::test]
async fn a_found_app_is_there_when_home_starts_again() -> Result<()> {
    let (publisher, mut owner) = homes().await?;
    let list = |owner: &Owner| owner.press("", Value::Null);
    let (_, mut none) = list(&owner).await?;
    let lists = none.as_object_mut().context("no answer")?.remove("lists");
    assert!(lists.is_some_and(|lists| lists.is_string()));
    assert_eq!(
        none,
        json!({"capsules": [], "looking": true, "services": [], "webspaces": [], "other_homes": false})
    );

    let offer = publisher.publish("0.1.0")?;
    let topic = "__elastos_internal/marketplace-capsules-v1";
    let peers = [publisher.node.endpoint.id().to_string()];
    let join = json!({"op": "gossip_join_peers", "topic": topic, "peers": peers});
    let gossip = carrier::CarrierGossipProvider::new(owner.node.gossip_state.clone());
    gossip.send_raw(&join).await?;
    let kept = owner.dir.join("marketplace-found-offers.json");
    tokio::time::timeout(Duration::from_secs(30), async {
        while !kept.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .context("the found app was not kept")?;

    // Nobody else is there when this Home starts again.
    let again = device(&owner.dir).await?;
    std::mem::replace(&mut owner.node, again).shutdown().await;
    publisher.node.shutdown().await;
    let (_, body) = list(&owner).await?;
    assert_eq!(
        body["capsules"][0]["bundle_cid"],
        offer.bundle_cid(),
        "{body}"
    );
    assert_eq!(body["capsules"][0]["install_state"], "available");
    assert_eq!(body["looking"], false);

    // What is on disk is checked again. A changed offer is not shown.
    let mut changed: Value = serde_json::from_slice(&fs::read(&kept)?)?;
    changed[0]["payload"]["name"] = json!("another");
    fs::write(&kept, changed.to_string())?;
    let again = device(&owner.dir).await?;
    std::mem::replace(&mut owner.node, again).shutdown().await;
    assert_eq!(list(&owner).await?.1["capsules"], json!([]));
    Ok(())
}

/// `elastos catalog publish` only puts a version on the publisher's list. The
/// owner's Home reads that list by itself, and Marketplace offers the version
/// with its Update button, also to an owner who put the card in Inbox away.
#[tokio::test]
async fn marketplace_offers_a_version_that_only_the_publishers_list_names() -> Result<()> {
    let (publisher, owner) = homes().await?;
    owner.install(&publisher.publish("0.1.0")?).await?;
    let list = |version: &str, asks: Value| {
        let folder = draft(&publisher.dir, version, asks)?;
        crate::app_catalog::publish_catalog_app(&publisher.dir, &folder)
    };
    let look = || {
        let looks = crate::app_catalog_sync::ask_for_withdrawals;
        Box::pin(looks(&owner.dir, Some(&owner.node.endpoint)))
    };
    let update = |offers: Vec<Value>| -> Vec<Value> {
        let mut offers = offers;
        offers.retain(|row| row["install_state"] == "update");
        offers
    };
    look().await?;
    assert!(update(owner.offers().await?).is_empty());

    let before = owner.press("", json!({})).await?.1["lists"].clone();
    // An open page hears of the news by the name of the lists.
    crate::app_update_news::learned(&owner.dir, &list("0.2.0", json!([]))?)?;
    assert_ne!(owner.press("", json!({})).await?.1["lists"], before);
    look().await?;
    let rows = update(owner.offers().await?);
    let [row] = &rows[..] else {
        panic!("Marketplace offers {rows:?}")
    };
    assert_eq!(
        (&row["name"], &row["version"]),
        (&json!("notes"), &json!("0.2.0"))
    );
    assert_eq!(row["publisher_did"], json!(publisher.did));
    let told = row["description"].as_str().unwrap_or_default();
    assert!(told.starts_with("You have 0.1.0. Update loads"), "{told}");
    assert_eq!(owner.installed()?, [("notes".into(), "0.1.0".into(), 1)]);

    // "Not now" is about the card in Inbox.
    let id = row["announcement"]["update"].as_str().context("no name")?;
    let person = crate::auth::load_auth_state(&owner.dir)?.sessions.remove(0);
    crate::app_update_news::seen(&owner.dir, &person.grant.principal_id, id, true)?;
    assert_eq!(update(owner.offers().await?), rows);
    // Nobody is asked for a publisher whom the owner does not trust any more.
    let trust = fs::read(owner.dir.join("config.toml"))?;
    fs::write(owner.dir.join("config.toml"), "")?;
    assert!(update(owner.offers().await?).is_empty());
    let (status, body) = owner.press("/install", row["announcement"].clone()).await?;
    assert_eq!((status, body["message"].is_string()), (409, true), "{body}");
    fs::write(owner.dir.join("config.toml"), trust)?;

    let (status, body) = owner.press("/install", row["announcement"].clone()).await?;
    assert_eq!(status, 200, "{body}");
    assert_eq!(owner.installed()?, [("notes".into(), "0.2.0".into(), 1)]);
    assert!(update(owner.offers().await?).is_empty());
    // The same button in another window finds nothing left to do, and says so.
    let (status, body) = owner.press("/install", row["announcement"].clone()).await?;
    assert_eq!((status, body["message"].is_string()), (409, true), "{body}");

    // One that wants more is loaded, and waits for the yes in Inbox.
    let documents =
        json!([{"resource": "localhost://Users/self/Documents/*", "actions": ["read"]}]);
    list("0.3.0", documents)?;
    look().await?;
    let row = update(owner.offers().await?).pop().context("no offer")?;
    let (status, body) = owner.press("/install", row["announcement"].clone()).await?;
    assert_eq!(
        (status, &body["code"]),
        (409, &json!("app_update_pending")),
        "{body}"
    );
    assert_eq!(owner.installed()?, [("notes".into(), "0.2.0".into(), 1)]);
    assert!(update(owner.offers().await?).is_empty());
    Ok(())
}

/// `elastos publish --bundle` puts a version on the list and offers it from the
/// publisher's Home. Marketplace has one Update for it, and always the newest.
#[tokio::test]
async fn marketplace_has_one_update_for_an_app_and_it_is_the_newest() -> Result<()> {
    let (publisher, owner) = homes().await?;
    owner.install(&publisher.publish("0.1.0")?).await?;
    let look = || {
        let looks = crate::app_catalog_sync::ask_for_withdrawals;
        Box::pin(looks(&owner.dir, Some(&owner.node.endpoint)))
    };
    let updates = async || {
        let mut rows = owner.offers().await?;
        rows.retain(|row| row["install_state"] == "update");
        let rows = rows.into_iter();
        let shown = rows.map(|row| {
            (
                row["version"].clone(),
                row["announcement"]["update"].is_string(),
            )
        });
        anyhow::Ok(shown.collect::<Vec<_>>())
    };
    let offered = publisher.publish("0.2.0")?;
    look().await?;
    assert_eq!(updates().await?, [(json!("0.2.0"), true)]);
    let market = carrier::market(&owner.node.endpoint).await?;
    market
        .0
        .lock()
        .await
        .receive(&serde_json::to_string(&offered)?)?;
    assert_eq!(updates().await?, [(json!("0.2.0"), false)]);
    let folder = draft(&publisher.dir, "0.3.0", json!([]))?;
    crate::app_catalog::publish_catalog_app(&publisher.dir, &folder)?;
    look().await?;
    assert_eq!(updates().await?, [(json!("0.3.0"), true)]);
    Ok(())
}

/// A Marketplace that stands open looks at the offers now and then. The name of
/// the lists in that answer says when the installed apps changed as well.
#[tokio::test]
async fn an_open_marketplace_learns_that_an_installed_app_changed() -> Result<()> {
    let (publisher, owner) = homes().await?;
    let app = publisher.publish("0.1.0")?;
    owner.install(&app).await?;
    let lists = async || anyhow::Ok(owner.press("", json!({})).await?.1["lists"].clone());
    let row = |catalog: &Value| {
        let mut rows = catalog["capsules"].as_array().into_iter().flatten();
        rows.find(|row| row["name"] == "notes").cloned()
    };
    let shown = owner.catalog().await?;
    assert_eq!(row(&shown).context("not listed")?["launchable"], true);
    assert!(shown["lists"].is_string(), "{}", shown["lists"]);
    assert_eq!(lists().await?, shown["lists"]);

    let revoke = crate::app_catalog::publish_catalog_revocation;
    let catalog = revoke(&publisher.dir, app.bundle_cid(), "A fault")?;
    crate::bundle_revocation::record_revocations(&owner.dir, &catalog.revocations)?;
    assert_ne!(lists().await?, shown["lists"]);
    let after = owner.catalog().await?;
    assert_eq!(row(&after).context("not listed")?["launchable"], false);
    assert_eq!(lists().await?, after["lists"]);
    assert!(after["apps_unread"].is_null());

    // A list that cannot be read is no empty one, and the answer says so.
    fs::write(owner.dir.join(crate::app_install::FILE), "{")?;
    let unread = owner.catalog().await?;
    assert_eq!((row(&unread), &unread["apps_unread"]), (None, &json!(true)));
    Ok(())
}
