//! High-speed zero-DOM SWAR streaming Firestore REST v1 wire transcoder,
//! RFC 3339 millisecond timestamp codec, and 59-byte order-preserving
//! 128-bit `Decimal` sort-key generator (`bm-core`, zero networking deps).

use std::borrow::Cow;
use std::str::FromStr;

use rust_decimal::Decimal;

use crate::json_rt::{is_valid_utf8_fast, scan_json_str_fast};
use crate::types_rt::{fmt_i64_stack, BmStr, StackBufWriter};
use std::fmt::Write as FmtWrite;

const MAX_FS_DEPTH: usize = 128;

// ============================================================================
// 59-Byte Order-Preserving 128-Bit Decimal Sort Key
// ============================================================================

#[inline]
pub(crate) fn decimal_sort_key_bytes(raw: &[u8]) -> Option<[u8; 59]> {
    let s = std::str::from_utf8(raw).ok()?.trim();
    if s.is_empty() {
        return None;
    }
    let mut dec = Decimal::from_str(s)
        .or_else(|_| Decimal::from_scientific(s))
        .ok()?;
    if dec.is_zero() {
        dec = Decimal::ZERO;
    }
    let neg = dec.is_sign_negative();
    let mantissa: u128 = dec.mantissa().unsigned_abs();
    let scale: usize = dec.scale() as usize;
    if scale > 28 {
        return None;
    }

    // 29 integer digits [0..29] + 28 fractional digits [29..57].
    let mut digits = [b'0'; 57];
    let mut m = mantissa;
    let mut pos = 28 + scale;
    while m > 0 {
        digits[pos] = b'0' + (m % 10) as u8;
        m /= 10;
        if m > 0 {
            if pos == 0 {
                return None;
            }
            pos -= 1;
        }
    }

    let mut out = [0u8; 59];
    if !neg {
        out[0] = b'P';
        out[1..30].copy_from_slice(&digits[0..29]);
        out[30] = b'.';
        out[31..59].copy_from_slice(&digits[29..57]);
    } else {
        out[0] = b'N';
        for i in 0..29 {
            out[1 + i] = b'9' - (digits[i] - b'0');
        }
        out[30] = b'.';
        for i in 0..28 {
            out[31 + i] = b'9' - (digits[29 + i] - b'0');
        }
    }
    Some(out)
}

#[inline(always)]
fn is_decimal_sort_key(bytes: &[u8]) -> bool {
    if bytes.len() != 59 {
        return false;
    }
    if bytes[0] != b'P' && bytes[0] != b'N' {
        return false;
    }
    if bytes[30] != b'.' {
        return false;
    }
    bytes[1..30].iter().all(|b| b.is_ascii_digit())
        && bytes[31..59].iter().all(|b| b.is_ascii_digit())
}

#[no_mangle]
pub extern "C" fn bm_fs_decimal_sort_key(raw_dec: BmStr) -> BmStr {
    match decimal_sort_key_bytes(raw_dec.as_bytes()) {
        Some(buf) => BmStr::from_rust_bytes(&buf),
        None => BmStr::empty(),
    }
}

// ============================================================================
// RFC 3339 Millisecond Timestamp Formatting & Parsing (Hinnant Civil Calendar)
// ============================================================================

#[inline]
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let year = y + if m <= 2 { 1 } else { 0 };
    (year, m, d)
}

#[inline]
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = month as u64;
    let d = day as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

#[inline]
fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

#[inline]
fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

#[inline]
fn format_rfc3339_ms_stack(unix_ms: i64, buf: &mut [u8; 32]) -> usize {
    let unix_sec = unix_ms.div_euclid(1000);
    let ms = unix_ms.rem_euclid(1000) as u32;
    let days = unix_sec.div_euclid(86_400);
    let sec_of_day = unix_sec.rem_euclid(86_400) as u32;

    let hh = sec_of_day / 3600;
    let rem = sec_of_day % 3600;
    let mi = rem / 60;
    let ss = rem % 60;

    let (year, month, day) = civil_from_days(days);
    if (0..=9999).contains(&year) {
        let y = year as u32;
        buf[0] = b'0' + ((y / 1000) % 10) as u8;
        buf[1] = b'0' + ((y / 100) % 10) as u8;
        buf[2] = b'0' + ((y / 10) % 10) as u8;
        buf[3] = b'0' + (y % 10) as u8;
        buf[4] = b'-';
        buf[5] = b'0' + (month / 10) as u8;
        buf[6] = b'0' + (month % 10) as u8;
        buf[7] = b'-';
        buf[8] = b'0' + (day / 10) as u8;
        buf[9] = b'0' + (day % 10) as u8;
        buf[10] = b'T';
        buf[11] = b'0' + (hh / 10) as u8;
        buf[12] = b'0' + (hh % 10) as u8;
        buf[13] = b':';
        buf[14] = b'0' + (mi / 10) as u8;
        buf[15] = b'0' + (mi % 10) as u8;
        buf[16] = b':';
        buf[17] = b'0' + (ss / 10) as u8;
        buf[18] = b'0' + (ss % 10) as u8;
        buf[19] = b'.';
        buf[20] = b'0' + ((ms / 100) % 10) as u8;
        buf[21] = b'0' + ((ms / 10) % 10) as u8;
        buf[22] = b'0' + (ms % 10) as u8;
        buf[23] = b'0';
        buf[24] = b'0';
        buf[25] = b'0';
        buf[26] = b'Z';
        return 27;
    }

    let mut w = StackBufWriter::new(buf);
    let _ = write!(
        &mut w,
        "{:+05}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}000Z",
        year, month, day, hh, mi, ss, ms
    );
    w.as_bytes().len()
}

#[inline]
pub(crate) fn parse_rfc3339_ms_bytes(raw: &[u8]) -> Option<i64> {
    let mut s = raw;
    while let Some(&b) = s.first() {
        if b.is_ascii_whitespace() {
            s = &s[1..];
        } else {
            break;
        }
    }
    while let Some(&b) = s.last() {
        if b.is_ascii_whitespace() {
            s = &s[..s.len() - 1];
        } else {
            break;
        }
    }
    if s.len() < 20 {
        return None;
    }

    let mut pos = 0usize;
    let year_neg = if s[pos] == b'-' {
        pos += 1;
        true
    } else if s[pos] == b'+' {
        pos += 1;
        false
    } else {
        false
    };

    let y_start = pos;
    while pos < s.len() && s[pos].is_ascii_digit() {
        pos += 1;
    }
    let y_digits = pos - y_start;
    if y_digits < 4 || y_digits > 6 {
        return None;
    }
    let mut year_abs: i64 = 0;
    for &b in &s[y_start..pos] {
        year_abs = year_abs * 10 + (b - b'0') as i64;
    }
    let year = if year_neg { -year_abs } else { year_abs };

    let parse2 = |slice: &[u8], idx: usize| -> Option<u32> {
        if idx + 2 > slice.len() {
            return None;
        }
        let a = slice[idx];
        let b = slice[idx + 1];
        if !a.is_ascii_digit() || !b.is_ascii_digit() {
            return None;
        }
        Some(((a - b'0') as u32) * 10 + ((b - b'0') as u32))
    };

    if pos >= s.len() || s[pos] != b'-' {
        return None;
    }
    pos += 1;
    let month = parse2(s, pos)?;
    if !(1..=12).contains(&month) {
        return None;
    }
    pos += 2;

    if pos >= s.len() || s[pos] != b'-' {
        return None;
    }
    pos += 1;
    let day = parse2(s, pos)?;
    let max_day = days_in_month(year, month);
    if day < 1 || day > max_day {
        return None;
    }
    pos += 2;

    if pos >= s.len() || !matches!(s[pos], b'T' | b't') {
        return None;
    }
    pos += 1;

    let hh = parse2(s, pos)?;
    if hh > 23 {
        return None;
    }
    pos += 2;

    if pos >= s.len() || s[pos] != b':' {
        return None;
    }
    pos += 1;
    let mi = parse2(s, pos)?;
    if mi > 59 {
        return None;
    }
    pos += 2;

    if pos >= s.len() || s[pos] != b':' {
        return None;
    }
    pos += 1;
    let ss_raw = parse2(s, pos)?;
    if ss_raw > 60 {
        return None;
    }
    let ss = ss_raw.min(59);
    pos += 2;

    let mut ms: i64 = 0;
    if pos < s.len() && s[pos] == b'.' {
        pos += 1;
        let f_start = pos;
        while pos < s.len() && s[pos].is_ascii_digit() {
            pos += 1;
        }
        let f_len = pos - f_start;
        if f_len == 0 || f_len > 9 {
            return None;
        }
        let frac = &s[f_start..pos];
        let d0 = (frac[0] - b'0') as i64;
        let d1 = frac.get(1).map_or(0, |&b| (b - b'0') as i64);
        let d2 = frac.get(2).map_or(0, |&b| (b - b'0') as i64);
        ms = d0 * 100 + d1 * 10 + d2;
    }

    if pos >= s.len() {
        return None;
    }
    let tz_offset_sec: i64 = match s[pos] {
        b'Z' | b'z' => {
            pos += 1;
            0
        }
        b'+' | b'-' => {
            let sign: i64 = if s[pos] == b'+' { 1 } else { -1 };
            pos += 1;
            let tz_hh = parse2(s, pos)?;
            if tz_hh > 23 {
                return None;
            }
            pos += 2;
            if pos >= s.len() || s[pos] != b':' {
                return None;
            }
            pos += 1;
            let tz_mm = parse2(s, pos)?;
            if tz_mm > 59 {
                return None;
            }
            pos += 2;
            sign * ((tz_hh as i64) * 3600 + (tz_mm as i64) * 60)
        }
        _ => return None,
    };

    if pos != s.len() {
        return None;
    }

    let days = days_from_civil(year, month, day);
    let day_secs = (hh as i64) * 3600 + (mi as i64) * 60 + (ss as i64);
    let utc_secs = days
        .checked_mul(86_400)?
        .checked_add(day_secs - tz_offset_sec)?;
    utc_secs.checked_mul(1000)?.checked_add(ms)
}

#[no_mangle]
pub extern "C" fn bm_fs_format_rfc3339_ms(unix_ms: i64) -> BmStr {
    let mut buf = [0u8; 32];
    let len = format_rfc3339_ms_stack(unix_ms, &mut buf);
    BmStr::from_rust_bytes(&buf[..len])
}

#[no_mangle]
pub extern "C" fn bm_fs_parse_rfc3339_ms(iso: BmStr) -> i64 {
    parse_rfc3339_ms_bytes(iso.as_bytes()).unwrap_or(0)
}

// ============================================================================
// Stack-Optimized CSV Field-List Matcher
// ============================================================================

struct FieldCsv<'a> {
    wildcard: bool,
    inline: [&'a [u8]; 24],
    inline_len: usize,
    overflow: Vec<&'a [u8]>,
}

