//! The Homes that 2.1.0-rc.4 wrote, for the tests of this version.

// When these Homes were written. One of their pools is good for an hour only.
const WRITTEN_AT: u64 = 1_798_245_600;

// When the Homes of the 2.1.0-rc.5 candidate were written.
pub(crate) const RC5_WRITTEN_AT: u64 = 1_798_556_502;

thread_local! {
    static OPEN: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// The time at which a pool is read, while a test has such a Home open.
pub(crate) fn time_of_the_open_home() -> Option<u64> {
    OPEN.get()
}

impl Drop for HomeOf21 {
    fn drop(&mut self) {
        OPEN.set(None);
    }
}

/// What `HomeOf21::changed` says of a Home that is as it was.
pub(crate) const NOTHING: [std::path::PathBuf; 0] = [];

/// The files of a Home of ElastOS 2.1, as the code of 2.1.0-rc.4 wrote them.
/// `tests/fixtures/homes-of-2.1.0-rc.4.md` says how, and what each Home is.
pub(crate) struct HomeOf21 {
    _temp: tempfile::TempDir,
    pub(crate) dir: std::path::PathBuf,
}

impl HomeOf21 {
    pub(crate) fn open(name: &str) -> Self {
        let packed = &include_bytes!("../tests/fixtures/homes-of-2.1.0-rc.4.tar.gz")[..];
        Self::unpack(packed, name, WRITTEN_AT)
    }

    /// A Home of the 2.1.0-rc.5 candidate; `tests/fixtures/homes-of-2.1.0-rc.5.md`.
    pub(crate) fn open_rc5(name: &str) -> Self {
        let packed = &include_bytes!("../tests/fixtures/homes-of-2.1.0-rc.5.tar.gz")[..];
        Self::unpack(packed, name, RC5_WRITTEN_AT)
    }

    fn unpack(packed: &[u8], name: &str, written_at: u64) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let mut files = tar::Archive::new(flate2::read::GzDecoder::new(packed));
        files.unpack(&root).unwrap();
        let dir = root.join(name);
        assert!(dir.is_dir(), "no Home {name}");
        OPEN.set(Some(written_at));
        Self { _temp: temp, dir }
    }

    /// Every file with its bytes.
    pub(crate) fn files(&self) -> std::collections::BTreeMap<std::path::PathBuf, Vec<u8>> {
        let (mut files, mut folders) = (Default::default(), vec![self.dir.clone()]);
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                } else {
                    let name = path.strip_prefix(&self.dir).unwrap().to_owned();
                    std::collections::BTreeMap::insert(
                        &mut files,
                        name,
                        std::fs::read(path).unwrap(),
                    );
                }
            }
        }
        files
    }

    /// The files that came, went or have other bytes since `files` looked.
    pub(crate) fn changed(
        &self,
        before: &std::collections::BTreeMap<std::path::PathBuf, Vec<u8>>,
    ) -> Vec<std::path::PathBuf> {
        let after = self.files();
        let names: std::collections::BTreeSet<_> = before.keys().chain(after.keys()).collect();
        names
            .into_iter()
            .filter(|name| before.get(*name) != after.get(*name))
            .cloned()
            .collect()
    }

    /// The names in one folder of this Home, without lock files.
    pub(crate) fn names(&self, folder: &str) -> Vec<String> {
        let entries = std::fs::read_dir(self.dir.join(folder)).unwrap();
        let mut names: Vec<_> = entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| !name.ends_with(".lock"))
            .collect();
        names.sort();
        names
    }
}
