use crate::model::{HarmonicPeak, LogicTransition, PsdPoint, WaveformPoint};
use crate::theme;
use gpui::{
    canvas, div, fill, point, px, size, Bounds, Div, InteractiveElement, MouseMoveEvent,
    ParentElement, PathBuilder, Pixels, Styled, Window,
};
use std::cell::Cell;
use std::rc::Rc;

/// Interactive vector oscilloscope canvas with gridlines, #87af87 trace, crosshair, and hover badge.
#[allow(clippy::too_many_arguments)]
pub fn render_scope_plot(
    trace: Vec<WaveformPoint>,
    unit: String,
    hover_idx: Option<usize>,
    bounds_cell: Rc<Cell<Bounds<Pixels>>>,
    on_hover: impl Fn(&MouseMoveEvent, &mut Window, &mut gpui::App) + 'static,
) -> Div {
    let (min_val, max_val, t0_ns, dur_ns, total_ms) = if trace.is_empty() {
        (-1.0, 1.0, 0_i64, 0_i64, 0.0)
    } else {
        let mut mn = f64::INFINITY;
        let mut mx = f64::NEG_INFINITY;
        for p in &trace {
            if !p.value.is_finite() {
                continue;
            }
            if p.value < mn {
                mn = p.value;
            }
            if p.value > mx {
                mx = p.value;
            }
        }
        if !mn.is_finite() || !mx.is_finite() {
            mn = -1.0;
            mx = 1.0;
        }
        let t0 = trace[0].ts_ns;
        let t_end = trace.last().map(|p| p.ts_ns).unwrap_or(t0);
        let d_ns = (t_end - t0).max(0);
        (mn, mx, t0, d_ns, d_ns as f64 / 1e6)
    };
    let span = (max_val - min_val).max(1e-4);

    let hover_badge = hover_idx.and_then(|idx| {
        let pt = trace.get(idx)?;
        let t_ms = (pt.ts_ns - trace[0].ts_ns) as f64 / 1e6;
        Some(format!("#{idx} {:.4}{unit} {t_ms:.2}ms", pt.value))
    });

    let trace_paint = trace.clone();
    let cell_paint = bounds_cell.clone();

    let plot_canvas = canvas(
        move |_bounds, _window, _cx| {},
        move |bounds, _, window, _cx| {
            cell_paint.set(bounds);
            let w = f32::from(bounds.size.width).max(1.0);
            let h = f32::from(bounds.size.height).max(1.0);
            let ox = f32::from(bounds.origin.x);
            let oy = f32::from(bounds.origin.y);

            // Gridlines
            for f in [0.25_f32, 0.5, 0.75] {
                let gy = oy + h * f;
                window.paint_quad(fill(
                    Bounds::new(point(px(ox), px(gy)), size(px(w), px(1.0))),
                    theme::border_grid(),
                ));
                let gx = ox + w * f;
                window.paint_quad(fill(
                    Bounds::new(point(px(gx), px(oy)), size(px(1.0), px(h))),
                    theme::border_row(),
                ));
            }

            // Waveform polyline (mapped by timestamp when dur_ns > 0)
            if trace_paint.len() >= 2 {
                let mut builder = PathBuilder::stroke(px(1.5));
                let last_i = (trace_paint.len() - 1) as f32;
                let mut started = false;
                for (i, p) in trace_paint.iter().enumerate() {
                    if !p.value.is_finite() {
                        continue;
                    }
                    let frac = if dur_ns > 0 {
                        ((p.ts_ns - t0_ns) as f64 / dur_ns as f64).clamp(0.0, 1.0) as f32
                    } else {
                        i as f32 / last_i
                    };
                    let x = ox + frac * w;
                    let norm = ((p.value - min_val) / span).clamp(0.0, 1.0) as f32;
                    let y = oy + (1.0 - norm) * (h - 8.0) + 4.0;
                    if !started {
                        builder.move_to(point(px(x), px(y)));
                        started = true;
                    } else {
                        builder.line_to(point(px(x), px(y)));
                    }
                }
                if started {
                    if let Ok(path) = builder.build() {
                        window.paint_path(path, theme::green());
                    }
                }
            }

            // Hover crosshair
            if let Some(idx) = hover_idx {
                if let Some(pt) = trace_paint.get(idx) {
                    if trace_paint.len() > 1 {
                        let frac = if dur_ns > 0 {
                            ((pt.ts_ns - t0_ns) as f64 / dur_ns as f64).clamp(0.0, 1.0) as f32
                        } else {
                            idx as f32 / (trace_paint.len() - 1) as f32
                        };
                        let cx_pos = ox + frac * w;
                        window.paint_quad(fill(
                            Bounds::new(point(px(cx_pos), px(oy)), size(px(1.0), px(h))),
                            theme::fg(),
                        ));
                    }
                }
            }
        },
    )
    .size_full();

    let mut plot_box = div()
        .flex_1()
        .min_w_0()
        .h_full()
        .relative()
        .border_l_1()
        .border_b_1()
        .border_color(theme::border())
        .cursor_crosshair()
        .on_mouse_move(on_hover)
        .child(plot_canvas);

    if let Some(text) = hover_badge {
        plot_box = plot_box.child(
            div()
                .absolute()
                .top(px(4.0))
                .right(px(8.0))
                .bg(theme::bg())
                .border_1()
                .border_color(theme::fg_branch())
                .px(px(6.0))
                .py(px(2.0))
                .text_color(theme::fg())
                .child(text),
        );
    }

    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .px(px(10.0))
        .pb(px(4.0))
        .child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_row()
                .child(
                    div()
                        .w(px(56.0))
                        .flex_shrink_0()
                        .pr(px(8.0))
                        .flex()
                        .flex_col()
                        .justify_between()
                        .items_end()
                        .text_color(theme::fg_dim())
                        .child(format!("{max_val:.2}"))
                        .child(format!("{:.2}", (max_val + min_val) / 2.0))
                        .child(format!("{min_val:.2}")),
                )
                .child(plot_box),
        )
        .child(
            div()
                .pl(px(56.0))
                .pt(px(4.0))
                .flex()
                .flex_row()
                .justify_between()
                .text_color(theme::fg_dim())
                .child("0.0ms")
                .child(format!("{:.1}ms", total_ms * 0.25))
                .child(format!("{:.1}ms", total_ms * 0.5))
                .child(format!("{:.1}ms", total_ms * 0.75))
                .child(format!("{total_ms:.1}ms")),
        )
}

