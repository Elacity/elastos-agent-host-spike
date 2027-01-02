//! What follows when a person does something with one object or the chosen ones,
//! and when they move, copy or bring in something.

use super::*;
use crate::find::Taken;

impl App {
    /// Do what this item of the menu says, with those objects it goes for.
    pub fn act(&mut self, number: u32, item: &str, objects: Vec<Object>, press: Option<u64>) {
        let Some(first) = objects.first().cloned() else {
            return;
        };
        // Search told only a little of what it found somewhere else.
        // A folder opens by its address alone.
        let goes_in = item == "i-open" && first.is_folder();
        if objects.iter().any(|object| object.is_hint()) && !goes_in {
            let hints = objects.iter().filter(|object| object.is_hint());
            let hints = hints.map(|object| object.id.to_string()).collect();
            let then = Taken {
                item: item.into(),
                objects,
                press,
            };
            self.work(number, Work::Whole(Whole::of(hints, Some(then))));
            return;
        }
        let alone = objects.len() == 1;
        let may = |what: Can| -> Vec<Item> {
            objects
                .iter()
                .filter(|object| object.may(what))
                .map(Object::item)
                .collect()
        };
        let deed = |app: &mut Self, what: Can, deed: Deed| match may(what) {
            items if items.is_empty() => {
                let who = if alone {
                    quoted(&first.name)
                } else {
                    "These items".into()
                };
                app.complain(number, format!("{who} cannot be {}.", deed.done()));
            }
            items => app.batch(number, deed, items),
        };
        match item {
            "i-trash" => deed(self, Can::TRASH, Deed::Trash),
            "i-restore" => deed(self, Can::RESTORE, Deed::Restore),
            "i-delete" => deed(self, Can::DELETE, Deed::Delete),
            "i-share" => {
                let shares = objects.iter().filter(|object| object.shares());
                let items: Vec<_> = shares.map(Object::item).collect();
                if items.is_empty() {
                    let why = "Select files to share. Folders cannot be shared.";
                    return self.complain(number, why);
                }
                if !self.may_change() {
                    return self.complain(number, ONLY_LOOKS);
                }
                let others = objects.iter().filter(|object| !object.shares());
                let others = others.map(|object| {
                    let why = match object.sharing {
                        _ if object.is_folder() => "a folder",
                        Sharing::Shared | Sharing::Broken => "already shared",
                        _ => "cannot be shared",
                    };
                    format!("{} ({why})", quoted(&object.name))
                });
                let batch = Batch {
                    not_included: others.collect(),
                    ..Batch::of(Deed::Publish, items)
                };
                self.hush(number);
                // While Home asks about the others, the person reads what stays out.
                let left_out = batch.told_not_included();
                if !left_out.is_empty() {
                    self.say(number, left_out.trim());
                }
                self.work(number, Work::Batch(batch));
            }
            "i-unshare" => {
                let gives_back = objects.iter().filter(|object| object.may(Can::UNPUBLISH));
                let documents = only_documents(gives_back);
                deed(self, Can::UNPUBLISH, Deed::Unpublish { documents })
            }
            "i-repair" => deed(self, Can::REPAIR, Deed::Repair),
            "i-compress" => deed(self, Can::COMPRESS, Deed::Compress),
            "i-extract" if alone => deed(self, Can::EXTRACT, Deed::Extract),
            "i-cut" | "i-copy" => {
                let moves = item == "i-cut";
                let items = may(if moves { Can::MOVE } else { Can::COPY });
                let done = if moves { "Cut" } else { "Copied" };
                self.say(
                    number,
                    format!(
                        "{done} {}. Paste where you want it.",
                        count(items.len(), "item")
                    ),
                );
                self.next_clip += 1;
                self.clip = (!items.is_empty()).then_some(Clip {
                    number: self.next_clip,
                    moves,
                    items,
                    busy: false,
                });
            }
            "i-download" if alone && first.kind == Kind::File => {
                if !first.may(Can::DOWNLOAD) {
                    return self.complain(
                        number,
                        format!("{} cannot be downloaded.", quoted(&first.name)),
                    );
                }
                let save = Save::of(Source::Library(first.item()), None, press);
                self.work(number, Work::Save(save));
            }
            "i-zip" | "i-tar" | "i-download" => {
                let items = may(Can::DOWNLOAD);
                let whole = items.len() == objects.len();
                let beside = items.first().is_some_and(|first| {
                    items
                        .iter()
                        .all(|item| names::parent(&item.id) == names::parent(&first.id))
                });
                if !whole || !beside || items.iter().any(|item| in_spaces(&item.id)) {
                    return self.complain(number, "This cannot be downloaded as one file.");
                }
                self.work(
                    number,
                    Work::Pack(Pack {
                        items,
                        zip: item != "i-tar",
                        press,
                        task: None,
                        beside: false,
                    }),
                );
            }
            _ if !alone => {}
            // One menu goes for every row, so the link is that of the row.
            "i-link" => match first.more().link.clone() {
                Some(link) => {
                    self.work(number, Work::CopyLink { press, link });
                }
                None => {
                    let who = quoted(&first.name);
                    self.complain(number, format!("{who} is not shared, so it has no link."));
                }
            },
            "i-open" => self.open(number, first),
            "i-window" if !first.is_folder() => {
                self.say(number, "Only a folder opens in a window of its own.")
            }
            "i-window" => {
                self.work(number, Work::OpenWindow(Box::new(Window::at(&first.id))));
            }
            "i-paste" if !first.is_folder() => self.say(number, "Paste goes into a folder."),
            "i-paste" => self.paste(number, &first.id),
            "i-rename" if !first.may(Can::RENAME) => self.complain(
                number,
                format!("{} cannot be renamed.", quoted(&first.name)),
            ),
            "i-rename" => self.name(number, Naming::Rename(first.item())),
            "i-one" if first.kind != Kind::File => {
                self.say(number, "Only a file can be shared with one person.")
            }
            "i-one" => {
                let params = json!({"id": first.id});
                self.ask(number, "share-with", params, Then::Opened(None));
            }
            "i-properties" => self.properties(number, &first.id),
            "i-status" => {
                let then = Then::Status(first.name.to_string());
                self.ask(number, "status", json!({"id": first.id}), then);
            }
            "i-protect" => {
                if let Some(window) = self.windows.get_mut(&number) {
                    window.ask(Dialog::Protect(Box::new(first)));
                }
            }
            // The app for archives knows more of them. Without it, Properties
            // say what goes.
            "i-archive" => {
                let params = json!({"id": first.id});
                self.ask(number, "show", params, Then::Archive(first.id.into()));
            }
            _ => {
                let viewer = item
                    .strip_prefix("w-")
                    .and_then(|at| at.parse::<usize>().ok());
                if let Some(viewer) = viewer.and_then(|at| first.more().viewers.get(at)) {
                    let params = json!({"id": first.id, "with": viewer.id});
                    self.ask(number, "show", params, Then::Opened(Some(Box::new(first))));
                }
            }
        }
    }

