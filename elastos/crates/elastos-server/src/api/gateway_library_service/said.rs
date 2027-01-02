//! What Library's own answers say, in the words and fields of a screen: an
//! object, a place, what stands beside a deed, and a refusal in words for a
//! person. Nothing here asks or decides anything.

use super::*;

/// Documents reads a text of up to 16 KiB. Library shows a longer one itself.
pub(super) const MOST_IN_DOCUMENTS: u64 = 16 * 1024;

/// On a row: the document of this file that an earlier release published. It
/// stands apart from what Library shares, and only `documents` knows it.
pub(super) const PUBLISHED_DOCUMENT: &str = "published_document";

/// The reason of a request that Library's provider refused, in words. A text
/// of its own that is not made for a person does not leave Home.
pub(super) fn refusal_of(error: &Value) -> Refused {
    let text = |key: &str| error[key].as_str().unwrap_or_default();
    let message = text("message");
    let known = match (text("code"), text("reason")) {
        ("home_locked", _) => (Why::Denied, LOCKED),
        ("not_enough_space", _) => (Why::Invalid, FULL),
        ("name_taken", _) => (Why::Conflict, NAME_TAKEN),
        ("stale_revision", _) => (Why::Conflict, CHANGED),
        ("empty_file", _) => (Why::Invalid, say!("server.empty_files_cant_be_shared")),
        ("too_large", _) => (
            Why::Invalid,
            say!("server.this_file_is_too_large_to_share_files_up_to_8"),
        ),
        ("unavailable", _) => (
            Why::Invalid,
            say!("server.sharing_isnt_available_right_now_try_again"),
        ),
        ("changed_since_publish", _) => (
            Why::Invalid,
            say!("server.this_file_changed_after_you_shared_it_stop"),
        ),
        ("copy_record_failed", _) => (
            Why::Invalid,
            say!("server.home_could_not_save_the_record_of_the_copy"),
        ),
        ("copy_record_unreadable", _) => (
            Why::Invalid,
            say!("server.home_could_not_read_what_was_shared_before"),
        ),
        ("published_withdraw_first", _) if message.starts_with("This folder") => (
            Why::Invalid,
            say!("server.this_folder_has_shared_files_stop_sharing"),
        ),
        ("published_withdraw_first", _) => (
            Why::Invalid,
            say!("server.stop_sharing_this_file_before_deleting_it"),
        ),
        ("unsupported", "folder") => (Why::Invalid, say!("server.folders_cant_be_shared")),
        ("unsupported", "protected") => {
            (Why::Invalid, say!("server.protected_files_cant_be_shared"))
        }
        ("unsupported", "too_many_links") => (
            Why::Invalid,
            say!("server.this_folder_holds_more_than_4_096_links_move"),
        ),
        ("unsupported", "link") => (
            Why::Invalid,
            say!("server.this_is_a_link_or_it_is_in_a_linked_folder"),
        ),
        ("unsupported" | "not_allowed_here", _) => (
            Why::Invalid,
            say!("server.this_file_cant_be_shared_from_here"),
        ),
        ("provider_unavailable" | "provider_error", _) => (Why::Unavailable, AWAY),
        _ if message.contains("destination already exists") => (Why::Conflict, NAME_TAKEN),
        _ if message.starts_with("library object revision") => (Why::Conflict, CHANGED),
        _ => (Why::Invalid, ""),
    };
    match known {
        (kind, "") if is_a_sentence(message) => refused(kind, message),
        (kind, "") => refused(kind, NOT_DONE),
        (kind, text) => refused(kind, text),
    }
}

/// Library's own sentences for a person begin with a capital letter, end with
/// a full stop and name no address.
pub(in crate::api) fn is_a_sentence(message: &str) -> bool {
    let told = message.starts_with(|letter: char| letter.is_uppercase()) && message.ends_with('.');
    told && !message.contains("://") && !message.contains('_') && !message.contains("Runtime")
}

pub(super) fn milliseconds(seconds: &Value) -> Value {
    json!(seconds.as_u64().unwrap_or_default().saturating_mul(1000))
}

pub(super) fn is_space(id: &str) -> bool {
    id == "localhost://WebSpaces" || id.starts_with("localhost://WebSpaces/")
}

pub(super) fn blocked_text(reason: &str) -> &'static str {
    match reason {
        "protected_principal_root_object_not_encrypted" => "Not encrypted",
        "protected_principal_root_object_damaged" => "Damaged or not readable here",
        "home_locked" => LOCKED,
        _ => "Home cannot open it here",
    }
}

