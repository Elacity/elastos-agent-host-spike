//! Home events use the Profile already open and the last completed local
//! answer. Only People itself asks for a number and decides what to show.
use super::*;
use std::sync::Weak;

/// Shared by all pages of this Home, including when numbers are off.
pub(super) struct Selection {
    /// Keep the gateway path as well as the resolved Home so polls need no I/O.
    data: PathBuf,
    home: PathBuf,
    version: Weak<()>,
    read: Instant,
    book: Option<String>,
}

impl Selection {
    fn new(data: &Path, version: Weak<()>, desk: Option<&Desk>) -> Self {
        Self {
            data: data.to_owned(),
            home: crate::auth_state_files::home_key(data),
            version,
            read: Instant::now(),
            book: desk.map(Desk::book),
        }
    }

    fn current(&self, data: &Path) -> bool {
        // A settings write or connection change drops the version. Also
        // pick up edits made by a separate process, such as the CLI.
        (self.data == data || self.home == data)
            && self.version.strong_count() != 0
            && self.read.elapsed() < OWN_AGAIN
    }
}

impl Heard {
    fn last_asked(&self) -> Option<Instant> {
        self.asked.max(self.last.as_ref().map(|(at, _)| *at))
    }
}

fn shown(
    own: Option<Option<ElastosNumber>>,
    last: Option<(Instant, Option<ElastosNumber>)>,
    now: Instant,
) -> OwnNumber {
    let last = last.filter(|(at, _)| now.duration_since(*at) < OWN_HOLDS);
    let known = own.filter(|own| last.is_some_and(|(_, number)| number == *own));
    OwnNumber {
        known: known.is_some(),
        number: known.flatten().map(|number| number.to_string()),
    }
}

impl CollaborationDirectMessageService {
    /// Ordinary number operations always read the current settings. Reuse
    /// their result for events only, without waiting on a concurrent refresh.
    pub(super) fn remember_book(
        &self,
        data: &Path,
        version: Weak<()>,
        desk: &Result<Option<Desk>, &'static str>,
    ) {
        let book = self.number_memory().book.clone();
        let Ok(mut slot) = book.try_lock() else {
            return;
        };
        if version.strong_count() != 0 {
            let desk = desk.as_ref().ok().and_then(Option::as_ref);
            let mut next = Selection::new(data, version, desk);
            // A desk opened after unlock can use the resolved path.
            if let Some(previous) = slot.as_ref() {
                if previous.home == next.home && previous.data != previous.home {
                    next.data.clone_from(&previous.data);
                }
            }
            *slot = Some(next);
        }
    }

    /// Refresh once across all pages. A write during the read invalidates
    /// that read too. The numbers memory lock is never held across I/O.
    async fn book_for_news(&self, data: &Path) -> Option<(PathBuf, String)> {
        let book = {
            let memory = self.number_memory();
            if memory.own.is_empty() {
                return None;
            }
            memory.book.clone()
        };
        let mut slot = book.lock().await;
        if !slot.as_ref().is_some_and(|known| known.current(data)) {
            let (service, root) = (self.clone(), data.to_owned());
            let read = tokio::task::spawn_blocking(move || {
                let version = connection_module::number_book_version(&root);
                let desk = service.read_desk(&root).ok().flatten();
                Selection::new(&root, version, desk.as_ref())
            });
            *slot = read.await.ok();
        }
        let current = slot.as_ref().filter(|known| known.current(data))?;
        Some((current.home.clone(), current.book.clone()?))
    }

    /// This is an input to the Home event cursor. Recompute both time
    /// boundaries even when neither the card nor the book has changed.
    pub(crate) async fn number_news(
        &self,
        data: &Path,
        profile: &str,
        now: Instant,
    ) -> Option<(OwnNumber, bool)> {
        let (home, book) = self.book_for_news(data).await?;
        let key = (profile.to_owned(), book);
        let memory = self.number_memory();
        let heard = memory.own.get(&key)?;
        let asked = heard.last_asked();
        let due = asked.is_some_and(|asked| now.duration_since(asked) >= OWN_AGAIN);
        let saved = heard.saved.as_ref().filter(|(root, _)| root == &home);
        let own = saved.map(|(_, number)| number.clone());
        Some((shown(own, heard.last.clone(), now), due))
    }

    /// The number of this person for People. `None`: numbers are off here.
    /// Somebody may have taken it, or another device may have changed it, and only
    /// the book knows. So Home asks it while a person looks at People, and shows
    /// what the book said not long ago, when this device knows nothing else.
    /// `opened`: they look since a moment.
    pub(crate) fn own_number(
        &self,
        data: &Path,
        principal_id: &str,
        opened: bool,
        now: Instant,
    ) -> Option<OwnNumber> {
        if matches!(self.desk(data), Ok(None)) {
            return None;
        }
        let Ok((context, desk)) = self.at_desk(principal_id) else {
            return Some(OwnNumber::default());
        };
        let key = own_key(&context, &desk);
        let (last, due) = {
            let mut memory = self.number_memory();
            let heard = memory.own.entry(key.clone()).or_default();
            let asked = heard.last_asked();
            let again = if opened { OWN_OPENED } else { OWN_AGAIN };
            let due = asked.is_none_or(|asked| now.duration_since(asked) >= again);
            if due {
                heard.asked = Some(now);
            }
            (heard.last.clone(), due)
        };
        if due {
            // People draws what is there, and the answer comes with its news.
            let (service, person) = (self.clone(), principal_id.to_string());
            tokio::spawn(async move { service.look_again(&person).await });
        }
        let own = self.own_card(data, &desk, &key.0).ok();
        let own = own.map(|card| card.map(|card| card.number));
        Some(shown(own, last, now))
    }
}
