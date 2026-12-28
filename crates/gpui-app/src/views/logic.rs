use crate::app::{InputField, ProbeBenchApp};
use crate::plots::render_logic_plot;
use crate::theme;
use crate::tui::{tui_btn, tui_input, tui_pane};
use gpui::{
    div, px, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled,
};

pub fn render_logic(app: &ProbeBenchApp, cx: &mut Context<ProbeBenchApp>) -> impl IntoElement {
    let transitions = &app.snapshot.logic_transitions;
    let frames = &app.snapshot.protocol_frames;
    let cfg = &app.snapshot.logic_config;
    let sync_info = app.snapshot.observe.sync.first();

    let channels: Vec<(u8, String)> = app
        .snapshot
        .channel_map
        .iter()
        .map(|(&bit, name)| (bit, name.clone()))
        .collect();

    let (t_min, t_max) = if transitions.is_empty() {
        (0_i64, 1000_i64)
    } else {
        let mn = transitions[0].ts_ns;
        let mx = transitions.last().unwrap().ts_ns.max(mn + 1000);
        (mn, mx)
    };
    let visible_span = ((t_max - t_min) as f64) / (app.logic_zoom.max(1) as f64);

    let cursor_levels = app.logic_hover_time_ns.and_then(|ht| {
        if transitions.is_empty() {
            return None;
        }
        let mut mask = transitions[0].mask;
        for tr in transitions {
            if tr.ts_ns as f64 <= ht {
                mask = tr.mask;
            } else {
                break;
            }
        }
        let levels = channels
            .iter()
            .map(|(bit, name)| {
                let v = if *bit < 32 { (mask >> *bit) & 1 } else { 0 };
                format!("{name}={v}")
            })
            .collect::<Vec<_>>()
            .join(" ");
        Some(format!("t=+{:.2}us  {levels}", (ht - t_min as f64) / 1000.0))
    });

    let selected_frame = app
        .logic_selected_frame_id
        .and_then(|id| frames.iter().find(|f| f.id == id));

    let mut root = div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .overflow_hidden();

    if app.logic_show_import {
        let import_pane = tui_pane(
            "pane-logic-import",
            "import vcd / csv",
            Some(
                tui_btn(
                    "logic-imp-close",
                    "[x]",
                    false,
                    cx.listener(|this, _, _, cx| {
                        this.logic_show_import = false;
                        cx.notify();
                    }),
                )
                .into_any_element(),
            ),
            app.logic_focused == "import",
            cx.listener(|this, _, _, cx| {
                this.logic_focused = "import";
                cx.notify();
            }),
            div()
                .px(px(10.0))
                .pb(px(8.0))
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(tui_btn("imp-vcd", "vcd", app.logic_import_fmt == "vcd", cx.listener(|this, _, _, cx| {
                            this.logic_import_fmt = "vcd";
                            cx.notify();
                        })))
                        .child(tui_btn("imp-csv", "csv", app.logic_import_fmt == "csv", cx.listener(|this, _, _, cx| {
                            this.logic_import_fmt = "csv";
                            cx.notify();
                        })))
                        .child(div().text_color(theme::fg_dim()).child("map:"))
                        .child(tui_input(
                            "in-imp-ch",
                            &app.logic_import_channels,
                            "D0=SDA,D1=SCL",
                            app.active_input == Some(InputField::LogicImportChannels),
                            false,
                            cx.listener(|this, _, _, cx| {
                                this.active_input = Some(InputField::LogicImportChannels);
                                cx.notify();
                            }),
                        ))
                        .child(tui_btn("imp-decode", "[decode]", true, cx.listener(|this, _, _, cx| {
                            this.import_logic(cx);
                        }))),
                )
                .child(
                    div()
                        .h(px(90.0))
                        .overflow_hidden()
                        .child(tui_input(
                            "in-imp-txt",
                            &app.logic_import_text,
                            "paste VCD/CSV content",
                            app.active_input == Some(InputField::LogicImportText),
                            true,
                            cx.listener(|this, _, _, cx| {
                                this.active_input = Some(InputField::LogicImportText);
                                cx.notify();
                            }),
                        )),
                ),
        )
        .flex_shrink_0();
        root = root.child(import_pane);
    }

    // Pane 1: Timing Waveform
    let mut timing_right = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .child(
            div()
                .text_color(if sync_info.map(|s| s.mode == "sync_hw").unwrap_or(false) {
                    theme::green()
                } else {
                    theme::amber()
                })
                .child(if let Some(s) = sync_info.filter(|s| s.mode == "sync_hw") {
                    format!("sync_hw {:.1}us", s.residual_us)
                } else {
                    "asof_fallback".into()
                }),
        )
        .child(div().text_color(theme::fg_branch()).child("|"))
        .child("spi:");

    for m in 0..=3u8 {
        timing_right = timing_right.child(tui_btn(
            SharedString::from(format!("logic-spi-m{m}")),
            format!("m{m}"),
            app.logic_spi_mode == m,
            cx.listener(move |this, _, _, cx| {
                this.capture_logic(m, cx);
            }),
        ));
    }

    timing_right = timing_right
        .child(div().text_color(theme::fg_branch()).child("|"))
        .child(tui_btn("logic-z-dec", "[-]", false, cx.listener(|this, _, _, cx| {
            this.logic_zoom = (this.logic_zoom / 2).max(1);
            this.logic_hover_time_ns = None;
            cx.notify();
        })))
        .child(div().text_color(theme::fg()).child(format!("{}x", app.logic_zoom)))
        .child(tui_btn("logic-z-inc", "[+]", false, cx.listener(|this, _, _, cx| {
            this.logic_zoom = (this.logic_zoom * 2).min(16);
            this.logic_hover_time_ns = None;
            cx.notify();
        })))
        .child(div().text_color(theme::fg_branch()).child("|"))
        .child(tui_btn("logic-imp-tog", "[import]", app.logic_show_import, cx.listener(|this, _, _, cx| {
            this.logic_show_import = !this.logic_show_import;
            cx.notify();
        })))
        .child(tui_btn("logic-cap-btn", "[capture]", true, cx.listener(|this, _, _, cx| {
            let m = this.logic_spi_mode;
            this.capture_logic(m, cx);
        })));

    let status_text = if let Some(c) = cursor_levels {
        c
    } else if let Some(f) = selected_frame {
        format!(
            "mark #{} +{:.2}us  {}",
            f.id,
            (f.ts_ns - t_min) as f64 / 1000.0,
            f.summary
        )
    } else {
        format!("{} edges", transitions.len())
    };

    let cell = app.logic_bounds.clone();
    let wave_plot = render_logic_plot(
        channels,
        transitions.clone(),
        t_min,
        visible_span,
        selected_frame.map(|f| f.ts_ns),
        app.logic_hover_time_ns,
        cell.clone(),
        cx.listener(move |this, ev: &gpui::MouseMoveEvent, _, cx| {
            let b = cell.get();
            let w = f32::from(b.size.width).max(1.0);
            let frac = ((f32::from(ev.position.x) - f32::from(b.origin.x)) / w).clamp(0.0, 1.0);
            this.logic_hover_time_ns = Some(t_min as f64 + frac as f64 * visible_span);
            cx.notify();
        }),
    );

    let timing_pane = tui_pane(
        "pane-logic-wave",
        format!(
            "1 timing · {} {:.0}MHz",
            cfg.driver,
            cfg.sample_rate_hz / 1e6
        ),
        Some(timing_right.into_any_element()),
        app.logic_focused == "wave",
        cx.listener(|this, _, _, cx| {
            this.logic_focused = "wave";
            cx.notify();
        }),
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_shrink_0()
                    .px(px(10.0))
                    .pb(px(4.0))
                    .border_b_1()
                    .border_color(theme::border_grid())
                    .flex()
                    .flex_row()
                    .justify_between()
                    .child(div().text_color(theme::fg()).child(status_text))
                    .children(
                        app.logic_status_msg
                            .clone()
                            .map(|m| div().text_color(theme::green()).child(m)),
                    ),
            )
            .child(wave_plot),
    )
    .h(px(340.0))
    .flex_shrink_0();

    // Pane 2: Decoded Protocol Frames
    let mut frame_tbl = div()
        .id("logic-frames-scroll")
        .flex_1()
        .overflow_y_scroll()
        .px(px(10.0))
        .pb(px(6.0))
        .flex()
        .flex_col();

    if frames.is_empty() {
        frame_tbl = frame_tbl.child(div().py(px(6.0)).text_color(theme::fg_dim()).child("no decoded frames"));
    } else {
        frame_tbl = frame_tbl.child(
            div()
                .border_b_1()
                .border_color(theme::border())
                .py(px(4.0))
                .text_color(theme::fg_dim())
                .flex()
                .flex_row()
                .child(div().w(px(56.0)).whitespace_nowrap().child("#"))
                .child(div().w(px(156.0)).whitespace_nowrap().child("offset_us"))
                .child(div().w(px(64.0)).whitespace_nowrap().child("proto"))
                .child(div().flex_1().min_w_0().truncate().child("summary"))
                .child(div().w(px(150.0)).whitespace_nowrap().child("hex"))
                .child(div().w(px(80.0)).whitespace_nowrap().child("flags")),
        );
        for f in frames {
            let sel = app.logic_selected_frame_id == Some(f.id);
            let fid = f.id;
            let flags = if f.flags.is_empty() {
                "-".into()
            } else {
                f.flags.join(",")
            };
            frame_tbl = frame_tbl.child(
                div()
                    .id(SharedString::from(format!("lframe-{fid}")))
                    .py(px(2.0))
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
                        this.logic_selected_frame_id = if this.logic_selected_frame_id == Some(fid) {
                            None
                        } else {
                            Some(fid)
                        };
                        cx.notify();
                    }))
                    .flex()
                    .flex_row()
                    .child(
                        div()
                            .w(px(56.0))
                            .whitespace_nowrap()
                            .text_color(if sel { theme::fg_inv_sub() } else { theme::fg_dim() })
                            .child(fid.to_string()),
                    )
                    .child(
                        div()
                            .w(px(156.0))
                            .whitespace_nowrap()
                            .child(format!("+{:.2}", (f.ts_ns - t_min) as f64 / 1000.0)),
                    )
                    .child(
                        div()
                            .w(px(64.0))
                            .whitespace_nowrap()
                            .text_color(if sel { theme::bg() } else { theme::blue() })
                            .child(f.protocol.to_uppercase()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(f.summary.clone()),
                    )
                    .child(div().w(px(150.0)).whitespace_nowrap().child(f.bytes_hex.clone()))
                    .child(
                        div()
                            .w(px(80.0))
                            .whitespace_nowrap()
                            .text_color(if sel { theme::bg() } else { theme::amber() })
                            .child(flags),
                    ),
            );
        }
    }

    let frames_pane = tui_pane(
        "pane-logic-frames",
        "2 protocol frames",
        Some(div().child(format!("{} decoded", frames.len())).into_any_element()),
        app.logic_focused == "frames",
        cx.listener(|this, _, _, cx| {
            this.logic_focused = "frames";
            cx.notify();
        }),
        frame_tbl,
    )
    .flex_1();

    root.child(timing_pane).child(frames_pane)
}