impl<'a> FieldCsv<'a> {
    fn parse(raw: &'a [u8], allow_wildcard: bool) -> Self {
        let mut trimmed = raw;
        while let Some(&b) = trimmed.first() {
            if b.is_ascii_whitespace() {
                trimmed = &trimmed[1..];
            } else {
                break;
            }
        }
        while let Some(&b) = trimmed.last() {
            if b.is_ascii_whitespace() {
                trimmed = &trimmed[..trimmed.len() - 1];
            } else {
                break;
            }
        }
        if allow_wildcard && trimmed == b"*" {
            return Self {
                wildcard: true,
                inline: [&[]; 24],
                inline_len: 0,
                overflow: Vec::new(),
            };
        }
        let mut inline = [&[][..]; 24];
        let mut inline_len = 0usize;
        let mut overflow = Vec::new();
        if !trimmed.is_empty() {
            for part in trimmed.split(|&b| b == b',') {
                let mut seg = part;
                while let Some(&b) = seg.first() {
                    if b.is_ascii_whitespace() {
                        seg = &seg[1..];
                    } else {
                        break;
                    }
                }
                while let Some(&b) = seg.last() {
                    if b.is_ascii_whitespace() {
                        seg = &seg[..seg.len() - 1];
                    } else {
                        break;
                    }
                }
                if seg.is_empty() {
                    continue;
                }
                if inline_len < inline.len() {
                    inline[inline_len] = seg;
                    inline_len += 1;
                } else {
                    overflow.push(seg);
                }
            }
        }
        Self {
            wildcard: false,
            inline,
            inline_len,
            overflow,
        }
    }

    #[inline(always)]
    fn is_empty(&self) -> bool {
        !self.wildcard && self.inline_len == 0 && self.overflow.is_empty()
    }

    #[inline(always)]
    fn matches(&self, field: &[u8], is_top_level: bool) -> bool {
        if self.wildcard {
            return true;
        }
        if !is_top_level || self.inline_len == 0 {
            return false;
        }
        for i in 0..self.inline_len {
            if self.inline[i] == field {
                return true;
            }
        }
        self.overflow.iter().any(|&s| s == field)
    }
}

// ============================================================================
// Fast SWAR JSON Streaming Cursor
// ============================================================================

struct StrToken<'a> {
    raw_quoted: &'a [u8],
    unescaped: Cow<'a, [u8]>,
}

struct FsCursor<'a> {
    bytes: &'a [u8],
    pos: usize,
    depth: usize,
}

impl<'a> FsCursor<'a> {
    #[inline(always)]
    fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            pos: 0,
            depth: 0,
        }
    }

    #[inline(always)]
    fn skip_ws(&mut self) {
        let b = self.bytes;
        while self.pos < b.len() {
            match b[self.pos] {
                b' ' | b'\t' | b'\r' | b'\n' => self.pos += 1,
                _ => break,
            }
        }
    }

    #[inline(always)]
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_hex4(&mut self) -> Result<u16, &'static str> {
        if self.pos + 4 > self.bytes.len() {
            return Err("truncated unicode escape");
        }
        let mut val: u16 = 0;
        for i in 0..4 {
            let b = self.bytes[self.pos + i];
            let d = match b {
                b'0'..=b'9' => (b - b'0') as u16,
                b'a'..=b'f' => (b - b'a' + 10) as u16,
                b'A'..=b'F' => (b - b'A' + 10) as u16,
                _ => return Err("invalid hex digit in unicode escape"),
            };
            val = (val << 4) | d;
        }
        self.pos += 4;
        Ok(val)
    }

    #[inline]
    fn read_string(&mut self) -> Result<StrToken<'a>, &'static str> {
        if self.peek() != Some(b'"') {
            return Err("expected JSON string");
        }
        let quote_start = self.pos;
        self.pos += 1;
        let inner_start = self.pos;
        let bytes = self.bytes;

        self.pos = scan_json_str_fast(bytes, inner_start);
        if self.pos >= bytes.len() {
            return Err("unterminated JSON string");
        }
        let hit = bytes[self.pos];
        if hit == b'"' {
            let inner_end = self.pos;
            self.pos += 1;
            return Ok(StrToken {
                raw_quoted: &bytes[quote_start..self.pos],
                unescaped: Cow::Borrowed(&bytes[inner_start..inner_end]),
            });
        }
        if hit < 0x20 {
            return Err("unescaped control character in JSON string");
        }

        let mut buf = Vec::with_capacity((self.pos - inner_start) + 16);
        buf.extend_from_slice(&bytes[inner_start..self.pos]);
        let mut utf8_tmp = [0u8; 4];

        loop {
            let next_hit = scan_json_str_fast(bytes, self.pos);
            if next_hit > self.pos {
                buf.extend_from_slice(&bytes[self.pos..next_hit]);
                self.pos = next_hit;
            }
            if self.pos >= bytes.len() {
                return Err("unterminated JSON string");
            }
            let b = bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Ok(StrToken {
                    raw_quoted: &bytes[quote_start..self.pos],
                    unescaped: Cow::Owned(buf),
                });
            }
            if b < 0x20 {
                return Err("unescaped control character in JSON string");
            }
            debug_assert_eq!(b, b'\\');
            self.pos += 1;
            if self.pos >= bytes.len() {
                return Err("unterminated escape sequence in JSON string");
            }
            let esc = bytes[self.pos];
            self.pos += 1;
            match esc {
                b'"' => buf.push(b'"'),
                b'\\' => buf.push(b'\\'),
                b'/' => buf.push(b'/'),
                b'b' => buf.push(0x08),
                b'f' => buf.push(0x0c),
                b'n' => buf.push(b'\n'),
                b'r' => buf.push(b'\r'),
                b't' => buf.push(b'\t'),
                b'u' => {
                    let code = self.parse_hex4()?;
                    let scalar = if (0xD800..=0xDBFF).contains(&code) {
                        if self.pos + 2 > bytes.len()
                            || bytes[self.pos] != b'\\'
                            || bytes[self.pos + 1] != b'u'
                        {
                            return Err("unpaired high surrogate in JSON string");
                        }
                        self.pos += 2;
                        let low = self.parse_hex4()?;
                        if !(0xDC00..=0xDFFF).contains(&low) {
                            return Err("invalid low surrogate in JSON string");
                        }
                        0x10000 + (((code - 0xD800) as u32) << 10) + ((low - 0xDC00) as u32)
                    } else if (0xDC00..=0xDFFF).contains(&code) {
                        return Err("lone low surrogate in JSON string");
                    } else {
                        code as u32
                    };
                    let ch =
                        char::from_u32(scalar).ok_or("invalid unicode scalar in JSON string")?;
                    buf.extend_from_slice(ch.encode_utf8(&mut utf8_tmp).as_bytes());
                }
                _ => return Err("invalid escape sequence in JSON string"),
            }
        }
    }

    #[inline]
    fn skip_string(&mut self) -> Result<(), &'static str> {
        if self.peek() != Some(b'"') {
            return Err("expected JSON string");
        }
        self.pos += 1;
        let bytes = self.bytes;
        loop {
            self.pos = scan_json_str_fast(bytes, self.pos);
            if self.pos >= bytes.len() {
                return Err("unterminated JSON string");
            }
            let b = bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Ok(());
            }
            if b < 0x20 {
                return Err("unescaped control character in JSON string");
            }
            self.pos += 1;
            if self.pos >= bytes.len() {
                return Err("unterminated escape sequence");
            }
            let esc = bytes[self.pos];
            self.pos += 1;
            match esc {
                b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => {}
                b'u' => {
                    let code = self.parse_hex4()?;
                    if (0xD800..=0xDBFF).contains(&code) {
                        if self.pos + 2 > bytes.len()
                            || bytes[self.pos] != b'\\'
                            || bytes[self.pos + 1] != b'u'
                        {
                            return Err("unpaired high surrogate");
                        }
                        self.pos += 2;
                        let low = self.parse_hex4()?;
                        if !(0xDC00..=0xDFFF).contains(&low) {
                            return Err("invalid low surrogate");
                        }
                    } else if (0xDC00..=0xDFFF).contains(&code) {
                        return Err("lone low surrogate");
                    }
                }
                _ => return Err("invalid escape sequence"),
            }
        }
    }

    #[inline]
    fn read_number_span(&mut self) -> Result<(&'a [u8], bool), &'static str> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek() {
            Some(b'0') => {
                self.pos += 1;
                if matches!(self.peek(), Some(b'0'..=b'9')) {
                    return Err("leading zero in JSON number");
                }
            }
            Some(b'1'..=b'9') => {
                self.pos += 1;
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => return Err("invalid JSON number"),
        }
        let mut is_float = false;
        if self.peek() == Some(b'.') {
            is_float = true;
            self.pos += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err("missing fractional digits in JSON number");
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            is_float = true;
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err("missing exponent digits in JSON number");
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        Ok((&self.bytes[start..self.pos], is_float))
    }

    fn skip_value(&mut self) -> Result<(), &'static str> {
        self.skip_ws();
        let Some(b) = self.peek() else {
            return Err("unexpected EOF");
        };
        match b {
            b'n' => {
                if self.bytes[self.pos..].starts_with(b"null") {
                    self.pos += 4;
                    Ok(())
                } else {
                    Err("invalid literal")
                }
            }
            b't' => {
                if self.bytes[self.pos..].starts_with(b"true") {
                    self.pos += 4;
                    Ok(())
                } else {
                    Err("invalid literal")
                }
            }
            b'f' => {
                if self.bytes[self.pos..].starts_with(b"false") {
                    self.pos += 5;
                    Ok(())
                } else {
                    Err("invalid literal")
                }
            }
            b'"' => self.skip_string(),
            b'-' | b'0'..=b'9' => {
                let _ = self.read_number_span()?;
                Ok(())
            }
            b'[' => {
                if self.depth >= MAX_FS_DEPTH {
                    return Err("JSON nesting depth exceeded");
                }
                self.depth += 1;
                self.pos += 1;
                self.skip_ws();
                if self.peek() == Some(b']') {
                    self.pos += 1;
                    self.depth -= 1;
                    return Ok(());
                }
                loop {
                    self.skip_value()?;
                    self.skip_ws();
                    match self.peek() {
                        Some(b',') => self.pos += 1,
                        Some(b']') => {
                            self.pos += 1;
                            self.depth -= 1;
                            return Ok(());
                        }
                        _ => {
                            self.depth -= 1;
                            return Err("expected ',' or ']'");
                        }
                    }
                }
            }
            b'{' => {
                if self.depth >= MAX_FS_DEPTH {
                    return Err("JSON nesting depth exceeded");
                }
                self.depth += 1;
                self.pos += 1;
                self.skip_ws();
                if self.peek() == Some(b'}') {
                    self.pos += 1;
                    self.depth -= 1;
                    return Ok(());
                }
                loop {
                    self.skip_ws();
                    self.skip_string()?;
                    self.skip_ws();
                    if self.peek() != Some(b':') {
                        self.depth -= 1;
                        return Err("expected ':'");
                    }
                    self.pos += 1;
                    self.skip_value()?;
                    self.skip_ws();
                    match self.peek() {
                        Some(b',') => self.pos += 1,
                        Some(b'}') => {
                            self.pos += 1;
                            self.depth -= 1;
                            return Ok(());
                        }
                        _ => {
                            self.depth -= 1;
                            return Err("expected ',' or '}'");
                        }
                    }
                }
            }
            _ => Err("unexpected byte in JSON"),
        }
    }
}

