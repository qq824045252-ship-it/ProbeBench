use serde_json::json;
use storage::{
    parse_channel_map, parse_csv_digital, parse_vcd, SptConfig, SptStore,
};
use tempfile::tempdir;

fn map() -> Vec<(u8, String)> {
    parse_channel_map("D0=CS,D1=SCLK,D2=MOSI")
}

const VCD: &str = r#"$timescale 1 us $end
$scope module top $end
$var wire 1 ! CS $end
$var wire 1 " SCLK $end
$var wire 1 # MOSI $end
$upscope $end
$enddefinitions $end
#0
0!
0"
0#
#1
1"
1#
#2
0"
0#
#3
1"
1!
"#;

#[test]
fn vcd_import_alignment_and_duckdb_asof_join() {
    let dir = tempdir().unwrap();
    let store = SptStore::open(dir.path().join("logic.spt"), SptConfig::default()).unwrap();
    let m = map();
    let import = parse_vcd(VCD, "dev", 0, Some(&m)).unwrap();
    assert_eq!(import.transitions.len(), 4, "{:?}", import.transitions);
    assert_eq!(import.transitions[0].ts_ns, 0);
    assert_eq!(import.transitions[1].ts_ns, 1000);
    assert_eq!(import.transitions[1].mask, 0b110);
    assert_eq!(import.transitions[3].ts_ns, 3000);
    assert_eq!(import.transitions[3].mask, 0b011);
    assert_eq!(import.signals.len(), 3);
    assert_eq!(
        import.signals,
        vec![
            (0u8, "CS".to_string()),
            (1u8, "SCLK".to_string()),
            (2u8, "MOSI".to_string())
        ]
    );

    let stats = store.import_digital(&import, 0, 250, 1.000001).unwrap();
    assert_eq!(stats.transitions, 4);
    assert_eq!(stats.signals, 3);
    let segments = store.list_segments().unwrap();
    assert_eq!(segments.len(), 1);
    assert_eq!(segments[0].kind, "digital");
    assert!(store.dir().join(&segments[0].file_path).is_file());

    let sig_map = store.meta().list_digital_signal_map().unwrap();
    assert_eq!(sig_map.len(), 3);
    assert!(sig_map.iter().any(|s| s.signal_name == "CS" && s.bit_index == 0));
    assert!(sig_map.iter().any(|s| s.signal_name == "SCLK" && s.bit_index == 1));
    assert!(sig_map.iter().any(|s| s.signal_name == "MOSI" && s.bit_index == 2));

    let dev = store
        .meta()
        .list_devices()
        .unwrap()
        .into_iter()
        .find(|d| d.device_id == "dev")
        .unwrap();
    assert_eq!(dev.anchor_ns, 0);
    assert_eq!(dev.time_offset_ns, 250);
    assert!((dev.time_scale - 1.000001).abs() < 1e-12);

    let res = store.query_sql("SELECT count(*) FROM digital", Some(10)).unwrap();
    assert_eq!(res.rows[0][0], json!(4));

    // Alignment formula: anchor + round((ts - anchor) * scale) + offset.
    let res = store
        .query_sql(
            "SELECT aligned_ts_ns, mask FROM v_digital_aligned ORDER BY aligned_ts_ns",
            Some(10),
        )
        .unwrap();
    assert_eq!(res.row_count, 4);
    assert_eq!(res.rows[0][0], json!(250));
    assert_eq!(res.rows[1][0], json!(1250));
    assert_eq!(res.rows[1][1], json!(6));
    assert_eq!(res.rows[2][0], json!(2250));
    assert_eq!(res.rows[3][0], json!(3250));

    // ASOF JOIN: event at 1260 ns sees the digital pin state from 1250 ns.
    store
        .append_event(core_model::RawEvent {
            endpoint_id: core_model::EndpointId("dev.uart".into()),
            ts_ns: 1260,
            dir: core_model::Direction::Rx,
            payload: b"x".to_vec(),
            flags: 0,
        })
        .unwrap();
    store.flush().unwrap();
    let res = store
        .query_sql(
            "SELECT e.ts_ns, d.mask FROM events e \
             ASOF JOIN v_digital_aligned d ON e.ts_ns >= d.aligned_ts_ns \
             ORDER BY e.ts_ns LIMIT 1",
            Some(10),
        )
        .unwrap();
    assert_eq!(res.row_count, 1);
    assert_eq!(res.rows[0][0], json!(1260));
    assert_eq!(res.rows[0][1], json!(6));
}

