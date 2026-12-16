//! A small, strict MessagePack codec for the arduino-router subset.
//!
//! Encode: nil, bool, ints, str, array.
//! Decode: nil, bool, every int width, float32/64, str (fixstr/8/16/32),
//! array (fixarray/16/32), map (fixmap/16/32, string keys only).
//!
//! Refused: `bin`, `ext`, `never-used` (0xc1), nesting deeper than
//! [`MAX_DEPTH`], arrays/maps longer than [`MAX_ITEMS`], strings longer than
//! [`MAX_STR`], and non-UTF-8 strings. Length limits are checked from the
//! header, before any payload is awaited, so a hostile peer cannot make the
//! buffer grow without bound.

use std::fmt;

/// Maximum nesting depth of arrays/maps.
pub const MAX_DEPTH: usize = 8;
/// Maximum element count of one array or map.
pub const MAX_ITEMS: usize = 64;
/// Maximum byte length of one string.
pub const MAX_STR: usize = 64 * 1024;

/// A decoded msgpack value (the supported subset).
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Nil,
    Bool(bool),
    Int(i64),
    /// Unsigned integer that does not fit in `i64`.
    UInt(u64),
    Float(f64),
    Str(String),
    Array(Vec<Value>),
    /// Map with string keys only (insertion order kept).
    Map(Vec<(String, Value)>),
}

impl Value {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Array(a) => Some(a),
            _ => None,
        }
    }

    /// Any integer that fits `u64`, as a message id.
    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Value::Int(i) if *i >= 0 => Some(*i as u64),
            Value::UInt(u) => Some(*u),
            _ => None,
        }
    }

    pub fn is_nil(&self) -> bool {
        matches!(self, Value::Nil)
    }
}

/// Why a buffer could not be decoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    /// `bin`/`ext`/`0xc1` type byte.
    Unsupported(u8),
    /// Nesting deeper than [`MAX_DEPTH`].
    TooDeep,
    /// Array/map larger than [`MAX_ITEMS`].
    TooManyItems(usize),
    /// String larger than [`MAX_STR`].
    StringTooLong(usize),
    /// String bytes were not UTF-8.
    BadUtf8,
    /// Map key was not a string.
    NonStringKey,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DecodeError::Unsupported(b) => write!(f, "unsupported msgpack type byte 0x{b:02x}"),
            DecodeError::TooDeep => write!(f, "msgpack nesting deeper than {MAX_DEPTH}"),
            DecodeError::TooManyItems(n) => write!(f, "msgpack collection of {n} items (max {MAX_ITEMS})"),
            DecodeError::StringTooLong(n) => write!(f, "msgpack string of {n} bytes (max {MAX_STR})"),
            DecodeError::BadUtf8 => write!(f, "msgpack string is not UTF-8"),
            DecodeError::NonStringKey => write!(f, "msgpack map key is not a string"),
        }
    }
}

impl std::error::Error for DecodeError {}

// ---------------------------------------------------------------- encode

/// Append `v` to `out`. Maps are encoded too (string keys) so replies and
/// test fixtures can use them; the router protocol itself needs none.
pub fn encode(v: &Value, out: &mut Vec<u8>) {
    match v {
        Value::Nil => out.push(0xc0),
        Value::Bool(false) => out.push(0xc2),
        Value::Bool(true) => out.push(0xc3),
        Value::Int(i) => encode_int(*i, out),
        Value::UInt(u) => {
            out.push(0xcf);
            out.extend_from_slice(&u.to_be_bytes());
        }
        Value::Float(f) => {
            out.push(0xcb);
            out.extend_from_slice(&f.to_be_bytes());
        }
        Value::Str(s) => encode_str(s, out),
        Value::Array(a) => {
            encode_len(a.len(), 0x90, 0xdc, 0xdd, 15, out);
            for x in a {
                encode(x, out);
            }
        }
        Value::Map(m) => {
            encode_len(m.len(), 0x80, 0xde, 0xdf, 15, out);
            for (k, x) in m {
                encode_str(k, out);
                encode(x, out);
            }
        }
    }
}

/// Encode to a fresh buffer.
pub fn to_vec(v: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    encode(v, &mut out);
    out
}

