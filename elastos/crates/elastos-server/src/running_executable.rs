use std::fs::OpenOptions;
use std::io::Read;

use anyhow::Context as _;

#[cfg(unix)]
mod parts;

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
        let mut file = options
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

        Ok(Self {
            sha256: sha256_of_file(&mut file).context("read running Runtime image")?,
            #[cfg(target_os = "linux")]
            sealed,
            #[cfg(target_os = "macos")]
            private_copy,
        })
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

#[cfg(test)]
thread_local! {
    /// How often this thread has hashed with the library that Home links for TLS.
    pub(crate) static FASTER_DIGESTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Bytes read in one turn while a file is hashed.
const HASH_BUFFER: usize = 16 * 1024;

/// SHA-256 of every remaining byte.
///
/// Home already links AWS-LC for TLS. That hash is used on Linux, macOS and
/// Windows, including musl and ARM64. On any other target the `sha2` crate
/// stays, chosen at build time. A read error is returned as an error.
pub(crate) fn sha256_of_all(reader: &mut impl Read) -> anyhow::Result<String> {
    Ok(hex::encode(sha256_bytes_of_all(reader)?))
}

/// SHA-256 of a whole file, from its first byte. A large file whose bytes this
/// process has read before is read by several threads; see [`parts`].
pub(crate) fn sha256_of_file(file: &mut std::fs::File) -> anyhow::Result<String> {
    #[cfg(unix)]
    {
        static KNOWN: parts::Known = std::sync::Mutex::new(Vec::new());
        parts::sha256_of_file(&KNOWN, file)
    }
    #[cfg(not(unix))]
    {
        use std::io::Seek as _;
        file.rewind()?;
        sha256_of_all(file)
    }
}

/// The same of bytes that are in memory already.
pub(crate) fn sha256_of(bytes: &[u8]) -> [u8; 32] {
    let mut hash = Sha256Stream::new();
    hash.update(bytes);
    hash.finish()
}

/// The same of bytes as they come. `sha2` 0.10 does not use the instructions
/// that ARM has for this and is several times slower there, so whatever hashes
/// whole apps, archives or programs goes through here.
pub(crate) enum Sha256Stream {
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    AwsLc(Box<dyn rustls::crypto::hash::Context>),
    Plain(sha2::Sha256),
}

impl Sha256Stream {
    pub(crate) fn new() -> Self {
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        if let Some(suite) =
            rustls::crypto::aws_lc_rs::cipher_suite::TLS13_AES_128_GCM_SHA256.tls13()
        {
            let sha256 = suite.common.hash_provider;
            return Self::AwsLc(sha256.start());
        }
        Self::Plain(sha2::Sha256::default())
    }

    pub(crate) fn update(&mut self, bytes: &[u8]) {
        match self {
            #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
            Self::AwsLc(hash) => hash.update(bytes),
            Self::Plain(hash) => sha2::Digest::update(hash, bytes),
        }
    }

    pub(crate) fn finish(self) -> [u8; 32] {
        match self {
            #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
            Self::AwsLc(hash) => {
                let mut out = [0; 32];
                out.copy_from_slice(hash.finish().as_ref());
                out
            }
            Self::Plain(hash) => sha2::Digest::finalize(hash).into(),
        }
    }
}

impl std::io::Write for Sha256Stream {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn sha256_bytes_of_all(reader: &mut impl Read) -> anyhow::Result<[u8; 32]> {
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    {
        sha256_bytes_with_aws_lc(reader)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        sha256_bytes_with_sha2(reader)
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn sha256_bytes_with_aws_lc(reader: &mut impl Read) -> anyhow::Result<[u8; 32]> {
    #[cfg(test)]
    FASTER_DIGESTS.set(FASTER_DIGESTS.get() + 1);
    let sha256 = rustls::crypto::aws_lc_rs::cipher_suite::TLS13_AES_128_GCM_SHA256
        .tls13()
        .context("AWS-LC offers no SHA-256")?
        .common
        .hash_provider;
    let mut hasher = sha256.start();
    let mut buf = [0; HASH_BUFFER];
    loop {
        let count = reader.read(&mut buf)?;
        if count == 0 {
            let digest = hasher.finish();
            let bytes = digest.as_ref();
            anyhow::ensure!(bytes.len() == 32, "SHA-256 output is not 32 bytes");
            let mut out = [0u8; 32];
            out.copy_from_slice(bytes);
            return Ok(out);
        }
        hasher.update(&buf[..count]);
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn sha256_bytes_with_sha2(reader: &mut impl Read) -> anyhow::Result<[u8; 32]> {
    use sha2::Digest as _;
    let mut hasher = sha2::Sha256::new();
    let mut buf = [0; HASH_BUFFER];
    loop {
        let count = reader.read(&mut buf)?;
        if count == 0 {
            return Ok(hasher.finalize().into());
        }
        hasher.update(&buf[..count]);
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn mapped_executable_identity() -> anyhow::Result<(u64, u64)> {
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

#[cfg(test)]
mod digest_tests {
    use super::HASH_BUFFER;
    use sha2::Digest as _;
    use std::io::Read;

    fn patterned(length: usize) -> Vec<u8> {
        (0..length).map(|n| ((n * 31) >> 3) as u8).collect()
    }

    #[test]
    fn known_digests_for_empty_one_byte_buffer_and_large() {
        let one_buffer: Vec<u8> = (0..HASH_BUFFER).map(|n| (n & 0xff) as u8).collect();
        let mut one_buffer_plus = one_buffer.clone();
        one_buffer_plus.push(0x01);
        let large = patterned(5_000_003);
        for (bytes, expected) in [
            (
                &[][..],
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            ),
            (
                &[0][..],
                "6e340b9cffb37a989ca544e6bb780a2c78901d3fb33738768511a30617afa01d",
            ),
            (
                one_buffer.as_slice(),
                "a1f259d4365ed4320c377ce26f5c8c56dcdc9a89e7b641bfd8eabfbbeac86654",
            ),
            (
                one_buffer_plus.as_slice(),
                "b766b26add31ce36d662155ec7981bd768b656df6f0463244a6833344b9d6a03",
            ),
            (
                large.as_slice(),
                "4c77c412d3e11870cf13a0a1ffb79c4c79f6f66776fbc33662c9276a8f936b34",
            ),
        ] {
            assert_eq!(
                super::sha256_of_all(&mut &bytes[..]).unwrap(),
                expected,
                "{} bytes",
                bytes.len()
            );
        }
    }

    #[test]
    fn file_digests_match_the_known_values() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("payload");
        let one_buffer: Vec<u8> = (0..HASH_BUFFER).map(|n| (n & 0xff) as u8).collect();
        for (bytes, expected) in [
            (
                Vec::new(),
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            ),
            (
                vec![0],
                "6e340b9cffb37a989ca544e6bb780a2c78901d3fb33738768511a30617afa01d",
            ),
            (
                one_buffer.clone(),
                "a1f259d4365ed4320c377ce26f5c8c56dcdc9a89e7b641bfd8eabfbbeac86654",
            ),
            (
                {
                    let mut bytes = one_buffer.clone();
                    bytes.push(0x01);
                    bytes
                },
                "b766b26add31ce36d662155ec7981bd768b656df6f0463244a6833344b9d6a03",
            ),
        ] {
            std::fs::write(&path, &bytes).unwrap();
            let mut file = std::fs::File::open(&path).unwrap();
            assert_eq!(super::sha256_of_all(&mut file).unwrap(), expected);
        }
        let large = patterned(5_000_003);
        std::fs::write(&path, &large).unwrap();
        let mut file = std::fs::File::open(&path).unwrap();
        assert_eq!(
            super::sha256_of_all(&mut file).unwrap(),
            "4c77c412d3e11870cf13a0a1ffb79c4c79f6f66776fbc33662c9276a8f936b34"
        );
    }

    #[test]
    fn a_read_error_is_an_error_and_never_a_digest() {
        struct FailAfter {
            left: usize,
        }
        impl Read for FailAfter {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if self.left == 0 {
                    return Err(std::io::Error::other("payload read failed"));
                }
                let count = buf.len().min(self.left);
                buf[..count].fill(0);
                self.left -= count;
                Ok(count)
            }
        }

        let immediate = super::sha256_of_all(&mut FailAfter { left: 0 }).unwrap_err();
        assert!(
            immediate.to_string().contains("payload read failed"),
            "{immediate:#}"
        );

        let partial = super::sha256_of_all(&mut FailAfter { left: 8 }).unwrap_err();
        assert!(
            partial.to_string().contains("payload read failed"),
            "{partial:#}"
        );
    }

    #[test]
    fn aws_lc_and_sha2_agree_on_every_kind_of_length() {
        let bytes = patterned(5_000_003);
        // Nothing, around the padding and the 64-byte block, around the read
        // buffer, and a few megabytes.
        for length in [
            0,
            1,
            55,
            56,
            63,
            64,
            65,
            128,
            HASH_BUFFER - 1,
            HASH_BUFFER,
            HASH_BUFFER + 1,
            bytes.len(),
        ] {
            let bytes = &bytes[..length];
            assert_eq!(
                super::sha256_of_all(&mut &bytes[..]).unwrap(),
                hex::encode(sha2::Sha256::digest(bytes)),
                "{length} bytes"
            );
        }
        assert_eq!(
            super::sha256_of_all(&mut std::io::empty()).unwrap(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use sha2::{Digest as _, Sha256};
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
        // It is replaced right after its start, so macOS checks it before that.
        elastos_common::first_check::let_macos_check([target.clone()]);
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
        let output = elastos_common::test_process::finish(&mut child, None).unwrap();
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
