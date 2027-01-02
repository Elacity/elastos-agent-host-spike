//! `elastos:ui@0.3` as a worker gives it to an app: each call becomes one
//! message to Home. Nothing is decided here. [`crate::providers::screen`] is
//! the other end. These are the bindings of the earlier form of an app; those
//! of the present one are in [`super::handles`].

mod calls;

use elastos_frame_rules::v3 as own;
use wasmtime::component::Accessor;

use super::handles::{HasNames as _, Names as _, Texts as Names};
use super::v2::elastos::bus::types::{BusError, InvokeRequest};
use super::{ComponentState, HasSelf, Linker, V2Result};

wasmtime::component::bindgen!({
    path: ["../../wit/packages-earlier/core-0.1", "../../wit/packages-earlier/ui-0.3"],
    inline: "package elastos:larger; world app { include elastos:ui/app-screen@0.3.0; }",
    world: "elastos:larger/app",
    with: { "elastos:core/types": super::packages::elastos::core::types },
});

use elastos::ui::{desk, elements, files, home, media, pictures, screen, tasks, texts, types};

pub(super) type Access = Accessor<ComponentState, HasSelf<ComponentState>>;
/// An app of the earlier form holds a right as a text.
type Right = String;

pub(super) const PIN: &str = "elastos:ui@0.3";

/// Links the interface `name` of `elastos:ui@0.3` with the bindings in scope.
macro_rules! link_larger {
    ($linker:ident, $name:ident) => {
        link_larger!($linker, $name: types, elements, screen, texts, pictures, files, tasks, home, desk, media)
    };
    ($linker:ident, $name:ident: $($module:ident),*) => {
        match $name
            .strip_prefix("elastos:ui/")
            .and_then(|name| name.strip_suffix("@0.3.0"))
        {
            $(Some(stringify!($module)) => {
                $module::add_to_linker::<_, HasSelf<_>>($linker, |state| state)?;
                Ok(true)
            })*
            _ => Ok(false),
        }
    };
}
pub(super) use calls::larger_calls;
pub(super) use link_larger;

/// Links the one interface of this package that a component asked for.
pub(super) fn link(linker: &mut Linker<ComponentState>, name: &str) -> wasmtime::Result<bool> {
    link_larger!(linker, name)
}

fn name(_: &Access, right: Right) -> String {
    right
}

fn given(_: &mut ComponentState, right: String) -> Right {
    right
}

/// The request, and its params beside it.
fn plain(_: &Access, mut request: InvokeRequest) -> (InvokeRequest, Vec<u8>) {
    let params = std::mem::take(&mut request.params);
    (request, params)
}

/// This form does not say which screen an input was made on.
fn event(_: u64, event: own::Event, state: &mut ComponentState) -> screen::Event {
    screen::Event {
        window: event.window,
        press: event.press,
        what: happening(event.what, state),
    }
}

pub(super) fn refused(why: own::Refused) -> BusError {
    match why.why {
        own::Why::Denied => BusError::Denied(why.said),
        own::Why::NotFound => BusError::NotFound(why.said),
        own::Why::Invalid => BusError::Invalid(why.said),
        own::Why::Unavailable => BusError::Unavailable(why.said),
        own::Why::Timeout => BusError::Timeout(why.said),
        own::Why::Conflict => BusError::Conflict(why.said),
        own::Why::Internal => BusError::Internal(why.said),
    }
}

larger_calls!();
