use crate::app::ProbeBenchApp;
use crate::plots::render_psd_plot;
use crate::theme;
use crate::tui::{tui_btn, tui_check, tui_pane, tui_stepper};
use gpui::{
    div, px, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled,
};

pub fn render_spectrum(app: &ProbeBenchApp, cx: &mut Context<ProbeBenchApp>) -> impl IntoElement {
    let report = &app.snapshot.spectrum;
    let sim = app.snapshot.signal_config;
    let channels = app.spectrum_channels();
    let cur_ch = channels
        .get(app.spec_chan_idx)
        .or_else(|| channels.first())
        .map(|(_, ch, _)| ch.as_str())
        .unwrap_or("none");

    // Pane 1: Channels
    let mut ch_list = div().px(px(8.0)).pb(px(6.0)).flex().flex_col().gap(px(2.0));
    if channels.is_empty() {
        ch_list = ch_list.child(
            div()
                .py(px(4.0))
                .text_color(theme::fg_dim())
                .child("no active analog channels"),
        );
    }
    for (idx, (_, ch, rate)) in channels.iter().enumerate() {
        let active = idx == app.spec_chan_idx;
        let rate_str = rate.clone();
        ch_list = ch_list.child(
            div()
                .id(SharedString::from(format!("spec-ch-{idx}")))
                .px(px(6.0))
                .py(px(2.0))
                .cursor_pointer()
                .flex()
                .flex_row()
                .justify_between()
                .bg(if active { theme::fg() } else { theme::bg() })
                .text_color(if active { theme::bg() } else { theme::fg() })
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .hover(|s| if active { s } else { s.bg(theme::bg_hover_alt()) })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.spec_chan_idx = idx;
                    this.spec_hover_idx = None;
                    this.run_spectrum(cx);
                }))
                .child(format!("{} {ch}", if active { ">" } else { " " }))
                .child(
                    div()
                        .text_color(if active {
                            theme::fg_inv_sub()
                        } else {
                            theme::fg_dim()
                        })
                        .child(rate_str),
                ),
        );
    }

    let ch_pane = tui_pane(
        "pane-spec-ch",
        "1 channels",
        None,
        app.spec_focused == "ch",
        cx.listener(|this, _, _, cx| {
            this.spec_focused = "ch";
            cx.notify();
        }),
        ch_list,
    )
    .flex_shrink_0();

    // Pane 2: Biquad
    let mut flt_row = div().flex().flex_row().gap(px(4.0));
    for (id, label) in [
        ("none", "off"),
        ("lowpass", "lp"),
        ("highpass", "hp"),
        ("bandpass", "bp"),
    ] {
        flt_row = flt_row.child(tui_btn(
            SharedString::from(format!("spec-flt-{id}")),
            label,
            app.spec_filter_kind == id,
            cx.listener(move |this, _, _, cx| {
                this.spec_filter_kind = id.to_string();
                this.run_spectrum(cx);
            }),
        ));
    }

    let max_cutoff = (report.fs_hz / 2.0 - 50.0).max(100.0);
    let mut flt_body = div()
        .px(px(10.0))
        .pb(px(8.0))
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(flt_row);

    if app.spec_filter_kind != "none" {
        flt_body = flt_body
            .child(tui_stepper(
                "spec-cutoff",
                "cutoff",
                format!("{:.0} Hz", app.spec_cutoff_hz),
                false,
                cx.listener(|this, _, _, cx| {
                    this.spec_cutoff_hz = (this.spec_cutoff_hz - 100.0).max(50.0);
                    this.run_spectrum(cx);
                }),
                cx.listener(move |this, _, _, cx| {
                    this.spec_cutoff_hz = (this.spec_cutoff_hz + 100.0).min(max_cutoff);
                    this.run_spectrum(cx);
                }),
            ))
            .child(tui_stepper(
                "spec-q",
                "Q",
                format!("{:.2}", app.spec_q),
                false,
                cx.listener(|this, _, _, cx| {
                    this.spec_q = (this.spec_q - 0.1).max(0.2);
                    this.run_spectrum(cx);
                }),
                cx.listener(|this, _, _, cx| {
                    this.spec_q = (this.spec_q + 0.1).min(10.0);
                    this.run_spectrum(cx);
                }),
            ));
    }

    flt_body = flt_body
        .child(tui_stepper(
            "spec-topn",
            "top_n",
            format!("{}", app.spec_top_n),
            false,
            cx.listener(|this, _, _, cx| {
                this.spec_top_n = this.spec_top_n.saturating_sub(1).max(1);
                this.run_spectrum(cx);
            }),
            cx.listener(|this, _, _, cx| {
                this.spec_top_n = (this.spec_top_n + 1).min(15);
                this.run_spectrum(cx);
            }),
        ))
        .children(
            app.spec_error
                .clone()
                .map(|e| div().text_color(theme::red()).child(e)),
        );

    let flt_pane = tui_pane(
        "pane-spec-flt",
        "2 biquad",
        Some(
            tui_btn(
                "spec-run-fft",
                if app.spec_loading { "..." } else { "[fft]" },
                true,
                cx.listener(|this, _, _, cx| {
                    this.run_spectrum(cx);
                }),
            )
            .into_any_element(),
        ),
        app.spec_focused == "flt",
        cx.listener(|this, _, _, cx| {
            this.spec_focused = "flt";
            cx.notify();
        }),
        flt_body,
    )
    .flex_shrink_0();

    // Pane 3: Stimulus
    let mut sim_body = div()
        .px(px(10.0))
        .pb(px(8.0))
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(tui_stepper(
            "sim-f0",
            "f0",
            format!("{:.0} Hz", sim.fundamental_hz),
            false,
            cx.listener(|this, _, _, cx| {
                let mut next = this.snapshot.signal_config;
                next.fundamental_hz = (next.fundamental_hz - 100.0).max(200.0);
                this.apply_signal_sim(next, cx);
            }),
            cx.listener(|this, _, _, cx| {
                let mut next = this.snapshot.signal_config;
                next.fundamental_hz = (next.fundamental_hz + 100.0).min(2500.0);
                this.apply_signal_sim(next, cx);
            }),
        ))
        .child(tui_stepper(
            "sim-h2",
            "H2",
            format!("{:.0} dBc", sim.harmonic2_db),
            false,
            cx.listener(|this, _, _, cx| {
                let mut next = this.snapshot.signal_config;
                next.harmonic2_db = (next.harmonic2_db - 4.0).max(-80.0);
                this.apply_signal_sim(next, cx);
            }),
            cx.listener(|this, _, _, cx| {
                let mut next = this.snapshot.signal_config;
                next.harmonic2_db = (next.harmonic2_db + 4.0).min(-12.0);
                this.apply_signal_sim(next, cx);
            }),
        ))
        .child(tui_stepper(
            "sim-jit",
            "jit_p95",
            format!("{:.1} us", sim.jitter_p95_us),
            sim.jitter_p95_us > 50.0,
            cx.listener(|this, _, _, cx| {
                let mut next = this.snapshot.signal_config;
                next.jitter_p95_us = (next.jitter_p95_us - 10.0).max(2.0);
                this.apply_signal_sim(next, cx);
            }),
            cx.listener(|this, _, _, cx| {
                let mut next = this.snapshot.signal_config;
                next.jitter_p95_us = (next.jitter_p95_us + 10.0).min(120.0);
                this.apply_signal_sim(next, cx);
            }),
        ))
        .child(div().pt(px(4.0)).child(tui_check(
            "sim-uniform",
            sim.is_uniform,
            "uniform_hw_ts",
            cx.listener(|this, _, _, cx| {
                let mut next = this.snapshot.signal_config;
                next.is_uniform = !next.is_uniform;
                this.apply_signal_sim(next, cx);
            }),
        )));

    if !report.quality.warnings.is_empty() {
        let mut warn_box = div()
            .pt(px(8.0))
            .border_t_1()
            .border_color(theme::border_sub())
            .flex()
            .flex_col()
            .gap(px(4.0))
            .text_color(theme::amber());
        for w in &report.quality.warnings {
            warn_box = warn_box.child(format!("! {}", w.reason_code));
        }
        sim_body = sim_body.child(warn_box);
    }

    let sim_pane = tui_pane(
        "pane-spec-sim",
        "3 stimulus",
        Some(
            div()
                .child(if channels.is_empty() {
                    "gate:50us · local-sim"
                } else {
                    "gate:50us"
                })
                .into_any_element(),
        ),
        app.spec_focused == "sim",
        cx.listener(|this, _, _, cx| {
            this.spec_focused = "sim";
            cx.notify();
        }),
        sim_body,
    )
    .flex_1();

    // Pane 4: PSD
    let metric_strip = div()
        .flex_shrink_0()
        .px(px(10.0))
        .pb(px(6.0))
        .border_b_1()
        .border_color(theme::border_sub())
        .flex()
        .flex_row()
        .flex_wrap()
        .gap_x(px(20.0))
        .gap_y(px(2.0))
        .child(stat_kv(
            "f0",
            report
                .fundamental_hz
                .map(|v| format!("{v:.2}Hz"))
                .unwrap_or_else(|| "—".into()),
            theme::fg_bright(),
        ))
        .child(stat_kv(
            "thd",
            report
                .thd_db
                .map(|v| format!("{v:.2}dB ({:.2}%)", report.thd_percent.unwrap_or(0.0)))
                .unwrap_or_else(|| "—".into()),
            theme::fg_bright(),
        ))
        .child(stat_kv(
            "snr",
            report
                .snr_db
                .map(|v| format!("{v:.2}dB"))
                .unwrap_or_else(|| "—".into()),
            theme::fg_bright(),
        ))
        .child(stat_kv(
            "sinad",
            report
                .sinad_db
                .map(|v| format!("{v:.2}dB"))
                .unwrap_or_else(|| "—".into()),
            theme::fg_bright(),
        ))
        .child(stat_kv(
            "enob",
            report
                .enob_bits
                .map(|v| format!("{v:.2}b"))
                .unwrap_or_else(|| "—".into()),
            theme::fg_bright(),
        ))
        .child(stat_kv(
            "jit",
            format!("{:.1}us", report.quality.jitter_p95_us),
            if report.quality.jitter_p95_us > 50.0 {
                theme::amber()
            } else {
                theme::green()
            },
        ));

    let psd_body = if report.suppressed_due_to_jitter {
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .p(px(16.0))
            .gap(px(6.0))
            .child(
                div()
                    .text_color(theme::amber())
                    .child("HIGH_JITTER — spectral peaks suppressed"),
            )
            .child(
                div()
                    .text_color(theme::fg_dim())
                    .child(report.notes.first().cloned().unwrap_or_default()),
            )
            .into_any_element()
    } else {
        let psd_vec = report.psd.clone();
        let max_freq = (report.fs_hz / 2.0).max(1.0);
        let cell = app.spec_bounds.clone();
        render_psd_plot(
            report.psd.clone(),
            report.harmonics.clone(),
            report.fs_hz,
            app.spec_hover_idx,
            cell.clone(),
            cx.listener(move |this, ev: &gpui::MouseMoveEvent, _, cx| {
                if psd_vec.is_empty() {
                    return;
                }
                let b = cell.get();
                let w = f32::from(b.size.width).max(1.0);
                let frac = ((f32::from(ev.position.x) - f32::from(b.origin.x)) / w).clamp(0.0, 1.0);
                let target_f = frac as f64 * max_freq;
                let nearest = psd_vec
                    .iter()
                    .enumerate()
                    .min_by(|(_, a), (_, b)| {
                        (a.freq_hz - target_f)
                            .abs()
                            .partial_cmp(&(b.freq_hz - target_f).abs())
                            .unwrap_or(std::cmp::Ordering::Equal)
                    })
                    .map(|(i, _)| i);
                if this.spec_hover_idx != nearest {
                    this.spec_hover_idx = nearest;
                    cx.notify();
                }
            }),
        )
        .into_any_element()
    };

    let mut psd_col = div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(metric_strip)
        .child(psd_body);

    if let Some(f) = &report.filtered {
        psd_col = psd_col.child(
            div()
                .flex_shrink_0()
                .border_t_1()
                .border_color(theme::border_sub())
                .px(px(10.0))
                .py(px(4.0))
                .flex()
                .flex_row()
                .gap(px(20.0))
                .text_color(theme::fg_muted())
                .child(div().text_color(theme::fg()).child(format!("{}@{:.0}Hz", f.kind, f.cutoff_hz)))
                .child(format!("rms {:.4} -> {:.4}", f.before_rms, f.after_rms))
                .child(div().text_color(theme::amber()).child(format!("atten {:.2}dB", f.attenuation_db))),
        );
    }

    let psd_pane = tui_pane(
        "pane-spec-psd",
        format!("4 psd · {cur_ch}"),
        Some(
            div()
                .child(format!(
                    "fs={:.0}Hz df={:.2}Hz N={} src={}",
                    report.fs_hz, report.resolution_hz, report.sample_count, report.source
                ))
                .into_any_element(),
        ),
        app.spec_focused == "psd",
        cx.listener(|this, _, _, cx| {
            this.spec_focused = "psd";
            cx.notify();
        }),
        psd_col,
    )
    .flex_1();

    // Pane 5: Harmonics
    let mut harm_tbl = div()
        .id("spec-harm-scroll")
        .flex_1()
        .overflow_y_scroll()
        .px(px(10.0))
        .pb(px(6.0))
        .flex()
        .flex_col();

    if report.harmonics.is_empty() {
        harm_tbl = harm_tbl.child(div().py(px(6.0)).text_color(theme::fg_dim()).child("none"));
    } else {
        harm_tbl = harm_tbl.child(
            div()
                .border_b_1()
                .border_color(theme::border())
                .py(px(4.0))
                .text_color(theme::fg_dim())
                .flex()
                .flex_row()
                .child(div().w(px(80.0)).child("ord"))
                .child(div().w(px(140.0)).child("freq_hz"))
                .child(div().w(px(140.0)).child("mag_db"))
                .child(div().flex_1().child("rel_dbc")),
        );
        for h in &report.harmonics {
            harm_tbl = harm_tbl.child(
                div()
                    .py(px(2.0))
                    .hover(|s| s.bg(theme::bg_hover()))
                    .flex()
                    .flex_row()
                    .child(div().w(px(80.0)).text_color(theme::amber()).child(format!("H{}", h.order)))
                    .child(div().w(px(140.0)).text_color(theme::fg()).child(format!("{:.2}", h.freq_hz)))
                    .child(div().w(px(140.0)).text_color(theme::fg()).child(format!("{:.2}", h.mag_db)))
                    .child(div().flex_1().text_color(theme::fg_muted()).child(format!("{:.2}", h.rel_db))),
            );
        }
    }

    let harm_pane = tui_pane(
        "pane-spec-harm",
        "5 harmonics",
        Some(div().child(format!("{} orders", report.harmonics.len())).into_any_element()),
        app.spec_focused == "harm",
        cx.listener(|this, _, _, cx| {
            this.spec_focused = "harm";
            cx.notify();
        }),
        harm_tbl,
    )
    .h(px(158.0))
    .flex_shrink_0();

    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_row()
        .gap(px(12.0))
        .overflow_hidden()
        .child(
            div()
                .w(px(320.0))
                .flex_shrink_0()
                .flex()
                .flex_col()
                .gap(px(12.0))
                .min_h_0()
                .child(ch_pane)
                .child(flt_pane)
                .child(sim_pane),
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
                .child(psd_pane)
                .child(harm_pane),
        )
}

fn stat_kv(k: &str, v: String, col: gpui::Rgba) -> gpui::Div {
    div()
        .flex()
        .flex_row()
        .gap(px(4.0))
        .child(div().text_color(theme::fg_dim()).child(k.to_string()))
        .child(div().text_color(col).child(v))
}
