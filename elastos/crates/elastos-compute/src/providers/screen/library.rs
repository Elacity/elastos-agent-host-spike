//! Files that go between an app and the person's Library by the service
//! `library`, without a choice for each one: a file that the app holds goes
//! into a folder, and several objects come as one packed file.

use super::input::{Brought, Uploaded};
use super::*;

/// Files that Home brought here for a run, and all their bytes: as much as four
/// of the largest, or one packed folder that is larger than these.
const MAX_BROUGHT: usize = 16;
const MAX_BROUGHT_BYTES: u64 = 4 * MAX_FILE;
/// An app that has not read on in this time does not read on any more.
pub(super) const LEFT_ALONE: Duration = Duration::from_secs(60);

#[derive(Deserialize)]
#[serde(crate = "elastos_common::worker_load::app::serde", deny_unknown_fields)]
struct Keep {
    #[serde(rename = "in")]
    folder: String,
    file: String,
    #[serde(default)]
    name: Option<String>,
}

/// What Home says of a file that it brings for the app to read. `pack` names it
/// for its parts.
#[derive(Deserialize)]
#[serde(crate = "elastos_common::worker_load::app::serde")]
struct Packed {
    pack: String,
    name: String,
    size: u64,
    media_type: String,
}

fn not_there() -> Refused {
    Refused::not_found("this file is not there")
}

/// A file in Home's answer. A right is no text, so the answer says a name that
/// is good in this run alone, and the app asks for the right to it.
pub(super) fn told(file: &FileRef) -> Vec<u8> {
    let told = serde_json::json!({ "file": {
        "resource": format!("{GIVEN}{}", file.grant), "name": file.name, "size": file.size,
        "media_type": file.media_type, "may_change": file.may_change,
    }});
    told.to_string().into_bytes()
}

/// A file on its way from the app into Library. When it does not arrive the
/// app holds it as before.
struct Given<'a> {
    screen: &'a AppScreen,
    file: FileRef,
    spool: Option<Box<dyn Spool>>,
    kept: bool,
}

impl Drop for Given<'_> {
    fn drop(&mut self) {
        let _ = self.screen.show(|inner| {
            if self.kept {
                if inner.uploads.remove(&self.file.grant).is_some() {
                    inner.drop_file_pictures(Some(&self.file.grant));
                }
            } else if let Some(upload) = inner.uploads.get_mut(&self.file.grant) {
                upload.spool = self.spool.take();
            }
            Ok(())
        });
    }
}

