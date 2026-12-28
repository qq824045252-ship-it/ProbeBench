use crate::app::{InputField, ProbeBenchApp};
use crate::model::{BinaryField, JfChannel};
use crate::theme;
use crate::tui::{tui_btn, tui_check, tui_input, tui_pane};
use gpui::{
    div, px, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled,
};

const PARSER_TYPES: [&str; 7] = [
    "vofa_justfloat",
    "vofa_firewater",
    "binary_struct",
    "regex",
    "raw_text",
    "csv",
    "logic_proto",
];

fn sample_raw(parser: &str, is_hex: bool) -> &'static [&'static str] {
    match (parser, is_hex) {
        ("vofa_justfloat", true) => &[
            "00 00 80 3F  D7 A3 B8 3E  00 00 80 7F",
            "9A 99 79 3F  EC 51 B8 3E  00 00 80 7F",
            "33 33 73 3F  0A D7 A3 3E  00 00 80 7F",
            "66 66 66 3F  8F C2 95 3E  00 00 80 7F",
        ],
        ("vofa_justfloat", false) => &[
            "<f32: 1.0000> <f32: 0.3606> [TAIL 00 00 80 7F]",
            "<f32: 0.9750> <f32: 0.3600> [TAIL 00 00 80 7F]",
            "<f32: 0.9500> <f32: 0.3200> [TAIL 00 00 80 7F]",
            "<f32: 0.9000> <f32: 0.2925> [TAIL 00 00 80 7F]",
        ],
        ("vofa_firewater", true) => &[
            "76 62 75 73 3A 33 2E 32 39 38 2C 2D 35 34 0A",
            "76 62 75 73 3A 33 2E 33 30 34 2C 2D 35 33 0A",
            "76 62 75 73 3A 33 2E 33 31 32 2C 2D 35 35 0A",
        ],
        ("vofa_firewater", false) => &[
            "vbus:3.298,-54.0,0.012\\n",
            "vbus:3.304,-53.5,0.014\\n",
            "vbus:3.312,-55.0,0.011\\n",
        ],
        ("binary_struct", true) => &[
            "AA 55 01 00  00 00 80 3F  CD CC 4C 3E  4B 91",
            "AA 55 02 00  00 00 78 3F  9A 99 49 3E  1F 04",
            "AA 55 03 00  00 00 70 3F  66 66 46 3E  8C 22",
        ],
        ("binary_struct", false) => &[
            "[HDR AA55] seq=1 adc=1.0000 curr=0.2000 crc=OK",
            "[HDR AA55] seq=2 adc=0.9688 curr=0.1969 crc=OK",
            "[HDR AA55] seq=3 adc=0.9375 curr=0.1938 crc=OK",
        ],
        ("regex", true) => &["5B 30 30 3A 30 30 2E 32 31 38 5D 20 40 53 59 4E 43 ..."],
        ("regex", false) => &[
            "[00:00.218] @SYNC seq=101 us=218400",
            "[00:00.420] @SYNC seq=102 us=420012",
            "[00:00.620] @SYNC seq=103 us=620008",
        ],
        ("csv", true) => &["30 2E 30 30 30 31 2C 30 2E 39 38 32 2C 30 2E 34 31 0A"],
        ("csv", false) => &[
            "ts_ms,g_adc_raw,g_curr_q",
            "0.100,0.9821,0.4120",
            "0.200,0.9640,0.4095",
        ],
        ("logic_proto", true) => &[
            "D0:0 D1:↑ D2:0x38 D3:0x00",
            "D0:0 D1:↑ D2:0x00 D3:0x7F",
            "D0:0 D1:↑ D2:0x00 D3:0xA4",
        ],
        ("logic_proto", false) => &[
            "CS=0 SCLK=rise MOSI=0x38 MISO=0x00",
            "CS=0 SCLK=rise MOSI=0x00 MISO=0x7F",
            "CS=0 SCLK=rise MOSI=0x00 MISO=0xA4",
        ],
        (_, true) => &["62 6F 6F 74 3A 20 53 54 4D 33 32 4C 34 33 31 ..."],
        (_, false) => &[
            "[00:00.104] boot: STM32L431RCTx 80MHz SYSCLK OK",
            "[00:00.420] ad7789: SPI3 Mode 3 DRDY=10kHz VREF=2.500V",
            "[00:01.410] vofa_watch: streaming g_adc_raw, g_curr_q",
        ],
    }
}

