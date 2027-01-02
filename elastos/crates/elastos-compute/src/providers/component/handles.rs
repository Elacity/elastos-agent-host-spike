//! The agreed form of the interfaces: a right and a person are handles.
//!
//! Wasmtime keeps the table of handles of this one run. An app gets a number
//! into it and cannot make one, so a handle of another app or of an earlier
//! session does not exist here. Behind a handle stands the name under which
//! Home's book of this run knows the right. The token of the right stays in
//! Home, see [`crate::providers::bus2_ui::GrantBook::hold_named`].
//!
//! A handle decides nothing. Home looks at its book at every call: the right
//! can be over while the app still holds the handle.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use elastos_common::HOME_VIEW_PIN;
use wasmtime::component::{Accessor, FutureReader, Resource, ResourceTable};

use super::v2::elastos::bus;
use super::{
    BusEvent, Component, ComponentState, HasSelf, Linker, StreamReader, Told, V2BusError, V2Result,
};
use bus::types::Grant;

wasmtime::component::bindgen!({
    path: ["../../wit/packages/core-0.1", "../../wit/packages/ui-0.2", "../../wit/packages/ui-0.3",
        "../../wit/packages/messaging-0.1", "../../wit/packages/webspace-0.1", "../../wit/packages/carrier-0.1"],
    inline: "package elastos:agreed; world app {
        import elastos:core/handles@0.1.0;
        import elastos:core/providers@0.1.0;
        import elastos:messaging/people@0.1.0;
        import elastos:messaging/inbox@0.1.0;
        import elastos:webspace/files@0.1.0;
        import elastos:carrier/call@0.1.0;
        import elastos:ui/ui@0.2.0;
        include elastos:ui/app-screen@0.3.0;
        export elastos:core/lifecycle@0.1.0;
    }",
    world: "elastos:agreed/app",
    with: {
        "elastos:core/types": super::packages::elastos::core::types,
        "elastos:core/handles.grant": Held,
        "elastos:core/handles.person": Whom,
    },
});

use elastos::core::{handles, providers};
pub(super) use elastos::{carrier, messaging, webspace};
use exports::elastos::core::lifecycle::{Deed, Event, Input};

pub(super) type Access = Accessor<ComponentState, HasSelf<ComponentState>>;

/// What stands behind an app's handle of a right.
pub struct Held {
    key: u64,
    /// The right's name in Home's book of this run.
    name: String,
    resource: String,
    actions: Vec<String>,
    expires_at_ms: Option<u64>,
}

/// What stands behind an app's handle of a person.
pub struct Whom {
    pub(super) conversation: String,
    pub(super) name: String,
}

/// As many handles as one run may have before it is refused another. An app of
/// today has a handful, and lets go of what it no longer needs.
const MOST: usize = 65_536;

pub(super) const TOO_MANY: &str = "this app has too many handles, and has to let go of some";

/// So many rights that the app let go of keep their key. It is more than Home's
/// book of one run and the names in it can hold, so every right that a person
/// can still take back is among them.
const LET_GO: usize = 1024;
const _: () = assert!(LET_GO >= 2 * crate::providers::screen::MAX_GRANTS);

/// The handles of one run.
pub(super) struct Handles {
    /// It does not hold to a limit of its own: a place that got free is used
    /// again, however many there are.
    table: ResourceTable,
    /// How many handles the app has.
    live: usize,
    /// One more of this for each [`Place`].
    places: Arc<()>,
    /// The key of each right by its name. The same right asked for twice has
    /// two handles and one key, and `grant-revoked` names both with it.
    keys: HashMap<String, Known>,
    /// The rights in `keys` that have no handle now, by [`Known::given`].
    let_go: BTreeMap<u64, String>,
    /// The newest key. None comes twice.
    last_key: u64,
    /// Counts what was given.
    given: u64,
}