    pub fn ask(&mut self, number: u32, operation: &'static str, params: Value, then: Then) -> u32 {
        self.work(
            number,
            Work::Ask(Ask {
                operation,
                params,
                then,
            }),
        )
    }

    pub(super) fn batch(&mut self, number: u32, deed: Deed, items: Vec<Item>) {
        if !self.may_change() {
            return self.complain(number, ONLY_LOOKS);
        }
        self.hush(number);
        self.work(number, Work::Batch(Batch::of(deed, items)));
    }

    pub(super) fn open(&mut self, number: u32, object: Object) {
        if object.kind == Kind::Link {
            return self.say(number, NO_LINKS);
        }
        if object.blocked() {
            self.complain(
                number,
                "This item cannot be opened. It is not protected for this account.",
            );
            return self.properties(number, &object.id);
        }
        if object.is_folder() {
            return self.go(number, &object.id, Way::New);
        }
        if self.windows.get(&number).is_some_and(Window::photos) && object.more().picture.is_some()
        {
            return self.show_photo(number, object);
        }
        let has_app = !object.more().viewers.is_empty()
            || object.sharing == Sharing::Protected
            || names::is_archive(&object.name)
            || names::is_paid(&object.name)
            || object.look() == Look::Plays;
        match has_app {
            true => {
                let params = json!({"id": object.id});
                self.ask(number, "show", params, Then::Opened(Some(Box::new(object))));
            }
            false => self.show_here(number, object),
        }
    }