fn parsed_rows(parser: &str) -> &'static [(&'static str, &'static str, &'static str, &'static str)] {
    match parser {
        "vofa_justfloat" => &[
            ("+0.10ms", "g_adc_raw", "1.0000 V", "ok"),
            ("+0.10ms", "g_curr_q", "0.3606 A", "ok"),
            ("+0.20ms", "g_adc_raw", "0.9750 V", "ok"),
            ("+0.20ms", "g_curr_q", "0.3600 A", "ok"),
        ],
        "vofa_firewater" => &[
            ("+1.00ms", "vbus_v", "3.298 V", "ok"),
            ("+1.00ms", "rssi_dbm", "-54.0 dBm", "ok"),
            ("+2.00ms", "vbus_v", "3.304 V", "ok"),
        ],
        "binary_struct" => &[
            ("+0.00ms", "seq", "1 #", "crc16_ok"),
            ("+0.00ms", "adc_raw", "1.0000 V", "crc16_ok"),
            ("+0.00ms", "curr_q", "0.2000 A", "crc16_ok"),
        ],
        "regex" => &[
            ("00:00.218", "sync.seq", "101 #", "matched"),
            ("00:00.218", "sync.mcu_us", "218400 us", "matched"),
            ("00:00.420", "sync.seq", "102 #", "matched"),
        ],
        "csv" => &[
            ("0.100ms", "g_adc_raw", "0.9821 V", "ok"),
            ("0.100ms", "g_curr_q", "0.4120 A", "ok"),
            ("0.200ms", "g_adc_raw", "0.9640 V", "ok"),
        ],
        "logic_proto" => &[
            ("+4.00us", "spi.mosi/miso", "0x38 / 0x00 m3", "ok"),
            ("+12.8us", "spi.mosi/miso", "0x00 / 0x7F m3", "ok"),
            ("+21.6us", "spi.mosi/miso", "0x00 / 0xA4 m3", "ok"),
        ],
        _ => &[
            ("00:00.104", "log.line", "boot: STM32L431RCTx 80MHz OK", "line"),
            ("00:00.420", "log.line", "ad7789: SPI3 Mode 3 DRDY=10kHz", "line"),
            ("00:01.410", "log.line", "vofa_watch: streaming 10kHz", "folded"),
        ],
    }
}

