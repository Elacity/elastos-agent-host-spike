//! A camera of this computer. Its pictures are the files of one folder, a new
//! one every four seconds. In place of files a real camera could stand here,
//! and nothing else would change.

use cameras_kit::png::Image;
use cameras_kit::{camera, clock, folder, picture, Entry, Part, Portrait, Source};

struct Shelf;

impl Part for Shelf {
    fn describe() -> Portrait {
        Portrait {
            name: "Folder camera".into(),
            about: "Shows the PNG files of one folder of this computer, one after the other."
                .into(),
            source: Source::ThisComputer,
            abilities: vec![camera()],
        }
    }

    fn act(_: String, _: String, _: Vec<Entry>) -> Result<Vec<Entry>, String> {
        let names: Vec<_> = folder::names()
            .into_iter()
            .filter(|name| name.ends_with(".png"))
            .collect();
        let turn = clock::now() / 4000;
        let name = names
            .get(turn as usize % names.len().max(1))
            .ok_or("the folder has no PNG file")?;
        let bytes = folder::read(name).ok_or("a file could not be read")?;
        let image = Image::read(&bytes).ok_or("a file is no picture that this camera can read")?;
        Ok(picture(&image))
    }
}

cameras_kit::export_program!(Shelf);
