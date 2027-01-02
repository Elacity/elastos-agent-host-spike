//! A disk of small size stands for the one of a person.
use super::*;
use crate::auth::archive_custody::stop;
use crate::home_secrets::tests::{copied, home, readable, unlock};
use crate::install_transaction::tests::hold_available_bytes;

const PHRASE: &str = "test Home passphrase";
const COOKIE: &[u8] = b"session=the-sign-in-of-a-person-to-a-website";
const KEY: &str = "profile-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
/// More than one round of pieces, and an uneven last one.
const SIZE: u64 = 18 * (1 << 20) + 3 * 512;

fn disk_of(dir: &Path) -> PathBuf {
    elastos_runtime::provider::browser_disks(dir)
        .join("person/BrowserProfiles/default/profile.ext4")
}

/// The disk that an earlier version made and the person used.
fn earlier_disk(dir: &Path) -> Vec<u8> {
    let path = disk_of(dir);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let file = File::create(&path).unwrap();
    file.set_len(SIZE).unwrap();
    for at in [1024, 5 << 20, SIZE - 512] {
        file.write_all_at(COOKIE, at).unwrap();
    }
    fs::read(path).unwrap()
}

/// What the machine sees behind dm-crypt with this key.
fn seen_by_the_machine(path: &Path, key: &str) -> Vec<u8> {
    use aes_gcm::aes::cipher::BlockDecrypt;
    let key: [u8; 64] = hex::decode(key).unwrap().try_into().unwrap();
    let xts = Xts::new(&key);
    let mut bytes = fs::read(path).unwrap().split_off(FRONT as usize);
    for (sector, bytes) in bytes.chunks_mut(SECTOR).enumerate() {
        let mut begin = Block::from((sector as u128).to_le_bytes());
        xts.tweak.encrypt_block(&mut begin);
        let mut tweak = u128::from_le_bytes(begin.into());
        for part in bytes.chunks_mut(16) {
            let text = u128::from_le_bytes((&*part).try_into().unwrap()) ^ tweak;
            let mut block = Block::from(text.to_le_bytes());
            xts.data.decrypt_block(&mut block);
            let text = u128::from_le_bytes(block.into()) ^ tweak;
            part.copy_from_slice(&text.to_le_bytes());
            tweak = (tweak << 1) ^ if tweak >> 127 == 1 { 0x87 } else { 0 };
        }
    }
    bytes
}

fn launch(dir: &Path) -> Result<Option<DiskKey>> {
    key_for_launch(dir, &disk_of(dir), KEY)
}

/// The vector with 512 bytes from IEEE 1619 (number 10): AES-256, sector 0xff.
#[test]
fn it_is_the_xts_that_the_standard_describes() {
    let mut key = [0; 64];
    let halves = [
        "2718281828459045235360287471352662497757247093699959574966967627",
        "3141592653589793238462643383279502884197169399375105820974944592",
    ];
    for (half, text) in key.chunks_mut(32).zip(halves) {
        hex::decode_to_slice(text, half).unwrap();
    }
    let mut sector: Vec<u8> = (0..512).map(|byte| byte as u8).collect();
    Xts::new(&key).seal(0xff, &mut sector);
    assert!(hex::encode(&sector).starts_with(
        "1c3b3a102f770386e4836c99e370cf9bea00803f5e482357a4ae12d414a3e63b5d31e276f8fe4a8d66b317f9ac683f44"
    ));
}

/// Three sectors that a Linux kernel (6.8, `xts(aes)` with the sector number as
/// its start, as dm-crypt asks for it) gave for this key.
#[test]
fn it_is_the_xts_of_the_linux_kernel() {
    let key: [u8; 64] = std::array::from_fn(|byte| byte as u8);
    let mut sectors: Vec<u8> = (0..3)
        .flat_map(|sector| (0..512).map(move |byte| (sector * 7 + byte * 31) as u8))
        .collect();
    Xts::new(&key).seal(1 << 33, &mut sectors);
    let digest = <Sha256 as sha2::Digest>::digest(&sectors);
    assert_eq!(
        hex::encode(digest),
        "f4067d4de8b219a018e48340503e4f39fc70134706eeb1be01681b583f62841d"
    );
}

