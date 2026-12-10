use std::collections::HashMap;
use std::rc::Rc;

use crate::json::{clamp, le, put_bool, put_f64, put_int, put_list, put_str, try_list};

const MAX_DEPTH: usize = 64;

#[derive(Clone, Copy, PartialEq)]
enum Prim {
    Bool,
    Char,
    I8,
    U8,
    I16,
    U16,
    I32,
    U32,
    I64,
    U64,
    F32,
    F64,
}

impl Prim {
    fn parse(ty: &str) -> Option<Prim> {
        Some(match ty {
            "bool" => Prim::Bool,
            "char" => Prim::Char,
            "int8" => Prim::I8,
            "uint8" => Prim::U8,
            "int16" => Prim::I16,
            "uint16" => Prim::U16,
            "int32" => Prim::I32,
            "uint32" => Prim::U32,
            "int64" => Prim::I64,
            "uint64" => Prim::U64,
            "float" | "float32" => Prim::F32,
            "double" | "float64" => Prim::F64,
            _ => return None,
        })
    }

    fn size(self) -> usize {
        match self {
            Prim::Bool | Prim::Char | Prim::I8 | Prim::U8 => 1,
            Prim::I16 | Prim::U16 => 2,
            Prim::I32 | Prim::U32 | Prim::F32 => 4,
            Prim::I64 | Prim::U64 | Prim::F64 => 8,
        }
    }

    fn signed(self) -> bool {
        matches!(
            self,
            Prim::Char | Prim::I8 | Prim::I16 | Prim::I32 | Prim::I64 | Prim::F32 | Prim::F64
        )
    }
}

pub struct Field {
    ty: String,
    prim: Option<Prim>,
    key: Vec<u8>,
    count: usize,
    bits: u64,
    enums: HashMap<i64, String>,
}

pub type Schemas = HashMap<String, Rc<Vec<Field>>>;

fn split_word(s: &str) -> (&str, &str) {
    s.split_at(
        s.find(|c: char| !(c.is_alphanumeric() || c == '_'))
            .unwrap_or(s.len()),
    )
}

fn split_digits(s: &str) -> (&str, &str) {
    s.split_at(s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len()))
}

fn saturating(digits: &str) -> u64 {
    digits.parse().unwrap_or(u64::MAX)
}

fn parse_enum(body: &str) -> Result<HashMap<i64, String>, ()> {
    let mut enums = HashMap::new();
    for pair in body.split(',').filter(|p| !p.trim().is_empty()) {
        let [k, v] = pair.split('=').collect::<Vec<_>>()[..] else {
            return Err(());
        };
        enums.insert(v.trim().parse().map_err(|_| ())?, k.trim().to_string());
    }
    Ok(enums)
}

fn parse_decl(decl: &str) -> Result<Option<Field>, ()> {
    let s = decl.trim();
    let braced = s
        .strip_prefix("enum")
        .map(str::trim_start)
        .filter(|r| r.starts_with('{'));
    let (body, s) = match braced.or(s.starts_with('{').then_some(s)) {
        Some(r) => match r[1..].split_once('}') {
            Some((body, rest)) => (body, rest.trim_start()),
            None => return Ok(None),
        },
        None => ("", s),
    };
    let (ty, s) = split_word(s);
    let name_start = s.trim_start();
    if ty.is_empty() || name_start.len() == s.len() {
        return Ok(None);
    }
    let (name, s) = split_word(name_start);
    let s = s.trim_start();
    let (count, bits) = if name.is_empty() {
        return Ok(None);
    } else if s.is_empty() {
        (0, 0)
    } else if let Some(r) = s.strip_prefix('[') {
        let (digits, r) = split_digits(r.trim_start());
        if digits.is_empty() || r.trim_start() != "]" {
            return Ok(None);
        }
        (saturating(digits), 0)
    } else if let Some(r) = s.strip_prefix(':') {
        let (digits, r) = split_digits(r.trim_start());
        if digits.is_empty() || !r.is_empty() {
            return Ok(None);
        }
        (0, saturating(digits))
    } else {
        return Ok(None);
    };
    let mut key = Vec::new();
    put_str(&mut key, name);
    key.push(b':');
    Ok(Some(Field {
        ty: ty.to_string(),
        prim: Prim::parse(ty),
        key,
        count: count.try_into().unwrap_or(usize::MAX),
        bits,
        enums: parse_enum(body)?,
    }))
}

pub fn parse_schema(text: &str) -> Option<Vec<Field>> {
    text.split(';')
        .filter_map(|d| parse_decl(d).transpose())
        .collect::<Result<_, _>>()
        .ok()
}

fn put_named(
    out: &mut Vec<u8>,
    enums: &HashMap<i64, String>,
    key: impl FnOnce() -> Option<i64>,
    fallback: impl FnOnce(&mut Vec<u8>),
) {
    match (!enums.is_empty())
        .then(key)
        .flatten()
        .and_then(|k| enums.get(&k))
    {
        Some(name) => put_str(out, name),
        None => fallback(out),
    }
}

fn float_key(v: f64) -> Option<i64> {
    (v.fract() == 0.0 && (-9.223372036854776e18..9.223372036854776e18).contains(&v))
        .then_some(v as i64)
}