/// Interactive vector FFT PSD canvas with harmonic markers H1..H4 and hover crosshair.
#[allow(clippy::too_many_arguments)]
pub fn render_psd_plot(
    psd: Vec<PsdPoint>,
    harmonics: Vec<HarmonicPeak>,
    fs_hz: f64,
    hover_idx: Option<usize>,
    bounds_cell: Rc<Cell<Bounds<Pixels>>>,
    on_hover: impl Fn(&MouseMoveEvent, &mut Window, &mut gpui::App) + 'static,
) -> Div {
    if psd.is_empty() {
        return div()
            .flex_1()
            .min_h_0()
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .text_color(theme::fg_dim())
            .child("no live channel — connect a device, then run [fft]");
    }

    let min_db = -120.0_f64;
    let max_db = 10.0_f64;
    let max_freq = (fs_hz / 2.0).max(1.0);

    let hover_badge = hover_idx
        .and_then(|i| psd.get(i))
        .map(|pt| format!("{:.1}Hz {:.2}dB", pt.freq_hz, pt.power_db));

    let psd_paint = psd.clone();
    let harm_paint = harmonics.clone();
    let cell_paint = bounds_cell.clone();

    let plot_canvas = canvas(
        move |_bounds, _window, _cx| {},
        move |bounds, _, window, _cx| {
            cell_paint.set(bounds);
            let w = f32::from(bounds.size.width).max(1.0);
            let h = f32::from(bounds.size.height).max(1.0);
            let ox = f32::from(bounds.origin.x);
            let oy = f32::from(bounds.origin.y);

            for f in [0.25_f32, 0.5, 0.75] {
                window.paint_quad(fill(
                    Bounds::new(point(px(ox), px(oy + h * f)), size(px(w), px(1.0))),
                    theme::border_grid(),
                ));
                window.paint_quad(fill(
                    Bounds::new(point(px(ox + w * f), px(oy)), size(px(1.0), px(h))),
                    theme::border_row(),
                ));
            }

            if psd_paint.len() >= 2 {
                let mut builder = PathBuilder::stroke(px(1.5));
                for (i, pt) in psd_paint.iter().enumerate() {
                    let x = ox + (pt.freq_hz / max_freq) as f32 * w;
                    let clamped = pt.power_db.clamp(min_db, max_db);
                    let y = oy + (1.0 - ((clamped - min_db) / (max_db - min_db)) as f32) * (h - 8.0) + 4.0;
                    if i == 0 {
                        builder.move_to(point(px(x), px(y)));
                    } else {
                        builder.line_to(point(px(x), px(y)));
                    }
                }
                if let Ok(path) = builder.build() {
                    window.paint_path(path, theme::green());
                }
            }

            // Harmonic marker dots (H1..H4)
            for hm in harm_paint.iter().take(4) {
                let hx = ox + (hm.freq_hz / max_freq) as f32 * w;
                let clamped = hm.mag_db.clamp(min_db, max_db);
                let hy = oy + (1.0 - ((clamped - min_db) / (max_db - min_db)) as f32) * (h - 8.0) + 4.0;
                window.paint_quad(fill(
                    Bounds::new(point(px(hx - 2.5), px(hy - 2.5)), size(px(5.0), px(5.0))),
                    theme::amber(),
                ));
            }

            if let Some(idx) = hover_idx {
                if let Some(pt) = psd_paint.get(idx) {
                    let cx_pos = ox + (pt.freq_hz / max_freq) as f32 * w;
                    window.paint_quad(fill(
                        Bounds::new(point(px(cx_pos), px(oy)), size(px(1.0), px(h))),
                        theme::fg(),
                    ));
                }
            }
        },
    )
    .size_full();

    let mut plot_box = div()
        .flex_1()
        .min_w_0()
        .h_full()
        .relative()
        .border_l_1()
        .border_b_1()
        .border_color(theme::border())
        .cursor_crosshair()
        .on_mouse_move(on_hover)
        .child(plot_canvas);

    // Un-stretched H1..H4 labels
    let last_bounds = bounds_cell.get();
    let bw = f32::from(last_bounds.size.width).max(300.0);
    let bh = f32::from(last_bounds.size.height).max(160.0);
    for hm in harmonics.iter().take(4) {
        let left_px = ((hm.freq_hz / max_freq) as f32 * bw - 8.0).clamp(2.0, bw - 24.0);
        let clamped = hm.mag_db.clamp(min_db, max_db);
        let top_px = ((1.0 - ((clamped - min_db) / (max_db - min_db)) as f32) * (bh - 8.0) - 14.0)
            .clamp(2.0, bh - 18.0);
        plot_box = plot_box.child(
            div()
                .absolute()
                .left(px(left_px))
                .top(px(top_px))
                .text_color(theme::amber())
                .child(format!("H{}", hm.order)),
        );
    }

    if let Some(text) = hover_badge {
        plot_box = plot_box.child(
            div()
                .absolute()
                .top(px(4.0))
                .right(px(8.0))
                .bg(theme::bg())
                .border_1()
                .border_color(theme::fg_branch())
                .px(px(6.0))
                .py(px(2.0))
                .text_color(theme::fg())
                .child(text),
        );
    }

    let fmt_hz = |hz: f64| -> String {
        if hz >= 1000.0 {
            format!("{:.2}k", hz / 1000.0)
        } else {
            format!("{hz:.0}Hz")
        }
    };

    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .px(px(10.0))
        .py(px(6.0))
        .child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_row()
                .child(
                    div()
                        .w(px(56.0))
                        .flex_shrink_0()
                        .pr(px(8.0))
                        .flex()
                        .flex_col()
                        .justify_between()
                        .items_end()
                        .text_color(theme::fg_dim())
                        .child("+10dB")
                        .child("-55dB")
                        .child("-120dB"),
                )
                .child(plot_box),
        )
        .child(
            div()
                .pl(px(56.0))
                .pt(px(4.0))
                .flex()
                .flex_row()
                .justify_between()
                .text_color(theme::fg_dim())
                .child("0Hz")
                .child(fmt_hz(max_freq * 0.25))
                .child(fmt_hz(max_freq * 0.5))
                .child(fmt_hz(max_freq * 0.75))
                .child(fmt_hz(max_freq)),
        )
}

