use core_model::{Direction, EndpointId, RawEvent, SamplePoint};
use storage::{ActionLogRow, RecordingMode, SptConfig, SptStore};
use tempfile::tempdir;

fn sample(ep: &str, ch: &str, ts: i64, v: f64) -> SamplePoint {
    SamplePoint {
        endpoint_id: EndpointId(ep.into()),
        channel_id: ch.into(),
        ts_ns: ts,
        value: v,
        flags: 0,
    }
}

fn event(ep: &str, ts: i64, payload: &[u8]) -> RawEvent {
    RawEvent {
        endpoint_id: EndpointId(ep.into()),
        ts_ns: ts,
        dir: Direction::Rx,
        payload: payload.to_vec(),
        flags: 0,
    }
}

#[test]
fn flush_writes_parquet_index_minmax_and_duckdb_queries() {
    let dir = tempdir().unwrap();
    let store = SptStore::open(dir.path().join("test.spt"), SptConfig::default()).unwrap();
    store
        .meta()
        .upsert_device("dev", "Dev", Some("main"), Some("note"))
        .unwrap();
    store
        .meta()
        .upsert_channel("dev.uart", "ch0", None)
        .unwrap();

    let mut samples = Vec::new();
    for i in 0..50i64 {
        samples.push(sample("dev.uart", "ch0", i * 100_000, i as f64));
    }
    let events = vec![
        event("dev.uart", 0, b"hello"),
        event("dev.uart", 1_000_000, b"world"),
    ];
    store.append_samples(&samples).unwrap();
    store.append_events(&events).unwrap();
    let stats = store.flush().unwrap();
    assert_eq!(stats.segments_written, 2);
    assert_eq!(stats.samples_flushed, 50);
    assert_eq!(stats.events_flushed, 2);

    let segments = store.list_segments().unwrap();
    assert_eq!(segments.len(), 2);
    assert!(segments.iter().any(|s| s.kind == "samples"));
    assert!(segments.iter().any(|s| s.kind == "events"));
    for s in &segments {
        assert!(store.dir().join(&s.file_path).is_file(), "{}", s.file_path);
    }
    assert!(!store.meta().list_minmax().unwrap().is_empty());

    let res = store
        .query_sql("SELECT count(*) AS c FROM samples", Some(10))
        .unwrap();
    assert_eq!(res.row_count, 1);
    assert_eq!(res.columns, vec!["c"]);
    assert_eq!(res.rows[0][0], serde_json::json!(50));

    // DuckDB read_parquet works on sealed segments inside the allowed
    // `.spt/segments/` directory (both single-file and absolute wildcard).
    let sample_path = store.dir().join(
        segments
            .iter()
            .find(|s| s.kind == "samples")
            .unwrap()
            .file_path
            .clone(),
    );
    let res = store
        .query_sql(
            &format!(
                "SELECT count(*) FROM read_parquet('{}')",
                sample_path.display()
            ),
            Some(10),
        )
        .unwrap();
    assert_eq!(res.rows[0][0], serde_json::json!(50));
    let res = store
        .query_sql(
            &format!(
                "SELECT count(*) FROM read_parquet('{}')",
                store.dir().join("segments/samples_*.parquet").display()
            ),
            Some(10),
        )
        .unwrap();
    assert_eq!(res.rows[0][0], serde_json::json!(50));

    // The DuckDB sandbox blocks external paths and relative raw file access;
    // queries must go through the injected views or absolute allowed paths.
    let err = store
        .query_sql(
            "SELECT count(*) FROM read_parquet('segments/samples_*.parquet')",
            Some(10),
        )
        .unwrap_err();
    assert!(err.detail.contains("Permission Error"), "{}", err.detail);
    let err = store
        .query_sql("SELECT * FROM read_parquet('/etc/hosts')", Some(10))
        .unwrap_err();
    assert!(err.detail.contains("Permission Error"), "{}", err.detail);

    // Column/alias names that look like SQL keywords are valid identifiers, and
    // engine-level sandboxing (not a keyword blacklist) blocks writes.
    let res = store
        .query_sql("SELECT 1 AS update", Some(10))
        .unwrap();
    assert_eq!(res.rows[0][0], serde_json::json!(1));
    let res = store
        .query_sql("SELECT current_setting('enable_external_access') AS v", Some(10))
        .unwrap();
    assert_eq!(res.rows[0][0], serde_json::json!(false));
    let err = store
        .query_sql("COPY (SELECT 1) TO '/tmp/embeddedbench_should_not_exist'", Some(10))
        .unwrap_err();
    assert!(err.detail.contains("only read-only queries"), "{}", err.detail);
    let err = store
        .query_sql("ATTACH DATABASE '/tmp/x.db' AS x", Some(10))
        .unwrap_err();
    assert!(err.detail.contains("only read-only queries"), "{}", err.detail);
    let err = store
        .query_sql("SELECT 1; DROP TABLE samples", Some(10))
        .unwrap_err();
    assert!(err.detail.contains("multiple SQL statements"), "{}", err.detail);

    // ASOF JOIN SamplePoint x RawEvent.
    let res = store
        .query_sql(
            "SELECT s.ts_ns, s.value, e.payload FROM samples s \
             ASOF JOIN events e ON s.ts_ns >= e.ts_ns ORDER BY s.ts_ns",
            Some(5),
        )
        .unwrap();
    assert!(res.row_count >= 1);
    assert_eq!(res.rows[0][2], serde_json::json!("68656c6c6f")); // "hello" hex

    // action_log round-trip through DuckDB.
    store
        .insert_action_log(&ActionLogRow {
            act_id: "act-1".into(),
            ts_ns: 123,
            device_id: "dev".into(),
            action: "tx".into(),
            params_json: "{}".into(),
            ref_annotation_id: None,
            before_summary: None,
            after_summary: Some("{\"ok\":true}".into()),
            state_rev: 3,
        })
        .unwrap();
    let res = store
        .query_sql(
            "SELECT act_id, action, state_rev FROM action_log WHERE act_id='act-1'",
            Some(10),
        )
        .unwrap();
    assert_eq!(res.row_count, 1);
    assert_eq!(res.rows[0][0], serde_json::json!("act-1"));
}