fn put_prim(out: &mut Vec<u8>, prim: Prim, b: &[u8], enums: &HashMap<i64, String>) {
    let raw = le(b);
    match prim {
        Prim::Bool => put_named(
            out,
            enums,
            || Some((b[0] != 0) as i64),
            |out| put_bool(out, b[0] != 0),
        ),
        Prim::F32 => {
            let v = f32::from_bits(raw as u32) as f64;
            put_named(out, enums, || float_key(v), |out| put_f64(out, v))
        }
        Prim::F64 => {
            let v = f64::from_bits(raw);
            put_named(out, enums, || float_key(v), |out| put_f64(out, v))
        }
        Prim::U64 => put_named(
            out,
            enums,
            || i64::try_from(raw).ok(),
            |out| put_int(out, raw),
        ),
        _ => {
            let shift = 64 - 8 * b.len() as u32;
            let v = if prim.signed() {
                ((raw << shift) as i64) >> shift
            } else {
                raw as i64
            };
            put_named(out, enums, || Some(v), |out| put_int(out, v))
        }
    }
}

fn shr(v: u64, n: u64) -> u64 {
    v.checked_shr(n.try_into().unwrap_or(u32::MAX)).unwrap_or(0)
}

pub struct Node {
    fields: Rc<Vec<Field>>,
    subs: Vec<usize>,
}

pub fn tree(schemas: &Schemas, root: &str) -> Vec<Option<Node>> {
    let (mut names, mut index) = (
        vec![root.to_string()],
        HashMap::from([(root.to_string(), 0)]),
    );
    let mut nodes = Vec::new();
    while nodes.len() < names.len() {
        let node = schemas.get(&names[nodes.len()]).map(|fields| {
            let subs = fields
                .iter()
                .map(|f| match f.prim {
                    Some(_) => 0,
                    None => *index.entry(f.ty.clone()).or_insert_with(|| {
                        names.push(f.ty.clone());
                        names.len() - 1
                    }),
                })
                .collect();
            Node {
                fields: fields.clone(),
                subs,
            }
        });
        nodes.push(node);
    }
    nodes
}

fn put_struct(
    out: &mut Vec<u8>,
    tree: &[Option<Node>],
    node: usize,
    d: &[u8],
    pos: &mut usize,
    depth: usize,
) -> Option<()> {
    if depth > MAX_DEPTH {
        return None;
    }
    let Node { fields, subs } = tree[node].as_ref()?;
    out.push(b'{');
    let mut bucket: Option<(usize, u64, u64)> = None;
    for (i, f) in fields.iter().enumerate() {
        if i > 0 {
            out.push(b',');
        }
        out.extend_from_slice(&f.key);
        if f.bits > 0 {
            let prim = f.prim?;
            let size = prim.size();
            let fits = |&(s, _, used): &(usize, u64, u64)| {
                used.saturating_add(f.bits) <= s as u64 * 8 && (prim == Prim::Bool || s == size)
            };
            if !bucket.as_ref().is_some_and(fits) {
                bucket = Some((size, le(clamp(d, *pos, size)), 0));
                *pos = pos.saturating_add(size);
            }
            let (_, word, used) = bucket.as_mut()?;
            let value = shr(*word, *used)
                & if f.bits >= 64 {
                    u64::MAX
                } else {
                    (1 << f.bits) - 1
                };
            *used = used.saturating_add(f.bits);
            if prim == Prim::Bool {
                put_bool(out, value != 0);
                continue;
            }
            let negative = prim.signed() && f.bits <= 64 && shr(value, f.bits - 1) != 0;
            let v = value as i128 - if negative { 1i128 << f.bits } else { 0 };
            put_named(
                out,
                &f.enums,
                || i64::try_from(v).ok(),
                |out| put_int(out, v),
            );
            continue;
        }
        bucket = None;
        let n = f.count.max(1);
        match f.prim {
            Some(Prim::Char) => {
                let s = clamp(d, *pos, n);
                let end = s.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
                put_str(out, &String::from_utf8_lossy(&s[..end]));
                *pos = pos.saturating_add(n);
            }
            Some(prim) => {
                let size = prim.size();
                let bytes = d.get(*pos..pos.checked_add(n.checked_mul(size)?)?)?;
                *pos += bytes.len();
                if f.count > 0 {
                    put_list(out, bytes.chunks_exact(size), |out, b| {
                        put_prim(out, prim, b, &f.enums)
                    });
                } else {
                    put_prim(out, prim, bytes, &f.enums);
                }
            }
            None => {
                let sub = subs[i];
                tree[sub].as_ref()?;
                if f.count > 0 {
                    try_list(out, 0..n, |out, _| {
                        put_struct(out, tree, sub, d, pos, depth + 1)
                    })?;
                } else {
                    put_struct(out, tree, sub, d, pos, depth + 1)?;
                }
            }
        }
    }
    out.push(b'}');
    Some(())
}

pub fn put_struct_value(
    out: &mut Vec<u8>,
    tree: &[Option<Node>],
    array: bool,
    d: &[u8],
) -> Option<()> {
    let fields = &tree[0].as_ref()?.fields;
    let mut pos = 0;
    if !array {
        return put_struct(out, tree, 0, d, &mut pos, 0);
    }
    out.push(b'[');
    while !fields.is_empty() && pos < d.len() {
        let before = pos;
        if before > 0 {
            out.push(b',');
        }
        put_struct(out, tree, 0, d, &mut pos, 0)?;
        if pos == before {
            return None;
        }
    }
    out.push(b']');
    Some(())
}
