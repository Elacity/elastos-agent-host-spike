//! The table of the parts of a disk (GPT), as far as this computer needs it.

/// The two sectors that a reader needs first: the old table and the head.
pub const HEAD: usize = 1024;
const SECTOR: u64 = 512;
const MOST: usize = 128;

/// Where the rows stand: the first byte, how many rows, the length of one.
pub fn rows_at(head: &[u8; HEAD]) -> Option<(u64, usize, usize)> {
    let head = &head[512..];
    if &head[..8] != b"EFI PART" {
        return None;
    }
    let four = |at: usize| u32::from_le_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]);
    let first = u64::from(four(72)) | u64::from(four(76)) << 32;
    let (count, length) = (four(80) as usize, four(84) as usize);
    (first >= 2 && (1..=MOST).contains(&count) && length == 128)
        .then(|| (first.checked_mul(SECTOR), count, length))
        .and_then(|(first, count, length)| Some((first?, count, length)))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    /// Counted from 1, as Linux does.
    pub number: usize,
    pub id: String,
    pub name: String,
}

/// The rows in use.
pub fn parts(rows: &[u8], length: usize) -> Vec<Part> {
    rows.chunks_exact(length)
        .enumerate()
        .filter(|(_, row)| row[..16] != [0; 16])
        .map(|(index, row)| Part {
            number: index + 1,
            id: id(&row[16..32]),
            name: char::decode_utf16(
                row[56..128]
                    .chunks_exact(2)
                    .map(|two| u16::from_le_bytes([two[0], two[1]]))
                    .take_while(|unit| *unit != 0),
            )
            .map(|letter| letter.unwrap_or('?'))
            .collect(),
        })
        .collect()
}

/// The way GRUB and Linux write the number of a part.
fn id(raw: &[u8]) -> String {
    let order = [3, 2, 1, 0, 5, 4, 7, 6, 8, 9, 10, 11, 12, 13, 14, 15];
    let digits: String = order.iter().map(|at| format!("{:02x}", raw[*at])).collect();
    [
        &digits[..8],
        &digits[8..12],
        &digits[12..16],
        &digits[16..20],
        &digits[20..],
    ]
    .join("-")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_table_is_read_and_a_wrong_one_is_not() {
        let mut head = [0; HEAD];
        assert_eq!(rows_at(&head), None);
        head[512..520].copy_from_slice(b"EFI PART");
        head[512 + 72] = 2;
        head[512 + 80] = 4;
        head[512 + 84] = 128;
        assert_eq!(rows_at(&head), Some((1024, 4, 128)));
        for (at, value) in [(80, 0), (81, 9), (84, 64), (72, 1)] {
            let mut bad = head;
            bad[512 + at] = value;
            assert_eq!(rows_at(&bad), None, "{at}");
        }
        let mut rows = vec![0; 512];
        rows[128] = 1; // the second row is in use
        rows[128 + 16..128 + 32].copy_from_slice(&core::array::from_fn::<u8, 16, _>(|at| at as u8));
        for (at, letter) in "elastos-a".encode_utf16().enumerate() {
            rows[128 + 56 + 2 * at..][..2].copy_from_slice(&letter.to_le_bytes());
        }
        let [part] = &parts(&rows, 128)[..] else {
            panic!()
        };
        assert_eq!((part.number, part.name.as_str()), (2, "elastos-a"));
        assert_eq!(part.id, "03020100-0504-0706-0809-0a0b0c0d0e0f");
    }
}