/// A place for one handle, kept while Home is asked. It is free again when this
/// is dropped, also when the app stops waiting for the answer.
pub(super) struct Place {
    _kept: Arc<()>,
}

struct Known {
    key: u64,
    handles: usize,
    /// When the app got it last.
    given: u64,
}

impl Default for Handles {
    fn default() -> Self {
        let mut table = ResourceTable::new();
        table.set_max_capacity(usize::MAX);
        Self {
            table,
            live: 0,
            places: Arc::default(),
            keys: HashMap::new(),
            let_go: BTreeMap::new(),
            last_key: 0,
            given: 0,
        }
    }
}

impl Handles {
    fn key(&mut self, name: &str) -> u64 {
        if let Some(known) = self.keys.get(name) {
            return known.key;
        }
        self.last_key += 1;
        self.given += 1;
        let known = Known {
            key: self.last_key,
            handles: 0,
            given: self.given,
        };
        self.keys.insert(name.to_owned(), known);
        self.has_no_handle(self.given, name.to_owned());
        self.last_key
    }

    /// The oldest of these are forgotten.
    fn has_no_handle(&mut self, given: u64, name: String) {
        self.let_go.insert(given, name);
        if self.let_go.len() > LET_GO {
            if let Some((_, oldest)) = self.let_go.pop_first() {
                self.keys.remove(&oldest);
            }
        }
    }

    /// A place for one more, if the app may have it. This comes before a question
    /// to Home: nobody says yes to something that the app then cannot take. What
    /// is asked for at the same time counts too.
    pub(super) fn place(&self) -> Option<Place> {
        let kept = Arc::strong_count(&self.places) - 1;
        (self.live + kept < MOST).then(|| Place {
            _kept: self.places.clone(),
        })
    }

    fn put<T: Send + 'static>(&mut self, held: T) -> Resource<T> {
        self.live += 1;
        self.table.push(held).expect("a table that grows")
    }

    fn give(&mut self, grant: Grant, _place: Place) -> Resource<Held> {
        self.hold(grant)
    }

    fn hold(&mut self, grant: Grant) -> Resource<Held> {
        let key = self.key(&grant.id);
        let known = self.keys.get_mut(&grant.id).expect("known just now");
        if known.handles == 0 {
            self.let_go.remove(&known.given);
        }
        self.given += 1;
        known.handles += 1;
        known.given = self.given;
        let held = Held {
            key,
            name: grant.id,
            resource: grant.resource,
            actions: grant.actions,
            expires_at_ms: grant.expires_at_ms,
        };
        self.put(held)
    }

    /// The app lets go of one handle.
    fn take_away(&mut self, right: Resource<Held>) -> wasmtime::Result<()> {
        let held = self.table.delete(right)?;
        self.live -= 1;
        let known = self.keys.get_mut(&held.name).expect("a handle has a key");
        known.handles -= 1;
        if known.handles == 0 {
            let given = known.given;
            self.has_no_handle(given, held.name);
        }
        Ok(())
    }

    /// The one file that a person handed over. The app never learns its name.
    /// `resource` is what the app calls it by in a call that is about this file.
    /// It finds a place always: a person hands over only so many.
    fn give_file(&mut self, name: String, resource: String) -> Resource<Held> {
        let file = Grant {
            id: name,
            resource,
            actions: vec!["read".into()],
            expires_at_ms: None,
        };
        self.hold(file)
    }

    /// A person, and never who that is.
    pub(super) fn give_person(&mut self, person: Whom, _place: Place) -> Resource<Whom> {
        self.put(person)
    }

    fn take_person_away(&mut self, person: Resource<Whom>) -> wasmtime::Result<()> {
        self.table.delete(person)?;
        self.live -= 1;
        Ok(())
    }

    pub(super) fn person(&self, person: &Resource<Whom>) -> &Whom {
        self.table.get(person).expect("a handle of this run")
    }

    fn held(&self, right: &Resource<Held>) -> &Held {
        // Wasmtime has checked that the app holds it.
        self.table.get(right).expect("a handle of this run")
    }
}

