//! Streaming CSV / JSONL export from `.spt` segments and metadata tables.
//! Bypasses the `bench_sql` 64 KB response cap by writing rows incrementally
//! to any `Write` sink as Parquet batches are consumed.

use crate::parquet_store::{for_each_event, for_each_sample};
use crate::spt::SptStore;
use core_model::{BenchError, ErrorCode};
use std::io::Write;

#[derive(Debug, Clone)]
pub struct ExportQuery {
    /// `samples` | `events` | `frames`.
    pub table: String,
    /// `csv` | `jsonl`.
    pub format: String,
    pub since_ns: Option<i64>,
    pub until_ns: Option<i64>,
    /// Optional row cap; `None` exports everything.
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct ExportStats {
    pub table: String,
    pub format: String,
    pub rows: usize,
    pub bytes: u64,
    pub truncated: bool,
}

fn export_err(context: &str, e: impl std::fmt::Display) -> BenchError {
    BenchError::new(
        ErrorCode::ProbeBusy,
        format!("export {context} failed: {e}"),
        "Check `.spt/` permissions and the table/format arguments (samples|events|frames, csv|jsonl).",
    )
}

fn csv_field(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') || s.contains('\r') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn json_str(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

fn f64_json(v: f64) -> String {
    serde_json::Number::from_f64(v)
        .map(|n| n.to_string())
        .unwrap_or_else(|| "null".into())
}

struct RowSink<W: Write> {
    out: W,
    bytes: u64,
}

impl<W: Write> RowSink<W> {
    fn write_bytes(&mut self, b: &[u8]) -> Result<(), BenchError> {
        self.out.write_all(b).map_err(|e| export_err("write", e))?;
        self.bytes += b.len() as u64;
        Ok(())
    }

    fn line(&mut self, s: &str) -> Result<(), BenchError> {
        self.write_bytes(s.as_bytes())?;
        self.write_bytes(b"\n")
    }
}

/// Stream the selected table into `out` as CSV or JSONL.
pub fn export_table<W: Write>(
    store: &SptStore,
    query: &ExportQuery,
    out: W,
) -> Result<ExportStats, BenchError> {
    let format = query.format.to_ascii_lowercase();
    if format != "csv" && format != "jsonl" {
        return Err(export_err(
            "format",
            format!("unsupported format `{}`", query.format),
        ));
    }
    if let Some(l) = query.limit {
        if l == 0 {
            return Err(export_err("limit", "limit must be >= 1"));
        }
    }
    let table = query.table.to_ascii_lowercase();
    if table == "samples" || table == "events" {
        store.flush()?;
    }
    let since = query.since_ns.unwrap_or(i64::MIN);
    let until = query.until_ns.unwrap_or(i64::MAX);
    let mut sink = RowSink { out, bytes: 0 };
    let mut rows = 0usize;
    let mut truncated = false;

    match table.as_str() {
        "samples" => {
            if format == "csv" {
                sink.line("endpoint_id,channel_id,ts_ns,value,flags")?;
            }
            let segments = store.list_segments()?;
            'segments: for seg in segments.iter().filter(|s| s.kind == "samples") {
                if seg.end_ts_ns < since || seg.start_ts_ns > until {
                    continue;
                }
                let path = store.dir().join(&seg.file_path);
                if !path.is_file() {
                    continue;
                }
                let res = for_each_sample(&path, |s| {
                    if s.ts_ns < since || s.ts_ns > until {
                        return Ok(true);
                    }
                    if let Some(limit) = query.limit {
                        if rows >= limit {
                            truncated = true;
                            return Ok(false);
                        }
                    }
                    if format == "csv" {
                        sink.line(&format!(
                            "{},{},{},{},{}",
                            csv_field(&s.endpoint_id.0),
                            csv_field(&s.channel_id),
                            s.ts_ns,
                            f64_json(s.value),
                            s.flags
                        ))?;
                    } else {
                        sink.line(&format!(
                            "{{\"endpoint_id\":{},\"channel_id\":{},\"ts_ns\":{},\"value\":{},\"flags\":{}}}",
                            json_str(&s.endpoint_id.0),
                            json_str(&s.channel_id),
                            s.ts_ns,
                            f64_json(s.value),
                            s.flags
                        ))?;
                    }
                    rows += 1;
                    Ok(truncated == false)
                });
                res?;
                if truncated {
                    break 'segments;
                }
            }
        }
        "events" => {
            if format == "csv" {
                sink.line("endpoint_id,ts_ns,dir,payload,payload_hex,flags")?;
            }
            let segments = store.list_segments()?;
            'segments: for seg in segments.iter().filter(|s| s.kind == "events") {
                if seg.end_ts_ns < since || seg.start_ts_ns > until {
                    continue;
                }
                let path = store.dir().join(&seg.file_path);
                if !path.is_file() {
                    continue;
                }
                let res = for_each_event(&path, |e| {
                    if e.ts_ns < since || e.ts_ns > until {
                        return Ok(true);
                    }
                    if let Some(limit) = query.limit {
                        if rows >= limit {
                            truncated = true;
                            return Ok(false);
                        }
                    }
                    let dir = match e.dir {
                        core_model::Direction::Rx => "rx",
                        core_model::Direction::Tx => "tx",
                    };
                    let payload_hex = hex(&e.payload);
                    if format == "csv" {
                        let text = String::from_utf8_lossy(&e.payload);
                        sink.line(&format!(
                            "{},{},{},{},{},{}",
                            csv_field(&e.endpoint_id.0),
                            e.ts_ns,
                            dir,
                            csv_field(&text),
                            payload_hex,
                            e.flags
                        ))?;
                    } else {
                        let text = String::from_utf8_lossy(&e.payload);
                        sink.line(&format!(
                            "{{\"endpoint_id\":{},\"ts_ns\":{},\"dir\":{},\"payload\":{},\"payload_hex\":{},\"flags\":{}}}",
                            json_str(&e.endpoint_id.0),
                            e.ts_ns,
                            json_str(dir),
                            json_str(&text),
                            json_str(&payload_hex),
                            e.flags
                        ))?;
                    }
                    rows += 1;
                    Ok(truncated == false)
                });
                res?;
                if truncated {
                    break 'segments;
                }
            }
        }
        "frames" => {
            if format == "csv" {
                sink.line("id,device_id,protocol,ts_ns,summary,bytes_hex,flags_json")?;
            }
            let frames = store.meta().list_protocol_frames(None)?;
            for f in frames {
                if f.ts_ns < since || f.ts_ns > until {
                    continue;
                }
                if let Some(limit) = query.limit {
                    if rows >= limit {
                        truncated = true;
                        break;
                    }
                }
                if format == "csv" {
                    sink.line(&format!(
                        "{},{},{},{},{},{},{}",
                        f.id,
                        csv_field(&f.device_id),
                        csv_field(&f.protocol),
                        f.ts_ns,
                        csv_field(&f.summary),
                        csv_field(&f.bytes_hex),
                        csv_field(&f.flags_json)
                    ))?;
                } else {
                    sink.line(&format!(
                        "{{\"id\":{},\"device_id\":{},\"protocol\":{},\"ts_ns\":{},\"summary\":{},\"bytes_hex\":{},\"flags_json\":{}}}",
                        f.id,
                        json_str(&f.device_id),
                        json_str(&f.protocol),
                        f.ts_ns,
                        json_str(&f.summary),
                        json_str(&f.bytes_hex),
                        json_str(&f.flags_json)
                    ))?;
                }
                rows += 1;
            }
        }
        other => {
            return Err(export_err(
                "table",
                format!("unsupported table `{other}` (use samples|events|frames)"),
            ));
        }
    }
    sink.out.flush().map_err(|e| export_err("flush", e))?;
    Ok(ExportStats {
        table,
        format,
        rows,
        bytes: sink.bytes,
        truncated,
    })
}
