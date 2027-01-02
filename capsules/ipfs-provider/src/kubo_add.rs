//! Kubo `add` for one file: bytes or a path, with the CID layout the caller asked for.

use super::*;

impl IpfsProvider {
    pub(super) fn kubo_add_bytes(
        &self,
        bytes: &[u8],
        filename: &str,
        pin: bool,
        wrap: bool,
        cid_version: Option<u8>,
        raw_leaves: Option<bool>,
    ) -> Result<serde_json::Value, String> {
        let boundary = format!("----elastos{}", now_unix_secs());
        let mut body = Vec::new();

        write!(body, "--{}\r\n", boundary).unwrap();
        write!(
            body,
            "Content-Disposition: form-data; name=\"file\"; filename=\"{}\"\r\n",
            filename
        )
        .unwrap();
        write!(body, "Content-Type: application/octet-stream\r\n\r\n").unwrap();
        body.extend_from_slice(bytes);
        write!(body, "\r\n--{}--\r\n", boundary).unwrap();

        let pin = pin.to_string();
        let version = cid_version.map(|version| version.to_string());
        let leaves = raw_leaves.map(|leaves| leaves.to_string());
        let mut args = vec![("pin", pin.as_str())];
        if wrap {
            args.push(("wrap-with-directory", "true"));
            // `remove_stored_copy` finds the copy by this name when the answer
            // to this add never reached Home.
            if pin == "true" {
                args.push(("pin-name", filename));
            }
        }
        if let Some(version) = version.as_deref() {
            args.push(("cid-version", version));
        }
        if let Some(leaves) = leaves.as_deref() {
            args.push(("raw-leaves", leaves));
        }
        let url = kubo_rpc_url(self.runtime.api_port(), "add", &args);

        let resp = ureq::post(&url)
            .set(
                "Content-Type",
                &format!("multipart/form-data; boundary={}", boundary),
            )
            .timeout(HTTP_TIMEOUT)
            .send_bytes(&body)
            .map_err(|e| format!("IPFS add failed: {}", e))?;

        if resp.status() != 200 {
            return Err(format!("IPFS add failed: HTTP {}", resp.status()));
        }

        if wrap {
            let result = directory_add_result(resp, true, std::iter::once(filename))?;
            return Ok(
                serde_json::json!({"cid":result["file_cids"][filename], "stored_root":result["cid"]}),
            );
        }
        let body_str = resp
            .into_string()
            .map_err(|e| format!("Failed to read response: {}", e))?;
        Ok(serde_json::json!({"cid":parse_add_response(&body_str)?}))
    }

    pub(super) fn kubo_add_path(
        &self,
        path: &Path,
        pin: bool,
        cid_version: Option<u8>,
        raw_leaves: Option<bool>,
    ) -> Result<String, String> {
        if !fs::metadata(path)
            .map_err(|e| format!("Failed to read file: {}", e))?
            .is_file()
        {
            return Err("Upload source must be a regular file".into());
        }
        let file = fs::File::open(path).map_err(|e| format!("Failed to open file: {}", e))?;
        let reader = file
            .try_clone()
            .and_then(AddPathReader::new)
            .map_err(|e| format!("Failed to read file: {}", e))?;
        let length = reader.length;
        let modified = reader.modified;
        let filename = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
        let boundary = format!("----elastos{}", now_unix_secs());
        let prefix = format!("--{}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{}\"\r\nContent-Type: application/octet-stream\r\n\r\n", boundary, filename).into_bytes();
        let footer = format!("\r\n--{}--\r\n", boundary).into_bytes();
        let content_length = length
            .checked_add(prefix.len() as u64)
            .and_then(|n| n.checked_add(footer.len() as u64))
            .ok_or("Upload content length exceeds its bound")?;
        let body = io::Cursor::new(prefix)
            .chain(reader)
            .chain(io::Cursor::new(footer));
        let pin = pin.to_string();
        let version = cid_version.map(|version| version.to_string());
        let leaves = raw_leaves.map(|leaves| leaves.to_string());
        let mut args = vec![("pin", pin.as_str())];
        if let Some(version) = version.as_deref() {
            args.push(("cid-version", version));
        }
        if let Some(leaves) = leaves.as_deref() {
            args.push(("raw-leaves", leaves));
        }
        let url = kubo_rpc_url(self.runtime.api_port(), "add", &args);
        let resp = ureq::post(&url)
            .set(
                "Content-Type",
                &format!("multipart/form-data; boundary={}", boundary),
            )
            .set("Content-Length", &content_length.to_string())
            .timeout(LARGE_HTTP_TIMEOUT)
            .send(body)
            .map_err(|e| format!("IPFS add failed: {}", e))?;
        let metadata = file
            .metadata()
            .map_err(|e| format!("Failed to read file: {}", e))?;
        if metadata.len() != length || metadata.modified().map_err(|e| e.to_string())? != modified {
            return Err("Upload source changed during read".into());
        }
        if resp.status() != 200 {
            return Err(format!("IPFS add failed: HTTP {}", resp.status()));
        }
        let body_str = resp
            .into_string()
            .map_err(|e| format!("Failed to read response: {}", e))?;
        parse_add_response(&body_str)
    }
}