#[test]
fn hot_tail_recovery_is_idempotent_and_does_not_resegment() {
    let dir = tempdir().unwrap();
    let spt_dir = dir.path().join("crash.spt");
    {
        let store = SptStore::open(&spt_dir, SptConfig::default()).unwrap();
        let samples: Vec<SamplePoint> = (0..10i64)
            .map(|i| sample("dev.uart", "ch0", i * 1000, i as f64))
            .collect();
        store.append_samples(&samples).unwrap();
        // Drop without flush: only hot_tail.bin contains the records.
        assert!(!spt_dir.join("segments").read_dir().unwrap().any(|_| true));
    }
    let store = SptStore::open(&spt_dir, SptConfig::default()).unwrap();
    let segments = store.list_segments().unwrap();
    assert_eq!(segments.len(), 1, "{segments:?}");
    let res = store
        .query_sql("SELECT count(*) FROM samples", Some(10))
        .unwrap();
    assert_eq!(res.rows[0][0], serde_json::json!(10));
    let seg_count_after_recover = store.list_segments().unwrap().len();
    drop(store);

    // Reopen again: no duplicate segment / no re-segment.
    let store = SptStore::open(&spt_dir, SptConfig::default()).unwrap();
    assert_eq!(store.list_segments().unwrap().len(), seg_count_after_recover);
    let res = store
        .query_sql("SELECT count(*) FROM samples", Some(10))
        .unwrap();
    assert_eq!(res.rows[0][0], serde_json::json!(10));
}

