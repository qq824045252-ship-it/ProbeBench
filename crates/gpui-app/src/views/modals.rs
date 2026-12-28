use crate::app::{InputField, ProbeBenchApp};
use crate::theme;
use crate::tui::{ascii_bar, tui_btn, tui_check, tui_input, tui_pane, tui_stepper};
use gpui::{
    div, px, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled,
};

const BAUDS: [u32; 5] = [9600, 115200, 460800, 921600, 2000000];
const PARSERS: [&str; 5] = ["raw_text", "vofa_justfloat", "vofa_firewater", "binary_struct", "csv"];
const LOGIC_RATES: [&str; 4] = ["4MHz", "8MHz", "16MHz", "24MHz"];

pub fn render_new_conn_modal(
    app: &ProbeBenchApp,
    cx: &mut Context<ProbeBenchApp>,
) -> impl IntoElement {
    let d = &app.new_conn;

    let mut transport_row = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .border_b_1()
        .border_color(theme::border_sub())
        .pb(px(8.0))
        .child(div().text_color(theme::fg_dim()).child("transport"));
    let mut t_btns = div().flex().flex_row().gap(px(4.0));
    for (id, label, def_port) in [
        ("serial", "serial/usb", "uart0"),
        ("rtt", "swd/rtt", "rtt"),
        ("tcp", "tcp/ws", "ws0"),
        ("logic", "logic-analyzer", "logic0"),
    ] {
        t_btns = t_btns.child(tui_btn(
            SharedString::from(format!("nc-tr-{id}")),
            label,
            d.kind == id,
            cx.listener(move |this, _, _, cx| {
                this.new_conn.kind = id.to_string();
                this.new_conn.port_id = def_port.to_string();
                cx.notify();
            }),
        ));
    }
    transport_row = transport_row.child(t_btns);

    let mut disc_list = div()
        .border_1()
        .border_color(theme::border_sub())
        .flex()
        .flex_col();
    for (idx, item) in app.discovered_ports.iter().enumerate() {
        let sel = d.target_path == item.path && d.kind == item.kind;
        let kind = item.kind.clone();
        let path = item.path.clone();
        let label = item.label.clone();
        let def_id = item.default_id.clone();
        let chip = item.chip.clone();
        let baud = item.baud;
        let meta = (
            item.usb_serial.clone(),
            item.by_path.clone(),
            item.interface_num.clone(),
        );
        disc_list = disc_list.child(
            div()
                .id(SharedString::from(format!("nc-disc-{idx}-{def_id}")))
                .px(px(8.0))
                .py(px(3.0))
                .border_b_1()
                .border_color(theme::border_row())
                .cursor_pointer()
                .flex()
                .flex_row()
                .justify_between()
                .bg(if sel { theme::fg() } else { theme::bg() })
                .text_color(if sel { theme::bg() } else { theme::fg() })
                .font_weight(if sel {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .hover(|s| if sel { s } else { s.bg(theme::bg_hover()) })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.new_conn.kind = kind.clone();
                    this.new_conn.target_path = path.clone();
                    this.new_conn.device_id = def_id.clone();
                    this.new_conn.chip = chip.clone();
                    if let Some(b) = baud {
                        this.new_conn.baud = b;
                    }
                    this.new_conn.port_id = match kind.as_str() {
                        "serial" => "uart0",
                        "rtt" => "rtt",
                        "tcp" => "ws0",
                        _ => "logic0",
                    }
                    .into();
                    this.selected_disc_meta = meta.clone();
                    cx.notify();
                }))
                .child(format!("{} {}", if sel { ">" } else { " " }, item.path))
                .child(
                    div()
                        .text_color(if sel { theme::fg_inv_sub() } else { theme::fg_dim() })
                        .child(format!("[{}] {label}", item.kind)),
                ),
        );
    }

    let path_lbl = match d.kind.as_str() {
        "tcp" => "url",
        "logic" => "driver",
        _ => "port/bind",
    };

    let mut body = div()
        .id("nc-body-scroll")
        .flex_1()
        .overflow_y_scroll()
        .px(px(12.0))
        .pb(px(8.0))
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(transport_row)
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_between()
                        .text_color(theme::fg_dim())
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.0))
                                .child("discovered interfaces (click to fill)")
                                .children(
                                    app.scan_status
                                        .clone()
                                        .map(|st| div().text_color(theme::amber()).child(st)),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.0))
                                .child(format!("{} found", app.discovered_ports.len()))
                                .child(tui_btn(
                                    "nc-scan-btn",
                                    if app.scan_busy { "[...]" } else { "[scan]" },
                                    false,
                                    cx.listener(|this, _, _, cx| {
                                        this.scan_interfaces(cx);
                                    }),
                                )),
                        ),
                )
                .child(disc_list),
        )
        .child(
            div()
                .border_t_1()
                .border_color(theme::border_sub())
                .pt(px(8.0))
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(20.0))
                        .child(field_row("device_id", "in-nc-dev", &d.device_id, app.active_input == Some(InputField::NewConnDeviceId), cx.listener(|this, _, _, cx| {
                            this.active_input = Some(InputField::NewConnDeviceId);
                            cx.notify();
                        })))
                        .child(field_row("port_id", "in-nc-port", &d.port_id, app.active_input == Some(InputField::NewConnPortId), cx.listener(|this, _, _, cx| {
                            this.active_input = Some(InputField::NewConnPortId);
                            cx.notify();
                        }))),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(20.0))
                        .child(field_row(path_lbl, "in-nc-path", &d.target_path, app.active_input == Some(InputField::NewConnTargetPath), cx.listener(|this, _, _, cx| {
                            this.active_input = Some(InputField::NewConnTargetPath);
                            cx.notify();
                        })))
                        .child(field_row("chip", "in-nc-chip", &d.chip, app.active_input == Some(InputField::NewConnChip), cx.listener(|this, _, _, cx| {
                            this.active_input = Some(InputField::NewConnChip);
                            cx.notify();
                        }))),
                ),
        );

    if d.kind == "serial" {
        let mut baud_row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .child(div().w(px(90.0)).text_color(theme::fg_dim()).child("baud"));
        for b in BAUDS {
            baud_row = baud_row.child(tui_btn(
                SharedString::from(format!("nc-baud-{b}")),
                b.to_string(),
                d.baud == b,
                cx.listener(move |this, _, _, cx| {
                    this.new_conn.baud = b;
                    cx.notify();
                }),
            ));
        }
        let mut frame_row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .child(div().w(px(90.0)).text_color(theme::fg_dim()).child("frame/ctrl"));
        for f in ["8N1", "8E1", "8O1"] {
            frame_row = frame_row.child(tui_btn(
                SharedString::from(format!("nc-fr-{f}")),
                f,
                d.framing == f,
                cx.listener(move |this, _, _, cx| {
                    this.new_conn.framing = f.to_string();
                    cx.notify();
                }),
            ));
        }
        frame_row = frame_row
            .child(div().text_color(theme::fg_branch()).child("|"))
            .child(tui_check("nc-dtr", d.dtr, "dtr", cx.listener(|this, _, _, cx| {
                this.new_conn.dtr = !this.new_conn.dtr;
                cx.notify();
            })))
            .child(tui_check("nc-rts", d.rts, "rts", cx.listener(|this, _, _, cx| {
                this.new_conn.rts = !this.new_conn.rts;
                cx.notify();
            })))
            .child(tui_check("nc-reconn", d.auto_reconnect, "auto-reconn", cx.listener(|this, _, _, cx| {
                this.new_conn.auto_reconnect = !this.new_conn.auto_reconnect;
                cx.notify();
            })));
        body = body.child(baud_row).child(frame_row);
    } else if d.kind == "rtt" {
        body = body
            .child(field_row("elf_path", "in-nc-elf", &d.elf_path, app.active_input == Some(InputField::NewConnElfPath), cx.listener(|this, _, _, cx| {
                this.active_input = Some(InputField::NewConnElfPath);
                cx.notify();
            })))
            .child(field_row("symbols", "in-nc-sym", &d.watch_symbols, app.active_input == Some(InputField::NewConnSymbols), cx.listener(|this, _, _, cx| {
                this.active_input = Some(InputField::NewConnSymbols);
                cx.notify();
            })));
    } else if d.kind == "logic" {
        let mut lr_row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .child(div().w(px(90.0)).text_color(theme::fg_dim()).child("sample_rate"));
        for r in LOGIC_RATES {
            lr_row = lr_row.child(tui_btn(
                SharedString::from(format!("nc-lr-{r}")),
                r,
                d.logic_rate == r,
                cx.listener(move |this, _, _, cx| {
                    this.new_conn.logic_rate = r.to_string();
                    cx.notify();
                }),
            ));
        }
        body = body
            .child(lr_row)
            .child(field_row("channels", "in-nc-lch", &d.logic_channels, app.active_input == Some(InputField::NewConnLogicChannels), cx.listener(|this, _, _, cx| {
                this.active_input = Some(InputField::NewConnLogicChannels);
                cx.notify();
            })));
    }

    let mut parser_row = div()
        .border_t_1()
        .border_color(theme::border_sub())
        .pt(px(8.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .child(div().w(px(90.0)).text_color(theme::fg_dim()).child("parser"));
    for p in PARSERS {
        parser_row = parser_row.child(tui_btn(
            SharedString::from(format!("nc-p-{p}")),
            p,
            d.parser == p,
            cx.listener(move |this, _, _, cx| {
                this.new_conn.parser = p.to_string();
                cx.notify();
            }),
        ));
    }

    body = body.child(parser_row).child(field_row(
        "note",
        "in-nc-note",
        &d.note,
        app.active_input == Some(InputField::NewConnNote),
        cx.listener(|this, _, _, cx| {
            this.active_input = Some(InputField::NewConnNote);
            cx.notify();
        }),
    ));

    let footer = div()
        .flex_shrink_0()
        .border_t_1()
        .border_color(theme::border())
        .px(px(12.0))
        .py(px(6.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(12.0))
                .child(
                    div()
                        .text_color(theme::fg_dim())
                        .child(format!("endpoint: {}.{} ({})", d.device_id, d.port_id, d.parser)),
                )
                .children(
                    app.new_conn_error
                        .clone()
                        .map(|err| div().text_color(theme::red()).child(err)),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(8.0))
                .child(tui_btn("nc-cancel", "[cancel]", false, cx.listener(|this, _, _, cx| {
                    this.show_new_conn = false;
                    this.active_input = None;
                    cx.notify();
                })))
                .child(tui_btn("nc-connect", "[connect]", true, cx.listener(|this, _, _, cx| {
                    this.connect_new_device(cx);
                }))),
        );

    div()
        .absolute()
        .inset_0()
        .bg(theme::bg_backdrop())
        .flex()
        .items_center()
        .justify_center()
        .p(px(16.0))
        .child(
            tui_pane(
                "modal-new-conn",
                "new connection",
                Some(
                    tui_btn("nc-close-x", "[Esc x]", false, cx.listener(|this, _, _, cx| {
                        this.show_new_conn = false;
                        this.active_input = None;
                        cx.notify();
                    }))
                    .into_any_element(),
                ),
                true,
                cx.listener(|_, _, _, _| {}),
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(body)
                    .child(footer),
            )
            .w(px(740.0))
            .h(px(580.0)),
        )
}

pub fn render_storage_modal(
    app: &ProbeBenchApp,
    cx: &mut Context<ProbeBenchApp>,
) -> impl IntoElement {
    let st = &app.rec_state;
    let ram_pct = (st.used_ram_mb as f64 / 256.0).clamp(0.0, 1.0);
    let disk_pct = (st.used_disk_gb / st.max_disk_gb.max(0.5)).clamp(0.0, 1.0);

    let mut seg_tbl = div()
        .id("st-seg-scroll")
        .border_1()
        .border_color(theme::border_sub())
        .h(px(170.0))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .child(
            div()
                .border_b_1()
                .border_color(theme::border())
                .py(px(4.0))
                .px(px(8.0))
                .text_color(theme::fg_dim())
                .flex()
                .flex_row()
                .child(div().flex_1().child("file"))
                .child(div().w(px(90.0)).child("mode"))
                .child(div().w(px(80.0)).child("rows"))
                .child(div().w(px(75.0)).child("size"))
                .child(div().w(px(80.0)).child("time"))
                .child(div().w(px(95.0)).child("act")),
        );

    for seg in &st.segments {
        let sel = app.selected_seg_id == seg.id;
        let sid = seg.id.clone();
        let sfile = seg.file.clone();
        let del_id = seg.id.clone();
        seg_tbl = seg_tbl.child(
            div()
                .id(SharedString::from(format!("seg-row-{sid}")))
                .py(px(2.0))
                .px(px(8.0))
                .cursor_pointer()
                .bg(if sel { theme::fg() } else { theme::bg() })
                .text_color(if sel { theme::bg() } else { theme::fg() })
                .font_weight(if sel {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .hover(|s| if sel { s } else { s.bg(theme::bg_hover()) })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.selected_seg_id = sid.clone();
                    cx.notify();
                }))
                .flex()
                .flex_row()
                .child(div().flex_1().child(seg.file.clone()))
                .child(
                    div()
                        .w(px(90.0))
                        .text_color(if sel { theme::bg() } else { theme::blue() })
                        .child(seg.mode.clone()),
                )
                .child(div().w(px(80.0)).child(seg.rows.clone()))
                .child(div().w(px(75.0)).child(seg.size.clone()))
                .child(
                    div()
                        .w(px(80.0))
                        .text_color(if sel { theme::fg_inv_sub() } else { theme::fg_dim() })
                        .child(seg.created.clone()),
                )
                .child(
                    div()
                        .w(px(95.0))
                        .flex()
                        .flex_row()
                        .gap(px(4.0))
                        .child(
                            div()
                                .id(SharedString::from(format!("seg-ld-{}", seg.id)))
                                .text_color(if sel { theme::bg() } else { theme::green() })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.storage_notice = Some(format!("preview: selected {sfile} (local UI only)"));
                                    cx.notify();
                                }))
                                .child("[load]"),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("seg-dl-{}", seg.id)))
                                .text_color(if sel { theme::bg() } else { theme::red() })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.rec_state.segments.retain(|x| x.id != del_id);
                                    this.storage_notice = Some(format!("preview: removed {del_id} from list (local UI only)"));
                                    cx.notify();
                                }))
                                .child("[del]"),
                        ),
                ),
        );
    }

    let mut mode_row = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .child(div().w(px(90.0)).text_color(theme::fg_dim()).child("rec_mode"));
    for m in ["ring", "continuous", "trigger"] {
        mode_row = mode_row.child(tui_btn(
            SharedString::from(format!("st-m-{m}")),
            m,
            st.mode == m,
            cx.listener(move |this, _, _, cx| {
                this.rec_state.mode = m.to_string();
                cx.notify();
            }),
        ));
    }

    let mut fmt_row = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .child(div().w(px(90.0)).text_color(theme::fg_dim()).child("format"));
    for f in ["spt", "parquet", "csv", "vcd"] {
        fmt_row = fmt_row.child(tui_btn(
            SharedString::from(format!("st-f-{f}")),
            format!(".{f}"),
            st.format == f,
            cx.listener(move |this, _, _, cx| {
                this.rec_state.format = f.to_string();
                cx.notify();
            }),
        ));
    }

    let body = div()
        .id("st-body-scroll")
        .flex_1()
        .overflow_y_scroll()
        .px(px(12.0))
        .pb(px(8.0))
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(
            div()
                .border_b_1()
                .border_color(theme::border_sub())
                .pb(px(8.0))
                .flex()
                .flex_row()
                .justify_between()
                .items_center()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(12.0))
                        .child(
                            div()
                                .text_color(if st.active { theme::red() } else { theme::fg_dim() })
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(if st.active { "● REC" } else { "○ IDLE" }),
                        )
                        .child(format!("mode={}", st.mode))
                        .child(div().text_color(theme::fg_dim()).child(format!("fmt=.{}", st.format))),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(6.0))
                        .child(tui_btn(
                            "st-tog-rec",
                            if st.active { "[stop rec]" } else { "[start rec]" },
                            st.active,
                            cx.listener(|this, _, _, cx| {
                                this.rec_state.active = !this.rec_state.active;
                                this.storage_notice = Some(if this.rec_state.active {
                                    "preview: recording indicator on (local UI only)".into()
                                } else {
                                    "preview: recording indicator off (local UI only)".into()
                                });
                                cx.notify();
                            }),
                        ))
                        .child(tui_btn("st-snap", "[snapshot now]", false, cx.listener(|this, _, _, cx| {
                            this.take_storage_snapshot(cx);
                        }))),
                ),
        )
        .child(
            div()
                .border_b_1()
                .border_color(theme::border_sub())
                .pb(px(8.0))
                .flex()
                .flex_row()
                .gap(px(20.0))
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .justify_between()
                                .text_color(theme::fg_dim())
                                .child("ram ring buffer")
                                .child(div().text_color(theme::fg()).child(format!("{} / 256 MB", st.used_ram_mb))),
                        )
                        .child(
                            div()
                                .text_color(theme::green())
                                .child(format!("[{}] {:.0}%", ascii_bar(ram_pct, 18), ram_pct * 100.0)),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .justify_between()
                                .text_color(theme::fg_dim())
                                .child("disk spool quota")
                                .child(div().text_color(theme::fg()).child(format!("{:.2} / {:.1} GB", st.used_disk_gb, st.max_disk_gb))),
                        )
                        .child(
                            div()
                                .text_color(theme::blue())
                                .child(format!("[{}] {:.0}%", ascii_bar(disk_pct, 18), disk_pct * 100.0)),
                        ),
                ),
        )
        .child(
            div()
                .border_b_1()
                .border_color(theme::border_sub())
                .pb(px(8.0))
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(mode_row)
                .child(fmt_row)
                .child(field_row("save_dir", "in-st-dir", &st.dir_path, app.active_input == Some(InputField::StorageDirPath), cx.listener(|this, _, _, cx| {
                    this.active_input = Some(InputField::StorageDirPath);
                    cx.notify();
                })))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(24.0))
                        .child(div().flex_1().child(tui_stepper(
                            "st-ram-min",
                            "ram_ring_min",
                            format!("{} m", st.ram_minutes),
                            false,
                            cx.listener(|this, _, _, cx| {
                                this.rec_state.ram_minutes = (this.rec_state.ram_minutes - 5).max(1);
                                cx.notify();
                            }),
                            cx.listener(|this, _, _, cx| {
                                this.rec_state.ram_minutes = (this.rec_state.ram_minutes + 5).min(60);
                                cx.notify();
                            }),
                        )))
                        .child(div().flex_1().child(tui_stepper(
                            "st-disk-gb",
                            "disk_quota",
                            format!("{:.1} GB", st.max_disk_gb),
                            false,
                            cx.listener(|this, _, _, cx| {
                                this.rec_state.max_disk_gb = (this.rec_state.max_disk_gb - 1.0).max(1.0);
                                cx.notify();
                            }),
                            cx.listener(|this, _, _, cx| {
                                this.rec_state.max_disk_gb = (this.rec_state.max_disk_gb + 1.0).min(64.0);
                                cx.notify();
                            }),
                        ))),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(16.0))
                        .child(tui_check("st-flush", st.auto_flush, "auto-flush on anomaly", cx.listener(|this, _, _, cx| {
                            this.rec_state.auto_flush = !this.rec_state.auto_flush;
                            cx.notify();
                        })))
                        .child(tui_check("st-zstd", st.compress_zstd, "zstd compression", cx.listener(|this, _, _, cx| {
                            this.rec_state.compress_zstd = !this.rec_state.compress_zstd;
                            cx.notify();
                        }))),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_between()
                        .text_color(theme::fg_dim())
                        .child(format!("saved sessions / segments ({})", st.segments.len()))
                        .child(st.dir_path.clone()),
                )
                .child(seg_tbl),
        );

    let footer = div()
        .flex_shrink_0()
        .border_t_1()
        .border_color(theme::border())
        .px(px(12.0))
        .py(px(6.0))
        .flex()
        .flex_row()
        .justify_between()
        .items_center()
        .text_color(theme::fg_dim())
        .child(format!(
            "disk free floor: 5.0 GB · active writer: {}",
            if st.active { "ok" } else { "paused" }
        ))
        .child(tui_btn("st-done", "[done]", true, cx.listener(|this, _, _, cx| {
            this.show_storage = false;
            this.active_input = None;
            cx.notify();
        })));

    div()
        .absolute()
        .inset_0()
        .bg(theme::bg_backdrop())
        .flex()
        .items_center()
        .justify_center()
        .p(px(16.0))
        .child(
            tui_pane(
                "modal-storage",
                "recording & storage",
                Some(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .children(app.storage_notice.clone().map(|n| div().text_color(theme::green()).child(n)))
                        .child(tui_btn("st-close-x", "[Esc x]", false, cx.listener(|this, _, _, cx| {
                            this.show_storage = false;
                            this.active_input = None;
                            cx.notify();
                        })))
                        .into_any_element(),
                ),
                true,
                cx.listener(|_, _, _, _| {}),
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(body)
                    .child(footer),
            )
            .w(px(780.0))
            .h(px(600.0)),
        )
}

fn field_row(
    label: &str,
    id: &'static str,
    val: &str,
    active: bool,
    on_act: impl Fn(&gpui::MouseDownEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> gpui::Div {
    div()
        .flex_1()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .child(div().w(px(90.0)).flex_shrink_0().text_color(theme::fg_dim()).child(label.to_string()))
        .child(tui_input(id, val, "", active, false, on_act))
}
