//! Read-only DuckDB query surface (`bench_sql` / `emb sql`) with in-memory
//! metadata injection and Parquet views.

use crate::meta::MetaDb;
use core_model::{BenchError, ErrorCode};
use duckdb::types::ValueRef;
use duckdb::Connection;
use serde::Serialize;
use serde_json::Value;
use std::path::Path;
use std::sync::Mutex;
use std::time::Instant;

pub const SQL_DEFAULT_LIMIT: usize = 200;
pub const SQL_MAX_LIMIT: usize = 2000;
pub const SQL_MAX_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Serialize)]
pub struct SqlResult {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Value>>,
    pub row_count: usize,
    pub truncated: bool,
    pub elapsed_ms: f64,
}

fn sql_err(context: &str, e: impl std::fmt::Display) -> BenchError {
    BenchError::new(
        ErrorCode::ProbeBusy,
        format!("sql {context} failed: {e}"),
        "Check SQL syntax and available tables (samples, events, action_log, segment_index, ...).",
    )
}

fn q(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// Remove quoted literals and comments so keyword scanning cannot be fooled
/// by a string literal or a comment.
fn strip_sql_literals_and_comments(sql: &str) -> String {
    let chars: Vec<char> = sql.chars().collect();
    let mut out = String::with_capacity(sql.len());
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c == '\'' || c == '"' {
            let quote = c;
            i += 1;
            while i < chars.len() {
                if chars[i] == quote {
                    if quote == '\'' && i + 1 < chars.len() && chars[i + 1] == '\'' {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.push(' ');
        } else if c == '-' && i + 1 < chars.len() && chars[i + 1] == '-' {
            i += 2;
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            out.push(' ');
        } else if c == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i = (i + 2).min(chars.len());
            out.push(' ');
        } else {
            out.push(c);
            i += 1;
        }
    }
    out
}

fn validate_read_only_sql(sql: &str) -> Result<String, BenchError> {
    let trimmed = sql.trim();
    if trimmed.is_empty() {
        return Err(BenchError::new(
            ErrorCode::ProbeBusy,
            "empty SQL statement",
            "Pass a read-only SELECT query.",
        ));
    }
    let no_trailing = trimmed.trim_end_matches(';').trim();
    let stripped = strip_sql_literals_and_comments(no_trailing);
    if stripped.contains(';') {
        return Err(BenchError::new(
            ErrorCode::ProbeBusy,
            "multiple SQL statements are not allowed in bench_sql",
            "Send one read-only SELECT/WITH query per call.",
        ));
    }
    let upper = stripped.to_ascii_uppercase();
    let first = upper.split_whitespace().next().unwrap_or("");
    if !matches!(
        first,
        "SELECT" | "WITH" | "DESCRIBE" | "DESC" | "SHOW" | "EXPLAIN" | "SUMMARIZE"
    ) {
        return Err(BenchError::new(
            ErrorCode::ProbeBusy,
            format!("only read-only queries are allowed (got `{first}`)"),
            "Use SELECT or WITH; bench_sql never mutates storage.",
        ));
    }
    // No broad keyword blacklist: column/alias names like `update` are valid
    // identifiers. External access is sandboxed at the DuckDB engine level in
    // `query_sql` (allow only .spt/segments, disable external access and lock
    // configuration), so ATTACH/COPY/INSTALL/LOAD cannot touch the filesystem.
    Ok(no_trailing.to_string())
}

fn value_ref_to_json(v: ValueRef<'_>) -> Value {
    match v {
        ValueRef::Null => Value::Null,
        ValueRef::Boolean(b) => Value::Bool(b),
        ValueRef::TinyInt(x) => Value::from(x as i64),
        ValueRef::SmallInt(x) => Value::from(x as i64),
        ValueRef::Int(x) => Value::from(x as i64),
        ValueRef::BigInt(x) => Value::from(x),
        ValueRef::HugeInt(x) => Value::String(x.to_string()),
        ValueRef::UHugeInt(x) => Value::String(x.to_string()),
        ValueRef::UTinyInt(x) => Value::from(x as u64),
        ValueRef::USmallInt(x) => Value::from(x as u64),
        ValueRef::UInt(x) => Value::from(x as u64),
        ValueRef::UBigInt(x) => Value::from(x),
        ValueRef::Float(x) => serde_json::Number::from_f64(x as f64)
            .map(Value::Number)
            .unwrap_or(Value::Null),
        ValueRef::Double(x) => serde_json::Number::from_f64(x)
            .map(Value::Number)
            .unwrap_or(Value::Null),
        ValueRef::Decimal(d) => Value::String(d.to_string()),
        ValueRef::Timestamp(unit, x) => Value::String(format!("{unit:?}:{x}")),
        ValueRef::Date32(x) => Value::from(x as i64),
        ValueRef::Time64(unit, x) => Value::String(format!("{unit:?}:{x}")),
        ValueRef::Interval { months, days, nanos } => {
            Value::String(format!("{months}m {days}d {nanos}ns"))
        }
        ValueRef::Text(bytes) => Value::String(String::from_utf8_lossy(bytes).into_owned()),
        ValueRef::Blob(bytes) => {
            let mut hex = String::with_capacity(bytes.len() * 2);
            for b in bytes {
                hex.push_str(&format!("{b:02x}"));
            }
            Value::String(hex)
        }
        ValueRef::Geometry(bytes) => {
            let mut hex = String::with_capacity(bytes.len() * 2);
            for b in bytes {
                hex.push_str(&format!("{b:02x}"));
            }
            Value::String(hex)
        }
        other => Value::String(format!("{other:?}")),
    }
}

const METADATA_SCHEMA_SQL: &str = "\
CREATE TABLE sessions(session_id VARCHAR, started_at_ns BIGINT, recording_mode VARCHAR, workspace_path VARCHAR);\n\
CREATE TABLE devices(device_id VARCHAR, alias VARCHAR, role VARCHAR, note VARCHAR, anchor_ns BIGINT, time_offset_ns BIGINT, time_scale DOUBLE);\n\
CREATE TABLE mem_device_align(device_id VARCHAR, alias VARCHAR, role VARCHAR, note VARCHAR, anchor_ns BIGINT, time_offset_ns BIGINT, time_scale DOUBLE);\n\
CREATE TABLE channels(endpoint_id VARCHAR, channel_id VARCHAR, unit VARCHAR);\n\
CREATE TABLE digital_signal_map(device_id VARCHAR, bank_id INTEGER, bit_index INTEGER, signal_name VARCHAR);\n\
CREATE TABLE mem_digital_signal_map(device_id VARCHAR, bank_id INTEGER, bit_index INTEGER, signal_name VARCHAR);\n\
CREATE TABLE annotations(annotation_id VARCHAR, device_id VARCHAR, start_ts_ns BIGINT, end_ts_ns BIGINT, label VARCHAR, processed BOOLEAN);\n\
CREATE TABLE gaps(id BIGINT, endpoint_id VARCHAR, start_ts_ns BIGINT, end_ts_ns BIGINT, reason VARCHAR);\n\
CREATE TABLE action_log(act_id VARCHAR, ts_ns BIGINT, device_id VARCHAR, action VARCHAR, params_json VARCHAR, ref_annotation_id VARCHAR, before_summary VARCHAR, after_summary VARCHAR, state_rev BIGINT);\n\
CREATE TABLE segment_index(segment_seq BIGINT, kind VARCHAR, file_path VARCHAR, start_ts_ns BIGINT, end_ts_ns BIGINT, byte_size BIGINT, row_count BIGINT);\n\
CREATE TABLE minmax_pyramid(endpoint_id VARCHAR, channel_id VARCHAR, bucket_ns BIGINT, min_val DOUBLE, max_val DOUBLE);\n\
CREATE TABLE protocol_frames(id BIGINT, device_id VARCHAR, protocol VARCHAR, ts_ns BIGINT, summary VARCHAR, bytes_hex VARCHAR, flags_json VARCHAR);\n\
CREATE TABLE sync_anchors(device_id VARCHAR, seq INTEGER, mcu_us BIGINT, host_ts_ns BIGINT);\n";

fn create_metadata_tables(conn: &mut Connection, meta: &MetaDb) -> Result<(), BenchError> {
    // Read the SQLite snapshot once, then bulk-load DuckDB with the appender.
    // Building/parsing a giant INSERT batch was the dominant bench_sql cost
    // once sessions accumulated thousands of frames/anchors.
    let sessions = meta.list_sessions()?;
    let devices = meta.list_devices()?;
    let channels = meta.list_channels()?;
    let signals = meta.list_digital_signal_map()?;
    let annotations = meta.list_annotations()?;
    let gaps = meta.list_gaps()?;
    let actions = meta.list_action_log()?;
    let segments = meta.list_segments()?;
    let minmax = meta.list_minmax()?;
    let mut anchors: Vec<(String, i64, i64, i64)> = Vec::new();
    for d in &devices {
        for row in meta.list_sync_anchors(&d.device_id)? {
            anchors.push((
                d.device_id.clone(),
                row.seq as i64,
                row.mcu_us as i64,
                row.host_ts_ns,
            ));
        }
    }
    let frames = meta.list_protocol_frames(None)?;

    conn.execute_batch(METADATA_SCHEMA_SQL)
        .map_err(|e| sql_err("metadata injection", e))?;
    let tx = conn
        .transaction()
        .map_err(|e| sql_err("metadata injection", e))?;

    macro_rules! app {
        ($table:expr) => {
            tx.appender($table)
                .map_err(|e| sql_err("metadata injection", e))?
        };
    }

    {
        let mut app = app!("sessions");
        for s in &sessions {
            app.append_row((
                s.session_id.as_str(),
                s.started_at_ns,
                s.recording_mode.as_str(),
                s.workspace_path.as_str(),
            ))
            .map_err(|e| sql_err("metadata injection", e))?;
        }
        app.flush()
            .map_err(|e| sql_err("metadata injection", e))?;
    }
    {
        let mut app = app!("devices");
        for d in &devices {
            app.append_row((
                d.device_id.as_str(),
                d.alias.as_str(),
                d.role.as_deref(),
                d.note.as_deref(),
                d.anchor_ns,
                d.time_offset_ns,
                d.time_scale,
            ))
            .map_err(|e| sql_err("metadata injection", e))?;
        }
        app.flush()
            .map_err(|e| sql_err("metadata injection", e))?;
    }
    {
        let mut app = app!("mem_device_align");
        for d in &devices {
            app.append_row((
                d.device_id.as_str(),
                d.alias.as_str(),
                d.role.as_deref(),
                d.note.as_deref(),
                d.anchor_ns,
                d.time_offset_ns,
                d.time_scale,
            ))
            .map_err(|e| sql_err("metadata injection", e))?;
        }
        app.flush()
            .map_err(|e| sql_err("metadata injection", e))?;
    }
    {
        let mut app = app!("channels");
        for c in &channels {
            app.append_row((
                c.endpoint_id.as_str(),
                c.channel_id.as_str(),
                c.unit.as_deref(),
            ))
            .map_err(|e| sql_err("metadata injection", e))?;
        }
        app.flush()
            .map_err(|e| sql_err("metadata injection", e))?;
    }
    {
        let mut app = app!("digital_signal_map");
        for m in &signals {
            app.append_row((
                m.device_id.as_str(),
                m.bank_id,
                m.bit_index,
                m.signal_name.as_str(),
            ))
            .map_err(|e| sql_err("metadata injection", e))?;
        }
        app.flush()
            .map_err(|e| sql_err("metadata injection", e))?;
    }
    {
        let mut app = app!("mem_digital_signal_map");
        for m in &signals {
            app.append_row((
                m.device_id.as_str(),
                m.bank_id,
                m.bit_index,
                m.signal_name.as_str(),
            ))
            .map_err(|e| sql_err("metadata injection", e))?;
        }
        app.flush()
            .map_err(|e| sql_err("metadata injection", e))?;
    }
    {
        let mut app = app!("annotations");
        for a in &annotations {
            app.append_row((
                a.annotation_id.as_str(),
                a.device_id.as_deref(),
                a.start_ts_ns,
                a.end_ts_ns,
                a.label.as_str(),
                a.processed,
            ))
            .map_err(|e| sql_err("metadata injection", e))?;
        }
        app.flush()
            .map_err(|e| sql_err("metadata injection", e))?;
    }
    {
        let mut app = app!("gaps");
        for (idx, g) in gaps.iter().enumerate() {
            app.append_row((
                (idx + 1) as i64,
                g.endpoint_id.as_str(),
                g.start_ts_ns,
                g.end_ts_ns,
                g.reason.as_str(),
            ))
            .map_err(|e| sql_err("metadata injection", e))?;
        }
        app.flush()
            .map_err(|e| sql_err("metadata injection", e))?;
    }
    {
        let mut app = app!("action_log");
        for a in &actions {
            app.append_row((
                a.act_id.as_str(),
                a.ts_ns,
                a.device_id.as_str(),
                a.action.as_str(),
                a.params_json.as_str(),
                a.ref_annotation_id.as_deref(),
                a.before_summary.as_deref(),
                a.after_summary.as_deref(),
                a.state_rev,
            ))
            .map_err(|e| sql_err("metadata injection", e))?;
        }
        app.flush()
            .map_err(|e| sql_err("metadata injection", e))?;
    }
    {
        let mut app = app!("segment_index");
        for s in &segments {
            app.append_row((
                s.segment_seq as i64,
                s.kind.as_str(),
                s.file_path.as_str(),
                s.start_ts_ns,
                s.end_ts_ns,
                s.byte_size as i64,
                s.row_count as i64,
            ))
            .map_err(|e| sql_err("metadata injection", e))?;
        }
        app.flush()
            .map_err(|e| sql_err("metadata injection", e))?;
    }
    {
        let mut app = app!("minmax_pyramid");
        for m in &minmax {
            app.append_row((
                m.endpoint_id.as_str(),
                m.channel_id.as_str(),
                m.bucket_ns,
                m.min_val,
                m.max_val,
            ))
            .map_err(|e| sql_err("metadata injection", e))?;
        }
        app.flush()
            .map_err(|e| sql_err("metadata injection", e))?;
    }
    {
        let mut app = app!("sync_anchors");
        for (device_id, seq, mcu_us, host_ts_ns) in &anchors {
            app.append_row((device_id.as_str(), *seq, *mcu_us, *host_ts_ns))
                .map_err(|e| sql_err("metadata injection", e))?;
        }
        app.flush()
            .map_err(|e| sql_err("metadata injection", e))?;
    }
    {
        let mut app = app!("protocol_frames");
        for f in &frames {
            app.append_row((
                f.id,
                f.device_id.as_str(),
                f.protocol.as_str(),
                f.ts_ns,
                f.summary.as_str(),
                f.bytes_hex.as_str(),
                f.flags_json.as_str(),
            ))
            .map_err(|e| sql_err("metadata injection", e))?;
        }
        app.flush()
            .map_err(|e| sql_err("metadata injection", e))?;
    }
    tx.commit()
        .map_err(|e| sql_err("metadata injection", e))
}

fn create_parquet_views(
    conn: &Connection,
    meta: &MetaDb,
    spt_dir: &Path,
) -> Result<(), BenchError> {
    let segments = meta.list_segments()?;
    let existing = |kind: &str| -> Vec<String> {
        segments
            .iter()
            .filter(|s| s.kind == kind)
            .map(|s| spt_dir.join(&s.file_path).to_string_lossy().into_owned())
            .filter(|p| Path::new(p).is_file())
            .collect()
    };

    let mut batch = String::new();

    let samples = existing("samples");
    if samples.is_empty() {
        batch.push_str(
            "CREATE TABLE samples(endpoint_id VARCHAR, channel_id VARCHAR, ts_ns BIGINT, value DOUBLE, flags INTEGER);\n",
        );
    } else {
        let list = samples.iter().map(|p| q(p)).collect::<Vec<_>>().join(", ");
        batch.push_str(&format!(
            "CREATE VIEW samples AS SELECT * FROM read_parquet([{list}]);\n"
        ));
    }

    let events = existing("events");
    if events.is_empty() {
        batch.push_str(
            "CREATE TABLE events(endpoint_id VARCHAR, ts_ns BIGINT, dir VARCHAR, payload BLOB, flags INTEGER);\n",
        );
    } else {
        let list = events.iter().map(|p| q(p)).collect::<Vec<_>>().join(", ");
        batch.push_str(&format!(
            "CREATE VIEW events AS SELECT * FROM read_parquet([{list}]);\n"
        ));
    }

    let uniform = existing("uniform");
    if uniform.is_empty() {
        batch.push_str(
            "CREATE TABLE uniform(endpoint_id VARCHAR, channel_id VARCHAR, ts_ns BIGINT, value DOUBLE, flags INTEGER);\n",
        );
    } else {
        let list = uniform.iter().map(|p| q(p)).collect::<Vec<_>>().join(", ");
        batch.push_str(&format!(
            "CREATE VIEW uniform AS SELECT * FROM read_parquet([{list}]);\n"
        ));
    }

    let digital = existing("digital");
    if digital.is_empty() {
        batch.push_str(
            "CREATE TABLE digital(device_id VARCHAR, bank_id INTEGER, ts_ns BIGINT, mask UBIGINT);\n",
        );
    } else {
        let list = digital.iter().map(|p| q(p)).collect::<Vec<_>>().join(", ");
        batch.push_str(&format!(
            "CREATE VIEW digital AS SELECT * FROM read_parquet([{list}]);\n"
        ));
    }

    // Architecture zero-materialization alignment view.
    batch.push_str(
        "CREATE OR REPLACE VIEW v_digital_aligned AS\n\
         SELECT p.device_id, p.bank_id,\n\
                d.anchor_ns + CAST(ROUND((p.ts_ns - d.anchor_ns) * d.time_scale) AS BIGINT) + d.time_offset_ns AS aligned_ts_ns,\n\
                p.mask\n\
         FROM digital p JOIN mem_device_align d ON p.device_id = d.device_id;\n",
    );
    // One-row diagnostic summary so an AI can orient itself with a single
    // cheap query instead of four separate COUNT(*) round trips.
    batch.push_str(
        "CREATE OR REPLACE VIEW v_diag_summary AS\n\
         SELECT (SELECT COUNT(*) FROM action_log) AS action_count,\n\
                (SELECT MAX(ts_ns) FROM action_log) AS last_action_ts_ns,\n\
                (SELECT COUNT(*) FROM protocol_frames) AS frame_count,\n\
                (SELECT MAX(ts_ns) FROM protocol_frames) AS last_frame_ts_ns,\n\
                (SELECT COUNT(*) FROM sync_anchors) AS sync_anchor_count,\n\
                (SELECT COUNT(*) FROM v_digital_aligned) AS digital_sample_count,\n\
                (SELECT COUNT(*) FROM segment_index) AS segment_count,\n\
                (SELECT COALESCE(SUM(byte_size), 0) FROM segment_index) AS segment_bytes;\n",
    );
    // AI diagnostic timeline: decoded protocol frames joined with the nearest
    // aligned digital sample (pin levels at that instant). One query answers
    // "what was the bus doing and what were the pins at this moment".
    // Native DuckDB ASOF LEFT JOIN replaces the slower LATERAL subquery.
    batch.push_str(
        "CREATE OR REPLACE VIEW v_frame_pins AS\n\
         SELECT f.device_id, f.protocol, f.ts_ns, f.summary, f.bytes_hex,\n\
                d.aligned_ts_ns, d.mask,\n\
                COALESCE(m.signal_map_json, '{}') AS signal_map_json\n\
         FROM protocol_frames f\n\
         ASOF LEFT JOIN v_digital_aligned d\n\
           ON f.device_id = d.device_id AND f.ts_ns >= d.aligned_ts_ns\n\
         LEFT JOIN (\n\
           SELECT device_id,\n\
                  to_json(map_from_entries(list(struct_pack(bit_index := bit_index, signal_name := signal_name)))) AS signal_map_json\n\
           FROM digital_signal_map GROUP BY device_id\n\
         ) m ON m.device_id = f.device_id;\n",
    );
    // Per-channel time-domain summary so AI does not have to hand-write
    // aggregation SQL to check signal range, RMS, or effective sample rate.
    batch.push_str(
        "CREATE OR REPLACE VIEW v_channel_stats AS\n\
         SELECT endpoint_id, channel_id,\n\
                COUNT(*) AS sample_count,\n\
                MIN(value) AS min_val,\n\
                MAX(value) AS max_val,\n\
                AVG(value) AS avg_val,\n\
                SQRT(AVG(value * value)) AS rms,\n\
                MIN(ts_ns) AS first_ts_ns,\n\
                MAX(ts_ns) AS last_ts_ns,\n\
                CASE WHEN COUNT(*) > 1 AND MAX(ts_ns) > MIN(ts_ns)\n\
                     THEN (COUNT(*) - 1) * 1e9 / (MAX(ts_ns) - MIN(ts_ns))\n\
                     ELSE 0.0 END AS est_hz\n\
         FROM samples\n\
         GROUP BY endpoint_id, channel_id;\n",
    );
    // Unified reverse-chronological anomaly timeline across gaps, actions, and
    // flagged protocol frames (e.g. I2C NACK / bus errors).
    batch.push_str(
        "CREATE OR REPLACE VIEW v_recent_anomalies AS\n\
         SELECT ts_ns, kind, source, summary FROM (\n\
           SELECT start_ts_ns AS ts_ns, 'gap' AS kind, endpoint_id AS source, reason AS summary FROM gaps\n\
           UNION ALL\n\
           SELECT ts_ns, 'action' AS kind, device_id AS source, action AS summary FROM action_log\n\
           UNION ALL\n\
           SELECT ts_ns, 'protocol' AS kind, device_id AS source, summary FROM protocol_frames\n\
           WHERE flags_json LIKE '%nack%' OR flags_json LIKE '%err%'\n\
         )\n\
         ORDER BY ts_ns DESC;\n",
    );

    conn.execute_batch(&batch)
        .map_err(|e| sql_err("parquet view", e))
}

/// Reusable in-memory DuckDB snapshot. Rebuilding metadata tables and Parquet
/// views on every `bench_sql` call dominated latency once the session had
/// thousands of frames/anchors; the snapshot is reused until the metadata
/// fingerprint changes (new segment, frame, anchor, action, ...).
#[derive(Default)]
pub struct DuckCache {
    inner: Mutex<Option<CachedDuck>>,
}

struct CachedDuck {
    fingerprint: String,
    conn: Connection,
}

fn build_duck(meta: &MetaDb, spt_dir: &Path) -> Result<Connection, BenchError> {
    let segments_dir = spt_dir.join("segments");
    let mut conn = Connection::open_in_memory().map_err(|e| sql_err("open duckdb", e))?;
    // Engine-level sandbox: only the .spt/segments directory may be read, no
    // external access/INSTALL/LOAD, and settings are locked before user SQL.
    conn.execute_batch(&format!(
        "SET file_search_path = {};\n\
         SET allowed_directories = [{}];\n\
         SET enable_external_access = false;\n\
         SET autoinstall_known_extensions = false;\n\
         SET autoload_known_extensions = false;",
        q(&spt_dir.to_string_lossy()),
        q(&segments_dir.to_string_lossy())
    ))
    .map_err(|e| sql_err("sandbox config", e))?;
    create_metadata_tables(&mut conn, meta)?;
    create_parquet_views(&conn, meta, spt_dir)?;
    conn.execute_batch("SET lock_configuration = true;")
        .map_err(|e| sql_err("lock configuration", e))?;
    Ok(conn)
}

fn run_query(conn: &Connection, sql: &str, limit: usize) -> Result<SqlResult, BenchError> {
    let mut stmt = conn.prepare(sql).map_err(|e| sql_err("prepare", e))?;
    let mut rows_out: Vec<Vec<Value>> = Vec::new();
    let mut truncated = false;
    let columns;
    {
        let mut rows = stmt.query([]).map_err(|e| sql_err("execute", e))?;
        columns = rows
            .as_ref()
            .map(|s| s.column_names())
            .unwrap_or_default();
        let col_count = columns.len();
        while let Some(row) = rows.next().map_err(|e| sql_err("row", e))? {
            if rows_out.len() >= limit {
                truncated = true;
                break;
            }
            let mut vals = Vec::with_capacity(col_count);
            for i in 0..col_count {
                let v = row.get_ref(i).map_err(|e| sql_err("column", e))?;
                vals.push(value_ref_to_json(v));
            }
            rows_out.push(vals);
        }
    }
    Ok(SqlResult {
        columns,
        row_count: rows_out.len(),
        rows: rows_out,
        truncated,
        elapsed_ms: 0.0,
    })
}

fn truncate_to_budget(result: &mut SqlResult) {
    while serde_json::to_vec(&result).map(|v| v.len()).unwrap_or(usize::MAX) > SQL_MAX_BYTES
        && !result.rows.is_empty()
    {
        result.rows.pop();
        result.row_count = result.rows.len();
        result.truncated = true;
    }
}

pub fn query_sql(
    meta: &MetaDb,
    spt_dir: &Path,
    sql: &str,
    limit: usize,
) -> Result<SqlResult, BenchError> {
    let sql = validate_read_only_sql(sql)?;
    let limit = limit.clamp(1, SQL_MAX_LIMIT);
    let started = Instant::now();
    let spt_dir = std::fs::canonicalize(spt_dir).unwrap_or_else(|_| spt_dir.to_path_buf());
    let conn = build_duck(meta, &spt_dir)?;
    let mut result = run_query(&conn, &sql, limit)?;
    truncate_to_budget(&mut result);
    result.elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
    Ok(result)
}

/// Cached variant of [`query_sql`]: reuses the DuckDB snapshot while the
/// metadata fingerprint is unchanged, rebuilding only when new data arrived.
pub fn query_sql_cached(
    cache: &DuckCache,
    meta: &MetaDb,
    spt_dir: &Path,
    sql: &str,
    limit: usize,
) -> Result<SqlResult, BenchError> {
    let sql = validate_read_only_sql(sql)?;
    let limit = limit.clamp(1, SQL_MAX_LIMIT);
    let started = Instant::now();
    let spt_dir = std::fs::canonicalize(spt_dir).unwrap_or_else(|_| spt_dir.to_path_buf());
    let fingerprint = meta.fingerprint()?;
    let mut guard = cache.inner.lock().unwrap();
    let needs_rebuild = match guard.as_ref() {
        Some(c) => c.fingerprint != fingerprint,
        None => true,
    };
    if needs_rebuild {
        let conn = build_duck(meta, &spt_dir)?;
        *guard = Some(CachedDuck {
            fingerprint,
            conn,
        });
    }
    let conn = &guard.as_ref().expect("duck cache populated").conn;
    let mut result = run_query(conn, &sql, limit)?;
    truncate_to_budget(&mut result);
    result.elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
    Ok(result)
}

/// Probe whether the embedded DuckDB runtime is usable (for `emb doctor`).
pub fn duckdb_available() -> Result<String, String> {
    let conn = Connection::open_in_memory().map_err(|e| e.to_string())?;
    let version: String = conn
        .query_row("SELECT version()", [], |row| row.get(0))
        .map_err(|e| e.to_string())?;
    Ok(version)
}
