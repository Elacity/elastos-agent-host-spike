use std::fs::OpenOptions;
use std::io::Read;

use anyhow::Context as _;
use sha2::{Digest as _, Sha256};

/// Identity of the image executing this process, independent of its install path.
pub struct RunningExecutable {
    pub sha256: String,
    #[cfg(target_os = "linux")]
    pub sealed: bool,
    #[cfg(target_os = "macos")]
    pub(crate) private_copy: bool,
}

impl RunningExecutable {
    pub fn current() -> anyhow::Result<Self> {
        let (mut file, mut image) = Self::open()?;
        let mut hasher = Sha256::new();
        let mut buf = [0; 16 * 1024];
        loop {
            let count = file.read(&mut buf).context("read running Runtime image")?;
            if count == 0 {
                break;
            }
            hasher.update(&buf[..count]);
        }
        image.sha256 = hex::encode(hasher.finalize());
        Ok(image)
    }

    /// The running image's digest for a launch check. The image is found and
    /// opened again each time; only its hash may be the one already kept.
    #[cfg(unix)]
    pub(crate) fn launch_sha256() -> anyhow::Result<String> {
        let (mut file, _) = Self::open()?;
        Ok(crate::program_digest::launch_digest(&mut file)?.0)
    }

    /// The executing image, checked to be the one this process runs. Its
    /// digest is not read yet.
    fn open() -> anyhow::Result<(std::fs::File, Self)> {
        // Procfs opens the executing inode even after unlink or memfd exec.
        #[cfg(target_os = "linux")]
        let path = std::path::Path::new("/proc/self/exe");
        #[cfg(target_os = "macos")]
        let path = std::env::current_exe()?
            .canonicalize()
            .context("resolve running Runtime image path")?;
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        let path = std::env::current_exe()?;
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(target_os = "macos")]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let file = options
            .open(path.as_os_str())
            .context("open running Runtime image")?;
        let metadata = file.metadata()?;
        anyhow::ensure!(
            metadata.is_file(),
            "running Runtime image is not a regular file"
        );

        #[cfg(target_os = "linux")]
        let sealed = {
            use std::os::fd::AsRawFd as _;
            let required =
                libc::F_SEAL_SEAL | libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_WRITE;
            // F_GET_SEALS takes no third argument and the file owns the fd.
            let seals = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GET_SEALS) };
            seals >= 0 && seals & required == required
        };
        #[cfg(target_os = "macos")]
        let private_copy = {
            use std::os::unix::fs::MetadataExt as _;
            anyhow::ensure!(
                (metadata.dev(), metadata.ino()) == mapped_executable_identity()?,
                "opened Runtime image does not match the running process"
            );
            metadata.mode() & 0o777 == 0o500
                && crate::setup::verified_executable::private_exec_dir(&path).is_some()
        };

        let image = Self {
            sha256: String::new(),
            #[cfg(target_os = "linux")]
            sealed,
            #[cfg(target_os = "macos")]
            private_copy,
        };
        Ok((file, image))
    }

    pub(crate) fn is_held_copy(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            self.sealed
        }
        #[cfg(target_os = "macos")]
        {
            self.private_copy
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        false
    }
}

