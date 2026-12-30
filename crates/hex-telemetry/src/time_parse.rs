//! Internal zero-dependency HTTP rate-limit reset timestamp, duration, and HTTP-date parser.

/// Parses duration (`1s`, `6m0s`, `1h2m3s`, `500ms`, `2d3h`), Unix epoch seconds, or RFC 3339.
#[must_use]
pub fn parse_reset_ms(raw: &str, now_ms: u64) -> Option<u64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if s.bytes().all(|b| b.is_ascii_digit()) {
        let secs = s.parse::<u64>().ok()?;
        if (1_000_000_000..=4_102_444_800).contains(&secs) {
            return secs.checked_mul(1_000);
        }
        return None;
    }
    if s.contains(['T', 't']) {
        return parse_rfc3339_ms(s);
    }
    parse_duration_ms(s).and_then(|d| now_ms.checked_add(d))
}

pub(crate) fn parse_retry_after_ms(raw: &str, now_ms: u64) -> Option<u64> {
    let s = raw.trim();
    if let Ok(secs) = s.parse::<u64>() {
        return if secs > 0 {
            secs.checked_mul(1_000)?.checked_add(now_ms)
        } else {
            None
        };
    }
    let (_, rest) = s.split_once(", ")?;
    let p: Vec<&str> = rest.split_ascii_whitespace().collect();
    if p.len() != 5 || p[4] != "GMT" {
        return None;
    }
    let m = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ]
    .iter()
    .position(|&x| x == p[1])? as u32
        + 1;
    let t: Vec<&str> = p[3].split(':').collect();
    if t.len() != 3 {
        return None;
    }
    let secs = civil_to_epoch_secs(
        p[2].parse().ok()?,
        m,
        p[0].parse().ok()?,
        t[0].parse().ok()?,
        t[1].parse().ok()?,
        t[2].parse().ok()?,
    )?;
    u64::try_from(secs).ok()?.checked_mul(1_000)
}

fn parse_duration_ms(s: &str) -> Option<u64> {
    if !s.is_ascii() {
        return None;
    }
    let (b, mut i, mut total) = (s.as_bytes(), 0usize, 0u64);
    while i < b.len() {
        let ns = i;
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        if i == ns {
            return None;
        }
        let whole = s[ns..i].parse::<u64>().ok()?;
        let (mut fnum, mut fden) = (0u64, 1u64);
        if b.get(i) == Some(&b'.') {
            i += 1;
            let fs = i;
            while b.get(i).is_some_and(u8::is_ascii_digit) {
                if fden < 1_000_000 {
                    fnum = fnum * 10 + u64::from(b[i] - b'0');
                    fden *= 10;
                }
                i += 1;
            }
            if i == fs {
                return None;
            }
        }
        let us = i;
        while b.get(i).is_some_and(u8::is_ascii_alphabetic) {
            i += 1;
        }
        let mult = match &s[us..i] {
            "ms" => 1u64,
            "s" => 1_000,
            "m" => 60_000,
            "h" => 3_600_000,
            "d" => 86_400_000,
            _ => return None,
        };
        let part = whole
            .checked_mul(mult)?
            .checked_add(fnum.checked_mul(mult)? / fden)?;
        total = total.checked_add(part)?;
    }
    Some(total)
}

pub(crate) fn parse_rfc3339_ms(s: &str) -> Option<u64> {
    if !s.is_ascii() {
        return None;
    }
    let b = s.as_bytes();
    if b.len() < 20
        || b[4] != b'-'
        || b[7] != b'-'
        || !matches!(b[10], b'T' | b't')
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let secs = civil_to_epoch_secs(
        s[0..4].parse().ok()?,
        s[5..7].parse().ok()?,
        s[8..10].parse().ok()?,
        s[11..13].parse().ok()?,
        s[14..16].parse().ok()?,
        s[17..19].parse().ok()?,
    )?;
    let (mut rest, mut ms) = (&s[19..], 0u64);
    if let Some(d) = rest.strip_prefix('.') {
        let len = d.bytes().take_while(u8::is_ascii_digit).count();
        if len == 0 {
            return None;
        }
        let frac = &d.as_bytes()[..len];
        for k in 0..3 {
            ms = ms * 10 + u64::from(frac.get(k).map_or(0, |c| c - b'0'));
        }
        rest = &d[len..];
    }
    let tz: i64 = if rest.eq_ignore_ascii_case("Z") {
        0
    } else if rest.len() == 6
        && matches!(rest.as_bytes()[0], b'+' | b'-')
        && rest.as_bytes()[3] == b':'
    {
        let (th, tm): (i64, i64) = (rest[1..3].parse().ok()?, rest[4..6].parse().ok()?);
        if th > 23 || tm > 59 {
            return None;
        }
        (if rest.as_bytes()[0] == b'+' { 1 } else { -1 }) * (th * 3_600 + tm * 60)
    } else {
        return None;
    };
    u64::try_from(secs.checked_sub(tz)?)
        .ok()?
        .checked_mul(1_000)?
        .checked_add(ms)
}

fn civil_to_epoch_secs(y: i64, m: u32, d: u32, hh: u32, mm: u32, ss: u32) -> Option<i64> {
    if !(1970..=9999).contains(&y) || !(1..=12).contains(&m) || hh > 23 || mm > 59 || ss > 59 {
        return None;
    }
    let leap = (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0);
    let max_d = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        _ => 28,
    };
    if d == 0 || d > max_d {
        return None;
    }
    let ya = y - i64::from(m <= 2);
    let (era, yoe) = (ya.div_euclid(400), ya.rem_euclid(400));
    let doy = (153 * (i64::from(m) + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(d) - 1;
    let days = era * 146_097 + (yoe * 365 + yoe / 4 - yoe / 100 + doy) - 719_468;
    Some(days * 86_400 + i64::from(hh) * 3_600 + i64::from(mm) * 60 + i64::from(ss))
}
