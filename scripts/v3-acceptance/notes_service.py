"""A service that Alice makes for other people's apps, and an app that uses it, for path 13.

The service is the starter of `elastos service init`. It also tries what its box must refuse, and says how that went.
"""
import json
import time

from app_interfaces import CORE_AND_SCREEN
from v3home import edit_manifest, one_line

SERVICE, READER = "shared-note", "note-reader"
LIST = "/api/apps/marketplace/capsules"

# It tries to read a file of the person's Home, to list the Home's folder and to reach a port of this computer.
TRY = '''            "recall" => {
                let opened = fs::read("FILE").is_ok() || fs::read_dir("FOLDER").is_ok();
                let reached = std::net::TcpStream::connect("127.0.0.1:PORT").is_ok();
                let secret = std::env::vars().any(|(_, value)| value.contains("elastos"));
                let mut text = fs::read_to_string(note).unwrap_or_default();
                text.push_str(&format!("; VERSION opened={opened} reached={reached} told={secret}"));
                Ok(Json::object([("text", Json::Text(text))]))
            }
'''
OPENED = "; {} opened=false reached=false told=false"

READER_APP = CORE_AND_SCREEN + '''use elastos::core::providers::InvokeRequest;
use elastos::core::types::BusError;
use elastos::ui::ui::{Block, Span};
use exports::elastos::core::lifecycle::Event;
struct Capsule;
async fn ask(operation: &str, action: &str, params: &str) -> String {
    let resource = format!("localhost://NAME/{operation}");
    let asked = elastos::core::handles::request(
        resource.clone(), vec![action.to_string()], "the note that your apps share".to_string()).await;
    let grant = match asked { Ok(grant) => grant, Err(error) => return format!("{operation} was not allowed: {error:?}") };
    let request = InvokeRequest {
        on: &grant, resource, operation: operation.to_string(), params: params.as_bytes().to_vec() };
    match elastos::core::providers::invoke(request, None).await {
        Err(error) => format!("{operation} was refused: {error:?}"),
        Ok((status, body, trailer)) => {
            let body = body.collect().await;
            match trailer.await {
                Err(error) => format!("{operation} was not answered: {error:?}"),
                Ok(()) => format!("{operation} {}: {}", status.status, String::from_utf8_lossy(&body)),
            }
        }
    }
}
impl exports::elastos::core::lifecycle::Guest for Capsule {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        let first = ask("remember", "write", r#"{"text":"a note for all"}"#).await;
        let second = ask("recall", "read", "{}").await;
        let text = format!("DONE {first} | {second}");
        elastos::ui::ui::present(vec![Block::Paragraph(vec![Span::Plain(text)])]).await?;
        while let Some(event) = events.next().await {
            if matches!(event, Event::StopRequested) { break; }
        }
        Ok(())
    }
}
export!(Capsule);
'''


def build_service(maker, version, victim):
    """One version of the service, built by its maker. `victim` is the Home it will run on. Before that Home has started
    once it has no port, and the maker's own, which runs on the same computer, is as closed to the service."""
    port = victim.port or maker.port
    assert port, "no Home has a port yet, so the service would try no address at all"
    project = maker.folder / SERVICE
    if not project.exists():
        maker.run("service", "init", SERVICE)
        (project / "main.rs.first").write_text((project / "src/main.rs").read_text())
    code = (project / "main.rs.first").read_text()
    start, end = code.index('            "recall" => {'), code.index("            _ => Err(")
    tries = TRY
    for name, value in (("FILE", victim.data / "config.toml"), ("FOLDER", victim.data), ("PORT", port),
                        ("VERSION", version)):
        tries = tries.replace(name, str(value))
    (project / "src/main.rs").write_text(code[:start] + tries + code[end:])
    words = json.loads((project / "service.json").read_text())
    words["version"] = version
    (project / "service.json").write_text(json.dumps(words))
    return json.loads(maker.run("service", "build", project, timeout=600).splitlines()[-1])


def build_reader(maker, name):
    """The app that uses the service of this name."""
    maker.run("capsule", "init", READER)
    project = maker.folder / READER
    (project / "src/lib.rs").write_text(READER_APP.replace("NAME", name))
    edit_manifest(project, version="0.1.0", asks=[{"resource": f"localhost://{name}/*", "actions": ["read", "write"]}])
    bundle = maker.folder / f"{READER}-0.1.0"
    maker.build_app(project, "--out", bundle)
    return bundle


def here(home, token):
    """The one service of another person on this Home, as Marketplace shows it, or nothing."""
    rows = home.app(LIST, token=token).json["services"]
    assert len(rows) <= 1, f"Marketplace shows {len(rows)} services: {rows}"
    return rows[0] if rows else None


def wait_for(home, token, **wanted):
    """Marketplace says this about the service, before long."""
    deadline = time.monotonic() + 60
    while True:
        row = here(home, token) or {}
        if all(row.get(key) == value for key, value in wanted.items()):
            return row
        assert time.monotonic() < deadline, f"the service never became {wanted}: {one_line(row)}"
        time.sleep(0.3)


def say_yes(home):
    """The owner reads the card for the service in Inbox and approves it with the passkey. The words of the card."""
    inbox = home.open_app("inbox")
    entries = home.app("/api/apps/inbox/summary", token=inbox).json["notifications"]["entries"]
    cards = [entry for entry in entries if entry["kind"] == "provider_install_request"]
    assert len(cards) == 1, f"Inbox shows {len(cards)} cards for a service"
    card = cards[0]
    assert card["created_at"] > 0, "the card for a service has no time, so Inbox shows it after everything else"
    refused = home.app("/api/apps/inbox/actions", {"action_id": card["action_ref"]["action_id"]}, token=inbox)
    assert refused.status != 200, "the service was approved without a passkey"
    step = home.step_up("provider.install.approve", card["request_binding"], app_token=inbox)
    done = home.app("/api/apps/inbox/actions",
                    {"action_id": card["action_ref"]["action_id"], "step_up_token": step}, token=inbox)
    assert done.status == 200, f"the owner's yes was not taken: {done}"
    return f'{card["title"]}\n{card["body"]}'