#[inline]
fn parse_i64_fast(num_bytes: &[u8]) -> Option<i64> {
    if num_bytes.is_empty() {
        return None;
    }
    let neg = num_bytes[0] == b'-';
    let digits = if neg { &num_bytes[1..] } else { num_bytes };
    if digits.is_empty() {
        return None;
    }
    if digits.len() <= 18 {
        let mut acc: i64 = 0;
        for &d in digits {
            if !d.is_ascii_digit() {
                return None;
            }
            acc = acc * 10 + (d - b'0') as i64;
        }
        return Some(if neg { -acc } else { acc });
    }
    std::str::from_utf8(num_bytes).ok()?.parse::<i64>().ok()
}

#[inline]
fn push_json_escaped_swar(out: &mut Vec<u8>, bytes: &[u8]) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    out.reserve(bytes.len() + 16);
    out.push(b'"');
    let mut pos = 0usize;
    let len = bytes.len();
    while pos < len {
        let hit = scan_json_str_fast(bytes, pos);
        if hit > pos {
            out.extend_from_slice(&bytes[pos..hit]);
        }
        if hit >= len {
            break;
        }
        let b = bytes[hit];
        match b {
            b'"' => out.extend_from_slice(b"\\\""),
            b'\\' => out.extend_from_slice(b"\\\\"),
            0x08 => out.extend_from_slice(b"\\b"),
            0x0c => out.extend_from_slice(b"\\f"),
            b'\n' => out.extend_from_slice(b"\\n"),
            b'\r' => out.extend_from_slice(b"\\r"),
            b'\t' => out.extend_from_slice(b"\\t"),
            _ => {
                let seq = [
                    b'\\',
                    b'u',
                    b'0',
                    b'0',
                    HEX[(b >> 4) as usize],
                    HEX[(b & 0x0f) as usize],
                ];
                out.extend_from_slice(&seq);
            }
        }
        pos = hit + 1;
    }
    out.push(b'"');
}

#[inline]
fn write_finite_f64(out: &mut Vec<u8>, f: f64) {
    if !f.is_finite() {
        out.extend_from_slice(b"0.0");
        return;
    }
    let mut stack = [0u8; 64];
    let mut w = StackBufWriter::new(&mut stack);
    let _ = write!(&mut w, "{}", f);
    let written = w.as_bytes();
    out.extend_from_slice(written);
    if !written.iter().any(|&b| b == b'.' || b == b'e' || b == b'E') {
        out.extend_from_slice(b".0");
    }
}

// ============================================================================
// Outbound Encoder: Clean Bitmunk JSON -> Firestore REST v1 `{"fields":{...}}`
// ============================================================================

fn encode_clean_object<'a>(
    cur: &mut FsCursor<'a>,
    ts_csv: &FieldCsv<'_>,
    dec_csv: &FieldCsv<'_>,
    is_top_level: bool,
    out: &mut Vec<u8>,
) -> Result<(), &'static str> {
    if cur.depth >= MAX_FS_DEPTH {
        return Err("JSON nesting depth exceeded");
    }
    cur.depth += 1;
    cur.skip_ws();
    if cur.peek() != Some(b'{') {
        cur.depth -= 1;
        return Err("expected '{'");
    }
    cur.pos += 1;
    cur.skip_ws();
    if cur.peek() == Some(b'}') {
        cur.pos += 1;
        cur.depth -= 1;
        return Ok(());
    }

    let mut first = true;
    loop {
        cur.skip_ws();
        let key_tok = match cur.read_string() {
            Ok(k) => k,
            Err(e) => {
                cur.depth -= 1;
                return Err(e);
            }
        };
        cur.skip_ws();
        if cur.peek() != Some(b':') {
            cur.depth -= 1;
            return Err("expected ':' after key");
        }
        cur.pos += 1;
        cur.skip_ws();

        if !first {
            out.push(b',');
        }
        first = false;
        out.extend_from_slice(key_tok.raw_quoted);
        out.push(b':');

        let key_bytes = key_tok.unescaped.as_ref();
        let is_dec = !dec_csv.is_empty() && dec_csv.matches(key_bytes, is_top_level);
        let is_ts = !is_dec && !ts_csv.is_empty() && ts_csv.matches(key_bytes, is_top_level);

        let res = if is_dec {
            encode_decimal_field_val(cur, ts_csv, dec_csv, out)
        } else if is_ts {
            encode_timestamp_field_val(cur, ts_csv, dec_csv, out)
        } else {
            encode_clean_value(cur, ts_csv, dec_csv, false, out)
        };
        if let Err(e) = res {
            cur.depth -= 1;
            return Err(e);
        }

        cur.skip_ws();
        match cur.peek() {
            Some(b',') => {
                cur.pos += 1;
            }
            Some(b'}') => {
                cur.pos += 1;
                cur.depth -= 1;
                return Ok(());
            }
            _ => {
                cur.depth -= 1;
                return Err("expected ',' or '}' in object");
            }
        }
    }
}

fn encode_decimal_field_val<'a>(
    cur: &mut FsCursor<'a>,
    ts_csv: &FieldCsv<'_>,
    dec_csv: &FieldCsv<'_>,
    out: &mut Vec<u8>,
) -> Result<(), &'static str> {
    cur.skip_ws();
    match cur.peek() {
        Some(b'"') => {
            let tok = cur.read_string()?;
            if let Some(sk) = decimal_sort_key_bytes(tok.unescaped.as_ref()) {
                out.extend_from_slice(b"{\"mapValue\":{\"fields\":{\"raw\":{\"stringValue\":");
                out.extend_from_slice(tok.raw_quoted);
                out.extend_from_slice(b"},\"sort\":{\"stringValue\":\"");
                out.extend_from_slice(&sk);
                out.extend_from_slice(b"\"}}}}");
            } else {
                out.extend_from_slice(b"{\"stringValue\":");
                out.extend_from_slice(tok.raw_quoted);
                out.push(b'}');
            }
            Ok(())
        }
        Some(b'-' | b'0'..=b'9') => {
            let (num_slice, is_float) = cur.read_number_span()?;
            if let Some(sk) = decimal_sort_key_bytes(num_slice) {
                out.extend_from_slice(b"{\"mapValue\":{\"fields\":{\"raw\":{\"stringValue\":\"");
                out.extend_from_slice(num_slice);
                out.extend_from_slice(b"\"},\"sort\":{\"stringValue\":\"");
                out.extend_from_slice(&sk);
                out.extend_from_slice(b"\"}}}}");
            } else {
                encode_number_slice(num_slice, is_float, out)?;
            }
            Ok(())
        }
        _ => encode_clean_value(cur, ts_csv, dec_csv, false, out),
    }
}

fn encode_timestamp_field_val<'a>(
    cur: &mut FsCursor<'a>,
    ts_csv: &FieldCsv<'_>,
    dec_csv: &FieldCsv<'_>,
    out: &mut Vec<u8>,
) -> Result<(), &'static str> {
    cur.skip_ws();
    match cur.peek() {
        Some(b'-' | b'0'..=b'9') => {
            let (num_slice, is_float) = cur.read_number_span()?;
            let ms_opt = if !is_float {
                parse_i64_fast(num_slice)
            } else {
                std::str::from_utf8(num_slice)
                    .ok()
                    .and_then(|s| s.parse::<f64>().ok())
                    .filter(|f| f.is_finite())
                    .map(|f| f as i64)
            };
            if let Some(unix_ms) = ms_opt {
                let mut rfc_buf = [0u8; 32];
                let rfc_len = format_rfc3339_ms_stack(unix_ms, &mut rfc_buf);
                out.extend_from_slice(b"{\"timestampValue\":\"");
                out.extend_from_slice(&rfc_buf[..rfc_len]);
                out.extend_from_slice(b"\"}");
                Ok(())
            } else {
                encode_number_slice(num_slice, is_float, out)
            }
        }
        Some(b'"') => {
            let tok = cur.read_string()?;
            out.extend_from_slice(b"{\"timestampValue\":");
            out.extend_from_slice(tok.raw_quoted);
            out.push(b'}');
            Ok(())
        }
        _ => encode_clean_value(cur, ts_csv, dec_csv, false, out),
    }
}

#[inline]
fn encode_number_slice(
    num_slice: &[u8],
    is_float: bool,
    out: &mut Vec<u8>,
) -> Result<(), &'static str> {
    if !is_float && num_slice != b"-0" {
        if let Some(v) = parse_i64_fast(num_slice) {
            let mut stk = [0u8; 24];
            let s = fmt_i64_stack(v, &mut stk);
            out.extend_from_slice(b"{\"integerValue\":\"");
            out.extend_from_slice(s);
            out.extend_from_slice(b"\"}");
            return Ok(());
        }
    }
    let f = std::str::from_utf8(num_slice)
        .ok()
        .and_then(|s| s.parse::<f64>().ok())
        .ok_or("invalid JSON float")?;
    if !f.is_finite() {
        return Err("non-finite JSON number");
    }
    out.extend_from_slice(b"{\"doubleValue\":");
    write_finite_f64(out, f);
    out.push(b'}');
    Ok(())
}

