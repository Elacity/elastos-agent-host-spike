//! The scenes of Home's desktop view, and the turns it is told.
//!
//! A view runs like every other app: in its own worker, without a right. It
//! gets one more call, `elastos:home-view/desk`, and only when its manifest
//! names that package, which only a view of Home may do. Home keeps the newest
//! scene here for the page of the person whose view it is.
use super::*;
use elastos_common::HOME_VIEW_PIN;
use elastos_home_desk::{Scene, Turn, MAX_PAGES};

mod host {
    wasmtime::component::bindgen!({
        path: ["../../wit/packages/core-0.1", "../../wit/packages/home-view-0.1"],
        inline: "package elastos:host-view; world view { import elastos:home-view/desk@0.1.0; }",
        world: "elastos:host-view/view",
        with: { "elastos:core/types": super::super::packages::elastos::core::types },
    });
}
use host::elastos::home_view::desk;

/// What a view may do in a second. It answers every move of a person, and its
/// scene is much larger than the screen of an app. This is about a fifth of
/// one core of a small computer, as for the front window of `elastos:ui@0.3`.
pub(super) const VIEW_REFILL_PER_SEC: u64 = 400_000_000;
/// Turns that the view has not answered. The page waits for an answer before
/// it sends the next one, so more than a few means that the view hangs.
const MOST_TURNS: usize = 32;
/// A page asks again after this. It is shorter than the time that the gateway
/// gives the whole request.
const LONGEST_WAIT: Duration = Duration::from_millis(900);

struct Kept {
    revision: u64,
    principal: Option<String>,
    scene: Arc<Vec<u8>>,
}

/// What a read finds.
#[derive(Debug, PartialEq, Eq)]
pub enum DeskRead {
    /// No scene, or not one for this person.
    Nothing,
    /// The one that the page has already.
    Same,
    Scene {
        revision: u64,
        scene: Arc<Vec<u8>>,
    },
}

/// The scenes by view and page: a person can have Home open in two tabs.
#[derive(Default)]
pub(super) struct Desks {
    kept: Mutex<HashMap<(String, String), Kept>>,
    turns: Mutex<HashMap<String, usize>>,
    changed: tokio::sync::Notify,
}

impl Desks {
    /// Keeps a scene that is within the rules. The view hears the reason of a
    /// refusal, and its last good scene stays.
    pub(super) fn keep(&self, id: &str, principal: Option<String>, bytes: Vec<u8>) -> V2Result<()> {
        let page = Scene::decode(&bytes).map_err(V2BusError::Invalid)?.page;
        let revision = NEXT_FRAME_REVISION
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .map_err(|_| V2BusError::Unavailable("frame revisions exhausted".into()))?;
        self.turns.lock().expect("turns").remove(id);
        let kept = Kept {
            revision,
            principal,
            scene: Arc::new(bytes),
        };
        let mut all = self.kept.lock().expect("desks");
        all.insert((id.into(), page), kept);
        // A page that was closed says nothing. The oldest one makes room.
        while all.keys().filter(|(view, _)| view == id).count() > MAX_PAGES {
            let of_view = all.iter().filter(|((view, _), _)| view == id);
            let oldest = of_view.min_by_key(|(_, kept)| kept.revision);
            let Some(oldest) = oldest.map(|(key, _)| key.clone()) else {
                break;
            };
            all.remove(&oldest);
        }
        drop(all);
        self.changed.notify_waiters();
        Ok(())
    }

    pub(super) fn end(&self, id: &str) {
        self.turns.lock().expect("turns").remove(id);
        let mut kept = self.kept.lock().expect("desks");
        let before = kept.len();
        kept.retain(|(view, _), _| view != id);
        if kept.len() != before {
            self.changed.notify_waiters();
        }
    }

    pub(super) fn read(&self, caller: &str, id: &str, page: &str, after: u64) -> DeskRead {
        let kept = self.kept.lock().expect("desks");
        match kept.get(&(id.to_string(), page.to_string())) {
            Some(kept) if kept.principal.as_deref() != Some(caller) => DeskRead::Nothing,
            Some(kept) if kept.revision == after => DeskRead::Same,
            Some(kept) => DeskRead::Scene {
                revision: kept.revision,
                scene: kept.scene.clone(),
            },
            None => DeskRead::Nothing,
        }
    }

    /// No scene of anybody for this page.
    fn waits_for(&self, id: &str, page: &str) -> bool {
        let kept = self.kept.lock().expect("desks");
        !kept.contains_key(&(id.to_string(), page.to_string()))
    }