#[test]
fn a_disk_from_before_goes_under_the_lock_and_keeps_every_byte() {
    let (_temp, dir) = home();
    let before = earlier_disk(&dir);
    // Without a passphrase it stays as it is, and the machine gets no key.
    assert!(launch(&dir).unwrap().is_none());
    assert_eq!(fs::read(disk_of(&dir)).unwrap(), before);
    unlock(&dir, PHRASE);
    let key = launch(&dir).unwrap().unwrap();
    assert_eq!(key.len(), 128);
    assert_eq!(readable(&dir, COOKIE), [] as [PathBuf; 0]);
    assert_eq!(
        readable(&dir, &hex::decode(&*key).unwrap()),
        [] as [PathBuf; 0]
    );
    assert!(seen_by_the_machine(&disk_of(&dir), &key) == before);
    use std::os::unix::fs::PermissionsExt;
    let mode = fs::metadata(disk_of(&dir)).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    // The same disk opens with the same key, also after a lock and a new passphrase.
    let sealed = fs::read(disk_of(&dir)).unwrap();
    HomeKeyVault::lock(&dir);
    assert!(launch(&dir)
        .unwrap_err()
        .is::<crate::home_key_custody::HomeLockedError>());
    unlock(&dir, PHRASE);
    assert_eq!(*launch(&dir).unwrap().unwrap(), *key);
    assert!(fs::read(disk_of(&dir)).unwrap() == sealed);
    HomeKeyVault::lock(&dir);
}