fn encode_clean_value<'a>(
    cur: &mut FsCursor<'a>,
    ts_csv: &FieldCsv<'_>,
    dec_csv: &FieldCsv<'_>,
    in_array: bool,
    out: &mut Vec<u8>,
) -> Result<(), &'static str> {
    cur.skip_ws();
    let Some(b) = cur.peek() else {
        return Err("unexpected EOF in JSON value");
    };
    match b {
        b'n' => {
            if cur.bytes[cur.pos..].starts_with(b"null") {
                cur.pos += 4;
                out.extend_from_slice(b"{\"nullValue\":null}");
                Ok(())
            } else {
                Err("invalid literal")
            }
        }
        b't' => {
            if cur.bytes[cur.pos..].starts_with(b"true") {
                cur.pos += 4;
                out.extend_from_slice(b"{\"booleanValue\":true}");
                Ok(())
            } else {
                Err("invalid literal")
            }
        }
        b'f' => {
            if cur.bytes[cur.pos..].starts_with(b"false") {
                cur.pos += 5;
                out.extend_from_slice(b"{\"booleanValue\":false}");
                Ok(())
            } else {
                Err("invalid literal")
            }
        }
        b'"' => {
            let tok = cur.read_string()?;
            out.extend_from_slice(b"{\"stringValue\":");
            out.extend_from_slice(tok.raw_quoted);
            out.push(b'}');
            Ok(())
        }
        b'-' | b'0'..=b'9' => {
            let (num_slice, is_float) = cur.read_number_span()?;
            encode_number_slice(num_slice, is_float, out)
        }
        b'[' => {
            if cur.depth >= MAX_FS_DEPTH {
                return Err("JSON nesting depth exceeded");
            }
            cur.depth += 1;
            cur.pos += 1;
            if in_array {
                out.extend_from_slice(
                    b"{\"mapValue\":{\"fields\":{\"_items\":{\"arrayValue\":{\"values\":[",
                );
            } else {
                out.extend_from_slice(b"{\"arrayValue\":{\"values\":[");
            }
            cur.skip_ws();
            if cur.peek() == Some(b']') {
                cur.pos += 1;
                cur.depth -= 1;
                if in_array {
                    out.extend_from_slice(b"]}}}}}");
                } else {
                    out.extend_from_slice(b"]}}");
                }
                return Ok(());
            }
            let mut first = true;
            loop {
                if !first {
                    out.push(b',');
                }
                first = false;
                if let Err(e) = encode_clean_value(cur, ts_csv, dec_csv, true, out) {
                    cur.depth -= 1;
                    return Err(e);
                }
                cur.skip_ws();
                match cur.peek() {
                    Some(b',') => cur.pos += 1,
                    Some(b']') => {
                        cur.pos += 1;
                        cur.depth -= 1;
                        if in_array {
                            out.extend_from_slice(b"]}}}}}");
                        } else {
                            out.extend_from_slice(b"]}}");
                        }
                        return Ok(());
                    }
                    _ => {
                        cur.depth -= 1;
                        return Err("expected ',' or ']' in array");
                    }
                }
            }
        }
        b'{' => {
            out.extend_from_slice(b"{\"mapValue\":{\"fields\":{");
            encode_clean_object(cur, ts_csv, dec_csv, false, out)?;
            out.extend_from_slice(b"}}}");
            Ok(())
        }
        _ => Err("unexpected byte in JSON value"),
    }
}

#[no_mangle]
pub extern "C" fn bm_fs_encode_fields(
    clean_json: BmStr,
    ts_fields_csv: BmStr,
    dec_fields_csv: BmStr,
) -> BmStr {
    let bytes = clean_json.as_bytes();
    if !is_valid_utf8_fast(bytes) {
        return BmStr::empty();
    }
    let ts_csv = FieldCsv::parse(ts_fields_csv.as_bytes(), true);
    let dec_csv = FieldCsv::parse(dec_fields_csv.as_bytes(), false);

    let mut cur = FsCursor::new(bytes);
    let mut out = Vec::with_capacity(bytes.len() * 2 + 32);
    out.extend_from_slice(b"{\"fields\":{");
    if encode_clean_object(&mut cur, &ts_csv, &dec_csv, true, &mut out).is_err() {
        return BmStr::empty();
    }
    cur.skip_ws();
    if cur.pos != bytes.len() {
        return BmStr::empty();
    }
    out.extend_from_slice(b"}}");
    BmStr::from_rust_bytes(&out)
}

// ============================================================================
// Inbound Decoder: Firestore REST v1 Document / BatchGet / RunQuery -> Clean JSON
// ============================================================================

#[derive(Copy, Clone, PartialEq, Eq)]
enum DecodedValKind {
    Other,
    ArrayValue,
    StringValue { is_sort_key: bool },
}

#[inline]
fn extract_doc_id_and_path(full_name: &[u8]) -> (&[u8], &[u8]) {
    const MARKER: &[u8] = b"/documents/";
    let rel_path = if let Some(idx) = full_name
        .windows(MARKER.len())
        .position(|w| w == MARKER)
    {
        &full_name[idx + MARKER.len()..]
    } else {
        full_name
    };
    let id = match rel_path.iter().rposition(|&b| b == b'/') {
        Some(pos) => &rel_path[pos + 1..],
        None => rel_path,
    };
    (id, rel_path)
}

fn write_error_envelope(code: i64, status: &[u8], message: &[u8]) -> BmStr {
    let mut out = Vec::with_capacity(96 + status.len() + message.len());
    out.extend_from_slice(b"{\"ok\":false,\"code\":");
    let mut stk = [0u8; 24];
    out.extend_from_slice(fmt_i64_stack(code, &mut stk));
    out.extend_from_slice(b",\"status\":");
    push_json_escaped_swar(&mut out, status);
    out.extend_from_slice(b",\"message\":");
    push_json_escaped_swar(&mut out, message);
    out.push(b'}');
    BmStr::from_rust_bytes(&out)
}

fn parse_error_obj<'a>(cur: &mut FsCursor<'a>) -> Result<(i64, Vec<u8>, Vec<u8>), &'static str> {
    cur.skip_ws();
    if cur.peek() != Some(b'{') {
        return Err("expected error object");
    }
    cur.pos += 1;
    cur.skip_ws();
    let mut code: i64 = 0;
    let mut status: Vec<u8> = Vec::new();
    let mut message: Vec<u8> = Vec::new();
    if cur.peek() == Some(b'}') {
        cur.pos += 1;
        return Ok((code, status, message));
    }
    loop {
        cur.skip_ws();
        let k = cur.read_string()?;
        cur.skip_ws();
        if cur.peek() != Some(b':') {
            return Err("expected ':' in error object");
        }
        cur.pos += 1;
        cur.skip_ws();
        match k.unescaped.as_ref() {
            b"code" => {
                if matches!(cur.peek(), Some(b'-' | b'0'..=b'9')) {
                    let (ns, _) = cur.read_number_span()?;
                    code = parse_i64_fast(ns).unwrap_or(0);
                } else {
                    cur.skip_value()?;
                }
            }
            b"status" => {
                if cur.peek() == Some(b'"') {
                    let v = cur.read_string()?;
                    status = v.unescaped.into_owned();
                } else {
                    cur.skip_value()?;
                }
            }
            b"message" => {
                if cur.peek() == Some(b'"') {
                    let v = cur.read_string()?;
                    message = v.unescaped.into_owned();
                } else {
                    cur.skip_value()?;
                }
            }
            _ => cur.skip_value()?,
        }
        cur.skip_ws();
        match cur.peek() {
            Some(b',') => cur.pos += 1,
            Some(b'}') => {
                cur.pos += 1;
                return Ok((code, status, message));
            }
            _ => return Err("expected ',' or '}' in error object"),
        }
    }
}

fn decode_fs_fields_map<'a>(
    cur: &mut FsCursor<'a>,
    ts_csv: &FieldCsv<'_>,
    is_top_level_doc: bool,
    out: &mut Vec<u8>,
) -> Result<DecodedValKind, &'static str> {
    if cur.depth >= MAX_FS_DEPTH {
        return Err("JSON nesting depth exceeded");
    }
    cur.depth += 1;
    cur.skip_ws();
    if cur.peek() != Some(b'{') {
        cur.depth -= 1;
        return Err("expected '{' for fields map");
    }
    let map_start = out.len();
    out.push(b'{');
    cur.pos += 1;
    cur.skip_ws();
    if cur.peek() == Some(b'}') {
        cur.pos += 1;
        cur.depth -= 1;
        out.push(b'}');
        return Ok(DecodedValKind::Other);
    }

    let mut count = 0usize;
    let mut items_arr_span: Option<(usize, usize)> = None;
    let mut raw_str_span: Option<(usize, usize)> = None;
    let mut saw_valid_sort_key = false;

    loop {
        cur.skip_ws();
        let key_tok = match cur.read_string() {
            Ok(k) => k,
            Err(e) => {
                cur.depth -= 1;
                return Err(e);
            }
        };
        cur.skip_ws();
        if cur.peek() != Some(b':') {
            cur.depth -= 1;
            return Err("expected ':' after field key");
        }
        cur.pos += 1;

        if count > 0 {
            out.push(b',');
        }
        out.extend_from_slice(key_tok.raw_quoted);
        out.push(b':');

        let key_bytes = key_tok.unescaped.as_ref();
        let convert_ts = ts_csv.matches(key_bytes, is_top_level_doc);
        let check_sort = !is_top_level_doc && count < 2 && key_bytes == b"sort";
        let val_start = out.len();
        let vkind = match decode_fs_value(cur, ts_csv, convert_ts, check_sort, out) {
            Ok(vk) => vk,
            Err(e) => {
                cur.depth -= 1;
                return Err(e);
            }
        };
        let val_end = out.len();

        if !is_top_level_doc && count < 2 {
            if count == 0 && key_bytes == b"_items" && vkind == DecodedValKind::ArrayValue {
                items_arr_span = Some((val_start, val_end));
            } else if key_bytes == b"raw"
                && matches!(vkind, DecodedValKind::StringValue { .. })
            {
                raw_str_span = Some((val_start, val_end));
            } else if key_bytes == b"sort"
                && matches!(vkind, DecodedValKind::StringValue { is_sort_key: true })
            {
                saw_valid_sort_key = true;
            }
        }
        count += 1;

        cur.skip_ws();
        match cur.peek() {
            Some(b',') => cur.pos += 1,
            Some(b'}') => {
                cur.pos += 1;
                cur.depth -= 1;
                out.push(b'}');
                if !is_top_level_doc {
                    if count == 1 {
                        if let Some((as_start, as_end)) = items_arr_span {
                            let len = as_end - as_start;
                            out.copy_within(as_start..as_end, map_start);
                            out.truncate(map_start + len);
                            return Ok(DecodedValKind::ArrayValue);
                        }
                    } else if count == 2 && saw_valid_sort_key {
                        if let Some((rs, re)) = raw_str_span {
                            let len = re - rs;
                            out.copy_within(rs..re, map_start);
                            out.truncate(map_start + len);
                            return Ok(DecodedValKind::Other);
                        }
                    }
                }
                return Ok(DecodedValKind::Other);
            }
            _ => {
                cur.depth -= 1;
                return Err("expected ',' or '}' in fields map");
            }
        }
    }
}

