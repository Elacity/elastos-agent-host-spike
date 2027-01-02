//! The content address of a file, made from its pieces.

use super::*;

pub(super) const UNIXFS_CHUNK_BYTES: usize = 262_144;
pub(super) const UNIXFS_FILE_LINKS: usize = 174;

#[derive(Clone)]
pub(super) struct FileCidNode {
    pub(super) cid: cid::Cid,
    pub(super) file_size: u64,
    pub(super) dag_size: u64,
}

// Keep at most one partial UnixFS chunk plus compact leaf metadata. Base64
// payloads are decoded through this reducer without a second whole-file copy.
pub(crate) struct FileCidReducer {
    pub(super) version: cid::Version,
    pub(super) raw: Vec<FileCidNode>,
    pub(super) legacy: Vec<FileCidNode>,
    pub(super) partial: Vec<u8>,
    pub(super) raw_enabled: bool,
    pub(super) legacy_enabled: bool,
}

impl FileCidReducer {
    pub(crate) fn new(requested: &cid::Cid) -> Self {
        Self {
            version: requested.version(),
            raw: Vec::new(),
            legacy: Vec::new(),
            partial: Vec::with_capacity(UNIXFS_CHUNK_BYTES),
            raw_enabled: requested.version() == cid::Version::V1,
            legacy_enabled: requested.codec() == 0x70,
        }
    }

    pub(crate) fn push(&mut self, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            let count = bytes.len().min(UNIXFS_CHUNK_BYTES - self.partial.len());
            self.partial.extend_from_slice(&bytes[..count]);
            bytes = &bytes[count..];
            if self.partial.len() == UNIXFS_CHUNK_BYTES {
                self.push_leaf();
            }
        }
    }

    pub(super) fn push_leaf(&mut self) {
        if self.raw_enabled {
            self.raw
                .push(file_leaf(&self.partial, cid::Version::V1, true));
        }
        if self.legacy_enabled {
            self.legacy
                .push(file_leaf(&self.partial, self.version, false));
        }
        self.partial.clear();
    }

    pub(crate) fn matches(mut self, requested: &cid::Cid) -> bool {
        if !self.partial.is_empty() || (self.raw.is_empty() && self.legacy.is_empty()) {
            self.push_leaf();
        }
        (self.raw_enabled && file_cid_from_leaves(self.raw, cid::Version::V1) == *requested)
            || (self.legacy_enabled
                && file_cid_from_leaves(self.legacy, self.version) == *requested)
    }
}

pub(super) fn pb_varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 128 {
        out.push((value as u8 & 0x7f) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

pub(super) fn pb_number(out: &mut Vec<u8>, field: u64, value: u64) {
    pb_varint(out, field << 3);
    pb_varint(out, value);
}

pub(super) fn pb_bytes(out: &mut Vec<u8>, field: u64, value: &[u8]) {
    pb_varint(out, (field << 3) | 2);
    pb_varint(out, value.len() as u64);
    out.extend_from_slice(value);
}

pub(super) fn hashed_cid(block: &[u8], version: cid::Version, codec: u64) -> cid::Cid {
    let digest = sha2::Sha256::digest(block);
    let hash = cid::multihash::Multihash::<64>::wrap(0x12, digest.as_slice())
        .expect("SHA-256 fits a multihash");
    match version {
        cid::Version::V0 => cid::Cid::new_v0(hash).expect("CIDv0 uses dag-pb SHA-256"),
        cid::Version::V1 => cid::Cid::new_v1(codec, hash),
    }
}

pub(super) fn file_leaf(chunk: &[u8], version: cid::Version, raw: bool) -> FileCidNode {
    if raw {
        return FileCidNode {
            cid: hashed_cid(chunk, cid::Version::V1, 0x55),
            file_size: chunk.len() as u64,
            dag_size: chunk.len() as u64,
        };
    }
    let mut unixfs = Vec::with_capacity(chunk.len() + 16);
    pb_number(&mut unixfs, 1, 2); // UnixFS File
    if !chunk.is_empty() {
        pb_bytes(&mut unixfs, 2, chunk);
    }
    pb_number(&mut unixfs, 3, chunk.len() as u64);
    let mut block = Vec::with_capacity(unixfs.len() + 8);
    pb_bytes(&mut block, 1, &unixfs);
    FileCidNode {
        cid: hashed_cid(&block, version, 0x70),
        file_size: chunk.len() as u64,
        dag_size: block.len() as u64,
    }
}

pub(super) fn file_parent(children: &[FileCidNode], version: cid::Version) -> FileCidNode {
    let file_size = children.iter().map(|node| node.file_size).sum();
    let mut unixfs = Vec::with_capacity(children.len() * 5 + 16);
    pb_number(&mut unixfs, 1, 2);
    pb_number(&mut unixfs, 3, file_size);
    for child in children {
        pb_number(&mut unixfs, 4, child.file_size);
    }
    // Kubo's legacy PBNode field order is Links, then Data. An empty Name is
    // serialized on each link, and Tsize is the child's cumulative DAG size.
    let mut block = Vec::with_capacity(children.len() * 70 + unixfs.len());
    for child in children {
        let mut link = Vec::with_capacity(64);
        pb_bytes(&mut link, 1, &child.cid.to_bytes());
        pb_bytes(&mut link, 2, b"");
        pb_number(&mut link, 3, child.dag_size);
        pb_bytes(&mut block, 2, &link);
    }
    pb_bytes(&mut block, 1, &unixfs);
    FileCidNode {
        cid: hashed_cid(&block, version, 0x70),
        file_size,
        dag_size: block.len() as u64 + children.iter().map(|node| node.dag_size).sum::<u64>(),
    }
}

pub(super) fn file_cid_from_leaves(mut level: Vec<FileCidNode>, version: cid::Version) -> cid::Cid {
    while level.len() > 1 {
        // Kubo keeps one-link intermediate nodes when a balanced level opens;
        // promoting a trailing singleton changes the file CID.
        level = level
            .chunks(UNIXFS_FILE_LINKS)
            .map(|children| file_parent(children, version))
            .collect();
    }
    level.pop().expect("file has one root").cid
}

#[cfg(test)]
pub(crate) fn file_cid(bytes: &[u8], version: cid::Version, raw: bool) -> cid::Cid {
    let level: Vec<FileCidNode> = if bytes.is_empty() {
        vec![file_leaf(bytes, version, raw)]
    } else {
        bytes
            .chunks(UNIXFS_CHUNK_BYTES)
            .map(|chunk| file_leaf(chunk, version, raw))
            .collect()
    };
    file_cid_from_leaves(level, version)
}