/// How Home's book calls the rights that an app names in one of the two forms.
pub(super) trait Names<Right> {
    fn name(&self, right: Right) -> String;
    fn maybe(&self, right: Option<Right>) -> Option<String> {
        right.map(|right| self.name(right))
    }
}

/// In the earlier form an app says the text itself.
pub(super) struct Texts;

impl Names<String> for Texts {
    fn name(&self, right: String) -> String {
        right
    }
}

impl Names<Resource<Held>> for Handles {
    fn name(&self, right: Resource<Held>) -> String {
        self.held(&right).name.clone()
    }
}

/// A run knows the rights of its app in one of the two forms.
pub(super) trait HasNames<Form> {
    fn names(&self) -> &Form;
}

impl HasNames<Texts> for ComponentState {
    fn names(&self) -> &Texts {
        &Texts
    }
}

impl HasNames<Handles> for ComponentState {
    fn names(&self) -> &Handles {
        &self.handles
    }
}

/// How Home's book calls the right that an app lends to a call.
pub(super) fn name_of(access: &Access, right: Resource<Held>) -> String {
    access.with(|mut access| access.get().handles.name(right))
}

/// A handle of the right that Home's book calls so, for a test of one call.
#[cfg(test)]
pub(super) fn lent(access: &Access, name: &str) -> Resource<Held> {
    let grant = Grant {
        id: name.into(),
        resource: String::new(),
        actions: vec![],
        expires_at_ms: None,
    };
    access.with(|mut access| access.get().handles.hold(grant))
}

/// A person whom the app knows by this conversation, for a test of one call.
#[cfg(test)]
pub(super) fn known(access: &Access, conversation: &str) -> Resource<Whom> {
    let whom = Whom {
        conversation: conversation.into(),
        name: "Somebody".into(),
    };
    access.with(|mut access| access.get().handles.put(whom))
}

/// Gives an app of this form the interfaces that it names, and nothing else.
pub(super) fn linked(
    component: &Component,
    pinned: impl Fn(&str) -> bool,
) -> wasmtime::Result<AppPre<ComponentState>> {
    let mut linker = Linker::<ComponentState>::new(component.engine());
    let ty = component.component_type();
    let lifecycle = "elastos:core/lifecycle@0.1.0";
    if !ty.exports(component.engine()).any(|(n, _)| n == lifecycle) {
        wasmtime::bail!("component must export {lifecycle}");
    }
    for (name, _) in ty.imports(component.engine()) {
        // These say the same in every form, so they have one host for all.
        macro_rules! shared {
            ($module:ident) => {
                bus::$module::add_to_linker_instance::<_, HasSelf<_>>(
                    &mut linker.instance(name)?,
                    |state| state,
                )?
            };
        }
        match name {
            "elastos:core/types@0.1.0" => shared!(types),
            "elastos:core/runtime@0.1.0" => shared!(runtime),
            "elastos:core/identity@0.1.0" => shared!(identity),
            "elastos:core/clock@0.1.0" => shared!(clock),
            "elastos:core/random@0.1.0" => shared!(random),
            "elastos:modules/modules@0.1.0" if pinned("elastos:modules@0.1") => shared!(modules),
            "elastos:core/handles@0.1.0" => {
                handles::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state)?
            }
            "elastos:core/providers@0.1.0" => {
                providers::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state)?
            }
            "elastos:ui/ui@0.2.0" if pinned("elastos:ui@0.2") => {
                small::ui::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state)?
            }
            "elastos:messaging/types@0.1.0" if pinned(super::MESSAGING_PIN) => {
                messaging::types::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state)?
            }
            "elastos:messaging/people@0.1.0" if pinned(super::MESSAGING_PIN) => {
                messaging::people::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state)?
            }
            "elastos:messaging/inbox@0.1.0" if pinned(super::MESSAGING_PIN) => {
                messaging::inbox::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state)?
            }
            "elastos:webspace/files@0.1.0" if pinned("elastos:webspace@0.1") => {
                webspace::files::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state)?
            }
            "elastos:carrier/call@0.1.0" if pinned(super::call::CARRIER_PIN) => {
                carrier::call::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state)?
            }
            "elastos:access/proof@0.1.0" if pinned(super::ACCESS_PIN) => {
                super::link_access(&mut linker)?
            }
            "elastos:home-view/desk@0.1.0" if pinned(HOME_VIEW_PIN) => {
                super::desk::link(&mut linker)?
            }
            _ if pinned(super::larger::PIN) && larger::link(&mut linker, name)? => {}
            _ => wasmtime::bail!("component import {name} is not pinned"),
        }
    }
    AppPre::new(linker.instantiate_pre(component)?)
}

