//! Print the release folder CID using the Runtime's bundle walk.
use elastos_bundle_identity::{folder_cid_within, Budget};
use std::{env, path::Path, process::ExitCode};

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().collect();
    if args.len() != 2 {
        eprintln!("usage: bundle-cid <folder>");
        return ExitCode::FAILURE;
    }
    match folder_cid_within(Path::new(&args[1]), Budget::UNLIMITED) {
        Ok(cid) => {
            println!("{cid}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
