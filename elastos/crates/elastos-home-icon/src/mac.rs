//! The sign in the menu bar of a Mac, and what the Mac tells an app: that its
//! icon was opened again, and that the person signs out.

use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::OnceLock;
use std::time::Duration;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, ProtocolObject};
use objc2::{define_class, msg_send, sel, AnyThread, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate,
    NSApplicationTerminateReply, NSImage, NSMenu, NSMenuItem, NSStatusBar, NSStatusItem,
};
use objc2_foundation::{NSData, NSObjectProtocol, NSSize, NSString};

use crate::engine::{Ask, Board, Event};
use crate::menu::{self, Item, Sign};

/// One picture for each state, black with a clear ground: the menu bar gives
/// it the colour that fits. Drawn for a screen of twice the resolution.
const SIGNS: [&[u8]; 3] = [
    include_bytes!("../pictures/bar-running.png"),
    include_bytes!("../pictures/bar-stopped.png"),
    include_bytes!("../pictures/bar-look.png"),
];
const POINTS: f64 = 18.0;

static EVENTS: OnceLock<(Sender<Event>, Board)> = OnceLock::new();
/// The Mac asked this program to end, and waits for its answer.
static WAITS: AtomicBool = AtomicBool::new(false);

thread_local! {
    static SHOWN: RefCell<Option<(Retained<NSStatusItem>, Retained<Helper>)>> =
        const { RefCell::new(None) };
}

fn ask(ask: Ask) {
    if let Some((events, _)) = EVENTS.get() {
        let _ = events.send(Event::Ask(ask));
    }
}

define_class!(
    // SAFETY: NSObject has no rules for its subclasses, and this one has no
    // `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ElastosHomeIconHelper"]
    struct Helper;

    // SAFETY: the protocol has no rules of its own.
    unsafe impl NSObjectProtocol for Helper {}

    // SAFETY: the methods have the types that the protocol asks for.
    unsafe impl NSApplicationDelegate for Helper {
        /// Sign-out, a restart of the Mac, or "Quit" from outside. Home puts
        /// everything away first; then `ends` or `stays` gives the answer.
        #[unsafe(method(applicationShouldTerminate:))]
        fn should_end(&self, _app: &NSApplication) -> NSApplicationTerminateReply {
            WAITS.store(true, Ordering::SeqCst);
            ask(Ask::Quit);
            NSApplicationTerminateReply::TerminateLater
        }

        /// The icon was opened while this program runs already.
        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn opened_again(&self, _app: &NSApplication, _windows: bool) -> bool {
            ask(Ask::Open);
            false
        }
    }

    impl Helper {
        #[unsafe(method(pressed:))]
        fn pressed(&self, item: &NSMenuItem) {
            if let Some((_, board)) = EVENTS.get() {
                let number = i32::try_from(item.tag()).unwrap_or(0);
                if let Some(wanted) = menu::pressed(&board.now().0, number) {
                    ask(wanted);
                }
            }
        }
    }
);

impl Helper {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: `init` of NSObject takes nothing and gives the object back.
        unsafe { msg_send![super(this), init] }
    }
}

#[repr(C)]
struct Queue {
    _hidden: [u8; 0],
}

extern "C" {
    #[link_name = "_dispatch_main_q"]
    static MAIN: Queue;
    fn dispatch_async_f(
        queue: *const Queue,
        context: *mut c_void,
        work: extern "C" fn(*mut c_void),
    );
}

fn on_main(work: extern "C" fn(*mut c_void)) {
    // SAFETY: the main queue lives as long as the program, and the work takes
    // no context.
    unsafe { dispatch_async_f(&raw const MAIN, std::ptr::null_mut(), work) };
}

extern "C" fn draw_on_main(_: *mut c_void) {
    if let Some(mtm) = MainThreadMarker::new() {
        draw(mtm);
    }
}

fn answer(ends: bool) {
    if let Some(mtm) = MainThreadMarker::new() {
        if WAITS.swap(false, Ordering::SeqCst) {
            NSApplication::sharedApplication(mtm).replyToApplicationShouldTerminate(ends);
        }
    }
}

extern "C" fn answer_ends(_: *mut c_void) {
    answer(true);
}

extern "C" fn answer_stays(_: *mut c_void) {
    answer(false);
}