// -- what an app holds --------------------------------------------------------

impl handles::HostGrant for ComponentState {
    fn key(&mut self, right: Resource<Held>) -> u64 {
        self.handles.held(&right).key
    }

    fn resource(&mut self, right: Resource<Held>) -> String {
        self.handles.held(&right).resource.clone()
    }

    fn actions(&mut self, right: Resource<Held>) -> Vec<String> {
        self.handles.held(&right).actions.clone()
    }

    fn expires_at_ms(&mut self, right: Resource<Held>) -> Option<u64> {
        self.handles.held(&right).expires_at_ms
    }

    /// The app lets go of its handle. Nobody else has it, so nothing can be
    /// done with the right any more. It ends in Home with the app.
    fn drop(&mut self, right: Resource<Held>) -> wasmtime::Result<()> {
        self.handles.take_away(right)
    }
}

impl handles::HostPerson for ComponentState {
    fn conversation(&mut self, person: Resource<Whom>) -> String {
        self.handles.person(&person).conversation.clone()
    }

    fn name(&mut self, person: Resource<Whom>) -> String {
        self.handles.person(&person).name.clone()
    }

    fn drop(&mut self, person: Resource<Whom>) -> wasmtime::Result<()> {
        self.handles.take_person_away(person)
    }
}

impl handles::Host for ComponentState {}
impl handles::HostWithStore<ComponentState> for HasSelf<ComponentState> {
    async fn request(
        access: &Access,
        resource: String,
        actions: Vec<String>,
        reason: String,
    ) -> V2Result<Resource<Held>> {
        use bus::capabilities::HostWithStore;
        let place = access.with(|mut access| access.get().handles.place());
        let place = place.ok_or_else(|| V2BusError::Unavailable(TOO_MANY.into()))?;
        let asked = <Self as HostWithStore<ComponentState>>::request;
        let grant = asked(access, resource, actions, reason).await?;
        Ok(access.with(|mut access| access.get().handles.give(grant, place)))
    }
}

/// The request in the words of Home, with the right by its name.
fn plain(access: &Access, request: providers::InvokeRequest) -> bus::types::InvokeRequest {
    let grant = name_of(access, request.on);
    bus::types::InvokeRequest {
        resource: request.resource,
        operation: request.operation,
        grant: Some(grant),
        params: request.params,
    }
}

impl providers::Host for ComponentState {}
impl providers::HostWithStore<ComponentState> for HasSelf<ComponentState> {
    async fn invoke(
        access: &Access,
        request: providers::InvokeRequest,
        body: Option<StreamReader<u8>>,
    ) -> V2Result<(
        providers::InvokeStatus,
        StreamReader<u8>,
        FutureReader<std::result::Result<(), V2BusError>>,
    )> {
        use bus::providers::HostWithStore;
        // It has calls of its own, and the general one is none of them.
        if request.resource.starts_with(super::CONNECTIONS) {
            if let Some(mut body) = body {
                let _ = access.with(|mut access| body.close(&mut access));
            }
            return Err(V2BusError::Denied(super::NOT_IN_THE_GENERAL_CALL.into()));
        }
        let request = plain(access, request);
        let invoke = <Self as HostWithStore<ComponentState>>::invoke;
        let (status, bytes, ending) = invoke(access, request, body).await?;
        let status = providers::InvokeStatus {
            status: status.status,
            audit: status.audit,
        };
        Ok((status, bytes, ending))
    }
}

