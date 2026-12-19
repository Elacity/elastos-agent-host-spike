//! Absolute lsof paths for the lab censuses. No PATH fallback.
pub fn path_for(os: &str) -> Result<&'static str, &'static str> {
    match os {
        "macos" => Ok("/usr/sbin/lsof"),
        "linux" => Ok("/usr/bin/lsof"),
        _ => Err("census has no lsof path for this OS"),
    }
}
