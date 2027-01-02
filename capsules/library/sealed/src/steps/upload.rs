//! Files on their way into a folder. Nothing that is there is written over, and
//! an old file leaves only when the new one is whole beside it.

use super::*;
use crate::object::Kind;

impl App {
    pub(super) async fn upload_step(
        &mut self,
        home: &impl Home,
        (job, since): (u32, Since),
        number: u32,
        upload: &mut Upload,
        ended: Option<Ending>,
        stop: bool,
    ) -> Result<Went, Refused> {
        if upload.files.is_empty() {
            self.upload_done((number, job, since), upload, false);
            return Ok(Went::Done);
        }
        if let Some(task) = upload.task {
            let Some(ended) = ended else {
                let _ = home.cancel_task(task).await;
                return Ok(Went::For(task));
            };
            upload.task = None;
            let there = format!("{}/{}", upload.to, upload.first_name());
            match ended {
                Ending::Done(_) => {
                    let answer = result(home, task).await.unwrap_or(Value::Null);
                    let kept = answer.get("object").and_then(Object::read);
                    is_there(upload, there, kept);
                }
                // Another window can take this name before the stop arrives.
                Ending::Cancelled => match ask(home, "look", json!({"id": there})).await {
                    Ok(answer) => {
                        let found = answer.get("object").and_then(Object::read);
                        if was_kept(home, upload, found.as_ref()).await {
                            is_there(upload, there, found);
                        } else {
                            let why = format!(
                                "Check {} before uploading again.",
                                quoted(names::last_part(&there))
                            );
                            refuse_file(upload, why);
                        }
                    }
                    Err(refused) if refused.why == Why::NotFound => {}
                    Err(_) => {
                        let why = "It may be there already. Look before you upload it again.";
                        refuse_file(upload, why.into());
                    }
                },
                Ending::Failed(refused) => return self.upload_refused(upload, refused),
            }
            return Ok(Went::On);
        }
        match upload.phase {
            _ if stop && upload.no_room.is_some() => {
                not_kept(upload);
                self.upload_done((number, job, since), upload, true);
                Ok(Went::Done)
            }
            // A new file that is there already still gets its place.
            _ if stop && upload.swap == Swap::NotYet && upload.at < upload.files.len() => {
                self.upload_done((number, job, since), upload, true);
                Ok(Went::Done)
            }
            _ if upload.from.is_some() => {
                let answer = ask(home, "open", json!({"id": upload.from})).await?;
                let file = handed(home, &answer).await?.ok_or_else(not_opened)?;
                let name = upload.files.remove(0).name;
                upload.files.push(FileRef { name, ..file });
                upload.from = None;
                upload.brought = true;
                Ok(Went::On)
            }
            // Nothing stands in front any more, and other files came meanwhile.
            Phase::Question => {
                upload.taken.clear();
                upload.phase = Phase::Names(0);
                Ok(Went::On)
            }
            Phase::Names(from) => {
                let open = self.windows.get(&number).filter(|window| {
                    from == 0
                        && window.here == upload.to
                        && window.loading.is_none()
                        && window.trouble.is_none()
                });
                let last = match open.filter(|window| window.more_than_shown.is_none()) {
                    Some(window) => {
                        note_names(upload, window.folder.all());
                        true
                    }
                    None => {
                        let params = json!({"id": upload.to, "from": from, "max": Load::PART / 2});
                        let answer = ask(home, "list", params).await?;
                        let sent = answer
                            .get("objects")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        let mut there: Vec<_> = sent.iter().filter_map(Object::read).collect();
                        if answer.get("unsure").is_some() {
                            there.iter_mut().for_each(|object| object.unsure(None));
                        }
                        note_names(upload, &there);
                        upload.phase = Phase::Names(from + sent.len());
                        sent.is_empty()
                            || from + sent.len() >= self::number(&answer, &["total"]) as usize
                    }
                };
                if !last {
                    return Ok(Went::On);
                }
                let mut meets = Vec::new();
                for file in &upload.files {
                    if upload.there(&file.name).is_some() && !meets.contains(&file.name) {
                        meets.push(file.name.clone());
                    }
                }
                let Some(window) = self.windows.get_mut(&number).filter(|_| !meets.is_empty())
                else {
                    plan(upload, false);
                    return Ok(Went::On);
                };
                let there = |name: &String| upload.there(name);
                let replace = meets
                    .iter()
                    .all(|name| matches!(there(name), Some(There::Goes(_))));
                let any = |what: There| meets.iter().filter_map(there).any(|it| *it == what);
                let why = if any(There::Shared) {
                    "A shared file cannot be replaced: stop sharing it first."
                } else if any(There::Unsure) {
                    "Library could not check whether something here is shared, so nothing is replaced."
                } else {
                    ""
                };
                upload.phase = Phase::Question;
                window.dialog.get_or_insert(Dialog::SameName {
                    job,
                    names: meets,
                    replace,
                    why,
                });
                Ok(Went::Person)
            }
            Phase::Keep if upload.at >= upload.files.len() => {
                self.upload_done((number, job, since), upload, false);
                Ok(Went::Done)
            }
            Phase::Keep if self.lacks.contains("keep") => {
                for (file, (name, _)) in upload.files.iter().zip(&upload.plan).skip(upload.at) {
                    let file = FileRef {
                        name: name.clone(),
                        ..file.clone()
                    };
                    let mut save = Save::of(Source::Given, Some(file), None);
                    save.to_device = false;
                    let id = self.work(number, Work::Save(save));
                    let job = self.jobs.iter_mut().find(|job| job.id == id);
                    job.expect("the new work").waits = Waits::Person;
                }
                self.say(number, "Home asks for the place of each file.");
                Ok(Went::Done)
            }
            Phase::Keep => match upload.swap.clone() {
                Swap::NotYet => {
                    let source = &upload.files[upload.at];
                    let started = match home.name_of(&source.grant) {
                        Ok(file) => {
                            let name = upload.first_name();
                            let params = json!({"in": upload.to, "file": file, "name": name});
                            start(home, "keep", params).await
                        }
                        Err(refused) => Err(refused),
                    };
                    match started {
                        Ok(task) => {
                            upload.task = Some(task);
                            Ok(Went::For(task))
                        }
                        Err(refused) => self.upload_refused(upload, refused),
                    }
                }
                Swap::Beside(new, revision) => {
                    // Making room can take long enough for the new file to move.
                    let current = ask(home, "look", json!({"id": new})).await;
                    let there = match current {
                        Ok(answer) => {
                            let content = text(&answer["object"], "content_id");
                            upload.content = content.map(str::to_string);
                            answer["object"]["revision"] == revision
                        }
                        Err(why) if why.why == Why::NotFound => false,
                        Err(why) => return swap_refused(upload, why),
                    };
                    if !there {
                        refuse_file(upload, "The new file moved or changed. Check the folder before uploading again.".into());
                        return Ok(Went::On);
                    }
                    let old = upload.plan[upload.at].1.clone();
                    let old = old.map(|old| json!({"id": old.id, "revision": old.revision}));
                    match ask(home, "trash", old.unwrap_or_default()).await {
                        Ok(_) => upload.swap = Swap::Alone(new, revision),
                        // It went by itself, or the answer before this one was lost.
                        Err(refused) if refused.why == Why::NotFound => {
                            upload.swap = Swap::Alone(new, revision)
                        }
                        Err(refused) => return swap_refused(upload, refused),
                    }
                    Ok(Went::On)
                }
                Swap::Alone(new, revision) => {
                    let name = upload.plan[upload.at].0.clone();
                    let place = format!("{}/{name}", upload.to);
                    let params = json!({"id": new, "name": name, "revision": revision});
                    let named = ask(home, "rename", params).await;
                    match named {
                        Ok(_) => is_named(upload, place),
                        Err(refused) if refused.why == Why::NotFound => {
                            // The answer before this one was lost, or it is gone.
                            if has_content(home, upload, &place).await {
                                is_named(upload, place);
                            } else {
                                refuse_file(upload, "The old file is in Trash. Check the folder before uploading again.".into());
                            }
                        }
                        Err(refused)
                            if refused.why == Why::Conflict && refused.said.contains("changed") =>
                        {
                            refuse_file(upload, "The new file changed. The old file is in Trash. Check the folder before uploading again.".into());
                        }
                        Err(refused) => return swap_refused(upload, refused),
                    }
                    Ok(Went::On)
                }
            },
        }
    }