/// What a person may do with it, by the names of the operations.
pub(super) fn can(row: &Value) -> Vec<&'static str> {
    let has = |name: &str| {
        let names = row["capabilities"].as_array().into_iter().flatten();
        names.into_iter().any(|known| known == name)
    };
    let id = row["uri"].as_str().unwrap_or_default();
    let published = row["published"] == true;
    let mut can: Vec<_> = [
        ("rename", "rename"),
        ("move", "move"),
        ("copy", "copy"),
        ("trash", "trash"),
        ("restore", "restore"),
        ("delete_permanently", "delete"),
        ("unpublish", "unpublish"),
        ("compress_archive", "compress"),
        ("extract_archive", "extract"),
        ("repair", "repair"),
        ("download", "download"),
        ("protect", "protect"),
    ]
    .into_iter()
    .filter(|(name, _)| has(name))
    .map(|(_, operation)| operation)
    .collect();
    if has("publish") && !published {
        can.push("publish");
    }
    if row[PUBLISHED_DOCUMENT].is_string() && !can.contains(&"unpublish") {
        can.push("unpublish");
    }
    // Trash takes things only by `trash`; a Space says itself whether it takes any.
    let folder = row["kind"] == "directory";
    let takes = match is_space(id) {
        true => has("new_folder") || has("write") || row["metadata"]["readonly"] == false,
        false => has("rename") || has("list") && !id.ends_with("/.Trash"),
    };
    if folder && takes && !row["blocked_reason"].is_string() {
        can.extend(["keep", "make-folder", "make-file"]);
    }
    can
}

/// Before the address of an object, this is the name of its picture for
/// `picture.home`.
pub(in crate::api) const PICTURE: &str = "library:";

/// Whether Home shows this file as a small picture in a list: a picture itself
/// and not a large one, since Home sends it as it is.
pub(in crate::api) fn has_picture(row: &Value) -> bool {
    let small = |size| size <= MAX_PICTURE as u64;
    row["mime"]
        .as_str()
        .is_some_and(|kind| PICTURE_TYPES.contains(&kind))
        && row["size"].as_u64().is_some_and(small)
        && !row["blocked_reason"].is_string()
}

/// An object of Library with what a screen shows of it.
pub(in crate::api) fn object(row: &Value) -> Value {
    let text = |key: &str| row[key].as_str().unwrap_or_default();
    let id = text("uri");
    let metadata = &row["metadata"];
    let kind = match text("kind") {
        "directory" => "folder",
        "link" => "link",
        _ => "file",
    };
    let availability = row["availability"]
        .as_str()
        .or(row["availability"]["status"].as_str());
    let published = row["published"] == true;
    let sharing = match (metadata["protected_content"].is_object(), published) {
        (true, true) => Some("protected"),
        (_, true) if availability == Some("repair_needed") => Some("broken"),
        (_, true) => Some("shared"),
        _ if row[PUBLISHED_DOCUMENT].is_string() => Some("document"),
        _ => None,
    };
    let viewers: Vec<_> = viewers(row)
        .filter_map(|viewer| {
            Some(json!({"id": viewer["id"].as_str()?, "name": viewer["label"].as_str()?}))
        })
        .collect();
    let mut object = json!({
        "id": id,
        "name": text("name"),
        "kind": kind,
        "media_type": text("mime"),
        "size": row["size"].as_u64().unwrap_or_default(),
        "created_at": milliseconds(&row["created_at"]),
        "modified_at": milliseconds(&row["modified_at"]),
        "revision": text("revision"),
        "shared": if row["published"].is_null() && kind == "file" { Value::Null } else { json!(published) },
        "can": can(row),
        "viewers": viewers,
    });
    let mut add = |key: &str, value: Option<Value>| {
        if let Some(value) = value {
            object[key] = value;
        }
    };
    let first = row["viewer"].as_str().filter(|id| reads(row, id));
    add("viewer", first.map(Value::from));
    add("sharing", sharing.map(Value::from));
    add(
        "picture",
        has_picture(row).then(|| format!("{PICTURE}{id}").into()),
    );
    add(
        "blocked",
        row["blocked_reason"]
            .as_str()
            .map(|reason| blocked_text(reason).into()),
    );
    let link = row["published_cid"]
        .as_str()
        .filter(|cid| published && !cid.is_empty());
    add("link", link.map(|cid| format!("elastos://{cid}").into()));
    add("content_id", row["content_cid"].as_str().map(Value::from));
    let was = metadata["trash"]["original_uri"].as_str();
    add("was_in", was.map(|was| parent(was).into()));
    let people = row["shared_with"].as_array();
    add(
        "shared_with",
        people
            .filter(|people| !people.is_empty())
            .map(|people| json!(people)),
    );
    // Where the thing in a Space really is. Another address of this Home, or a
    // link that nobody can open yet, says nothing to a person.
    let source = metadata["target_uri"].as_str().filter(|source| {
        let told = !source.starts_with("localhost://") && !source.starts_with("elastos://");
        is_space(id) && !source.trim().is_empty() && told
    });
    add("source", source.map(Value::from));
    // Home did not finish moving this folder to Trash or out of it.
    let unfinished = metadata["part"] == true;
    add("unfinished", unfinished.then_some(Value::Bool(true)));
    object
}

/// Whether this app reads the file of `row`.
pub(super) fn reads(row: &Value, viewer: &str) -> bool {
    viewer != "documents"
        || (row["size"].as_u64().unwrap_or_default() <= MOST_IN_DOCUMENTS
            && !is_space(row["uri"].as_str().unwrap_or_default()))
}

