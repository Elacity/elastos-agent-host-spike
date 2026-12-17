#![cfg(all(
    target_os = "linux",
    not(elastos_unsupported_os_check),
    feature = "passphrase-unlock"
))]
use elastos_server::{
    probe_platform_kek, seal_or_unseal_platform_kek, HomeKeyVault, PlatformKekAvailability,
};
use zeroize::Zeroizing;

#[test]
fn linux_secret_service_home_lifecycle() -> anyhow::Result<()> {
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
        return Ok(());
    }
    assert_eq!(probe_platform_kek(), PlatformKekAvailability::Available);
    let home = tempfile::tempdir()?;
    let dir = home.path();
    let did = elastos_identity::load_or_create_did(dir)?.1;
    let unlock = || HomeKeyVault::unlock_with_kek(dir, Zeroizing::new(String::new()));
    unlock()?;
    HomeKeyVault::lock(dir);
    let reopened = unlock();
    HomeKeyVault::lock(dir);
    HomeKeyVault::remove_home_kek(dir)?;
    reopened?;
    assert!(seal_or_unseal_platform_kek(&did, None).is_err());
    Ok(())
}