#[test]
fn csv_import_parses_units_and_signal_map() {
    let csv = "time_us,CS,SCLK,MOSI\n0,0,0,0\n1,0,1,1\n2,0,0,0\n3,1,0,1\n";
    let m = map();
    let import = parse_csv_digital(csv, "dev", 0, Some(&m)).unwrap();
    assert_eq!(import.transitions.len(), 4, "{:?}", import.transitions);
    assert_eq!(import.transitions[0].ts_ns, 0);
    assert_eq!(import.transitions[1].ts_ns, 1000);
    assert_eq!(import.transitions[1].mask, 0b110);
    assert_eq!(import.transitions[3].ts_ns, 3000);
    assert_eq!(import.transitions[3].mask, 0b101);
    assert_eq!(import.signals.len(), 3);
    assert_eq!(
        import.signals,
        vec![
            (0u8, "CS".to_string()),
            (1u8, "SCLK".to_string()),
            (2u8, "MOSI".to_string())
        ]
    );

    let dir = tempdir().unwrap();
    let store = SptStore::open(dir.path().join("csv.spt"), SptConfig::default()).unwrap();
    let stats = store.import_digital(&import, 1000, 0, 1.0).unwrap();
    assert_eq!(stats.transitions, 4);
    let res = store
        .query_sql("SELECT count(*) FROM v_digital_aligned", Some(10))
        .unwrap();
    assert_eq!(res.rows[0][0], json!(4));
}

#[test]
fn protocol_frames_roundtrip_and_duckdb_query() {
    let dir = tempdir().unwrap();
    let store = SptStore::open(dir.path().join("proto.spt"), SptConfig::default()).unwrap();
    let id = store
        .meta()
        .insert_protocol_frame(
            "dev",
            "spi",
            1234,
            "SPI MOSI=0xA5 MISO=0x5A",
            "a55a",
            "[]",
        )
        .unwrap();
    assert!(id > 0);
    let rows = store.meta().list_protocol_frames(None).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].protocol, "spi");
    let res = store
        .query_sql(
            "SELECT device_id, protocol, summary FROM protocol_frames",
            Some(10),
        )
        .unwrap();
    assert_eq!(res.row_count, 1);
    assert_eq!(res.rows[0][0], json!("dev"));
    assert_eq!(res.rows[0][1], json!("spi"));
    assert_eq!(res.rows[0][2], json!("SPI MOSI=0xA5 MISO=0x5A"));
}


#[test]
fn duck_cache_reuses_snapshot_until_metadata_changes() {
    let dir = tempdir().unwrap();
    let store = SptStore::open(dir.path().join("cache.spt"), SptConfig::default()).unwrap();
    store
        .meta()
        .insert_protocol_frame("dev", "uart", 100, "UART 0x41", "41", "[]")
        .unwrap();
    let first = store
        .query_sql("SELECT count(*) FROM protocol_frames", Some(10))
        .unwrap();
    assert_eq!(first.rows[0][0], json!(1));
    // Second query with unchanged metadata must still see the same snapshot.
    let second = store
        .query_sql("SELECT count(*) FROM protocol_frames", Some(10))
        .unwrap();
    assert_eq!(second.rows[0][0], json!(1));
    // New frame changes the fingerprint -> snapshot rebuilds and sees it.
    store
        .meta()
        .insert_protocol_frame("dev", "uart", 200, "UART 0x42", "42", "[]")
        .unwrap();
    let third = store
        .query_sql("SELECT count(*) FROM protocol_frames", Some(10))
        .unwrap();
    assert_eq!(third.rows[0][0], json!(2));
    // New segment also invalidates the cache.
    let import = parse_vcd(VCD, "dev", 0, Some(&map())).unwrap();
    store.import_digital(&import, 0, 0, 1.0).unwrap();
    let fourth = store
        .query_sql("SELECT count(*) FROM v_digital_aligned", Some(10))
        .unwrap();
    assert_eq!(fourth.rows[0][0], json!(4));
    // In-place UPDATE without a row-count change must still invalidate the
    // cached snapshot (device alias edit, min/max pyramid growth, ...).
    store
        .upsert_device("dev", "Alias A", None, Some("note A"))
        .unwrap();
    let a = store
        .query_sql("SELECT alias FROM devices WHERE device_id='dev'", Some(10))
        .unwrap();
    assert_eq!(a.rows[0][0], json!("Alias A"));
    store
        .upsert_device("dev", "Alias B", None, Some("note B"))
        .unwrap();
    let b = store
        .query_sql("SELECT alias FROM devices WHERE device_id='dev'", Some(10))
        .unwrap();
    assert_eq!(b.rows[0][0], json!("Alias B"));
}

