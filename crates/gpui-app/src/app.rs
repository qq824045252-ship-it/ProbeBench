use crate::ipc_client::IpcClient;
use crate::model::{
    SpectrumReport,
    compute_local_spectrum, default_discovered_interfaces, demo_snapshot,
    format_device_toml, generate_spi_logic, generate_waveforms, parse_doctor_value,
    parse_scan_response, parse_spectrum_value, parse_sql_value, parse_vcd_or_csv, ActionLogRow,
    AnnotationItem, BinaryField, DeviceConfig,
    DiscoveredInterface, JfChannel, LogicTransition, NewConnDraft, ParserPipeline, PortConfig,
    PortRuntime, ProtocolFrame, RecSegment, RecordingUiState, SignalSimConfig, SqlResult,
    WaveformPoint, WorkbenchSnapshot,
};
use std::collections::BTreeMap;
use std::time::Duration;
use crate::theme;
use crate::views;
use daemon::rpc::GrantSpec;
use gpui::{
    div, px, Bounds, Context, FocusHandle, Focusable, FontWeight, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, Pixels, Render, SharedString, StatefulInteractiveElement, Styled,
    Window,
};
use serde_json::json;
use std::cell::Cell;
use std::rc::Rc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabId {
    Observe,
    Parser,
    Spectrum,
    Logic,
    Sql,
    Config,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputField {
    ActPayload,
    ParserTail,
    ParserFwPrefix,
    ParserFwSep,
    ParserFwFields,
    ParserBinHeader,
    ParserRegexPattern,
    ParserRegexGroups,
    ParserCsvSep,
    ParserLogicMap,
    LogicImportChannels,
    LogicImportText,
    SqlQuery,
    ConfigNoteText,
    ConfigAnnLabel,
    ConfigToml,
    NewConnDeviceId,
    NewConnPortId,
    NewConnTargetPath,
    NewConnChip,
    NewConnElfPath,
    NewConnSymbols,
    NewConnLogicChannels,
    NewConnNote,
    StorageDirPath,
}

pub const SAMPLE_I2C_VCD: &str = "$timescale 1us $end\n\
$var wire 1 ! SDA $end\n\
$var wire 1 \" SCL $end\n\
$enddefinitions $end\n\
#0\n1!\n1\"\n#10\n0!\n#20\n0\"\n#30\n1!\n#40\n1\"\n#50\n0\"\n#60\n0!\n#70\n1\"\n#80\n0\"\n#100\n1\"\n#110\n0\"\n#120\n1!\n#130\n1\"\n#140\n0\"\n#160\n1\"\n#180\n0\"\n#200\n1\"\n#220\n0\"\n#260\n1\"\n#280\n0\"\n#300\n1!\n#310\n1\"";

pub struct ProbeBenchApp {
    pub focus_handle: FocusHandle,
    pub ipc: IpcClient,
    pub active_tab: TabId,
    pub active_input: Option<InputField>,
    pub snapshot: WorkbenchSnapshot,
    pub extra_devices: Vec<DeviceConfig>,
    pub daemon_online: bool,
    pub has_synced_daemon: bool,
    pub load_error: Option<String>,
    pub last_now_ns: i64,

    // Modals
    pub show_new_conn: bool,
    pub new_conn: NewConnDraft,
    pub discovered_ports: Vec<DiscoveredInterface>,
    pub scan_busy: bool,
    pub scan_status: Option<String>,
    pub new_conn_error: Option<String>,
    pub selected_disc_meta: (Option<String>, Option<String>, Option<String>),
    pub show_storage: bool,
    pub rec_state: RecordingUiState,
    pub selected_seg_id: String,
    pub storage_notice: Option<String>,

    // Observe view
    pub obs_focused: &'static str,
    pub selected_dev_id: String,
    pub scope_key: String,
    pub obs_bottom_tab: &'static str,
    pub log_filter_dev: String,
    pub act_action: String,
    pub act_payload: String,
    pub grant_tx: bool,
    pub grant_flash: bool,
    pub with_logic: bool,
    pub act_busy: bool,
    pub act_error: Option<(String, String, String)>,
    pub act_success: Option<String>,
    pub scope_hover_idx: Option<usize>,
    pub scope_bounds: Rc<Cell<Bounds<Pixels>>>,

    // Parser view
    pub parser_focused: &'static str,
    pub pipelines: Vec<ParserPipeline>,
    pub selected_ep: String,
    pub raw_view: &'static str,
    pub endian: &'static str,
    pub tail_bytes: String,
    pub jf_channels: Vec<JfChannel>,
    pub fw_prefix: String,
    pub fw_sep: String,
    pub fw_fields: String,
    pub bin_header: String,
    pub bin_checksum: &'static str,
    pub bin_fields: Vec<BinaryField>,
    pub regex_pattern: String,
    pub regex_groups: String,
    pub raw_framing: &'static str,
    pub strip_ansi: bool,
    pub fold_dupes: bool,
    pub csv_has_header: bool,
    pub csv_sep: String,
    pub logic_proto: &'static str,
    pub logic_mode: u8,
    pub logic_map: String,
    pub parser_saved_notice: Option<String>,

    // Spectrum view
    pub spec_focused: &'static str,
    pub spec_chan_idx: usize,
    pub spec_top_n: usize,
    pub spec_filter_kind: String,
    pub spec_cutoff_hz: f64,
    pub spec_q: f64,
    pub spec_loading: bool,
    pub spec_error: Option<String>,
    pub spec_hover_idx: Option<usize>,
    pub spec_bounds: Rc<Cell<Bounds<Pixels>>>,

    // Logic view
    pub logic_focused: &'static str,
    pub logic_spi_mode: u8,
    pub logic_zoom: u32,
    pub logic_show_import: bool,
    pub logic_import_fmt: &'static str,
    pub logic_import_channels: String,
    pub logic_import_text: String,
    pub logic_status_msg: Option<String>,
    pub logic_hover_time_ns: Option<f64>,
    pub logic_selected_frame_id: Option<u64>,
    pub logic_bounds: Rc<Cell<Bounds<Pixels>>>,

    // SQL view
    pub sql_focused: &'static str,
    pub sql_active_item: String,
    pub sql_query: String,
    pub sql_result: Option<SqlResult>,
    pub sql_error: Option<String>,
    pub sql_running: bool,
    pub sql_export_notice: Option<String>,

    // Config view
    pub cfg_focused: &'static str,
    pub cfg_note_device: String,
    pub cfg_note_text: String,
    pub cfg_ann_label: String,
    pub cfg_toml_text: String,
    pub cfg_scan_result: Option<String>,
    pub cfg_feedback: Option<String>,
}

impl Focusable for ProbeBenchApp {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl ProbeBenchApp {
    pub fn new(window: &mut Window, ipc: IpcClient, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);

        let snap = demo_snapshot();
        let pipelines = build_pipelines(&snap.devices);
        let selected_ep = pipelines
            .get(1)
            .or_else(|| pipelines.first())
            .map(|p| p.endpoint.clone())
            .unwrap_or_default();
        let first_dev = snap
            .devices
            .first()
            .map(|d| d.id.clone())
            .unwrap_or_else(|| "stm32_l431".into());
        let first_note = snap
            .devices
            .first()
            .map(|d| d.note.clone())
            .unwrap_or_default();
        let toml_text = snap.workspace_toml.clone();
        let rec = RecordingUiState::default();
        let first_seg = rec.segments.first().map(|s| s.id.clone()).unwrap_or_default();
        let init_sql = "SELECT * FROM v_diag_summary".to_string();
        let init_sql_res: Option<SqlResult> = None;

        let mut app = Self {
            focus_handle,
            ipc,
            active_tab: TabId::Observe,
            active_input: None,
            snapshot: snap,
            extra_devices: Vec::new(),
            daemon_online: false,
            has_synced_daemon: false,
            load_error: Some("embd socket offline — interactive local preview active".into()),
            last_now_ns: 0,

            show_new_conn: false,
            new_conn: NewConnDraft::default(),
            discovered_ports: default_discovered_interfaces(),
            scan_busy: false,
            scan_status: Some("fallback list — click [scan] to probe embd".into()),
            new_conn_error: None,
            selected_disc_meta: (None, None, Some("if00".into())),
            show_storage: false,
            rec_state: rec,
            selected_seg_id: first_seg,
            storage_notice: None,

            obs_focused: "dev",
            selected_dev_id: first_dev.clone(),
            scope_key: "stm32_l431.rtt:g_adc_raw".into(),
            obs_bottom_tab: "console",
            log_filter_dev: "all".into(),
            act_action: "tx".into(),
            act_payload: "status\\n".into(),
            grant_tx: false,
            grant_flash: false,
            with_logic: false,
            act_busy: false,
            act_error: None,
            act_success: None,
            scope_hover_idx: None,
            scope_bounds: Rc::new(Cell::new(Bounds::default())),

            parser_focused: "cfg",
            pipelines,
            selected_ep,
            raw_view: "hex",
            endian: "little",
            tail_bytes: "00 00 80 7F".into(),
            jf_channels: vec![
                JfChannel {
                    idx: 0,
                    name: "g_adc_raw".into(),
                    ty: "f32".into(),
                    unit: "V".into(),
                },
                JfChannel {
                    idx: 1,
                    name: "g_curr_q".into(),
                    ty: "f32".into(),
                    unit: "A".into(),
                },
            ],
            fw_prefix: "vbus:".into(),
            fw_sep: ",".into(),
            fw_fields: "vbus_v, rssi_dbm, ripple_v".into(),
            bin_header: "AA 55".into(),
            bin_checksum: "crc16",
            bin_fields: vec![
                BinaryField {
                    offset: 2,
                    len: 2,
                    name: "seq".into(),
                    ty: "u16".into(),
                    scale: "1.0".into(),
                },
                BinaryField {
                    offset: 4,
                    len: 4,
                    name: "adc_raw".into(),
                    ty: "f32".into(),
                    scale: "1.0".into(),
                },
                BinaryField {
                    offset: 8,
                    len: 4,
                    name: "curr_q".into(),
                    ty: "f32".into(),
                    scale: "1.0".into(),
                },
            ],
            regex_pattern: "^\\[[^\\]]+\\]\\s+@SYNC\\s+seq=(\\d+)\\s+us=(\\d+)$".into(),
            regex_groups: "1:sync.seq, 2:sync.mcu_us".into(),
            raw_framing: "idle_20ms",
            strip_ansi: true,
            fold_dupes: true,
            csv_has_header: true,
            csv_sep: ",".into(),
            logic_proto: "spi",
            logic_mode: 3,
            logic_map: "D0=CS,D1=SCLK,D2=MOSI,D3=MISO,D4=DRDY,D7=SYNC".into(),
            parser_saved_notice: None,

            spec_focused: "psd",
            spec_chan_idx: 0,
            spec_top_n: 5,
            spec_filter_kind: "none".into(),
            spec_cutoff_hz: 1500.0,
            spec_q: 0.707,
            spec_loading: false,
            spec_error: None,
            spec_hover_idx: None,
            spec_bounds: Rc::new(Cell::new(Bounds::default())),

            logic_focused: "wave",
            logic_spi_mode: 3,
            logic_zoom: 1,
            logic_show_import: false,
            logic_import_fmt: "vcd",
            logic_import_channels: "D0=SDA,D1=SCL".into(),
            logic_import_text: SAMPLE_I2C_VCD.into(),
            logic_status_msg: None,
            logic_hover_time_ns: None,
            logic_selected_frame_id: None,
            logic_bounds: Rc::new(Cell::new(Bounds::default())),

            sql_focused: "query",
            sql_active_item: "v_diag_summary".into(),
            sql_query: init_sql,
            sql_result: init_sql_res,
            sql_error: None,
            sql_running: false,
            sql_export_notice: None,

            cfg_focused: "toml",
            cfg_note_device: first_dev,
            cfg_note_text: first_note,
            cfg_ann_label: String::new(),
            cfg_toml_text: toml_text,
            cfg_scan_result: None,
            cfg_feedback: None,
        };

        app.refresh_from_daemon(cx);
        app.start_live_poll_loop(cx);
        app
    }

    fn start_live_poll_loop(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let mut offline_ticks: u32 = 0;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(350))
                    .await;
                let state = this.update(cx, |this, _cx| {
                    (this.daemon_online, this.ipc.clone(), this.snapshot.state.state_rev)
                });
                let Ok((online, ipc, last_rev)) = state else {
                    break;
                };
                if !online {
                    offline_ticks = offline_ticks.saturating_add(1);
                    if offline_ticks >= 8 {
                        offline_ticks = 0;
                        let _ = this.update(cx, |this, cx| {
                            this.refresh_from_daemon(cx);
                        });
                    }
                    continue;
                }
                offline_ticks = 0;
                let vp = cx
                    .background_executor()
                    .spawn(async move { ipc.ui_viewport(5.0, 480) })
                    .await;
                let res = this.update(cx, |this, cx| {
                    match vp {
                        Ok(val) => {
                            let new_rev = val
                                .get("state_rev")
                                .and_then(|v| v.as_u64())
                                .unwrap_or(last_rev);
                            this.apply_ui_viewport(&val);
                            if new_rev > last_rev {
                                this.refresh_from_daemon(cx);
                            }
                            cx.notify();
                        }
                        Err(e) => {
                            this.daemon_online = false;
                            this.load_error = Some(format!("{} (local preview active)", e.detail));
                            cx.notify();
                        }
                    }
                });
                if res.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn all_devices(&self) -> Vec<DeviceConfig> {
        let mut all = self.snapshot.devices.clone();
        all.extend(self.extra_devices.clone());
        all
    }

    pub fn sync_pipelines_with_devices(&mut self) {
        let devs = self.all_devices();
        let existing: std::collections::HashSet<String> =
            self.pipelines.iter().map(|p| p.endpoint.clone()).collect();
        for d in devs {
            for p in d.ports {
                let ep = format!("{}.{}", d.id, p.port_id);
                if !existing.contains(&ep) {
                    let rate = if let Some(hz) = p.nominal_hz {
                        format!("{hz}Hz")
                    } else if let Some(b) = p.baud {
                        format!("{b}bps")
                    } else {
                        "stream".into()
                    };
                    self.pipelines.push(ParserPipeline {
                        endpoint: ep,
                        parser: if p.parser.is_empty() {
                            "raw_text".into()
                        } else {
                            p.parser
                        },
                        enabled: true,
                        rate_label: rate,
                    });
                }
            }
        }
    }

    pub fn refresh_from_daemon(&mut self, cx: &mut Context<Self>) {
        let ipc = self.ipc.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let snap = ipc.ui_snapshot();
                    let vp = ipc.ui_viewport(5.0, 480);
                    let doc = ipc.doctor();
                    (snap, vp, doc)
                })
                .await;

            let _ = this.update(cx, |this, cx| {
                match res.0 {
                    Ok(val) => {
                        this.daemon_online = true;
                        this.load_error = None;
                        if !this.has_synced_daemon {
                            this.snapshot.waveforms.clear();
                            this.snapshot.logic_transitions.clear();
                            this.snapshot.protocol_frames.clear();
                            this.snapshot.annotations.clear();
                            this.snapshot.action_log.clear();
                            this.has_synced_daemon = true;
                        }
                        this.apply_ui_snapshot(&val);
                        if let Ok(vp_val) = res.1 {
                            this.apply_ui_viewport(&vp_val);
                        }
                        if let Ok(doc_val) = res.2 {
                            if let Some(parsed_doc) = parse_doctor_value(&doc_val) {
                                this.snapshot.doctor = parsed_doc;
                            }
                        }
                    }
                    Err(e) => {
                        this.daemon_online = false;
                        this.load_error = Some(format!("{} (local preview active)", e.detail));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn apply_ui_snapshot(&mut self, val: &serde_json::Value) {
        // The daemon is the source of truth for what is live: with no active channels,
        // never keep showing the seeded demo PSD/harmonics as if they were measured.
        if let Some(chans) = val.get("channels").and_then(|v| v.as_array()) {
            if chans.is_empty() {
                self.snapshot.spectrum = SpectrumReport::empty();
            }
        }
        if let Some(now) = val.get("now_ns").and_then(|v| v.as_i64()) {
            self.last_now_ns = now;
        }
        if let Some(st) = val.get("state") {
            if let Some(rev) = st.get("state_rev").and_then(|v| v.as_u64()) {
                self.snapshot.state.state_rev = rev;
            }
            if let Some(hl) = st.get("human_lock").and_then(|v| v.as_bool()) {
                self.snapshot.state.human_lock = hl;
            }
            if let Some(ws) = st.get("workspace_path").and_then(|v| v.as_str()) {
                if !ws.is_empty() {
                    self.snapshot.state.workspace_path = ws.to_string();
                }
            }
            if let Some(ports) = st.get("ports").and_then(|v| v.as_array()) {
                let mut parsed_ports = Vec::with_capacity(ports.len());
                let mut any_connected = false;
                for p in ports {
                    let ep = p.get("endpoint_id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let actual = p.get("actual_state").and_then(|v| v.as_str()).unwrap_or("offline").to_string();
                    let intent = p.get("admin_intent").and_then(|v| v.as_str()).unwrap_or("auto").to_string();
                    if actual == "connected" {
                        any_connected = true;
                    }
                    parsed_ports.push(PortRuntime {
                        endpoint_id: ep,
                        admin_intent: intent,
                        actual_state: actual,
                    });
                }
                self.snapshot.state.hardware_online = any_connected;
                self.snapshot.state.ports = parsed_ports;
            }
        }
        if let Some(toml_str) = val.get("workspace_toml").and_then(|v| v.as_str()) {
            if !toml_str.is_empty() {
                self.snapshot.workspace_toml = toml_str.to_string();
                if self.active_input != Some(InputField::ConfigToml) {
                    self.cfg_toml_text = toml_str.to_string();
                }
            }
        }
        if let Some(cfg) = val.get("config") {
            if let Some(devs) = cfg.get("device").and_then(|v| v.as_array()) {
                let mut parsed = Vec::with_capacity(devs.len());
                for d in devs {
                    let id = d.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let alias = d.get("alias").and_then(|v| v.as_str()).unwrap_or(&id).to_string();
                    let role = d.get("role").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let note = d.get("note").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let chip = d.get("chip").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let elf_path = d.get("elf_path").and_then(|v| v.as_str()).map(|s| s.to_string());
                    let bind = d
                        .get("bind")
                        .and_then(|b| {
                            b.get("usb_serial")
                                .or_else(|| b.get("by_path"))
                                .or_else(|| b.get("path"))
                                .and_then(|v| v.as_str())
                        })
                        .unwrap_or("")
                        .to_string();
                    let mut ports = Vec::new();
                    if let Some(ps) = d.get("ports").and_then(|v| v.as_array()) {
                        for p in ps {
                            ports.push(PortConfig {
                                port_id: p.get("port_id").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                                interface_num: p.get("interface_num").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                                kind: p.get("kind").and_then(|v| v.as_str()).unwrap_or("uart").to_string(),
                                baud: p.get("baud").and_then(|v| v.as_u64()).map(|n| n as u32),
                                parser: p.get("parser").and_then(|v| v.as_str()).unwrap_or("raw_text").to_string(),
                                nominal_hz: p.get("nominal_hz").and_then(|v| v.as_f64()).map(|n| n as u32),
                            });
                        }
                    }
                    parsed.push(DeviceConfig {
                        id,
                        alias,
                        role,
                        note,
                        chip,
                        elf_path,
                        bind,
                        ports,
                    });
                }
                if !parsed.is_empty() {
                    if !parsed.iter().any(|d| d.id == self.selected_dev_id) {
                        self.selected_dev_id = parsed[0].id.clone();
                    }
                    if !parsed.iter().any(|d| d.id == self.cfg_note_device) {
                        self.cfg_note_device = parsed[0].id.clone();
                        self.cfg_note_text = parsed[0].note.clone();
                    }
                    self.snapshot.devices = parsed;
                    self.extra_devices.clear();
                    self.sync_pipelines_with_devices();
                }
            }
            if let Some(lc) = cfg.get("logic_capture").filter(|v| !v.is_null()) {
                if let Some(drv) = lc.get("driver").and_then(|v| v.as_str()) {
                    self.snapshot.logic_config.driver = drv.to_string();
                }
                if let Some(sr) = lc.get("sample_rate_hz").and_then(|v| v.as_f64()) {
                    self.snapshot.logic_config.sample_rate_hz = sr;
                }
                if let Some(dur) = lc.get("duration_ms").and_then(|v| v.as_u64()) {
                    self.snapshot.logic_config.duration_ms = dur as u32;
                }
                if let Some(sm) = lc.get("spi_mode").and_then(|v| v.as_u64()) {
                    self.snapshot.logic_config.spi_mode = sm as u8;
                    self.logic_spi_mode = sm as u8;
                }
            }
        }
        if let Some(obs) = val.get("observe") {
            if let Ok(parsed) = serde_json::from_value(obs.clone()) {
                self.snapshot.observe = parsed;
            }
        }
        if let Some(dmap) = val.get("digital_signal_map").and_then(|v| v.as_array()) {
            if !dmap.is_empty() {
                let mut cmap = BTreeMap::new();
                for row in dmap {
                    if let (Some(bit), Some(name)) = (
                        row.get("bit_index").and_then(|v| v.as_u64()),
                        row.get("signal_name").and_then(|v| v.as_str()),
                    ) {
                        cmap.insert(bit as u8, name.to_string());
                    }
                }
                if !cmap.is_empty() {
                    self.snapshot.channel_map = cmap;
                }
            }
        }
        if let Some(anns) = val.get("annotations").and_then(|v| v.as_array()) {
            let mut parsed = Vec::with_capacity(anns.len());
            for a in anns {
                parsed.push(AnnotationItem {
                    annotation_id: a.get("annotation_id").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    device_id: a.get("device_id").and_then(|v| v.as_str()).map(|s| s.to_string()),
                    label: a.get("label").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                });
            }
            self.snapshot.annotations = parsed;
        }
        if let Some(acts) = val.get("action_log").and_then(|v| v.as_array()) {
            let mut parsed = Vec::with_capacity(acts.len());
            for a in acts {
                parsed.push(ActionLogRow {
                    act_id: a.get("act_id").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    device_id: a.get("device_id").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    action: a.get("action").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    state_rev: a.get("state_rev").and_then(|v| v.as_u64()).unwrap_or(0),
                    params_json: a.get("params_json").and_then(|v| v.as_str()).unwrap_or("{}").to_string(),
                });
            }
            self.snapshot.action_log = parsed;
        }
        self.parse_protocol_frames(val.get("protocol_frames"));
    }

    fn apply_ui_viewport(&mut self, val: &serde_json::Value) {
        if let Some(now) = val.get("now_ns").and_then(|v| v.as_i64()) {
            self.last_now_ns = now;
        }
        if let Some(rev) = val.get("state_rev").and_then(|v| v.as_u64()) {
            self.snapshot.state.state_rev = rev;
        }
        if let Some(wfs) = val.get("waveforms").and_then(|v| v.as_object()) {
            let mut parsed_wfs: BTreeMap<String, Vec<WaveformPoint>> = BTreeMap::new();
            for (k, arr) in wfs {
                if let Some(items) = arr.as_array() {
                    let pts: Vec<WaveformPoint> = items
                        .iter()
                        .filter_map(|p| {
                            Some(WaveformPoint {
                                ts_ns: p.get("ts_ns")?.as_i64()?,
                                value: p.get("value")?.as_f64()?,
                            })
                        })
                        .collect();
                    if !pts.is_empty() {
                        parsed_wfs.insert(k.clone(), pts);
                    }
                }
            }
            if self.daemon_online || !parsed_wfs.is_empty() {
                if !parsed_wfs.is_empty() && !parsed_wfs.contains_key(&self.scope_key) {
                    if let Some(first_key) = parsed_wfs.keys().next() {
                        self.scope_key = first_key.clone();
                    }
                }
                self.snapshot.waveforms = parsed_wfs;
            }
        }
        if let Some(dig) = val.get("digital").and_then(|v| v.as_array()) {
            let transitions: Vec<LogicTransition> = dig
                .iter()
                .filter_map(|d| {
                    Some(LogicTransition {
                        ts_ns: d.get("ts_ns")?.as_i64()?,
                        mask: d.get("mask")?.as_u64()? as u32,
                    })
                })
                .collect();
            if self.daemon_online || !transitions.is_empty() {
                self.snapshot.logic_transitions = transitions;
            }
        }
        self.parse_protocol_frames(val.get("protocol_frames"));
        if let Some(logs) = val.get("logs").and_then(|v| v.as_array()) {
            if !logs.is_empty() {
                let mut by_dev: BTreeMap<String, Vec<String>> = BTreeMap::new();
                for l in logs {
                    let ep = l.get("endpoint_id").and_then(|v| v.as_str()).unwrap_or("");
                    let txt = l.get("text").and_then(|v| v.as_str()).unwrap_or("");
                    let dev = ep.split('.').next().unwrap_or(ep).to_string();
                    by_dev.entry(dev).or_default().push(format!("[{ep}] {txt}"));
                }
                for d in &mut self.snapshot.observe.devices {
                    if let Some(lines) = by_dev.remove(&d.device_id) {
                        d.logs = lines;
                    }
                }
            }
        }
    }

    fn parse_protocol_frames(&mut self, val: Option<&serde_json::Value>) {
        if let Some(frames) = val.and_then(|v| v.as_array()) {
            if self.daemon_online || !frames.is_empty() {
                let parsed: Vec<ProtocolFrame> = frames
                    .iter()
                    .map(|f| {
                        let flags: Vec<String> = f
                            .get("flags_json")
                            .and_then(|v| v.as_str())
                            .and_then(|s| serde_json::from_str(s).ok())
                            .unwrap_or_default();
                        ProtocolFrame {
                            id: f.get("id").and_then(|v| v.as_u64()).unwrap_or(0),
                            ts_ns: f.get("ts_ns").and_then(|v| v.as_i64()).unwrap_or(0),
                            protocol: f.get("protocol").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                            summary: f.get("summary").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                            bytes_hex: f.get("bytes_hex").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                            flags,
                        }
                    })
                    .collect();
                self.snapshot.protocol_frames = parsed;
            }
        }
    }

    pub fn toggle_human_lock(&mut self, cx: &mut Context<Self>) {
        let prev = self.snapshot.state.human_lock;
        let prev_rev = self.snapshot.state.state_rev;
        let next = !prev;
        self.snapshot.state.human_lock = next;
        self.snapshot.state.state_rev += 1;
        if !self.daemon_online {
            cx.notify();
            return;
        }
        let action = if next { "lock" } else { "unlock" };
        let ipc = self.ipc.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { ipc.control(action, None, json!({})) })
                .await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(_) => this.refresh_from_daemon(cx),
                    Err(e) => {
                        this.snapshot.state.human_lock = prev;
                        this.snapshot.state.state_rev = prev_rev;
                        this.act_error = Some((format!("{:?}", e.code), e.detail, e.recovery_hint));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn toggle_port_pause(&mut self, device_id: String, port_id: String, cx: &mut Context<Self>) {
        let ep = format!("{device_id}.{port_id}");
        let mut was_paused = false;
        let mut prev_intent: Option<String> = None;
        for p in &mut self.snapshot.state.ports {
            if p.endpoint_id == ep {
                was_paused = p.admin_intent == "paused_by_human";
                prev_intent = Some(p.admin_intent.clone());
                p.admin_intent = if was_paused {
                    "auto".into()
                } else {
                    "paused_by_human".into()
                };
            }
        }
        if !self.daemon_online {
            cx.notify();
            return;
        }
        let action = if was_paused { "resume" } else { "pause" };
        let ipc = self.ipc.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    ipc.control(action, Some(device_id), json!({ "port_id": port_id }))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(_) => this.refresh_from_daemon(cx),
                    Err(e) => {
                        if let Some(prev) = prev_intent {
                            if let Some(p) = this.snapshot.state.ports.iter_mut().find(|p| p.endpoint_id == ep) {
                                p.admin_intent = prev;
                            }
                        }
                        this.load_error = Some(format!("port {action} failed: {}", e.detail));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn run_act(&mut self, cx: &mut Context<Self>) {
        if self.act_busy {
            return;
        }
        if self.snapshot.state.human_lock {
            self.act_error = Some((
                "LOCKED_BY_HUMAN".into(),
                "Human lock is engaged; actuation blocked.".into(),
                "Press [L] or click [L] LOCKED in top bar to unlock.".into(),
            ));
            self.act_success = None;
            cx.notify();
            return;
        }
        if self.act_action == "tx" && !self.grant_tx {
            self.act_error = Some((
                "GRANT_REQUIRED".into(),
                "TX action requires explicit [x] grant-tx lease.".into(),
                "Check [x] grant-tx and retry [run].".into(),
            ));
            self.act_success = None;
            cx.notify();
            return;
        }
        if self.act_action == "flash" && !self.grant_flash {
            self.act_error = Some((
                "GRANT_REQUIRED".into(),
                "Flash action requires explicit [x] grant-flash lease.".into(),
                "Check [x] grant-flash and retry [run].".into(),
            ));
            self.act_success = None;
            cx.notify();
            return;
        }

        self.act_busy = true;
        self.act_error = None;
        self.act_success = None;
        let dev = self.selected_dev_id.clone();
        let act = self.act_action.clone();
        let payload = if act == "tx" || act == "repl_exec" {
            Some(self.act_payload.clone())
        } else {
            None
        };
        let with_logic = self.with_logic;
        let mut grants = Vec::new();
        if self.grant_tx {
            grants.push(GrantSpec {
                kind: "tx".into(),
                device_id: dev.clone(),
            });
        }
        if self.grant_flash {
            grants.push(GrantSpec {
                kind: "flash".into(),
                device_id: dev.clone(),
            });
        }
        let ipc = self.ipc.clone();
        let daemon_online = self.daemon_online;

        cx.spawn(async move |this, cx| {
            let res = if daemon_online {
                cx.background_executor()
                    .spawn(async move { ipc.act(dev.clone(), act.clone(), payload.clone(), with_logic, grants) })
                    .await
            } else {
                Ok(json!({ "act_id": format!("act_{:04}", 15), "action": act }))
            };
            let _ = this.update(cx, |this, cx| {
                this.act_busy = false;
                match res {
                    Ok(v) => {
                        let act_id = v
                            .get("act_id")
                            .and_then(|s| s.as_str())
                            .map(String::from)
                            .unwrap_or_else(|| format!("act_{:04}", this.snapshot.action_log.len() + 15));
                        let action_name = this.act_action.clone();
                        this.snapshot.state.state_rev += 1;
                        this.snapshot.action_log.push(ActionLogRow {
                            act_id: act_id.clone(),
                            device_id: this.selected_dev_id.clone(),
                            action: action_name.clone(),
                            state_rev: this.snapshot.state.state_rev,
                            params_json: json!({
                                "payload": this.act_payload,
                                "with_logic": this.with_logic
                            })
                            .to_string(),
                        });
                        this.act_success = Some(format!("{act_id} ok ({action_name})"));
                    }
                    Err(e) => {
                        this.act_error = Some((
                            format!("{:?}", e.code),
                            e.detail,
                            e.recovery_hint,
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Dynamic spectrum channels derived from active waveforms (with offline demo fallback).
    pub fn spectrum_channels(&self) -> Vec<(String, String, String)> {
        if !self.snapshot.waveforms.is_empty() {
            return self
                .snapshot
                .waveforms
                .keys()
                .filter_map(|k| {
                    let (ep, ch) = k.split_once(':')?;
                    let rate = self
                        .snapshot
                        .devices
                        .iter()
                        .flat_map(|d| d.ports.iter().map(move |p| (format!("{}.{}", d.id, p.port_id), p)))
                        .find(|(full_ep, _)| full_ep == ep)
                        .and_then(|(_, p)| p.nominal_hz)
                        .map(|hz| {
                            if hz >= 1000 {
                                format!("{}kHz", hz / 1000)
                            } else {
                                format!("{hz}Hz")
                            }
                        })
                        .unwrap_or_else(|| "live".into());
                    Some((ep.to_string(), ch.to_string(), rate))
                })
                .collect();
        }
        if !self.daemon_online {
            return vec![
                ("stm32_l431.rtt".into(), "g_adc_raw".into(), "10kHz".into()),
                ("stm32_l431.rtt".into(), "g_curr_q".into(), "10kHz".into()),
                ("esp32_s31.usb_jtag_cdc".into(), "vbus_v".into(), "1kHz".into()),
            ];
        }
        Vec::new()
    }

    pub fn run_spectrum(&mut self, cx: &mut Context<Self>) {
        let chans = self.spectrum_channels();
        if !chans.is_empty() && self.spec_chan_idx >= chans.len() {
            self.spec_chan_idx = 0;
        }
        self.spec_error = None;

        if self.daemon_online {
            let Some((ep, ch, _)) = chans.get(self.spec_chan_idx).cloned() else {
                self.spec_error = Some("no active analog channels in embd ring".into());
                cx.notify();
                return;
            };
            let filter = if self.spec_filter_kind == "none" {
                None
            } else {
                Some(dsp::FilterSpec {
                    kind: self.spec_filter_kind.clone(),
                    cutoff_hz: self.spec_cutoff_hz,
                    q: self.spec_q,
                })
            };
            let top_n = self.spec_top_n as u32;
            let ipc = self.ipc.clone();
            self.spec_loading = true;
            cx.spawn(async move |this, cx| {
                let res = cx
                    .background_executor()
                    .spawn(async move { ipc.spectrum(ep, ch, top_n, filter) })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    this.spec_loading = false;
                    match res {
                        Ok(val) => {
                            if let Some(parsed) = parse_spectrum_value(&val) {
                                this.snapshot.spectrum = parsed;
                            } else {
                                this.spec_error = Some("failed to parse spectrum report from embd".into());
                            }
                        }
                        Err(e) => {
                            this.spec_error = Some(format!("{:?}: {}", e.code, e.detail));
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
        } else {
            let fs = if self.spec_chan_idx == 2 {
                1_000.0
            } else {
                10_000.0
            };
            self.snapshot.spectrum = compute_local_spectrum(
                fs,
                self.snapshot.signal_config,
                &self.spec_filter_kind,
                self.spec_cutoff_hz,
                self.spec_q,
                self.spec_top_n,
            );
        }
        cx.notify();
    }

    pub fn apply_signal_sim(&mut self, next: SignalSimConfig, cx: &mut Context<Self>) {
        self.snapshot.signal_config = next;
        self.snapshot.waveforms = generate_waveforms(next);
        self.run_spectrum(cx);
    }

    pub fn capture_logic(&mut self, spi_mode: u8, cx: &mut Context<Self>) {
        self.logic_spi_mode = spi_mode;
        self.snapshot.logic_config.spi_mode = spi_mode;
        self.logic_selected_frame_id = None;
        if !self.daemon_online {
            let (tr, fr) = generate_spi_logic(spi_mode);
            self.snapshot.logic_transitions = tr;
            self.snapshot.protocol_frames = fr;
            self.logic_status_msg = Some(format!("captured m{spi_mode} (offline sim)"));
            cx.notify();
            return;
        }
        self.logic_status_msg = Some(format!("capturing m{spi_mode} via embd..."));
        let ipc = self.ipc.clone();
        let dev_id = self.selected_dev_id.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    ipc.control("capture_logic", Some(dev_id), json!({ "spi_mode": spi_mode }))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(_) => {
                        this.logic_status_msg = Some(format!("captured m{spi_mode} via embd"));
                        this.refresh_from_daemon(cx);
                    }
                    Err(e) => {
                        this.logic_status_msg = Some(format!("err {:?}: {}", e.code, e.detail));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn import_logic(&mut self, cx: &mut Context<Self>) {
        let (cmap, tr, fr) = parse_vcd_or_csv(
            self.logic_import_fmt,
            &self.logic_import_text,
            &self.logic_import_channels,
        );
        self.snapshot.channel_map = cmap;
        self.snapshot.logic_transitions = tr;
        self.snapshot.protocol_frames = fr;
        self.logic_selected_frame_id = None;
        self.logic_show_import = false;
        self.logic_status_msg = Some(format!("imported {}", self.logic_import_fmt));
        cx.notify();
    }

    pub fn export_sql_table(&mut self, table: &str, format: &str, cx: &mut Context<Self>) {
        if !self.daemon_online {
            self.sql_export_notice = Some("export requires embd online".into());
            cx.notify();
            return;
        }
        let tbl = table.to_string();
        let fmt = format.to_string();
        self.sql_export_notice = Some(format!("exporting {tbl}.{fmt}..."));
        let ipc = self.ipc.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    ipc.control("export", None, json!({ "table": tbl, "format": fmt }))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(v) => {
                        let path = v.get("path").and_then(|x| x.as_str()).unwrap_or("exports/");
                        let rows = v.get("rows").and_then(|x| x.as_u64()).unwrap_or(0);
                        this.sql_export_notice = Some(format!("exported {rows}r -> {path}"));
                    }
                    Err(e) => {
                        this.sql_export_notice = Some(format!("export err {:?}: {}", e.code, e.detail));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn scan_config_devices(&mut self, cx: &mut Context<Self>) {
        if !self.daemon_online {
            self.cfg_scan_result = Some("embd offline — cannot run live USB scan".into());
            cx.notify();
            return;
        }
        self.cfg_scan_result = Some("scanning via embd...".into());
        let ipc = self.ipc.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { ipc.control("scan", None, json!({})) })
                .await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(v) => {
                        this.cfg_scan_result =
                            Some(serde_json::to_string_pretty(&v).unwrap_or_else(|_| v.to_string()));
                    }
                    Err(e) => {
                        this.cfg_scan_result = Some(format!("scan err {:?}: {}", e.code, e.detail));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn execute_sql(&mut self, sql_text: String, cx: &mut Context<Self>) {
        self.sql_query = sql_text.clone();
        self.sql_error = None;
        if !self.daemon_online {
            self.sql_result = None;
            self.sql_error = Some(
                "embd offline — SQL runs in the daemon's DuckDB; no local query engine".into(),
            );
            cx.notify();
            return;
        }
        self.sql_running = true;
        let ipc = self.ipc.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { ipc.sql(sql_text, 200) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.sql_running = false;
                match res {
                    Ok(v) => this.sql_result = Some(parse_sql_value(&v)),
                    Err(e) => this.sql_error = Some(format!("{:?}: {}", e.code, e.detail)),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn save_device_note(&mut self, cx: &mut Context<Self>) {
        let dev_id = self.cfg_note_device.clone();
        let note = self.cfg_note_text.clone();
        for d in &mut self.snapshot.devices {
            if d.id == dev_id {
                d.note = note.clone();
            }
        }
        if !self.daemon_online {
            self.cfg_feedback = Some(format!("saved note:{dev_id} (offline)"));
            cx.notify();
            return;
        }
        let ipc = self.ipc.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    ipc.control("update_note", Some(dev_id.clone()), json!({ "note": note }))
                        .map(|_| dev_id)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(id) => {
                        this.cfg_feedback = Some(format!("saved note:{id} via embd"));
                        this.refresh_from_daemon(cx);
                    }
                    Err(e) => {
                        this.cfg_feedback = Some(format!("note err {:?}: {}", e.code, e.detail));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn add_annotation(&mut self, cx: &mut Context<Self>) {
        let label = self.cfg_ann_label.trim().to_string();
        if label.is_empty() {
            return;
        }
        let dev_id = self.cfg_note_device.clone();
        self.cfg_ann_label.clear();
        if !self.daemon_online {
            let id = format!("ann_{:02}", self.snapshot.annotations.len() + 1);
            self.snapshot.annotations.push(AnnotationItem {
                annotation_id: id,
                device_id: Some(dev_id),
                label,
            });
            self.cfg_feedback = Some("added annotation (offline)".into());
            cx.notify();
            return;
        }
        let end_ts = self.last_now_ns.max(1_000_000_000);
        let start_ts = end_ts.saturating_sub(1_000_000_000);
        let ipc = self.ipc.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    ipc.control(
                        "add_annotation",
                        Some(dev_id),
                        json!({
                            "start_ts_ns": start_ts,
                            "end_ts_ns": end_ts,
                            "label": label,
                        }),
                    )
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(_) => {
                        this.cfg_feedback = Some("added annotation via embd".into());
                        this.refresh_from_daemon(cx);
                    }
                    Err(e) => {
                        this.cfg_feedback = Some(format!("anno err {:?}: {}", e.code, e.detail));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn take_storage_snapshot(&mut self, cx: &mut Context<Self>) {
        let idx = self.rec_state.segments.len() + 1;
        let id = format!("seg_{idx}");
        let file = format!("cap_{:06}.{}", 12000 + idx * 37, self.rec_state.format);
        let seg = RecSegment {
            id: id.clone(),
            file: file.clone(),
            size: format!("{:.1} MB", 1.8 + idx as f64 * 0.4),
            rows: format!("{}", 4200 + idx * 512),
            created: "01:28:00".into(),
            mode: self.rec_state.mode.clone(),
        };
        self.rec_state.used_disk_gb = ((self.rec_state.used_disk_gb + 0.02) * 100.0).round() / 100.0;
        self.rec_state.segments.insert(0, seg);
        self.selected_seg_id = id;
        self.storage_notice = Some(format!("preview {file} (local UI only; use 5:sql export for real files)"));
        cx.notify();
    }

    pub fn open_new_conn(&mut self, cx: &mut Context<Self>) {
        self.show_new_conn = true;
        self.new_conn_error = None;
        self.scan_interfaces(cx);
    }

    pub fn scan_interfaces(&mut self, cx: &mut Context<Self>) {
        if self.scan_busy {
            return;
        }
        self.scan_busy = true;
        self.scan_status = Some("scanning via embd...".into());
        let ipc = self.ipc.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { ipc.control("scan", None, json!({})) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.scan_busy = false;
                match res {
                    Ok(val) => {
                        this.daemon_online = true;
                        let parsed = parse_scan_response(&val);
                        if parsed.is_empty() {
                            this.discovered_ports = default_discovered_interfaces();
                            this.scan_status = Some("embd scan: 0 USB/serial ports (showing examples)".into());
                        } else {
                            let n = parsed.len();
                            this.discovered_ports = parsed;
                            this.scan_status = Some(format!("embd live scan: {n} port(s) found"));
                        }
                    }
                    Err(e) => {
                        this.discovered_ports = default_discovered_interfaces();
                        this.scan_status = Some(format!("offline fallback ({})", e.detail));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn connect_new_device(&mut self, cx: &mut Context<Self>) {
        let dr = self.new_conn.clone();
        let clean_id = dr.device_id.trim().replace(' ', "_");
        let clean_id = if clean_id.is_empty() {
            "dev_new".to_string()
        } else {
            clean_id
        };
        let clean_port = dr.port_id.trim().replace(' ', "_");
        let clean_port = if clean_port.is_empty() {
            "port0".to_string()
        } else {
            clean_port
        };
        let note = if dr.note.trim().is_empty() {
            format!("{} {}; parser={}", dr.kind.to_uppercase(), dr.target_path, dr.parser)
        } else {
            dr.note.trim().to_string()
        };

        let (usb_ser, by_path, if_num) = self.selected_disc_meta.clone();
        let snippet = format_device_toml(
            &dr,
            usb_ser.as_deref(),
            by_path.as_deref(),
            if_num.as_deref(),
        );
        let mut updated_toml = self.cfg_toml_text.clone();
        if !updated_toml.ends_with('\n') {
            updated_toml.push('\n');
        }
        updated_toml.push_str(&snippet);

        // Always update UI state immediately
        let dev = DeviceConfig {
            id: clean_id.clone(),
            alias: format!("{clean_id} ({})", dr.kind),
            role: if dr.kind == "logic" {
                "logic_analyzer".into()
            } else {
                "target_mcu".into()
            },
            note,
            chip: dr.chip.clone(),
            elf_path: if dr.kind == "rtt" {
                Some(dr.elf_path.clone())
            } else {
                None
            },
            bind: dr.target_path.clone(),
            ports: vec![PortConfig {
                port_id: clean_port,
                interface_num: if_num.unwrap_or_else(|| "if00".into()),
                kind: dr.kind.clone(),
                baud: if dr.kind == "serial" {
                    Some(dr.baud)
                } else {
                    None
                },
                parser: dr.parser.clone(),
                nominal_hz: Some(if dr.parser == "vofa_justfloat" {
                    10000
                } else {
                    1000
                }),
            }],
        };

        self.cfg_toml_text = updated_toml.clone();
        self.snapshot.workspace_toml = updated_toml.clone();
        self.extra_devices.retain(|x| x.id != dev.id);
        self.extra_devices.push(dev);
        self.selected_dev_id = clean_id.clone();
        self.sync_pipelines_with_devices();
        self.new_conn_error = None;

        let ipc = self.ipc.clone();
        let daemon_online = self.daemon_online;

        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    if daemon_online {
                        ipc.control(
                            "apply_config",
                            None,
                            json!({ "config_toml": updated_toml }),
                        )
                        .map(|_| true)
                        .map_err(|e| format!("apply_config {:?}: {}", e.code, e.detail))
                    } else {
                        Ok(false)
                    }
                })
                .await;

            let _ = this.update(cx, |this, cx| {
                match outcome {
                    Ok(true) => {
                        this.cfg_feedback = Some(format!("applied {clean_id} via embd"));
                        this.show_new_conn = false;
                        this.active_input = None;
                        this.refresh_from_daemon(cx);
                    }
                    Ok(false) => {
                        this.cfg_feedback = Some(format!("added {clean_id} (embd offline, buffer only)"));
                        this.show_new_conn = false;
                        this.active_input = None;
                    }
                    Err(err) => {
                        this.new_conn_error = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn apply_workspace_toml(&mut self, cx: &mut Context<Self>) {
        let content = self.cfg_toml_text.clone();
        self.snapshot.workspace_toml = content.clone();
        let ipc = self.ipc.clone();
        let daemon_online = self.daemon_online;
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    if daemon_online {
                        ipc.control("apply_config", None, json!({ "config_toml": content }))
                            .map(|_| "applied workspace.toml via embd".to_string())
                            .map_err(|e| format!("apply_config {:?}: {}", e.code, e.detail))
                    } else {
                        Ok("updated workspace.toml buffer (embd offline)".to_string())
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                match outcome {
                    Ok(msg) => {
                        this.cfg_feedback = Some(msg);
                        if this.daemon_online {
                            this.refresh_from_daemon(cx);
                        }
                    }
                    Err(err) => this.cfg_feedback = Some(err),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn active_input_mut(&mut self) -> Option<(&mut String, bool)> {
        match self.active_input? {
            InputField::ActPayload => Some((&mut self.act_payload, false)),
            InputField::ParserTail => Some((&mut self.tail_bytes, false)),
            InputField::ParserFwPrefix => Some((&mut self.fw_prefix, false)),
            InputField::ParserFwSep => Some((&mut self.fw_sep, false)),
            InputField::ParserFwFields => Some((&mut self.fw_fields, false)),
            InputField::ParserBinHeader => Some((&mut self.bin_header, false)),
            InputField::ParserRegexPattern => Some((&mut self.regex_pattern, false)),
            InputField::ParserRegexGroups => Some((&mut self.regex_groups, false)),
            InputField::ParserCsvSep => Some((&mut self.csv_sep, false)),
            InputField::ParserLogicMap => Some((&mut self.logic_map, false)),
            InputField::LogicImportChannels => Some((&mut self.logic_import_channels, false)),
            InputField::LogicImportText => Some((&mut self.logic_import_text, true)),
            InputField::SqlQuery => Some((&mut self.sql_query, true)),
            InputField::ConfigNoteText => Some((&mut self.cfg_note_text, true)),
            InputField::ConfigAnnLabel => Some((&mut self.cfg_ann_label, false)),
            InputField::ConfigToml => Some((&mut self.cfg_toml_text, true)),
            InputField::NewConnDeviceId => Some((&mut self.new_conn.device_id, false)),
            InputField::NewConnPortId => Some((&mut self.new_conn.port_id, false)),
            InputField::NewConnTargetPath => Some((&mut self.new_conn.target_path, false)),
            InputField::NewConnChip => Some((&mut self.new_conn.chip, false)),
            InputField::NewConnElfPath => Some((&mut self.new_conn.elf_path, false)),
            InputField::NewConnSymbols => Some((&mut self.new_conn.watch_symbols, false)),
            InputField::NewConnLogicChannels => Some((&mut self.new_conn.logic_channels, false)),
            InputField::NewConnNote => Some((&mut self.new_conn.note, false)),
            InputField::StorageDirPath => Some((&mut self.rec_state.dir_path, false)),
        }
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let key = ev.keystroke.key.as_str();
        let mods = ev.keystroke.modifiers;

        if key == "escape" {
            if self.active_input.is_some() {
                self.active_input = None;
            } else if self.show_new_conn {
                self.show_new_conn = false;
            } else if self.show_storage {
                self.show_storage = false;
            }
            cx.notify();
            return;
        }

        if (mods.control || mods.platform) && key == "enter" && self.active_tab == TabId::Sql {
            let q = self.sql_query.clone();
            self.execute_sql(q, cx);
            return;
        }

        if let Some(field) = self.active_input {
            if (mods.control || mods.platform) && key == "v" {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    if let Some((buf, is_multi)) = self.active_input_mut() {
                        if is_multi {
                            buf.push_str(&text);
                        } else {
                            buf.push_str(&text.replace(['\r', '\n'], " "));
                        }
                    }
                    cx.notify();
                }
                return;
            }
            if key == "backspace" {
                if let Some((buf, _)) = self.active_input_mut() {
                    buf.pop();
                }
                cx.notify();
                return;
            }
            if key == "enter" {
                let is_multi = self.active_input_mut().map(|(_, m)| m).unwrap_or(false);
                if is_multi {
                    if let Some((buf, _)) = self.active_input_mut() {
                        buf.push('\n');
                    }
                } else {
                    self.active_input = None;
                    if field == InputField::ActPayload {
                        self.run_act(cx);
                    } else if field == InputField::ConfigAnnLabel {
                        self.add_annotation(cx);
                    }
                }
                cx.notify();
                return;
            }
            if !mods.control && !mods.alt && !mods.platform {
                if let Some(ch) = &ev.keystroke.key_char {
                    if let Some((buf, _)) = self.active_input_mut() {
                        buf.push_str(ch);
                    }
                    cx.notify();
                    return;
                }
                if key == "space" {
                    if let Some((buf, _)) = self.active_input_mut() {
                        buf.push(' ');
                    }
                    cx.notify();
                    return;
                }
            }
            return;
        }

        if mods.control || mods.alt || mods.platform || self.show_new_conn || self.show_storage {
            return;
        }

        match key {
            "1" => self.active_tab = TabId::Observe,
            "2" => self.active_tab = TabId::Parser,
            "3" => self.active_tab = TabId::Spectrum,
            "4" => self.active_tab = TabId::Logic,
            "5" => self.active_tab = TabId::Sql,
            "6" => self.active_tab = TabId::Config,
            "n" => self.open_new_conn(cx),
            "s" => self.show_storage = true,
            "r" => self.refresh_from_daemon(cx),
            "l" => self.toggle_human_lock(cx),
            _ => return,
        }
        cx.notify();
    }
}

fn build_pipelines(devices: &[DeviceConfig]) -> Vec<ParserPipeline> {
    let mut list: Vec<ParserPipeline> = devices
        .iter()
        .flat_map(|d| {
            d.ports.iter().map(move |p| ParserPipeline {
                endpoint: format!("{}.{}", d.id, p.port_id),
                parser: p.parser.clone(),
                enabled: true,
                rate_label: if let Some(hz) = p.nominal_hz {
                    format!("{hz}Hz")
                } else if let Some(b) = p.baud {
                    format!("{b}bps")
                } else {
                    "stream".into()
                },
            })
        })
        .collect();
    list.push(ParserPipeline {
        endpoint: "stm32_l431.logic".into(),
        parser: "logic_proto".into(),
        enabled: true,
        rate_label: "24MHz".into(),
    });
    list
}

impl Render for ProbeBenchApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let nav_tabs = [
            (TabId::Observe, "1:observe"),
            (TabId::Parser, "2:parser"),
            (TabId::Spectrum, "3:spectrum"),
            (TabId::Logic, "4:logic"),
            (TabId::Sql, "5:sql"),
            (TabId::Config, "6:config"),
        ];

        let mut nav_row = div().flex().flex_row().items_center().gap(px(4.0));
        for (id, label) in nav_tabs {
            let active = self.active_tab == id;
            let btn = div()
                .id(SharedString::from(format!("nav-{label}")))
                .px(px(8.0))
                .py(px(2.0))
                .cursor_pointer()
                .whitespace_nowrap()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.active_tab = id;
                    this.active_input = None;
                    cx.notify();
                }))
                .child(label);
            let btn = if active {
                btn.bg(theme::fg())
                    .text_color(theme::bg())
                    .font_weight(FontWeight::SEMIBOLD)
            } else {
                btn.text_color(theme::fg_muted())
                    .hover(|s| s.text_color(theme::fg_bright()).bg(theme::bg_hover_alt()))
            };
            nav_row = nav_row.child(btn);
        }

        let rec_label = if self.rec_state.active {
            format!("[S] ● rec:{}", self.rec_state.mode)
        } else {
            "[S] ○ rec:off".into()
        };
        let lock_label = if self.snapshot.state.human_lock {
            "[L] LOCKED"
        } else {
            "[L] lock:off"
        };

        let header = div()
            .h(px(32.0))
            .flex_shrink_0()
            .px(px(12.0))
            .border_b_1()
            .border_color(theme::border())
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(16.0))
            .child(
                div()
                    .id("brand-home")
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme::fg_bright())
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.active_tab = TabId::Observe;
                        cx.notify();
                    }))
                    .child("probebench"),
            )
            .child(nav_row)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .flex_shrink_0()
                    .child(
                        div()
                            .id("top-rec-btn")
                            .px(px(8.0))
                            .py(px(2.0))
                            .cursor_pointer()
                            .text_color(if self.rec_state.active {
                                theme::red()
                            } else {
                                theme::fg_sub()
                            })
                            .hover(|s| s.bg(theme::bg_btn_hover()))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_storage = true;
                                cx.notify();
                            }))
                            .child(rec_label),
                    )
                    .child(
                        div()
                            .id("top-lock-btn")
                            .px(px(8.0))
                            .py(px(2.0))
                            .cursor_pointer()
                            .bg(if self.snapshot.state.human_lock {
                                theme::amber()
                            } else {
                                theme::bg()
                            })
                            .text_color(if self.snapshot.state.human_lock {
                                theme::bg()
                            } else {
                                theme::fg_sub()
                            })
                            .font_weight(if self.snapshot.state.human_lock {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .hover(|s| {
                                if self.snapshot.state.human_lock {
                                    s
                                } else {
                                    s.bg(theme::bg_btn_hover()).text_color(theme::fg_bright())
                                }
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_human_lock(cx);
                            }))
                            .child(lock_label),
                    ),
            );

        let main_view = match self.active_tab {
            TabId::Observe => views::observe::render_observe(self, cx).into_any_element(),
            TabId::Parser => views::parser::render_parser(self, cx).into_any_element(),
            TabId::Spectrum => views::spectrum::render_spectrum(self, cx).into_any_element(),
            TabId::Logic => views::logic::render_logic(self, cx).into_any_element(),
            TabId::Sql => views::sql::render_sql(self, cx).into_any_element(),
            TabId::Config => views::config::render_config(self, cx).into_any_element(),
        };

        let mut workspace = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .p(px(10.0))
            .pt(px(14.0));

        if let Some(err) = &self.load_error {
            workspace = workspace.child(
                div()
                    .mb(px(8.0))
                    .px(px(8.0))
                    .py(px(4.0))
                    .border_1()
                    .border_color(theme::amber())
                    .text_color(theme::amber())
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(format!("info: {err}"))
                    .child(
                        div()
                            .id("retry-daemon")
                            .px(px(6.0))
                            .cursor_pointer()
                            .hover(|s| s.bg(theme::amber()).text_color(theme::bg()))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.refresh_from_daemon(cx);
                            }))
                            .child("[retry]"),
                    ),
            );
        }

        workspace = workspace.child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(main_view),
        );

        let hw_status = if self.snapshot.state.human_lock {
            ("LOCKED_BY_HUMAN", theme::amber())
        } else if self.snapshot.state.hardware_online {
            ("hw:online", theme::green())
        } else {
            ("hw:offline(snapshot)", theme::amber())
        };

        let footer = div()
            .h(px(28.0))
            .flex_shrink_0()
            .px(px(12.0))
            .border_t_1()
            .border_color(theme::border())
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .text_color(theme::fg_dim())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(16.0))
                    .child(key_hint("1-6", "view"))
                    .child(key_hint("n", "new-conn"))
                    .child(key_hint("s", "storage/rec"))
                    .child(key_hint("L", "lock"))
                    .child(key_hint("r", "reload"))
                    .child(key_hint("Esc", "close")),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.0))
                    .child(format!(
                        "save:{}({}MB)",
                        self.rec_state.format, self.rec_state.used_ram_mb
                    ))
                    .child(format!("rev:{}", self.snapshot.state.state_rev))
                    .child(div().text_color(hw_status.1).child(hw_status.0)),
            );

        let mut root = div()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .size_full()
            .relative()
            .bg(theme::bg())
            .text_color(theme::fg())
            .font_family(theme::FONT_MONO)
            .text_size(px(13.0))
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(header)
            .child(workspace)
            .child(footer);

        if self.show_new_conn {
            root = root.child(views::modals::render_new_conn_modal(self, cx));
        }
        if self.show_storage {
            root = root.child(views::modals::render_storage_modal(self, cx));
        }

        root
    }
}

fn key_hint(key: &str, label: &str) -> gpui::Div {
    div()
        .flex()
        .flex_row()
        .gap(px(4.0))
        .child(div().text_color(theme::fg_sub()).child(key.to_string()))
        .child(label.to_string())
}