fn decode_geopoint<'a>(cur: &mut FsCursor<'a>, out: &mut Vec<u8>) -> Result<(), &'static str> {
    cur.skip_ws();
    if cur.peek() != Some(b'{') {
        return Err("expected '{' for geoPointValue");
    }
    cur.pos += 1;
    cur.skip_ws();
    let mut lat: f64 = 0.0;
    let mut lng: f64 = 0.0;
    if cur.peek() != Some(b'}') {
        loop {
            cur.skip_ws();
            let k = cur.read_string()?;
            cur.skip_ws();
            if cur.peek() != Some(b':') {
                return Err("expected ':' in geoPointValue");
            }
            cur.pos += 1;
            cur.skip_ws();
            let kb = k.unescaped.as_ref();
            if kb == b"latitude" || kb == b"longitude" {
                let parsed = match cur.peek() {
                    Some(b'-' | b'0'..=b'9') => {
                        let (ns, _) = cur.read_number_span()?;
                        std::str::from_utf8(ns)
                            .ok()
                            .and_then(|s| s.parse::<f64>().ok())
                            .filter(|f| f.is_finite())
                            .unwrap_or(0.0)
                    }
                    Some(b'"') => {
                        let st = cur.read_string()?;
                        std::str::from_utf8(st.unescaped.as_ref())
                            .ok()
                            .and_then(|s| s.trim().parse::<f64>().ok())
                            .filter(|f| f.is_finite())
                            .unwrap_or(0.0)
                    }
                    _ => {
                        cur.skip_value()?;
                        0.0
                    }
                };
                if kb == b"latitude" {
                    lat = parsed;
                } else {
                    lng = parsed;
                }
            } else {
                cur.skip_value()?;
            }
            cur.skip_ws();
            match cur.peek() {
                Some(b',') => cur.pos += 1,
                Some(b'}') => {
                    cur.pos += 1;
                    break;
                }
                _ => return Err("expected ',' or '}' in geoPointValue"),
            }
        }
    } else {
        cur.pos += 1;
    }
    out.extend_from_slice(b"{\"latitude\":");
    write_finite_f64(out, lat);
    out.extend_from_slice(b",\"longitude\":");
    write_finite_f64(out, lng);
    out.push(b'}');
    Ok(())
}

fn decode_fs_array_obj<'a>(
    cur: &mut FsCursor<'a>,
    ts_csv: &FieldCsv<'_>,
    out: &mut Vec<u8>,
) -> Result<(), &'static str> {
    if cur.depth >= MAX_FS_DEPTH {
        return Err("JSON nesting depth exceeded");
    }
    cur.depth += 1;
    cur.skip_ws();
    if cur.peek() != Some(b'{') {
        cur.depth -= 1;
        return Err("expected '{' for arrayValue");
    }
    cur.pos += 1;
    cur.skip_ws();
    if cur.peek() == Some(b'}') {
        cur.pos += 1;
        cur.depth -= 1;
        out.extend_from_slice(b"[]");
        return Ok(());
    }

    let mut wrote_array = false;
    loop {
        cur.skip_ws();
        let k = match cur.read_string() {
            Ok(v) => v,
            Err(e) => {
                cur.depth -= 1;
                return Err(e);
            }
        };
        cur.skip_ws();
        if cur.peek() != Some(b':') {
            cur.depth -= 1;
            return Err("expected ':' in arrayValue");
        }
        cur.pos += 1;
        cur.skip_ws();

        if !wrote_array && k.unescaped.as_ref() == b"values" {
            if cur.peek() == Some(b'n') && cur.bytes[cur.pos..].starts_with(b"null") {
                cur.pos += 4;
                out.extend_from_slice(b"[]");
                wrote_array = true;
            } else if cur.peek() == Some(b'[') {
                cur.pos += 1;
                out.push(b'[');
                cur.skip_ws();
                if cur.peek() == Some(b']') {
                    cur.pos += 1;
                    out.push(b']');
                } else {
                    let mut first = true;
                    loop {
                        if !first {
                            out.push(b',');
                        }
                        first = false;
                        if let Err(e) =
                            decode_fs_value(cur, ts_csv, ts_csv.wildcard, false, out)
                        {
                            cur.depth -= 1;
                            return Err(e);
                        }
                        cur.skip_ws();
                        match cur.peek() {
                            Some(b',') => cur.pos += 1,
                            Some(b']') => {
                                cur.pos += 1;
                                out.push(b']');
                                break;
                            }
                            _ => {
                                cur.depth -= 1;
                                return Err("expected ',' or ']' in arrayValue.values");
                            }
                        }
                    }
                }
                wrote_array = true;
            } else {
                cur.depth -= 1;
                return Err("expected array for arrayValue.values");
            }
        } else if let Err(e) = cur.skip_value() {
            cur.depth -= 1;
            return Err(e);
        }

        cur.skip_ws();
        match cur.peek() {
            Some(b',') => cur.pos += 1,
            Some(b'}') => {
                cur.pos += 1;
                cur.depth -= 1;
                if !wrote_array {
                    out.extend_from_slice(b"[]");
                }
                return Ok(());
            }
            _ => {
                cur.depth -= 1;
                return Err("expected ',' or '}' in arrayValue");
            }
        }
    }
}

fn decode_fs_map_obj<'a>(
    cur: &mut FsCursor<'a>,
    ts_csv: &FieldCsv<'_>,
    out: &mut Vec<u8>,
) -> Result<DecodedValKind, &'static str> {
    if cur.depth >= MAX_FS_DEPTH {
        return Err("JSON nesting depth exceeded");
    }
    cur.depth += 1;
    cur.skip_ws();
    if cur.peek() != Some(b'{') {
        cur.depth -= 1;
        return Err("expected '{' for mapValue");
    }
    cur.pos += 1;
    cur.skip_ws();
    if cur.peek() == Some(b'}') {
        cur.pos += 1;
        cur.depth -= 1;
        out.extend_from_slice(b"{}");
        return Ok(DecodedValKind::Other);
    }

    let mut wrote_map = false;
    let mut kind = DecodedValKind::Other;
    loop {
        cur.skip_ws();
        let k = match cur.read_string() {
            Ok(v) => v,
            Err(e) => {
                cur.depth -= 1;
                return Err(e);
            }
        };
        cur.skip_ws();
        if cur.peek() != Some(b':') {
            cur.depth -= 1;
            return Err("expected ':' in mapValue");
        }
        cur.pos += 1;
        cur.skip_ws();

        if !wrote_map && k.unescaped.as_ref() == b"fields" {
            if cur.peek() == Some(b'n') && cur.bytes[cur.pos..].starts_with(b"null") {
                cur.pos += 4;
                out.extend_from_slice(b"{}");
                wrote_map = true;
            } else {
                kind = match decode_fs_fields_map(cur, ts_csv, false, out) {
                    Ok(vk) => vk,
                    Err(e) => {
                        cur.depth -= 1;
                        return Err(e);
                    }
                };
                wrote_map = true;
            }
        } else if let Err(e) = cur.skip_value() {
            cur.depth -= 1;
            return Err(e);
        }

        cur.skip_ws();
        match cur.peek() {
            Some(b',') => cur.pos += 1,
            Some(b'}') => {
                cur.pos += 1;
                cur.depth -= 1;
                if !wrote_map {
                    out.extend_from_slice(b"{}");
                }
                return Ok(kind);
            }
            _ => {
                cur.depth -= 1;
                return Err("expected ',' or '}' in mapValue");
            }
        }
    }
}

fn decode_fs_value<'a>(
    cur: &mut FsCursor<'a>,
    ts_csv: &FieldCsv<'_>,
    convert_ts: bool,
    check_sort_key: bool,
    out: &mut Vec<u8>,
) -> Result<DecodedValKind, &'static str> {
    if cur.depth >= MAX_FS_DEPTH {
        return Err("JSON nesting depth exceeded");
    }
    cur.depth += 1;
    cur.skip_ws();
    if cur.peek() != Some(b'{') {
        cur.depth -= 1;
        return Err("expected '{' for Firestore Value");
    }
    cur.pos += 1;
    cur.skip_ws();
    if cur.peek() == Some(b'}') {
        cur.pos += 1;
        cur.depth -= 1;
        out.extend_from_slice(b"null");
        return Ok(DecodedValKind::Other);
    }

    let mut emitted = false;
    let mut kind = DecodedValKind::Other;

    loop {
        cur.skip_ws();
        let vtag = match cur.read_string() {
            Ok(t) => t,
            Err(e) => {
                cur.depth -= 1;
                return Err(e);
            }
        };
        cur.skip_ws();
        if cur.peek() != Some(b':') {
            cur.depth -= 1;
            return Err("expected ':' in Firestore Value");
        }
        cur.pos += 1;
        cur.skip_ws();

        if !emitted {
            let res: Result<DecodedValKind, &'static str> = match vtag.unescaped.as_ref() {
                b"stringValue" => {
                    let st = cur.read_string()?;
                    out.extend_from_slice(st.raw_quoted);
                    let is_sk = check_sort_key && is_decimal_sort_key(st.unescaped.as_ref());
                    Ok(DecodedValKind::StringValue { is_sort_key: is_sk })
                }
                b"integerValue" => {
                    match cur.peek() {
                        Some(b'"') => {
                            let st = cur.read_string()?;
                            let trimmed = std::str::from_utf8(st.unescaped.as_ref())
                                .ok()
                                .map(|s| s.trim().as_bytes())
                                .unwrap_or(b"");
                            if let Some(iv) = parse_i64_fast(trimmed) {
                                let mut stk = [0u8; 24];
                                out.extend_from_slice(fmt_i64_stack(iv, &mut stk));
                            } else {
                                out.push(b'0');
                            }
                        }
                        Some(b'-' | b'0'..=b'9') => {
                            let (ns, _) = cur.read_number_span()?;
                            if let Some(iv) = parse_i64_fast(ns) {
                                let mut stk = [0u8; 24];
                                out.extend_from_slice(fmt_i64_stack(iv, &mut stk));
                            } else {
                                out.push(b'0');
                            }
                        }
                        _ => {
                            cur.skip_value()?;
                            out.push(b'0');
                        }
                    }
                    Ok(DecodedValKind::Other)
                }
                b"doubleValue" => {
                    match cur.peek() {
                        Some(b'-' | b'0'..=b'9') => {
                            let (ns, _) = cur.read_number_span()?;
                            let f = std::str::from_utf8(ns)
                                .ok()
                                .and_then(|s| s.parse::<f64>().ok())
                                .unwrap_or(0.0);
                            write_finite_f64(out, f);
                        }
                        Some(b'"') => {
                            let st = cur.read_string()?;
                            let f = std::str::from_utf8(st.unescaped.as_ref())
                                .ok()
                                .and_then(|s| s.trim().parse::<f64>().ok())
                                .filter(|v| v.is_finite())
                                .unwrap_or(0.0);
                            write_finite_f64(out, f);
                        }
                        _ => {
                            cur.skip_value()?;
                            out.extend_from_slice(b"0.0");
                        }
                    }
                    Ok(DecodedValKind::Other)
                }
                b"booleanValue" => {
                    if cur.bytes[cur.pos..].starts_with(b"true") {
                        cur.pos += 4;
                        out.extend_from_slice(b"true");
                    } else if cur.bytes[cur.pos..].starts_with(b"false") {
                        cur.pos += 5;
                        out.extend_from_slice(b"false");
                    } else {
                        cur.skip_value()?;
                        out.extend_from_slice(b"false");
                    }
                    Ok(DecodedValKind::Other)
                }
                b"nullValue" => {
                    cur.skip_value()?;
                    out.extend_from_slice(b"null");
                    Ok(DecodedValKind::Other)
                }
                b"timestampValue" => {
                    let st = cur.read_string()?;
                    if convert_ts {
                        let ms = parse_rfc3339_ms_bytes(st.unescaped.as_ref()).unwrap_or(0);
                        let mut stk = [0u8; 24];
                        out.extend_from_slice(fmt_i64_stack(ms, &mut stk));
                    } else {
                        out.extend_from_slice(st.raw_quoted);
                    }
                    Ok(DecodedValKind::Other)
                }
                b"referenceValue" | b"bytesValue" => {
                    let st = cur.read_string()?;
                    out.extend_from_slice(st.raw_quoted);
                    Ok(DecodedValKind::Other)
                }
                b"geoPointValue" => {
                    decode_geopoint(cur, out)?;
                    Ok(DecodedValKind::Other)
                }
                b"arrayValue" => {
                    decode_fs_array_obj(cur, ts_csv, out)?;
                    Ok(DecodedValKind::ArrayValue)
                }
                b"mapValue" => decode_fs_map_obj(cur, ts_csv, out),
                _ => {
                    cur.skip_value()?;
                    out.extend_from_slice(b"null");
                    Ok(DecodedValKind::Other)
                }
            };
            match res {
                Ok(vk) => {
                    kind = vk;
                    emitted = true;
                }
                Err(e) => {
                    cur.depth -= 1;
                    return Err(e);
                }
            }
        } else if let Err(e) = cur.skip_value() {
            cur.depth -= 1;
            return Err(e);
        }

        cur.skip_ws();
        match cur.peek() {
            Some(b',') => cur.pos += 1,
            Some(b'}') => {
                cur.pos += 1;
                cur.depth -= 1;
                if !emitted {
                    out.extend_from_slice(b"null");
                }
                return Ok(kind);
            }
            _ => {
                cur.depth -= 1;
                return Err("expected ',' or '}' in Firestore Value");
            }
        }
    }
}

