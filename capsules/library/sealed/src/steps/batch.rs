//! One deed with one or many objects, and what became of it, in words.

use super::*;

impl App {
    pub(super) async fn batch_step(
        &mut self,
        home: &impl Home,
        window: u32,
        batch: &mut Batch,
        ended: Option<Ending>,
        stop: bool,
        since: Since,
    ) -> Result<Went, Refused> {
        if let Some(task) = batch.task {
            let Some(ended) = ended else {
                // The person wants it to stop. What happened by then has happened.
                let _ = home.cancel_task(task).await;
                return Ok(Went::For(task));
            };
            batch.task = None;
            match ended {
                Ending::Done(_) => {
                    let answer = result(home, task).await.unwrap_or(Value::Null);
                    // A completed group can still contain individual failures.
                    if batch.asked > 1
                        && batch.deed != Deed::Compress
                        && !answer["refused"].is_array()
                    {
                        batch.tally.uncounted = true;
                        self.batch_done(window, batch, since);
                        return Ok(Went::Done);
                    }
                    count_in(batch, &answer);
                }
                Ending::Cancelled => {
                    (batch.tally.stopped, batch.tally.uncounted) = (true, true);
                }
                Ending::Failed(refused) => self.batch_refused(batch, refused)?,
            }
            return Ok(Went::On);
        }
        let all = batch.items.len().max(1);
        batch.tally.stopped |= stop && batch.at < all;
        if batch.at >= all || batch.tally.stopped || batch.tally.said_no {
            self.batch_done(window, batch, since);
            return Ok(Went::Done);
        }
        let left = &batch.items[batch.at.min(batch.items.len())..];
        batch.asked = match batch.deed {
            // They become one file, so they are one question.
            Deed::Compress => left.len(),
            _ if batch.deed.together() && !self.lacks.contains("ids") => {
                left.len().min(Batch::MOST)
            }
            _ => 1,
        };
        if batch.deed == Deed::EmptyTrash && batch.seen.is_none() {
            return self.look_at_trash(home, window, batch).await;
        }
        let mut params = params_of(&batch.deed, &left[..batch.asked.min(left.len())]);
        if let Some(seen) = &batch.seen {
            params = json!({"revision": seen});
        }
        match start(home, batch.deed.operation(), params).await {
            Ok(task) => {
                batch.task = Some(task);
                Ok(Went::For(task))
            }
            Err(refused) => {
                self.batch_refused(batch, refused)?;
                Ok(Went::On)
            }
        }
    }

    /// What is in Trash now. The person's yes goes for that and for nothing
    /// that comes later.
    pub(super) async fn look_at_trash(
        &mut self,
        home: &impl Home,
        window: u32,
        batch: &mut Batch,
    ) -> Result<Went, Refused> {
        let mut places = self.places.iter();
        let trash = places.find(|place| place.kind == PlaceKind::Trash);
        let trash = trash.ok_or_else(|| Refused::not_found("Home shows no Trash."))?;
        let answer = ask(home, "look", json!({"id": trash.id})).await?;
        let seen = answer
            .get("object")
            .and_then(|trash| text(trash, "revision"));
        let unknown = || Refused::invalid("Home could not say what is in Trash. Try again.");
        batch.seen = Some(seen.ok_or_else(unknown)?.to_string());
        if batch.met > 0 {
            self.say(window, "Trash changed meanwhile, so Home asks once more.");
        }
        Ok(Went::On)
    }

    /// Home did not do it. Nothing of what it was asked for has changed.
    pub(super) fn batch_refused(
        &mut self,
        batch: &mut Batch,
        refused: Refused,
    ) -> Result<(), Refused> {
        if refused.why == Why::Unavailable {
            return Err(refused);
        }
        if batch.deed == Deed::EmptyTrash && refused.why == Why::Conflict && batch.met < 20 {
            (batch.seen, batch.met) = (None, batch.met + 1);
            // Behind the next question the person sees what is there now.
            self.after_change(true);
            return Ok(());
        }
        let many = batch.asked > 1 && batch.deed != Deed::Compress;
        if many && matches!(refused.why, Why::Invalid) {
            // This Home takes them one by one.
            self.lacks.insert("ids");
            return Ok(());
        }
        if person_said_no(&refused) {
            batch.tally.said_no = true;
            return Ok(());
        }
        let why = match unknown_operation(&refused) {
            true => {
                self.lacks.insert(batch.deed.operation());
                "This Home cannot do that yet.".to_string()
            }
            false => reason(&refused),
        };
        let one = batch.items.get(batch.at).filter(|_| batch.asked == 1);
        let who = one.map_or(String::new(), |item| item.name.clone());
        let why = match one.cloned() {
            Some(item) => batch.not_done(&item, refused.why, why),
            None => why,
        };
        batch.tally.refused.push((who, why));
        batch.at += batch.asked;
        Ok(())
    }