fn encode_int(i: i64, out: &mut Vec<u8>) {
    if i >= 0 {
        let u = i as u64;
        if u <= 0x7f {
            out.push(u as u8);
        } else if u <= 0xff {
            out.extend_from_slice(&[0xcc, u as u8]);
        } else if u <= 0xffff {
            out.push(0xcd);
            out.extend_from_slice(&(u as u16).to_be_bytes());
        } else if u <= 0xffff_ffff {
            out.push(0xce);
            out.extend_from_slice(&(u as u32).to_be_bytes());
        } else {
            out.push(0xcf);
            out.extend_from_slice(&u.to_be_bytes());
        }
    } else if i >= -32 {
        out.push(i as i8 as u8);
    } else if i >= i64::from(i8::MIN) {
        out.extend_from_slice(&[0xd0, i as i8 as u8]);
    } else if i >= i64::from(i16::MIN) {
        out.push(0xd1);
        out.extend_from_slice(&(i as i16).to_be_bytes());
    } else if i >= i64::from(i32::MIN) {
        out.push(0xd2);
        out.extend_from_slice(&(i as i32).to_be_bytes());
    } else {
        out.push(0xd3);
        out.extend_from_slice(&i.to_be_bytes());
    }
}

fn encode_str(s: &str, out: &mut Vec<u8>) {
    let n = s.len();
    if n <= 31 {
        out.push(0xa0 | n as u8);
    } else if n <= 0xff {
        out.extend_from_slice(&[0xd9, n as u8]);
    } else if n <= 0xffff {
        out.push(0xda);
        out.extend_from_slice(&(n as u16).to_be_bytes());
    } else {
        out.push(0xdb);
        out.extend_from_slice(&(n as u32).to_be_bytes());
    }
    out.extend_from_slice(s.as_bytes());
}

fn encode_len(n: usize, fix: u8, w16: u8, w32: u8, fix_max: usize, out: &mut Vec<u8>) {
    if n <= fix_max {
        out.push(fix | n as u8);
    } else if n <= 0xffff {
        out.push(w16);
        out.extend_from_slice(&(n as u16).to_be_bytes());
    } else {
        out.push(w32);
        out.extend_from_slice(&(n as u32).to_be_bytes());
    }
}

// ---------------------------------------------------------------- decode

/// Decode one value from the front of `buf`.
///
/// * `Ok(Some((value, consumed)))`: one complete value.
/// * `Ok(None)`: the buffer holds a valid prefix; read more bytes.
/// * `Err(_)`: hostile or unsupported input; the stream cannot be resynced
///   and the connection should be dropped.
pub fn decode(buf: &[u8]) -> Result<Option<(Value, usize)>, DecodeError> {
    let mut pos = 0usize;
    match decode_at(buf, &mut pos, 0)? {
        Some(v) => Ok(Some((v, pos))),
        None => Ok(None),
    }
}

struct Need;

fn take<'a>(buf: &'a [u8], pos: &mut usize, n: usize) -> Result<&'a [u8], Need> {
    let end = pos.checked_add(n).ok_or(Need)?;
    if end > buf.len() {
        return Err(Need);
    }
    let s = &buf[*pos..end];
    *pos = end;
    Ok(s)
}

fn decode_at(buf: &[u8], pos: &mut usize, depth: usize) -> Result<Option<Value>, DecodeError> {
    match decode_inner(buf, pos, depth) {
        Ok(v) => Ok(Some(v)),
        Err(Inner::Need) => Ok(None),
        Err(Inner::Bad(e)) => Err(e),
    }
}

enum Inner {
    Need,
    Bad(DecodeError),
}

impl From<Need> for Inner {
    fn from(_: Need) -> Self {
        Inner::Need
    }
}

impl From<DecodeError> for Inner {
    fn from(e: DecodeError) -> Self {
        Inner::Bad(e)
    }
}

fn be(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0u64, |a, b| (a << 8) | u64::from(*b))
}

