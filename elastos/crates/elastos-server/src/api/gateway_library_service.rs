//! Home's service `library`: the folders and files of the person who opened an
//! app, as `docs/UI_V03.md` lists its operations.
//!
//! Every operation goes through the same route as a request of the Library
//! page, with a launch token for that person. So each check, each limit, the
//! audit and the events stay in their one place. This file gives the fields a
//! screen needs, leaves out places on the disk and tokens, and says a refusal
//! in words for a person.
//!
//! What only the caller of this module can do comes back as a [`Hand`]: a right
//! to one file, or another app that Home opens.

use elastos_compute::providers::screen::words::{
    operations, Kind, Refused, Service, Why, MAX_DEVICE_FILE, MAX_PICTURE, PICTURE_TYPES,
};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};

use super::super::home_door::Over;
use super::*;

#[path = "gateway_library_service/said.rs"]
mod said;

pub(in crate::api) use said::{
    beside, custody_words, has_picture, is_a_sentence, object, status_lines, PICTURE,
};
use said::{can, is_space, links, place, refusal_of, touched, viewers, PUBLISHED_DOCUMENT};

fn refused(why: Why, said: impl Into<String>) -> Refused {
    Refused::new(why, said)
}

/// Home's own question before `delete`, `empty-trash`, `publish`, `unpublish`
/// and `share`.
#[derive(Debug, PartialEq, Eq)]
pub(in crate::api) struct Question {
    pub title: String,
    pub text: String,
    /// The word on the button that says yes.
    pub yes: &'static str,
    pub danger: bool,
    /// The state of Trash that a question about all of it was about.
    pub trash: Option<String>,
}

/// What the caller has to do for the app.
#[derive(Debug, PartialEq, Eq)]
pub(in crate::api) enum Hand {
    /// Give the app a right to this one file.
    File {
        id: String,
        name: String,
        media_type: String,
        size: u64,
        may_change: bool,
    },
    /// Give the app the bytes of this file, to read.
    Whole {
        name: String,
        media_type: String,
        bytes: Bytes,
    },
    /// Open this app with this start value, as a press on the file does.
    Show { target: String, query: Value },
    /// No app plays this film or sound. Home's own player does.
    Play { name: String, media_type: String },
    /// Home's own sheet asks with whom the person shares this one file.
    ShareWith { id: String },
}

#[derive(Debug, PartialEq, Eq)]
pub(in crate::api) enum Answer {
    Done(Value),
    Hand(Hand),
}

const NOT_SIGNED_IN: &str = say!("server.sign_in_to_home_again_then_open_library_again");
const GONE: &str = say!("server.this_item_is_no_longer_there");
const CHANGED: &str = say!("server.this_item_changed_in_the_meantime");
const TRASH_CHANGED: &str = say!("server.something_else_is_in_trash_now");
const PLACE_CHANGED: &str = say!("server.something_else_came_to_the_new_place");
const NAME_TAKEN: &str = say!("server.something_with_this_name_is_there_already");
const NOT_DONE: &str = say!("server.home_could_not_do_this_try_again");
const AWAY: &str = say!("server.your_files_are_not_available_right_now_try");
const LOCKED: &str = say!("server.home_is_locked");
pub(super) const FULL: &str = say!("server.the_disk_of_this_home_is_full_make_room_on_it");
const NOT_HERE: &str = say!("server.this_file_is_not_in_your_home_open_the_link");
const NOT_WITH_HOME: &str = say!("server.home_does_not_have_this_file");
const TOO_LARGE: &str = say!("server.this_is_too_large_for_one_file");
const UNKNOWN_TYPE: &str = "application/octet-stream";
const ONE_FILE: &str = say!("server.only_a_file_can_be_shared_with_one_person");
const NO_APP: &str = say!("server.no_app_in_home_opens_this_kind_of_file");

/// Objects in one part of a list, and in one call with `ids`.
const MOST_LISTED: usize = 500;
const MOST_AT_ONCE: usize = 1_000;
/// One answer of a service has at most 1 MiB. This leaves room for the frame.
const LIST_BYTES: usize = 960 * 1024;
/// The largest answer of a page's request: a file of 100 MiB for `open`.
pub(in crate::api) const MAX_BODY: usize = MAX_GATEWAY_FILE_SIZE + 1024 * 1024;
/// What `pack` makes of the largest folder that Library packs.
const MAX_PACK: usize = MAX_DEVICE_FILE as usize;
const NAMED_IN_A_QUESTION: usize = 5;