impl AppScreen {
    /// A file from the person's device as it lies here, or a copy of a file of
    /// Library that the app may read.
    async fn given(&self, rights: &Arc<dyn Rights>, grant: &str) -> Answered<Given<'_>> {
        self.still_opened(rights, grant, "read")?;
        let lies_here = self.show(|inner| {
            let Some(upload) = inner.uploads.get_mut(grant).filter(|it| it.given) else {
                return Ok(None);
            };
            let busy = || Refused::unavailable("Home is keeping this file already");
            let spool = upload.spool.take().ok_or_else(busy)?;
            Ok(Some((upload.file.clone(), spool)))
        })?;
        let given = |file, spool| Given {
            screen: self,
            file,
            spool: Some(spool),
            kept: false,
        };
        if let Some((file, spool)) = lies_here {
            return Ok(given(file, spool));
        }
        let mut file = self.show(|inner| {
            let held = inner.files.get(grant).ok_or_else(not_there)?;
            inner.has_room_for(held.file.size)?;
            Ok(held.file.clone())
        })?;
        let mut spool = self.home.spool(&self.who, file.size).await?;
        file.size = 0;
        loop {
            let part = rights.read(grant, file.size, MAX_PART as u32).await?.bytes;
            if part.is_empty() {
                return Ok(given(file, spool));
            }
            spool.write(file.size, &part)?;
            file.size += part.len() as u64;
            if file.size > MAX_FILE {
                let why = format!("a file has at most {MAX_FILE} bytes");
                return Err(Refused::invalid(why));
            }
        }
    }

    /// `keep`: a file that the app holds goes into a folder. Nothing is
    /// written over. The person allowed the app to change their Library.
    pub(super) async fn keep_given(
        &self,
        rights: &Arc<dyn Rights>,
        params: &[u8],
    ) -> Answered<Vec<u8>> {
        let wrong = |_| Refused::invalid("this operation needs \"in\" and \"file\"");
        let asked: Keep = serde_json::from_slice(params).map_err(wrong)?;
        if let Some(name) = &asked.name {
            limits(check_file_name(name))?;
        }
        let file = asked.file.strip_prefix(GIVEN).ok_or_else(not_there)?;
        let mut given = self.given(rights, file).await?;
        let file = NewFile {
            name: asked.name.unwrap_or_else(|| given.file.name.clone()),
            media_type: given.file.media_type.clone(),
            size: given.file.size,
            target: Target::Library,
        };
        limits(check_file_name(&file.name))?;
        let place = Place {
            folder: asked.folder.trim_end_matches('/').to_owned(),
            name: file.name.clone(),
            replace: false,
        };
        let id = format!("{}/{}", place.folder, place.name);
        let spool = given.spool.as_mut().ok_or_else(closed)?;
        let to = Destination::New(place);
        // The copy above takes its time, and nothing goes into Library after
        // the right to it was taken back.
        self.allowed(rights, Service::Library, Kind::Change)?;
        let revision = self
            .home
            .keep(&self.who, &file, &to, spool.as_mut())
            .await?;
        given.kept = true;
        drop(given);
        // The file is there, so what follows is no failure of `keep`.
        let look = serde_json::json!({ "id": id }).to_string().into_bytes();
        let library = Service::Library;
        let looked = self
            .home
            .ask(&self.who, library, "look", look, None, Arc::new(|_| true))
            .await;
        Ok(looked.unwrap_or_else(|_| match revision {
            Some(revision) => serde_json::json!({ "object": {
                "id": id, "name": file.name, "kind": "file", "media_type": file.media_type,
                "size": file.size, "revision": revision,
            }})
            .to_string()
            .into_bytes(),
            None => b"{}".to_vec(),
        }))
    }

    /// `open` and `pack`: a right to a file of Library, or a file that Home
    /// brings for the app.
    pub(super) async fn hold(&self, answer: Vec<u8>) -> Answered<Vec<u8>> {
        match serde_json::from_slice(&answer) {
            Ok(made) => self.bring(made).await,
            Err(_) => self.opened(answer),
        }
    }

    /// The file comes here and stays with this run.
    async fn bring(&self, made: Packed) -> Answered<Vec<u8>> {
        limits(check_file_name(&made.name))?;
        limits(check_media_type(&made.media_type))?;
        if made.size > MAX_DEVICE_FILE {
            return Err(Refused::invalid("this is too large for one file"));
        }
        let room = |inner: &mut Inner| inner.let_go_brought(made.size);
        self.show(room)?;
        let mut spool = self.home.spool(&self.who, made.size).await?;
        let mut received = 0;
        while received < made.size {
            let part = self.home.packed(&self.who, &made.pack, received).await?;
            received += part.len() as u64;
            if part.is_empty() || received > made.size {
                return Err(Refused::unavailable("the packed file did not come whole"));
            }
            spool.write(received - part.len() as u64, &part)?;
        }
        let file = FileRef {
            grant: format!("own-file:{}", uuid::Uuid::new_v4()),
            name: made.name.clone(),
            size: made.size,
            media_type: made.media_type.clone(),
            may_change: false,
        };
        let told = told(&file);
        self.show(|inner| {
            room(inner)?;
            let uploaded = Uploaded {
                size: file.size,
                received: file.size,
                spool: Some(spool),
                given: true,
                brought: Some(Brought {
                    whole: file.size == 0,
                    read_at: Instant::now(),
                }),
                file,
            };
            inner.uploads.insert(uploaded.file.grant.clone(), uploaded);
            Ok(())
        })?;
        Ok(told)
    }
}

impl Inner {
    /// Makes room for one more file of this size that Home brings: those that
    /// the app has read go, and those that it has left alone. A file that it
    /// still reads stays.
    fn let_go_brought(&mut self, size: u64) -> Answered {
        let held = self.uploads.iter().filter_map(|(grant, upload)| {
            let brought = upload.brought.as_ref()?;
            Some((!brought.whole, brought.read_at, upload.size, grant.clone()))
        });
        let mut held: Vec<_> = held.collect();
        held.sort_unstable();
        let mut files = held.len();
        let mut bytes: u64 = held.iter().map(|(_, _, size, _)| size).sum();
        let most = MAX_BROUGHT_BYTES.max(size);
        for (reads, read_at, its_size, grant) in held {
            if files < MAX_BROUGHT && bytes + size <= most {
                return Ok(());
            }
            if reads && read_at.elapsed() < LEFT_ALONE {
                break;
            }
            if self.shows_picture(&Picture::File(grant.clone())) {
                continue;
            }
            self.uploads.remove(&grant);
            self.drop_file_pictures(Some(&grant));
            (files, bytes) = (files - 1, bytes - its_size);
        }
        match files < MAX_BROUGHT && bytes + size <= most {
            true => Ok(()),
            false => Err(Refused::unavailable("this app still reads many files")),
        }
    }
}
