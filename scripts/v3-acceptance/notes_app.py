"""The notes app that paths 4 and 13 publish: one note, saved by one version and shown by the next."""
import json

from app_interfaces import whole_interface
from v3home import edit_manifest

APP = "notes-demo"
NOTE = f"localhost://Users/self/.AppData/{APP}/note.txt"
SAVE, SHOW = ("write", {"content": "first note"}), ("read", {"max_bytes": 64})

# The first version saves a note. The second one shows the note it finds.
NOTES_APP = '''wit_bindgen::generate!({ path: "wit", world: "product-capsule-v2" });
use elastos::bus::types::{BusError, Event, InvokeRequest};
use elastos::bus::ui::{Block, Span};
struct Capsule;
async fn show(text: String) -> Result<(), BusError> {
    elastos::bus::ui::present(vec![Block::Paragraph(vec![Span::Plain(text)])]).await
}
impl exports::elastos::bus::lifecycle::Guest for Capsule {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        let asked = elastos::bus::capabilities::request(
            "NOTE".to_string(), vec!["ACTION".to_string()], "my note".to_string()).await;
        let text = match asked {
            Err(error) => format!("VERSION request refused: {error:?}"),
            Ok(grant) => match elastos::bus::providers::invoke(InvokeRequest {
                resource: "NOTE".to_string(), operation: "ACTION".to_string(),
                grant: Some(grant.id), params: br#"PARAMS"#.to_vec() }, None).await {
                Err(error) => format!("VERSION call refused: {error:?}"),
                Ok((status, body, trailer)) => {
                    let mut body = body.collect().await;
                    if "ACTION" == "write" && status.status == "ok" { body = b"Your note is saved.".to_vec(); }
                    match trailer.await {
                        Err(error) => format!("VERSION answer refused: {error:?}"),
                        Ok(()) => format!("VERSION ACTION {}: {}", status.status, String::from_utf8_lossy(&body)),
                    }
                }
            },
        };
        show(text).await?;
        while let Some(event) = events.next().await {
            if matches!(event, Event::StopRequested) { break; }
        }
        Ok(())
    }
}
export!(Capsule);
'''


def build(home, project, version, work):
    """One version of the app in a folder of its own. `work` is SAVE or SHOW."""
    action, params = work
    code = NOTES_APP
    for name, value in (("NOTE", NOTE), ("ACTION", action), ("PARAMS", json.dumps(params)), ("VERSION", version)):
        code = code.replace(name, value)
    (project / "src/lib.rs").write_text(code)
    whole_interface(project)
    edit_manifest(project, version=version, asks=[{"resource": NOTE, "actions": ["read", "write"]}])
    bundle = home.folder / f"{APP}-{version}"  # the build makes a new folder and never replaces one
    home.build_app(project, "--out", bundle)
    return bundle
