//! The sign in the tray of a Linux desktop: a StatusNotifierItem and its menu,
//! as KDE, Ubuntu's GNOME, XFCE, Cinnamon and others show it. On a desktop
//! without a tray everything stays in the icon's own menu and on the page.

use std::io::{self, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::dbus::{self, names, text, Kind, Message, Value};
use crate::engine::{Ask, Board, Event, View};
use crate::menu::{self, Item, Sign};
use crate::place::{write_whole, Place, ID, NAME};

const BUS: &str = "org.freedesktop.DBus";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const ITEM: &str = "org.kde.StatusNotifierItem";
const ITEM_PATH: &str = "/StatusNotifierItem";
const MENU: &str = "com.canonical.dbusmenu";
const MENU_PATH: &str = "/MenuBar";

const SIGNS: [(&str, &[u8]); 3] = [
    (
        "elastos-home-running",
        include_bytes!("../pictures/sign-running.svg"),
    ),
    (
        "elastos-home-stopped",
        include_bytes!("../pictures/sign-stopped.svg"),
    ),
    (
        "elastos-home-look",
        include_bytes!("../pictures/sign-look.svg"),
    ),
];

struct Tray {
    out: Mutex<(UnixStream, u32)>,
    board: Board,
    events: Sender<Event>,
    pictures: String,
}

/// Shows the sign until the session ends. Without a session there is no tray.
pub fn show(place: &Place, board: Board, events: Sender<Event>) -> io::Result<()> {
    serve(dbus::connect()?, place, board, events)
}

fn serve(stream: UnixStream, place: &Place, board: Board, events: Sender<Event>) -> io::Result<()> {
    let pictures = place.own.join("signs");
    for (name, picture) in SIGNS {
        write_whole(&pictures.join(format!("{name}.svg")), picture, 0o644)?;
    }
    let from = stream.try_clone()?;
    let tray = Arc::new(Tray {
        out: Mutex::new((stream, 0)),
        board,
        events,
        pictures: pictures.to_string_lossy().into_owned(),
    });
    let ask = |member: &str, body| Message::call(BUS, "/org/freedesktop/DBus", BUS, member, body);
    tray.send(ask("Hello", vec![]))?;
    // The tray can come later than this program, or start again.
    let rule = format!(
        "type='signal',sender='{BUS}',interface='{BUS}',member='NameOwnerChanged',arg0='{WATCHER}'"
    );
    tray.send(ask("AddMatch", vec![text(rule)]))?;
    tray.register()?;
    let changes = tray.clone();
    std::thread::spawn(move || changes.follow());
    let mut from = BufReader::new(from);
    loop {
        let message = Message::read(&mut from)?;
        match message.kind {
            Kind::Signal if came(&message) => tray.register()?,
            Kind::Call => {
                let answer = match tray.called(&message) {
                    Some(body) => message.answer(body),
                    None => message.refuse(),
                };
                if !message.quiet {
                    tray.send(answer)?;
                }
            }
            _ => {}
        }
    }
}

/// The tray itself has come, or has come back.
fn came(message: &Message) -> bool {
    let owner = message.body.get(2).and_then(Value::as_text);
    message.member == "NameOwnerChanged" && owner.is_some_and(|new| !new.is_empty())
}

impl Tray {
    fn send(&self, mut message: Message) -> io::Result<()> {
        let mut out = self.out.lock().unwrap_or_else(|error| error.into_inner());
        out.1 += 1;
        message.serial = out.1;
        out.0.write_all(&message.bytes())
    }

    fn register(&self) -> io::Result<()> {
        // Its own path: the tray then finds this program by its connection.
        let body = vec![text(ITEM_PATH)];
        self.send(Message::call(
            WATCHER,
            "/StatusNotifierWatcher",
            WATCHER,
            "RegisterStatusNotifierItem",
            body,
        ))
    }

    fn follow(&self) {
        let mut seen = 0;
        loop {
            let (_, count) = self.board.after(seen, Duration::from_secs(3600));
            if count == seen {
                continue;
            }
            seen = count;
            let menu = vec![Value::Uint(count as u32), Value::Int(0)];
            let news = [
                Message::signal(ITEM_PATH, ITEM, "NewIcon", vec![]),
                Message::signal(ITEM_PATH, ITEM, "NewToolTip", vec![]),
                Message::signal(MENU_PATH, MENU, "LayoutUpdated", menu),
            ];
            if news.into_iter().any(|message| self.send(message).is_err()) {
                return;
            }
        }
    }

    fn press(&self, view: &View, id: i32) {
        if let Some(ask) = menu::pressed(view, id) {
            let _ = self.events.send(Event::Ask(ask));
        }
    }

    /// The answer to one question of the desktop, or `None`.
    fn called(&self, message: &Message) -> Option<Vec<Value>> {
        let (view, count) = self.board.now();
        let body = &message.body;
        match (message.interface.as_str(), message.member.as_str()) {
            ("org.freedesktop.DBus.Peer", "Ping") => Some(vec![]),
            ("org.freedesktop.DBus.Introspectable", "Introspect") => {
                Some(vec![text(describe(&message.path)?)])
            }
            (PROPERTIES, "GetAll") => match body.first()?.as_text()? {
                ITEM => Some(vec![names(item_properties(&view, &self.pictures))]),
                MENU => Some(vec![names(menu_properties())]),
                _ => None,
            },
            (PROPERTIES, "Get") => {
                let all = match body.first()?.as_text()? {
                    ITEM => item_properties(&view, &self.pictures),
                    MENU => menu_properties(),
                    _ => return None,
                };
                let wanted = body.get(1)?.as_text()?;
                let (_, value) = all.into_iter().find(|(name, _)| *name == wanted)?;
                Some(vec![Value::Any(Box::new(value))])
            }
            (ITEM, "Activate") => {
                let _ = self.events.send(Event::Ask(Ask::Open));
                Some(vec![])
            }
            (ITEM, "SecondaryActivate" | "ContextMenu" | "Scroll") => Some(vec![]),
            (MENU, "GetLayout") => {
                let parent = int(body.first()?)?;
                let layout = if parent == 0 {
                    let all = menu::items(&view).into_iter().enumerate();
                    let all = all.map(|(at, item)| Value::Any(Box::new(entry(at, &item, vec![]))));
                    Value::Group(vec![
                        Value::Int(0),
                        names(vec![("children-display", text("submenu"))]),
                        Value::List("v".into(), all.collect()),
                    ])
                } else {
                    find(&view, parent)?
                };
                Some(vec![Value::Uint(count as u32), layout])
            }
            (MENU, "GetGroupProperties") => {
                let Value::List(_, wanted) = body.first()? else {
                    return None;
                };
                let wanted: Vec<_> = wanted.iter().filter_map(int).collect();
                let all = menu::items(&view)
                    .into_iter()
                    .enumerate()
                    .filter_map(|(at, item)| {
                        let id = id_of(at, &item);
                        (wanted.is_empty() || wanted.contains(&id))
                            .then(|| Value::Group(vec![Value::Int(id), properties(&item)]))
                    });
                Some(vec![Value::List("(ia{sv})".into(), all.collect())])
            }
            (MENU, "GetProperty") => {
                let Value::Group(entry) = find(&view, int(body.first()?)?)? else {
                    return None;
                };
                let Value::List(_, all) = entry.get(1)? else {
                    return None;
                };
                all.iter().find_map(|pair| match pair {
                    Value::Pair(name, value) if name.as_text() == body.get(1)?.as_text() => {
                        Some(vec![(**value).clone()])
                    }
                    _ => None,
                })
            }
            (MENU, "Event") => {
                if body.get(1)?.as_text()? == "clicked" {
                    self.press(&view, int(body.first()?)?);
                }
                Some(vec![])
            }
            (MENU, "EventGroup") => {
                let Value::List(_, all) = body.first()? else {
                    return None;
                };
                for event in all {
                    let Value::Group(event) = event else {
                        return None;
                    };
                    if event.get(1)?.as_text()? == "clicked" {
                        self.press(&view, int(event.first()?)?);
                    }
                }
                Some(vec![Value::List("i".into(), vec![])])
            }
            (MENU, "AboutToShow") => Some(vec![Value::Bool(false)]),
            (MENU, "AboutToShowGroup") => {
                let none = Value::List("i".into(), vec![]);
                Some(vec![none.clone(), none])
            }
            _ => None,
        }
    }
}

fn int(value: &Value) -> Option<i32> {
    match value {
        Value::Int(value) => Some(*value),
        _ => None,
    }
}

fn id_of(at: usize, item: &Item) -> i32 {
    match item {
        Item::Does { ask, .. } => menu::number(ask),
        _ => 100 + at as i32,
    }
}

fn properties(item: &Item) -> Value {
    names(match item {
        Item::Line => vec![("type", text("separator"))],
        Item::Says(says) => vec![
            ("label", text(says.as_str())),
            ("enabled", Value::Bool(false)),
        ],
        Item::Does { name, on, .. } => {
            let mut all = vec![("label", text(*name))];
            if let Some(on) = on {
                all.push(("toggle-type", text("checkmark")));
                all.push(("toggle-state", Value::Int(i32::from(*on))));
            }
            all
        }
    })
}

fn entry(at: usize, item: &Item, below: Vec<Value>) -> Value {
    let below = Value::List("v".into(), below);
    Value::Group(vec![Value::Int(id_of(at, item)), properties(item), below])
}

fn find(view: &View, id: i32) -> Option<Value> {
    let all = menu::items(view).into_iter().enumerate();
    all.map(|(at, item)| (id_of(at, &item), entry(at, &item, vec![])))
        .find_map(|(found, entry)| (found == id).then_some(entry))
}

fn item_properties(view: &View, pictures: &str) -> Vec<(&'static str, Value)> {
    let picture = SIGNS[match menu::sign(view.phase) {
        Sign::Running => 0,
        Sign::Stopped => 1,
        Sign::Look => 2,
    }]
    .0;
    let no_picture = || Value::List("(iiay)".into(), vec![]);
    let tip = vec![text(""), no_picture(), text(menu::says(view)), text("")];
    vec![
        ("Category", text("ApplicationStatus")),
        ("Id", text(ID)),
        ("Title", text(NAME)),
        ("Status", text("Active")),
        ("WindowId", Value::Int(0)),
        ("IconName", text(picture)),
        ("IconThemePath", text(pictures)),
        ("IconPixmap", no_picture()),
        ("OverlayIconName", text("")),
        ("OverlayIconPixmap", no_picture()),
        ("AttentionIconName", text("")),
        ("AttentionIconPixmap", no_picture()),
        ("AttentionMovieName", text("")),
        ("ToolTip", Value::Group(tip)),
        ("ItemIsMenu", Value::Bool(false)),
        ("Menu", Value::Path(MENU_PATH.into())),
    ]
}

fn menu_properties() -> Vec<(&'static str, Value)> {
    vec![
        ("Version", Value::Uint(3)),
        ("TextDirection", text("ltr")),
        ("Status", text("normal")),
        ("IconThemePath", Value::List("s".into(), vec![])),
    ]
}

/// What a desktop can ask here, in the words of the standard.
fn describe(path: &str) -> Option<String> {
    let method = |name: &str, takes: &[&str], gives: &[&str]| {
        let all = |way, kinds: &[&str]| {
            let one = |kind: &&str| format!("<arg type=\"{kind}\" direction=\"{way}\"/>");
            kinds.iter().map(one).collect::<String>()
        };
        format!(
            "<method name=\"{name}\">{}{}</method>",
            all("in", takes),
            all("out", gives)
        )
    };
    let signal = |name: &str, gives: &[&str]| {
        let all: String = gives
            .iter()
            .map(|kind| format!("<arg type=\"{kind}\"/>"))
            .collect();
        format!("<signal name=\"{name}\">{all}</signal>")
    };
    let of = |all: Vec<(&'static str, Value)>| {
        let one = |(name, value): (&str, Value)| {
            let kind = value.kind();
            format!("<property name=\"{name}\" type=\"{kind}\" access=\"read\"/>")
        };
        all.into_iter().map(one).collect::<String>()
    };
    let inside = match path {
        "/" => {
            return Some(
                "<node><node name=\"StatusNotifierItem\"/><node name=\"MenuBar\"/></node>".into(),
            )
        }
        ITEM_PATH => [
            method("Activate", &["i", "i"], &[]),
            method("SecondaryActivate", &["i", "i"], &[]),
            method("ContextMenu", &["i", "i"], &[]),
            method("Scroll", &["i", "s"], &[]),
            signal("NewIcon", &[]),
            signal("NewToolTip", &[]),
            of(item_properties(&View::new(), "")),
        ]
        .concat(),
        MENU_PATH => [
            method("GetLayout", &["i", "i", "as"], &["u", "(ia{sv}av)"]),
            method("GetGroupProperties", &["ai", "as"], &["a(ia{sv})"]),
            method("GetProperty", &["i", "s"], &["v"]),
            method("Event", &["i", "s", "v", "u"], &[]),
            method("EventGroup", &["a(isvu)"], &["ai"]),
            method("AboutToShow", &["i"], &["b"]),
            method("AboutToShowGroup", &["ai"], &["ai", "ai"]),
            signal("LayoutUpdated", &["u", "i"]),
            of(menu_properties()),
        ]
        .concat(),
        _ => return None,
    };
    let interface = if path == ITEM_PATH { ITEM } else { MENU };
    Some(format!(
        "<!DOCTYPE node PUBLIC \"-//freedesktop//DTD D-BUS Object Introspection 1.0//EN\" \"http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd\"><node><interface name=\"{interface}\">{inside}</interface></node>"
    ))
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::words::Phase;
    use std::io::{BufRead, Read};
    use std::process::{Child, Command, Stdio};
    use std::sync::mpsc::{channel, Receiver};

    /// A real session bus, only for this test.
    struct Session(Child, String);

    impl Session {
        fn new() -> Self {
            let mut child = Command::new("dbus-daemon")
                .args(["--session", "--nofork", "--print-address"])
                .stdout(Stdio::piped())
                .spawn()
                .expect("this test needs dbus-daemon");
            let mut address = String::new();
            BufReader::new(child.stdout.take().unwrap())
                .read_line(&mut address)
                .unwrap();
            Self(child, address.trim().to_owned())
        }
    }

    impl Drop for Session {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// The desktop's side: its tray, written with the same messages.
    struct Desktop {
        stream: UnixStream,
        serial: u32,
        icon: String,
    }

    impl Desktop {
        fn say(&mut self, mut message: Message) -> u32 {
            self.serial += 1;
            message.serial = self.serial;
            self.stream.write_all(&message.bytes()).unwrap();
            self.serial
        }

        fn next(&mut self, wanted: impl Fn(&Message) -> bool) -> Message {
            loop {
                let message = Message::read(&mut (&self.stream).take(1 << 22)).unwrap();
                if wanted(&message) {
                    return message;
                }
            }
        }

        fn ask(&mut self, path: &str, interface: &str, member: &str, body: Vec<Value>) -> Message {
            let icon = self.icon.clone();
            let serial = self.say(Message::call(&icon, path, interface, member, body));
            self.next(|message| message.answers == serial)
        }

        /// The labels of the menu, with their numbers.
        fn menu(&mut self) -> Vec<(i32, String)> {
            let body = vec![
                Value::Int(0),
                Value::Int(-1),
                Value::List("s".into(), vec![]),
            ];
            let answer = self.ask(MENU_PATH, MENU, "GetLayout", body);
            let Value::Group(root) = &answer.body[1] else {
                panic!("{answer:?}")
            };
            let Value::List(_, all) = &root[2] else {
                panic!("{root:?}")
            };
            all.iter()
                .map(|one| {
                    let Value::Any(one) = one else {
                        panic!("{one:?}")
                    };
                    let Value::Group(one) = &**one else {
                        panic!("{one:?}")
                    };
                    let Value::List(_, all) = &one[1] else {
                        panic!("{one:?}")
                    };
                    let label = all.iter().find_map(|pair| match pair {
                        Value::Pair(name, value) if name.as_text() == Some("label") => {
                            match &**value {
                                Value::Any(value) => value.as_text().map(str::to_owned),
                                _ => None,
                            }
                        }
                        _ => None,
                    });
                    (int(&one[0]).unwrap(), label.unwrap_or_default())
                })
                .collect()
        }
    }

    fn shown(phase: Phase) -> View {
        let mut view = View::new();
        view.phase = phase;
        view.title = crate::words::of_phase(phase)[0].into();
        view
    }

    fn pressed(taken: &Receiver<Event>) -> Ask {
        match taken.recv_timeout(Duration::from_secs(20)).unwrap() {
            Event::Ask(ask) => ask,
            _ => panic!("not a press"),
        }
    }

    #[test]
    fn a_desktop_shows_the_sign_its_menu_and_every_change() {
        let session = Session::new();
        let root = tempfile::tempdir().unwrap();
        let place = Place::under(
            root.path().to_path_buf(),
            |_| None,
            root.path().join("icon"),
        );
        let (events, taken) = channel();
        let board = Board::default();
        board.show(shown(Phase::Running));
        let stream = dbus::connect_to(&session.1).unwrap();
        let (its_place, its_board) = (place.clone(), board.clone());
        std::thread::spawn(move || serve(stream, &its_place, its_board, events));

        // The tray comes later than the icon, as at sign-in.
        let stream = dbus::connect_to(&session.1).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        let mut desktop = Desktop {
            stream,
            serial: 0,
            icon: String::new(),
        };
        let bus =
            |member: &str, body| Message::call(BUS, "/org/freedesktop/DBus", BUS, member, body);
        desktop.say(bus("Hello", vec![]));
        desktop.say(bus("AddMatch", vec![text("type='signal'")]));
        desktop.say(bus("RequestName", vec![text(WATCHER), Value::Uint(0)]));
        let call = desktop.next(|message| message.member == "RegisterStatusNotifierItem");
        assert_eq!(call.body, [text(ITEM_PATH)]);
        desktop.icon = call.from.clone();
        desktop.say(call.answer(vec![]));

        let answer = desktop.ask(ITEM_PATH, PROPERTIES, "GetAll", vec![text(ITEM)]);
        let all = format!("{:?}", answer.body);
        assert!(
            all.contains("elastos-home-running") && all.contains("Home is running"),
            "{all}"
        );
        assert!(place.own.join("signs/elastos-home-running.svg").exists());
        let menu = desktop.menu();
        assert_eq!(menu[0].1, "Home is running");
        let stop = menu
            .iter()
            .find(|(_, label)| label == "Stop Home")
            .unwrap()
            .0;
        let click = |id| {
            let nothing = Value::Any(Box::new(Value::Int(0)));
            vec![Value::Int(id), text("clicked"), nothing, Value::Uint(0)]
        };
        desktop.ask(MENU_PATH, MENU, "Event", click(stop));
        assert_eq!(pressed(&taken), Ask::Stop);

        board.show(shown(Phase::Stopped));
        desktop.next(|message| message.member == "NewIcon" && message.from == call.from);
        desktop.next(|message| message.member == "LayoutUpdated");
        assert!(desktop
            .menu()
            .iter()
            .any(|(_, label)| label == "Start Home"));
        // The old number is gone with its line.
        desktop.ask(MENU_PATH, MENU, "Event", click(stop));
        desktop.ask(
            ITEM_PATH,
            ITEM,
            "Activate",
            vec![Value::Int(0), Value::Int(0)],
        );
        assert_eq!(pressed(&taken), Ask::Open);
        let answer = desktop.ask(
            ITEM_PATH,
            PROPERTIES,
            "Get",
            vec![text(ITEM), text("IconName")],
        );
        assert_eq!(
            answer.body,
            [Value::Any(Box::new(text("elastos-home-stopped")))]
        );
        for path in ["/", ITEM_PATH, MENU_PATH] {
            let named = "org.freedesktop.DBus.Introspectable";
            assert_eq!(
                desktop.ask(path, named, "Introspect", vec![]).kind,
                Kind::Answer
            );
        }
        assert_eq!(desktop.ask("/x", "a.b", "C", vec![]).kind, Kind::Refusal);
    }
}