/// Interactive multi-channel digital timing square-wave canvas.
#[allow(clippy::too_many_arguments)]
pub fn render_logic_plot(
    channels: Vec<(u8, String)>,
    transitions: Vec<LogicTransition>,
    t_min: i64,
    visible_span: f64,
    selected_frame_ts: Option<i64>,
    hover_time_ns: Option<f64>,
    bounds_cell: Rc<Cell<Bounds<Pixels>>>,
    on_hover: impl Fn(&MouseMoveEvent, &mut Window, &mut gpui::App) + 'static,
) -> Div {
    let ch_paint = channels.clone();
    let tr_paint = transitions.clone();
    let cell_paint = bounds_cell.clone();
    let span = visible_span.max(1.0);
    let view_end = t_min as f64 + span;

    let wave_canvas = canvas(
        move |_bounds, _window, _cx| {},
        move |bounds, _, window, _cx| {
            cell_paint.set(bounds);
            let w = f32::from(bounds.size.width).max(1.0);
            let h = f32::from(bounds.size.height).max(1.0);
            let ox = f32::from(bounds.origin.x);
            let oy = f32::from(bounds.origin.y);
            let row_count = ch_paint.len().max(1) as f32;
            let row_h = h / row_count;

            for (idx, (bit, name)) in ch_paint.iter().enumerate() {
                let row_top = oy + idx as f32 * row_h;
                let row_bot = row_top + row_h;
                // Row divider
                window.paint_quad(fill(
                    Bounds::new(point(px(ox), px(row_bot)), size(px(w), px(1.0))),
                    theme::bg_hover_alt(),
                ));

                if tr_paint.is_empty() {
                    continue;
                }

                let is_sync = name.to_uppercase().contains("SYNC");
                let color = if is_sync {
                    theme::amber()
                } else if idx % 2 == 0 {
                    theme::green()
                } else {
                    theme::blue()
                };

                let pad = (row_h * 0.22).clamp(4.0, 8.0);
                let y_high = row_top + pad;
                let y_low = row_bot - pad;

                let mut builder = PathBuilder::stroke(px(1.5));
                let bit_lvl = |mask: u32, b: u8| -> u32 {
                    if b < 32 {
                        (mask >> b) & 1
                    } else {
                        0
                    }
                };
                let mut prev_lvl = bit_lvl(tr_paint[0].mask, *bit);
                builder.move_to(point(px(ox), px(if prev_lvl == 1 { y_high } else { y_low })));

                for tr in tr_paint.iter().skip(1) {
                    if tr.ts_ns as f64 > view_end {
                        break;
                    }
                    let lvl = bit_lvl(tr.mask, *bit);
                    let x = ox + (((tr.ts_ns - t_min) as f64 / span) as f32) * w;
                    if lvl != prev_lvl {
                        builder.line_to(point(px(x), px(if prev_lvl == 1 { y_high } else { y_low })));
                        builder.line_to(point(px(x), px(if lvl == 1 { y_high } else { y_low })));
                        prev_lvl = lvl;
                    }
                }
                builder.line_to(point(px(ox + w), px(if prev_lvl == 1 { y_high } else { y_low })));
                if let Ok(path) = builder.build() {
                    window.paint_path(path, color);
                }
            }

            // Selected frame marker
            if let Some(ts) = selected_frame_ts {
                if ts >= t_min && (ts as f64) <= view_end {
                    let fx = ox + (((ts - t_min) as f64 / span) as f32) * w;
                    window.paint_quad(fill(
                        Bounds::new(point(px(fx), px(oy)), size(px(1.5), px(h))),
                        theme::fg(),
                    ));
                }
            }

            // Hover crosshair (clipped to visible window)
            if let Some(ht) = hover_time_ns {
                if ht >= t_min as f64 && ht <= view_end {
                    let hx = ox + (((ht - t_min as f64) / span) as f32) * w;
                    window.paint_quad(fill(
                        Bounds::new(point(px(hx), px(oy)), size(px(1.0), px(h))),
                        theme::amber(),
                    ));
                }
            }
        },
    )
    .size_full();

    let mut ch_col = div()
        .w(px(112.0))
        .flex_shrink_0()
        .border_r_1()
        .border_color(theme::border())
        .flex()
        .flex_col();

    for (bit, name) in &channels {
        let is_sync = name.to_uppercase().contains("SYNC");
        ch_col = ch_col.child(
            div()
                .flex_1()
                .min_h(px(28.0))
                .pr(px(8.0))
                .flex()
                .items_center()
                .border_b_1()
                .border_color(theme::bg_hover_alt())
                .whitespace_nowrap()
                .text_color(if is_sync { theme::amber() } else { theme::fg_sub() })
                .child(format!("D{bit} {name}")),
        );
    }

    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .px(px(10.0))
        .py(px(6.0))
        .overflow_hidden()
        .child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_row()
                .child(ch_col)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .cursor_crosshair()
                        .on_mouse_move(on_hover)
                        .child(wave_canvas),
                ),
        )
        .child(
            div()
                .pl(px(112.0))
                .pt(px(4.0))
                .flex()
                .flex_row()
                .justify_between()
                .text_color(theme::fg_dim())
                .child("+0.0us")
                .child(format!("+{:.1}us", (span * 0.25) / 1000.0))
                .child(format!("+{:.1}us", (span * 0.5) / 1000.0))
                .child(format!("+{:.1}us", (span * 0.75) / 1000.0))
                .child(format!("+{:.1}us", span / 1000.0)),
        )
}