    pub(super) fn show_photo(&mut self, number: u32, photo: Object) {
        if let Some(window) = self.windows.get_mut(&number) {
            window.hush();
            window.put_front(photo_dialog(photo));
        }
    }

    /// Show a file in Library itself, or offer it for the person's device.
    pub fn show_here(&mut self, number: u32, object: Object) {
        // Not every Home draws an iPhone's own photos. Nobody has asked yet, or
        // Home has learned it since.
        let asks = object.look() == Look::None && is_heic(&object) && drawn_by_home(&object);
        let lacks = |operation| self.lacks.contains(operation);
        if asks && !self.draws_heic && !lacks("photos") && !lacks("photo-months") {
            let then = Then::Draws(Box::new(object));
            self.ask(number, "photo-months", json!({}), then);
            return;
        }
        self.show_or_offer(number, object);
    }

    pub fn show_or_offer(&mut self, number: u32, object: Object) {
        let (fits, why) = match object.look() {
            Look::Text => (object.size <= Preview::MOST, TOO_LARGE),
            // Home draws a smaller one of a photo that no page could hold.
            Look::Picture if object.size > MAX_FILE_PICTURE as u64 && drawn_by_home(&object) => {
                return self.show_photo(number, object);
            }
            Look::Picture => (object.size <= MAX_FILE_PICTURE as u64, TOO_LARGE),
            Look::None if self.draws_heic && is_heic(&object) && drawn_by_home(&object) => {
                return self.show_photo(number, object);
            }
            Look::Plays | Look::None => (false, NO_APP),
        };
        if fits {
            let preview = Preview {
                object,
                file: None,
                bytes: Vec::new(),
            };
            self.work(number, Work::Preview(preview));
        } else if object.may(Can::DOWNLOAD) {
            if let Some(window) = self.windows.get_mut(&number) {
                window.put_front(Dialog::Download { object, why });
            }
        } else {
            self.say(number, "No app in Home opens this item.");
            self.properties(number, &object.id);
        }
    }

    pub(super) fn properties(&mut self, number: u32, id: &str) {
        self.ask(number, "look", json!({"id": id}), Then::Properties);
    }

    pub fn do_after(&mut self, number: u32) {
        let Some(window) = self.windows.get_mut(&number) else {
            return;
        };
        let Some((after, since)) = window.after.take() else {
            return;
        };
        match after {
            After::Properties(id) => {
                window.show(&id, since);
                self.properties(number, &id);
            }
            After::EmptyTrash => self.batch(number, Deed::EmptyTrash, Vec::new()),
            After::Show(id) => {
                if window.show(&id, since) {
                    return;
                }
                let (Some(object), Some(said)) = (window.folder.known_as(&id), &mut window.said)
                else {
                    return;
                };
                let words = window.view.search.trim();
                let found = window.found.words == words;
                if !words.is_empty() && window.folder.search_hides(&id, words, found) {
                    said.text.push_str(" Clear the search to see it.");
                }
                if !window.view.hidden && object.name.starts_with('.') {
                    said.text.push_str(" Choose More, then Show hidden.");
                }
            }
            After::Open(id) => {
                window.show(&id, since);
                let object = window.folder.all().iter().find(|object| *object.id == *id);
                match object.cloned() {
                    Some(object) => self.open(number, object),
                    None => window.complain("This item is no longer there."),
                }
            }
            After::Download(id) => {
                window.show(&id, since);
                let object = window.folder.all().iter().find(|object| *object.id == *id);
                // A browser saves a file only after a press, so one is asked for.
                match object.filter(|object| object.may(Can::DOWNLOAD)).cloned() {
                    Some(object) => self.act(number, "i-download", vec![object], None),
                    None => window.complain("This item cannot be downloaded."),
                }
            }
        }
    }

    pub(super) fn paste(&mut self, number: u32, to: &str) {
        if !self.can_paste(to) {
            return self.complain(number, "Nothing can be pasted here.");
        }
        let Some(clip) = &self.clip else {
            return;
        };
        let (from, items, moves) = (clip.number, clip.items.clone(), clip.moves);
        self.put(number, to, items, moves, Some(from));
    }

