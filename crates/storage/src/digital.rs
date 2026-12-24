//! Stage 5 digital logic import: VCD / CSV parsers and `.spt` digital segment
//! writer (aligned via `devices.anchor_ns` / `time_offset_ns` / `time_scale`).

use crate::parquet_store::write_digital_parquet;
use crate::spt::SptStore;
use crate::SegmentRecord;
use core_model::{BenchError, ErrorCode};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

/// Maximum VCD/CSV text size accepted from an external capture or import.
/// Keeps the daemon's peak memory bounded on multi-minute logic captures;
/// larger files are rejected with a structured error instead of OOM-ing.
pub const MAX_VCD_BYTES: usize = 256 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DigitalTransition {
    pub ts_ns: i64,
    pub mask: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DigitalImport {
    pub device_id: String,
    pub bank_id: u8,
    /// `(bit_index, signal_name)` sorted by bit index.
    pub signals: Vec<(u8, String)>,
    pub transitions: Vec<DigitalTransition>,
    pub start_ts_ns: i64,
    pub end_ts_ns: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DigitalImportStats {
    pub segment_seq: u64,
    pub file_path: String,
    pub byte_size: u64,
    pub transitions: usize,
    pub signals: usize,
    pub start_ts_ns: i64,
    pub end_ts_ns: i64,
}

fn digital_err(action: &str, detail: impl Into<String>) -> BenchError {
    BenchError::new(
        ErrorCode::ProbeBusy,
        format!("digital {action} failed: {}", detail.into()),
        "Check the VCD/CSV file format and `digital_signal_map` channel names.",
    )
}

/// Parse a workspace `logic_capture.channels` string such as
/// `D0=CS,D1=SCLK,D2=MOSI` into `(bit_index, signal_name)` pairs.
pub fn parse_channel_map(spec: &str) -> Vec<(u8, String)> {
    let mut out: Vec<(u8, String)> = Vec::new();
    let mut next_bit: u8 = 0;
    for part in spec.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if let Some((left, right)) = part.split_once('=') {
            let left = left.trim();
            let bit = left
                .trim_start_matches(['D', 'd'])
                .parse::<u8>()
                .ok();
            let name = right.trim().to_string();
            if let Some(bit) = bit {
                if bit < 64 && !name.is_empty() {
                    out.push((bit, name));
                }
            }
        } else {
            let name = part.to_string();
            while out.iter().any(|(b, _)| *b == next_bit) {
                next_bit = next_bit.saturating_add(1);
            }
            if next_bit < 64 {
                out.push((next_bit, name));
                next_bit += 1;
            }
        }
    }
    out.sort_by_key(|(b, _)| *b);
    out.dedup_by_key(|(b, _)| *b);
    out
}

fn lookup_bit(channel_map: &[(u8, String)], name: &str) -> Option<u8> {
    channel_map
        .iter()
        .find(|(_, n)| n.eq_ignore_ascii_case(name))
        .map(|(b, _)| *b)
        .or_else(|| {
            channel_map
                .iter()
                .find(|(b, _)| {
                    name.eq_ignore_ascii_case(&format!("D{b}")) || name == b.to_string()
                })
                .map(|(b, _)| *b)
        })
}

/// Preferred signal name for a mapped bit: the workspace alias when present.
fn alias_for_bit(channel_map: &[(u8, String)], bit: u8, fallback: &str) -> String {
    channel_map
        .iter()
        .find(|(b, _)| *b == bit)
        .map(|(_, n)| n.clone())
        .unwrap_or_else(|| fallback.to_string())
}

struct VarInfo {
    /// `bits[j]` is the bank bit for VCD value bit `j` (LSB = 0).
    bits: Vec<Option<u8>>,
}

fn parse_timescale(tokens: &[&str]) -> Result<f64, BenchError> {
    let joined = tokens.concat();
    let split = joined
        .find(|c: char| c.is_ascii_alphabetic())
        .unwrap_or(joined.len());
    let num: f64 = joined[..split].trim().parse().unwrap_or(1.0);
    let unit = joined[split..].to_ascii_lowercase();
    let mult = match unit.as_str() {
        "fs" => 1e-6,
        "ps" => 1e-3,
        "ns" | "" => 1.0,
        "us" => 1e3,
        "ms" => 1e6,
        "s" => 1e9,
        other => {
            return Err(digital_err(
                "vcd parse",
                format!("unknown timescale unit `{other}`"),
            ))
        }
    };
    Ok(num * mult)
}

fn parse_vcd_range(tok: &str) -> Option<(i64, i64)> {
    let t = tok.trim();
    if !t.starts_with('[') || !t.ends_with(']') {
        return None;
    }
    let inner = &t[1..t.len() - 1];
    if let Some((a, b)) = inner.split_once(':') {
        let msb = a.trim().parse::<i64>().ok()?;
        let lsb = b.trim().parse::<i64>().ok()?;
        Some((msb, lsb))
    } else {
        let bit = inner.trim().parse::<i64>().ok()?;
        Some((bit, bit))
    }
}

/// Parse a Value Change Dump (`.vcd`) file into transitions on one bank.
///
/// Streams through `text` one token at a time (no full-file token vector), so
/// peak memory is proportional to the transition count rather than the number
/// of whitespace-separated tokens in header/comments.
pub fn parse_vcd(
    text: &str,
    device_id: &str,
    bank_id: u8,
    channel_map: Option<&[(u8, String)]>,
) -> Result<DigitalImport, BenchError> {
    let mut it = text.split_whitespace();
    let mut timescale_ns = 1.0f64;
    let mut vars: HashMap<String, VarInfo> = HashMap::new();
    let mut used: BTreeMap<u8, String> = BTreeMap::new();
    let mut next_bit: u8 = 0;

    // Header.
    while let Some(tok) = it.next() {
        match tok {
            "$timescale" => {
                let mut parts: Vec<&str> = Vec::new();
                for t in it.by_ref() {
                    if t == "$end" {
                        break;
                    }
                    parts.push(t);
                }
                timescale_ns = parse_timescale(&parts)?;
            }
            "$var" => {
                let mut parts: Vec<&str> = Vec::new();
                for t in it.by_ref() {
                    if t == "$end" {
                        break;
                    }
                    parts.push(t);
                }
                if parts.len() < 4 {
                    continue;
                }
                let width: usize = parts[1].parse().unwrap_or(1).max(1);
                let id = parts[2].to_string();
                let reference = parts[3];
                let range = parts.get(4).and_then(|t| parse_vcd_range(t));
                let (lsb, _msb) = match range {
                    Some((msb, lsb)) if msb >= lsb => (lsb, msb),
                    _ => (0, width as i64 - 1),
                };
                let mut bits = Vec::with_capacity(width);
                for j in 0..width {
                    let pos = lsb + j as i64;
                    let name = if width == 1 {
                        reference.to_string()
                    } else {
                        format!("{reference}[{pos}]")
                    };
                    let mapped = if let Some(map) = channel_map {
                        lookup_bit(map, &name)
                    } else {
                        let b = if next_bit < 64 {
                            let b = next_bit;
                            next_bit += 1;
                            Some(b)
                        } else {
                            None
                        };
                        b
                    };
                    if let Some(bit) = mapped {
                        if bit < 64 {
                            let alias = match channel_map {
                                Some(map) => alias_for_bit(map, bit, &name),
                                None => name.clone(),
                            };
                            used.entry(bit).or_insert(alias);
                            bits.push(Some(bit));
                            continue;
                        }
                    }
                    bits.push(None);
                }
                if bits.iter().any(|b| b.is_some()) {
                    vars.insert(id, VarInfo { bits });
                }
            }
            "$scope" | "$upscope" | "$date" | "$version" | "$comment" | "$attrbegin" => {
                for t in it.by_ref() {
                    if t == "$end" {
                        break;
                    }
                }
            }
            "$enddefinitions" => {
                for t in it.by_ref() {
                    if t == "$end" {
                        break;
                    }
                }
                break;
            }
            _ => {}
        }
    }

    if vars.is_empty() {
        return Err(digital_err(
            "vcd parse",
            "no `$var` declarations found (or none matched the channel map)",
        ));
    }

    // Value-change section.
    let mut transitions: Vec<DigitalTransition> = Vec::new();
    let mut current_ts_ns: i64 = 0;
    let mut mask: u64 = 0;
    let mut emitted: Option<u64> = None;
    let mut seen_value = false;
    let mut last_vcd_time: i64 = i64::MIN;

    let flush_state = |transitions: &mut Vec<DigitalTransition>,
                       emitted: &mut Option<u64>,
                       ts: i64,
                       mask: u64| {
        if *emitted != Some(mask) {
            transitions.push(DigitalTransition { ts_ns: ts, mask });
            *emitted = Some(mask);
        }
    };

    while let Some(tok) = it.next() {
        if let Some(rest) = tok.strip_prefix('#') {
            if seen_value {
                flush_state(&mut transitions, &mut emitted, current_ts_ns, mask);
                seen_value = false;
            }
            let vcd_time = rest
                .parse::<i64>()
                .map_err(|_| digital_err("vcd parse", format!("invalid timestamp `{tok}`")))?;
            if vcd_time < last_vcd_time {
                return Err(digital_err(
                    "vcd parse",
                    format!("non-monotonic timestamp `{tok}`"),
                ));
            }
            last_vcd_time = vcd_time;
            current_ts_ns = (vcd_time as f64 * timescale_ns).round() as i64;
            continue;
        }
        if tok.starts_with('$') {
            // `$dumpvars`, `$dumpon`, `$dumpoff`, `$end`, comments.
            if tok == "$comment" || tok == "$attrbegin" {
                for t in it.by_ref() {
                    if t == "$end" {
                        break;
                    }
                }
            }
            continue;
        }
        let first = tok.chars().next().unwrap_or(' ');
        if matches!(first, '0' | '1' | 'x' | 'X' | 'z' | 'Z') {
            let id = &tok[1..];
            if let Some(var) = vars.get(id) {
                let bit_val = first == '1';
                if let Some(Some(bit)) = var.bits.first() {
                    if *bit < 64 {
                        if bit_val {
                            mask |= 1u64 << *bit;
                        } else {
                            mask &= !(1u64 << *bit);
                        }
                        seen_value = true;
                    }
                }
            }
        } else if matches!(first, 'b' | 'B') {
            let bits_str = &tok[1..];
            let id = it.next().unwrap_or("");
            if let Some(var) = vars.get(id) {
                let chars: Vec<char> = bits_str.chars().collect();
                for (j, bit_slot) in var.bits.iter().enumerate() {
                    let Some(bit) = bit_slot else { continue };
                    if *bit >= 64 {
                        continue;
                    }
                    let ch = if j < chars.len() {
                        chars[chars.len() - 1 - j]
                    } else {
                        '0'
                    };
                    if ch == '1' {
                        mask |= 1u64 << *bit;
                    } else {
                        mask &= !(1u64 << *bit);
                    }
                    seen_value = true;
                }
            }
        } else if matches!(first, 'r' | 'R') {
            let _ = it.next();
        }
    }
    if seen_value || transitions.is_empty() {
        flush_state(&mut transitions, &mut emitted, current_ts_ns, mask);
    }

    if transitions.is_empty() {
        return Err(digital_err("vcd parse", "no value changes found"));
    }
    let signals: Vec<(u8, String)> = used.into_iter().collect();
    let start_ts_ns = transitions.first().map(|t| t.ts_ns).unwrap_or(0);
    let end_ts_ns = transitions.last().map(|t| t.ts_ns).unwrap_or(start_ts_ns);
    Ok(DigitalImport {
        device_id: device_id.to_string(),
        bank_id,
        signals,
        transitions,
        start_ts_ns,
        end_ts_ns,
    })
}

/// Parse a CSV logic capture with a header row: `time_ns,CS,SCLK,...`.
/// Timestamp units are inferred from the first header (`time_ns`, `time_us`,
/// `time_ms`, `time_s`, or plain `time` = ns).
pub fn parse_csv_digital(
    text: &str,
    device_id: &str,
    bank_id: u8,
    channel_map: Option<&[(u8, String)]>,
) -> Result<DigitalImport, BenchError> {
    let mut lines = text
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty() && !l.starts_with('#'));
    let header_line = lines
        .next()
        .ok_or_else(|| digital_err("csv parse", "empty CSV (missing header)"))?;
    let header: Vec<&str> = header_line.split(',').map(|s| s.trim()).collect();
    if header.len() < 2 {
        return Err(digital_err(
            "csv parse",
            "CSV needs a time column plus at least one signal column",
        ));
    }
    let time_hdr = header[0].to_ascii_lowercase();
    let ts_unit = if time_hdr.contains("us") {
        1e3
    } else if time_hdr.contains("ms") {
        1e6
    } else if time_hdr.ends_with("_s") || time_hdr == "time_s" {
        1e9
    } else {
        1.0
    };

    let mut col_bits: Vec<Option<u8>> = Vec::new();
    let mut signals: BTreeMap<u8, String> = BTreeMap::new();
    for (idx, col) in header.iter().enumerate().skip(1) {
        let mapped = if let Some(map) = channel_map {
            lookup_bit(map, col).map(|bit| (bit, alias_for_bit(map, bit, col)))
        } else {
            let bit = (idx - 1) as u8;
            (bit < 64).then(|| (bit, (*col).to_string()))
        };
        match mapped {
            Some((bit, name)) => {
                col_bits.push(Some(bit));
                signals.entry(bit).or_insert(name);
            }
            None => col_bits.push(None),
        }
    }
    if signals.is_empty() {
        return Err(digital_err(
            "csv parse",
            "no CSV columns matched the channel map",
        ));
    }

    let mut transitions: Vec<DigitalTransition> = Vec::new();
    let mut last_mask: Option<u64> = None;
    for (line_no, line) in lines.enumerate() {
        let row: Vec<&str> = line.split(',').map(|s| s.trim()).collect();
        if row.len() < header.len() {
            return Err(digital_err(
                "csv parse",
                format!("row {} has {} columns, expected {}", line_no + 2, row.len(), header.len()),
            ));
        }
        let raw_ts: f64 = row[0].parse().map_err(|_| {
            digital_err(
                "csv parse",
                format!("invalid timestamp `{}` on row {}", row[0], line_no + 2),
            )
        })?;
        let ts_ns = (raw_ts * ts_unit).round() as i64;
        let mut mask = 0u64;
        for (idx, bit_slot) in col_bits.iter().enumerate() {
            let Some(bit) = bit_slot else { continue };
            let val = row[idx + 1].to_ascii_lowercase();
            let high = matches!(val.as_str(), "1" | "true" | "high" | "h" | "on");
            if high {
                mask |= 1u64 << *bit;
            }
        }
        if last_mask != Some(mask) {
            if let Some(prev) = transitions.last() {
                if prev.ts_ns > ts_ns {
                    return Err(digital_err(
                        "csv parse",
                        format!("non-monotonic timestamp on row {}", line_no + 2),
                    ));
                }
            }
            transitions.push(DigitalTransition { ts_ns, mask });
            last_mask = Some(mask);
        }
    }
    if transitions.is_empty() {
        return Err(digital_err("csv parse", "no data rows found"));
    }
    let signals: Vec<(u8, String)> = signals.into_iter().collect();
    let start_ts_ns = transitions.first().map(|t| t.ts_ns).unwrap_or(0);
    let end_ts_ns = transitions.last().map(|t| t.ts_ns).unwrap_or(start_ts_ns);
    Ok(DigitalImport {
        device_id: device_id.to_string(),
        bank_id,
        signals,
        transitions,
        start_ts_ns,
        end_ts_ns,
    })
}

