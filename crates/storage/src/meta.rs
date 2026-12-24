//! `meta.sqlite` WAL metadata store for `.spt/` session packages.

use crate::META_SCHEMA_SQL;
use core_model::{BenchError, ErrorCode};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::{Arc, Mutex};

fn sql_err(context: &str, e: impl std::fmt::Display) -> BenchError {
    BenchError::new(
        ErrorCode::ProbeBusy,
        format!("meta.sqlite {context} failed: {e}"),
        "Check `.spt/` directory permissions and free disk space.",
    )
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SegmentRecord {
    pub segment_seq: u64,
    pub kind: String,
    pub file_path: String,
    pub start_ts_ns: i64,
    pub end_ts_ns: i64,
    pub byte_size: u64,
    #[serde(default)]
    pub row_count: u64,
}

/// Persisted `@SYNC` anchor with host receive time (`host_ts_ns` = epoch ns).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncAnchorRow {
    pub seq: u32,
    pub mcu_us: u64,
    pub host_ts_ns: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionLogRow {
    pub act_id: String,
    pub ts_ns: i64,
    pub device_id: String,
    pub action: String,
    pub params_json: String,
    pub ref_annotation_id: Option<String>,
    pub before_summary: Option<String>,
    pub after_summary: Option<String>,
    pub state_rev: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProtocolFrameRow {
    pub id: i64,
    pub device_id: String,
    pub protocol: String,
    pub ts_ns: i64,
    pub summary: String,
    pub bytes_hex: String,
    pub flags_json: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceRow {
    pub device_id: String,
    pub alias: String,
    pub role: Option<String>,
    pub note: Option<String>,
    pub anchor_ns: i64,
    pub time_offset_ns: i64,
    pub time_scale: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChannelRow {
    pub endpoint_id: String,
    pub channel_id: String,
    pub unit: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DigitalSignalRow {
    pub device_id: String,
    pub bank_id: i64,
    pub bit_index: i64,
    pub signal_name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnnotationRow {
    pub annotation_id: String,
    pub device_id: Option<String>,
    pub start_ts_ns: i64,
    pub end_ts_ns: i64,
    pub label: String,
    pub processed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GapRow {
    pub endpoint_id: String,
    pub start_ts_ns: i64,
    pub end_ts_ns: i64,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MinMaxRow {
    pub endpoint_id: String,
    pub channel_id: String,
    pub bucket_ns: i64,
    pub min_val: f64,
    pub max_val: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionRow {
    pub session_id: String,
    pub started_at_ns: i64,
    pub recording_mode: String,
    pub workspace_path: String,
}

/// Compact storage counters surfaced by `bench_observe` after a daemon restart
/// (the RAM ring is empty, but history is still queryable via `bench_sql`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryStats {
    pub samples: u64,
    pub events: u64,
    pub protocol_frames: u64,
    pub sync_anchors: u64,
    pub action_log: u64,
    pub segments: u64,
    pub last_ts_ns: Option<i64>,
}

/// Add a column to a pre-existing table when opening a `.spt` package created
/// before the column existed. Fresh databases already have it via the schema.
fn ensure_column(
    conn: &Connection,
    table: &str,
    column: &str,
    decl: &str,
) -> Result<bool, BenchError> {
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .map_err(|e| sql_err("schema check", e))?;
    let exists = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(|e| sql_err("schema check", e))?
        .filter_map(|r| r.ok())
        .any(|name| name == column);
    drop(stmt);
    if !exists {
        conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {decl}"))
            .map_err(|e| sql_err("schema migrate", e))?;
        return Ok(true);
    }
    Ok(false)
}

#[derive(Clone)]
pub struct MetaDb {
    conn: Arc<Mutex<Connection>>,
}

impl MetaDb {
    pub fn open(path: &Path) -> Result<Self, BenchError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                BenchError::new(
                    ErrorCode::ProbeBusy,
                    format!("cannot create {}: {e}", parent.display()),
                    "Check `.spt/` directory permissions.",
                )
            })?;
        }
        let conn = Connection::open(path).map_err(|e| sql_err("open", e))?;
        conn.execute_batch("PRAGMA busy_timeout = 5000;")
            .map_err(|e| sql_err("busy_timeout", e))?;
        conn.execute_batch(META_SCHEMA_SQL)
            .map_err(|e| sql_err("schema init", e))?;
        let added_row_count = ensure_column(
            &conn,
            "segment_index",
            "row_count",
            "INTEGER NOT NULL DEFAULT 0",
        )?;
        ensure_column(
            &conn,
            "sync_anchors",
            "host_ts_ns",
            "INTEGER NOT NULL DEFAULT 0",
        )?;
        let meta = Self {
            conn: Arc::new(Mutex::new(conn)),
        };
        if added_row_count {
            // One-time repair for legacy `.spt` packages: read Parquet row
            // counts from footers so observe history counters are not zero.
            let base = path.parent().unwrap_or_else(|| Path::new("."));
            if let Ok(segments) = meta.list_segments() {
                for seg in segments {
                    let abs = base.join(&seg.file_path);
                    if let Ok(n) = crate::parquet_store::parquet_num_rows(&abs) {
                        let _ = meta.update_segment_row_count(seg.segment_seq, n);
                    }
                }
            }
        }
        Ok(meta)
    }

    /// Cheap change-detection fingerprint of everything injected into the
    /// in-memory DuckDB snapshot. `total_changes()` catches every in-place
    /// UPDATE (e.g. min/max pyramid growth, device alias/note edits) that a
    /// row-count fingerprint would miss; `PRAGMA data_version` catches writes
    /// from any other connection to `meta.sqlite`.
    pub fn fingerprint(&self) -> Result<String, BenchError> {
        let conn = self.conn.lock().unwrap();
        let changes: i64 = conn
            .query_row("SELECT total_changes()", [], |row| row.get(0))
            .map_err(|e| sql_err("fingerprint", e))?;
        let data_version: i64 = conn
            .query_row("PRAGMA data_version", [], |row| row.get(0))
            .map_err(|e| sql_err("fingerprint", e))?;
        Ok(format!("changes={changes}|data_version={data_version}"))
    }

    /// Counters for the `observe` history hint (no Parquet scan).
    pub fn history_stats(&self) -> Result<HistoryStats, BenchError> {
        let conn = self.conn.lock().unwrap();
        let count = |sql: &str| -> Result<u64, BenchError> {
            let n: i64 = conn
                .query_row(sql, [], |row| row.get(0))
                .map_err(|e| sql_err("history_stats", e))?;
            Ok(n.max(0) as u64)
        };
        let last_ts_ns: Option<i64> = conn
            .query_row(
                "SELECT MAX(ts) FROM (SELECT MAX(ts_ns) AS ts FROM protocol_frames UNION ALL SELECT MAX(ts_ns) FROM action_log UNION ALL SELECT MAX(end_ts_ns) FROM segment_index)",
                [],
                |row| row.get(0),
            )
            .map_err(|e| sql_err("history_stats", e))?;
        let sum_kind = |kind: &str| -> Result<u64, BenchError> {
            let n: i64 = conn
                .query_row(
                    "SELECT COALESCE(SUM(row_count), 0) FROM segment_index WHERE kind = ?1",
                    params![kind],
                    |row| row.get(0),
                )
                .map_err(|e| sql_err("history_stats", e))?;
            Ok(n.max(0) as u64)
        };
        Ok(HistoryStats {
            samples: sum_kind("samples")?,
            events: sum_kind("events")?,
            protocol_frames: count("SELECT COUNT(*) FROM protocol_frames")?,
            sync_anchors: count("SELECT COUNT(*) FROM sync_anchors")?,
            action_log: count("SELECT COUNT(*) FROM action_log")?,
            segments: count("SELECT COUNT(*) FROM segment_index")?,
            last_ts_ns,
        })
    }

    pub fn upsert_session(
        &self,
        session_id: &str,
        started_at_ns: i64,
        recording_mode: &str,
        workspace_path: &str,
    ) -> Result<(), BenchError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO sessions(session_id, started_at_ns, recording_mode, workspace_path)
             VALUES(?1, ?2, ?3, ?4)
             ON CONFLICT(session_id) DO UPDATE SET
               started_at_ns=excluded.started_at_ns,
               recording_mode=excluded.recording_mode,
               workspace_path=excluded.workspace_path",
            params![session_id, started_at_ns, recording_mode, workspace_path],
        )
        .map_err(|e| sql_err("upsert_session", e))?;
        Ok(())
    }

    pub fn ensure_device(&self, device_id: &str) -> Result<(), BenchError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO devices(device_id, alias) VALUES(?1, ?1)",
            params![device_id],
        )
        .map_err(|e| sql_err("ensure_device", e))?;
        Ok(())
    }

    pub fn insert_sync_anchor(
        &self,
        device_id: &str,
        seq: u32,
        mcu_us: u64,
        host_ts_ns: i64,
    ) -> Result<(), BenchError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO sync_anchors(device_id, seq, mcu_us, host_ts_ns)
             VALUES(?1, ?2, ?3, ?4)",
            params![device_id, seq as i64, mcu_us as i64, host_ts_ns],
        )
        .map_err(|e| sql_err("insert_sync_anchor", e))?;
        Ok(())
    }

    pub fn list_sync_anchors(
        &self,
        device_id: &str,
    ) -> Result<Vec<SyncAnchorRow>, BenchError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT seq, mcu_us, host_ts_ns FROM sync_anchors WHERE device_id = ?1
                 ORDER BY mcu_us ASC, seq ASC, host_ts_ns ASC",
            )
            .map_err(|e| sql_err("list_sync_anchors prepare", e))?;
        let rows = stmt
            .query_map(params![device_id], |row| {
                Ok(SyncAnchorRow {
                    seq: row.get::<_, i64>(0)? as u32,
                    mcu_us: row.get::<_, i64>(1)? as u64,
                    host_ts_ns: row.get(2)?,
                })
            })
            .map_err(|e| sql_err("list_sync_anchors query", e))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| sql_err("list_sync_anchors row", e))?);
        }
        Ok(out)
    }

    /// Newest `limit` anchors by host receive time (ascending order) so a fit
    /// uses only the current MCU boot and stays cheap with large histories.
    pub fn list_recent_sync_anchors(
        &self,
        device_id: &str,
        limit: usize,
    ) -> Result<Vec<SyncAnchorRow>, BenchError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT seq, mcu_us, host_ts_ns FROM sync_anchors WHERE device_id = ?1
                 ORDER BY host_ts_ns DESC, mcu_us DESC, seq DESC LIMIT ?2",
            )
            .map_err(|e| sql_err("list_recent_sync_anchors prepare", e))?;
        let rows = stmt
            .query_map(params![device_id, limit as i64], |row| {
                Ok(SyncAnchorRow {
                    seq: row.get::<_, i64>(0)? as u32,
                    mcu_us: row.get::<_, i64>(1)? as u64,
                    host_ts_ns: row.get(2)?,
                })
            })
            .map_err(|e| sql_err("list_recent_sync_anchors query", e))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| sql_err("list_recent_sync_anchors row", e))?);
        }
        out.reverse();
        Ok(out)
    }

    pub fn upsert_digital_signal(
        &self,
        device_id: &str,
        bank_id: i64,
        bit_index: i64,
        signal_name: &str,
    ) -> Result<(), BenchError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO digital_signal_map(device_id, bank_id, bit_index, signal_name)
             VALUES(?1, ?2, ?3, ?4)
             ON CONFLICT(device_id, bank_id, bit_index) DO UPDATE SET signal_name=excluded.signal_name",
            params![device_id, bank_id, bit_index, signal_name],
        )
        .map_err(|e| sql_err("upsert_digital_signal", e))?;
        Ok(())
    }

    pub fn insert_protocol_frame(
        &self,
        device_id: &str,
        protocol: &str,
        ts_ns: i64,
        summary: &str,
        bytes_hex: &str,
        flags_json: &str,
    ) -> Result<i64, BenchError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO protocol_frames(device_id, protocol, ts_ns, summary, bytes_hex, flags_json)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
            params![device_id, protocol, ts_ns, summary, bytes_hex, flags_json],
        )
        .map_err(|e| sql_err("insert_protocol_frame", e))?;
        Ok(conn.last_insert_rowid())
    }

    pub fn list_protocol_frames(
        &self,
        limit: Option<usize>,
    ) -> Result<Vec<ProtocolFrameRow>, BenchError> {
        let conn = self.conn.lock().unwrap();
        let mut out = Vec::new();
        if let Some(n) = limit {
            let mut stmt = conn
                .prepare(
                    "SELECT id, device_id, protocol, ts_ns, summary, bytes_hex, flags_json
                     FROM protocol_frames ORDER BY id DESC LIMIT ?1",
                )
                .map_err(|e| sql_err("list_protocol_frames prepare", e))?;
            let rows = stmt
                .query_map(params![n as i64], |row| {
                    Ok(ProtocolFrameRow {
                        id: row.get(0)?,
                        device_id: row.get(1)?,
                        protocol: row.get(2)?,
                        ts_ns: row.get(3)?,
                        summary: row.get(4)?,
                        bytes_hex: row.get(5)?,
                        flags_json: row.get(6)?,
                    })
                })
                .map_err(|e| sql_err("list_protocol_frames query", e))?;
            for r in rows {
                out.push(r.map_err(|e| sql_err("list_protocol_frames row", e))?);
            }
            out.reverse();
        } else {
            let mut stmt = conn
                .prepare(
                    "SELECT id, device_id, protocol, ts_ns, summary, bytes_hex, flags_json
                     FROM protocol_frames ORDER BY id ASC",
                )
                .map_err(|e| sql_err("list_protocol_frames prepare", e))?;
            let rows = stmt
                .query_map([], |row| {
                    Ok(ProtocolFrameRow {
                        id: row.get(0)?,
                        device_id: row.get(1)?,
                        protocol: row.get(2)?,
                        ts_ns: row.get(3)?,
                        summary: row.get(4)?,
                        bytes_hex: row.get(5)?,
                        flags_json: row.get(6)?,
                    })
                })
                .map_err(|e| sql_err("list_protocol_frames query", e))?;
            for r in rows {
                out.push(r.map_err(|e| sql_err("list_protocol_frames row", e))?);
            }
        }
        Ok(out)
    }

    pub fn upsert_device(
        &self,
        device_id: &str,
        alias: &str,
        role: Option<&str>,
        note: Option<&str>,
    ) -> Result<(), BenchError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO devices(device_id, alias, role, note)
             VALUES(?1, ?2, ?3, ?4)
             ON CONFLICT(device_id) DO UPDATE SET
               alias=excluded.alias,
               role=excluded.role,
               note=COALESCE(excluded.note, devices.note)",
            params![device_id, alias, role, note],
        )
        .map_err(|e| sql_err("upsert_device", e))?;
        Ok(())
    }

    pub fn update_device_note(
        &self,
        device_id: &str,
        note: Option<&str>,
    ) -> Result<(), BenchError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE devices SET note = ?1 WHERE device_id = ?2",
            params![note, device_id],
        )
        .map_err(|e| sql_err("update_device_note", e))?;
        Ok(())
    }

    pub fn set_device_alignment(
        &self,
        device_id: &str,
        anchor_ns: i64,
        time_offset_ns: i64,
        time_scale: f64,
    ) -> Result<(), BenchError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE devices SET anchor_ns=?1, time_offset_ns=?2, time_scale=?3 WHERE device_id=?4",
            params![anchor_ns, time_offset_ns, time_scale, device_id],
        )
        .map_err(|e| sql_err("set_device_alignment", e))?;
        Ok(())
    }

    pub fn upsert_channel(
        &self,
        endpoint_id: &str,
        channel_id: &str,
        unit: Option<&str>,
    ) -> Result<(), BenchError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO channels(endpoint_id, channel_id, unit) VALUES(?1, ?2, ?3)
             ON CONFLICT(endpoint_id, channel_id) DO UPDATE SET unit=COALESCE(excluded.unit, channels.unit)",
            params![endpoint_id, channel_id, unit],
        )
        .map_err(|e| sql_err("upsert_channel", e))?;
        Ok(())
    }

    pub fn insert_segment(&self, seg: &SegmentRecord) -> Result<(), BenchError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO segment_index(segment_seq, kind, file_path, start_ts_ns, end_ts_ns, byte_size, row_count)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                seg.segment_seq as i64,
                seg.kind,
                seg.file_path,
                seg.start_ts_ns,
                seg.end_ts_ns,
                seg.byte_size as i64,
                seg.row_count as i64
            ],
        )
        .map_err(|e| sql_err("insert_segment", e))?;
        Ok(())
    }

    pub fn update_segment_row_count(&self, segment_seq: u64, row_count: u64) -> Result<(), BenchError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE segment_index SET row_count = ?1 WHERE segment_seq = ?2",
            params![row_count as i64, segment_seq as i64],
        )
        .map_err(|e| sql_err("update_segment_row_count", e))?;
        Ok(())
    }

    pub fn delete_segment(&self, segment_seq: u64) -> Result<(), BenchError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM segment_index WHERE segment_seq = ?1",
            params![segment_seq as i64],
        )
        .map_err(|e| sql_err("delete_segment", e))?;
        Ok(())
    }

    pub fn segment_exists(&self, segment_seq: u64) -> Result<bool, BenchError> {
        Ok(self.segment_kind(segment_seq)?.is_some())
    }

    pub fn segment_kind(&self, segment_seq: u64) -> Result<Option<String>, BenchError> {
        let conn = self.conn.lock().unwrap();
        let kind: Option<String> = conn
            .query_row(
                "SELECT kind FROM segment_index WHERE segment_seq = ?1",
                params![segment_seq as i64],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| sql_err("segment_kind", e))?;
        Ok(kind)
    }

    pub fn max_segment_seq(&self) -> Result<u64, BenchError> {
        let conn = self.conn.lock().unwrap();
        let max: Option<i64> = conn
            .query_row("SELECT MAX(segment_seq) FROM segment_index", [], |row| row.get(0))
            .map_err(|e| sql_err("max_segment_seq", e))?;
        Ok(max.unwrap_or(0).max(0) as u64)
    }

    pub fn list_segments(&self) -> Result<Vec<SegmentRecord>, BenchError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT segment_seq, kind, file_path, start_ts_ns, end_ts_ns, byte_size, row_count
                 FROM segment_index ORDER BY segment_seq ASC",
            )
            .map_err(|e| sql_err("list_segments prepare", e))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(SegmentRecord {
                    segment_seq: row.get::<_, i64>(0)? as u64,
                    kind: row.get(1)?,
                    file_path: row.get(2)?,
                    start_ts_ns: row.get(3)?,
                    end_ts_ns: row.get(4)?,
                    byte_size: row.get::<_, i64>(5)? as u64,
                    row_count: row.get::<_, i64>(6)? as u64,
                })
            })
            .map_err(|e| sql_err("list_segments query", e))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| sql_err("list_segments row", e))?);
        }
        Ok(out)
    }

    pub fn insert_action_log(&self, row: &ActionLogRow) -> Result<(), BenchError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO action_log(
                act_id, ts_ns, device_id, action, params_json,
                ref_annotation_id, before_summary, after_summary, state_rev)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                row.act_id,
                row.ts_ns,
                row.device_id,
                row.action,
                row.params_json,
                row.ref_annotation_id,
                row.before_summary,
                row.after_summary,
                row.state_rev
            ],
        )
        .map_err(|e| sql_err("insert_action_log", e))?;
        Ok(())
    }

    pub fn list_action_log(&self) -> Result<Vec<ActionLogRow>, BenchError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT act_id, ts_ns, device_id, action, params_json,
                        ref_annotation_id, before_summary, after_summary, state_rev
                 FROM action_log ORDER BY ts_ns ASC, act_id ASC",
            )
            .map_err(|e| sql_err("list_action_log prepare", e))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(ActionLogRow {
                    act_id: row.get(0)?,
                    ts_ns: row.get(1)?,
                    device_id: row.get(2)?,
                    action: row.get(3)?,
                    params_json: row.get(4)?,
                    ref_annotation_id: row.get(5)?,
                    before_summary: row.get(6)?,
                    after_summary: row.get(7)?,
                    state_rev: row.get(8)?,
                })
            })
            .map_err(|e| sql_err("list_action_log query", e))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| sql_err("list_action_log row", e))?);
        }
        Ok(out)
    }

    pub fn insert_gap(
        &self,
        endpoint_id: &str,
        start_ts_ns: i64,
        end_ts_ns: i64,
        reason: &str,
    ) -> Result<(), BenchError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO gaps(endpoint_id, start_ts_ns, end_ts_ns, reason) VALUES(?1, ?2, ?3, ?4)",
            params![endpoint_id, start_ts_ns, end_ts_ns, reason],
        )
        .map_err(|e| sql_err("insert_gap", e))?;
        Ok(())
    }

    pub fn insert_annotation(&self, ann: &AnnotationRow) -> Result<(), BenchError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO annotations(annotation_id, device_id, start_ts_ns, end_ts_ns, label, processed)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                ann.annotation_id,
                ann.device_id,
                ann.start_ts_ns,
                ann.end_ts_ns,
                ann.label,
                if ann.processed { 1 } else { 0 }
            ],
        )
        .map_err(|e| sql_err("insert_annotation", e))?;
        Ok(())
    }

    pub fn mark_annotation_processed(&self, annotation_id: &str) -> Result<bool, BenchError> {
        let conn = self.conn.lock().unwrap();
        let n = conn
            .execute(
                "UPDATE annotations SET processed = 1 WHERE annotation_id = ?1",
                params![annotation_id],
            )
            .map_err(|e| sql_err("mark_annotation_processed", e))?;
        Ok(n > 0)
    }

    pub fn upsert_minmax(&self, row: &MinMaxRow) -> Result<(), BenchError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO minmax_pyramid(endpoint_id, channel_id, bucket_ns, min_val, max_val)
             VALUES(?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(endpoint_id, channel_id, bucket_ns) DO UPDATE SET
               min_val=MIN(minmax_pyramid.min_val, excluded.min_val),
               max_val=MAX(minmax_pyramid.max_val, excluded.max_val)",
            params![
                row.endpoint_id,
                row.channel_id,
                row.bucket_ns,
                row.min_val,
                row.max_val
            ],
        )
        .map_err(|e| sql_err("upsert_minmax", e))?;
        Ok(())
    }

    pub fn prune_minmax_before(&self, cutoff_ns: i64) -> Result<(), BenchError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM minmax_pyramid WHERE bucket_ns < ?1",
            params![cutoff_ns],
        )
        .map_err(|e| sql_err("prune_minmax", e))?;
        Ok(())
    }

    pub fn list_devices(&self) -> Result<Vec<DeviceRow>, BenchError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT device_id, alias, role, note, anchor_ns, time_offset_ns, time_scale FROM devices ORDER BY device_id")
            .map_err(|e| sql_err("list_devices prepare", e))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(DeviceRow {
                    device_id: row.get(0)?,
                    alias: row.get(1)?,
                    role: row.get(2)?,
                    note: row.get(3)?,
                    anchor_ns: row.get(4)?,
                    time_offset_ns: row.get(5)?,
                    time_scale: row.get(6)?,
                })
            })
            .map_err(|e| sql_err("list_devices query", e))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| sql_err("list_devices row", e))?);
        }
        Ok(out)
    }

    pub fn list_channels(&self) -> Result<Vec<ChannelRow>, BenchError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT endpoint_id, channel_id, unit FROM channels ORDER BY endpoint_id, channel_id")
            .map_err(|e| sql_err("list_channels prepare", e))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(ChannelRow {
                    endpoint_id: row.get(0)?,
                    channel_id: row.get(1)?,
                    unit: row.get(2)?,
                })
            })
            .map_err(|e| sql_err("list_channels query", e))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| sql_err("list_channels row", e))?);
        }
        Ok(out)
    }

    pub fn list_digital_signal_map(&self) -> Result<Vec<DigitalSignalRow>, BenchError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT device_id, bank_id, bit_index, signal_name FROM digital_signal_map ORDER BY device_id, bank_id, bit_index")
            .map_err(|e| sql_err("list_digital_signal_map prepare", e))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(DigitalSignalRow {
                    device_id: row.get(0)?,
                    bank_id: row.get(1)?,
                    bit_index: row.get(2)?,
                    signal_name: row.get(3)?,
                })
            })
            .map_err(|e| sql_err("list_digital_signal_map query", e))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| sql_err("list_digital_signal_map row", e))?);
        }
        Ok(out)
    }

    pub fn list_annotations(&self) -> Result<Vec<AnnotationRow>, BenchError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT annotation_id, device_id, start_ts_ns, end_ts_ns, label, processed FROM annotations ORDER BY start_ts_ns")
            .map_err(|e| sql_err("list_annotations prepare", e))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(AnnotationRow {
                    annotation_id: row.get(0)?,
                    device_id: row.get(1)?,
                    start_ts_ns: row.get(2)?,
                    end_ts_ns: row.get(3)?,
                    label: row.get(4)?,
                    processed: row.get::<_, i64>(5)? != 0,
                })
            })
            .map_err(|e| sql_err("list_annotations query", e))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| sql_err("list_annotations row", e))?);
        }
        Ok(out)
    }

    pub fn list_gaps(&self) -> Result<Vec<GapRow>, BenchError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT endpoint_id, start_ts_ns, end_ts_ns, reason FROM gaps ORDER BY id")
            .map_err(|e| sql_err("list_gaps prepare", e))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(GapRow {
                    endpoint_id: row.get(0)?,
                    start_ts_ns: row.get(1)?,
                    end_ts_ns: row.get(2)?,
                    reason: row.get(3)?,
                })
            })
            .map_err(|e| sql_err("list_gaps query", e))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| sql_err("list_gaps row", e))?);
        }
        Ok(out)
    }

    pub fn list_minmax(&self) -> Result<Vec<MinMaxRow>, BenchError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT endpoint_id, channel_id, bucket_ns, min_val, max_val FROM minmax_pyramid ORDER BY endpoint_id, channel_id, bucket_ns")
            .map_err(|e| sql_err("list_minmax prepare", e))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(MinMaxRow {
                    endpoint_id: row.get(0)?,
                    channel_id: row.get(1)?,
                    bucket_ns: row.get(2)?,
                    min_val: row.get(3)?,
                    max_val: row.get(4)?,
                })
            })
            .map_err(|e| sql_err("list_minmax query", e))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| sql_err("list_minmax row", e))?);
        }
        Ok(out)
    }

    pub fn list_sessions(&self) -> Result<Vec<SessionRow>, BenchError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT session_id, started_at_ns, recording_mode, workspace_path FROM sessions ORDER BY started_at_ns")
            .map_err(|e| sql_err("list_sessions prepare", e))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(SessionRow {
                    session_id: row.get(0)?,
                    started_at_ns: row.get(1)?,
                    recording_mode: row.get(2)?,
                    workspace_path: row.get(3)?,
                })
            })
            .map_err(|e| sql_err("list_sessions query", e))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| sql_err("list_sessions row", e))?);
        }
        Ok(out)
    }
}