pub(super) fn viewers(row: &Value) -> impl Iterator<Item = &Value> {
    let viewers = row["viewers"].as_array().into_iter().flatten();
    viewers.filter(|viewer| viewer["id"].as_str().is_some_and(|id| reads(row, id)))
}

pub(super) fn place(row: &Value) -> Option<Value> {
    let kind = match row["id"].as_str()? {
        "webspaces" => "spaces",
        kind => kind,
    };
    let mut place =
        json!({"id": row["uri"].as_str()?, "name": row["label"].as_str()?, "kind": kind});
    if let Some(empty) = row["metadata"]["empty"].as_bool() {
        place["empty"] = json!(empty);
    }
    Some(place)
}

/// The addresses that these events are about.
pub(super) fn touched(events: &[Value]) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for event in events {
        let details = &event["details"];
        let named = [
            "old_uri",
            "original_uri",
            "source_uri",
            "trash_uri",
            "target_uri",
        ];
        let named = named.iter().map(|key| &details[*key]);
        for id in [&event["uri"], &details["object"]["uri"]]
            .into_iter()
            .chain(named)
        {
            if let Some(id) = id
                .as_str()
                .filter(|id| !ids.iter().any(|known| known == id))
            {
                ids.push(id.into());
            }
        }
    }
    ids
}

pub(super) fn links(answer: &Value) -> u64 {
    let of = |key: &str| answer[key].as_u64().unwrap_or_default();
    of("links_left_out") + of("links_left_behind")
}

/// What Home says beside the object that it moved, copied or took apart.
pub(in crate::api) fn beside(answer: &Value) -> Value {
    let mut done = json!({"links_left": links(answer)});
    let note = answer["note"].as_str();
    if let Some(note) = note.or(answer["availability"]["note"].as_str()) {
        done["note"] = json!(note);
    }
    // An earlier try was stopped and may have left a part in these places.
    let also = answer["stopped_in"].as_array();
    if let (Some(places), Some(now)) = (also, answer["object"]["uri"].as_str()) {
        done["also"] = json!({ now: places });
    }
    done
}

/// Two of three Homes had confirmed when it was listed. What became of the
/// third one since? Nothing is said while all of them have their part.
pub(in crate::api) fn custody_words(seen: &Value) -> Option<String> {
    let reduced = seen["acknowledged"] == 2 && seen["total"] == 3;
    if !reduced || seen["observed_at"] != "mint" || seen["state"] != "reduced" {
        return None;
    }
    let observed = say!("library.2_of_3_homes_confirmed_at_mint");
    Some(match seen["catch_up"].as_str().unwrap_or_default() {
        "delivered" => format!(
            say!("library.observed_the_third_home_confirmed_its_share"),
            observed = observed
        ),
        "pending" => format!(
            say!("library.observed_delivery_to_the_third_home_is"),
            observed = observed
        ),
        "recovery_reported" => format!(
            say!("library.observed_one_custody_home_reports_an_expired"),
            observed = observed
        ),
        "recovery_required" => format!(
            say!("library.observed_contact_the_pool_operator_to_recover"),
            observed = observed
        ),
        _ => format!(
            say!("library.observed_the_latest_delivery_status_is"),
            observed = observed
        ),
    })
}

/// What Library's record says about a file that is published.
pub(in crate::api) fn status_lines(answer: &Value) -> Vec<Value> {
    let (row, record) = (&answer["object"], &answer["published"]);
    let mut lines = Vec::new();
    let mut say = |label: &str, value: String| {
        lines.push(json!({"label": label, "value": value}));
    };
    let yes = |it: &Value| if *it == true { "Yes" } else { "No" }.to_string();
    let stored = match row["published"] == true {
        true => "Published",
        false => "In your Home",
    };
    say("Stored", stored.into());
    say("Shared", yes(&row["shared"]));
    let state = &record["availability"];
    let availability = state["status"].as_str().or(row["availability"].as_str());
    let plain = |state: &str| state.replace(['_', '-'], " ");
    if let Some(state) = availability {
        say("Availability", plain(state));
    }
    if let Some(copies) = state["replicas"].as_u64() {
        say("Copies", copies.to_string());
    }
    let repair = state["repair_worker"]["status"].as_str();
    let needed = (availability == Some("repair_needed")).then_some("needed");
    if let Some(repair) = repair.or(needed) {
        say("Repair", plain(repair));
    }
    let people = record["share_grants"].as_array().map_or(0, Vec::len);
    if people > 0 {
        say("Shared with", format!("{people}"));
    }
    if let Some(link) = object(row)["link"].as_str() {
        say("Link", link.to_string());
    }
    for (label, at) in [
        ("Published on", &record["published_at"]),
        ("Shared on", &record["shared_at"]),
        ("Taken back on", &record["unpublished_at"]),
        ("Checked on", &record["receipt"]["payload"]["checked_at"]),
    ] {
        if at.as_u64().is_some_and(|at| at > 0) {
            lines.push(json!({"label": label, "at": milliseconds(at)}));
        }
    }
    lines
}