#[test]
fn v_diag_summary_reports_counts_in_one_row() {
    let dir = tempdir().unwrap();
    let store = SptStore::open(dir.path().join("diag.spt"), SptConfig::default()).unwrap();
    store
        .meta()
        .insert_protocol_frame("dev", "uart", 100, "UART 0x41", "41", "[]")
        .unwrap();
    store.meta().insert_sync_anchor("dev", 1, 1000, 1_700_000_000_000_000_000).unwrap();
    store
        .meta()
        .insert_action_log(&storage::ActionLogRow {
            act_id: "act-1".into(),
            ts_ns: 50,
            device_id: "dev".into(),
            action: "tx".into(),
            params_json: "{}".into(),
            ref_annotation_id: None,
            before_summary: None,
            after_summary: None,
            state_rev: 1,
        })
        .unwrap();
    let import = parse_vcd(VCD, "dev", 0, Some(&map())).unwrap();
    store.import_digital(&import, 0, 0, 1.0).unwrap();
    let res = store
        .query_sql(
            "SELECT action_count, frame_count, sync_anchor_count, digital_sample_count, segment_count FROM v_diag_summary",
            Some(10),
        )
        .unwrap();
    assert_eq!(res.row_count, 1, "{res:?}");
    assert_eq!(res.rows[0][0], json!(1));
    assert_eq!(res.rows[0][1], json!(1));
    assert_eq!(res.rows[0][2], json!(1));
    assert_eq!(res.rows[0][3], json!(4));
    assert_eq!(res.rows[0][4], json!(1));
}

#[test]
fn streaming_export_exceeds_sql_64kb_cap() {
    let dir = tempdir().unwrap();
    let store = SptStore::open(dir.path().join("export.spt"), SptConfig::default()).unwrap();
    let mut samples = Vec::new();
    for i in 0..5000i64 {
        samples.push(core_model::SamplePoint {
            endpoint_id: core_model::EndpointId("dev.uart".into()),
            channel_id: "ch0".into(),
            ts_ns: i * 1_000_000,
            value: i as f64 * 0.5,
            flags: 0,
        });
    }
    store.append_samples(&samples).unwrap();
    store.flush().unwrap();

    let out = dir.path().join("samples.csv");
    let mut writer = std::io::BufWriter::new(std::fs::File::create(&out).unwrap());
    let stats = storage::export_table(
        &store,
        &storage::ExportQuery {
            table: "samples".into(),
            format: "csv".into(),
            since_ns: None,
            until_ns: None,
            limit: None,
        },
        &mut writer,
    )
    .unwrap();
    use std::io::Write;
    writer.flush().unwrap();
    assert_eq!(stats.rows, 5000, "{stats:?}");
    assert!(!stats.truncated);
    let bytes = std::fs::metadata(&out).unwrap().len();
    assert!(bytes > 64 * 1024, "export must bypass 64KB SQL cap: {bytes} bytes");
    let text = std::fs::read_to_string(&out).unwrap();
    assert!(text.starts_with("endpoint_id,channel_id,ts_ns,value,flags\n"));
    assert_eq!(text.lines().count(), 5001);

    // JSONL + event export with limit.
    store
        .append_event(core_model::RawEvent {
            endpoint_id: core_model::EndpointId("dev.uart".into()),
            ts_ns: 10,
            dir: core_model::Direction::Rx,
            payload: b"hello, \"world\"\n".to_vec(),
            flags: 0,
        })
        .unwrap();
    store
        .append_event(core_model::RawEvent {
            endpoint_id: core_model::EndpointId("dev.uart".into()),
            ts_ns: 20,
            dir: core_model::Direction::Tx,
            payload: b"ok".to_vec(),
            flags: 0,
        })
        .unwrap();
    store.flush().unwrap();
    let ev_out = dir.path().join("events.jsonl");
    let mut ew = std::io::BufWriter::new(std::fs::File::create(&ev_out).unwrap());
    let ev_stats = storage::export_table(
        &store,
        &storage::ExportQuery {
            table: "events".into(),
            format: "jsonl".into(),
            since_ns: None,
            until_ns: None,
            limit: Some(1),
        },
        &mut ew,
    )
    .unwrap();
    ew.flush().unwrap();
    assert_eq!(ev_stats.rows, 1, "{ev_stats:?}");
    assert!(ev_stats.truncated, "{ev_stats:?}");
    let ev_text = std::fs::read_to_string(&ev_out).unwrap();
    assert_eq!(ev_text.lines().count(), 1);
    assert!(ev_text.contains("\"payload_hex\":\"68656c6c6f2c2022776f726c64220a\""), "{ev_text}");
    assert!(ev_text.contains("\"dir\":\"rx\""), "{ev_text}");
}

