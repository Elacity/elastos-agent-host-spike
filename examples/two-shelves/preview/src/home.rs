//! The invented shelves use the same comparisons and maker check as the app.
//! In preview the only outside call is to the part in the bundle.

use crate::app::{Desk, File, Happening, Right, Sent, Shelves};
use crate::maker::{Checked, Maker};
use elastos_capsule_os::parts::{Brought, Loader};
use elastos_capsule_os::{export_app, App, Block, Bus, Document, Event, HostError};

mod calls {
    wit_bindgen::generate!({
        path: ["wit/core-0.1", "wit/modules-0.1"],
        inline: "package my:parts; world calls { import elastos:modules/modules@0.1.0; }",
        world: "my:parts/calls",
        generate_all,
    });
    pub use elastos::core::types::BusError;
    pub use elastos::modules::modules::{inputs, instantiate};
}

use calls::BusError;
elastos_capsule_os::__same_error!(to_host_error, BusError, HostError);

struct Preview(Result<Shelves, String>);

impl Default for Preview {
    fn default() -> Self {
        let maker = include_str!("../from-the-maker/maker.json");
        let record = include_bytes!("../from-the-maker/record.json");
        Self(Maker::read(maker, record).map(Shelves::new))
    }
}

impl App for Preview {
    fn screen(&self) -> Result<Document, String> {
        let screen = self.0.as_ref().map_err(Clone::clone)?.screen()?;
        let mut page = Document::new();
        for block in screen.blocks() {
            if !matches!(block, Block::Button(button) if button.0 == "open") {
                page.push(block.clone())?;
            }
        }
        Ok(page)
    }

    async fn on_event<B: Bus>(&mut self, event: Event, _: &mut B) -> Result<(), HostError> {
        let action = match event {
            Event::Pressed(id) if matches!(id.as_str(), "invented" | "back" | "more") => {
                Happening::Pressed(id)
            }
            Event::ToggleChanged { action, on } if action == "compare" => {
                Happening::Switched { action, on }
            }
            _ => return Ok(()),
        };
        if let Ok(shelves) = &mut self.0 {
            shelves.on_happening(action, &mut Samples).await;
        }
        Ok(())
    }
}

struct Samples;

impl Desk for Samples {
    fn holds(&self, _: Right) -> bool {
        false
    }

    async fn ask(&mut self, _: Right) -> Result<(), HostError> {
        Err(HostError::Denied(String::new()))
    }

    async fn show(&mut self, _: &Document) -> Result<(), HostError> {
        Err(HostError::Unavailable(String::new()))
    }

    async fn read(&mut self, _: &str) -> Result<File, HostError> {
        Err(HostError::Denied(String::new()))
    }

    async fn write(&mut self, _: &str, _: &str, _: Option<&str>) -> Result<String, HostError> {
        Err(HostError::Denied(String::new()))
    }

    async fn send(&mut self, _: &str, _: &str) -> Sent {
        Sent::Not(String::new())
    }

    fn module(&mut self, name: &str) -> Result<Vec<u8>, HostError> {
        Loader::default().part(name, || {
            let own = calls::inputs().map_err(to_host_error)?;
            let files = own.dependencies.into_iter();
            Ok(Brought {
                program: own.root,
                files: files.map(|file| (file.name, file.bytes)).collect(),
                makers: own.trusted_creators,
            })
        })
    }

    async fn run(
        &mut self,
        name: &str,
        module: &Checked,
        input: &[u8],
    ) -> Result<Vec<u8>, HostError> {
        calls::instantiate(name.into(), module.bytes().into(), input.into())
            .await
            .map_err(to_host_error)
    }
}

export_app!(Preview);