impl SptStore {
    /// Write an imported digital capture into `segments/digital_*.parquet` and
    /// register its alignment + `digital_signal_map` metadata.
    pub fn import_digital(
        &self,
        import: &DigitalImport,
        anchor_ns: i64,
        time_offset_ns: i64,
        time_scale: f64,
    ) -> Result<DigitalImportStats, BenchError> {
        if import.transitions.is_empty() {
            return Err(digital_err("import", "no transitions to import"));
        }
        if import.signals.is_empty() {
            return Err(digital_err("import", "no digital signals declared"));
        }
        if import.signals.iter().any(|(bit, _)| *bit >= 64) {
            return Err(digital_err("import", "bit_index must be < 64"));
        }
        let seq = self.alloc_segment_seq();
        let rel = format!("segments/digital_{seq:06}.parquet");
        let abs = self.dir().join(&rel);
        let rows: Vec<(String, u8, i64, u64)> = import
            .transitions
            .iter()
            .map(|t| {
                (
                    import.device_id.clone(),
                    import.bank_id,
                    t.ts_ns,
                    t.mask,
                )
            })
            .collect();
        let byte_size = write_digital_parquet(&abs, &rows)?;
        let start_ts_ns = import.transitions.iter().map(|t| t.ts_ns).min().unwrap_or(0);
        let end_ts_ns = import
            .transitions
            .iter()
            .map(|t| t.ts_ns)
            .max()
            .unwrap_or(start_ts_ns);
        self.meta().ensure_device(&import.device_id)?;
        self.meta().set_device_alignment(
            &import.device_id,
            anchor_ns,
            time_offset_ns,
            time_scale,
        )?;
        for (bit, name) in &import.signals {
            self.meta().upsert_digital_signal(
                &import.device_id,
                import.bank_id as i64,
                *bit as i64,
                name,
            )?;
        }
        self.meta().insert_segment(&SegmentRecord {
            segment_seq: seq,
            kind: "digital".to_string(),
            file_path: rel.clone(),
            start_ts_ns,
            end_ts_ns,
            byte_size,
            row_count: import.transitions.len() as u64,
        })?;
        Ok(DigitalImportStats {
            segment_seq: seq,
            file_path: rel,
            byte_size,
            transitions: import.transitions.len(),
            signals: import.signals.len(),
            start_ts_ns,
            end_ts_ns,
        })
    }
}
