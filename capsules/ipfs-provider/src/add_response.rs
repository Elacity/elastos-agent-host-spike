//! Responses from Kubo when adding files and directories.

use std::io::Read;

/// Root CID of a wrapped directory add: the NDJSON entry with an empty Name.
pub(super) fn directory_add_result<'a>(
    resp: ureq::Response,
    include_file_cids: bool,
    paths: impl Iterator<Item = &'a str>,
) -> Result<serde_json::Value, String> {
    if !include_file_cids {
        return Ok(serde_json::json!({ "cid": directory_root(resp)? }));
    }
    const MAX_FILE_CID_RESPONSE_BYTES: u64 = 2 * 1024 * 1024;
    let mut response = String::new();
    resp.into_reader()
        .take(MAX_FILE_CID_RESPONSE_BYTES + 1)
        .read_to_string(&mut response)
        .map_err(|error| format!("Failed to read directory add response: {error}"))?;
    if response.len() as u64 > MAX_FILE_CID_RESPONSE_BYTES {
        return Err("Directory add response exceeds its bound".into());
    }
    directory_add_file_cids(&response, paths)
}

pub(super) fn directory_root(resp: ureq::Response) -> Result<String, String> {
    if resp.status() != 200 {
        return Err(format!("IPFS add directory failed: HTTP {}", resp.status()));
    }
    let body = resp
        .into_string()
        .map_err(|e| format!("Failed to read response: {}", e))?;
    body.lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|entry| entry["Name"].as_str().unwrap_or("").is_empty())
        .filter_map(|entry| entry["Hash"].as_str().map(str::to_owned))
        .rfind(|hash| !hash.is_empty())
        .ok_or_else(|| "No root CID in IPFS response".to_string())
}

pub(super) fn directory_add_file_cids<'a>(
    body: &str,
    paths: impl Iterator<Item = &'a str>,
) -> Result<serde_json::Value, String> {
    let mut outstanding: std::collections::BTreeSet<_> = paths.collect();
    let mut file_cids = std::collections::BTreeMap::new();
    let mut root = None;
    for line in body.lines().filter(|line| !line.is_empty()) {
        let entry: serde_json::Value =
            serde_json::from_str(line).map_err(|_| "Malformed directory add response")?;
        let name = entry["Name"]
            .as_str()
            .ok_or("Directory add response is missing a path")?;
        let cid = entry["Hash"]
            .as_str()
            .filter(|cid| !cid.is_empty())
            .ok_or("Directory add response is missing a CID")?;
        if name.is_empty() {
            if root.replace(cid.to_owned()).is_some() {
                return Err("Directory add response has multiple roots".into());
            }
        } else if outstanding.remove(name) {
            file_cids.insert(name.to_owned(), cid.to_owned());
        } else if file_cids.contains_key(name) {
            return Err("Directory add response has a duplicate file".into());
        }
    }
    if !outstanding.is_empty() {
        return Err("Directory add response does not cover every file".into());
    }
    let root = root.ok_or("No root CID in IPFS response")?;
    Ok(serde_json::json!({ "cid": root, "file_cids": file_cids }))
}

pub(super) fn parse_add_response(body: &str) -> Result<String, String> {
    // May be NDJSON — last entry with empty Name is root, or single JSON object
    let mut last_hash = None;
    let mut root_hash = None;

    for line in body.lines() {
        if line.is_empty() {
            continue;
        }
        if let Ok(entry) = serde_json::from_str::<serde_json::Value>(line) {
            let hash = entry["Hash"].as_str().unwrap_or("");
            let name = entry["Name"].as_str().unwrap_or("");
            if !hash.is_empty() {
                last_hash = Some(hash.to_string());
                if name.is_empty() {
                    root_hash = Some(hash.to_string());
                }
            }
        }
    }

    root_hash
        .or(last_hash)
        .ok_or_else(|| "No Hash in IPFS add response".to_string())
}
