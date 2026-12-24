//! Read-only DuckDB query surface (`bench_sql` / `emb sql`) with in-memory
//! metadata injection and Parquet views.

use crate::meta::MetaDb;
use core_model::{BenchError, ErrorCode};
use duckdb::types::ValueRef;
use duckdb::Connection;
use serde::Serialize;
use serde_json::Value;
use std::path::Path;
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

fn q_opt(s: Option<&str>) -> String {
    match s {
        Some(v) => q(v),
        None => "NULL".to_string(),
    }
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

fn push_insert_rows(batch: &mut String, table: &str, rows: &[String]) {
    const CHUNK: usize = 400;
    for chunk in rows.chunks(CHUNK) {
        batch.push_str("INSERT INTO ");
        batch.push_str(table);
        batch.push_str(" VALUES ");
        batch.push_str(&chunk.join(", "));
        batch.push_str(";\n");
    }
}

fn create_metadata_tables(conn: &Connection, meta: &MetaDb) -> Result<(), BenchError> {
    let mut batch = String::new();
    batch.push_str(
        "CREATE TABLE sessions(session_id VARCHAR, started_at_ns BIGINT, recording_mode VARCHAR, workspace_path VARCHAR);\n\
         CREATE TABLE devices(device_id VARCHAR, alias VARCHAR, role VARCHAR, note VARCHAR, anchor_ns BIGINT, time_offset_ns BIGINT, time_scale DOUBLE);\n\
         CREATE TABLE mem_device_align(device_id VARCHAR, alias VARCHAR, role VARCHAR, note VARCHAR, anchor_ns BIGINT, time_offset_ns BIGINT, time_scale DOUBLE);\n\
         CREATE TABLE channels(endpoint_id VARCHAR, channel_id VARCHAR, unit VARCHAR);\n\
         CREATE TABLE digital_signal_map(device_id VARCHAR, bank_id INTEGER, bit_index INTEGER, signal_name VARCHAR);\n\
         CREATE TABLE mem_digital_signal_map(device_id VARCHAR, bank_id INTEGER, bit_index INTEGER, signal_name VARCHAR);\n\
         CREATE TABLE annotations(annotation_id VARCHAR, device_id VARCHAR, start_ts_ns BIGINT, end_ts_ns BIGINT, label VARCHAR, processed BOOLEAN);\n\
         CREATE TABLE gaps(id BIGINT, endpoint_id VARCHAR, start_ts_ns BIGINT, end_ts_ns BIGINT, reason VARCHAR);\n\
         CREATE TABLE action_log(act_id VARCHAR, ts_ns BIGINT, device_id VARCHAR, action VARCHAR, params_json VARCHAR, ref_annotation_id VARCHAR, before_summary VARCHAR, after_summary VARCHAR, state_rev BIGINT);\n\
         CREATE TABLE segment_index(segment_seq BIGINT, kind VARCHAR, file_path VARCHAR, start_ts_ns BIGINT, end_ts_ns BIGINT, byte_size BIGINT);\n\
         CREATE TABLE minmax_pyramid(endpoint_id VARCHAR, channel_id VARCHAR, bucket_ns BIGINT, min_val DOUBLE, max_val DOUBLE);\n         CREATE TABLE protocol_frames(id BIGINT, device_id VARCHAR, protocol VARCHAR, ts_ns BIGINT, summary VARCHAR, bytes_hex VARCHAR, flags_json VARCHAR);\n\
         CREATE TABLE sync_anchors(device_id VARCHAR, seq INTEGER, mcu_us BIGINT);\n",
    );

    let mut rows: Vec<String> = Vec::new();
    for s in meta.list_sessions()? {
        rows.push(format!(
            "({}, {}, {}, {})",
            q(&s.session_id),
            s.started_at_ns,
            q(&s.recording_mode),
            q(&s.workspace_path)
        ));
    }
    push_insert_rows(&mut batch, "sessions", &rows);

    rows.clear();
    let mut align_rows: Vec<String> = Vec::new();
    for d in meta.list_devices()? {
        let row = format!(
            "({}, {}, {}, {}, {}, {}, {})",
            q(&d.device_id),
            q(&d.alias),
            q_opt(d.role.as_deref()),
            q_opt(d.note.as_deref()),
            d.anchor_ns,
            d.time_offset_ns,
            d.time_scale
        );
        rows.push(row.clone());
        align_rows.push(row);
    }
    push_insert_rows(&mut batch, "devices", &rows);
    push_insert_rows(&mut batch, "mem_device_align", &align_rows);

    rows.clear();
    for c in meta.list_channels()? {
        rows.push(format!(
            "({}, {}, {})",
            q(&c.endpoint_id),
            q(&c.channel_id),
            q_opt(c.unit.as_deref())
        ));
    }
    push_insert_rows(&mut batch, "channels", &rows);

    rows.clear();
    for m in meta.list_digital_signal_map()? {
        rows.push(format!(
            "({}, {}, {}, {})",
            q(&m.device_id),
            m.bank_id,
            m.bit_index,
            q(&m.signal_name)
        ));
    }
    push_insert_rows(&mut batch, "digital_signal_map", &rows);
    push_insert_rows(&mut batch, "mem_digital_signal_map", &rows);

    rows.clear();
    for a in meta.list_annotations()? {
        rows.push(format!(
            "({}, {}, {}, {}, {}, {})",
            q(&a.annotation_id),
            q_opt(a.device_id.as_deref()),
            a.start_ts_ns,
            a.end_ts_ns,
            q(&a.label),
            if a.processed { "TRUE" } else { "FALSE" }
        ));
    }
    push_insert_rows(&mut batch, "annotations", &rows);

    rows.clear();
    for (idx, g) in meta.list_gaps()?.into_iter().enumerate() {
        rows.push(format!(
            "({}, {}, {}, {}, {})",
            idx + 1,
            q(&g.endpoint_id),
            g.start_ts_ns,
            g.end_ts_ns,
            q(&g.reason)
        ));
    }
    push_insert_rows(&mut batch, "gaps", &rows);

    rows.clear();
    for a in meta.list_action_log()? {
        rows.push(format!(
            "({}, {}, {}, {}, {}, {}, {}, {}, {})",
            q(&a.act_id),
            a.ts_ns,
            q(&a.device_id),
            q(&a.action),
            q(&a.params_json),
            q_opt(a.ref_annotation_id.as_deref()),
            q_opt(a.before_summary.as_deref()),
            q_opt(a.after_summary.as_deref()),
            a.state_rev
        ));
    }
    push_insert_rows(&mut batch, "action_log", &rows);

    rows.clear();
    for s in meta.list_segments()? {
        rows.push(format!(
            "({}, {}, {}, {}, {}, {})",
            s.segment_seq,
            q(&s.kind),
            q(&s.file_path),
            s.start_ts_ns,
            s.end_ts_ns,
            s.byte_size
        ));
    }
    push_insert_rows(&mut batch, "segment_index", &rows);

    rows.clear();
    for m in meta.list_minmax()? {
        rows.push(format!(
            "({}, {}, {}, {}, {})",
            q(&m.endpoint_id),
            q(&m.channel_id),
            m.bucket_ns,
            m.min_val,
            m.max_val
        ));
    }
    push_insert_rows(&mut batch, "minmax_pyramid", &rows);

    rows.clear();
    for dev in meta.list_devices()? {
        for (seq, mcu_us) in meta.list_sync_anchors(&dev.device_id)? {
            rows.push(format!(
                "({}, {}, {})",
                q(&dev.device_id),
                seq,
                mcu_us
            ));
        }
    }
    push_insert_rows(&mut batch, "sync_anchors", &rows);

    rows.clear();
    for f in meta.list_protocol_frames(None)? {
        rows.push(format!(
            "({}, {}, {}, {}, {}, {}, {})",
            f.id,
            q(&f.device_id),
            q(&f.protocol),
            f.ts_ns,
            q(&f.summary),
            q(&f.bytes_hex),
            q(&f.flags_json)
        ));
    }
    push_insert_rows(&mut batch, "protocol_frames", &rows);

    conn.execute_batch(&batch)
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
    // AI diagnostic timeline: decoded protocol frames joined with the nearest
    // aligned digital sample (pin levels at that instant). One query answers
    // "what was the bus doing and what were the pins at this moment".
    batch.push_str(
        "CREATE OR REPLACE VIEW v_frame_pins AS\n\
         SELECT f.device_id, f.protocol, f.ts_ns, f.summary, f.bytes_hex,\n\
                a.aligned_ts_ns, a.mask,\n\
                COALESCE(m.signal_map_json, '{}') AS signal_map_json\n\
         FROM protocol_frames f\n\
         LEFT JOIN LATERAL (\n\
           SELECT aligned_ts_ns, mask FROM v_digital_aligned d\n\
           WHERE d.device_id = f.device_id AND d.aligned_ts_ns <= f.ts_ns\n\
           ORDER BY d.aligned_ts_ns DESC LIMIT 1\n\
         ) a ON TRUE\n\
         LEFT JOIN (\n\
           SELECT device_id,\n\
                  to_json(map_from_entries(list(struct_pack(bit_index := bit_index, signal_name := signal_name)))) AS signal_map_json\n\
           FROM digital_signal_map GROUP BY device_id\n\
         ) m ON m.device_id = f.device_id;\n",
    );

    conn.execute_batch(&batch)
        .map_err(|e| sql_err("parquet view", e))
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
    let segments_dir = spt_dir.join("segments");

    let conn = Connection::open_in_memory().map_err(|e| sql_err("open duckdb", e))?;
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
    create_metadata_tables(&conn, meta)?;
    create_parquet_views(&conn, meta, &spt_dir)?;
    conn.execute_batch("SET lock_configuration = true;")
        .map_err(|e| sql_err("lock configuration", e))?;

    let mut stmt = conn.prepare(&sql).map_err(|e| sql_err("prepare", e))?;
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

    // Byte budget truncation.
    let mut result = SqlResult {
        columns,
        row_count: rows_out.len(),
        rows: rows_out,
        truncated,
        elapsed_ms: 0.0,
    };
    while serde_json::to_vec(&result).map(|v| v.len()).unwrap_or(usize::MAX) > SQL_MAX_BYTES
        && !result.rows.is_empty()
    {
        result.rows.pop();
        result.row_count = result.rows.len();
        result.truncated = true;
    }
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
