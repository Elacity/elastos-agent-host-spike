#[cfg(unix)]
fn normalize_display_media_from_offer(display: &mut serde_json::Map<String, Value>) {
    let video_sdp = display
        .get("initial_offer")
        .and_then(|offer| offer.get("sdp"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let audio_sdp = display
        .get("audio_offer")
        .and_then(|offer| offer.get("sdp"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| video_sdp.clone());
    if let Some(sdp) = video_sdp {
        display.insert(
            "video".to_string(),
            json!(sdp_has_media_kind(&sdp, "video")),
        );
    }
    if let Some(sdp) = audio_sdp {
        display.insert(
            "audio".to_string(),
            json!(sdp_has_media_kind(&sdp, "audio")),
        );
    }
}

#[cfg(unix)]
fn sdp_has_media_kind(sdp: &str, kind: &str) -> bool {
    let prefix = format!("m={kind} ");
    sdp.lines()
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .any(|line| line.starts_with(&prefix))
}

#[cfg(windows)]
fn main() {
    eprintln!("MicroVM backend unavailable on Windows");
    std::process::exit(1);
}

// Last, because its tests end the file.
#[cfg(unix)]
include!("browser-vz-engine-supervisor/unix.rs");
