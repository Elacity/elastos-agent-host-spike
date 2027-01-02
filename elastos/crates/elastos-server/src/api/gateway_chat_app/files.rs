//! The files that Chat keeps and sends.

use super::*;

/// Puts a file of a message into the person's Library, in the folder for its
/// kind. The same file twice is one.
pub(super) async fn file_keep(
    state: &GatewayState,
    person: &room::ChatPerson,
    file: &str,
    message: Option<(&str, &str)>,
) -> Value {
    let kept = match message {
        Some((conversation, message)) => {
            let named = friends::Named {
                conversation,
                message,
                file,
            };
            match friends::whole(state, person, &named).await {
                Ok(file) => Some(file),
                Err(refusal) => return refusal,
            }
        }
        None => None,
    };
    let file = file.to_string();
    let who = person.context.principal_id().to_string();
    in_room_or(
        state,
        person,
        kept,
        file,
        move |data_dir, (name, kind, bytes)| {
            let object = crate::library::chat_file_keep(data_dir, &who, &name, &kind, &bytes)?;
            Ok(json!({ "object": object["uri"] }))
        },
    )
    .await
}

/// Does something with a whole file: the one that is here, or this one of the
/// room of this Home.
pub(super) async fn in_room_or(
    state: &GatewayState,
    person: &room::ChatPerson,
    here: Option<(String, String, Vec<u8>)>,
    file: String,
    act: impl FnOnce(&std::path::Path, (String, String, Vec<u8>)) -> anyhow::Result<Value>
        + Send
        + 'static,
) -> Value {
    if let Some(here) = here {
        let data_dir = state.data_dir.clone();
        let acted = tokio::task::spawn_blocking(move || act(&data_dir, here)).await;
        return match acted {
            Ok(Ok(data)) => done(data),
            Ok(Err(error)) => {
                tracing::warn!("a file of a message could not be kept: {error:#}");
                refused("not_kept", NOT_KEPT)
            }
            Err(_) => refused("unavailable", AGAIN),
        };
    }
    in_room(state, person, move |dir, token| {
        let (about, bytes) = crate::room_service::read_attachment(dir, token, &file)?;
        act(dir, (about.file_name, about.mime_type, bytes))
    })
    .await
}

/// A file that Chat put into the person's Library for a post.
#[derive(Clone)]
pub(super) struct Kept {
    pub(super) uri: String,
    pub(super) revision: Option<String>,
}

pub(super) fn kept() -> MutexGuard<'static, Vec<(String, Kept)>> {
    static KEPT: Mutex<Vec<(String, Kept)>> = Mutex::new(Vec::new());
    lock(&KEPT)
}

pub(super) async fn file_look(
    state: &GatewayState,
    person: &room::ChatPerson,
    file: &Chosen,
) -> Value {
    let Chosen::Object(uri) = file else {
        return refused(
            "not_in_library",
            say!("server.this_file_is_not_in_your_library"),
        );
    };
    let (state, person, uri) = (state.clone(), person.clone(), uri.clone());
    let looked = tokio::task::spawn_blocking(move || {
        crate::library::chat_file_look(&state.data_dir, person.context.principal_id(), &uri)
    });
    match looked.await {
        Ok(Ok(Some(object))) => done(json!({
            "name": object["name"], "size": object["size"], "revision": object["revision"],
        })),
        Ok(Ok(None)) => refused(
            "not_in_library",
            say!("server.this_file_is_not_in_your_library"),
        ),
        _ => refused("unavailable", CHOOSE_AGAIN),
    }
}

pub(super) async fn file_post(
    state: &GatewayState,
    person: &room::ChatPerson,
    file: &Chosen,
    revision: Option<String>,
    request: &str,
) -> Value {
    if state.collaboration_chat_product_port.is_none() {
        return refused(
            "refused",
            say!("server.files_can_be_posted_only_in_community"),
        );
    }
    let file = match file {
        Chosen::Object(uri) => Kept {
            uri: uri.clone(),
            revision,
        },
        Chosen::Upload(upload) => match keep_in_library(state, person, upload).await {
            Ok(kept) => kept,
            Err(refusal) => return refusal,
        },
    };
    let folder = file.uri.rsplit_once('/').map(|(folder, _)| folder);
    let folder = folder.map(str::to_string);
    let posted = room::attach_library_for(state, person, &file.uri, file.revision, request).await;
    let posted = Told::of(posted).await;
    let link = posted.body["data"]["publication"]["uri"].clone();
    let posted_it = posted.status.is_success() && posted.body["data"]["posted"] == true;
    if posted_it {
        return done(json!({ "link": link, "folder": folder }));
    }
    let code = posted.body["code"].as_str().unwrap_or_default().to_string();
    let mut refusal = posted.refusal(say!("server.this_file_could_not_be_posted_try_again"));
    // These say what happened to the file, and the app words them.
    if !code.is_empty() {
        refusal["code"] = json!(code);
    }
    refusal["reason"] = posted.body["reason"].clone();
    refusal["data"] =
        json!({ "link": link, "folder": folder, "busy": posted.status.as_u16() == 429 });
    refusal
}

#[cfg(test)]
tokio::task_local! {
    pub(in super::super) static LOCK_AFTER_LIBRARY_SAVE: ();
}

/// A file that came from the device in the person's hand goes into their
/// Library first, so they can stop sharing it there like any other.
pub(super) async fn keep_in_library(
    state: &GatewayState,
    person: &room::ChatPerson,
    upload: &str,
) -> Result<Kept, Value> {
    let name = format!(
        "{}{} {upload}",
        of_home(&state.data_dir),
        person.context.principal_id()
    );
    if let Some((_, there)) = kept().iter().find(|(known, _)| *known == name) {
        return Ok(there.clone());
    }
    let (home, who, wanted) = (state.clone(), person.clone(), upload.to_string());
    let saved = tokio::task::spawn_blocking(move || {
        let token = room::room_token_for(&home, &who)?;
        let file = crate::room_service::take_attachment_upload(&home.data_dir, &token, &wanted)?;
        crate::library::chat_file_keep(
            &home.data_dir,
            who.context.principal_id(),
            &file.name,
            &file.media_type,
            &file.bytes,
        )
    });
    let object = match saved.await {
        Ok(Ok(object)) => object,
        Ok(Err(error)) => {
            tracing::warn!("a file for Community could not be kept: {error:#}");
            return Err(refused(
                "not_kept",
                say!("server.home_could_not_save_this_file_choose_it_again"),
            ));
        }
        Err(_) => return Err(refused("unavailable", CHOOSE_AGAIN)),
    };
    let file = Kept {
        uri: object["uri"].as_str().unwrap_or_default().to_string(),
        revision: object["revision"].as_str().map(str::to_string),
    };
    #[cfg(test)]
    let _ = LOCK_AFTER_LIBRARY_SAVE.try_with(|_| crate::HomeKeyVault::lock(&state.data_dir));
    let mut kept = kept();
    if kept.len() >= MAX_KEPT {
        kept.remove(0);
    }
    kept.push((name, file.clone()));
    drop(kept);
    if was_locked(state) {
        return Err(refused("unavailable", AGAIN));
    }
    Ok(file)
}
