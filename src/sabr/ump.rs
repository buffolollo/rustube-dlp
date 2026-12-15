//! UMP (Universal Media Protocol) parser for SABR responses.
//! Adapted from the MIT-licensed `sabr-rs` crate / LuanRT googlevideo.
//! Frame: [YT-varint type][YT-varint size][raw bytes]. NOTE: YouTube's
//! varint is NOT protobuf varint (see read_varint ranges).

pub const MEDIA_HEADER: u32 = 20;
pub const MEDIA: u32 = 21;
pub const MEDIA_END: u32 = 22;
pub const NEXT_REQUEST_POLICY: u32 = 35;
pub const FORMAT_INITIALIZATION_METADATA: u32 = 42;
pub const SABR_REDIRECT: u32 = 43;
pub const SABR_ERROR: u32 = 44;
pub const SABR_CONTEXT_UPDATE: u32 = 57;
pub const STREAM_PROTECTION_STATUS: u32 = 58;
pub const SABR_CONTEXT_SENDING_POLICY: u32 = 59;

pub fn read_varint(buf: &[u8]) -> Option<(u32, usize)> {
    let first = *buf.first()?;
    if first < 128 {
        Some((first as u32, 1))
    } else if first < 192 {
        let b1 = *buf.get(1)?;
        Some(((first as u32 & 0x3F) + 64 * b1 as u32, 2))
    } else if first < 224 {
        let b1 = *buf.get(1)?; let b2 = *buf.get(2)?;
        Some(((first as u32 & 0x1F) + 32 * (b1 as u32 + 256 * b2 as u32), 3))
    } else if first < 240 {
        let b1 = *buf.get(1)?; let b2 = *buf.get(2)?; let b3 = *buf.get(3)?;
        Some(((first as u32 & 0x0F) + 16 * (b1 as u32 + 256 * (b2 as u32 + 256 * b3 as u32)), 4))
    } else {
        if buf.len() < 5 { return None; }
        Some((u32::from_le_bytes([buf[1], buf[2], buf[3], buf[4]]), 5))
    }
}

#[derive(Debug, Clone)]
pub struct UmpPart {
    pub part_type: u32,
    pub data: Vec<u8>,
}

pub struct UmpParser {
    buffer: Vec<u8>,
}

impl UmpParser {
    pub fn new() -> Self { Self { buffer: Vec::new() } }
    pub fn push(&mut self, data: &[u8]) { self.buffer.extend_from_slice(data); }
    pub fn next_part(&mut self) -> Option<UmpPart> {
        let buf = &self.buffer;
        let (part_type, type_len) = read_varint(buf)?;
        let (part_size, size_len) = read_varint(buf.get(type_len..)?)?;
        let header_len = type_len + size_len;
        let total_len = header_len + part_size as usize;
        if buf.len() < total_len { return None; }
        let data = buf[header_len..total_len].to_vec();
        self.buffer.drain(..total_len);
        Some(UmpPart { part_type, data })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn write_varint(out: &mut Vec<u8>, value: u32) {
        if value < 128 { out.push(value as u8); }
        else if value < 128 + 64 * 256 { out.push(128 | (value % 64) as u8); out.push((value / 64) as u8); }
        else if value < 32 + 32 * 256 * 256 { out.push(192 | (value % 32) as u8); let r = value / 32; out.push((r % 256) as u8); out.push((r / 256) as u8); }
        else { out.push(240); out.extend_from_slice(&value.to_le_bytes()); }
    }
    #[test]
    fn chunked() {
        let mut out = Vec::new();
        write_varint(&mut out, MEDIA_HEADER); write_varint(&mut out, 300);
        out.extend(std::iter::repeat(7u8).take(300));
        let mut p = UmpParser::new();
        for b in out.chunks(17) { p.push(b); }
        let part = p.next_part().unwrap();
        assert_eq!(part.part_type, MEDIA_HEADER);
        assert_eq!(part.data.len(), 300);
    }
}