    pub(super) fn batch_done(&mut self, number: u32, batch: &mut Batch, since: Since) {
        let (said, good) = self.told(batch);
        let places = match &batch.deed {
            Deed::Trash | Deed::Restore | Deed::Delete | Deed::EmptyTrash => true,
            Deed::Move(to) | Deed::Copy(to) => {
                self.is_public(to) || batch.items.iter().any(|item| self.is_public(&item.id))
            }
            _ => false,
        };
        if let Some(clip) = batch.clip {
            self.pasted(clip, &batch.tally.gone);
        }
        // A look that fails after this does not bring back what is over.
        if matches!(batch.deed, Deed::Unpublish { .. }) {
            let windows = self.windows.values_mut();
            windows.for_each(|window| window.unpublished(&batch.tally.gone));
        }
        if let Some(window) = self.windows.get_mut(&number) {
            if let [(_, now)] = &batch.tally.now[..] {
                if names::parent(now) == window.here {
                    window.show_later(Some(now.clone()), since);
                }
            }
            match good {
                true => window.say(said),
                false => window.complain(said),
            }
            if batch.tally.refused.len() > NAMED {
                window.did_not_go = batch.tally.refused.clone();
            }
        }
        if batch.tally.done > 0
            || batch.tally.uncounted
            || batch.tally.stopped
            || !batch.tally.refused.is_empty()
        {
            self.after_change(places);
        }
    }

    pub(super) fn is_public(&self, id: &str) -> bool {
        let public = self
            .places
            .iter()
            .find(|place| place.kind == PlaceKind::Public);
        public.is_some_and(|place| within(id, &place.id))
    }