    pub(super) fn upload_refused(
        &mut self,
        upload: &mut Upload,
        refused: Refused,
    ) -> Result<Went, Refused> {
        if no_room(&refused) {
            upload.no_room = Some(reason(&refused));
            return Ok(Went::Person);
        }
        if refused.why == Why::Unavailable {
            return Err(refused);
        }
        if unknown_operation(&refused) {
            self.lacks.insert("keep");
            return Ok(Went::On);
        }
        // Somebody took the name a moment ago. Nothing is written over.
        if refused.why == Why::Conflict && upload.met < 5 {
            upload.met += 1;
            let first = upload.first_name();
            upload.note(first.clone(), There::Stays);
            if upload.plan[upload.at].1.is_none() {
                let planned = |other: &str| {
                    let mut planned = upload.plan.iter();
                    planned.any(|(name, _)| names::same_name(name) == other)
                };
                let taken = |name: &str| upload.taken.contains_key(name) || planned(name);
                let free = names::free(&first, taken);
                upload.plan[upload.at].0 = free;
            }
            return Ok(Went::On);
        }
        let why = reason(&refused) + &upload.whereabouts();
        refuse_file(upload, why);
        Ok(Went::On)
    }

    pub(super) fn upload_done(
        &mut self,
        (number, job, since): (u32, u32, Since),
        upload: &mut Upload,
        stopped: bool,
    ) {
        upload.refused.append(&mut upload.left_out.clone());
        let all = upload.files.len() + upload.left_out.len();
        let mut said = match (upload.kept.len(), all) {
            (0, _) => String::new(),
            (1, 1) => format!("Uploaded {}.", quoted(names::last_part(&upload.kept[0]))),
            (kept, _) => format!("Uploaded {}.", count(kept, "file")),
        };
        if stopped {
            said += &format!(" Stopped. {} of {all} are there.", upload.kept.len());
        }
        if !upload.refused.is_empty() {
            let named = upload
                .refused
                .iter()
                .take(NAMED)
                .map(|(name, why)| format!("{}: {why}", quoted(name)));
            let named = named.collect::<Vec<_>>().join(" ");
            said += &format!(
                " {} of {all} could not be uploaded. {named}",
                upload.refused.len()
            );
            if upload.refused.len() > NAMED {
                said += &format!(" And {} more.", upload.refused.len() - NAMED);
            }
        }
        let replaced = upload.plan.iter().any(|(_, old)| old.is_some());
        let public = self.is_public(&upload.to);
        if let Some(window) = self.windows.get_mut(&number) {
            if window.here == upload.to {
                window.show_later(upload.kept.last().cloned(), since);
            }
            match upload.refused.is_empty() {
                true => window.say(said.trim()),
                false => window.complain(said.trim()),
            }
            let left_out = all - upload.kept.len().min(all);
            if left_out > upload.refused.len() || upload.refused.len() > NAMED {
                window.did_not_go = upload.each(true);
            }
            // Who looks at the files sees what became of them.
            if window.dialog == Some(Dialog::Files(job)) {
                window.dialog = Some(Dialog::Lines {
                    title: "Uploaded files".into(),
                    lines: upload.each(true),
                });
            }
        }
        self.after_change(replaced || public);
    }
}