    /// A paste has ended. These leave the clipboard, and what is left of a cut
    /// can be pasted again.
    pub fn pasted(&mut self, number: u32, gone: &[String]) {
        let Some(clip) = self.clip.as_mut().filter(|clip| clip.number == number) else {
            return;
        };
        clip.busy = false;
        clip.items.retain(|item| !gone.contains(&item.id));
        if clip.items.is_empty() {
            self.clip = None;
        }
    }

    /// Move or copy into a folder. What is there already stays as it is.
    pub(super) fn put(
        &mut self,
        number: u32,
        to: &str,
        items: Vec<Item>,
        moves: bool,
        clip: Option<u32>,
    ) {
        if is_photos(to) {
            let why = "Photos shows the photos of all your folders. Put them into Pictures.";
            return self.say(number, why);
        }
        if in_spaces(to) || in_trash(to) || is_trash(to) {
            return self.complain(number, "Items cannot be put here.");
        }
        if items.iter().any(|item| in_trash(&item.id)) {
            return self.complain(number, "Restore this first. Then you can move it.");
        }
        if !self.may_change() {
            return self.complain(number, ONLY_LOOKS);
        }
        let many = items.len();
        let items = items.into_iter().filter(|item| can_go(item, to, moves));
        let items: Vec<_> = items.collect();
        if items.is_empty() {
            let one = if many == 1 { "It is" } else { "They are" };
            return self.say(number, format!("{one} there already."));
        }
        let deed = if moves {
            Deed::Move(to.into())
        } else {
            Deed::Copy(to.into())
        };
        self.hush(number);
        let left = clip.map_or(0, |_| many - items.len());
        if let Some(from) = self.clip.as_mut().filter(|from| Some(from.number) == clip) {
            from.busy = moves;
        }
        let batch = Batch {
            clip,
            left,
            ..Batch::of(deed, items)
        };
        self.work(number, Work::Batch(batch));
    }

    pub(super) fn dropped(&mut self, number: u32, id: &str, row: Option<&str>, dropped: Dropped) {
        let Some(window) = self.windows.get(&number) else {
            return;
        };
        let folder = |object: &Object| object.is_folder() && !object.blocked();
        let target = match (id, row) {
            ("places", Some(row)) => self.place_named(row).map(|place| place.id.clone()),
            ("files", Some(row)) => {
                let object = row_named(row).and_then(|row| window.folder.object(row));
                object
                    .filter(|object| folder(object))
                    .map(|object| object.id.to_string())
            }
            _ => None,
        };
        // Beside the places nobody has named a folder, and the open one can be another
        // by the time a file is here. The places themselves are only put in order.
        let order = matches!(&dropped, Dropped::Rows(from, _) if from == "places");
        if id == "places" && target.is_none() && !order {
            let where_to =
                "Nothing was added. Drop it on one of the places, or on the open folder.";
            return self.say(number, where_to);
        }
        match dropped {
            Dropped::Files(files) => self.upload(number, target, files, None),
            Dropped::Rows(from, rows) if from == "places" => {
                if let (Some(place), "places", Some(onto)) = (rows.first(), id, row) {
                    self.move_place(number, &place.clone(), onto);
                }
            }
            Dropped::Rows(_, rows) => {
                let Some(to) = target else { return };
                let rows: BTreeSet<u64> = rows.iter().filter_map(|row| row_named(row)).collect();
                let objects: Vec<Object> = window.folder.objects(&rows).cloned().collect();
                if is_trash(&to) {
                    return self.act(number, "i-trash", objects, None);
                }
                let items: Vec<_> = objects
                    .iter()
                    .filter(|object| object.may(Can::MOVE))
                    .map(Object::item)
                    .collect();
                match items.is_empty() && !objects.iter().any(|object| in_trash(&object.id)) {
                    true => self.complain(number, "This cannot be moved."),
                    false if items.is_empty() => {
                        self.complain(number, "Restore this first. Then you can move it.")
                    }
                    false => self.put(number, &to, items, true, None),
                }
            }
        }
    }

