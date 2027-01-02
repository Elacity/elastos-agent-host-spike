//! Estimate unpinned blocks in the private store. Only Kubo collects them,
//! under its own lock and using the pins current at collection time.
use super::*;
use std::collections::HashSet;

fn block_hash(name: &str) -> Option<Vec<u8>> {
    let encoded = name.strip_suffix(".data")?;
    let mut hash = Vec::new();
    let (mut bits, mut pending) = (0, 0u16);
    for c in encoded.bytes() {
        let digit = match c {
            b'A'..=b'Z' => c - b'A',
            b'2'..=b'7' => c - b'2' + 26,
            _ => return None,
        };
        pending = (pending << 5) | u16::from(digit);
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            hash.push((pending >> bits) as u8);
        }
    }
    (hash.len() == 34 && hash.starts_with(&[0x12, 32])).then_some(hash)
}

/// What a block takes on the disk. Kubo also collects by itself: a block that has
/// gone since the folder was listed takes nothing.
fn stored_bytes(entry: &fs::DirEntry) -> io::Result<u64> {
    let metadata = match entry.metadata() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
        found => found?,
    };
    if !metadata.is_file() {
        return Ok(0);
    }
    #[cfg(unix)]
    let bytes = std::os::unix::fs::MetadataExt::blocks(&metadata).saturating_mul(512);
    #[cfg(not(unix))]
    let bytes = metadata.len();
    Ok(bytes)
}

fn unkept(blocks: &Path, pins: &HashSet<String>) -> io::Result<u64> {
    let mut size = 0u64;
    for shard in fs::read_dir(blocks)? {
        let shard = shard?;
        if !shard.file_type()?.is_dir() {
            continue;
        }
        for entry in fs::read_dir(shard.path())? {
            let entry = entry?;
            let Some(hash) = entry.file_name().to_str().and_then(block_hash) else {
                continue;
            };
            // The same multihash can be pinned as CIDv0, raw, dag-pb or dag-cbor.
            let pinned =
                |bytes: &[u8]| public_store::cid_string(bytes).is_ok_and(|cid| pins.contains(&cid));
            if pinned(&hash)
                || [0x55u8, 0x70, 0x71]
                    .iter()
                    .any(|&codec| pinned(&[&[1, codec][..], &hash].concat()))
            {
                continue;
            }
            size = size.saturating_add(stored_bytes(&entry)?);
        }
    }
    Ok(size)
}

impl IpfsProvider {
    pub(super) fn spare_content(&mut self, clear: bool) -> Option<u64> {
        self.ensure_kubo().ok()?;
        let rpc = |command, query: &[(&str, &str)]| {
            let url = kubo_rpc_url(self.runtime.api_port(), command, query);
            ureq::post(&url)
                .timeout(HTTP_TIMEOUT)
                .call()
                .ok()
                .filter(|reply| reply.status() == 200)
        };
        let answer = rpc("pin/ls", &[("type", "all"), ("offline", "true")])?;
        let json = answer
            .content_type()
            .eq_ignore_ascii_case("application/json");
        let mut pins = HashSet::new();
        let mut rows =
            serde_json::Deserializer::from_reader(io::BufReader::new(answer.into_reader()))
                .into_iter::<serde_json::Value>();
        let mut complete = false;
        while let Some(row) = rows.next() {
            let row = row.ok()?;
            let object = row.as_object()?;
            // Kubo 0.40.1 omits Keys for zero pins. Accept {} only as
            // the entire JSON reply, never as part of a pin listing.
            if object.is_empty() && json && !complete {
                complete = rows.next().is_none();
                break;
            }
            let keys = object.get("Keys")?;
            if !keys.is_null() {
                pins.extend(keys.as_object()?.keys().cloned());
            }
            complete = true;
        }
        if !complete {
            return None;
        }
        let count = || unkept(&self.repo_dir.join("blocks"), &pins).ok();
        let before = count()?;
        if !clear || before == 0 {
            return Some(before);
        }
        let gc = rpc("repo/gc", &[("quiet", "true")])?;
        let results = serde_json::Deserializer::from_reader(io::BufReader::new(gc.into_reader()))
            .into_iter::<serde_json::Value>();
        for result in results {
            if result
                .ok()?
                .get("Error")
                .and_then(|error| error.as_str())
                .is_some_and(|text| !text.is_empty())
            {
                return None;
            }
        }
        Some(before.saturating_sub(count()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_block_that_went_after_the_list_takes_no_room() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("block.data");
        fs::write(&file, vec![7; 65536]).unwrap();
        let entry = fs::read_dir(dir.path()).unwrap().next().unwrap().unwrap();
        assert!(stored_bytes(&entry).unwrap() > 0);
        fs::remove_file(&file).unwrap();
        assert_eq!(stored_bytes(&entry).unwrap(), 0);
    }
}
