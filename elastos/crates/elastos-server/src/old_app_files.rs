//! What a person's own apps saved in version 2.0.2 opens in this version.
//!
//! 2.0.2 ran such an app in Home itself or under `elastos serve`, and it wrote to
//! the folders of Home. Now every installed app runs in a Runtime with a data
//! folder of its own, and the place for what it saves belongs to its publisher
//! and its name. So nothing that 2.0.2 saved lies where the app looks. Here it
//! gets there, in the two moments in which the app asks for the right to use it:
//!
//! - **the same address**, such as `localhost://AppCapsules/my-notes/*`. The yes of
//!   the owner of this Home names it. Home then moves the files of that address
//!   into the apps' Runtime, before the app hears the yes;
//! - **the app's own folder**. 2.0.2 knew no publishers, and any app can have this
//!   name. So Home first asks the person whether the files that an app of this name
//!   saved go to this one. The app waits, so it never starts anew beside them.
//!
//! A file is written and read back at its new place before the old one goes. A stop
//! at any moment leaves it at one of the two, and the next time goes on. Nothing is
//! ever replaced: another file of that name stays, and the old one stands beside it.
//! What cannot be opened stays where it is. While the update can still go back,
//! nothing moves.
#[cfg(not(unix))]
use crate::{app_data::AppData, resource_bridge::*};
#[cfg(not(unix))]
use elastos_compute::providers::ComponentProvider;

#[cfg(unix)]
mod files;
#[cfg(unix)]
pub(crate) use files::answer;

/// What the card in Inbox asks for. It names no end of the right: the files are
/// the app's own afterwards.
pub(crate) const PLACE: &str = say!("server.the_files_that_an_app_with_this_name_saved");

/// What the person has to know before they say yes. The Inbox page knows both
/// sentences as Home's own words.
pub(crate) const YOURS: &str = say!("server.allow_it_only_if_that_was_this_app");

/// No version of ElastOS before this one ran here.
#[cfg(not(unix))]
pub(crate) async fn answer(
    line: &str,
    ctx: BridgeContext,
    component: Option<&ComponentProvider>,
    _app: Option<AppData>,
) -> anyhow::Result<serde_json::Value> {
    handle_component_resource_request_with_launch(line, ctx, component).await
}