    /// One more turn on its way, unless too many are.
    fn count(&self, id: &str) -> bool {
        let mut turns = self.turns.lock().expect("turns");
        let waiting = turns.entry(id.into()).or_default();
        *waiting += 1;
        *waiting <= MOST_TURNS
    }
}

impl HostState {
    /// The scene of this person's view, as soon as there is another one than
    /// `after`, or after a short while what is there.
    pub async fn watch_desk(&self, caller: &str, id: &str, page: &str, after: u64) -> DeskRead {
        // A page asks again each time, so the view of a desktop that a person
        // sees never rests.
        self.places.looked(&CapsuleId::new(id));
        let newer = async {
            loop {
                let changed = self.desks.changed.notified();
                tokio::pin!(changed);
                // Before the read, so that no change is lost between the two.
                changed.as_mut().enable();
                match self.desks.read(caller, id, page, after) {
                    DeskRead::Scene { revision, scene } => {
                        return DeskRead::Scene { revision, scene };
                    }
                    // A view that is gone will not send another scene. One that
                    // starts will.
                    DeskRead::Nothing if !self.has_guest(&CapsuleId::new(id)) => {
                        return DeskRead::Nothing;
                    }
                    DeskRead::Same | DeskRead::Nothing => changed.await,
                }
            }
        };
        match tokio::time::timeout(LONGEST_WAIT, newer).await {
            Ok(read) => read,
            // It runs, and has not heard of this page yet.
            Err(_) if self.desks.waits_for(id, page) => DeskRead::Same,
            Err(_) => self.desks.read(caller, id, page, after),
        }
    }
}

impl ComponentProvider {
    /// Tells a view what happened. `bytes` is one [`Turn`].
    pub async fn tell_desk(
        &self,
        caller: &str,
        app: &str,
        bytes: Vec<u8>,
    ) -> std::result::Result<(), String> {
        Turn::decode(&bytes)?;
        let id = CapsuleId::new(app);
        let of_caller = match self.bridge_principals.read().await.get(&id) {
            Some(person) => person.as_deref() == Some(caller),
            None => true,
        };
        let instances = self.instances.read().await;
        let instance = instances.get(&id).filter(|_| of_caller);
        let instance = instance.ok_or("the view has stopped")?;
        if !names_the_desk(&instance.manifest) {
            return Err("this app is no view of Home".into());
        }
        if instance.stop_requested.load(Ordering::Acquire)
            || instance.cancel_requested.load(Ordering::Acquire)
            || instance.grants.lock().expect("grant book").closed
        {
            return Err("the view has stopped".into());
        }
        let sender = instance.events.as_ref().filter(|pipe| !pipe.is_closed());
        let sender = sender.ok_or("the view is starting")?;
        if !self.host_state.desks.count(app) {
            return Err("the view does not answer".into());
        }
        sender
            .send(BusEvent::Message(bytes).into())
            .map_err(|_| "the view has stopped".to_string())
    }
}

pub(super) fn names_the_desk(manifest: &CapsuleManifest) -> bool {
    manifest.wit_interfaces.contains_key(HOME_VIEW_PIN)
}

impl ComponentState {
    /// Home's end of `show`, for a worker and for a view in this process.
    pub(super) fn keep_scene(&self, scene: Vec<u8>) -> V2Result<()> {
        if self.sealed {
            return Err(V2BusError::Denied(SEALED_BRIDGE.into()));
        }
        let book = self.grants.lock().expect("grant book");
        if book.closed || self.book_closed() {
            return Err(V2BusError::Denied(BOOK_CLOSED.into()));
        }
        let (id, person) = (&self.capsule_id, self.principal_id.clone());
        self.desks.keep(id, person, scene)
    }
}

impl desk::Host for ComponentState {}
impl desk::HostWithStore<ComponentState> for HasSelf<ComponentState> {
    async fn show(
        accessor: &wasmtime::component::Accessor<ComponentState, Self>,
        scene: Vec<u8>,
    ) -> V2Result<()> {
        if let Some(port) = accessor.with(|mut access| access.get().port.clone()) {
            return port.show(accessor, scene).await;
        }
        accessor.with(|mut access| access.get().keep_scene(scene))
    }
}

