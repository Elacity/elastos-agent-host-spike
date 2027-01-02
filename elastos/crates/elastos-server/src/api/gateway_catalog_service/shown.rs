//! What the service `catalog` shows of apps, offers, models and items.

use super::*;

pub(super) fn installed_row(
    row: &Value,
    entries: &[&Value],
    names: &HashMap<String, String>,
    allowed: &HashMap<(String, String), Allowed>,
) -> Value {
    let field = |name: &str| row[name].as_str().unwrap_or_default();
    let name = field("name");
    let removable = row["active_cid"].is_string() && row["publisher_did"].is_string();
    let maker = match row["publisher_key"].as_str() {
        Some(key) => json!({"key": key, "approved": row["publisher_approved"] == true}),
        // Home names a publisher of its own only when it checked the release.
        None if row["publisher_did"].is_string() => json!({"home": true}),
        None => Value::Null,
    };
    let needs = row["requires"].as_array().into_iter().flatten();
    let needs: Vec<_> = needs
        .filter_map(|need| names.get(need["name"].as_str()?).cloned())
        .collect();
    let kind = match field("role") {
        "viewer" => "viewer",
        "content" => "content",
        _ => "app",
    };
    let picture = row["icon"]
        .as_array()
        .is_some_and(|icons| !icons.is_empty());
    let mut answer = json!({
        "id": if removable { app_id(row) } else { name.to_string() },
        "name": title(row),
        "version": field("version"),
        "kind": kind,
        "installed": row["installed"] == true,
        "removable": removable,
        "opens": opens(row),
        "maker": maker,
        "trust": field("trust_state"),
        "signed": field("signature_state"),
        "can": can(entries),
        "takes": takes(row, entries, names),
        "needs": needs,
        "pays": field("payment_state") == "provider",
        "protected": field("drm_state") == "provider",
        "shared_content": row["cid"].is_string(),
        "type": field("type"),
    });
    // For a withdrawal the catalog description repeats the publisher's words.
    // Keep those words out of the filter for app descriptions.
    if let Some(reason) = row["withdrawal_reason"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        answer["withdrawal_reason"] = json!(reason);
        answer["about"] = json!("");
    } else {
        answer["about"] = json!(about(row));
    }
    if let Some(note) = row["maker_note"].as_str() {
        answer["note"] = json!(note);
    }
    if matches!(
        field("state"),
        "service_waiting" | "service_not_running" | "service_missing" | "service_withdrawn"
    ) {
        answer["service_state"] = row["state"].clone();
    }
    if let Some(viewer) = row["viewer_title"].as_str() {
        answer["viewer"] = json!(viewer);
    }
    if picture {
        answer["picture"] = json!(format!("catalog/icon/{name}"));
    }
    if let Some(allowed) = removable
        .then(|| allowed.get(&(field("publisher_did").into(), name.into())))
        .flatten()
    {
        answer["asks"] = json!(allowed.asks);
        if let Some((version, asks)) = &allowed.next {
            answer["next"] = json!({"version": version, "asks": asks});
        }
    }
    answer
}

pub(super) fn installed_apps(
    catalog: &Value,
    interfaces: &Value,
    allowed: &HashMap<(String, String), Allowed>,
) -> Vec<Value> {
    let rows: Vec<_> = catalog["capsules"]
        .as_array()
        .into_iter()
        .flatten()
        .collect();
    let name = |row: &Value| row["name"].as_str().unwrap_or_default().to_string();
    let names = rows.iter().map(|row| (name(row), title(row))).collect();
    let mut entries: HashMap<&str, Vec<&Value>> = HashMap::new();
    for entry in interfaces["interfaces"].as_array().into_iter().flatten() {
        let of = entry["capsule"].as_str().unwrap_or_default();
        entries.entry(of).or_default().push(entry);
    }
    let of = |row: &Value| {
        let name = row["name"].as_str().unwrap_or_default();
        entries.get(name).map(Vec::as_slice).unwrap_or_default()
    };
    rows.into_iter()
        .filter(|row| is_listed(row))
        .map(|row| installed_row(row, of(row), &names, allowed))
        .collect()
}

