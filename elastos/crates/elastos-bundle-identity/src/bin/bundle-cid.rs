//! Print the release folder CID using the Runtime's bundle walk.
//!
//! Entry, depth and path limits match `BUNDLE_WALK_BUDGET` in the server.
//! Exit 2 selects archive identity for the Runtime byte and leaf refusals.
use elastos_bundle_identity::{folder_cid_within, Budget, Refusal};
use std::{env, path::Path, process::ExitCode};

const RELEASE_WALK: Budget = Budget::RELEASE;

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().collect();
    if args.len() != 2 {
        eprintln!("usage: bundle-cid <folder>");
        return ExitCode::FAILURE;
    }
    match folder_cid_within(Path::new(&args[1]), RELEASE_WALK) {
        Ok(cid) => {
            println!("{cid}");
            ExitCode::SUCCESS
        }
        Err(
            Refusal::OverBudget {
                limit: "total bytes",
                ..
            }
            | Refusal::FileOverLeafLimit { .. },
        ) => ExitCode::from(2),
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::RELEASE_WALK;
    use elastos_bundle_identity::folder_cid_within;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn a_folder_past_the_depth_limit_is_refused() {
        assert_eq!(
            RELEASE_WALK.max_entries,
            elastos_bundle_identity::RELEASE_CAPSULE_MAX_ENTRIES
        );
        assert_eq!(RELEASE_WALK.max_depth, 16);
        assert_eq!(RELEASE_WALK.max_path_bytes, 1_024);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("bundle-cid-depth-{nanos}"));
        fs::create_dir(&root).unwrap();
        let mut path = root.clone();
        for index in 0..RELEASE_WALK.max_depth {
            path.push(index.to_string());
            fs::create_dir(&path).unwrap();
        }
        fs::write(path.join("file"), b"x").unwrap();
        let error = folder_cid_within(&root, RELEASE_WALK).unwrap_err();
        let _ = fs::remove_dir_all(&root);
        assert!(error.to_string().contains("depth"), "{error}");
    }
}
