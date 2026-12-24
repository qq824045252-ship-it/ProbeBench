-- EmbeddedBench meta.sqlite WAL Schema (Stage 0 Frozen Baseline)
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS sessions (
    session_id      TEXT PRIMARY KEY,
    started_at_ns   INTEGER NOT NULL,
    recording_mode  TEXT NOT NULL CHECK (recording_mode IN ('ring', 'full')),
    workspace_path  TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS devices (
    device_id       TEXT PRIMARY KEY,
    alias           TEXT NOT NULL,
    role            TEXT,
    note            TEXT,
    anchor_ns       INTEGER NOT NULL DEFAULT 0,
    time_offset_ns  INTEGER NOT NULL DEFAULT 0,
    time_scale      REAL NOT NULL DEFAULT 1.0
);

CREATE TABLE IF NOT EXISTS digital_signal_map (
    device_id       TEXT NOT NULL,
    bank_id         INTEGER NOT NULL,
    bit_index       INTEGER NOT NULL CHECK (bit_index >= 0 AND bit_index < 64),
    signal_name     TEXT NOT NULL,
    PRIMARY KEY (device_id, bank_id, bit_index)
);

CREATE TABLE IF NOT EXISTS channels (
    endpoint_id     TEXT NOT NULL,
    channel_id      TEXT NOT NULL,
    unit            TEXT,
    PRIMARY KEY (endpoint_id, channel_id)
);

CREATE TABLE IF NOT EXISTS segment_index (
    segment_seq     INTEGER PRIMARY KEY,
    kind            TEXT NOT NULL CHECK (kind IN ('samples', 'uniform', 'events', 'digital')),
    file_path       TEXT NOT NULL,
    start_ts_ns     INTEGER NOT NULL,
    end_ts_ns       INTEGER NOT NULL,
    byte_size       INTEGER NOT NULL,
    row_count       INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS minmax_pyramid (
    endpoint_id     TEXT NOT NULL,
    channel_id      TEXT NOT NULL,
    bucket_ns       INTEGER NOT NULL,
    min_val         REAL NOT NULL,
    max_val         REAL NOT NULL,
    PRIMARY KEY (endpoint_id, channel_id, bucket_ns)
);

CREATE TABLE IF NOT EXISTS annotations (
    annotation_id   TEXT PRIMARY KEY,
    device_id       TEXT,
    start_ts_ns     INTEGER NOT NULL,
    end_ts_ns       INTEGER NOT NULL,
    label           TEXT NOT NULL,
    processed       INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS gaps (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    endpoint_id     TEXT NOT NULL,
    start_ts_ns     INTEGER NOT NULL,
    end_ts_ns       INTEGER NOT NULL,
    reason          TEXT NOT NULL
);

-- Unified MCP audit log & cross-turn AI experiment ledger (Stage 2)
CREATE TABLE IF NOT EXISTS action_log (
    act_id              TEXT PRIMARY KEY,
    ts_ns               INTEGER NOT NULL,
    device_id           TEXT NOT NULL,
    action              TEXT NOT NULL,
    params_json         TEXT NOT NULL,
    ref_annotation_id   TEXT,
    before_summary      TEXT,
    after_summary       TEXT,
    state_rev           INTEGER NOT NULL
);

-- Stage 5 hardware sync anchors (`@SYNC seq=... us=...`) persisted so
-- alignment can be re-run offline after a daemon restart. `host_ts_ns` is the
-- host receive time so fitting can window out anchors from an earlier MCU boot.
CREATE TABLE IF NOT EXISTS sync_anchors (
    device_id       TEXT NOT NULL,
    seq             INTEGER NOT NULL,
    mcu_us          INTEGER NOT NULL,
    host_ts_ns      INTEGER NOT NULL,
    PRIMARY KEY (device_id, host_ts_ns, seq, mcu_us)
);

-- Stage 5 decoded logic analyzer protocol frames.
CREATE TABLE IF NOT EXISTS protocol_frames (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    device_id       TEXT NOT NULL,
    protocol        TEXT NOT NULL,
    ts_ns           INTEGER NOT NULL,
    summary         TEXT NOT NULL,
    bytes_hex       TEXT NOT NULL,
    flags_json      TEXT NOT NULL
);