/// Inbox owns the update action. Match its notices to the exact installation.
pub(super) fn show_updates(apps: &mut [Value], notices: Vec<crate::app_update_news::Told>) {
    let versions: HashMap<_, _> = notices
        .into_iter()
        .map(|notice| {
            let app = &notice.app;
            let id = installation_id(&app.publisher_did, &app.app_name, app.install_number);
            (id, (notice.card_id(), notice.version))
        })
        .collect();
    for app in apps {
        if let Some((card, version)) = app["id"].as_str().and_then(|id| versions.get(id)) {
            app["available_version"] = json!(version);
            app["notification_id"] = json!(card);
        }
    }
}

pub(super) fn install_result(name: &str, body: &Value) -> Value {
    if body["waits"] == true {
        return json!({"done": false, "waiting": true});
    }
    let said = match body["webspace"].is_string() {
        true => format!(
            say!("server.name_is_here_now_open_it_in_library"),
            name = name
        ),
        false => format!(say!("server.name_is_installed"), name = name),
    };
    json!({"done": true, "said": said})
}

/// Keep only the service lookup fields beside what the screen displays.
pub(in super::super) fn summary(row: &Value) -> Option<Value> {
    let service = row["service"]["name"]
        .as_str()
        .map(|name| json!({"name": name}));
    Some(json!({
        "summary": offer(row)?, "needs": row["needs"],
        "service": service, "incompatible": row["incompatible"],
    }))
}

pub(super) fn offer(row: &Value) -> Option<Value> {
    let field = |name: &str| row[name].as_str();
    row["announcement"].as_object()?;
    field("bundle_cid")?;
    let screenshots: Vec<_> = row["screenshots"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .take(3)
        .map(screenshot_ref)
        .collect();
    let state = field("install_state").unwrap_or("available");
    let about = field("description")
        .map(str::trim)
        .filter(|text| !text.is_empty());
    let about = about.unwrap_or(say!("server.the_publisher_gave_no_description"));
    Some(json!({
        "id": offer_id(row),
        "screenshots":screenshots,
        "name": field("name")?,
        "about": about.chars().take(MAX_ABOUT_CHARS).collect::<String>(),
        "version": field("version").unwrap_or_default(),
        "maker": {
            "key": field("publisher_fingerprint").unwrap_or_default(),
            "approved": field("trust_state") == Some("trusted"),
            "asked": field("trust_state") == Some("asked"),
        },
        "asks": few(
            sentences(field("human_asks").unwrap_or_default()),
            say!("server.home_shows_all_of_them_before_it_installs"),
        ),
        "state": state,
        "installed": matches!(state, "installed" | "update"),
        "service": row["service"].is_object(),
        "incompatible": row["incompatible"],
        "webspace": row["webspace"].is_object(),
        "paid": row["access"].is_object(),
        "numbered": row["access"]["chain"] == elastos_common::owned_copy::OWNED_COPIES_CHAIN,
    }))
}

/// The services that an offered app uses: whether each is here, and whether
/// somebody offers it, so that Home can bring it with the app.
pub(super) fn needs(row: &Value, offers: &[Value]) -> Vec<Value> {
    let needs = row["needs"].as_array().into_iter().flatten();
    let needs = needs.filter(|need| need["service"].is_string());
    let needs = needs.map(|need| {
        let offer = offer_of_service(offers, &need["service"]);
        let cannot = offer.and_then(|offer| offer["incompatible"].as_str());
        let mut shown = json!({
            "word": need["word"].as_str().unwrap_or_default(),
            "key": need["publisher_key"].as_str().unwrap_or_default(),
            "here": need["here"] == true,
            "offered": offer.is_some() && cannot.is_none(),
        });
        if let Some(why) = cannot.filter(|_| need["here"] != true) {
            shown["incompatible"] = json!(why);
        }
        shown
    });
    needs.collect()
}

/// One that runs on this computer comes before one that does not.
pub(super) fn offer_of_service<'a>(offers: &'a [Value], service: &Value) -> Option<&'a Value> {
    let offers = offers.iter();
    let mut offers = offers.filter(|offer| offer["service"]["name"] == *service);
    let first = offers.next()?;
    let runs = |offer: &&Value| !offer["incompatible"].is_string();
    let runs_here = std::iter::once(first).chain(offers).find(runs);
    Some(runs_here.unwrap_or(first))
}

