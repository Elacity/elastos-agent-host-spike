//! How Photos keeps its list and its small pictures on disk.

use super::*;

impl Shelf {
    pub(super) fn uri(&self, file: &str) -> String {
        format!("{}/{PLACE}/{file}", self.root)
    }

    pub(super) fn path(&self, file: &str) -> anyhow::Result<(String, PathBuf)> {
        let uri = self.uri(file);
        let path = rooted_localhost_fs_path(&self.data_dir, &uri).context("no path for photos")?;
        Ok((uri, path))
    }

    pub(super) fn read(&self, context: &LibraryContext<'_>, file: &str) -> anyhow::Result<Vec<u8>> {
        let (uri, path) = self.path(file)?;
        context.read(&self.data_dir, &uri, &path)
    }

    pub(super) fn write(
        &self,
        context: &LibraryContext<'_>,
        file: &str,
        bytes: &[u8],
    ) -> anyhow::Result<()> {
        anyhow::ensure!(!self.over.load(Ordering::Acquire), "photos are put away");
        let (uri, path) = self.path(file)?;
        make_parent_folders(&self.data_dir, &path)?;
        context.write(&self.data_dir, &uri, &path, bytes, false)
    }

    pub(super) fn remove(&self, file: &str) -> anyhow::Result<()> {
        let (_, path) = self.path(file)?;
        remove_if_there(&self.data_dir, &path)
    }

    /// The files of small pictures that are there, by number.
    pub(super) fn packs_on_disk(&self) -> Vec<u32> {
        let entries = self
            .path("")
            .and_then(|(_, path)| Ok(held(&self.data_dir, &path)?.entries()?));
        let number = |name: &std::ffi::OsString| name.to_str()?.strip_suffix(".pack")?.parse().ok();
        entries
            .unwrap_or_default()
            .iter()
            .filter_map(|entry| number(&entry.name))
            .collect()
    }

    /// Everything here can be made again, so what cannot be read goes.
    pub(super) fn start_afresh(&self) {
        let (_, path) = match self.path("") {
            Ok(place) => place,
            Err(_) => return,
        };
        if let Err(error) = remove_if_there(&self.data_dir, &path) {
            tracing::warn!(%error, "the small pictures of photos could not be removed");
        }
    }

    pub(super) fn load(&self, context: &LibraryContext<'_>) {
        if !self.keeps.load(Ordering::Acquire) {
            return;
        }
        let there = self
            .path(LIST)
            .and_then(|(_, path)| Ok(held(&self.data_dir, &path)?.kind()?));
        if !matches!(there, Ok(Some(_))) {
            // Pictures without a list belong to nobody.
            if !self.packs_on_disk().is_empty() {
                self.start_afresh();
            }
            return;
        }
        let list = self
            .read(context, LIST)
            .and_then(|bytes| Ok(serde_json::from_slice::<List>(&bytes)?))
            .and_then(|list| {
                anyhow::ensure!(list.schema == LIST_SCHEMA, "another list");
                Ok(list)
            });
        let list = match list {
            Ok(list) => list,
            Err(error) => {
                tracing::warn!(error = %format!("{error:#}"), "the list of photos is made again");
                self.start_afresh();
                return;
            }
        };
        let mut book = locked(&self.book);
        for (index, (place, stamp, (at, sure), (id, size), about, pack)) in
            list.photos.into_iter().enumerate()
        {
            let revision = list.revisions.get(index).cloned().unwrap_or_default();
            let (shown, media_type, width, height, taken, can_turn) = about;
            let again = list.reads != READS && matches!(shown, Shown::Damaged | Shown::OtherKind);
            let about = About {
                shown: if again { Shown::Waiting } else { shown },
                media_type,
                width,
                height,
                taken,
                can_turn,
            };
            let photo = Photo {
                stamp,
                at,
                sure,
                id,
                revision,
                size,
                about,
                pack,
                moved: false,
            };
            book.photos.insert(place, photo);
        }
        // The list is written less often than the pictures. A pack that it does
        // not name yet belongs to nobody, and the last one it names may hold
        // more than it says: that one grows on, without them.
        let last = book.photos.values().filter_map(|photo| photo.pack).max();
        for number in self.packs_on_disk() {
            if !book.photos.values().any(|photo| photo.pack == Some(number)) {
                let _ = self.remove(&format!("{number}.pack"));
            }
        }
        book.next_pack = last.map_or(0, |last| last + 1);
        if let Some(last) = last {
            let pictures = self.pack(context, &book, last).unwrap_or_default();
            let mine = |id: &Id| {
                let mut photos = book.photos.values();
                photos.any(|photo| photo.pack == Some(last) && photo.id == *id)
            };
            let kept: Vec<_> = pictures
                .iter()
                .filter(|(id, _)| mine(id))
                .cloned()
                .collect();
            if kept.is_empty() {
                let _ = self.remove(&format!("{last}.pack"));
                self.read_pack_again(&mut book, last);
            }
            book.open = Pack {
                number: last,
                saved: kept.len() == pictures.len(),
                pictures: kept,
            };
        }
        self.settle_order(&mut book);
    }