pub(super) fn next_file(upload: &mut Upload, became: String) {
    upload.ended.push(became);
    upload.at += 1;
    upload.content = None;
    upload.swap = Swap::NotYet;
    upload.no_room = None;
    upload.met = 0;
}

/// Whether Home kept this file before the stop. Home takes a file of the
/// person's device out of Library's hands only once it is kept.
async fn was_kept(home: &impl Home, upload: &Upload, found: Option<&Object>) -> bool {
    let source = &upload.files[upload.at];
    let fits = found.is_some_and(|file| file.kind == Kind::File && file.size == source.size);
    if upload.brought || !fits {
        return false;
    }
    let read = home.read_part(&source.grant, 0, 1).await;
    matches!(read, Err(why) if matches!(why.why, Why::Denied | Why::NotFound))
}

/// Whether the file at `id` has the bytes of the new file, as Home names them.
async fn has_content(home: &impl Home, upload: &Upload, id: &str) -> bool {
    let Some(content) = &upload.content else {
        return false;
    };
    let Ok(answer) = ask(home, "look", json!({"id": id})).await else {
        return false;
    };
    let found = answer.get("object").and_then(Object::read);
    found.is_some_and(|file| {
        file.kind == Kind::File && file.more().content_id.as_ref() == Some(content)
    })
}

