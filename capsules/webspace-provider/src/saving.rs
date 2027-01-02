//! How the tables of the Spaces are saved and read. The table with the objects
//! is written last. A save that fails can have reached the disk or not, so the
//! disk is read again before anybody is told what is there.

use super::*;

const DISK_FULL: &str = say!("webspace.the_disk_of_this_home_is_full");

impl ProviderState {
    pub(super) fn change(
        &mut self,
        failed: &str,
        work: impl FnOnce(&mut Self) -> Result<serde_json::Value, String>,
    ) -> Response {
        match work(self) {
            Ok(receipt) => ok(receipt),
            Err(err) if err == DISK_FULL => error("disk_full", err),
            Err(err) => error(failed, err),
        }
    }

    /// After a save that failed, shows what the next start will find. As long
    /// as that cannot be read, nothing is shown and nothing is changed.
    pub(super) fn read_again(&mut self) -> Result<(), String> {
        if self.unread {
            self.mounts = self.load_mounts()?;
            self.index_entries = self.load_indexes()?;
            self.heads = self.load_heads()?;
            self.objects = self.load_objects()?;
            self.adapters = self.load_adapters()?;
            self.unread = false;
        }
        Ok(())
    }

    pub(super) fn save_table(
        &mut self,
        path: Option<PathBuf>,
        table: &impl Serialize,
    ) -> Result<(), String> {
        self.unread = true;
        let path =
            path.ok_or("webspace-provider was not initialized with a persistent base_path")?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|err| not_saved(&path, &err))?;
        }
        let bytes = serde_json::to_vec_pretty(table)
            .map_err(|err| format!("failed to serialize {}: {err}", path.display()))?;
        durable_file::replace(&path, &bytes, None).map_err(|err| not_saved(&path, &err))?;
        self.unread = false;
        Ok(())
    }
}

/// Only a table that is not there is an empty one.
pub(super) fn read_table<T: serde::de::DeserializeOwned>(
    path: Option<PathBuf>,
) -> Result<Option<T>, String> {
    let Some(path) = path else {
        return Ok(None);
    };
    let failed = |err: &dyn std::fmt::Display| {
        format!("failed to read WebSpace table {}: {err}", path.display())
    };
    match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|err| failed(&err)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(failed(&err)),
    }
}

fn not_saved(path: &Path, err: &io::Error) -> String {
    match err.kind() {
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => DISK_FULL.to_string(),
        _ => format!("failed to save WebSpace table {}: {err}", path.display()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(answer: Response) -> String {
        match answer {
            Response::Error { code, .. } => code,
            _ => "done".to_string(),
        }
    }

    #[test]
    fn a_full_disk_is_told_as_one() {
        let mut state = ProviderState::default();
        let path = Path::new("objects.json");
        for (kind, told) in [
            (io::ErrorKind::StorageFull, "disk_full"),
            (io::ErrorKind::QuotaExceeded, "disk_full"),
            (io::ErrorKind::PermissionDenied, "write_failed"),
        ] {
            let refused = state.change("write_failed", |_| Err(not_saved(path, &kind.into())));
            assert_eq!(code(refused), told);
        }
    }

    /// Whichever step of the save fails, everybody who asks is shown what the
    /// next start finds. What did not reach the disk can be asked for again.
    #[test]
    fn a_change_that_was_not_saved_can_be_asked_for_again() {
        let place = |name: &str| format!("localhost://WebSpaces/Team/{name}");
        let write = |state: &mut ProviderState, name: &str| {
            let path = place(name);
            if let Some(refusal) = state.refusal_for_a_late_look(&path, true, None) {
                return refusal;
            }
            state.change("write_failed", |state| {
                state.write_handle(path, b"plan".to_vec(), false)
            })
        };
        let folder = |state: &mut ProviderState| {
            state.change("mkdir_failed", |state| {
                state.mkdir_handle(place("new"), false)
            })
        };
        let delete = |state: &mut ProviderState| {
            state.change("delete_failed", |state| {
                state.delete_handle(place("old"), false)
            })
        };
        let file = |state: &mut ProviderState| write(state, "new");
        type Change<'a> = &'a dyn Fn(&mut ProviderState) -> Response;
        let changes: [(Change, &[&str]); 3] = [
            (&file, &["new", "old"]),
            (&folder, &["new", "old"]),
            (&delete, &[]),
        ];
        let names = |state: &ProviderState| -> Vec<String> {
            state.objects.iter().map(|it| it.path.clone()).collect()
        };
        for (number, (change, wanted)) in changes.iter().enumerate() {
            // Only the last step of a save comes after the disk has the change.
            let (mut stops, mut on_the_disk) = (0, 0);
            loop {
                let name = format!("space-saving-{number}-{stops}-{}", std::process::id());
                let base = std::env::temp_dir().join(name);
                let _ = fs::remove_dir_all(&base);
                let start = || {
                    let mut state = ProviderState::default();
                    state
                        .configure(serde_json::json!({ "base_path": base.display().to_string() }))
                        .unwrap();
                    state
                };
                let mut state = start();
                state
                    .upsert_mount(
                        "Team".to_string(),
                        "local://team".to_string(),
                        None,
                        Some("local-materialized".to_string()),
                        None,
                        Some(false),
                        None,
                        None,
                        None,
                    )
                    .unwrap();
                assert_eq!(code(write(&mut state, "old")), "done");
                let stopped = durable_file::stop_after(stops, || change(&mut state)).is_none();
                if stopped {
                    state.read_again().unwrap();
                    let next = start();
                    let at = format!("change {number}, step {stops}");
                    assert_eq!(format!("{state:?}"), format!("{next:?}"), "{at}");
                    if names(&next) == ["old"] {
                        assert_eq!(code(change(&mut state)), "done", "{at}");
                    } else {
                        on_the_disk += 1;
                    }
                    assert_eq!(names(&state), *wanted, "{at}");
                    assert_eq!(names(&start()), *wanted, "{at}");
                }
                let _ = fs::remove_dir_all(&base);
                if !stopped {
                    break;
                }
                stops += 1;
                assert!(stops < 100, "the save never ends");
            }
            assert!(stops > 4, "a save has only {stops} steps");
            assert_eq!(on_the_disk, 1, "change {number}");
        }
    }
}