    /// What became of it, in words, and whether all of it went well.
    pub(super) fn told(&self, batch: &Batch) -> (String, bool) {
        let Batch {
            deed, items, tally, ..
        } = batch;
        if tally.said_no && tally.done == 0 {
            return (format!("Nothing was {}.", deed.done()), true);
        }
        if let (Deed::EmptyTrash, [(_, why)]) = (deed, &tally.refused[..]) {
            if why == TRASH_IS_EMPTY {
                return (why.clone(), true);
            }
        }
        let all = items.len();
        let first = items
            .first()
            .map(|item| quoted(&item.name))
            .unwrap_or_default();
        let what = if all == 1 {
            first.clone()
        } else {
            count(tally.done, "item")
        };
        let new = tally
            .now
            .first()
            .map(|(_, now)| quoted(names::last_part(now)));
        let mut said = match deed {
            _ if tally.done == 0 => String::new(),
            Deed::Move(to) => format!("Moved {what} to {}.", self.place_name(to)),
            Deed::Copy(to) => format!("Copied {what} to {}.", self.place_name(to)),
            Deed::Trash => format!("Moved {what} to Trash."),
            Deed::Restore => format!(
                "Restored {what}{}{}.",
                match new.filter(|name| all == 1 && *name != first) {
                    Some(name) => format!(" as {name}"),
                    None => String::new(),
                },
                self.restored_to(tally.now.iter(), all)
            ),
            Deed::Delete => format!("Deleted {what}."),
            Deed::EmptyTrash if tally.done > 1 => {
                format!("Emptied Trash ({}).", count(tally.done, "item"))
            }
            Deed::EmptyTrash => "Emptied Trash.".into(),
            Deed::Publish => format!("Shared {what} with your contacts."),
            Deed::Unpublish { documents: true } => format!("Unpublished {what}."),
            Deed::Unpublish { .. } => format!("Stopped sharing {what}."),
            Deed::Repair => format!("{what} is shared again."),
            Deed::Compress => format!(
                "Compressed {what} into {}.",
                new.unwrap_or_else(|| "a ZIP".into())
            ),
            Deed::Extract => match new {
                Some(new) => format!("Extracted {what} into {new}."),
                None => format!("Extracted {what}."),
            },
        };
        if *deed == Deed::Restore && all > 1 {
            said += &renamed(&tally.now);
        }
        match deed {
            Deed::Copy(_) if tally.links == 1 => said += " 1 link was not copied.",
            Deed::Copy(_) if tally.links > 1 => {
                said += &format!(" {} links were not copied.", tally.links)
            }
            _ => said += &links_stayed(tally.links),
        }
        for (name, places) in &tally.also {
            said += &self.look_there_too(name, places);
        }
        match &tally.stays[..] {
            [] => {}
            [one] => {
                said += &format!(
                    " {} stays, because Home could not tell whether this folder is whole. Restore it.",
                    quoted(one)
                )
            }
            many => {
                said += &format!(
                    " {} folders stay, because Home could not tell whether they are whole. Restore them.",
                    many.len()
                )
            }
        }
        let mut notes = tally.notes.clone();
        notes.dedup();
        for note in notes {
            said += &format!(" {note}");
        }
        if matches!(deed, Deed::Unpublish { .. }) && tally.done > 0 {
            // Who got it alone has it still.
            let mut people: Vec<_> = items.iter().flat_map(|item| &item.people).collect();
            people.sort();
            people.dedup();
            let people: Vec<_> = people.into_iter().map(|name| names::shown(name)).collect();
            if !people.is_empty() {
                said += &format!(" Still shared with {}.", cut(&people.join(", "), 300));
            }
            said += " Copies that others downloaded stay with them.";
        }
        if tally.said_no {
            said += &format!(" The others were not {}.", deed.done());
        }
        if tally.uncounted && !tally.stopped {
            let check = match deed {
                Deed::Move(_) | Deed::Copy(_) => "Check both folders before you try again.",
                _ => "Check the items before you try again.",
            };
            said += &format!(
                " Home could not confirm which items were {}. {check}",
                deed.done()
            );
        } else if tally.uncounted {
            let who = match (deed, all) {
                (Deed::EmptyTrash, _) => "Trash",
                (_, 1) => &first,
                (Deed::Compress, _) => "They",
                _ if tally.done > 0 => "Some of the others",
                _ => "Some of them",
            };
            said += &format!(" Stopped. {who} may already be {}.", deed.done());
        } else if tally.stopped {
            said += &format!(" Stopped. {} of {all} were {}.", tally.done, deed.done());
        }
        if !tally.refused.is_empty() {
            let named = tally.refused.iter().take(NAMED).map(|(name, why)| {
                match name.is_empty() || all == 1 {
                    true => why.clone(),
                    false => format!("{}: {why}", quoted(name)),
                }
            });
            let named = named.collect::<Vec<_>>().join(" ");
            let more = tally.refused.len().saturating_sub(NAMED);
            let which = match all {
                0 => "Trash could".to_string(),
                1 => format!("{first} could"),
                _ if tally.uncounted || tally.stopped || tally.said_no => {
                    format!("{} of {all} items could", tally.refused.len())
                }
                _ => format!("{} of {all} items could", all - tally.done.min(all)),
            };
            said += &format!(" {which} not be {}. {named}", deed.done());
            if more > 0 {
                said += &format!(" And {more} more.");
            }
        }
        said += &batch.told_not_included();
        said += &match batch.left {
            0 => String::new(),
            1 => " 1 item cannot go here and can be pasted elsewhere.".into(),
            left => format!(" {left} items cannot go here and can be pasted elsewhere."),
        };
        let good = !tally.uncounted && tally.refused.is_empty();
        (said.trim().to_string(), good)
    }

    /// An earlier try was stopped. Library does not know what is missing, so it
    /// claims nothing and says where to look.
    pub(super) fn look_there_too(&self, name: &str, places: &[String]) -> String {
        let places: Vec<_> = places.iter().map(|id| self.place_name(id)).collect();
        format!(
            " An earlier try with {} was stopped. If something is missing, look in {} too.",
            quoted(name),
            places.join(" and ")
        )
    }

    /// An item whose old folder Home does not know goes somewhere else, and the
    /// person hears where.
    pub(super) fn restored_to<'a>(
        &self,
        now: impl Iterator<Item = &'a (Item, String)>,
        all: usize,
    ) -> String {
        let elsewhere: Vec<&str> = now
            .filter(|(item, now)| item.was_in.as_deref() != Some(names::parent(now)))
            .map(|(_, now)| names::parent(now))
            .collect();
        match &elsewhere[..] {
            [] => String::new(),
            [to] if all == 1 => format!(" to {}", self.place_name(to)),
            [to, others @ ..] if others.iter().all(|other| other == to) => {
                format!(", {} of them to {}", elsewhere.len(), self.place_name(to))
            }
            _ => format!(", {} of them to another folder", elsewhere.len()),
        }
    }
}

/// The items that came back under another name, and that name.
fn renamed(now: &[(Item, String)]) -> String {
    let renamed: Vec<_> = now
        .iter()
        .map(|(item, now)| (quoted(&item.name), quoted(names::last_part(now))))
        .filter(|(was, is)| was != is)
        .map(|(was, is)| format!("{was} is now {is}."))
        .collect();
    let mut said: String = renamed
        .iter()
        .take(NAMED)
        .map(|one| format!(" {one}"))
        .collect();
    match renamed.len().saturating_sub(NAMED) {
        0 => {}
        1 => said += " 1 more has a new name.",
        more => said += &format!(" {more} more have a new name."),
    }
    said
}