fn decode_inner(buf: &[u8], pos: &mut usize, depth: usize) -> Result<Value, Inner> {
    let tag = take(buf, pos, 1)?[0];
    Ok(match tag {
        0x00..=0x7f => Value::Int(i64::from(tag)),
        0xe0..=0xff => Value::Int(i64::from(tag as i8)),
        0xc0 => Value::Nil,
        0xc2 => Value::Bool(false),
        0xc3 => Value::Bool(true),
        0xcc => Value::Int(be(take(buf, pos, 1)?) as i64),
        0xcd => Value::Int(be(take(buf, pos, 2)?) as i64),
        0xce => Value::Int(be(take(buf, pos, 4)?) as i64),
        0xcf => {
            let u = be(take(buf, pos, 8)?);
            i64::try_from(u).map_or(Value::UInt(u), Value::Int)
        }
        0xd0 => Value::Int(i64::from(take(buf, pos, 1)?[0] as i8)),
        0xd1 => Value::Int(i64::from(be(take(buf, pos, 2)?) as u16 as i16)),
        0xd2 => Value::Int(i64::from(be(take(buf, pos, 4)?) as u32 as i32)),
        0xd3 => Value::Int(be(take(buf, pos, 8)?) as i64),
        0xca => Value::Float(f64::from(f32::from_bits(be(take(buf, pos, 4)?) as u32))),
        0xcb => Value::Float(f64::from_bits(be(take(buf, pos, 8)?))),
        0xa0..=0xbf => str_body(buf, pos, usize::from(tag & 0x1f))?,
        0xd9 => {
            let n = be(take(buf, pos, 1)?) as usize;
            str_body(buf, pos, n)?
        }
        0xda => {
            let n = be(take(buf, pos, 2)?) as usize;
            str_body(buf, pos, n)?
        }
        0xdb => {
            let n = be(take(buf, pos, 4)?) as usize;
            str_body(buf, pos, n)?
        }
        0x90..=0x9f => array_body(buf, pos, usize::from(tag & 0x0f), depth)?,
        0xdc => {
            let n = be(take(buf, pos, 2)?) as usize;
            array_body(buf, pos, n, depth)?
        }
        0xdd => {
            let n = be(take(buf, pos, 4)?) as usize;
            array_body(buf, pos, n, depth)?
        }
        0x80..=0x8f => map_body(buf, pos, usize::from(tag & 0x0f), depth)?,
        0xde => {
            let n = be(take(buf, pos, 2)?) as usize;
            map_body(buf, pos, n, depth)?
        }
        0xdf => {
            let n = be(take(buf, pos, 4)?) as usize;
            map_body(buf, pos, n, depth)?
        }
        // bin8/16/32, ext*, fixext*, never-used
        other => return Err(DecodeError::Unsupported(other).into()),
    })
}

fn str_body(buf: &[u8], pos: &mut usize, n: usize) -> Result<Value, Inner> {
    if n > MAX_STR {
        return Err(DecodeError::StringTooLong(n).into());
    }
    let bytes = take(buf, pos, n)?;
    let s = std::str::from_utf8(bytes).map_err(|_| DecodeError::BadUtf8)?;
    Ok(Value::Str(s.to_owned()))
}

fn array_body(buf: &[u8], pos: &mut usize, n: usize, depth: usize) -> Result<Value, Inner> {
    if depth + 1 > MAX_DEPTH {
        return Err(DecodeError::TooDeep.into());
    }
    if n > MAX_ITEMS {
        return Err(DecodeError::TooManyItems(n).into());
    }
    let mut items = Vec::with_capacity(n);
    for _ in 0..n {
        items.push(decode_inner(buf, pos, depth + 1)?);
    }
    Ok(Value::Array(items))
}