pub fn render_parser(app: &ProbeBenchApp, cx: &mut Context<ProbeBenchApp>) -> impl IntoElement {
    let active_pipe = app
        .pipelines
        .iter()
        .find(|p| p.endpoint == app.selected_ep)
        .or_else(|| app.pipelines.first());
    let active_ep = active_pipe.map(|p| p.endpoint.clone()).unwrap_or_else(|| "-".into());
    let active_kind = active_pipe
        .map(|p| p.parser.as_str())
        .unwrap_or("raw_text")
        .to_string();

    // Pane 1: Pipelines
    let mut pipe_list = div()
        .id("parser-pipe-scroll")
        .flex_1()
        .overflow_y_scroll()
        .px(px(8.0))
        .pb(px(8.0))
        .flex()
        .flex_col()
        .gap(px(4.0));

    for p in &app.pipelines {
        let sel = p.endpoint == active_ep;
        let ep = p.endpoint.clone();
        let ep_tog = p.endpoint.clone();
        pipe_list = pipe_list.child(
            div()
                .id(SharedString::from(format!("pipe-{ep}")))
                .px(px(6.0))
                .py(px(4.0))
                .cursor_pointer()
                .border_b_1()
                .border_color(theme::border_row())
                .bg(if sel { theme::fg() } else { theme::bg() })
                .text_color(if sel { theme::bg() } else { theme::fg() })
                .font_weight(if sel {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .hover(|s| if sel { s } else { s.bg(theme::bg_hover()) })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.selected_ep = ep.clone();
                    this.parser_saved_notice = None;
                    cx.notify();
                }))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(format!("{} {}", if sel { ">" } else { " " }, p.endpoint))
                        .child(
                            div()
                                .id(SharedString::from(format!("pipe-en-{ep_tog}")))
                                .text_color(if sel {
                                    theme::bg()
                                } else if p.enabled {
                                    theme::green()
                                } else {
                                    theme::fg_dim()
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(item) = this.pipelines.iter_mut().find(|x| x.endpoint == ep_tog) {
                                        item.enabled = !item.enabled;
                                    }
                                    cx.notify();
                                }))
                                .child(if p.enabled { "[on]" } else { "[off]" }),
                        ),
                )
                .child(
                    div()
                        .pl(px(12.0))
                        .flex()
                        .flex_row()
                        .justify_between()
                        .font_weight(FontWeight::NORMAL)
                        .text_color(if sel { theme::fg_inv_sub() } else { theme::fg_dim() })
                        .child(format!("-> {}", p.parser))
                        .child(p.rate_label.clone()),
                ),
        );
    }

    let left_pane = tui_pane(
        "pane-parser-list",
        "1 pipelines",
        Some(div().child(format!("{} bound", app.pipelines.len())).into_any_element()),
        app.parser_focused == "list",
        cx.listener(|this, _, _, cx| {
            this.parser_focused = "list";
            cx.notify();
        }),
        pipe_list,
    )
    .w(px(320.0))
    .flex_shrink_0();

    // Pane 2: Parser Rule Editor
    let mut type_bar = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(4.0))
        .border_b_1()
        .border_color(theme::border_sub())
        .pb(px(8.0))
        .child(div().text_color(theme::fg_dim()).mr(px(4.0)).child("type:"));

    for t in PARSER_TYPES {
        let ep_upd = active_ep.clone();
        type_bar = type_bar.child(tui_btn(
            SharedString::from(format!("ptype-{t}")),
            t,
            active_kind == t,
            cx.listener(move |this, _, _, cx| {
                if let Some(p) = this.pipelines.iter_mut().find(|x| x.endpoint == ep_upd) {
                    p.parser = t.to_string();
                }
                this.parser_saved_notice = None;
                cx.notify();
            }),
        ));
    }

    let dynamic_body = match active_kind.as_str() {
        "vofa_justfloat" => {
            let mut tbl = div().flex().flex_col();
            tbl = tbl.child(
                div()
                    .border_b_1()
                    .border_color(theme::border())
                    .py(px(2.0))
                    .text_color(theme::fg_dim())
                    .flex()
                    .flex_row()
                    .child(div().w(px(80.0)).child("idx"))
                    .child(div().w(px(160.0)).child("channel_id"))
                    .child(div().w(px(80.0)).child("type"))
                    .child(div().flex_1().child("unit")),
            );
            for ch in &app.jf_channels {
                tbl = tbl.child(
                    div()
                        .border_b_1()
                        .border_color(theme::border_row())
                        .py(px(2.0))
                        .flex()
                        .flex_row()
                        .child(div().w(px(80.0)).text_color(theme::fg_dim()).child(format!("f32[{}]", ch.idx)))
                        .child(div().w(px(160.0)).text_color(theme::fg()).child(ch.name.clone()))
                        .child(div().w(px(80.0)).text_color(theme::blue()).child(ch.ty.clone()))
                        .child(div().flex_1().text_color(theme::fg_muted()).child(ch.unit.clone())),
                );
            }
            div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap(px(16.0))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.0))
                                .child(div().text_color(theme::fg_dim()).child("frame_tail"))
                                .child(div().w(px(140.0)).child(tui_input(
                                    "in-parser-tail",
                                    &app.tail_bytes,
                                    "00 00 80 7F",
                                    app.active_input == Some(InputField::ParserTail),
                                    false,
                                    cx.listener(|this, _, _, cx| {
                                        this.active_input = Some(InputField::ParserTail);
                                        cx.notify();
                                    }),
                                ))),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(4.0))
                                .child(div().text_color(theme::fg_dim()).child("endian:"))
                                .child(tui_btn("end-le", "le", app.endian == "little", cx.listener(|this, _, _, cx| {
                                    this.endian = "little";
                                    cx.notify();
                                })))
                                .child(tui_btn("end-be", "be", app.endian == "big", cx.listener(|this, _, _, cx| {
                                    this.endian = "big";
                                    cx.notify();
                                }))),
                        )
                        .child(tui_btn("jf-add-ch", "[+ch]", false, cx.listener(|this, _, _, cx| {
                            let idx = this.jf_channels.len();
                            this.jf_channels.push(JfChannel {
                                idx,
                                name: format!("ch_{idx}"),
                                ty: "f32".into(),
                                unit: "V".into(),
                            });
                            cx.notify();
                        }))),
                )
                .child(tbl)
                .into_any_element()
        }
        "vofa_firewater" => div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(16.0))
                    .child(labeled_input(
                        "prefix",
                        "in-fw-prefix",
                        &app.fw_prefix,
                        app.active_input == Some(InputField::ParserFwPrefix),
                        cx.listener(|this, _, _, cx| {
                            this.active_input = Some(InputField::ParserFwPrefix);
                            cx.notify();
                        }),
                    ))
                    .child(labeled_input(
                        "delimiter",
                        "in-fw-sep",
                        &app.fw_sep,
                        app.active_input == Some(InputField::ParserFwSep),
                        cx.listener(|this, _, _, cx| {
                            this.active_input = Some(InputField::ParserFwSep);
                            cx.notify();
                        }),
                    )),
            )
            .child(labeled_input(
                "columns",
                "in-fw-fields",
                &app.fw_fields,
                app.active_input == Some(InputField::ParserFwFields),
                cx.listener(|this, _, _, cx| {
                    this.active_input = Some(InputField::ParserFwFields);
                    cx.notify();
                }),
            ))
            .into_any_element(),
        "binary_struct" => {
            let mut tbl = div().flex().flex_col();
            tbl = tbl.child(
                div()
                    .border_b_1()
                    .border_color(theme::border())
                    .py(px(2.0))
                    .text_color(theme::fg_dim())
                    .flex()
                    .flex_row()
                    .child(div().w(px(70.0)).child("offset"))
                    .child(div().w(px(55.0)).child("len"))
                    .child(div().w(px(130.0)).child("name"))
                    .child(div().w(px(70.0)).child("type"))
                    .child(div().flex_1().child("scale")),
            );
            for f in &app.bin_fields {
                tbl = tbl.child(
                    div()
                        .border_b_1()
                        .border_color(theme::border_row())
                        .py(px(2.0))
                        .flex()
                        .flex_row()
                        .child(div().w(px(70.0)).text_color(theme::fg_dim()).child(format!("+{}B", f.offset)))
                        .child(div().w(px(55.0)).text_color(theme::fg_dim()).child(format!("{}B", f.len)))
                        .child(div().w(px(130.0)).text_color(theme::fg()).child(f.name.clone()))
                        .child(div().w(px(70.0)).text_color(theme::blue()).child(f.ty.clone()))
                        .child(div().flex_1().text_color(theme::fg_muted()).child(format!("x{}", f.scale))),
                );
            }
            div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap(px(14.0))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.0))
                                .child(div().text_color(theme::fg_dim()).child("sync_hdr"))
                                .child(div().w(px(96.0)).child(tui_input(
                                    "in-bin-hdr",
                                    &app.bin_header,
                                    "AA 55",
                                    app.active_input == Some(InputField::ParserBinHeader),
                                    false,
                                    cx.listener(|this, _, _, cx| {
                                        this.active_input = Some(InputField::ParserBinHeader);
                                        cx.notify();
                                    }),
                                ))),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(4.0))
                                .child(div().text_color(theme::fg_dim()).child("check:"))
                                .child(tui_btn("chk-none", "none", app.bin_checksum == "none", cx.listener(|this, _, _, cx| {
                                    this.bin_checksum = "none";
                                    cx.notify();
                                })))
                                .child(tui_btn("chk-sum8", "sum8", app.bin_checksum == "sum8", cx.listener(|this, _, _, cx| {
                                    this.bin_checksum = "sum8";
                                    cx.notify();
                                })))
                                .child(tui_btn("chk-crc16", "crc16", app.bin_checksum == "crc16", cx.listener(|this, _, _, cx| {
                                    this.bin_checksum = "crc16";
                                    cx.notify();
                                }))),
                        )
                        .child(tui_btn("bin-add-f", "[+field]", false, cx.listener(|this, _, _, cx| {
                            let next_off = this.bin_fields.last().map(|f| f.offset + f.len).unwrap_or(2);
                            let idx = this.bin_fields.len();
                            this.bin_fields.push(BinaryField {
                                offset: next_off,
                                len: 2,
                                name: format!("field_{idx}"),
                                ty: "u16".into(),
                                scale: "1.0".into(),
                            });
                            cx.notify();
                        }))),
                )
                .child(tbl)
                .into_any_element()
        }
        "regex" => div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(labeled_input(
                "pattern",
                "in-rx-pat",
                &app.regex_pattern,
                app.active_input == Some(InputField::ParserRegexPattern),
                cx.listener(|this, _, _, cx| {
                    this.active_input = Some(InputField::ParserRegexPattern);
                    cx.notify();
                }),
            ))
            .child(labeled_input(
                "groups",
                "in-rx-grp",
                &app.regex_groups,
                app.active_input == Some(InputField::ParserRegexGroups),
                cx.listener(|this, _, _, cx| {
                    this.active_input = Some(InputField::ParserRegexGroups);
                    cx.notify();
                }),
            ))
            .into_any_element(),
        "csv" => div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(16.0))
            .child(
                div()
                    .w(px(140.0))
                    .child(labeled_input(
                        "separator",
                        "in-csv-sep",
                        &app.csv_sep,
                        app.active_input == Some(InputField::ParserCsvSep),
                        cx.listener(|this, _, _, cx| {
                            this.active_input = Some(InputField::ParserCsvSep);
                            cx.notify();
                        }),
                    )),
            )
            .child(tui_check(
                "chk-csv-hdr",
                app.csv_has_header,
                "first-row-header",
                cx.listener(|this, _, _, cx| {
                    this.csv_has_header = !this.csv_has_header;
                    cx.notify();
                }),
            ))
            .into_any_element(),
        "logic_proto" => {
            let mut dec_row = div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(div().w(px(80.0)).text_color(theme::fg_dim()).child("decoder"))
                .child(tui_btn("lp-spi", "spi", app.logic_proto == "spi", cx.listener(|this, _, _, cx| {
                    this.logic_proto = "spi";
                    cx.notify();
                })))
                .child(tui_btn("lp-i2c", "i2c", app.logic_proto == "i2c", cx.listener(|this, _, _, cx| {
                    this.logic_proto = "i2c";
                    cx.notify();
                })))
                .child(tui_btn("lp-uart", "uart", app.logic_proto == "uart", cx.listener(|this, _, _, cx| {
                    this.logic_proto = "uart";
                    cx.notify();
                })));
            if app.logic_proto == "spi" {
                dec_row = dec_row.child(div().text_color(theme::fg_branch()).child("|"));
                for m in 0..=3u8 {
                    dec_row = dec_row.child(tui_btn(
                        SharedString::from(format!("lp-m{m}")),
                        format!("m{m}"),
                        app.logic_mode == m,
                        cx.listener(move |this, _, _, cx| {
                            this.logic_mode = m;
                            cx.notify();
                        }),
                    ));
                }
            }
            div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(dec_row)
                .child(labeled_input(
                    "pin_map",
                    "in-lp-map",
                    &app.logic_map,
                    app.active_input == Some(InputField::ParserLogicMap),
                    cx.listener(|this, _, _, cx| {
                        this.active_input = Some(InputField::ParserLogicMap);
                        cx.notify();
                    }),
                ))
                .into_any_element()
        }
        _ => div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(div().w(px(80.0)).text_color(theme::fg_dim()).child("framing"))
                    .child(tui_btn("rf-line", "line", app.raw_framing == "line", cx.listener(|this, _, _, cx| {
                        this.raw_framing = "line";
                        cx.notify();
                    })))
                    .child(tui_btn("rf-idle", "idle_20ms", app.raw_framing == "idle_20ms", cx.listener(|this, _, _, cx| {
                        this.raw_framing = "idle_20ms";
                        cx.notify();
                    })))
                    .child(tui_btn("rf-fixed", "fixed", app.raw_framing == "fixed", cx.listener(|this, _, _, cx| {
                        this.raw_framing = "fixed";
                        cx.notify();
                    }))),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(16.0))
                    .child(tui_check("chk-ansi", app.strip_ansi, "strip-ansi", cx.listener(|this, _, _, cx| {
                        this.strip_ansi = !this.strip_ansi;
                        cx.notify();
                    })))
                    .child(tui_check("chk-dupes", app.fold_dupes, "fold-duplicates", cx.listener(|this, _, _, cx| {
                        this.fold_dupes = !this.fold_dupes;
                        cx.notify();
                    }))),
            )
            .into_any_element(),
    };

    let apply_ep = active_ep.clone();
    let apply_kind = active_kind.clone();
    let cfg_pane = tui_pane(
        "pane-parser-cfg",
        format!("2 parser rule · {active_ep}"),
        Some(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .children(app.parser_saved_notice.clone().map(|n| div().text_color(theme::green()).child(n)))
                .child(tui_btn(
                    "parser-apply-btn",
                    "[apply rule]",
                    true,
                    cx.listener(move |this, _, _, cx| {
                        this.parser_saved_notice = Some(format!("local preview: {apply_kind} -> {apply_ep} (edit workspace.toml in 6:config to persist)"));
                        cx.notify();
                    }),
                ))
                .into_any_element(),
        ),
        app.parser_focused == "cfg",
        cx.listener(|this, _, _, cx| {
            this.parser_focused = "cfg";
            cx.notify();
        }),
        div()
            .id("parser-cfg-scroll")
            .flex_1()
            .overflow_y_scroll()
            .px(px(10.0))
            .pb(px(8.0))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(type_bar)
            .child(dynamic_body),
    )
    .h(px(330.0))
    .flex_shrink_0();

    // Pane 3: Split Raw Input -> Parsed Output Preview
    let raw_lines = sample_raw(&active_kind, app.raw_view == "hex");
    let mut raw_col = div()
        .id("parser-raw-scroll")
        .w(px(460.0))
        .flex_shrink_0()
        .border_r_1()
        .border_color(theme::border_sub())
        .px(px(10.0))
        .pb(px(8.0))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .child(
            div()
                .text_color(theme::fg_dim())
                .border_b_1()
                .border_color(theme::border_grid())
                .pb(px(2.0))
                .mb(px(4.0))
                .child(format!("raw input ({})", app.raw_view)),
        );
    for (i, line) in raw_lines.iter().enumerate() {
        raw_col = raw_col.child(
            div()
                .flex()
                .flex_row()
                .gap(px(8.0))
                .py(px(2.0))
                .text_color(theme::fg_sub())
                .hover(|s| s.bg(theme::bg_hover()))
                .child(div().w(px(18.0)).text_color(theme::fg_faint()).child(format!("{}", i + 1)))
                .child((*line).to_string()),
        );
    }

    let mut out_col = div()
        .id("parser-out-scroll")
        .flex_1()
        .min_w_0()
        .px(px(10.0))
        .pb(px(8.0))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .child(
            div()
                .text_color(theme::fg_dim())
                .border_b_1()
                .border_color(theme::border_grid())
                .pb(px(2.0))
                .mb(px(4.0))
                .child(format!("parsed output ({active_kind})")),
        )
        .child(
            div()
                .border_b_1()
                .border_color(theme::border_grid())
                .py(px(2.0))
                .text_color(theme::fg_dim())
                .flex()
                .flex_row()
                .child(div().w(px(88.0)).child("ts"))
                .child(div().w(px(130.0)).child("field"))
                .child(div().flex_1().child("value"))
                .child(div().w(px(76.0)).child("status")),
        );
    for (ts, field, val, st) in parsed_rows(&active_kind) {
        out_col = out_col.child(
            div()
                .py(px(2.0))
                .hover(|s| s.bg(theme::bg_hover()))
                .flex()
                .flex_row()
                .child(div().w(px(88.0)).text_color(theme::fg_dim()).child((*ts).to_string()))
                .child(div().w(px(130.0)).text_color(theme::blue()).child((*field).to_string()))
                .child(div().flex_1().text_color(theme::fg_bright()).child((*val).to_string()))
                .child(div().w(px(76.0)).text_color(theme::green()).child((*st).to_string())),
        );
    }

    let preview_pane = tui_pane(
        "pane-parser-prev",
        "3 decode preview · raw -> fields",
        Some(
            div()
                .flex()
                .flex_row()
                .gap(px(4.0))
                .child(tui_btn("raw-hex", "hex", app.raw_view == "hex", cx.listener(|this, _, _, cx| {
                    this.raw_view = "hex";
                    cx.notify();
                })))
                .child(tui_btn("raw-ascii", "ascii", app.raw_view == "ascii", cx.listener(|this, _, _, cx| {
                    this.raw_view = "ascii";
                    cx.notify();
                })))
                .into_any_element(),
        ),
        app.parser_focused == "preview",
        cx.listener(|this, _, _, cx| {
            this.parser_focused = "preview";
            cx.notify();
        }),
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_row()
            .overflow_hidden()
            .child(raw_col)
            .child(out_col),
    )
    .flex_1();

    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_row()
        .gap(px(12.0))
        .overflow_hidden()
        .child(left_pane)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .flex()
                .flex_col()
                .gap(px(12.0))
                .overflow_hidden()
                .child(cfg_pane)
                .child(preview_pane),
        )
}

fn labeled_input(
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
        .child(div().w(px(80.0)).flex_shrink_0().text_color(theme::fg_dim()).child(label.to_string()))
        .child(tui_input(id, val, "", active, false, on_act))
}