/// The state of a model on this computer, without the names Home works by.
pub(super) fn model_state(runtime: &Value) -> Value {
    let work = &runtime["preparation"];
    let is = |of: &Value, name: &str| of[name] == true;
    let mut state = json!({
        "here": is(runtime, "admitted"),
        "kept": is(runtime, "kept"),
        "ready": is(runtime, "dispatch_ready"),
    });
    if let Some(why) = runtime["dispatch_unavailable_reason"].as_str() {
        state["why"] = json!(why);
    }
    if let Some(offer) = runtime["offer_id"].as_str() {
        state["offer"] = json!(offer);
    }
    if work.is_object() {
        state["work"] = json!({
            "state": work["state"],
            "done": work["completed_bytes"].as_u64().unwrap_or_default(),
            "of": work["total_bytes"].as_u64().unwrap_or_default(),
            "stopping": is(work, "cancel_requested"),
            "finishing": is(work, "activation_pending"),
            "failed": work["failure_class"],
        });
    }
    state
}

pub(super) fn models(catalog: &Value) -> Result<Value, Refusal> {
    let state = catalog["model_catalog_state"]
        .as_str()
        .unwrap_or("unconfigured");
    let rows = catalog["capsules"].as_array().into_iter().flatten();
    let rows = rows.filter(|row| row["source"] == "signed-model-catalog");
    let mut models: Vec<Value> = Vec::new();
    for row in rows {
        let id = row["cid"].as_str().filter(|cid| is_model(cid));
        let size = row["content_size_bytes"].as_u64().filter(|size| *size > 0);
        let maker = row["publisher_did"].as_str().and_then(maker_key);
        // A model that Home did not check is no model: the whole list waits.
        let (Some(id), Some(size), Some(maker), "verified") = (id, size, maker, state) else {
            return Err(refused(Why::Unavailable, MODELS_AWAY));
        };
        let said = row["description"].as_str().unwrap_or_default().trim();
        let plain = !said.is_empty() && !is_technical(said);
        models.push(json!({
            "id": id,
            "name": title(row),
            "about": if plain { said } else { say!("server.language_model_for_assistant") },
            "version": row["version"].as_str().unwrap_or_default(),
            "size": size,
            "fits": row["model_memory_fit"].as_str().unwrap_or("unavailable"),
            "blocked": row["model_start_blocked_by"].is_string(),
            "maker": {"key": maker, "checked": row["signature_state"] == "catalog-signature-verified"},
            "runtime": model_state(&row["model_runtime"]),
        }));
    }
    Ok(json!({"state": state, "models": models}))
}

pub(super) fn is_model(cid: &str) -> bool {
    let letters = |ch: u8| ch.is_ascii_lowercase() || (b'2'..=b'7').contains(&ch);
    cid.len() == 59 && cid.starts_with("bafybei") && cid.bytes().all(letters)
}

pub(super) fn maker_key(did: &str) -> Option<String> {
    let key = crate::crypto::decode_did_key(did).ok()?;
    Some(crate::publisher_key::fingerprint(&key))
}