#[cfg(target_os = "macos")]
fn mapped_executable_identity() -> anyhow::Result<(u64, u64)> {
    // Darwin sys/proc_info.h: proc_regioninfo and proc_regionwithpathinfo.
    const PROC_PIDREGIONPATHINFO: libc::c_int = 8;
    #[repr(C)]
    struct RegionWithPath {
        protection: u32,
        max_protection: u32,
        inheritance: u32,
        flags: u32,
        offset: u64,
        // The 14 u32 fields from pri_behavior through pri_depth.
        region_counters: [u32; 14],
        address: u64,
        size: u64,
        vnode: libc::vnode_info_path,
    }

    unsafe extern "C" {
        fn _NSGetMachExecuteHeader() -> *const libc::c_void;
    }
    // SAFETY: dyld takes no arguments and we do not dereference the result.
    // Use the main executable's mapped address to ask for its backing vnode.
    let header = unsafe { _NSGetMachExecuteHeader() };
    anyhow::ensure!(!header.is_null(), "missing main Runtime image mapping");
    let address = header as u64;
    let mut info = std::mem::MaybeUninit::<RegionWithPath>::uninit();
    let size = std::mem::size_of::<RegionWithPath>() as libc::c_int;
    // SAFETY: The buffer is aligned and exactly the size of the requested
    // Darwin record. Only a full result is read.
    let count = unsafe {
        libc::proc_pidinfo(
            libc::getpid(),
            PROC_PIDREGIONPATHINFO,
            address,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if count <= 0 {
        return Err(std::io::Error::last_os_error()).context("query main Runtime image mapping");
    }
    anyhow::ensure!(
        count == size,
        "unexpected main Runtime image mapping size: got {count}, expected {size}"
    );
    // SAFETY: proc_pidinfo returned the complete C record of integers.
    let info = unsafe { info.assume_init() };
    let stat = info.vnode.vip_vi.vi_stat;
    anyhow::ensure!(
        address >= info.address && address - info.address < info.size && stat.vst_ino != 0,
        "main Runtime image mapping has no backing file identity"
    );
    Ok((u64::from(stat.vst_dev), stat.vst_ino))
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::io::Write as _;
    use std::os::unix::fs::symlink;
    use std::process::{Command, Stdio};

    #[test]
    fn linked_running_image_is_hashed() {
        check_child(false);
    }

    #[test]
    fn replaced_running_image_is_refused() {
        check_child(true);
    }

    fn check_child(replace: bool) {
        let dir = tempfile::tempdir().unwrap();
        let source = std::env::current_exe().unwrap();
        let target = dir.path().join("target");
        let link = dir.path().join("link");
        std::fs::copy(&source, &target).unwrap();
        let launch = if replace {
            &target
        } else {
            symlink(&target, &link).unwrap();
            &link
        };
        let mut child = Command::new(launch)
            .args([
                "--exact",
                "running_executable::tests::running_image_child",
                "--nocapture",
            ])
            .env(
                "ELASTOS_TEST_RUNNING_IMAGE",
                if replace { "refuse" } else { "hash" },
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let preparation = (|| -> std::io::Result<()> {
            if replace {
                // Even a byte-identical replacement is a different inode.
                let replacement = dir.path().join("replacement");
                std::fs::copy(source, &replacement)?;
                std::fs::rename(replacement, &target)?;
            }
            child.stdin.take().unwrap().write_all(b"x")
        })();
        let output = child.wait_with_output().unwrap();
        preparation.unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let result = if replace {
            "running image replacement refused"
        } else {
            "linked running image hash verified"
        };
        assert!(
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .any(|line| line == result),
            "child did not report {result:?}: {}",
            String::from_utf8_lossy(&output.stdout)
        );
    }

    #[test]
    fn running_image_child() {
        let Ok(expectation) = std::env::var("ELASTOS_TEST_RUNNING_IMAGE") else {
            return;
        };
        std::io::stdin().read_exact(&mut [0]).unwrap();
        match expectation.as_str() {
            "hash" => {
                let image = RunningExecutable::current().unwrap();
                let mut file = std::fs::File::open(std::env::current_exe().unwrap()).unwrap();
                let mut expected = Sha256::new();
                std::io::copy(&mut file, &mut expected).unwrap();
                assert_eq!(image.sha256, hex::encode(expected.finalize()));
                println!("\nlinked running image hash verified");
            }
            "refuse" => {
                let Err(error) = RunningExecutable::current() else {
                    panic!("accepted a replacement executable");
                };
                assert!(
                    error
                        .to_string()
                        .contains("does not match the running process"),
                    "{error:#}"
                );
                println!("\nrunning image replacement refused");
            }
            _ => panic!("unexpected running image test mode"),
        }
    }
}