    /// The pictures of one pack. An unreadable one is empty, and its photos are
    /// read again.
    pub(super) fn pack(
        &self,
        context: &LibraryContext<'_>,
        book: &Book,
        number: u32,
    ) -> anyhow::Result<Arc<Vec<(Id, Jpeg)>>> {
        if book.open.number == number && !book.open.pictures.is_empty() {
            return Ok(Arc::new(book.open.pictures.clone()));
        }
        if let Some(pack) = book.in_memory.get(&number) {
            return Ok(pack.clone());
        }
        let bytes = self.read(context, &format!("{number}.pack"))?;
        read_pack(&bytes)
            .map(Arc::new)
            .context("a broken pack of pictures")
    }

    /// Writes what is new. The pictures go first: the list never names one that
    /// is not there.
    pub(super) fn save(&self, with_list: bool) -> anyhow::Result<()> {
        let context = LibraryContext::existing(&self.data_dir, &self.principal)?;
        if !self.keeps.load(Ordering::Acquire) {
            let has_key = context.protection_key_id(&self.data_dir)?.is_some();
            self.keeps.store(has_key, Ordering::Release);
        }
        let keeps = self.keeps.load(Ordering::Acquire);
        let mut book = locked(&self.book);
        if keeps {
            // Pictures made before the root had its key.
            while let Some((number, pack)) = book.in_memory.pop_first() {
                self.write(&context, &format!("{number}.pack"), &write_pack(&pack))?;
                book.list_changed = true;
            }
            if !book.open.saved && !book.open.pictures.is_empty() {
                let bytes = write_pack(&book.open.pictures);
                self.write(&context, &format!("{}.pack", book.open.number), &bytes)?;
                book.open.saved = true;
            }
        }
        if book.open.pictures.len() >= TOGETHER {
            let full = std::mem::take(&mut book.open);
            if !keeps {
                book.in_memory.insert(full.number, Arc::new(full.pictures));
                self.drop_oldest_in_memory(&mut book);
            }
            book.open.number = book.next_pack;
            book.next_pack += 1;
        }
        self.settle_order(&mut book);
        if with_list && keeps && book.list_changed {
            let rows = book.photos.iter().map(|(place, photo)| -> Row {
                let about = photo.about.clone();
                (
                    place.clone(),
                    photo.stamp,
                    (photo.at, photo.sure),
                    (photo.id.clone(), photo.size),
                    (
                        about.shown,
                        about.media_type,
                        about.width,
                        about.height,
                        about.taken,
                        about.can_turn,
                    ),
                    photo.pack,
                )
            });
            let revisions = book
                .photos
                .values()
                .map(|photo| photo.revision.clone())
                .collect();
            let list = List {
                schema: LIST_SCHEMA.to_string(),
                reads: READS,
                photos: rows.collect(),
                revisions,
            };
            self.write(&context, LIST, &serde_json::to_vec(&list)?)?;
            book.list_changed = false;
        }
        drop(book);
        self.tell();
        Ok(())
    }

    /// Whoever waits for news hears of them.
    pub(super) fn tell(&self) {
        let book = locked(&self.book);
        let news = (book.version, book.made);
        self.news
            .send_if_modified(|old| std::mem::replace(old, news) != news);
    }

    pub(super) fn drop_oldest_in_memory(&self, book: &mut Book) {
        let size = |pack: &Arc<Vec<(Id, Jpeg)>>| pack.iter().map(|one| one.1.len()).sum::<usize>();
        let mut all: usize = book.in_memory.values().map(size).sum();
        while all > MOST_IN_MEMORY {
            let Some((number, pack)) = book.in_memory.pop_first() else {
                return;
            };
            all -= size(&pack);
            for photo in book.photos.values_mut() {
                // It is made again when somebody looks at it.
                if photo.pack == Some(number) {
                    photo.pack = None;
                }
            }
        }
    }

    pub(super) fn put_away(&self) {
        self.over.store(true, Ordering::Release);
        let version = {
            let mut book = locked(&self.book);
            let version = book.version;
            *book = Book::default();
            version
        };
        // Whoever waits for news asks again, and hears that Home is locked.
        self.news.send_replace((version.wrapping_add(1), 0));
        self.call.notify_one();
    }
}