/// A model that another Home shares with this one: who gets what a person
/// writes, who pays, and until when.
pub(super) fn shared_model(offer: &Value, now: u64) -> Option<Value> {
    let text = |value: &Value| {
        let text = value
            .as_str()
            .map(str::trim)
            .filter(|text| !text.is_empty());
        text.map(str::to_owned)
    };
    let has = |name: &str| {
        let kinds = offer[name].as_array().into_iter().flatten();
        kinds.into_iter().any(|kind| kind == "text/plain")
    };
    let service = offer["remote_service"].as_object()?;
    let id = offer["id"].as_str()?;
    let name = text(&offer["title"])?;
    let ends = service
        .get("expires_at")?
        .as_u64()
        .filter(|ends| *ends > now)?;
    if offer["operation"] != "text.generate"
        || !has("input_modalities")
        || !has("output_modalities")
    {
        return None;
    }
    let owner = service.get("display_name").and_then(text);
    let home = owner.clone().unwrap_or_else(|| "another Home".into());
    let hosted = &offer["hosted"];
    let through = format!("Through {home}");
    let mut facts = vec![(
        "Model",
        text(&hosted["requested_selector"]).unwrap_or(name.clone()),
    )];
    let limits = limits(&offer["policy"]);
    if hosted.is_object() {
        let processor = text(&hosted["backend_provider_label"]);
        let named = processor
            .clone()
            .unwrap_or_else(|| "a hosted processor".into());
        let payer = text(&hosted["payer"]).filter(|payer| payer != "this Home");
        let policy = text(&hosted["privacy_policy_ref"]).filter(|_| processor.is_some());
        facts.push(("Processor", processor.unwrap_or(home.clone())));
        facts.push(("What you write goes to", format!("{home}, then {named}")));
        facts.push((
            "Payer",
            payer.unwrap_or_else(|| format!("The person at {home}")),
        ));
        facts.push(("Limits", limits));
        facts.push((
            "Privacy",
            policy.unwrap_or_else(|| {
                format!(
                    say!("server.home_and_named_get_what_you_write_how_long"),
                    home = home,
                    named = named
                )
            }),
        ));
    } else {
        facts.push(("Processor", home.clone()));
        facts.push(("What you write goes to", home.clone()));
        facts.push(("Limits", limits));
        facts.push((
            "Privacy",
            say!("server.what_you_write_leaves_this_home").into(),
        ));
    }
    facts.push(("Availability", through));
    let facts: Vec<_> = facts
        .into_iter()
        .filter(|(_, value)| !value.is_empty())
        .map(|(term, value)| json!({"term": term, "value": value}))
        .collect();
    Some(json!({
        "id": id,
        "name": name,
        "owner": owner.unwrap_or_else(|| "Another Home".into()),
        "ends_at": ends,
        "facts": facts,
    }))
}

pub(super) fn limits(policy: &Value) -> String {
    let mut parts = Vec::new();
    match policy["concurrency_limit"].as_u64() {
        Some(1) => parts.push("1 answer at a time".to_string()),
        Some(count) => parts.push(format!("{count} answers at a time")),
        None => {}
    }
    if let Some(bytes) = policy["input_bytes_limit"].as_u64() {
        parts.push(format!("questions up to {bytes} bytes"));
    }
    match policy["runtime_ms_limit"].as_u64() {
        Some(ms) if ms % 1000 == 0 => parts.push(format!("{} seconds", ms / 1000)),
        Some(ms) => parts.push(format!("{ms} ms")),
        None => {}
    }
    parts.join("; ")
}

pub(super) fn shared_models(reply: &Value, now: u64) -> Value {
    let data = if reply["data"].is_object() {
        &reply["data"]
    } else {
        reply
    };
    let offers = data["offers"].as_array().into_iter().flatten();
    let mut models: Vec<Value> = Vec::new();
    for model in offers.filter_map(|offer| shared_model(offer, now)) {
        if !models.iter().any(|seen| seen["id"] == model["id"]) {
            models.push(model);
        }
    }
    let services = data["remote_services"].as_array().into_iter().flatten();
    let away = services
        .filter(|service| service["status"] != "reachable")
        .count();
    json!({"models": models, "unreachable": away})
}

pub(super) fn access_refusal(status: StatusCode) -> Refusal {
    match status {
        StatusCode::SERVICE_UNAVAILABLE => refused(
            Why::Unavailable,
            say!("server.home_could_not_save_the_choice_check_home"),
        ),
        StatusCode::BAD_REQUEST => refused(Why::Denied, NOT_A_NAME),
        StatusCode::CONFLICT => refused(Why::Denied, LIST_FULL),
        StatusCode::UNPROCESSABLE_ENTITY => refused(Why::Denied, PUBLISHERS_FULL),
        _ => refused(Why::Denied, NOT_ALLOWED),
    }
}

/// Why a model was not got, in the words of the class that Home names.
pub(super) fn model_refusal(reply: &Reply) -> Refusal {
    let own = reply.body["message"].as_str().unwrap_or_default();
    let said = match reply.code() {
        "cache_budget_unavailable" => say!("server.this_model_does_not_fit_the_local_cache_2"),
        "memory_budget_unavailable" => say!("server.this_model_exceeds_the_local_model_memory_2"),
        "model_memory_insufficient" => say!("server.this_device_has_less_memory_than_this_model"),
        "model_memory_observation_unavailable" => {
            say!("server.this_home_could_not_check_the_device_memory")
        }
        "request_expired" => say!("server.this_request_is_no_longer_valid_check_your"),
        "not_enough_free_space" if !own.is_empty() => own,
        _ => say!("server.this_could_not_be_confirmed_refresh_to_check"),
    };
    refused(Why::Conflict, said)
}