enum DocOrError<'a> {
    Doc {
        name: Cow<'a, [u8]>,
        create_time_ms: i64,
        update_time_ms: i64,
        update_token: Cow<'a, [u8]>,
    },
    Error {
        code: i64,
        status: Vec<u8>,
        message: Vec<u8>,
    },
}

fn parse_fs_document_into<'a>(
    cur: &mut FsCursor<'a>,
    ts_csv: &FieldCsv<'_>,
    allow_top_error: bool,
    scratch_data: &mut Vec<u8>,
) -> Result<DocOrError<'a>, &'static str> {
    cur.skip_ws();
    if cur.peek() != Some(b'{') {
        return Err("expected '{' for Firestore Document");
    }
    cur.pos += 1;
    cur.skip_ws();
    scratch_data.clear();

    let mut name: Cow<'a, [u8]> = Cow::Borrowed(b"");
    let mut create_time_ms: i64 = 0;
    let mut update_time_ms: i64 = 0;
    let mut update_token: Cow<'a, [u8]> = Cow::Borrowed(b"");
    let mut saw_fields = false;

    if cur.peek() == Some(b'}') {
        cur.pos += 1;
        scratch_data.extend_from_slice(b"{}");
        return Ok(DocOrError::Doc {
            name,
            create_time_ms,
            update_time_ms,
            update_token,
        });
    }

    loop {
        cur.skip_ws();
        let k = cur.read_string()?;
        cur.skip_ws();
        if cur.peek() != Some(b':') {
            return Err("expected ':' in Document");
        }
        cur.pos += 1;
        cur.skip_ws();

        match k.unescaped.as_ref() {
            b"error" if allow_top_error => {
                let (code, status, message) = parse_error_obj(cur)?;
                // Drain remaining top-level keys in error envelope if any.
                loop {
                    cur.skip_ws();
                    match cur.peek() {
                        Some(b',') => {
                            cur.pos += 1;
                            cur.skip_ws();
                            cur.skip_string()?;
                            cur.skip_ws();
                            if cur.peek() != Some(b':') {
                                return Err("expected ':'");
                            }
                            cur.pos += 1;
                            cur.skip_value()?;
                        }
                        Some(b'}') => {
                            cur.pos += 1;
                            break;
                        }
                        _ => return Err("expected ',' or '}'"),
                    }
                }
                return Ok(DocOrError::Error {
                    code,
                    status,
                    message,
                });
            }
            b"name" => {
                if cur.peek() == Some(b'"') {
                    name = cur.read_string()?.unescaped;
                } else {
                    cur.skip_value()?;
                }
            }
            b"createTime" => {
                if cur.peek() == Some(b'"') {
                    let st = cur.read_string()?;
                    create_time_ms = parse_rfc3339_ms_bytes(st.unescaped.as_ref()).unwrap_or(0);
                } else {
                    cur.skip_value()?;
                }
            }
            b"updateTime" => {
                if cur.peek() == Some(b'"') {
                    let st = cur.read_string()?;
                    update_time_ms = parse_rfc3339_ms_bytes(st.unescaped.as_ref()).unwrap_or(0);
                    update_token = st.unescaped;
                } else {
                    cur.skip_value()?;
                }
            }
            b"fields" => {
                if cur.peek() == Some(b'n') && cur.bytes[cur.pos..].starts_with(b"null") {
                    cur.pos += 4;
                    scratch_data.clear();
                    scratch_data.extend_from_slice(b"{}");
                } else {
                    scratch_data.clear();
                    let _ = decode_fs_fields_map(cur, ts_csv, true, scratch_data)?;
                }
                saw_fields = true;
            }
            _ => cur.skip_value()?,
        }

        cur.skip_ws();
        match cur.peek() {
            Some(b',') => cur.pos += 1,
            Some(b'}') => {
                cur.pos += 1;
                if !saw_fields {
                    scratch_data.clear();
                    scratch_data.extend_from_slice(b"{}");
                }
                return Ok(DocOrError::Doc {
                    name,
                    create_time_ms,
                    update_time_ms,
                    update_token,
                });
            }
            _ => return Err("expected ',' or '}' in Document"),
        }
    }
}

fn append_decoded_doc_entry(
    out: &mut Vec<u8>,
    with_found_field: Option<bool>,
    name: &[u8],
    create_time_ms: i64,
    update_time_ms: i64,
    update_token: &[u8],
    data_json: &[u8],
) {
    let (id, rel_path) = extract_doc_id_and_path(name);
    let mut stk = [0u8; 24];
    out.push(b'{');
    if let Some(found) = with_found_field {
        if found {
            out.extend_from_slice(b"\"found\":true,");
        } else {
            out.extend_from_slice(b"\"found\":false,");
        }
    } else {
        out.extend_from_slice(b"\"ok\":true,");
    }
    out.extend_from_slice(b"\"id\":");
    push_json_escaped_swar(out, id);
    out.extend_from_slice(b",\"path\":");
    push_json_escaped_swar(out, rel_path);
    out.extend_from_slice(b",\"create_time_ms\":");
    out.extend_from_slice(fmt_i64_stack(create_time_ms, &mut stk));
    out.extend_from_slice(b",\"update_time_ms\":");
    out.extend_from_slice(fmt_i64_stack(update_time_ms, &mut stk));
    out.extend_from_slice(b",\"update_token\":");
    push_json_escaped_swar(out, update_token);
    out.extend_from_slice(b",\"data_json\":");
    push_json_escaped_swar(out, data_json);
    out.push(b'}');
}

#[no_mangle]
pub extern "C" fn bm_fs_decode_doc(fs_doc_json: BmStr, ts_fields_csv: BmStr) -> BmStr {
    let bytes = fs_doc_json.as_bytes();
    if !is_valid_utf8_fast(bytes) {
        return write_error_envelope(0, b"INVALID_UTF8", b"invalid UTF-8 in Firestore response");
    }
    let ts_csv = FieldCsv::parse(ts_fields_csv.as_bytes(), true);
    let mut cur = FsCursor::new(bytes);
    cur.skip_ws();

    let mut is_single_elem_arr = false;
    if cur.peek() == Some(b'[') {
        cur.pos += 1;
        cur.skip_ws();
        is_single_elem_arr = true;
    }

    let mut scratch_data = Vec::with_capacity(bytes.len() / 2 + 32);
    let parsed = match parse_fs_document_into(&mut cur, &ts_csv, true, &mut scratch_data) {
        Ok(v) => v,
        Err(msg) => return write_error_envelope(0, b"INVALID_JSON", msg.as_bytes()),
    };

    if is_single_elem_arr {
        cur.skip_ws();
        if cur.peek() == Some(b']') {
            cur.pos += 1;
        } else {
            return write_error_envelope(
                0,
                b"INVALID_JSON",
                b"expected single-element array or object",
            );
        }
    }
    cur.skip_ws();
    if cur.pos != bytes.len() {
        return write_error_envelope(0, b"INVALID_JSON", b"trailing characters after JSON");
    }

    match parsed {
        DocOrError::Error {
            code,
            status,
            message,
        } => write_error_envelope(code, &status, &message),
        DocOrError::Doc {
            name,
            create_time_ms,
            update_time_ms,
            update_token,
        } => {
            let mut out = Vec::with_capacity(scratch_data.len() + 192);
            append_decoded_doc_entry(
                &mut out,
                None,
                name.as_ref(),
                create_time_ms,
                update_time_ms,
                update_token.as_ref(),
                &scratch_data,
            );
            BmStr::from_rust_bytes(&out)
        }
    }
}