// -- what an app hears --------------------------------------------------------

/// Home's event in the words of this form.
pub(super) fn said(told: Told, state: &mut ComponentState) -> Option<Event> {
    let input = |action, deed| {
        let revision = told.revision;
        Event::Input(Input {
            revision,
            action,
            deed,
        })
    };
    Some(match told.event {
        BusEvent::StopRequested => Event::StopRequested,
        BusEvent::Opened => Event::Opened,
        BusEvent::Closed => Event::Closed,
        BusEvent::Message(bytes) => Event::Message(bytes),
        BusEvent::GrantRevoked(name) => Event::GrantRevoked(state.handles.key(&name)),
        BusEvent::Pressed(action) => input(action, Deed::Pressed),
        BusEvent::TextSubmitted((action, text)) => input(action, Deed::Text(text)),
        BusEvent::TabSelected(action) => input(action, Deed::TabSelected),
        BusEvent::Confirmed(action) => input(action, Deed::Confirmed),
        BusEvent::ToggleChanged((action, on)) => input(action, Deed::Toggled(on)),
        BusEvent::SelectChanged((action, option)) => input(action, Deed::Selected(option)),
        BusEvent::Cancelled(action) => input(action, Deed::Cancelled),
        BusEvent::FilePicked((action, name)) => {
            let selection = crate::providers::bus2_ui::SELECTION;
            let file = state.handles.give_file(name, selection.into());
            input(action, Deed::FilePicked(file))
        }
        // Raw keys, which Home never sends. This form has no word for them.
        BusEvent::UserInput(_) => return None,
    })
}

// -- the two screens ----------------------------------------------------------

mod small {
    pub(super) use super::elastos::ui0_2_0::ui;
    use super::{Handles, HasNames, Names};
    use crate::providers::component::{Block, Choice, ComponentState, HasSelf, V2Result};
    ui_blocks!(ui, Handles, u64, |revision| revision);
}

mod larger {
    use super::super::larger::{larger_calls, link_larger, refused};
    use super::elastos::ui0_3_0::{
        desk, elements, files, home, media, pictures, screen, tasks, texts, types,
    };
    use super::{
        Access, ComponentState, Handles, HasNames as _, HasSelf, Held, Linker, Names as _,
        Resource, V2Result,
    };
    use crate::providers::component::v2::elastos::bus;
    use bus::types::BusError;
    use elastos_frame_rules::v3 as own;

    type Right = Resource<Held>;
    type Names = Handles;

    use super::name_of as name;

    fn given(state: &mut ComponentState, right: String) -> Right {
        let resource = format!("{}{right}", own::GIVEN);
        state.handles.give_file(right, resource)
    }

    /// The request, and its params beside it.
    fn plain(
        access: &Access,
        request: tasks::InvokeRequest,
    ) -> (bus::types::InvokeRequest, Vec<u8>) {
        let mut request = super::plain(access, request);
        let params = std::mem::take(&mut request.params);
        (request, params)
    }

    fn event(revision: u64, event: own::Event, state: &mut ComponentState) -> screen::Event {
        screen::Event {
            window: event.window,
            revision,
            press: event.press,
            what: happening(event.what, state),
        }
    }

    /// Links the one interface of this package that a component asked for.
    pub(super) fn link(linker: &mut Linker<ComponentState>, name: &str) -> wasmtime::Result<bool> {
        link_larger!(linker, name)
    }

    larger_calls!();
}

#[cfg(test)]
#[path = "handles_tests.rs"]
mod tests;
