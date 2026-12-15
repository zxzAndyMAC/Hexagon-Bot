//! ImageIO can return a valid first frame for a truncated animation.
//! Bound the canvas work and require a real decode of each later frame.
use crate::{Error, Result};

fn table(packed: u8) -> usize {
    if packed & 128 == 0 {
        0
    } else {
        6 << (packed & 7)
    }
}
fn word(b: &[u8]) -> u32 {
    u16::from_le_bytes([b[0], b[1]]) as u32
}

pub(super) fn check(bytes: &[u8], mut decode: impl FnMut(&[u8]) -> Result<()>) -> Result<bool> {
    let screen = bytes.get(..13).ok_or(Error::Invalid)?;
    let (w, h) = (word(&screen[6..]), word(&screen[8..]));
    let head = bytes.get(..13 + table(screen[10])).ok_or(Error::Invalid)?;
    let mut p = head.len();
    let mut count = 0u64;
    loop {
        let start = p;
        let image = match bytes.get(p) {
            Some(0x3b) if p + 1 == bytes.len() && count > 0 => return Ok(count > 1),
            Some(0x21) => {
                match bytes.get(p + 1) {
                    Some(0xf9) if bytes.get(p + 2) == Some(&4) && bytes.get(p + 7) == Some(&0) => {}
                    Some(0xff)
                        if matches!(
                            bytes.get(p + 2..p + 14),
                            Some(b"\x0bNETSCAPE2.0" | b"\x0bANIMEXTS1.0")
                        ) => {}
                    Some(0xfe) => {}
                    _ => return Err(Error::Invalid),
                }
                p += 2;
                false
            }
            Some(0x2c) => {
                count += 1;
                let f = bytes.get(p + 1..p + 10).ok_or(Error::Invalid)?;
                let (fw, fh) = (word(&f[4..]), word(&f[6..]));
                if fw == 0
                    || fh == 0
                    || word(f) + fw > w
                    || word(&f[2..]) + fh > h
                    || count > 128
                    || count * u64::from(w) * u64::from(h) > 64_000_000
                {
                    return Err(Error::Invalid);
                }
                p += 10 + table(f[8]);
                if !matches!(bytes.get(p), Some(2..=8)) || bytes.get(p + 1) == Some(&0) {
                    return Err(Error::Invalid);
                }
                p += 1;
                true
            }
            _ => return Err(Error::Invalid),
        };
        loop {
            let n = usize::from(*bytes.get(p).ok_or(Error::Invalid)?);
            p += n + 1;
            if n == 0 {
                break;
            }
        }
        if image && count > 1 {
            decode(&[head, &bytes[start..p], b";"].concat())?;
        }
    }
}
