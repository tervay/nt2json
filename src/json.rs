use rmpv::Value as Pack;
use serde_json::Value;

const HEX: &[u8; 16] = b"0123456789abcdef";

pub fn le(bytes: &[u8]) -> u64 {
    match *bytes {
        [a, b, c, d, e, f, g, h] => u64::from_le_bytes([a, b, c, d, e, f, g, h]),
        [a, b, c, d] => u32::from_le_bytes([a, b, c, d]) as u64,
        _ => bytes.iter().rev().fold(0, |acc, &b| acc << 8 | b as u64),
    }
}

pub fn clamp(d: &[u8], pos: usize, len: usize) -> &[u8] {
    &d[pos.min(d.len())..pos.saturating_add(len).min(d.len())]
}

pub fn put_str(out: &mut Vec<u8>, s: &str) {
    out.push(b'"');
    let bytes = s.as_bytes();
    let mut start = 0;
    for (i, &b) in bytes.iter().enumerate() {
        let short: &[u8] = match b {
            b'"' => b"\\\"",
            b'\\' => b"\\\\",
            b'\n' => b"\\n",
            b'\r' => b"\\r",
            b'\t' => b"\\t",
            0x08 => b"\\b",
            0x0c => b"\\f",
            0..0x20 => b"",
            _ => continue,
        };
        out.extend_from_slice(&bytes[start..i]);
        if short.is_empty() {
            out.extend_from_slice(&[
                b'\\',
                b'u',
                b'0',
                b'0',
                HEX[(b >> 4) as usize],
                HEX[(b & 15) as usize],
            ]);
        } else {
            out.extend_from_slice(short);
        }
        start = i + 1;
    }
    out.extend_from_slice(&bytes[start..]);
    out.push(b'"');
}

pub fn put_f64(out: &mut Vec<u8>, v: f64) {
    if !v.is_finite() {
        return out.extend_from_slice(b"null");
    }
    out.extend_from_slice(zmij::Buffer::new().format_finite(v).as_bytes());
}

pub fn put_seconds(out: &mut Vec<u8>, us: i64) {
    if !(10..1_000_000_000_000_000).contains(&us) {
        return put_f64(out, us as f64 / 1e6);
    }
    put_int(out, us / 1_000_000);
    let mut buf = itoa::Buffer::new();
    let frac = &buf.format(us % 1_000_000 + 1_000_000).as_bytes()[1..];
    let end = frac.iter().rposition(|&c| c != b'0').map_or(1, |i| i + 1);
    out.push(b'.');
    out.extend_from_slice(&frac[..end]);
}

pub fn put_int(out: &mut Vec<u8>, v: impl itoa::Integer) {
    out.extend_from_slice(itoa::Buffer::new().format(v).as_bytes());
}

pub fn put_bool(out: &mut Vec<u8>, v: bool) {
    out.extend_from_slice(if v { b"true" } else { b"false" });
}

pub fn put_hex(out: &mut Vec<u8>, d: &[u8]) {
    out.push(b'"');
    for &b in d {
        out.extend_from_slice(&[HEX[(b >> 4) as usize], HEX[(b & 15) as usize]]);
    }
    out.push(b'"');
}

pub fn try_list<T>(
    out: &mut Vec<u8>,
    items: impl Iterator<Item = T>,
    mut put: impl FnMut(&mut Vec<u8>, T) -> Option<()>,
) -> Option<()> {
    out.push(b'[');
    for (i, item) in items.enumerate() {
        if i > 0 {
            out.push(b',');
        }
        put(out, item)?;
    }
    out.push(b']');
    Some(())
}

pub fn put_list<T>(
    out: &mut Vec<u8>,
    items: impl Iterator<Item = T>,
    mut put: impl FnMut(&mut Vec<u8>, T),
) {
    try_list(out, items, |out, item| {
        put(out, item);
        Some(())
    });
}

pub fn put_json(out: &mut Vec<u8>, v: &Value) {
    match v {
        Value::Null => out.extend_from_slice(b"null"),
        Value::Bool(b) => put_bool(out, *b),
        Value::Number(n) => match (n.as_i64(), n.as_u64()) {
            (Some(i), _) => put_int(out, i),
            (_, Some(u)) => put_int(out, u),
            _ => put_f64(out, n.as_f64().unwrap_or(f64::NAN)),
        },
        Value::String(s) => put_str(out, s),
        Value::Array(a) => {
            put_list(out, a.iter(), put_json);
        }
        Value::Object(o) => {
            out.push(b'{');
            for (i, (k, v)) in o.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                put_str(out, k);
                out.push(b':');
                put_json(out, v);
            }
            out.push(b'}');
        }
    }
}

pub fn put_msgpack(out: &mut Vec<u8>, v: &Pack) {
    match v {
        Pack::Nil => out.extend_from_slice(b"null"),
        Pack::Boolean(b) => put_bool(out, *b),
        Pack::Integer(n) => match (n.as_i64(), n.as_u64()) {
            (Some(i), _) => put_int(out, i),
            (_, Some(u)) => put_int(out, u),
            _ => out.extend_from_slice(b"null"),
        },
        Pack::F32(f) => put_f64(out, *f as f64),
        Pack::F64(f) => put_f64(out, *f),
        Pack::String(s) => put_str(out, &String::from_utf8_lossy(s.as_bytes())),
        Pack::Binary(b) | Pack::Ext(_, b) => put_hex(out, b),
        Pack::Array(a) => put_list(out, a.iter(), put_msgpack),
        Pack::Map(m) => {
            out.push(b'{');
            for (i, (k, v)) in m.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                match k.as_str() {
                    Some(s) => put_str(out, s),
                    None => {
                        let mut key = Vec::new();
                        put_msgpack(&mut key, k);
                        put_str(out, &String::from_utf8_lossy(&key));
                    }
                }
                out.push(b':');
                put_msgpack(out, v);
            }
            out.push(b'}');
        }
    }
}
