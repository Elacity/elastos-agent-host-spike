//! A look at a kept state before the engine reads it.

const PNG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
/// A state without a picture around it.
const PLAIN_STATE: usize = 397_312;

/// Whether the engine can read these bytes to their end. It stops the whole
/// app at a picture with a broken part, so a broken one is found here.
pub fn state_is_whole(bytes: &[u8]) -> bool {
    let Some(mut rest) = bytes.strip_prefix(PNG) else {
        return bytes.len() >= PLAIN_STATE;
    };
    let mut first = true;
    loop {
        let Some((head, after)) = rest.split_at_checked(8) else {
            return false;
        };
        let len = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
        let kind = &head[4..];
        let Some((content, after)) = after.split_at_checked(len) else {
            return false;
        };
        let Some((sum, after)) = after.split_at_checked(4) else {
            return false;
        };
        let expected = u32::from_be_bytes([sum[0], sum[1], sum[2], sum[3]]);
        if checksum(kind, content) != expected || first != (kind == b"IHDR") {
            return false;
        }
        if kind == b"IEND" {
            return after.is_empty();
        }
        first = false;
        rest = after;
    }
}

fn checksum(kind: &[u8], content: &[u8]) -> u32 {
    let mut sum = u32::MAX;
    for byte in kind.iter().chain(content) {
        sum ^= u32::from(*byte);
        for _ in 0..8 {
            sum = (sum >> 1) ^ (0xedb8_8320 & (sum & 1).wrapping_neg());
        }
    }
    !sum
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(kind: &[u8; 4], content: &[u8]) -> Vec<u8> {
        let mut part = (content.len() as u32).to_be_bytes().to_vec();
        part.extend(kind);
        part.extend(content);
        part.extend(checksum(kind, content).to_be_bytes());
        part
    }

    fn picture() -> Vec<u8> {
        let mut all = PNG.to_vec();
        for (kind, content) in [
            (b"IHDR", vec![1; 13]),
            (b"gbAs", vec![7; 90]),
            (b"IEND", vec![]),
        ] {
            all.extend(part(kind, &content));
        }
        all
    }

    #[test]
    fn a_whole_state_is_taken_and_a_broken_one_is_not() {
        let whole = picture();
        assert!(state_is_whole(&whole));
        assert!(state_is_whole(&vec![0; PLAIN_STATE]));
        for end in 0..whole.len() {
            assert!(!state_is_whole(&whole[..end]), "cut at {end}");
        }
        for place in 0..whole.len() {
            let mut broken = whole.clone();
            broken[place] ^= 0x40;
            assert!(!state_is_whole(&broken), "changed at {place}");
        }
        let mut longer = whole;
        longer.push(0);
        assert!(!state_is_whole(&longer));
    }

    #[test]
    fn the_checksum_is_the_one_of_png() {
        assert_eq!(checksum(b"IEND", b""), 0xae42_6082);
    }
}