fn decode_stream_array(
    raw_bytes: &[u8],
    ts_csv: &FieldCsv<'_>,
    is_batch_get: bool,
) -> BmStr {
    if !is_valid_utf8_fast(raw_bytes) {
        return write_error_envelope(0, b"INVALID_UTF8", b"invalid UTF-8 in Firestore response");
    }
    let mut cur = FsCursor::new(raw_bytes);
    cur.skip_ws();

    // Direct error object `{"error": ...}` instead of array `[...]`.
    if cur.peek() == Some(b'{') {
        let mut scratch = Vec::new();
        return match parse_fs_document_into(&mut cur, ts_csv, true, &mut scratch) {
            Ok(DocOrError::Error {
                code,
                status,
                message,
            }) => write_error_envelope(code, &status, &message),
            Ok(DocOrError::Doc { .. }) => {
                write_error_envelope(0, b"INVALID_JSON", b"expected JSON array response")
            }
            Err(msg) => write_error_envelope(0, b"INVALID_JSON", msg.as_bytes()),
        };
    }

    if cur.peek() != Some(b'[') {
        return write_error_envelope(0, b"INVALID_JSON", b"expected JSON array response");
    }
    cur.pos += 1;
    cur.skip_ws();

    let mut transaction: Cow<'_, [u8]> = Cow::Borrowed(b"");
    let mut docs_buf = Vec::with_capacity(raw_bytes.len() / 2 + 64);
    docs_buf.push(b'[');
    let mut docs_count = 0usize;
    let mut scratch_data = Vec::with_capacity(512);

    if cur.peek() == Some(b']') {
        cur.pos += 1;
    } else {
        loop {
            cur.skip_ws();
            if cur.peek() != Some(b'{') {
                return write_error_envelope(0, b"INVALID_JSON", b"expected frame object in array");
            }
            cur.pos += 1;
            cur.skip_ws();

            if cur.peek() == Some(b'}') {
                cur.pos += 1;
            } else {
                loop {
                    cur.skip_ws();
                    let fk = match cur.read_string() {
                        Ok(k) => k,
                        Err(msg) => return write_error_envelope(0, b"INVALID_JSON", msg.as_bytes()),
                    };
                    cur.skip_ws();
                    if cur.peek() != Some(b':') {
                        return write_error_envelope(0, b"INVALID_JSON", b"expected ':' in frame");
                    }
                    cur.pos += 1;
                    cur.skip_ws();

                    match fk.unescaped.as_ref() {
                        b"error" => match parse_error_obj(&mut cur) {
                            Ok((code, status, message)) => {
                                return write_error_envelope(code, &status, &message);
                            }
                            Err(msg) => {
                                return write_error_envelope(0, b"INVALID_JSON", msg.as_bytes());
                            }
                        },
                        b"transaction" => {
                            if cur.peek() == Some(b'"') {
                                match cur.read_string() {
                                    Ok(st) => {
                                        if transaction.is_empty() && !st.unescaped.is_empty() {
                                            transaction = st.unescaped;
                                        }
                                    }
                                    Err(msg) => {
                                        return write_error_envelope(
                                            0,
                                            b"INVALID_JSON",
                                            msg.as_bytes(),
                                        );
                                    }
                                }
                            } else if let Err(msg) = cur.skip_value() {
                                return write_error_envelope(0, b"INVALID_JSON", msg.as_bytes());
                            }
                        }
                        b"found" if is_batch_get => {
                            if cur.peek() == Some(b'n') && cur.bytes[cur.pos..].starts_with(b"null")
                            {
                                cur.pos += 4;
                            } else {
                                match parse_fs_document_into(
                                    &mut cur,
                                    ts_csv,
                                    false,
                                    &mut scratch_data,
                                ) {
                                    Ok(DocOrError::Doc {
                                        name,
                                        create_time_ms,
                                        update_time_ms,
                                        update_token,
                                    }) => {
                                        if docs_count > 0 {
                                            docs_buf.push(b',');
                                        }
                                        append_decoded_doc_entry(
                                            &mut docs_buf,
                                            Some(true),
                                            name.as_ref(),
                                            create_time_ms,
                                            update_time_ms,
                                            update_token.as_ref(),
                                            &scratch_data,
                                        );
                                        docs_count += 1;
                                    }
                                    Ok(DocOrError::Error {
                                        code,
                                        status,
                                        message,
                                    }) => return write_error_envelope(code, &status, &message),
                                    Err(msg) => {
                                        return write_error_envelope(
                                            0,
                                            b"INVALID_JSON",
                                            msg.as_bytes(),
                                        );
                                    }
                                }
                            }
                        }
                        b"missing" if is_batch_get => {
                            if cur.peek() == Some(b'"') {
                                match cur.read_string() {
                                    Ok(st) => {
                                        if docs_count > 0 {
                                            docs_buf.push(b',');
                                        }
                                        append_decoded_doc_entry(
                                            &mut docs_buf,
                                            Some(false),
                                            st.unescaped.as_ref(),
                                            0,
                                            0,
                                            b"",
                                            b"{}",
                                        );
                                        docs_count += 1;
                                    }
                                    Err(msg) => {
                                        return write_error_envelope(
                                            0,
                                            b"INVALID_JSON",
                                            msg.as_bytes(),
                                        );
                                    }
                                }
                            } else if let Err(msg) = cur.skip_value() {
                                return write_error_envelope(0, b"INVALID_JSON", msg.as_bytes());
                            }
                        }
                        b"document" if !is_batch_get => {
                            if cur.peek() == Some(b'n') && cur.bytes[cur.pos..].starts_with(b"null")
                            {
                                cur.pos += 4;
                            } else {
                                match parse_fs_document_into(
                                    &mut cur,
                                    ts_csv,
                                    false,
                                    &mut scratch_data,
                                ) {
                                    Ok(DocOrError::Doc {
                                        name,
                                        create_time_ms,
                                        update_time_ms,
                                        update_token,
                                    }) => {
                                        if docs_count > 0 {
                                            docs_buf.push(b',');
                                        }
                                        append_decoded_doc_entry(
                                            &mut docs_buf,
                                            Some(true),
                                            name.as_ref(),
                                            create_time_ms,
                                            update_time_ms,
                                            update_token.as_ref(),
                                            &scratch_data,
                                        );
                                        docs_count += 1;
                                    }
                                    Ok(DocOrError::Error {
                                        code,
                                        status,
                                        message,
                                    }) => return write_error_envelope(code, &status, &message),
                                    Err(msg) => {
                                        return write_error_envelope(
                                            0,
                                            b"INVALID_JSON",
                                            msg.as_bytes(),
                                        );
                                    }
                                }
                            }
                        }
                        _ => {
                            if let Err(msg) = cur.skip_value() {
                                return write_error_envelope(0, b"INVALID_JSON", msg.as_bytes());
                            }
                        }
                    }

                    cur.skip_ws();
                    match cur.peek() {
                        Some(b',') => cur.pos += 1,
                        Some(b'}') => {
                            cur.pos += 1;
                            break;
                        }
                        _ => {
                            return write_error_envelope(
                                0,
                                b"INVALID_JSON",
                                b"expected ',' or '}' in frame",
                            );
                        }
                    }
                }
            }

            cur.skip_ws();
            match cur.peek() {
                Some(b',') => cur.pos += 1,
                Some(b']') => {
                    cur.pos += 1;
                    break;
                }
                _ => {
                    return write_error_envelope(
                        0,
                        b"INVALID_JSON",
                        b"expected ',' or ']' in stream array",
                    );
                }
            }
        }
    }

    cur.skip_ws();
    if cur.pos != raw_bytes.len() {
        return write_error_envelope(0, b"INVALID_JSON", b"trailing characters after array");
    }

    docs_buf.push(b']');
    let mut out = Vec::with_capacity(docs_buf.len() + transaction.len() + 48);
    out.extend_from_slice(b"{\"ok\":true,\"transaction\":");
    push_json_escaped_swar(&mut out, transaction.as_ref());
    out.extend_from_slice(b",\"docs\":");
    out.extend_from_slice(&docs_buf);
    out.push(b'}');
    BmStr::from_rust_bytes(&out)
}

#[no_mangle]
pub extern "C" fn bm_fs_decode_batch(batch_json: BmStr, ts_fields_csv: BmStr) -> BmStr {
    let ts_csv = FieldCsv::parse(ts_fields_csv.as_bytes(), true);
    decode_stream_array(batch_json.as_bytes(), &ts_csv, true)
}

#[no_mangle]
pub extern "C" fn bm_fs_decode_query(query_json: BmStr, ts_fields_csv: BmStr) -> BmStr {
    let ts_csv = FieldCsv::parse(ts_fields_csv.as_bytes(), true);
    decode_stream_array(query_json.as_bytes(), &ts_csv, false)
}