#[test]
fn v_frame_pins_uses_native_asof_left_join() {
    let dir = tempdir().unwrap();
    let store = SptStore::open(dir.path().join("asof.spt"), SptConfig::default()).unwrap();
    let import = parse_vcd(VCD, "dev", 0, Some(&map())).unwrap();
    store.import_digital(&import, 0, 0, 1.0).unwrap();
    store
        .meta()
        .insert_protocol_frame("dev", "spi", 1260, "SPI MOSI=0xA5", "a55a", "[]")
        .unwrap();
    store
        .meta()
        .insert_protocol_frame("dev", "spi", 3260, "SPI MOSI=0x3C", "3cc3", "[]")
        .unwrap();
    let res = store
        .query_sql(
            "SELECT aligned_ts_ns, mask FROM v_frame_pins ORDER BY ts_ns",
            Some(10),
        )
        .unwrap();
    assert_eq!(res.row_count, 2, "{res:?}");
    assert_eq!(res.rows[0][0], json!(1000));
    assert_eq!(res.rows[0][1], json!(6));
    assert_eq!(res.rows[1][0], json!(3000));
    assert_eq!(res.rows[1][1], json!(3));
    let view = store
        .query_sql(
            "SELECT sql FROM duckdb_views() WHERE view_name = 'v_frame_pins'",
            Some(10),
        )
        .unwrap();
    assert_eq!(view.row_count, 1, "{view:?}");
    let sql = view.rows[0][0].as_str().unwrap();
    assert!(sql.contains("ASOF LEFT JOIN"), "{sql}");
    assert!(!sql.contains("LATERAL"), "{sql}");
}

#[test]
fn recent_sync_anchors_bounds_history_after_reset() {
    let dir = tempdir().unwrap();
    let store = SptStore::open(dir.path().join("anchors.spt"), SptConfig::default()).unwrap();
    let meta = store.meta();
    // 250 old-boot anchors then 8 new-boot anchors at fresh host times.
    for seq in 0..250u32 {
        meta.insert_sync_anchor("dev", seq, 5_000_000 + seq as u64 * 200_000, 1_000_000_000 + seq as i64 * 200_000_000)
            .unwrap();
    }
    for seq in 0..8u32 {
        meta.insert_sync_anchor("dev", seq, 100_000 + seq as u64 * 200_000, 100_000_000_000 + seq as i64 * 200_000_000)
            .unwrap();
    }
    let recent = meta.list_recent_sync_anchors("dev", 300).unwrap();
    assert_eq!(recent.len(), 258);
    assert!(recent.windows(2).all(|w| w[0].host_ts_ns <= w[1].host_ts_ns));
    let limited = meta.list_recent_sync_anchors("dev", 8).unwrap();
    assert_eq!(limited.len(), 8);
    assert!(limited.iter().all(|r| r.mcu_us < 2_000_000));
    assert!(limited.windows(2).all(|w| w[0].host_ts_ns <= w[1].host_ts_ns));
}