/// An owner who signed in with a wallet is told to use the passkey. Anybody else
/// is not the owner.
pub(super) fn owner_only(reply: &Reply, words: &str) -> String {
    let own = reply.body["message"].as_str();
    let own = own.filter(|_| reply.code() == "passkey_sign_in");
    own.unwrap_or(words).into()
}

/// What the page knows a refused installation by, in words for the owner.
pub(super) fn install_refusal(reply: &Reply) -> Refusal {
    let own = reply.body["message"]
        .as_str()
        .filter(|text| !text.is_empty());
    let known = match reply.code() {
        "offer_ended" => GONE_OFFER,
        "invalid_announcement" => say!("server.this_offer_is_not_what_its_publisher"),
        "announcement_manifest_mismatch" => {
            say!("server.this_app_is_not_what_its_publisher_announced")
        }
        "publisher_mismatch" => say!("server.someone_else_signed_this_app_it_was_not"),
        "resident_name_reserved" => say!("server.this_app_uses_the_name_of_an_app_that_belongs"),
        "installed_from_another_publisher" => {
            say!("server.this_app_is_installed_from_another_publisher")
        }
        "install_store_full" => say!("server.this_home_has_no_room_for_another_app_remove"),
        "publisher_not_reached" => say!("server.the_app_was_not_installed_its_publisher_may"),
        "publisher_busy" => say!("server.the_publishers_home_is_busy_the_app_was_not"),
        "transfer_failed" => say!("server.the_app_did_not_arrive_completely_it_was_not"),
        "app_requires_bus_v2" => say!("server.this_app_was_made_for_an_older_version_of"),
        "app_cannot_open" => say!("server.this_app_cannot_open_on_this_home_it_was_not"),
        _ => "",
    };
    if reply.status == StatusCode::FORBIDDEN {
        return refused(Why::Denied, owner_only(reply, OWNER_INSTALLS));
    }
    let said = if known.is_empty() {
        own.unwrap_or(NOT_INSTALLED)
    } else {
        known
    };
    refused(Why::Conflict, said)
}

pub(super) fn cover(cid: &Value) -> Value {
    let cid = cid.as_str().unwrap_or_default();
    match is_valid_cid(cid) {
        true => json!(format!("catalog/cover/{cid}")),
        false => Value::Null,
    }
}

/// Why a list that comes from outside is empty: Home waits for the owner's
/// yes, or nobody answered.
pub(super) fn outside_state(answer: &Value) -> &'static str {
    let is = |name: &str| answer[name] == true;
    match (
        is("needsApproval") || is("needs_approval"),
        is("unavailable"),
    ) {
        (true, _) => "needs-yes",
        (_, true) => "unreachable",
        _ => "ok",
    }
}

pub(super) fn channels(answer: &Value) -> Value {
    let rows = answer["channels"].as_array().into_iter().flatten();
    let rows = rows.map(|row| {
        json!({
            "id": row["address"],
            "name": row["name"].as_str().unwrap_or_default(),
            "about": row["description"].as_str().unwrap_or_default(),
            "kinds": row["categories"].as_array().cloned().unwrap_or_default(),
            "items": row["itemsCount"].as_u64().unwrap_or_default(),
            "picture": cover(&row["imageCid"]),
        })
    });
    json!({"state": outside_state(answer), "channels": rows.collect::<Vec<_>>()})
}

/// The title and the cover that the maker of an item gave it. What it costs
/// and who may open it are Home's own answers and never read from here.
pub(super) fn facts_of(id: &str, document: &Value) -> Option<Value> {
    let name = document["name"].as_str().unwrap_or_default().trim();
    let name: String = name
        .chars()
        .filter(|ch| !ch.is_control())
        .take(MAX_TITLE_CHARS)
        .collect();
    let image = document["image"].as_str().unwrap_or_default().trim();
    let picture = cover(&json!(image.strip_prefix("ipfs://").unwrap_or_default()));
    let known = !name.is_empty() || !picture.is_null();
    known.then(|| json!({"id": id, "name": name, "picture": picture}))
}