/// This program's work is done. The Mac ends it when it waits for that, so
/// that the sign-out goes on.
pub fn ends() {
    if WAITS.load(Ordering::SeqCst) {
        on_main(answer_ends);
    } else {
        std::process::exit(0);
    }
}

/// Home did not stop or was not removed, so this program stays: a sign-out ends
/// here instead of waiting for it.
pub fn stays() {
    on_main(answer_stays);
}

/// Runs the menu bar on this, the main thread, for the life of the program.
pub fn show(board: Board, events: Sender<Event>) -> ! {
    let mtm = MainThreadMarker::new().expect("the menu bar needs the main thread");
    let _ = EVENTS.set((events, board.clone()));
    let app = NSApplication::sharedApplication(mtm);
    // In the menu bar only: no window, and no place in the Dock.
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let helper = Helper::new(mtm);
    app.setDelegate(Some(ProtocolObject::from_ref(&*helper)));
    const FITS: f64 = -1.0;
    let item = NSStatusBar::systemStatusBar().statusItemWithLength(FITS);
    SHOWN.with_borrow_mut(|shown| *shown = Some((item, helper)));
    draw(mtm);
    std::thread::spawn(move || {
        let mut seen = 0;
        loop {
            let (_, count) = board.after(seen, Duration::from_secs(3600));
            if count != seen {
                seen = count;
                on_main(draw_on_main);
            }
        }
    });
    app.run();
    // `run` comes back only when the program was told to end.
    std::process::exit(0)
}

fn draw(mtm: MainThreadMarker) {
    let Some((_, board)) = EVENTS.get() else {
        return;
    };
    let (view, _) = board.now();
    SHOWN.with_borrow(|shown| {
        let Some((sign, helper)) = shown else { return };
        let says = NSString::from_str(&menu::says(&view));
        if let Some(button) = sign.button(mtm) {
            let picture = SIGNS[match menu::sign(view.phase) {
                Sign::Running => 0,
                Sign::Stopped => 1,
                Sign::Look => 2,
            }];
            let data = NSData::with_bytes(picture);
            if let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) {
                image.setSize(NSSize::new(POINTS, POINTS));
                image.setTemplate(true);
                image.setAccessibilityDescription(Some(&says));
                button.setImage(Some(&image));
            }
            button.setToolTip(Some(&says));
        }
        sign.setMenu(Some(&build(&menu::items(&view), helper, mtm)));
    });
}

fn build(items: &[Item], helper: &Helper, mtm: MainThreadMarker) -> Retained<NSMenu> {
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    let none = NSString::new();
    for item in items {
        let drawn = match item {
            Item::Line => NSMenuItem::separatorItem(mtm),
            Item::Says(says) => {
                let title = NSString::from_str(says);
                let alloc = NSMenuItem::alloc(mtm);
                // SAFETY: no selector.
                let drawn = unsafe {
                    NSMenuItem::initWithTitle_action_keyEquivalent(alloc, &title, None, &none)
                };
                drawn.setEnabled(false);
                drawn
            }
            Item::Does { name, ask, on } => {
                let title = NSString::from_str(name);
                let alloc = NSMenuItem::alloc(mtm);
                let target: &AnyObject = helper;
                // SAFETY: `helper` has this method and lives as long as the menu bar.
                let drawn = unsafe {
                    let drawn = NSMenuItem::initWithTitle_action_keyEquivalent(
                        alloc,
                        &title,
                        Some(sel!(pressed:)),
                        &none,
                    );
                    drawn.setTarget(Some(target));
                    drawn
                };
                drawn.setTag(menu::number(ask) as isize);
                drawn.setState(isize::from(*on == Some(true)));
                drawn
            }
        };
        menu.addItem(&drawn);
    }
    menu
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::View;

    /// AppKit accepts the menu and the pictures. Drawing them needs a person's
    /// session, so the test only builds what `draw` hands over.
    #[test]
    fn the_pictures_are_square_and_can_be_read() {
        for picture in SIGNS {
            let image = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(picture));
            let size = image.expect("the picture cannot be read").size();
            assert!(
                size.width == size.height && size.width >= 2.0 * POINTS,
                "{size:?}"
            );
        }
        assert!(menu::items(&View::new()).len() > 2);
    }
}