/// The person did not open Browser since the update. The unlock is enough.
#[test]
fn an_unlock_seals_a_disk_that_nobody_opens() {
    let (_temp, dir) = home();
    let before = earlier_disk(&dir);
    unlock(&dir, PHRASE);
    let limit = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while crate::home_secrets::not_covered(&dir).is_some() {
        assert!(
            std::time::Instant::now() < limit,
            "the disk stayed readable"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(readable(&dir, COOKIE), [] as [PathBuf; 0]);
    let key = launch(&dir).unwrap().unwrap();
    assert!(seen_by_the_machine(&disk_of(&dir), &key) == before);
    HomeKeyVault::lock(&dir);
}

/// The disk stays readable for now, and the owner unlocks again and again. One
/// thread looks after it, and goes when the disk is under the lock.
#[test]
fn one_thread_looks_after_the_disks_of_every_opening() {
    let (_temp, dir) = home();
    earlier_disk(&dir);
    unlock_only(&dir);
    let machine = ProfileResetGuard::acquire(dir.clone(), disk_of(&dir)).unwrap();
    for _ in 0..3 {
        seal_disks_while_open(&dir);
    }
    let ours = |homes: &Vec<PathBuf>| homes.iter().filter(|it| **it == home_key(&dir)).count();
    assert_eq!(ours(&sealing()), 1);
    assert!(any_readable(&dir));
    drop(machine);
    let limit = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while goes_on(&dir) {
        assert!(std::time::Instant::now() < limit, "the thread stays");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(!any_readable(&dir));
    HomeKeyVault::lock(&dir);
}

/// A power cut before and after the one rename.
#[test]
fn a_stop_leaves_the_old_disk_or_the_new_one_whole() {
    for (step, sealed) in [("disk copied", false), ("disk exchanged", true)] {
        let (_temp, dir) = home();
        let before = earlier_disk(&dir);
        HomeKeyVault::unlock_with_kek(&dir, crate::HomePassphrase::from_exact(PHRASE).unwrap())
            .unwrap();
        let from = dir.clone();
        let ended = std::thread::spawn(move || {
            stop::at(step);
            launch(&from).map(drop)
        })
        .join();
        assert!(ended.is_err(), "{step}: the test stops there");
        let (_disk, after) = copied(&dir);
        let half = disk_of(&after).with_file_name("profile.ext4.sealing");
        assert_eq!(half.exists(), !sealed, "{step}");
        assert_eq!(readable(&after, COOKIE).is_empty(), sealed, "{step}");
        HomeKeyVault::unlock_with_kek(&after, crate::HomePassphrase::from_exact(PHRASE).unwrap())
            .unwrap();
        let key = launch(&after).unwrap().unwrap();
        assert!(
            seen_by_the_machine(&disk_of(&after), &key) == before,
            "{step}"
        );
        assert_eq!(readable(&after, COOKIE), [] as [PathBuf; 0], "{step}");
        assert!(!half.exists(), "{step}");
        HomeKeyVault::lock(&after);
        HomeKeyVault::lock(&dir);
    }
}

/// Until the thread of the last unlock has ended.
fn settled(dir: &Path) {
    let limit = std::time::Instant::now() + Duration::from_secs(60);
    while goes_on(dir) {
        assert!(std::time::Instant::now() < limit, "the thread never ends");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// What the person who locks this Home reads.
fn told(dir: &Path) -> Option<String> {
    crate::api::home_lock_gateway::unfinished_lock(dir)
}

/// Lock Screen comes while the disk is exchanged, or while Browser still has it.
/// Home says what is readable, seals it all the same, and then says nothing.
#[test]
fn a_lock_does_not_leave_a_disk_readable() {
    a_lock_leaves_no_disk_readable(false);
}

/// The same when a process of its own has the keys: it gives none after the lock.
#[test]
fn a_lock_does_not_leave_a_disk_readable_in_a_home_with_a_keeper() {
    a_lock_leaves_no_disk_readable(true);
}

fn a_lock_leaves_no_disk_readable(kept: bool) {
    for browser_is_open in [false, true] {
        let (_temp, dir) = home();
        let _keeper = kept.then(|| crate::key_keeper::tests::keep(&dir));
        let before = earlier_disk(&dir);
        let work = home_mutex(&WORK, &dir);
        let turn = (!browser_is_open).then(|| work.lock().unwrap());
        let machine = browser_is_open
            .then(|| ProfileResetGuard::acquire(dir.clone(), disk_of(&dir)).unwrap());
        unlock(&dir, PHRASE);
        assert_eq!(told(&dir), None, "Home is open");
        HomeKeyVault::lock(&dir);
        let words = told(&dir).unwrap();
        assert!(words.contains("your sign-ins to websites in Browser"));
        assert!(words.ends_with("so leave Home running."), "{words}");
        assert!(!readable(&dir, COOKIE).is_empty());
        drop((turn, machine));
        settled(&dir);
        assert_eq!(readable(&dir, COOKIE), [] as [PathBuf; 0]);
        assert_eq!(told(&dir), None);
        assert!(!HomeKeyVault::is_unlocked(&dir), "nothing opened Home");
        unlock_only(&dir);
        let key = launch(&dir).unwrap().unwrap();
        assert!(seen_by_the_machine(&disk_of(&dir), &key) == before);
        HomeKeyVault::lock(&dir);
    }
}

/// What the image of Browser's machine says about sealed disks.
fn engine(dir: &Path, manifest: serde_json::Value) {
    fs::create_dir_all(dir.join("browser-vm")).unwrap();
    let receipt = serde_json::json!({"preflight": {"manifest": manifest}});
    let path = dir.join("browser-vm/browser-vm-rootfs-manifest.json");
    fs::write(path, receipt.to_string()).unwrap();
}

/// An engine from before: a locked Home keeps no key for later. It says so, and
/// the next unlock tries again. Many unlocks have one thread.
#[test]
fn a_locked_home_that_cannot_seal_a_disk_says_so() {
    let (_temp, dir) = home();
    let before = earlier_disk(&dir);
    engine(&dir, serde_json::json!({}));
    unlock(&dir, PHRASE);
    HomeKeyVault::lock(&dir);
    settled(&dir);
    let words = told(&dir).unwrap();
    assert!(
        words.ends_with("Home tries again when you unlock it."),
        "{words}"
    );
    assert!(fs::read(disk_of(&dir)).unwrap() == before);
    for _ in 0..3 {
        unlock_only(&dir);
        seal_disks_while_open(&dir);
        let mut threads = sealing().clone();
        threads.retain(|home| *home == home_key(&dir));
        assert_eq!(threads.len(), 1);
    }
    HomeKeyVault::lock(&dir);
    settled(&dir);
    engine(
        &dir,
        serde_json::json!({"sealed_profile_disk": "dm-crypt/v1"}),
    );
    unlock_only(&dir);
    seal_disks_while_open(&dir);
    settled(&dir);
    assert!(crate::home_secrets::not_covered(&dir).is_none());
    assert_eq!(readable(&dir, COOKIE), [] as [PathBuf; 0]);
    HomeKeyVault::lock(&dir);
}

/// Browser opens while its disk is exchanged, and Home locks meanwhile.
#[test]
fn browser_does_not_open_after_a_lock_that_came_during_the_exchange() {
    let (_temp, dir) = home();
    earlier_disk(&dir);
    unlock_only(&dir);
    let (from, steps) = (dir.clone(), std::sync::Arc::new(std::sync::Barrier::new(2)));
    let there = steps.clone();
    let opening = std::thread::spawn(move || {
        stop::wait_at("disk copied", there);
        launch(&from)
    });
    steps.wait();
    HomeKeyVault::lock(&dir);
    steps.wait();
    let refused = opening.join().unwrap().unwrap_err();
    assert!(refused.is::<HomeLockedError>(), "{refused:#}");
    assert_eq!(readable(&dir, COOKIE), [] as [PathBuf; 0]);
}

/// One look at the disks, as the thread of an unlock has it.
fn looked_at(dir: &Path) -> Result<bool> {
    let home = Root::of(dir).unwrap().unwrap();
    seal_disks(dir, &home)
}

fn unlock_only(dir: &Path) {
    HomeKeyVault::unlock_with_kek(dir, crate::HomePassphrase::from_exact(PHRASE).unwrap()).unwrap();
}

#[test]
fn too_little_room_changes_nothing_and_says_how_much_it_needs() {
    let (_temp, dir) = home();
    let before = earlier_disk(&dir);
    unlock_only(&dir);
    let full = hold_available_bytes(&dir, 1 << 20);
    let refused = launch(&dir).unwrap_err();
    let NoRoom(BrowserLaunchRefusal::InsufficientFreeSpace {
        required_bytes,
        available_bytes,
    }) = refused.downcast_ref::<NoRoom>().unwrap();
    assert_eq!(
        (*required_bytes, *available_bytes),
        (SIZE + FRONT + SPARE, 1 << 20)
    );
    assert!(fs::read(disk_of(&dir)).unwrap() == before);
    drop(full);
    assert!(launch(&dir).unwrap().is_some());
    HomeKeyVault::lock(&dir);
}

/// A new disk is under the lock before the machine gives it a file system, and
/// it carries the mark that lets the machine do that once.
#[test]
fn a_new_disk_is_sealed_from_the_start() {
    let (_temp, dir) = home();
    unlock_only(&dir);
    let key = launch(&dir).unwrap().unwrap();
    let file = File::open(disk_of(&dir)).unwrap();
    assert_eq!(file.metadata().unwrap().len(), FRONT + (2048 << 20));
    let mut begin = vec![0; NEW.len() + KEY.len()];
    file.read_exact_at(&mut begin, 0).unwrap();
    assert_eq!(begin, format!("{NEW}{KEY}").as_bytes());
    assert!(matches!(look(&file).unwrap(), Disk::Sealed(_)));
    // A machine that did not come so far finds the same disk and the same key.
    assert_eq!(*launch(&dir).unwrap().unwrap(), *key);
    // One that an earlier version made and never used gives way to a sealed one.
    let unused = format!("{NEW}{KEY}\0\0\0");
    fs::write(disk_of(&dir), unused).unwrap();
    assert!(launch(&dir).unwrap().is_some());
    assert!(matches!(
        look(&File::open(disk_of(&dir)).unwrap()).unwrap(),
        Disk::Sealed(_)
    ));
    HomeKeyVault::lock(&dir);
}

#[test]
fn a_disk_of_another_home_is_refused_and_kept() {
    let (_temp, dir) = home();
    earlier_disk(&dir);
    unlock_only(&dir);
    launch(&dir).unwrap().unwrap();
    let sealed = fs::read(disk_of(&dir)).unwrap();
    HomeKeyVault::lock(&dir);
    let (_other, other) = home();
    fs::create_dir_all(disk_of(&other).parent().unwrap()).unwrap();
    fs::write(disk_of(&other), &sealed).unwrap();
    // Before that Home has a passphrase, and after.
    assert_eq!(launch(&other).unwrap_err().to_string(), OTHER_LOCK);
    unlock_only(&other);
    assert_eq!(launch(&other).unwrap_err().to_string(), OTHER_LOCK);
    assert!(fs::read(disk_of(&other)).unwrap() == sealed);
    HomeKeyVault::lock(&other);
}

/// A person's folder that cannot be looked into is not known to be covered.
#[test]
fn what_cannot_be_read_is_not_called_sealed() {
    use std::os::unix::fs::PermissionsExt;
    let (_temp, dir) = home();
    earlier_disk(&dir);
    unlock_only(&dir);
    assert!(launch(&dir).unwrap().is_some());
    assert!(!any_readable(&dir));
    let person = disk_of(&dir).ancestors().nth(3).unwrap().to_owned();
    let rights = |mode| fs::set_permissions(&person, fs::Permissions::from_mode(mode)).unwrap();
    rights(0o000);
    let (unknown, looked) = (any_readable(&dir), looked_at(&dir));
    rights(0o700);
    assert!(unknown && looked.is_err());
    HomeKeyVault::lock(&dir);
}

/// The machine of an older image cannot open such a disk, so none is made.
#[test]
fn an_older_engine_gets_no_disk_that_it_cannot_open() {
    let (_temp, dir) = home();
    let before = earlier_disk(&dir);
    unlock_only(&dir);
    engine(&dir, serde_json::json!({}));
    assert_eq!(launch(&dir).unwrap_err().to_string(), NEEDS_UPDATE);
    assert_eq!(looked_at(&dir).unwrap_err().to_string(), NEEDS_UPDATE);
    assert!(fs::read(disk_of(&dir)).unwrap() == before);
    engine(
        &dir,
        serde_json::json!({"sealed_profile_disk": "dm-crypt/v1"}),
    );
    assert!(launch(&dir).unwrap().is_some());
    HomeKeyVault::lock(&dir);
}

/// Browser was open when the owner set the passphrase, or a second page opens.
#[test]
fn a_disk_in_use_waits_and_a_sealed_one_still_gives_its_key() {
    let (_temp, dir) = home();
    earlier_disk(&dir);
    unlock_only(&dir);
    let machine = ProfileResetGuard::acquire(dir.clone(), disk_of(&dir)).unwrap();
    assert_eq!(launch(&dir).unwrap_err().to_string(), STILL_OPEN);
    assert!(!looked_at(&dir).unwrap());
    drop(machine);
    assert!(looked_at(&dir).unwrap());
    let key = launch(&dir).unwrap().unwrap();
    let machine = ProfileResetGuard::acquire(dir.clone(), disk_of(&dir)).unwrap();
    assert_eq!(*launch(&dir).unwrap().unwrap(), *key);
    drop(machine);
    HomeKeyVault::lock(&dir);
}

/// "Reset profile" also takes a half-made copy, which holds the same sign-ins.
#[tokio::test]
async fn a_reset_leaves_no_copy() {
    let (_temp, dir) = home();
    earlier_disk(&dir);
    let half = disk_of(&dir).with_file_name("profile.ext4.sealing");
    fs::write(&half, b"half").unwrap();
    let guard = super::super::acquire_profile_reset(dir.clone(), disk_of(&dir)).await;
    assert!(guard.unwrap().remove().await.unwrap());
    assert!(!half.exists() && !disk_of(&dir).exists());
}
