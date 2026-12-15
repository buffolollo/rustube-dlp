//! Minimal hand-rolled protobuf codec for the SABR messages we exchange.
//! Field numbers from the `video_streaming` protos in LuanRT/googlevideo
//! (MIT), as also used by the Rust `sabr-rs` crate (MIT). No prost/protoc
//! dependency — just varint/length-delimited wire format.

pub fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    loop {
        if v < 128 { out.push(v as u8); break; }
        out.push((v as u8 & 0x7f) | 0x80);
        v >>= 7;
    }
}

pub fn tag(out: &mut Vec<u8>, field: u32, wire: u32) {
    put_varint(out, ((field as u64) << 3) | wire as u64);
}

pub fn varint_field(out: &mut Vec<u8>, field: u32, v: u64) {
    tag(out, field, 0);
    put_varint(out, v);
}

pub fn i64_field(out: &mut Vec<u8>, field: u32, v: i64) {
    varint_field(out, field, v as u64)
}

pub fn int32_field(out: &mut Vec<u8>, field: u32, v: i32) {
    varint_field(out, field, v as i64 as u64)
}

pub fn bool_field(out: &mut Vec<u8>, field: u32, v: bool) {
    varint_field(out, field, v as u64)
}

pub fn len_field(out: &mut Vec<u8>, field: u32, bytes: &[u8]) {
    tag(out, field, 2);
    put_varint(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

pub fn str_field(out: &mut Vec<u8>, field: u32, s: &str) {
    len_field(out, field, s.as_bytes());
}

pub fn float_field(out: &mut Vec<u8>, field: u32, v: f32) {
    tag(out, field, 5);
    out.extend_from_slice(&v.to_le_bytes());
}

// ---------------- decoding ----------------

#[derive(Debug, Clone)]
pub enum FieldVal {
    Varint(u64),
    Len(Vec<u8>),
    Fixed32(u32),
    Fixed64(u64),
}

fn read_varint(buf: &[u8], pos: &mut usize) -> Option<u64> {
    let mut result: u64 = 0;
    let mut shift = 0u32;
    loop {
        let b = *buf.get(*pos)?;
        *pos += 1;
        result |= ((b & 0x7f) as u64) << shift;
        if b & 0x80 == 0 { break; }
        shift += 7;
        if shift >= 70 { return None; }
    }
    Some(result)
}

pub fn parse_fields(buf: &[u8]) -> Vec<(u32, FieldVal)> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < buf.len() {
        let Some(key) = read_varint(buf, &mut pos) else { break };
        let field = (key >> 3) as u32;
        let wire = (key & 7) as u32;
        match wire {
            0 => match read_varint(buf, &mut pos) {
                Some(v) => out.push((field, FieldVal::Varint(v))),
                None => break,
            },
            2 => {
                let Some(len) = read_varint(buf, &mut pos) else { break };
                let len = len as usize;
                if pos + len > buf.len() { break; }
                out.push((field, FieldVal::Len(buf[pos..pos + len].to_vec())));
                pos += len;
            }
            5 => {
                if pos + 4 > buf.len() { break; }
                out.push((field, FieldVal::Fixed32(u32::from_le_bytes([buf[pos], buf[pos+1], buf[pos+2], buf[pos+3]]))));
                pos += 4;
            }
            1 => {
                if pos + 8 > buf.len() { break; }
                let mut b = [0u8; 8];
                b.copy_from_slice(&buf[pos..pos+8]);
                out.push((field, FieldVal::Fixed64(u64::from_le_bytes(b))));
                pos += 8;
            }
            _ => break,
        }
    }
    out
}

pub fn get_varint(fields: &[(u32, FieldVal)], field: u32) -> Option<u64> {
    fields.iter().find_map(|(f, v)| if *f == field { if let FieldVal::Varint(x) = v { Some(*x) } else { None } } else { None })
}

pub fn get_i64(fields: &[(u32, FieldVal)], field: u32) -> Option<i64> {
    get_varint(fields, field).map(|v| v as i64)
}

pub fn get_i32(fields: &[(u32, FieldVal)], field: u32) -> Option<i32> {
    get_varint(fields, field).map(|v| v as i64 as i32)
}

pub fn get_bool(fields: &[(u32, FieldVal)], field: u32) -> Option<bool> {
    get_varint(fields, field).map(|v| v != 0)
}

pub fn get_len<'a>(fields: &'a [(u32, FieldVal)], field: u32) -> Option<&'a [u8]> {
    fields.iter().find_map(|(f, v)| if *f == field { if let FieldVal::Len(x) = v { Some(x.as_slice()) } else { None } } else { None })
}

pub fn get_str(fields: &[(u32, FieldVal)], field: u32) -> Option<String> {
    get_len(fields, field).map(|b| String::from_utf8_lossy(b).into_owned())
}

/// Collect all values of a repeated int32 field (packed or unpacked).
pub fn get_all_i32(fields: &[(u32, FieldVal)], field: u32) -> Vec<i32> {
    let mut out = Vec::new();
    for (f, v) in fields {
        if *f != field { continue; }
        match v {
            FieldVal::Varint(x) => out.push(*x as i64 as i32),
            FieldVal::Len(bytes) => {
                let mut pos = 0usize;
                while pos < bytes.len() {
                    if let Some(x) = read_varint(bytes, &mut pos) { out.push(x as i64 as i32); } else { break; }
                }
            }
            _ => {}
        }
    }
    out
}

/// FormatId { itag=1, last_modified=2, xtags=3 }
#[derive(Debug, Clone, Default)]
pub struct FormatId {
    pub itag: i32,
    pub last_modified: u64,
    pub xtags: Option<String>,
}

impl FormatId {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        int32_field(&mut out, 1, self.itag);
        varint_field(&mut out, 2, self.last_modified);
        if let Some(x) = &self.xtags { str_field(&mut out, 3, x); }
        out
    }
    pub fn decode(bytes: &[u8]) -> FormatId {
        let f = parse_fields(bytes);
        FormatId {
            itag: get_i32(&f, 1).unwrap_or(0),
            last_modified: get_varint(&f, 2).unwrap_or(0),
            xtags: get_str(&f, 3),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn format_id_roundtrip() {
        let id = FormatId { itag: 251, last_modified: 1720000000000, xtags: Some("abc".into()) };
        let bytes = id.encode();
        let back = FormatId::decode(&bytes);
        assert_eq!(back.itag, 251);
        assert_eq!(back.last_modified, 1720000000000);
        assert_eq!(back.xtags.as_deref(), Some("abc"));
    }
}