pub(super) fn links(answer: &Value) -> u64 {
    number(
        answer,
        &["links_left", "links_left_out", "links_left_behind"],
    )
}

pub(super) fn links_stayed(links: u64) -> String {
    match links {
        0 => String::new(),
        1 => " 1 link stayed in the old folder.".into(),
        many => format!(" {many} links stayed in the old folder."),
    }
}

pub(super) fn params_of(deed: &Deed, items: &[Item]) -> Value {
    let mut params = match (deed, items) {
        (Deed::EmptyTrash, _) => return json!({}),
        (Deed::Compress, _) => {
            json!({"ids": items.iter().map(|item| &item.id).collect::<Vec<_>>()})
        }
        (_, [one]) if one.revision.is_empty() => json!({"id": one.id}),
        (_, [one]) => json!({"id": one.id, "revision": one.revision}),
        _ => json!({
            "ids": items.iter().map(|item| &item.id).collect::<Vec<_>>(),
            "revisions": items.iter().map(|item| &item.revision).collect::<Vec<_>>(),
        }),
    };
    if let Deed::Move(to) | Deed::Copy(to) = deed {
        params["to"] = json!(to);
    }
    params
}

/// What Home says it did with the objects it was asked for.
pub(super) fn count_in(batch: &mut Batch, answer: &Value) {
    let end = (batch.at + batch.asked).min(batch.items.len());
    let asked = batch.items[batch.at.min(end)..end].to_vec();
    let list = |key: &str| {
        answer
            .get(key)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    let refused = list("refused");
    for one in &refused {
        let id = text(one, "id").unwrap_or_default();
        let name = asked
            .iter()
            .find(|item| item.id == id)
            .map(|item| item.name.clone())
            .unwrap_or_default();
        let why = Refused::new(Why::Internal, text(one, "why").unwrap_or_default());
        let mut why = reason(&why);
        let changed = text(one, "kind") == Some("conflict");
        if let Some(item) = asked.iter().find(|item| changed && item.id == id) {
            why = batch.not_done(item, Why::Conflict, why);
        }
        batch.tally.refused.push((name, why));
    }
    let went = |item: &&Item| !refused.iter().any(|one| text(one, "id") == Some(&item.id));
    let mut objects: Vec<Object> = list("objects").iter().filter_map(Object::read).collect();
    objects.extend(answer.get("object").and_then(Object::read));
    let done: Vec<&Item> = asked.iter().filter(went).collect();
    let moved: Vec<String> = done.iter().map(|item| item.id.clone()).collect();
    batch.tally.done += match batch.deed {
        Deed::EmptyTrash => {
            let stays = list("stays");
            let stays = stays.iter().filter_map(Value::as_str);
            batch.tally.stays = stays.map(str::to_string).collect();
            let least = u64::from(batch.tally.stays.is_empty());
            number(answer, &["count", "deleted_count"]).max(least) as usize
        }
        _ => done.len(),
    };
    if batch.deed == Deed::Repair
        && objects
            .first()
            .is_some_and(|object| object.sharing == Sharing::Broken)
    {
        batch.tally.done -= 1;
        let name = asked
            .first()
            .map(|item| item.name.clone())
            .unwrap_or_default();
        batch.tally.refused.push((name, "Try again later.".into()));
    }
    match batch.deed {
        Deed::Compress => {
            let first = done.first().map(|item| (*item).clone());
            batch
                .tally
                .now
                .extend(first.zip(objects.first().map(|object| object.id.to_string())));
        }
        _ if objects.len() == done.len() => {
            let now = done
                .into_iter()
                .cloned()
                .zip(objects.iter().map(|object| object.id.to_string()));
            batch.tally.now.extend(now);
        }
        _ => {}
    }
    if matches!(batch.deed, Deed::Move(_) | Deed::Unpublish { .. }) {
        batch.tally.gone.extend(moved);
    }
    for (id, places) in answer
        .get("also")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        let places = places.as_array().into_iter().flatten();
        let places = places.filter_map(Value::as_str).map(str::to_string);
        let name = names::last_part(id).to_string();
        batch.tally.also.push((name, places.collect()));
    }
    batch.tally.links += links(answer);
    let note = text(answer, "note").or_else(|| text(answer.get("availability")?, "note"));
    batch.tally.notes.extend(note.map(|note| cut(note, 300)));
    batch.at += batch.asked;
}