// ============================================================================
// Unit Tests & 100-Doc x 12-Field Microbenchmark
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types_rt::bm_str_release;
    use std::time::Instant;

    fn bms(s: &str) -> BmStr {
        BmStr::from_rust_str(s)
    }

    fn take_str(s: BmStr) -> String {
        let out = s.to_owned_string();
        bm_str_release(s);
        out
    }

    #[test]
    fn decimal_sort_key_strictly_orders_entire_domain() {
        let samples = [
            "-79228162514264337593543950335",
            "-1000000.50",
            "-100.00",
            "-19.99",
            "-19.98999999999999999999999999",
            "-9.99",
            "-1",
            "-0.01",
            "-0.0000000000000000000000000001",
            "0",
            "0.0000000000000000000000000001",
            "0.01",
            "1",
            "9.99",
            "19.98999999999999999999999999",
            "19.99",
            "100.00",
            "1000000.50",
            "79228162514264337593543950335",
        ];

        let mut keys = Vec::new();
        for s in samples {
            let inp = bms(s);
            let k = take_str(bm_fs_decimal_sort_key(inp));
            bm_str_release(inp);
            assert_eq!(k.len(), 59, "sort key must be 59 bytes for {}", s);
            assert!(is_decimal_sort_key(k.as_bytes()));
            keys.push(k);
        }
        for w in keys.windows(2) {
            assert!(w[0] < w[1], "expected {} < {}", w[0], w[1]);
        }

        // -0.00 and +0 and 0.0000 must normalize to identical key.
        let kz1 = take_str(bm_fs_decimal_sort_key(bms("-0.00")));
        let kz2 = take_str(bm_fs_decimal_sort_key(bms("0.0000")));
        assert_eq!(kz1, kz2);
        assert!(kz1.starts_with('P'));

        // Trailing zero normalization: 19.99 == 19.9900
        let k1 = take_str(bm_fs_decimal_sort_key(bms("19.99")));
        let k2 = take_str(bm_fs_decimal_sort_key(bms("19.9900")));
        assert_eq!(k1, k2);

        // Invalid decimal returns ""
        assert_eq!(take_str(bm_fs_decimal_sort_key(bms("not-a-decimal"))), "");
        assert_eq!(take_str(bm_fs_decimal_sort_key(bms(""))), "");
    }

    #[test]
    fn rfc3339_ms_roundtrip_offsets_and_pre1970() {
        for &ms in &[
            0i64,
            1,
            1700000001234,
            1798081141987,
            -1,
            -250,
            -1000,
            -86_400_123,
        ] {
            let iso_bm = bm_fs_format_rfc3339_ms(ms);
            let iso_s = iso_bm.to_owned_string();
            assert_eq!(iso_s.len(), 27, "unexpected format {}", iso_s);
            assert!(iso_s.ends_with("000Z"));
            let parsed = bm_fs_parse_rfc3339_ms(iso_bm);
            bm_str_release(iso_bm);
            assert_eq!(parsed, ms, "roundtrip mismatch for {} ({})", ms, iso_s);
        }

        // Sub-ms truncation (9 nanosecond digits) + timezone offsets
        assert_eq!(
            bm_fs_parse_rfc3339_ms(bms("2023-11-14T22:13:21.234999999Z")),
            1700000001234
        );
        assert_eq!(
            bm_fs_parse_rfc3339_ms(bms("2023-11-15T00:13:21.5+02:00")),
            1700000001500
        );
        assert_eq!(
            bm_fs_parse_rfc3339_ms(bms("2023-11-14T17:13:21-05:00")),
            1700000001000
        );
        // Invalid inputs return 0
        assert_eq!(bm_fs_parse_rfc3339_ms(bms("2023-02-29T00:00:00Z")), 0);
        assert_eq!(bm_fs_parse_rfc3339_ms(bms("garbage")), 0);
    }

    #[test]
    fn encode_and_decode_all_11_firestore_variants_and_nested_arrays() {
        let clean = r#"{"id":"inv_1","amount":"19.99","qty":3,"ratio":2.5,"paid":true,"note":null,"created_at_ms":1700000001234,"tags":["a","b"],"matrix":[[1,2],[3,4]],"meta":{"status":"Open"}}"#;
        let encoded = take_str(bm_fs_encode_fields(
            bms(clean),
            bms("created_at_ms"),
            bms("amount"),
        ));
        let enc_val: serde_json::Value = serde_json::from_str(&encoded).unwrap();
        assert_eq!(enc_val["fields"]["id"]["stringValue"], "inv_1");
        assert_eq!(enc_val["fields"]["qty"]["integerValue"], "3");
        assert_eq!(enc_val["fields"]["ratio"]["doubleValue"], 2.5);
        assert_eq!(enc_val["fields"]["paid"]["booleanValue"], true);
        assert!(enc_val["fields"]["note"]["nullValue"].is_null());
        assert_eq!(
            enc_val["fields"]["created_at_ms"]["timestampValue"],
            "2023-11-14T22:13:21.234000Z"
        );
        assert_eq!(
            enc_val["fields"]["amount"]["mapValue"]["fields"]["raw"]["stringValue"],
            "19.99"
        );
        assert!(enc_val["fields"]["amount"]["mapValue"]["fields"]["sort"]["stringValue"]
            .as_str()
            .unwrap()
            .starts_with('P'));
        assert!(
            enc_val["fields"]["matrix"]["arrayValue"]["values"][0]["mapValue"]["fields"]["_items"]
                ["arrayValue"]["values"]
                .is_array()
        );

        // Wrap into full Firestore Document plus extra variants (bytesValue, referenceValue, geoPointValue:{}, empty arrayValue:{}, empty mapValue:{}, doubleValue:"NaN")
        let fs_doc = format!(
            r#"{{"name":"projects/demo/databases/orders-db/documents/orgs/acme/invoices/inv_1","createTime":"2023-11-14T22:13:21.100000Z","updateTime":"2023-11-14T22:13:22.654321Z","fields":{}}}"#,
            {
                let mut f = enc_val["fields"].clone();
                f["empty_arr"] = serde_json::json!({"arrayValue": {}});
                f["empty_map"] = serde_json::json!({"mapValue": {}});
                f["geo_zero"] = serde_json::json!({"geoPointValue": {}});
                f["nan_flt"] = serde_json::json!({"doubleValue": "NaN"});
                f["ref_v"] = serde_json::json!({"referenceValue": "projects/demo/databases/orders-db/documents/users/u1"});
                f["raw_bytes"] = serde_json::json!({"bytesValue": "aGVsbG8="});
                f.to_string()
            }
        );

        let dec_str = take_str(bm_fs_decode_doc(bms(&fs_doc), bms("created_at_ms")));
        let env: serde_json::Value = serde_json::from_str(&dec_str).unwrap();
        assert_eq!(env["ok"], true);
        assert_eq!(env["id"], "inv_1");
        assert_eq!(env["path"], "orgs/acme/invoices/inv_1");
        assert_eq!(env["create_time_ms"], 1700000001100i64);
        assert_eq!(env["update_time_ms"], 1700000002654i64);
        assert_eq!(env["update_token"], "2023-11-14T22:13:22.654321Z");

        let data: serde_json::Value =
            serde_json::from_str(env["data_json"].as_str().unwrap()).unwrap();
        assert_eq!(data["id"], "inv_1");
        assert_eq!(data["amount"], "19.99");
        assert_eq!(data["qty"], 3);
        assert_eq!(data["created_at_ms"], 1700000001234i64);
        assert_eq!(data["matrix"], serde_json::json!([[1, 2], [3, 4]]));
        assert_eq!(data["empty_arr"], serde_json::json!([]));
        assert_eq!(data["empty_map"], serde_json::json!({}));
        assert_eq!(
            data["geo_zero"],
            serde_json::json!({"latitude": 0.0, "longitude": 0.0})
        );
        assert_eq!(data["nan_flt"], 0.0);
        assert_eq!(data["raw_bytes"], "aGVsbG8=");

        // Document without "fields" decodes data_json as "{}"
        let no_fields = r#"{"name":"projects/p/databases/d/documents/c/empty1","createTime":"2023-11-14T22:13:21Z","updateTime":"2023-11-14T22:13:21Z"}"#;
        let nf_env: serde_json::Value =
            serde_json::from_str(&take_str(bm_fs_decode_doc(bms(no_fields), bms("")))).unwrap();
        assert_eq!(nf_env["ok"], true);
        assert_eq!(nf_env["data_json"], "{}");

        // Error object and 1-elem error array
        let err_arr = r#"[{"error":{"code":400,"status":"FAILED_PRECONDITION","message":"The query requires an index"}}]"#;
        let err_env: serde_json::Value =
            serde_json::from_str(&take_str(bm_fs_decode_doc(bms(err_arr), bms("")))).unwrap();
        assert_eq!(err_env["ok"], false);
        assert_eq!(err_env["code"], 400);
        assert_eq!(err_env["status"], "FAILED_PRECONDITION");
    }

    #[test]
    fn decode_batch_and_query_streams_with_heartbeats_and_transactions() {
        let batch = r#"[
            {"transaction":"dHhfdG9rZW5fMQ==","found":{"name":"projects/p/databases/d/documents/users/u1","createTime":"2023-11-14T22:13:21Z","updateTime":"2023-11-14T22:13:22Z","fields":{"name":{"stringValue":"Ada"}}}},
            {"missing":"projects/p/databases/d/documents/users/u2","readTime":"2023-11-14T22:13:22Z"}
        ]"#;
        let b_out: serde_json::Value =
            serde_json::from_str(&take_str(bm_fs_decode_batch(bms(batch), bms("")))).unwrap();
        assert_eq!(b_out["ok"], true);
        assert_eq!(b_out["transaction"], "dHhfdG9rZW5fMQ==");
        assert_eq!(b_out["docs"].as_array().unwrap().len(), 2);
        assert_eq!(b_out["docs"][0]["found"], true);
        assert_eq!(b_out["docs"][0]["id"], "u1");
        assert_eq!(b_out["docs"][1]["found"], false);
        assert_eq!(b_out["docs"][1]["id"], "u2");
        assert_eq!(b_out["docs"][1]["path"], "users/u2");

        let query = r#"[
            {"transaction":"cVR4","readTime":"2023-11-14T22:13:21Z","skippedResults":2},
            {"document":{"name":"projects/p/databases/d/documents/orders/o1","createTime":"2023-11-14T22:13:21Z","updateTime":"2023-11-14T22:13:22Z","fields":{"ts":{"timestampValue":"2023-11-14T22:13:21.500Z"}}},"readTime":"2023-11-14T22:13:22Z"},
            {"readTime":"2023-11-14T22:13:23Z"}
        ]"#;
        let q_out: serde_json::Value =
            serde_json::from_str(&take_str(bm_fs_decode_query(bms(query), bms("*")))).unwrap();
        assert_eq!(q_out["ok"], true);
        assert_eq!(q_out["transaction"], "cVR4");
        assert_eq!(q_out["docs"].as_array().unwrap().len(), 1);
        assert_eq!(q_out["docs"][0]["id"], "o1");
        let q_data: serde_json::Value =
            serde_json::from_str(q_out["docs"][0]["data_json"].as_str().unwrap()).unwrap();
        assert_eq!(q_data["ts"], 1700000001500i64);
    }

    #[test]
    fn perf_100_docs_x_12_fields_under_budget() {
        // Build realistic 100-doc x 12-field runQuery payload.
        let mut frames = String::with_capacity(64 * 1024);
        frames.push('[');
        for i in 0..100 {
            if i > 0 {
                frames.push(',');
            }
            let sk = take_str(bm_fs_decimal_sort_key(bms("149.95")));
            frames.push_str(&format!(
                r#"{{"document":{{"name":"projects/prod-proj/databases/orders-ent/documents/invoices/inv_{i}","createTime":"2023-11-14T22:13:21.123000Z","updateTime":"2023-11-14T22:13:22.456000Z","fields":{{"org_id":{{"stringValue":"org_acme"}},"customer_id":{{"stringValue":"cust_{i}"}},"status":{{"stringValue":"Open"}},"currency":{{"stringValue":"USD"}},"amount":{{"mapValue":{{"fields":{{"raw":{{"stringValue":"149.95"}},"sort":{{"stringValue":"{sk}"}}}}}}}},"tax_rate":{{"doubleValue":0.0825}},"line_count":{{"integerValue":"4"}},"priority":{{"integerValue":"1"}},"autopay":{{"booleanValue":true}},"notes":{{"nullValue":null}},"created_at_ms":{{"timestampValue":"2023-11-14T22:13:21.123000Z"}},"updated_at_ms":{{"timestampValue":"2023-11-14T22:13:22.456000Z"}}}}}},"readTime":"2023-11-14T22:13:23.000000Z"}}"#
            ));
        }
        frames.push(']');

        let query_bm = bms(&frames);
        let ts_bm = bms("created_at_ms,updated_at_ms");

        // Warmup
        let warm = bm_fs_decode_query(query_bm, ts_bm);
        bm_str_release(warm);

        let iters = 20u32;
        let t0 = Instant::now();
        let mut last_len = 0u64;
        for _ in 0..iters {
            let out = bm_fs_decode_query(query_bm, ts_bm);
            last_len = out.len;
            bm_str_release(out);
        }
        let avg_us = t0.elapsed().as_nanos() as f64 / (iters as f64 * 1000.0);
        eprintln!(
            "[bm_fs_decode_query 100x12] input={}B output={}B avg={:.1}us",
            frames.len(),
            last_len,
            avg_us
        );

        bm_str_release(query_bm);
        bm_str_release(ts_bm);

        let budget_us = if cfg!(debug_assertions) {
            2000.0
        } else {
            200.0
        };
        assert!(
            avg_us < budget_us,
            "100x12 decode took {:.1}us (budget {:.1}us)",
            avg_us,
            budget_us
        );
    }
}