fn map_body(buf: &[u8], pos: &mut usize, n: usize, depth: usize) -> Result<Value, Inner> {
    if depth + 1 > MAX_DEPTH {
        return Err(DecodeError::TooDeep.into());
    }
    if n > MAX_ITEMS {
        return Err(DecodeError::TooManyItems(n).into());
    }
    let mut items = Vec::with_capacity(n);
    for _ in 0..n {
        let key = match decode_inner(buf, pos, depth + 1)? {
            Value::Str(s) => s,
            _ => return Err(DecodeError::NonStringKey.into()),
        };
        items.push((key, decode_inner(buf, pos, depth + 1)?));
    }
    Ok(Value::Map(items))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rt(v: Value) {
        let bytes = to_vec(&v);
        let (back, used) = decode(&bytes).unwrap().unwrap();
        assert_eq!(used, bytes.len());
        assert_eq!(back, v);
    }

    #[test]
    fn round_trips_scalars() {
        rt(Value::Nil);
        rt(Value::Bool(true));
        rt(Value::Bool(false));
        for i in [0i64, 1, 127, 128, 255, 256, 65535, 65536, 4_294_967_295, 4_294_967_296,
                  -1, -32, -33, -128, -129, -32768, -32769, -2_147_483_648, -2_147_483_649, i64::MAX, i64::MIN] {
            rt(Value::Int(i));
        }
        rt(Value::UInt(u64::MAX));
        rt(Value::Float(1.5));
    }

    #[test]
    fn round_trips_strings_and_collections() {
        rt(Value::Str(String::new()));
        rt(Value::Str("a".repeat(31)));
        rt(Value::Str("a".repeat(32)));
        rt(Value::Str("a".repeat(255)));
        rt(Value::Str("a".repeat(256)));
        rt(Value::Str("é".repeat(30_000))); // 60 000 bytes, str16
    }

    #[test]
    fn round_trips_arrays_and_maps() {
        rt(Value::Array(vec![Value::Int(0), Value::Str("xensiv".into()), Value::Nil]));
        rt(Value::Array((0..16).map(Value::Int).collect()));
        rt(Value::Array((0..64).map(Value::Int).collect()));
        rt(Value::Map(vec![("k".into(), Value::Bool(true))]));
        rt(Value::Map((0..20).map(|i| (format!("k{i}"), Value::Int(i))).collect()));
    }

    #[test]
    fn golden_bytes() {
        let v = Value::Array(vec![Value::Int(0), Value::Int(7), Value::Str("$/register".into()),
                                  Value::Array(vec![Value::Str("xensiv".into())])]);
        let mut want = vec![0x94, 0x00, 0x07, 0xaa];
        want.extend_from_slice(b"$/register");
        want.extend_from_slice(&[0x91, 0xa6]);
        want.extend_from_slice(b"xensiv");
        assert_eq!(to_vec(&v), want);
        assert_eq!(to_vec(&Value::Nil), vec![0xc0]);
        assert_eq!(to_vec(&Value::Int(256)), vec![0xcd, 0x01, 0x00]);
        assert_eq!(to_vec(&Value::Int(-33)), vec![0xd0, 0xdf]);
    }

    #[test]
    fn decodes_float32_and_str8_str16_str32() {
        let (v, _) = decode(&[0xca, 0x3f, 0xc0, 0x00, 0x00]).unwrap().unwrap();
        assert_eq!(v, Value::Float(1.5));
        let mut b = vec![0xd9, 3];
        b.extend_from_slice(b"abc");
        assert_eq!(decode(&b).unwrap().unwrap().0, Value::Str("abc".into()));
        let mut b = vec![0xda, 0, 3];
        b.extend_from_slice(b"abc");
        assert_eq!(decode(&b).unwrap().unwrap().0, Value::Str("abc".into()));
        let mut b = vec![0xdb, 0, 0, 0, 3];
        b.extend_from_slice(b"abc");
        assert_eq!(decode(&b).unwrap().unwrap().0, Value::Str("abc".into()));
        // array16 / array32 / map16 / map32 headers
        assert_eq!(decode(&[0xdc, 0, 1, 0xc0]).unwrap().unwrap().0, Value::Array(vec![Value::Nil]));
        assert_eq!(decode(&[0xdd, 0, 0, 0, 1, 0xc0]).unwrap().unwrap().0, Value::Array(vec![Value::Nil]));
        assert_eq!(decode(&[0xde, 0, 1, 0xa1, b'k', 0xc0]).unwrap().unwrap().0,
                   Value::Map(vec![("k".into(), Value::Nil)]));
        assert_eq!(decode(&[0xdf, 0, 0, 0, 1, 0xa1, b'k', 0xc0]).unwrap().unwrap().0,
                   Value::Map(vec![("k".into(), Value::Nil)]));
    }

    #[test]
    fn partial_buffers_ask_for_more_at_every_split() {
        let v = Value::Array(vec![Value::Int(2), Value::Str("xensiv".into()),
                                  Value::Array(vec![Value::Str("[{\"bn\":\"x\"}]".into())]),
                                  Value::Int(70_000), Value::Float(2.5)]);
        let bytes = to_vec(&v);
        for cut in 0..bytes.len() {
            assert_eq!(decode(&bytes[..cut]).unwrap(), None, "cut {cut}");
        }
        assert_eq!(decode(&bytes).unwrap().unwrap().0, v);
    }

    #[test]
    fn framing_two_values_back_to_back_with_trailing_partial() {
        let mut buf = to_vec(&Value::Int(1));
        buf.extend(to_vec(&Value::Str("hi".into())));
        buf.push(0x92); // start of a 2-array, incomplete
        let (a, n1) = decode(&buf).unwrap().unwrap();
        assert_eq!(a, Value::Int(1));
        let (b, n2) = decode(&buf[n1..]).unwrap().unwrap();
        assert_eq!(b, Value::Str("hi".into()));
        assert_eq!(decode(&buf[n1 + n2..]).unwrap(), None);
    }

    #[test]
    fn refuses_bin_ext_and_reserved() {
        for tag in [0xc4u8, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xc1] {
            assert_eq!(decode(&[tag, 0, 0, 0, 0, 0, 0, 0, 0, 0]), Err(DecodeError::Unsupported(tag)));
        }
    }

    #[test]
    fn refuses_deep_nesting() {
        let mut ok = vec![0x91; MAX_DEPTH];
        ok.push(0xc0);
        assert!(decode(&ok).unwrap().is_some());
        let mut deep = vec![0x91; MAX_DEPTH + 1];
        deep.push(0xc0);
        assert_eq!(decode(&deep), Err(DecodeError::TooDeep));
        // even an unterminated hostile prefix is rejected before more bytes arrive
        assert_eq!(decode(&[0x91; MAX_DEPTH + 1]), Err(DecodeError::TooDeep));
    }

    #[test]
    fn refuses_oversize_collections_from_header_alone() {
        assert_eq!(decode(&[0xdc, 0, 65]), Err(DecodeError::TooManyItems(65)));
        assert_eq!(decode(&[0xdd, 0xff, 0xff, 0xff, 0xff]), Err(DecodeError::TooManyItems(u32::MAX as usize)));
        assert_eq!(decode(&[0xde, 0, 65]), Err(DecodeError::TooManyItems(65)));
        assert_eq!(decode(&[0xdf, 0, 1, 0, 0]), Err(DecodeError::TooManyItems(65536)));
    }

    #[test]
    fn refuses_oversize_strings_from_header_alone() {
        assert_eq!(decode(&[0xdb, 0, 1, 0, 1]), Err(DecodeError::StringTooLong(65537)));
        assert_eq!(decode(&[0xdb, 0xff, 0xff, 0xff, 0xff]), Err(DecodeError::StringTooLong(u32::MAX as usize)));
        let mut at_limit = vec![0xdb, 0, 1, 0, 0];
        at_limit.extend(std::iter::repeat_n(b'a', MAX_STR));
        assert!(decode(&at_limit).unwrap().is_some());
    }

    #[test]
    fn refuses_bad_utf8_and_non_string_map_keys() {
        assert_eq!(decode(&[0xa2, 0xff, 0xfe]), Err(DecodeError::BadUtf8));
        assert_eq!(decode(&[0x81, 0x01, 0x02]), Err(DecodeError::NonStringKey));
    }

    #[test]
    fn truncated_length_headers_are_incomplete_not_errors() {
        for b in [&[0xcd][..], &[0xcf, 1, 2], &[0xdb, 0, 0], &[0xdc], &[0xa3, b'a']] {
            assert_eq!(decode(b).unwrap(), None);
        }
    }

    #[test]
    fn accessors() {
        assert_eq!(Value::Int(5).as_u64(), Some(5));
        assert_eq!(Value::Int(-5).as_u64(), None);
        assert_eq!(Value::UInt(u64::MAX).as_u64(), Some(u64::MAX));
        assert!(Value::Nil.is_nil());
        assert_eq!(Value::Str("x".into()).as_str(), Some("x"));
        assert!(Value::Nil.as_array().is_none());
    }
}