fn wanted<T: DeserializeOwned>(params: Value) -> Result<T, Refused> {
    serde_json::from_value(params).map_err(|_| {
        refused(
            Why::Invalid,
            say!("server.the_app_asked_for_something_home_does_not"),
        )
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Nothing {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Listed {
    id: String,
    #[serde(default)]
    from: usize,
    #[serde(default)]
    max: Option<usize>,
}

/// Words to look for in all places, as `gateway_search` takes them. The other
/// fields say how a question while somebody types differs from a later one.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Sought {
    find: String,
    #[serde(default)]
    max: Option<usize>,
    #[serde(default)]
    fresh: bool,
    #[serde(default)]
    wait: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ById {
    id: String,
}

/// Trash as the app saw it. The person says yes to that and to nothing that
/// came later, so without it there is no question and nothing is deleted.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Emptied {
    revision: String,
}

impl Emptied {
    fn of(params: Value) -> Result<String, Refused> {
        let Self { revision } = wanted(params)?;
        match revision.trim().is_empty() {
            true => Err(refused(
                Why::Invalid,
                say!("server.the_app_did_not_say_which_trash_it_saw"),
            )),
            false => Ok(revision),
        }
    }
}

/// `at` and `made` of the answer before. With both, Home waits for news.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Months {
    #[serde(default, rename = "at")]
    _at: Option<u64>,
    #[serde(default, rename = "made")]
    _made: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Photos {
    #[serde(default, rename = "at")]
    _at: Option<u64>,
    #[serde(default, rename = "from")]
    _from: u64,
    #[serde(default, rename = "max")]
    _max: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Turned {
    #[serde(rename = "id")]
    _id: String,
    #[serde(default, rename = "quarters")]
    _quarters: Option<u8>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Opened {
    id: String,
    #[serde(default)]
    may_change: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Shown {
    id: String,
    #[serde(default)]
    with: Option<String>,
    /// The file as the person saw it, before they list it for sale.
    #[serde(default)]
    revision: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Packed {
    ids: Vec<String>,
    #[serde(rename = "as")]
    kind: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Since {
    #[serde(default)]
    since: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Made {
    #[serde(rename = "in")]
    folder: String,
    name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Renamed {
    id: String,
    name: String,
    #[serde(default)]
    revision: Option<String>,
}

/// One object, or many in one call.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Several {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    revision: Option<String>,
    #[serde(default)]
    ids: Vec<String>,
    #[serde(default)]
    revisions: Vec<String>,
    #[serde(default)]
    to: Option<String>,
    #[serde(default)]
    with: Vec<String>,
}

impl Several {
    /// Each address with the revision that the person saw.
    fn each(&self) -> Result<Vec<(String, Option<String>)>, Refused> {
        let wrong = |text: &str| Err(refused(Why::Invalid, text));
        match &self.id {
            Some(id) if self.ids.is_empty() && self.revisions.is_empty() => {
                Ok(vec![(id.clone(), known(&self.revision))])
            }
            Some(_) => wrong(say!("server.the_app_names_one_item_or_several_not_both")),
            None if self.ids.is_empty() => wrong(say!("server.the_app_named_no_item")),
            None if self.ids.len() > MOST_AT_ONCE => {
                wrong(say!("server.at_most_1_000_items_go_at_once"))
            }
            None if !self.revisions.is_empty() && self.revisions.len() != self.ids.len() => {
                wrong(say!("server.the_app_named_another_number_of_revisions"))
            }
            None => {
                let revision = |at: usize| self.revisions.get(at).cloned();
                let ids = self.ids.iter().enumerate();
                Ok(ids
                    .map(|(at, id)| (id.clone(), known(&revision(at))))
                    .collect())
            }
        }
    }
}

fn known(revision: &Option<String>) -> Option<String> {
    revision
        .clone()
        .filter(|revision| !revision.trim().is_empty())
}

fn parent(id: &str) -> &str {
    id.trim_end_matches('/')
        .rsplit_once('/')
        .map_or(id, |(parent, _)| parent)
}

fn last_part(id: &str) -> &str {
    id.trim_end_matches('/').rsplit('/').next().unwrap_or(id)
}

fn child(folder: &str, name: &str) -> Result<String, Refused> {
    let fits = !name.trim().is_empty()
        && name.len() <= 255
        && !matches!(name, "." | "..")
        && !name.contains(['/', '\\'])
        && !name.chars().any(char::is_control);
    match fits {
        true => Ok(format!("{}/{name}", folder.trim_end_matches('/'))),
        false => Err(refused(
            Why::Invalid,
            say!("server.this_name_cannot_be_used"),
        )),
    }
}

/// The person who opened the app, as the handlers of the page know them.
struct Asker<'a> {
    state: &'a GatewayState,
    context: &'a HomeLaunchTokenContext,
    headers: HeaderMap,
    person: String,
    /// The folder whose files an earlier release could publish.
    documents: String,
}

impl<'a> Asker<'a> {
    fn new(state: &'a GatewayState, context: &'a HomeLaunchTokenContext) -> Result<Self, Refused> {
        let app = LIBRARY_CAPSULE_ID;
        let token =
            issue_home_projection_launch_token_with_context(&state.data_dir, app, app, context);
        let token = token
            .ok()
            .and_then(|token| HeaderValue::from_str(&token).ok());
        let token = token.ok_or_else(|| refused(Why::Denied, NOT_SIGNED_IN))?;
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::HOST,
            HeaderValue::from_static("localhost"),
        );
        headers.insert(axum::http::header::ORIGIN, HeaderValue::from_static("null"));
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.insert("x-elastos-home-token", token);
        let root = context.root().localhost_root();
        Ok(Self {
            state,
            context,
            headers,
            person: context.principal_id().to_string(),
            documents: format!("{root}/Documents"),
        })
    }

    fn at(&self) -> (State<GatewayState>, HeaderMap) {
        (State(self.state.clone()), self.headers.clone())
    }

    /// One request of the Library page.
    async fn provider(&self, operation: &str, body: Value) -> Result<Value, Refused> {
        self.of("object", operation, body).await
    }

    async fn of(&self, provider: &str, operation: &str, body: Value) -> Result<Value, Refused> {
        let (state, headers) = self.at();
        let path = Path((provider.to_string(), operation.to_string()));
        let body = Bytes::from(body.to_string());
        data_of(gateway_provider_proxy(state, path, headers, body).await).await
    }

    /// Say on each of these rows whether an earlier release published it from
    /// Documents. Those files lie directly in that folder.
    async fn mark_published(&self, rows: &mut [Value]) -> Result<(), Refused> {
        let may_be = |row: &Value| {
            let id = row["uri"].as_str().unwrap_or_default();
            row["kind"] == "file" && parent(id) == self.documents
        };
        if !rows.iter().any(may_be) {
            return Ok(());
        }
        let found = self.of("documents", "summary", json!({})).await?;
        let documents = found["documents"].as_array();
        let documents = documents.ok_or_else(|| refused(Why::Unavailable, AWAY))?;
        for document in documents {
            let published = document["latest_published_cid"].as_str();
            if published.is_none_or(|cid| cid.trim().is_empty()) {
                continue;
            }
            let row = rows
                .iter_mut()
                .find(|row| may_be(row) && row["uri"] == document["working_copy_uri"]);
            if let Some(row) = row {
                row[PUBLISHED_DOCUMENT] = document["doc_did"].clone();
            }
        }
        Ok(())
    }

    /// The same about one object. When it went wrong because the object is not
    /// there any more, the person hears that and not that something failed.
    async fn about(&self, id: &str, operation: &str, body: Value) -> Result<Value, Refused> {
        let answer = self.provider(operation, body).await;
        if matches!(&answer, Err(refusal) if refusal.said == NOT_DONE)
            && self
                .provider("stat", json!({"uri": id}))
                .await
                .is_err_and(|refusal| refusal.said == NOT_DONE)
        {
            return Err(refused(Why::NotFound, GONE));
        }
        answer
    }

    async fn row(&self, id: &str) -> Result<Value, Refused> {
        Ok(self.about(id, "stat", json!({"uri": id})).await?["object"].take())
    }

    /// The folder that this object is in, and in Trash the one that it was in:
    /// two files can have the same name.
    async fn where_it_is(&self, id: &str, row: &Value) -> String {
        let before = row["metadata"]["trash"]["original_uri"].as_str();
        let folder = parent(before.unwrap_or(id));
        let there = self.row(folder).await.unwrap_or_default();
        // A folder can be gone since then.
        let name = there["name"].as_str().unwrap_or(last_part(folder));
        match before {
            Some(_) => format!(say!("server.it_was_in_folder"), name = name),
            None => format!(say!("server.it_is_in_folder"), name = name),
        }
    }

    /// The document that an earlier release published of this file, when
    /// Library itself does not share it.
    async fn document_of(&self, id: &str) -> Result<Option<String>, Refused> {
        let mut row = self.row(id).await?;
        if row["published"] == true {
            return Ok(None);
        }
        self.mark_published(std::slice::from_mut(&mut row)).await?;
        Ok(row[PUBLISHED_DOCUMENT].as_str().map(str::to_string))
    }

    /// What Home finds in all places, by name and by the words of text files.
    async fn find(
        &self,
        context: &HomeLaunchTokenContext,
        asked: Sought,
    ) -> Result<Value, Refused> {
        let request = json!({
            "text": asked.find, "max": asked.max, "fresh": asked.fresh, "wait": asked.wait,
        });
        let request = wanted(request)?;
        let found = gateway_search::find_objects(self.state, context, &request).await;
        found.map_err(|error| {
            tracing::warn!("Search in files has no answer: {error:#}");
            refused(Why::Unavailable, AWAY)
        })
    }

    async fn list(&self, asked: Listed) -> Result<Value, Refused> {
        let max = asked.max.unwrap_or(MOST_LISTED);
        if max == 0 || max > MOST_LISTED {
            return Err(refused(
                Why::Invalid,
                say!("server.one_part_of_a_list_has_1_to_500_items"),
            ));
        }
        let body = json!({"uri": asked.id, "from": asked.from, "max": max});
        let answer = self.about(&asked.id, "list", body).await?;
        // The provider lists a folder that is not there as an empty one.
        if answer["total"] == 0 && !is_space(&asked.id) {
            self.row(&asked.id).await?;
        }
        let mut rows = match answer.get("objects") {
            Some(Value::Array(rows)) => rows.clone(),
            _ => Vec::new(),
        };
        // A look that failed is not a no: the app hears that nobody knows.
        let unsure = self.mark_published(&mut rows).await.is_err();
        // Long names: fewer than asked for, never an answer that does not fit.
        let mut size = 0;
        let mut objects = Vec::new();
        for row in &rows {
            let object = object(row);
            size += object.to_string().len() + 1;
            if size > LIST_BYTES {
                break;
            }
            objects.push(object);
        }
        let total = answer["total"]
            .as_u64()
            .unwrap_or((asked.from + rows.len()) as u64);
        let mut answer = json!({"id": asked.id, "total": total, "objects": objects});
        if unsure {
            answer["unsure"] = json!(true);
        }
        Ok(answer)
    }

    async fn open(&self, asked: Opened) -> Result<Hand, Refused> {
        if let Some(cid) = asked.id.strip_prefix("elastos://") {
            return self.shared(cid).await;
        }
        let row = self.row(&asked.id).await?;
        let object = object(&row);
        if object["kind"] != "file" || object["blocked"].is_string() {
            return Err(refused(
                Why::Invalid,
                say!("server.only_a_file_that_home_can_read_is_opened"),
            ));
        }
        // To read, the app gets the file as it is now. Its right to Library
        // covers that, and nothing of it is left when the app has read it.
        if !asked.may_change {
            let answer = self.download(std::slice::from_ref(&asked.id), None).await;
            return Ok(Hand::Whole {
                name: text(&object, "name"),
                media_type: text(&object, "media_type"),
                bytes: bytes_of(answer, MAX_BODY).await?,
            });
        }
        Ok(Hand::File {
            name: text(&object, "name"),
            media_type: text(&object, "media_type"),
            size: object["size"].as_u64().unwrap_or_default(),
            // A Space takes a file back only through its own way.
            may_change: !is_space(&asked.id),
            id: asked.id,
        })
    }

    /// A file that somebody shared, which Home has already. It is in no folder.
    async fn shared(&self, cid: &str) -> Result<Hand, Refused> {
        let (state, headers) = self.at();
        let path = Path(cid.to_string());
        let answer = gateway_site::serve_ipfs_cid_root(state, headers, path).await;
        if !answer.status().is_success() {
            return Err(refused(Why::NotFound, NOT_HERE));
        }
        let media_type = header_of(&answer, CONTENT_TYPE)
            .and_then(|kind| kind.split(';').next())
            .unwrap_or(UNKNOWN_TYPE)
            .to_string();
        Ok(Hand::Whole {
            name: cid.to_string(),
            media_type,
            bytes: bytes_of(answer, MAX_BODY).await?,
        })
    }

    /// What a press on the file does in Home: the app that opens it, protected
    /// content in the viewer of its kind, and films and sounds in Home itself.
    /// Creator gets a file that can be protected, to list it for sale.
    async fn show(&self, asked: Shown) -> Result<Hand, Refused> {
        let row = self.row(&asked.id).await?;
        if known(&asked.revision).is_some_and(|seen| row["revision"] != seen.as_str()) {
            return Err(refused(Why::Conflict, CHANGED));
        }
        let object = object(&row);
        if object["kind"] == "folder" {
            let query = json!({"uri": asked.id});
            return Ok(Hand::Show {
                target: LIBRARY_CAPSULE_ID.into(),
                query,
            });
        }
        if object["blocked"].is_string() || object["kind"] == "link" {
            return Err(refused(
                Why::Invalid,
                say!("server.home_cannot_open_this_item"),
            ));
        }
        if asked.with.as_deref() == Some(CREATOR_CAPSULE_ID) && can(&row).contains(&"protect") {
            return Ok(Hand::Show {
                target: CREATOR_CAPSULE_ID.into(),
                // The page's own Library names it the same way. Creator lists this very file.
                query: json!({
                    "library_uri": asked.id, "library_name": object["name"], "library_revision": object["revision"],
                }),
            });
        }
        let protected = &row["metadata"]["protected_content"];
        if protected["schema"] == "elastos.library.protected-content-identity/v1"
            && asked.with.is_none()
        {
            let mint = protected["mint_id"].as_str().unwrap_or_default().trim();
            if mint.len() != 64
                || !mint
                    .bytes()
                    .all(|ch| matches!(ch, b'0'..=b'9' | b'a'..=b'f'))
            {
                return Err(refused(
                    Why::Invalid,
                    say!("server.protected_content_is_unavailable"),
                ));
            }
            let asset = protected["asset_mime"]
                .as_str()
                .filter(|kind| !kind.trim().is_empty());
            let kind = asset.unwrap_or(row["mime"].as_str().unwrap_or_default());
            let plays = kind.starts_with("video/") || kind.starts_with("audio/");
            let target = if plays {
                "elacity-player"
            } else {
                "elacity-reader"
            };
            return Ok(Hand::Show {
                target: target.into(),
                query: json!({"mint_id": mint}),
            });
        }
        let mut viewers = viewers(&row).filter_map(|viewer| viewer["id"].as_str());
        let viewer = match &asked.with {
            Some(with) => viewers.find(|viewer| viewer == with),
            None => viewers.next(),
        };
        if let Some(target) = viewer {
            let mut query = json!({
                "objectUri": asked.id, "uri": asked.id, "name": object["name"], "mime": object["media_type"],
            });
            if let Some(content) = row["content_cid"].as_str() {
                query["contentCid"] = json!(content);
            }
            let support = &row["metadata"]["archive_support"];
            if target == "archive-manager" && support.is_object() {
                query["archiveSupport"] = json!(support.to_string());
            }
            return Ok(Hand::Show {
                target: target.into(),
                query,
            });
        }
        match plays(&object) && asked.with.is_none() {
            true => Ok(Hand::Play {
                name: text(&object, "name"),
                media_type: text(&object, "media_type"),
            }),
            false => Err(refused(Why::NotFound, NO_APP)),
        }
    }

    /// The bytes of one file, or of several objects as one packed file.
    async fn download(&self, ids: &[String], pack: Option<&str>) -> Response {
        let query = {
            let mut query = form_urlencoded::Serializer::new(String::new());
            query.extend_pairs(ids.iter().map(|id| ("uri", id)));
            query.extend_pairs(pack.map(|kind| ("archive", kind)));
            query.finish()
        };
        let (state, headers) = self.at();
        gateway_library_download(state, headers, RawQuery(Some(query))).await
    }

    /// Several objects, or a folder, as one file that is not kept in Library.
    async fn pack(&self, asked: Packed) -> Result<Hand, Refused> {
        if asked.ids.is_empty() || asked.ids.len() > MOST_AT_ONCE {
            return Err(refused(
                Why::Invalid,
                say!("server.one_file_is_packed_from_1_to_1_000_items"),
            ));
        }
        if !matches!(asked.kind.as_str(), "zip" | "tar.gz") {
            return Err(refused(
                Why::Invalid,
                say!("server.home_packs_as_zip_or_as_tar_gz"),
            ));
        }
        let answer = self.download(&asked.ids, Some(&asked.kind)).await;
        let media_type = header_of(&answer, CONTENT_TYPE).unwrap_or(UNKNOWN_TYPE);
        let media_type = media_type.to_string();
        let name = header_of(&answer, axum::http::header::CONTENT_DISPOSITION).and_then(|said| {
            // Home appends the full name, with every separator and '+' escaped.
            if let Some((_, encoded)) = said.rsplit_once("\"; filename*=UTF-8''") {
                let (name, _) = form_urlencoded::parse(encoded.as_bytes()).next()?;
                return Some(name.into_owned());
            }
            let (_, name) = said.split_once("filename=\"")?;
            name.split_once('"').map(|(name, _)| name.to_string())
        });
        Ok(Hand::Whole {
            name: name.unwrap_or_else(|| format!("Library.{}", asked.kind)),
            media_type,
            bytes: bytes_of(answer, MAX_PACK).await?,
        })
    }

    /// Everything that happened after the event `since`.
    async fn changes(&self, asked: Since) -> Result<Value, Refused> {
        let answer = self.provider("events", json!({"limit": 256})).await?;
        let events = answer["events"].as_array().map_or(&[][..], Vec::as_slice);
        let last = events
            .last()
            .map_or(json!(""), |event| event["event_id"].clone());
        let after = events
            .iter()
            .position(|event| event["event_id"] == asked.since);
        let changed = match after {
            Some(at) => json!(touched(&events[at + 1..])),
            None if asked.since == last => json!([]),
            // Longer ago than Home keeps, or the first question.
            None => json!(true),
        };
        Ok(json!({"at": last, "changed": changed}))
    }

    /// A folder of this name that is there already is the one the app gets.
    async fn make(&self, asked: Made, folder: bool) -> Result<Value, Refused> {
        let id = child(&asked.folder, &asked.name)?;
        if let Ok(there) = self.provider("stat", json!({"uri": id})).await {
            let there = object(&there["object"]);
            return match folder && there["kind"] == "folder" {
                true => Ok(json!({ "object": there })),
                false => Err(refused(Why::Conflict, NAME_TAKEN)),
            };
        }
        let made = match folder {
            true => {
                let body = json!({"parent_uri": asked.folder, "name": asked.name});
                self.about(&asked.folder, "mkdir", body).await?
            }
            false => {
                let body =
                    json!({"uri": id, "mime": "text/plain", "create_only": true, "data": ""});
                self.about(&asked.folder, "write", body).await?
            }
        };
        Ok(json!({"object": object(&made["object"])}))
    }

    async fn rename(&self, asked: Renamed) -> Result<Value, Refused> {
        child(parent(&asked.id), &asked.name)?;
        let body =
            json!({"uri": asked.id, "name": asked.name, "if_revision": known(&asked.revision)});
        let answer = self.about(&asked.id, "rename", body).await?;
        Ok(json!({"object": object(&answer["object"]), "links_left": links(&answer)}))
    }

    async fn compress(&self, asked: Several) -> Result<Value, Refused> {
        let each = asked.each()?;
        let body = match &each[..] {
            [(id, revision)] => json!({"uri": id, "if_revision": revision}),
            _ => json!({"uris": each.iter().map(|(id, _)| id).collect::<Vec<_>>()}),
        };
        let answer = self.about(&each[0].0, "compress_archive", body).await?;
        Ok(json!({"object": object(&answer["object"])}))
    }

    /// One operation with one object, or with each of several. What went wrong
    /// with one does not keep Home from the others, and is told beside them.
    /// Once nobody waits any more, Home does not begin with the next one.
    async fn each(
        &self,
        operation: &str,
        asked: Several,
        over: Over<'_>,
    ) -> Result<Value, Refused> {
        let each = asked.each()?;
        if let ("move" | "copy", None) = (operation, &asked.to) {
            return Err(refused(
                Why::Invalid,
                say!("server.the_app_named_no_folder_to_put_this_into"),
            ));
        }
        if let (None, [(id, revision)]) = (asked.ids.first(), &each[..]) {
            return self.one(operation, &asked, id, revision).await;
        }
        let (mut objects, mut wrong, mut left, mut notes) = (Vec::new(), Vec::new(), 0, Vec::new());
        let mut also = json!({});
        for (id, revision) in each.iter().take_while(|_| !over()) {
            match self.one(operation, &asked, id, revision).await {
                Ok(mut done) => {
                    left += done["links_left"].as_u64().unwrap_or_default();
                    if let Some(note) = done["note"]
                        .as_str()
                        .filter(|note| !notes.contains(&note.to_string()))
                    {
                        notes.push(note.to_string());
                    }
                    if let Some(places) = done["also"].as_object_mut() {
                        for (id, places) in std::mem::take(places) {
                            also[id] = places;
                        }
                    }
                    if done["object"].is_object() {
                        objects.push(done["object"].take());
                    }
                }
                // Nothing goes for the others either.
                Err(refusal)
                    if matches!(refusal.why, Why::Denied | Why::Unavailable)
                        && objects.is_empty()
                        && wrong.is_empty() =>
                {
                    return Err(refusal)
                }
                Err(refusal) => {
                    wrong.push(json!({"id": id, "why": refusal.said, "kind": refusal.why}))
                }
            }
        }
        let mut answer = json!({"objects": objects, "refused": wrong, "links_left": left});
        if !notes.is_empty() {
            answer["note"] = json!(notes.join(" "));
        }
        if also.as_object().is_some_and(|also| !also.is_empty()) {
            answer["also"] = also;
        }
        Ok(answer)
    }

    async fn one(
        &self,
        operation: &str,
        asked: &Several,
        id: &str,
        revision: &Option<String>,
    ) -> Result<Value, Refused> {
        if operation == "unpublish" {
            if let Some(document) = self.document_of(id).await? {
                let body = json!({"doc_did": document});
                self.of("documents", "unpublish", body).await?;
                return Ok(json!({"object": object(&self.row(id).await?)}));
            }
        }
        let mut body = json!({"uri": id, "if_revision": revision});
        let name = match operation {
            "move" | "copy" => {
                body["target_parent_uri"] = json!(asked.to);
                operation
            }
            "restore" => {
                if let Some(to) = &asked.to {
                    let was = self.row(id).await?;
                    let name = was["metadata"]["trash"]["original_name"]
                        .as_str()
                        .unwrap_or(last_part(id));
                    body["target_uri"] = json!(child(to, name)?);
                }
                operation
            }
            "delete" => "delete_permanently",
            "extract" => "extract_archive",
            "repair" => {
                body = json!({"uri": id, "only_shared": true});
                operation
            }
            "share" => return self.share(id, revision, &asked.with).await,
            _ => operation,
        };
        let answer = match self.about(id, name, body).await {
            // The item is as it was chosen: it was its new place that changed.
            Err(refusal)
                if refusal.said == CHANGED
                    && matches!(operation, "move" | "copy")
                    && revision.is_some()
                    && self
                        .row(id)
                        .await
                        .is_ok_and(|row| row["revision"].as_str() == revision.as_deref()) =>
            {
                return Err(refused(Why::Conflict, PLACE_CHANGED))
            }
            answer => answer?,
        };
        let mut done = beside(&answer);
        // Repair and the end of sharing answer with the record, not with the file.
        let object = match operation {
            "delete" => Value::Null,
            "repair" | "unpublish" | "publish" => object(&self.row(id).await?),
            _ => object(&answer["object"]),
        };
        if object.is_object() {
            done["object"] = object;
        }
        Ok(done)
    }

    /// Lets each of these contacts open one file, as Home's own sheet does, and
    /// nobody else. Home has asked the person, with these names.
    async fn share(
        &self,
        id: &str,
        revision: &Option<String>,
        with: &[String],
    ) -> Result<Value, Refused> {
        use super::gateway_share_person::{send, ShareWithPerson};
        if with.is_empty() {
            return Err(refused(
                Why::Invalid,
                say!("server.the_app_named_nobody_to_share_this_with"),
            ));
        }
        for person in with {
            let one = ShareWithPerson {
                request_id: hex::encode(rand::random::<[u8; 16]>()),
                uri: id.to_string(),
                revision: revision.clone(),
                person: person.clone(),
                note: String::new(),
            };
            let sent = send(self.state, self.context, one).await;
            sent.map_err(|why| {
                let kind = match why.code.as_str() {
                    "stale_revision" => Why::Conflict,
                    "not_found" | "not_a_contact" => Why::NotFound,
                    "unavailable" => Why::Unavailable,
                    _ => Why::Denied,
                };
                refused(kind, why.said)
            })?;
        }
        Ok(json!({"links_left": 0, "object": object(&self.row(id).await?)}))
    }

    /// How protected content is kept, in lines for a person. A line with `at`
    /// is a point in time, which Home writes out.
    async fn status(&self, asked: ById) -> Result<Value, Refused> {
        let answer = self
            .about(&asked.id, "status", json!({"uri": asked.id}))
            .await?;
        let mut lines = status_lines(&answer);
        if let Some(line) = self.custody(&asked.id, &answer).await {
            lines.insert(0, json!({"label": "Custody", "value": line}));
        }
        if answer["object"]["shared"] == true {
            // Whoever gets nothing here still reads the rest.
            let asked = json!({"uri": asked.id, "recipient": self.person});
            let access = self.provider("shared_access", asked).await;
            let value =
                match access.map(|mut access| access["access"]["decision"]["allowed"].take()) {
                    Ok(Value::Bool(false)) => "No",
                    Ok(_) => "Yes",
                    Err(_) => "Home could not check it",
                };
            lines.push(json!({"label": say!("server.you_can_open_it"), "value": value}));
        }
        Ok(json!({ "lines": lines }))
    }

    /// Whether the Homes that keep its keys have all of their parts. Without
    /// their answer the record of the sale still says what was known then.
    async fn custody(&self, id: &str, status: &Value) -> Option<String> {
        let security = &status["published"]["content_security"];
        let identity = &status["object"]["metadata"]["protected_content"];
        let mint = match security["custody_redundancy"].is_object() {
            true => security["mint_id"].as_str(),
            false if identity["acquisition"] == "minted" => identity["mint_id"].as_str(),
            false => None,
        }?;
        let asked = json!({"uri": id, "custody_mint_id": mint});
        let now = self.provider("publish_progress", asked).await;
        let now = now.map(|mut now| now["custody_redundancy"].take());
        match now {
            Ok(now) if now.is_object() => custody_words(&now),
            _ => custody_words(&{
                let mut known = security["custody_redundancy"].clone();
                known["catch_up"] = json!("unknown");
                known
            }),
        }
    }
}

/// The file that a handler of the page answered, or its reason in words.
async fn bytes_of(answer: Response, most: usize) -> Result<Bytes, Refused> {
    if !answer.status().is_success() {
        let why = data_of(answer).await.err();
        return Err(why.unwrap_or_else(|| refused(Why::Invalid, NOT_DONE)));
    }
    let bytes = axum::body::to_bytes(answer.into_body(), most).await;
    bytes.map_err(|_| refused(Why::Invalid, TOO_LARGE))
}

fn header_of(answer: &Response, name: axum::http::HeaderName) -> Option<&str> {
    let value = answer.headers().get(name)?;
    value.to_str().ok()
}

fn text(object: &Value, key: &str) -> String {
    object[key].as_str().unwrap_or_default().to_string()
}

/// What a handler of the page answered: its data, or its reason in words.
async fn data_of(answer: Response) -> Result<Value, Refused> {
    let status = answer.status();
    let bytes = axum::body::to_bytes(answer.into_body(), MAX_BODY)
        .await
        .unwrap_or_default();
    match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            return Err(refused(Why::Denied, NOT_SIGNED_IN))
        }
        StatusCode::SERVICE_UNAVAILABLE => return Err(refused(Why::Unavailable, AWAY)),
        _ => {}
    }
    // A handler that refuses before it asks the provider answers with a text.
    let mut body = serde_json::from_slice::<Value>(&bytes).unwrap_or_else(
        |_| json!({"status": "error", "message": String::from_utf8_lossy(&bytes).trim()}),
    );
    if body["status"] == "error" || !status.is_success() {
        let error = if body["error"].is_object() {
            &body["error"]
        } else {
            &body
        };
        return Err(refusal_of(error));
    }
    Ok(match body.get_mut("data") {
        Some(data) => data.take(),
        None => body,
    })
}

/// The photos of the person by time, from the one place that knows them.
async fn photos_of(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    operation: &str,
    params: &Value,
) -> Result<Value, Refused> {
    let answer = super::gateway_photos::answer(state, context, operation, params).await;
    answer.map_err(of_photos)
}

pub(super) fn of_photos(refusal: super::gateway_photos::Refusal) -> Refused {
    let why = match refusal.kind {
        "denied" => Why::Denied,
        "not-found" => Why::NotFound,
        "conflict" => Why::Conflict,
        "invalid" => Why::Invalid,
        _ => Why::Unavailable,
    };
    refused(why, refusal.text)
}

fn unknown() -> Refused {
    refused(Why::NotFound, "Home has no such operation")
}

/// Do one operation for the person of `context`. The caller has checked the
/// right, and has the person's yes to [`question`] where Home asks. `over`
/// says that nobody waits for it any more.
pub(in crate::api) async fn answer(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    operation: &str,
    params: Value,
    over: Over<'_>,
) -> Result<Answer, Refused> {
    let asker = Asker::new(state, context)?;
    let done = match operation {
        "places" => {
            let Nothing {} = wanted(params)?;
            let answer = asker.provider("roots", json!({})).await?;
            let roots = answer["roots"].as_array().into_iter().flatten();
            json!({"places": roots.filter_map(place).collect::<Vec<_>>()})
        }
        "list" if params["find"].is_string() => asker.find(context, wanted(params)?).await?,
        "list" => asker.list(wanted(params)?).await?,
        "look" => {
            let ById { id } = wanted(params)?;
            let mut row = asker.row(&id).await?;
            let unsure = asker.mark_published(std::slice::from_mut(&mut row)).await;
            let mut answer = json!({"object": object(&row)});
            if unsure.is_err() {
                answer["unsure"] = json!(true);
            }
            answer
        }
        "open" => return asker.open(wanted(params)?).await.map(Answer::Hand),
        "show" => return asker.show(wanted(params)?).await.map(Answer::Hand),
        "pack" => return asker.pack(wanted(params)?).await.map(Answer::Hand),
        "status" => asker.status(wanted(params)?).await?,
        "changes" => asker.changes(wanted(params)?).await?,
        "photo-months" => {
            let Months { .. } = wanted(params.clone())?;
            photos_of(state, context, operation, &params).await?
        }
        "photos" => {
            let Photos { .. } = wanted(params.clone())?;
            photos_of(state, context, operation, &params).await?
        }
        "turn-photo" => {
            let Turned { .. } = wanted(params.clone())?;
            photos_of(state, context, operation, &params).await?
        }
        "share-with" => {
            let ById { id } = wanted(params)?;
            let found = object(&asker.row(&id).await?);
            if found["kind"] != "file" || found["blocked"].is_string() {
                return Err(refused(Why::Invalid, ONE_FILE));
            }
            return Ok(Answer::Hand(Hand::ShareWith { id }));
        }
        "make-folder" => asker.make(wanted(params)?, true).await?,
        "make-file" => asker.make(wanted(params)?, false).await?,
        "rename" => asker.rename(wanted(params)?).await?,
        "compress" => asker.compress(wanted(params)?).await?,
        "empty-trash" => {
            let seen = Emptied::of(params)?;
            let body = json!({"if_revision": seen});
            let emptied = asker.provider("empty_trash", body).await;
            let answer = emptied.map_err(|refusal| match refusal.why {
                Why::Conflict => refused(Why::Conflict, TRASH_CHANGED),
                _ => refusal,
            })?;
            let mut done = json!({"count": answer["deleted_count"].as_u64().unwrap_or_default()});
            // The names of folders that Home left, as `trash_question` said.
            if let Some(stays) = answer["kept"].as_array().filter(|it| !it.is_empty()) {
                done["stays"] = json!(stays);
            }
            done
        }
        "move" | "copy" | "extract" | "trash" | "restore" | "repair" | "delete" | "publish"
        | "unpublish" | "share" => asker.each(operation, wanted(params)?, over).await?,
        // The process that runs the app has the file and keeps it itself.
        "keep" => return Err(refused(Why::Denied, NOT_WITH_HOME)),
        _ => return Err(unknown()),
    };
    Ok(Answer::Done(done))
}

/// The question about everything in Trash. A folder that Home did not finish
/// moving stays there, and the person hears that before and after.
pub(in crate::api) fn trash_question(there: &Value) -> Result<Question, Refused> {
    let items = there["total"].as_u64();
    let items = items.ok_or_else(|| refused(Why::Unavailable, AWAY))?;
    let rows = there["objects"].as_array().into_iter().flatten();
    let (stay, go): (Vec<_>, Vec<_>) = rows.partition(|row| row["metadata"]["part"] == true);
    let stays = match stay.len() {
        0 => "",
        1 => say!("server.a_folder_stays_because_home_could_not_tell"),
        _ => say!("server.some_folders_stay_because_home_could_not_tell"),
    };
    let items = items.saturating_sub(stay.len() as u64);
    let names = go.iter().filter_map(|it| it["name"].as_str());
    let names: Vec<_> = names.take(NAMED_IN_A_QUESTION).collect();
    let more = items.saturating_sub(names.len() as u64);
    let named = match more {
        0 => names.join(", "),
        more => format!("{} and {more} more", names.join(", ")),
    };
    let all = match items {
        0 if !stays.is_empty() => return Err(refused(Why::Invalid, stays)),
        0 => return Err(refused(Why::Invalid, say!("server.trash_is_empty"))),
        1 if stays.is_empty() => "The item".to_string(),
        1 => "The other item".to_string(),
        items if stays.is_empty() => format!("All {items} items"),
        items => format!("The {items} other items"),
    };
    let text = format!(
        "{named}. {} {stays}",
        format_args!(
            say!("server.all_in_trash_will_be_deleted_for_good_this"),
            all = all
        )
    );
    Ok(Question {
        title: say!("server.empty_trash").into(),
        text: text.trim_end().into(),
        yes: "Empty Trash",
        danger: true,
        trash: None,
    })
}

/// What Home asks the person before `delete`, `empty-trash`, `publish`,
/// `unpublish` and `share`. It is asked once, for all that the call names.
/// `people` are the names of the contacts it is shared with, as Home knows
/// them.
pub(in crate::api) async fn question(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    operation: &str,
    params: Value,
    people: &[String],
) -> Result<Question, Refused> {
    let asks = |(name, kind): &(&str, Kind)| *name == operation && *kind == Kind::HomeAsks;
    if !operations(Service::Library).iter().any(asks) {
        return Err(unknown());
    }
    let asker = Asker::new(state, context)?;
    if operation == "empty-trash" {
        let seen = Emptied::of(params)?;
        let root = context.root().localhost_root();
        let trash = format!("{root}/.Trash");
        // The state comes before the list. What arrives between the two is not
        // of the state that the person says yes to, and stays.
        if asker.row(&trash).await?["revision"].as_str() != Some(seen.as_str()) {
            return Err(refused(Why::Conflict, TRASH_CHANGED));
        }
        let body = json!({"uri": trash, "from": 0, "max": MOST_LISTED});
        let question = trash_question(&asker.provider("list", body).await?)?;
        return Ok(Question {
            trash: Some(seen),
            ..question
        });
    }
    let asked: Several = wanted(params)?;
    let each = asked.each()?;
    // The names as they are in Home now, and never as an app says them.
    let mut names = Vec::new();
    let mut place = String::new();
    let mut documents = operation == "unpublish";
    let mut unfinished = false;
    for (id, _) in each.iter().take(NAMED_IN_A_QUESTION) {
        let row = asker.row(id).await?;
        documents = documents && asker.document_of(id).await?.is_some();
        unfinished |= row["metadata"]["part"] == true;
        if each.len() == 1 {
            place = asker.where_it_is(id, &row).await;
        }
        names.push(row["name"].as_str().unwrap_or(last_part(id)).to_string());
    }
    let one = each.len() == 1;
    let what = match one {
        true => format!("“{}”", names[0]),
        false => format!("{} items", each.len()),
    };
    let (it, them) = if one { ("It", "it") } else { ("They", "them") };
    let (title, text, yes, danger) = match operation {
        "delete" => (
            format!(say!("server.delete_what_for_good"), what = what),
            match unfinished {
                true => format!(
                    "{} {}",
                    format_args!(say!("server.it_cannot_be_restored"), it = it),
                    say!("server.home_could_not_tell_whether_a_folder_here_is")
                ),
                false => format!(say!("server.it_cannot_be_restored"), it = it),
            },
            "Delete",
            true,
        ),
        "publish" => (
            format!(say!("server.share_what_with_your_contacts"), what = what),
            format!(
                say!("server.your_contacts_can_get_them_while_your_home_is"),
                them = them
            ),
            "Share",
            false,
        ),
        "unpublish" if documents => (
            format!(say!("server.unpublish_what"), what = what),
            say!("server.copies_that_others_downloaded_stay_with_them").into(),
            "Unpublish",
            false,
        ),
        "unpublish" => (
            format!(say!("server.stop_sharing_what"), what = what),
            say!("server.copies_that_others_downloaded_stay_with_them").into(),
            "Stop sharing",
            false,
        ),
        "share" if people.is_empty() => {
            return Err(refused(
                Why::Invalid,
                say!("server.the_app_named_nobody_to_share_this_with"),
            ))
        }
        "share" => {
            let they = if people.len() == 1 {
                "This contact"
            } else {
                "These contacts"
            };
            (
                format!(say!("server.share_what"), what = what),
                format!(
                    say!("server.with_people_they_can_get_them_while_your_home"),
                    people = people.join(", "),
                    they = they,
                    them = them
                ),
                "Share",
                false,
            )
        }
        _ => return Err(unknown()),
    };
    let text = match (one, each.len() - names.len()) {
        (true, _) => format!("{text} {place}"),
        (false, 0) => format!("{}. {text}", names.join(", ")),
        (false, more) => format!("{} and {more} more. {text}", names.join(", ")),
    };
    Ok(Question {
        title,
        text,
        yes,
        danger,
        trash: None,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Film {
    uri: String,
}

/// A film or a sound for the player of Home's own page. The page shows Home's
/// own authority and names a file of the person who is signed in. It gets that
/// kind of file here and no other, since a page or a program plays nothing.
pub(super) async fn home_film(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let context =
        gateway_home_token::require_home_page_or_cli_launch_context(&state.data_dir, &headers);
    let context = match context {
        Ok(context) => context,
        Err(error) => return (StatusCode::FORBIDDEN, error.to_string()).into_response(),
    };
    #[cfg(unix)]
    if crate::home_key_custody::apps_locked(&state.data_dir) {
        let locked = json!({"code": "home_locked", "error": LOCKED});
        return (StatusCode::LOCKED, Json(locked)).into_response();
    }
    let Ok(Film { uri }) = serde_json::from_slice(&body) else {
        return (StatusCode::BAD_REQUEST, "a film is named by its uri").into_response();
    };
    let asker = match Asker::new(&state, &context) {
        Ok(asker) => asker,
        Err(refusal) => return (StatusCode::FORBIDDEN, refusal.said).into_response(),
    };
    let found = match asker.row(&uri).await {
        Ok(row) => object(&row),
        Err(refusal) => return (StatusCode::NOT_FOUND, refusal.said).into_response(),
    };
    if found["kind"] != "file" || found["blocked"].is_string() || !plays(&found) {
        return (StatusCode::UNSUPPORTED_MEDIA_TYPE, NO_APP).into_response();
    }
    asker.download(&[uri], None).await
}

fn plays(object: &Value) -> bool {
    let kind = object["media_type"].as_str().unwrap_or_default();
    kind.starts_with("video/") || kind.starts_with("audio/")
}

#[test]
fn method_examples_library() {
    use crate::api::method_examples::check;
    check("library/sealed", "objects.browse", |v| {
        if v["find"].is_string() {
            wanted::<Sought>(v).is_ok()
        } else {
            wanted::<Listed>(v).is_ok()
        }
    });
    check("library/sealed", "object.open", |v| {
        wanted::<Shown>(v).is_ok()
    });
}
