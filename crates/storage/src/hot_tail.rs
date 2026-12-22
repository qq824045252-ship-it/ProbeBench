//! CRC-framed `hot_tail.bin` append log with idempotent crash recovery.

use crate::HotTailHeader;
use core_model::{BenchError, Direction, EndpointId, ErrorCode, RawEvent, SamplePoint};
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::path::Path;

#[derive(Debug, Clone)]
pub enum HotPayload {
    Sample(SamplePoint),
    Event(RawEvent),
}

fn storage_err(action: &str, e: impl std::fmt::Display) -> BenchError {
    BenchError::new(
        ErrorCode::ProbeBusy,
        format!("hot_tail {action} failed: {e}"),
        "Check `.spt/` directory permissions and free disk space.",
    )
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    let len = bytes.len().min(u16::MAX as usize) as u16;
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&bytes[..len as usize]);
}

fn get_str(buf: &[u8], off: &mut usize) -> Option<String> {
    if *off + 2 > buf.len() {
        return None;
    }
    let len = u16::from_le_bytes(buf[*off..*off + 2].try_into().ok()?) as usize;
    *off += 2;
    if *off + len > buf.len() {
        return None;
    }
    let s = String::from_utf8_lossy(&buf[*off..*off + len]).into_owned();
    *off += len;
    Some(s)
}

fn get_u32(buf: &[u8], off: &mut usize) -> Option<u32> {
    if *off + 4 > buf.len() {
        return None;
    }
    let v = u32::from_le_bytes(buf[*off..*off + 4].try_into().ok()?);
    *off += 4;
    Some(v)
}

fn get_i64(buf: &[u8], off: &mut usize) -> Option<i64> {
    if *off + 8 > buf.len() {
        return None;
    }
    let v = i64::from_le_bytes(buf[*off..*off + 8].try_into().ok()?);
    *off += 8;
    Some(v)
}

fn get_f64(buf: &[u8], off: &mut usize) -> Option<f64> {
    if *off + 8 > buf.len() {
        return None;
    }
    let v = f64::from_le_bytes(buf[*off..*off + 8].try_into().ok()?);
    *off += 8;
    Some(v)
}

pub fn encode_payload(payload: &HotPayload) -> Vec<u8> {
    let mut out = Vec::new();
    match payload {
        HotPayload::Sample(s) => {
            out.push(1);
            put_str(&mut out, &s.endpoint_id.0);
            put_str(&mut out, &s.channel_id);
            out.extend_from_slice(&s.ts_ns.to_le_bytes());
            out.extend_from_slice(&s.value.to_le_bytes());
            out.extend_from_slice(&s.flags.to_le_bytes());
        }
        HotPayload::Event(e) => {
            out.push(2);
            put_str(&mut out, &e.endpoint_id.0);
            out.extend_from_slice(&e.ts_ns.to_le_bytes());
            out.push(match e.dir {
                Direction::Rx => 0,
                Direction::Tx => 1,
            });
            out.extend_from_slice(&e.flags.to_le_bytes());
            let len = e.payload.len().min(u32::MAX as usize) as u32;
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&e.payload[..len as usize]);
        }
    }
    out
}

pub fn decode_payload(buf: &[u8]) -> Option<HotPayload> {
    if buf.is_empty() {
        return None;
    }
    let tag = buf[0];
    let mut off = 1usize;
    match tag {
        1 => {
            let endpoint_id = get_str(buf, &mut off)?;
            let channel_id = get_str(buf, &mut off)?;
            let ts_ns = get_i64(buf, &mut off)?;
            let value = get_f64(buf, &mut off)?;
            let flags = get_u32(buf, &mut off)?;
            Some(HotPayload::Sample(SamplePoint {
                endpoint_id: EndpointId(endpoint_id),
                channel_id,
                ts_ns,
                value,
                flags,
            }))
        }
        2 => {
            let endpoint_id = get_str(buf, &mut off)?;
            let ts_ns = get_i64(buf, &mut off)?;
            if off >= buf.len() {
                return None;
            }
            let dir = match buf[off] {
                0 => Direction::Rx,
                1 => Direction::Tx,
                _ => return None,
            };
            off += 1;
            let flags = get_u32(buf, &mut off)?;
            let len = get_u32(buf, &mut off)? as usize;
            if off + len > buf.len() {
                return None;
            }
            let payload = buf[off..off + len].to_vec();
            Some(HotPayload::Event(RawEvent {
                endpoint_id: EndpointId(endpoint_id),
                ts_ns,
                dir,
                payload,
                flags,
            }))
        }
        _ => None,
    }
}

/// Append a batch of framed records in one write.
pub fn append_hot_records(
    path: &Path,
    records: &[(u64, HotPayload)],
) -> Result<usize, BenchError> {
    if records.is_empty() {
        return Ok(0);
    }
    let mut batch = Vec::new();
    for (seq, payload) in records {
        let encoded = encode_payload(payload);
        batch.extend_from_slice(&HotTailHeader::encode_record(*seq, &encoded));
    }
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| storage_err("open", e))?;
    file.write_all(&batch).map_err(|e| storage_err("write", e))?;
    file.flush().map_err(|e| storage_err("flush", e))?;
    Ok(batch.len())
}

/// Read all valid records, truncating any partial/corrupt tail in place.
pub fn recover_hot_tail(path: &Path) -> Result<Vec<(HotTailHeader, HotPayload)>, BenchError> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let mut file = OpenOptions::new()
        .read(true)
        .open(path)
        .map_err(|e| storage_err("open for recovery", e))?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf)
        .map_err(|e| storage_err("read for recovery", e))?;

    let mut out = Vec::new();
    let mut off = 0usize;
    while off < buf.len() {
        let Some((hdr, payload_bytes)) = HotTailHeader::decode_record(&buf[off..]) else {
            break;
        };
        let Some(payload) = decode_payload(payload_bytes) else {
            break;
        };
        let rec_len = 16usize + hdr.payload_len as usize;
        if off + rec_len > buf.len() {
            break;
        }
        out.push((hdr, payload));
        off += rec_len;
    }
    if off < buf.len() {
        let f = OpenOptions::new()
            .write(true)
            .open(path)
            .map_err(|e| storage_err("open for truncate", e))?;
        f.set_len(off as u64)
            .map_err(|e| storage_err("truncate tail", e))?;
    }
    Ok(out)
}

/// Drop all hot-tail records after a successful Parquet seal.
pub fn truncate_hot_tail(path: &Path) -> Result<(), BenchError> {
    if !path.exists() {
        return Ok(());
    }
    let f = OpenOptions::new()
        .write(true)
        .open(path)
        .map_err(|e| storage_err("open for truncate", e))?;
    f.set_len(0).map_err(|e| storage_err("truncate", e))?;
    Ok(())
}