/// Only the revision saved beside the old file may take its name.
fn is_there(upload: &mut Upload, id: String, kept: Option<Object>) {
    if upload.plan[upload.at].1.is_none() {
        return is_named(upload, kept.map_or(id, |file| file.id.into()));
    }
    match kept
        .filter(|file| *file.id == *id && file.kind == Kind::File && !file.revision.is_empty())
    {
        Some(file) => upload.swap = Swap::Beside(id, file.revision.into()),
        None => {
            let name = quoted(names::last_part(&id));
            refuse_file(
                upload,
                format!("The old file is still there. Check {name} before uploading again."),
            );
        }
    }
}

pub(super) fn is_named(upload: &mut Upload, id: String) {
    upload.kept.push(id);
    next_file(upload, "Uploaded".into());
}

/// This file is not where the person wanted it. The others go on.
pub(super) fn refuse_file(upload: &mut Upload, why: String) {
    let name = upload.plan[upload.at].0.clone();
    upload.refused.push((name, why.clone()));
    next_file(upload, why);
}

/// The person makes no room for this file.
pub fn not_kept(upload: &mut Upload) {
    let why = upload.no_room.take().unwrap_or_default() + &upload.whereabouts();
    refuse_file(upload, why);
}

/// The new file is whole and the old one is not lost, whatever stands in the
/// way here. The person hears where both are.
pub(super) fn swap_refused(upload: &mut Upload, refused: Refused) -> Result<Went, Refused> {
    if no_room(&refused) {
        upload.no_room = Some(reason(&refused));
        return Ok(Went::Person);
    }
    // Home may have done it before the answer got lost, so it is asked again.
    if matches!(refused.why, Why::Unavailable | Why::Timeout) {
        return Err(Refused::new(Why::Unavailable, refused.said));
    }
    let why = match (&upload.swap, refused.why) {
        (Swap::Beside(..), Why::Conflict) => "The old file changed meanwhile.".into(),
        _ => reason(&refused),
    };
    let why = why + &upload.whereabouts();
    refuse_file(upload, why);
    Ok(Went::On)
}

/// The names in the folder that new files go to, and which of them Trash takes.
pub(super) fn note_names(upload: &mut Upload, objects: &[Object]) {
    for object in objects {
        let there = match object.sharing {
            _ if object.is_folder() => There::Stays,
            Sharing::Unknown => There::Unsure,
            Sharing::No if object.may(Can::TRASH) => There::Goes(object.item()),
            Sharing::No => There::Stays,
            _ => There::Shared,
        };
        upload.note(object.name.to_string(), there);
    }
}