    /// The person puts the places in an order of their own.
    pub(super) fn move_place(&mut self, number: u32, place: &str, onto: &str) {
        let at = |row: &str| {
            self.places
                .iter()
                .position(|place| row_key(fingerprint(&place.id)) == row)
        };
        let (Some(from), Some(to)) = (at(place), at(onto)) else {
            return;
        };
        if from == to {
            return;
        }
        let moved = self.places.remove(from);
        self.places.insert(to, moved);
        self.order = self.places.iter().map(|place| place.id.clone()).collect();
        self.places_version += 1;
        self.say(
            number,
            "The places are in the new order until Library closes.",
        );
    }

    /// Bring files in: into `to`, or into the open folder.
    /// `from` is the address of a shared file that Home opens first.
    pub(super) fn upload(
        &mut self,
        number: u32,
        to: Option<String>,
        files: Vec<FileRef>,
        from: Option<String>,
    ) {
        if files.is_empty() {
            return;
        }
        if !self.may_change() {
            return self.complain(number, ONLY_LOOKS);
        }
        let Some(window) = self.windows.get(&number) else {
            return;
        };
        let to = match to {
            Some(to) if is_photos(&to) => match self.pictures() {
                Some(pictures) => pictures,
                None => return self.complain(number, "Files cannot be put here."),
            },
            Some(to) if is_trash(&to) || in_trash(&to) => {
                return self.complain(number, "Files cannot be put into Trash.")
            }
            Some(to) => to,
            None if !self.takes_files(window) => {
                return self.complain(number, "Files cannot be put here.")
            }
            None if window.photos() => self.pictures().unwrap_or_default(),
            None => window.here.clone(),
        };
        self.hush(number);
        let mut upload = Upload::of(to, files);
        if in_spaces(&upload.to) {
            upload.leave_out(MOST_IN_SPACE, "Larger than 8 MB, the limit of a Space.");
        }
        self.work(number, Work::Upload(Upload { from, ..upload }));
    }

    /// Where something is, for a sentence: `Documents / Letters`.
    pub fn place_name(&self, id: &str) -> String {
        match path(&self.places, id) {
            path if path.is_empty() => names::shown(names::last_part(id)),
            path => path,
        }
    }
}

/// An iPhone's own photo. Home can draw it on a Mac.
pub(super) fn is_heic(object: &Object) -> bool {
    let name = object.name.to_lowercase();
    [".heic", ".heif"]
        .iter()
        .any(|ending| name.ends_with(ending))
        || object.media_type.starts_with("image/hei")
}

/// Home makes pictures of the photos in the person's own folders, up to 64 MiB.
pub(super) fn drawn_by_home(object: &Object) -> bool {
    !in_trash(&object.id) && !in_spaces(&object.id) && object.size <= 64 * 1024 * 1024
}

/// A folder does not go into itself, and what is moved is not there already.
pub(super) fn can_go(item: &Item, to: &str, moves: bool) -> bool {
    let there = moves && names::parent(&item.id) == to;
    !there && !within(to, &item.id)
}

/// Give every new file its name. With `replace` it takes the name of the old
/// one, which goes to Trash once the new one is there; otherwise it takes a
/// free name.
pub fn plan(upload: &mut Upload, replace: bool) {
    let mut taken: BTreeSet<String> = upload.taken.keys().cloned().collect();
    // Reserve each old file once. An exact spelling has priority even when
    // another spelling arrived first. Keep its folded name taken throughout.
    let mut replacements = BTreeMap::new();
    if replace {
        for file in &upload.files {
            if let Some(There::Goes(item)) = upload.there(&file.name) {
                let want = names::whole_letters(&file.name);
                if want == names::whole_letters(&item.name) {
                    replacements.insert(&item.id, (want, item));
                } else {
                    replacements.entry(&item.id).or_insert((want, item));
                }
            }
        }
    }
    let mut old: BTreeMap<_, _> = replacements.into_values().collect();
    upload.plan = upload
        .files
        .iter()
        .map(|file| {
            let want = names::whole_letters(&file.name);
            if let Some(item) = old.remove(&want) {
                return (want, Some(item.clone()));
            }
            let name = names::free(&want, |name| taken.contains(name));
            taken.insert(names::same_name(&name));
            (name, None)
        })
        .collect();
    upload.phase = Phase::Keep;
}