/// The one place where the interface is linked, for this process and a worker.
pub(super) fn link(linker: &mut Linker<ComponentState>) -> wasmtime::Result<()> {
    desk::add_to_linker::<_, HasSelf<_>>(linker, |state| state)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scene(turn: u64) -> Vec<u8> {
        scene_for("tab-1", turn)
    }

    fn scene_for(page: &str, turn: u64) -> Vec<u8> {
        let scene = Scene {
            page: page.into(),
            turn,
            ..Scene::default()
        };
        scene.encode().unwrap()
    }

    #[test]
    fn a_scene_is_for_one_person_and_a_bad_one_leaves_the_last_good_one() {
        let desks = Desks::default();
        let ada = Some("person:ada".to_string());
        assert_eq!(
            desks.read("person:ada", "view", "tab-1", 0),
            DeskRead::Nothing
        );
        desks.keep("view", ada.clone(), scene(1)).unwrap();
        let DeskRead::Scene { revision, .. } = desks.read("person:ada", "view", "tab-1", 0) else {
            panic!("no scene");
        };
        assert_eq!(
            desks.read("person:ada", "view", "tab-1", revision),
            DeskRead::Same
        );
        assert_eq!(
            desks.read("person:bob", "view", "tab-1", 0),
            DeskRead::Nothing
        );
        for bytes in [b"{}".to_vec(), b"<b>".to_vec()] {
            let refused = desks.keep("view", ada.clone(), bytes);
            assert!(matches!(refused, Err(V2BusError::Invalid(_))));
        }
        assert_eq!(
            desks.read("person:ada", "view", "tab-1", revision),
            DeskRead::Same
        );
        desks.keep("view", ada, scene(2)).unwrap();
        let newer = desks.read("person:ada", "view", "tab-1", revision);
        assert!(matches!(newer, DeskRead::Scene { revision: next, .. } if next > revision));
        desks.end("view");
        assert_eq!(
            desks.read("person:ada", "view", "tab-1", 0),
            DeskRead::Nothing
        );
    }

    #[test]
    fn two_tabs_have_two_desktops_and_closed_ones_make_room() {
        let desks = Desks::default();
        let ada = Some("person:ada".to_string());
        for tab in ["tab-1", "tab-2"] {
            desks.keep("view", ada.clone(), scene_for(tab, 1)).unwrap();
        }
        let read = |tab: &str| desks.read("person:ada", "view", tab, 0);
        assert_ne!(read("tab-1"), read("tab-2"));
        for tab in 3..=MAX_PAGES + 1 {
            let scene = scene_for(&format!("tab-{tab}"), 1);
            desks.keep("view", ada.clone(), scene).unwrap();
        }
        assert_eq!(read("tab-1"), DeskRead::Nothing);
        assert!(matches!(read("tab-2"), DeskRead::Scene { .. }));
    }

    #[test]
    fn a_view_that_does_not_answer_is_not_told_more() {
        let desks = Desks::default();
        for _ in 0..MOST_TURNS {
            assert!(desks.count("view"));
        }
        assert!(!desks.count("view"));
        assert!(desks.count("other"));
        desks.keep("view", None, scene(1)).unwrap();
        assert!(desks.count("view"));
    }

    #[tokio::test]
    async fn a_page_that_waits_gets_the_next_scene_at_once() {
        let host = Arc::new(HostState::new());
        let id = CapsuleId::new("view");
        host.register_guest(id.clone(), Arc::default());
        let person = Some("person:ada".to_string());
        host.desks.keep("view", person.clone(), scene(1)).unwrap();
        let DeskRead::Scene { revision, .. } =
            host.watch_desk("person:ada", "view", "tab-1", 0).await
        else {
            panic!("no scene");
        };
        let waiting = {
            let host = host.clone();
            tokio::spawn(async move {
                host.watch_desk("person:ada", "view", "tab-1", revision)
                    .await
            })
        };
        tokio::task::yield_now().await;
        host.desks.keep("view", person, scene(2)).unwrap();
        let read = waiting.await.unwrap();
        assert!(matches!(read, DeskRead::Scene { revision: next, .. } if next > revision));
        // A page that has said nothing yet waits. Another person gets nothing.
        let quiet = host.watch_desk("person:ada", "view", "tab-9", 0).await;
        assert_eq!(quiet, DeskRead::Same);
        let other = host.watch_desk("person:bob", "view", "tab-1", 0).await;
        assert_eq!(other, DeskRead::Nothing);
        // The end of a view ends the wait too, and takes its scene with it.
        host.close_guest(&id);
        let gone = host.watch_desk("person:ada", "view", "tab-1", 0).await;
        assert_eq!(gone, DeskRead::Nothing);
    }
}