#[test]
fn corrupt_hot_tail_suffix_is_truncated_without_losing_valid_records() {
    let dir = tempdir().unwrap();
    let spt_dir = dir.path().join("corrupt.spt");
    {
        let store = SptStore::open(&spt_dir, SptConfig::default()).unwrap();
        let samples: Vec<SamplePoint> = (0..5i64)
            .map(|i| sample("dev.uart", "ch0", i * 1000, i as f64))
            .collect();
        store.append_samples(&samples).unwrap();
    }
    // Simulate a torn write after the valid records.
    let hot = spt_dir.join("hot_tail.bin");
    let mut bytes = std::fs::read(&hot).unwrap();
    bytes.extend_from_slice(&[0xde, 0xad, 0xbe, 0xef, 0x01]);
    std::fs::write(&hot, &bytes).unwrap();

    let store = SptStore::open(&spt_dir, SptConfig::default()).unwrap();
    let res = store
        .query_sql("SELECT count(*) FROM samples", Some(10))
        .unwrap();
    assert_eq!(res.rows[0][0], serde_json::json!(5));
    assert_eq!(std::fs::metadata(&hot).unwrap().len(), 0);
}

#[test]
fn full_mode_stops_at_disk_floor_and_records_gap() {
    let dir = tempdir().unwrap();
    // An impossibly high free-space floor guarantees the stop path triggers.
    let cfg = SptConfig {
        mode: RecordingMode::Full,
        disk_free_floor_gb: 1.0e12,
        ..Default::default()
    };
    let store = SptStore::open(dir.path().join("full.spt"), cfg).unwrap();
    let samples: Vec<SamplePoint> = (0..10i64)
        .map(|i| sample("dev.uart", "ch0", i * 1000, i as f64))
        .collect();
    store.append_samples(&samples).unwrap();
    let gaps = store.meta().list_gaps().unwrap();
    assert_eq!(gaps.len(), 1, "{gaps:?}");
    assert!(gaps[0].reason.contains("disk_free_floor"), "{}", gaps[0].reason);
    let res = store.query_sql("SELECT count(*) FROM samples", Some(10)).unwrap();
    assert_eq!(res.rows[0][0], serde_json::json!(0));
}

#[test]
fn ring_mode_evicts_whole_oldest_segments() {
    let dir = tempdir().unwrap();
    let cfg = SptConfig {
        mode: RecordingMode::Ring,
        ring_max_gb: 0.000001, // ~1 KiB cap -> oldest segment evicted after 2nd flush
        ring_max_minutes: 60,
        ..Default::default()
    };
    let store = SptStore::open(dir.path().join("ring.spt"), cfg).unwrap();

    for batch in 0..3i64 {
        let samples: Vec<SamplePoint> = (0..20i64)
            .map(|i| sample("dev.uart", "ch0", batch * 100_000 + i * 1000, i as f64))
            .collect();
        store.append_samples(&samples).unwrap();
        store.flush().unwrap();
    }
    let segments = store.list_segments().unwrap();
    assert_eq!(segments.len(), 1, "old whole segments must be evicted: {segments:?}");
    assert!(store.dir().join(&segments[0].file_path).is_file());
}

#[test]
fn stress_200k_samples_flush_and_query() {
    let dir = tempdir().unwrap();
    let cfg = SptConfig {
        sample_flush_threshold: 1_000_000,
        max_pending_span_ns: i64::MAX,
        ..Default::default()
    };
    let store = SptStore::open(dir.path().join("stress.spt"), cfg).unwrap();
    let mut samples = Vec::with_capacity(200_000);
    for i in 0..200_000i64 {
        let ch = if i % 2 == 0 { "ch0" } else { "ch1" };
        samples.push(sample("dev.uart", ch, i * 5_000, i as f64 * 0.001));
    }
    let t0 = std::time::Instant::now();
    store.append_samples(&samples).unwrap();
    let stats = store.flush().unwrap();
    let elapsed = t0.elapsed();
    println!("200k samples append+flush: {elapsed:?}");
    assert_eq!(stats.samples_flushed, 200_000);
    assert!(elapsed.as_secs_f64() < 10.0, "too slow: {elapsed:?}");
    let res = store
        .query_sql("SELECT count(*) FROM samples", Some(10))
        .unwrap();
    assert_eq!(res.rows[0][0], serde_json::json!(200_000));
}

