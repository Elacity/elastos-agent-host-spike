//! The description travels inside the program, as one custom section of its
//! WebAssembly. The signature covers the program with that section in it.

use crate::MAX_ABOUT_BYTES;

/// The section that holds the description.
pub const SECTION: &str = "elastos.webspace.v1";

const NO_PROGRAM: &str = "this file is not a WebAssembly program";

/// `wasm` with one more custom section at its end.
pub fn with_section(wasm: &[u8], name: &str, data: &[u8]) -> Vec<u8> {
    fn number(mut value: usize, into: &mut Vec<u8>) {
        loop {
            let low = (value & 0x7f) as u8;
            value >>= 7;
            into.push(low | if value == 0 { 0 } else { 0x80 });
            if value == 0 {
                return;
            }
        }
    }
    let mut body = Vec::new();
    number(name.len(), &mut body);
    body.extend_from_slice(name.as_bytes());
    body.extend_from_slice(data);
    let mut whole = wasm.to_vec();
    whole.push(0);
    number(body.len(), &mut whole);
    whole.extend_from_slice(&body);
    whole
}

/// The bytes of the one description in `wasm`.
pub fn about_in(wasm: &[u8]) -> Result<&[u8], String> {
    fn number(bytes: &[u8], at: &mut usize) -> Option<usize> {
        let mut value = 0u64;
        for shift in (0..35).step_by(7) {
            let byte = *bytes.get(*at)?;
            *at += 1;
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return u32::try_from(value).ok().map(|value| value as usize);
            }
        }
        None
    }
    if !wasm.starts_with(b"\0asm\x01\0\0\0") {
        return Err(NO_PROGRAM.into());
    }
    let mut at = 8;
    let mut found = None;
    while at < wasm.len() {
        let id = wasm[at];
        at += 1;
        let section = number(wasm, &mut at)
            .and_then(|length| Some((at, at.checked_add(length)?)))
            .filter(|(_, end)| *end <= wasm.len());
        let (start, end) = section.ok_or(NO_PROGRAM)?;
        at = end;
        if id != 0 {
            continue;
        }
        let body = &wasm[start..end];
        let mut read = 0;
        let name = number(body, &mut read)
            .and_then(|length| body.get(read..read.checked_add(length)?))
            .ok_or(NO_PROGRAM)?;
        if name != SECTION.as_bytes() {
            continue;
        }
        if found.is_some() {
            return Err("this program carries two descriptions".into());
        }
        found = Some(&body[read + name.len()..]);
    }
    let found = found.ok_or("this program carries no description of a WebSpace")?;
    if found.len() > MAX_ABOUT_BYTES {
        return Err(format!("a description has at most {MAX_ABOUT_BYTES} bytes"));
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    const EMPTY: &[u8] = b"\0asm\x01\0\0\0";

    #[test]
    fn a_description_goes_in_and_comes_out() {
        let long = vec![b'x'; 300];
        let one = with_section(EMPTY, "something.else", b"1");
        assert!(about_in(&one).unwrap_err().contains("no description"));
        let one = with_section(&one, SECTION, &long);
        let one = with_section(&one, "elastos.module.v1", b"record");
        assert_eq!(about_in(&one).unwrap(), long);
        let two = with_section(&one, SECTION, b"{}");
        assert!(about_in(&two).unwrap_err().contains("two descriptions"));
        let large = with_section(EMPTY, SECTION, &vec![b'x'; MAX_ABOUT_BYTES + 1]);
        assert!(about_in(&large).is_err());
    }

    #[test]
    fn a_damaged_file_is_an_error_and_never_a_stop() {
        let whole = with_section(EMPTY, SECTION, b"{}");
        for end in 0..whole.len() {
            assert!(about_in(&whole[..end]).is_err(), "{end}");
        }
        let endless = [EMPTY, &[0, 0xff, 0xff, 0xff, 0xff, 0xff]].concat();
        assert!(about_in(&endless).is_err());
        let far = [EMPTY, &[0, 0xff, 0xff, 0xff, 0xff, 0x0f]].concat();
        assert!(about_in(&far).is_err());
    }
}
