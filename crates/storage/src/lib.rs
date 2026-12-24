use serde::{Deserialize, Serialize};

pub mod digital;
pub mod duck;
pub mod export;
pub mod hot_tail;
pub mod meta;
pub mod parquet_store;
pub mod spt;

pub use digital::{
    parse_channel_map, parse_csv_digital, parse_vcd, DigitalImport, DigitalImportStats,
    DigitalTransition, MAX_VCD_BYTES,
};
pub use duck::{duckdb_available, query_sql, query_sql_cached, DuckCache, SqlResult};
pub use export::{export_table, ExportQuery, ExportStats};
pub use meta::*;
pub use parquet_store::{for_each_event, for_each_sample, read_events_parquet, read_samples_parquet};
pub use spt::{spt_dir_for_workspace, FlushStats, SptConfig, SptStore};

pub const META_SCHEMA_SQL: &str = include_str!("../sql/meta_schema.sql");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordingMode {
    Ring,
    Full,
}

/// Idempotent `hot_tail.bin` record header: (segment_seq, crc32, payload_len).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotTailHeader {
    pub segment_seq: u64,
    pub crc32: u32,
    pub payload_len: u32,
}

impl HotTailHeader {
    pub fn encode_record(segment_seq: u64, payload: &[u8]) -> Vec<u8> {
        let crc = crc32_ieee(payload);
        let mut out = Vec::with_capacity(16 + payload.len());
        out.extend_from_slice(&segment_seq.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(payload);
        out
    }

    pub fn decode_record(buf: &[u8]) -> Option<(Self, &[u8])> {
        if buf.len() < 16 {
            return None;
        }
        let segment_seq = u64::from_le_bytes(buf[0..8].try_into().ok()?);
        let crc32 = u32::from_le_bytes(buf[8..12].try_into().ok()?);
        let payload_len = u32::from_le_bytes(buf[12..16].try_into().ok()?);
        let end = 16usize.checked_add(payload_len as usize)?;
        if buf.len() < end {
            return None;
        }
        let payload = &buf[16..end];
        if crc32_ieee(payload) != crc32 {
            return None;
        }
        Some((Self { segment_seq, crc32, payload_len }, payload))
    }
}

/// Standard IEEE 802.3 CRC32 (no external crate required for Stage 0).
pub fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hot_tail_roundtrip_and_corruption_check() {
        let mut rec = HotTailHeader::encode_record(42, b"hello parquet");
        let (hdr, payload) = HotTailHeader::decode_record(&rec).expect("valid record");
        assert_eq!(hdr.segment_seq, 42);
        assert_eq!(payload, b"hello parquet");

        // Flip one payload byte -> must fail CRC check.
        let last = rec.len() - 1;
        rec[last] ^= 0x01;
        assert!(HotTailHeader::decode_record(&rec).is_none());
    }
}
