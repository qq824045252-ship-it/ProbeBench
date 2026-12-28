use crate::app::{InputField, ProbeBenchApp};
use crate::plots::render_scope_plot;
use crate::theme;
use crate::tui::{ascii_bar, tui_btn, tui_check, tui_input, tui_pane};
use gpui::{
    div, px, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled,
};

const OBSERVE_BUDGET: usize = 1536;

const SCOPE_CHANNELS: [(&str, &str, u32, &str); 3] = [
    ("stm32_l431.rtt:g_adc_raw", "g_adc_raw", 10000, "V"),
    ("stm32_l431.rtt:g_curr_q", "g_curr_q", 10000, "A"),
    ("esp32_s31.usb_jtag_cdc:vbus_v", "vbus_v", 1000, "V"),
];

const ACT_ACTIONS: [(&str, &str); 6] = [
    ("tx", "tx"),
    ("repl_exec", "repl"),
    ("flash", "flash"),
    ("reset", "reset"),
    ("release_probe", "rel"),
    ("reattach", "att"),
];

pub fn render_observe(app: &ProbeBenchApp, cx: &mut Context<ProbeBenchApp>) -> impl IntoElement {
    let all_devices = app.all_devices();
    let extra_ids: std::collections::HashSet<&str> =
        app.extra_devices.iter().map(|d| d.id.as_str()).collect();
    let selected_dev = all_devices
        .iter()
        .find(|d| d.id == app.selected_dev_id)
        .or_else(|| all_devices.first());

    // Pane 1: Devices & Ports
    let mut dev_list = div()
        .id("obs-dev-scroll")
        .flex_1()
        .overflow_y_scroll()
        .px(px(8.0))
        .pb(px(6.0))
        .flex()
        .flex_col()
        .gap(px(8.0));

    for dev in &all_devices {
        let is_sel = dev.id == app.selected_dev_id;
        let is_extra = extra_ids.contains(dev.id.as_str());
        let dev_id = dev.id.clone();
        let dev_summary = app
            .snapshot
            .observe
            .devices
            .iter()
            .find(|d| d.device_id == dev.id);

        let mut header_right = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .flex_shrink_0()
            .child(
                div()
                    .text_color(if is_sel {
                        theme::fg_inv_sub()
                    } else {
                        theme::fg_dim()
                    })
                    .child(dev.chip.clone()),
            );

        if is_extra {
            let rm_id = dev.id.clone();
            header_right = header_right.child(
                div()
                    .id(SharedString::from(format!("rm-dev-{rm_id}")))
                    .cursor_pointer()
                    .text_color(if is_sel { theme::bg() } else { theme::red() })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.extra_devices.retain(|d| d.id != rm_id);
                        if this.selected_dev_id == rm_id {
                            if let Some(first) = this.snapshot.devices.first() {
                                this.selected_dev_id = first.id.clone();
                            }
                        }
                        cx.notify();
                    }))
                    .child("[x]"),
            );
        }

        let dev_row = div()
            .id(SharedString::from(format!("dev-row-{}", dev.id)))
            .px(px(6.0))
            .py(px(2.0))
            .cursor_pointer()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .bg(if is_sel { theme::fg() } else { theme::bg() })
            .text_color(if is_sel { theme::bg() } else { theme::fg() })
            .font_weight(if is_sel {
                FontWeight::SEMIBOLD
            } else {
                FontWeight::NORMAL
            })
            .hover(|s| if is_sel { s } else { s.bg(theme::bg_hover_alt()) })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected_dev_id = dev_id.clone();
                cx.notify();
            }))
            .child(format!("{} {}", if is_sel { ">" } else { " " }, dev.id))
            .child(header_right);

        let mut port_rows = div().mt(px(2.0)).flex().flex_col();
        for (p_idx, port) in dev.ports.iter().enumerate() {
            let ep = format!("{}.{}", dev.id, port.port_id);
            let pv = app.snapshot.state.ports.iter().find(|p| p.endpoint_id == ep);
            let stats = dev_summary
                .and_then(|d| d.ports.iter().find(|s| s.endpoint_id == ep));
            let is_paused = pv.map(|p| p.admin_intent == "paused_by_human").unwrap_or(false);
            let branch = if p_idx + 1 == dev.ports.len() {
                "└─"
            } else {
                "├─"
            };
            let (st_txt, st_col) = if is_extra {
                ("CONN", theme::green())
            } else if is_paused {
                ("PAUSE", theme::amber())
            } else if pv.map(|p| p.actual_state == "connected").unwrap_or(false) {
                ("CONN", theme::green())
            } else {
                ("OFF", theme::fg_dim())
            };
            let meta = if let Some(s) = stats {
                format!("{}s/{}B", s.parsed_samples, s.rx_bytes)
            } else {
                port.parser.clone()
            };

            let mut prow = div()
                .pl(px(8.0))
                .pr(px(4.0))
                .py(px(2.0))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .hover(|s| s.bg(theme::bg_hover()))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .min_w_0()
                        .child(div().text_color(theme::fg_branch()).child(branch))
                        .child(div().text_color(st_col).child(st_txt))
                        .child(div().text_color(theme::fg()).child(port.port_id.clone()))
                        .child(div().text_color(theme::fg_dim()).child(meta)),
                );

            if !is_extra {
                let d_id = dev.id.clone();
                let p_id = port.port_id.clone();
                prow = prow.child(tui_btn(
                    SharedString::from(format!("pau-{ep}")),
                    if is_paused { "[res]" } else { "[pau]" },
                    false,
                    cx.listener(move |this, _, _, cx| {
                        this.toggle_port_pause(d_id.clone(), p_id.clone(), cx);
                    }),
                ));
            }
            port_rows = port_rows.child(prow);
        }

        dev_list = dev_list.child(div().flex().flex_col().child(dev_row).child(port_rows));
    }

    let dev_pane = tui_pane(
        "pane-obs-dev",
        "1 devices",
        Some(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(format!(
                    "{}d/{}p",
                    all_devices.len(),
                    app.snapshot.state.ports.len() + app.extra_devices.len()
                ))
                .child(tui_btn(
                    "obs-new-conn",
                    "[+new]",
                    true,
                    cx.listener(|this, _, _, cx| {
                        this.open_new_conn(cx);
                    }),
                ))
                .into_any_element(),
        ),
        app.obs_focused == "dev",
        cx.listener(|this, _, _, cx| {
            this.obs_focused = "dev";
            cx.notify();
        }),
        dev_list,
    )
    .flex_1();

    // Pane 2: Act
    let mut act_bar = div().flex().flex_row().flex_wrap().gap(px(2.0));
    for (id, label) in ACT_ACTIONS {
        let active = app.act_action == id;
        act_bar = act_bar.child(tui_btn(
            SharedString::from(format!("act-kind-{id}")),
            label,
            active,
            cx.listener(move |this, _, _, cx| {
                this.act_action = id.to_string();
                cx.notify();
            }),
        ));
    }

    let mut act_body = div()
        .px(px(10.0))
        .pb(px(8.0))
        .flex()
        .flex_col()
        .gap(px(8.0));

    if let Some(note) = selected_dev.map(|d| d.note.as_str()).filter(|s| !s.is_empty()) {
        act_body = act_body.child(
            div()
                .text_color(theme::fg_muted())
                .border_b_1()
                .border_color(theme::border_sub())
                .pb(px(6.0))
                .child(note.to_string()),
        );
    }

    act_body = act_body.child(act_bar);

    if app.act_action == "tx" || app.act_action == "repl_exec" {
        act_body = act_body.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(div().text_color(theme::green()).child(">"))
                .child(tui_input(
                    "act-payload-in",
                    &app.act_payload,
                    "command payload",
                    app.active_input == Some(InputField::ActPayload),
                    false,
                    cx.listener(|this, _, _, cx| {
                        this.active_input = Some(InputField::ActPayload);
                        this.obs_focused = "act";
                        cx.notify();
                    }),
                )),
        );
    }

    act_body = act_body
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap_x(px(12.0))
                .gap_y(px(4.0))
                .child(tui_check(
                    "chk-grant-tx",
                    app.grant_tx,
                    "grant-tx",
                    cx.listener(|this, _, _, cx| {
                        this.grant_tx = !this.grant_tx;
                        cx.notify();
                    }),
                ))
                .child(tui_check(
                    "chk-grant-flash",
                    app.grant_flash,
                    "grant-flash",
                    cx.listener(|this, _, _, cx| {
                        this.grant_flash = !this.grant_flash;
                        cx.notify();
                    }),
                ))
                .child(tui_check(
                    "chk-with-logic",
                    app.with_logic,
                    "with-logic",
                    cx.listener(|this, _, _, cx| {
                        this.with_logic = !this.with_logic;
                        cx.notify();
                    }),
                )),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(tui_btn(
                    "act-run-btn",
                    if app.act_busy { "running..." } else { "[run]" },
                    true,
                    cx.listener(|this, _, _, cx| {
                        this.run_act(cx);
                    }),
                ))
                .children(app.act_success.clone().map(|msg| {
                    div().text_color(theme::green()).truncate().child(msg)
                })),
        );

    if let Some((code, detail, hint)) = &app.act_error {
        act_body = act_body.child(
            div()
                .pt(px(4.0))
                .border_t_1()
                .border_color(theme::border_err())
                .flex()
                .flex_col()
                .child(div().text_color(theme::red()).child(format!("err {code}")))
                .child(div().text_color(theme::fg_sub()).child(detail.clone()))
                .child(div().text_color(theme::fg_dim()).child(hint.clone())),
        );
    }

    let act_pane = tui_pane(
        "pane-obs-act",
        format!("2 act · {}", app.selected_dev_id),
        Some(div().child("emb act").into_any_element()),
        app.obs_focused == "act",
        cx.listener(|this, _, _, cx| {
            this.obs_focused = "act";
            cx.notify();
        }),
        act_body,
    )
    .flex_shrink_0();

    // Pane 3: Oscilloscope (dynamic channels from live waveforms, fallback to SCOPE_CHANNELS)
    let dyn_channels: Vec<(String, String, u32, String)> = if !app.snapshot.waveforms.is_empty() {
        app.snapshot
            .waveforms
            .keys()
            .map(|k| {
                let short = k.rsplit(':').next().unwrap_or(k.as_str()).to_string();
                let known = SCOPE_CHANNELS.iter().find(|(dk, _, _, _)| *dk == k.as_str());
                let hz = known.map(|x| x.2).unwrap_or(1000);
                let unit = known.map(|x| x.3).unwrap_or("").to_string();
                (k.clone(), short, hz, unit)
            })
            .collect()
    } else {
        SCOPE_CHANNELS
            .iter()
            .map(|(k, s, hz, u)| (k.to_string(), s.to_string(), *hz, u.to_string()))
            .collect()
    };
    let (_, _, scope_hz, scope_unit) = dyn_channels
        .iter()
        .find(|(k, _, _, _)| *k == app.scope_key)
        .cloned()
        .unwrap_or_else(|| dyn_channels[0].clone());
    let trace = app
        .snapshot
        .waveforms
        .get(&app.scope_key)
        .cloned()
        .unwrap_or_default();
    let (vpp, rms) = if trace.is_empty() {
        (0.0, 0.0)
    } else {
        let mn = trace.iter().map(|p| p.value).fold(f64::INFINITY, f64::min);
        let mx = trace.iter().map(|p| p.value).fold(f64::NEG_INFINITY, f64::max);
        let sq: f64 = trace.iter().map(|p| p.value * p.value).sum();
        (mx - mn, (sq / trace.len() as f64).sqrt())
    };

    let mut ch_btns = div().flex().flex_row().gap(px(4.0));
    for (key, short, _, _) in &dyn_channels {
        let active = app.scope_key == *key;
        let key_owned = key.clone();
        ch_btns = ch_btns.child(tui_btn(
            SharedString::from(format!("scope-ch-{key_owned}")),
            short.clone(),
            active,
            cx.listener(move |this, _, _, cx| {
                this.scope_key = key_owned.clone();
                this.scope_hover_idx = None;
                cx.notify();
            }),
        ));
    }

    let trace_ts: Vec<i64> = trace.iter().map(|p| p.ts_ns).collect();
    let scope_cell = app.scope_bounds.clone();
    let scope_plot = render_scope_plot(
        trace,
        scope_unit.clone(),
        app.scope_hover_idx,
        scope_cell.clone(),
        cx.listener(move |this, ev: &gpui::MouseMoveEvent, _, cx| {
            if trace_ts.len() < 2 {
                return;
            }
            let b = scope_cell.get();
            let w = f32::from(b.size.width).max(1.0);
            let frac = ((f32::from(ev.position.x) - f32::from(b.origin.x)) / w).clamp(0.0, 1.0);
            let t0 = trace_ts[0];
            let dur = trace_ts[trace_ts.len() - 1] - t0;
            let idx = if dur > 0 {
                let target_ts = t0 + (frac as f64 * dur as f64).round() as i64;
                match trace_ts.binary_search(&target_ts) {
                    Ok(i) => i,
                    Err(i) if i == 0 => 0,
                    Err(i) if i >= trace_ts.len() => trace_ts.len() - 1,
                    Err(i) => {
                        if (target_ts - trace_ts[i - 1]).abs() <= (trace_ts[i] - target_ts).abs() {
                            i - 1
                        } else {
                            i
                        }
                    }
                }
            } else {
                (frac * (trace_ts.len() - 1) as f32).round() as usize
            };
            if this.scope_hover_idx != Some(idx) {
                this.scope_hover_idx = Some(idx);
                cx.notify();
            }
        }),
    );

    let sync_info = app
        .snapshot
        .observe
        .sync
        .iter()
        .find(|s| s.device_id == app.selected_dev_id)
        .or_else(|| app.snapshot.observe.sync.first());
    let spec_hint = app.snapshot.observe.spectral_hints.first();

    let scope_footer = div()
        .flex_shrink_0()
        .border_t_1()
        .border_color(theme::border_sub())
        .px(px(10.0))
        .py(px(4.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(16.0))
        .text_color(theme::fg_dim())
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(16.0))
                .child(metric_kv("fs", format!("{scope_hz}Hz"), theme::fg()))
                .child(metric_kv("vpp", format!("{vpp:.3}{scope_unit}"), theme::fg()))
                .child(metric_kv("rms", format!("{rms:.3}{scope_unit}"), theme::fg()))
                .children(spec_hint.map(|h| {
                    metric_kv(
                        "pk",
                        if h.peak_hz > 0.0 {
                            format!("{}Hz ({})", h.peak_hz, h.note)
                        } else {
                            h.note.clone()
                        },
                        theme::green(),
                    )
                })),
        )
        .children(sync_info.map(|s| {
            let is_hw = s.mode == "sync_hw";
            div()
                .text_color(if is_hw { theme::green() } else { theme::amber() })
                .child(if is_hw {
                    format!("sync_hw {:.1}us", s.residual_us)
                } else {
                    "asof_fallback".into()
                })
        }));

    let scope_pane = tui_pane(
        "pane-obs-scope",
        "3 scope",
        Some(ch_btns.into_any_element()),
        app.obs_focused == "scope",
        cx.listener(|this, _, _, cx| {
            this.obs_focused = "scope";
            cx.notify();
        }),
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(scope_plot)
            .child(scope_footer),
    )
    .flex_1()
    .min_h_0();

    // Pane 4: Output (logs / actions / ai-json)
    let compact_json = serde_json::to_string(&app.snapshot.observe).unwrap_or_default();
    let compact_bytes = compact_json.len();
    let filtered_logs: Vec<(&str, &str)> = app
        .snapshot
        .observe
        .devices
        .iter()
        .filter(|d| app.log_filter_dev == "all" || d.device_id == app.log_filter_dev)
        .flat_map(|d| d.logs.iter().map(move |l| (d.device_id.as_str(), l.as_str())))
        .collect();

    let out_tabs = div()
        .flex()
        .flex_row()
        .gap(px(4.0))
        .child(tui_btn(
            "out-tab-console",
            format!("logs({})", filtered_logs.len()),
            app.obs_bottom_tab == "console",
            cx.listener(|this, _, _, cx| {
                this.obs_bottom_tab = "console";
                cx.notify();
            }),
        ))
        .child(tui_btn(
            "out-tab-actions",
            format!("actions({})", app.snapshot.action_log.len()),
            app.obs_bottom_tab == "actions",
            cx.listener(|this, _, _, cx| {
                this.obs_bottom_tab = "actions";
                cx.notify();
            }),
        ))
        .child(tui_btn(
            "out-tab-json",
            format!("ai-json({compact_bytes}B)"),
            app.obs_bottom_tab == "json",
            cx.listener(|this, _, _, cx| {
                this.obs_bottom_tab = "json";
                cx.notify();
            }),
        ));

    let out_body = match app.obs_bottom_tab {
        "actions" => {
            let mut tbl = div()
                .id("obs-actions-scroll")
                .flex_1()
                .overflow_y_scroll()
                .px(px(10.0))
                .pb(px(8.0))
                .flex()
                .flex_col();
            tbl = tbl.child(
                div()
                    .border_b_1()
                    .border_color(theme::border())
                    .py(px(4.0))
                    .text_color(theme::fg_dim())
                    .flex()
                    .flex_row()
                    .child(div().w(px(90.0)).child("act_id"))
                    .child(div().w(px(120.0)).child("device"))
                    .child(div().w(px(110.0)).child("action"))
                    .child(div().w(px(50.0)).child("rev"))
                    .child(div().flex_1().child("params")),
            );
            for a in app.snapshot.action_log.iter().rev() {
                tbl = tbl.child(
                    div()
                        .py(px(2.0))
                        .hover(|s| s.bg(theme::bg_hover()))
                        .flex()
                        .flex_row()
                        .child(div().w(px(90.0)).text_color(theme::blue()).child(a.act_id.clone()))
                        .child(div().w(px(120.0)).text_color(theme::fg()).child(a.device_id.clone()))
                        .child(div().w(px(110.0)).text_color(theme::green()).child(a.action.clone()))
                        .child(div().w(px(50.0)).text_color(theme::fg_dim()).child(a.state_rev.to_string()))
                        .child(div().flex_1().text_color(theme::fg_muted()).child(a.params_json.clone())),
                );
            }
            tbl.into_any_element()
        }
        "json" => {
            let pretty = serde_json::to_string_pretty(&app.snapshot.observe).unwrap_or_default();
            let bar = ascii_bar(compact_bytes as f64 / OBSERVE_BUDGET as f64, 16);
            div()
                .id("obs-json-scroll")
                .flex_1()
                .overflow_y_scroll()
                .px(px(10.0))
                .pb(px(8.0))
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .text_color(theme::fg_muted())
                        .border_b_1()
                        .border_color(theme::border_grid())
                        .pb(px(4.0))
                        .child(format!(
                            "budget [{bar}] {compact_bytes}/{OBSERVE_BUDGET}B truncated={}",
                            app.snapshot.observe.truncated
                        )),
                )
                .child(div().text_color(theme::fg_sub()).child(pretty))
                .into_any_element()
        }
        _ => {
            let mut filter_bar = div()
                .flex_shrink_0()
                .px(px(10.0))
                .pb(px(4.0))
                .border_b_1()
                .border_color(theme::border_grid())
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .child(div().text_color(theme::fg_dim()).mr(px(4.0)).child("filter:"))
                .child(tui_btn(
                    "log-flt-all",
                    "all",
                    app.log_filter_dev == "all",
                    cx.listener(|this, _, _, cx| {
                        this.log_filter_dev = "all".into();
                        cx.notify();
                    }),
                ));
            for d in &app.snapshot.observe.devices {
                let id = d.device_id.clone();
                let active = app.log_filter_dev == id;
                filter_bar = filter_bar.child(tui_btn(
                    SharedString::from(format!("log-flt-{id}")),
                    id.clone(),
                    active,
                    cx.listener(move |this, _, _, cx| {
                        this.log_filter_dev = id.clone();
                        cx.notify();
                    }),
                ));
            }

            let mut lines = div()
                .id("obs-logs-scroll")
                .flex_1()
                .overflow_y_scroll()
                .px(px(10.0))
                .py(px(4.0))
                .flex()
                .flex_col()
                .gap(px(2.0));

            for d in &app.snapshot.observe.devices {
                for a in &d.anomalies {
                    lines = lines.child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(10.0))
                            .text_color(theme::amber())
                            .child("WARN")
                            .child(
                                div()
                                    .w(px(96.0))
                                    .truncate()
                                    .text_color(theme::fg_muted())
                                    .child(d.device_id.clone()),
                            )
                            .child(div().flex_1().min_w_0().truncate().child(a.clone())),
                    );
                }
            }
            for (idx, (dev_id, line)) in filtered_logs.iter().enumerate() {
                lines = lines.child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(10.0))
                        .hover(|s| s.bg(theme::bg_hover()))
                        .child(
                            div()
                                .w(px(24.0))
                                .whitespace_nowrap()
                                .text_color(theme::fg_faint())
                                .child(format!("{}", idx + 1)),
                        )
                        .child(
                            div()
                                .w(px(96.0))
                                .truncate()
                                .text_color(theme::blue())
                                .child((*dev_id).to_string()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(theme::fg())
                                .child((*line).to_string()),
                        ),
                );
            }

            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(filter_bar)
                .child(lines)
                .into_any_element()
        }
    };

    let output_pane = tui_pane(
        "pane-obs-out",
        "4 output",
        Some(out_tabs.into_any_element()),
        app.obs_focused == "log",
        cx.listener(|this, _, _, cx| {
            this.obs_focused = "log";
            cx.notify();
        }),
        out_body,
    )
    .flex_1();

    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_row()
        .gap(px(12.0))
        .overflow_hidden()
        .child(
            div()
                .w(px(390.0))
                .flex_shrink_0()
                .flex()
                .flex_col()
                .gap(px(12.0))
                .min_h_0()
                .child(dev_pane)
                .child(act_pane),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .flex()
                .flex_col()
                .gap(px(12.0))
                .overflow_hidden()
                .child(scope_pane)
                .child(output_pane),
        )
}

fn metric_kv(k: &str, v: String, col: gpui::Rgba) -> gpui::Div {
    div()
        .flex()
        .flex_row()
        .gap(px(4.0))
        .child(k.to_string())
        .child(div().text_color(col).child(v))
}
