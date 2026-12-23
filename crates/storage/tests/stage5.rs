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
