use crate::app::{InputField, ProbeBenchApp};
use crate::theme;
use crate::tui::{tui_btn, tui_input, tui_pane};
use gpui::{
    div, px, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled,
};

const PRESET_VIEWS: [(&str, &str); 4] = [
    ("v_diag_summary", "SELECT * FROM v_diag_summary"),
    ("v_channel_stats", "SELECT * FROM v_channel_stats"),
    (
        "v_recent_anomalies",
        "SELECT * FROM v_recent_anomalies LIMIT 50",
    ),
    ("v_frame_pins", "SELECT * FROM v_frame_pins LIMIT 50"),
];

const RAW_TABLES: [(&str, &str); 8] = [
    (
        "samples",
        "SELECT endpoint_id, channel_id, ts_ns, value FROM samples LIMIT 50",
    ),
    (
        "events",
        "SELECT endpoint_id, ts_ns, dir, payload FROM events ORDER BY ts_ns DESC LIMIT 50",
    ),
    (
        "protocol_frames",
        "SELECT id, protocol, summary, bytes_hex FROM protocol_frames LIMIT 50",
    ),
    (
        "action_log",
        "SELECT act_id, device_id, action, state_rev, after_summary FROM action_log ORDER BY ts_ns DESC",
    ),
    ("sync_anchors", "SELECT * FROM sync_anchors ORDER BY seq ASC"),
    ("annotations", "SELECT * FROM annotations"),
    ("devices", "SELECT * FROM devices"),
    ("gaps", "SELECT * FROM gaps"),
];

const EXPORTS: [(&str, &str); 4] = [
    ("samples", "csv"),
    ("events", "csv"),
    ("frames", "csv"),
    ("frames", "jsonl"),
];

pub fn render_sql(app: &ProbeBenchApp, cx: &mut Context<ProbeBenchApp>) -> impl IntoElement {
    let mut views_sec = div()
        .flex()
        .flex_col()
        .child(div().text_color(theme::fg_dim()).px(px(4.0)).mb(px(2.0)).child("views"));
    for (name, sql) in PRESET_VIEWS {
        let active = app.sql_active_item == name;
        views_sec = views_sec.child(
            div()
                .id(SharedString::from(format!("sql-v-{name}")))
                .px(px(6.0))
                .py(px(2.0))
                .cursor_pointer()
                .bg(if active { theme::fg() } else { theme::bg() })
                .text_color(if active { theme::bg() } else { theme::fg() })
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .hover(|s| if active { s } else { s.bg(theme::bg_hover_alt()) })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.sql_active_item = name.to_string();
                    this.execute_sql(sql.to_string(), cx);
                }))
                .child(format!("{} {name}", if active { ">" } else { " " })),
        );
    }

    let mut tables_sec = div()
        .flex()
        .flex_col()
        .child(div().text_color(theme::fg_dim()).px(px(4.0)).mb(px(2.0)).child("tables"));
    for (name, sql) in RAW_TABLES {
        let active = app.sql_active_item == name;
        tables_sec = tables_sec.child(
            div()
                .id(SharedString::from(format!("sql-t-{name}")))
                .px(px(6.0))
                .py(px(2.0))
                .cursor_pointer()
                .bg(if active { theme::fg() } else { theme::bg() })
                .text_color(if active { theme::bg() } else { theme::fg_muted() })
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .hover(|s| {
                    if active {
                        s
                    } else {
                        s.bg(theme::bg_hover_alt()).text_color(theme::fg())
                    }
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.sql_active_item = name.to_string();
                    this.execute_sql(sql.to_string(), cx);
                }))
                .child(format!("{} {name}", if active { ">" } else { " " })),
        );
    }

    let mut export_sec = div()
        .border_t_1()
        .border_color(theme::border_sub())
        .pt(px(8.0))
        .flex()
        .flex_col()
        .child(div().text_color(theme::fg_dim()).px(px(4.0)).mb(px(2.0)).child("export"));
    for (tbl, fmt) in EXPORTS {
        export_sec = export_sec.child(
            div()
                .id(SharedString::from(format!("sql-ex-{tbl}-{fmt}")))
                .px(px(6.0))
                .py(px(2.0))
                .cursor_pointer()
                .text_color(theme::fg_muted())
                .hover(|s| s.bg(theme::bg_hover_alt()).text_color(theme::fg_bright()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.export_sql_table(tbl, fmt, cx);
                }))
                .child(format!("-> {tbl}.{fmt}")),
        );
    }
    if let Some(note) = &app.sql_export_notice {
        export_sec = export_sec.child(div().px(px(6.0)).pt(px(4.0)).text_color(theme::green()).child(note.clone()));
    }

    let schema_pane = tui_pane(
        "pane-sql-schema",
        "1 schema",
        None,
        app.sql_focused == "schema",
        cx.listener(|this, _, _, cx| {
            this.sql_focused = "schema";
            cx.notify();
        }),
        div()
            .id("sql-schema-scroll")
            .flex_1()
            .overflow_y_scroll()
            .px(px(8.0))
            .pb(px(8.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(views_sec)
            .child(tables_sec)
            .child(export_sec),
    )
    .w(px(250.0))
    .flex_shrink_0();

    let mut q_right = div().flex().flex_row().items_center().gap(px(8.0));
    if let Some(res) = &app.sql_result {
        q_right = q_right.child(format!(
            "{}r {}ms{}",
            res.row_count,
            res.elapsed_ms,
            if res.truncated { " trunc" } else { "" }
        ));
    }
    let cur_q = app.sql_query.clone();
    q_right = q_right.child(tui_btn(
        "sql-run-btn",
        if app.sql_running { "..." } else { "[ctrl+enter]" },
        true,
        cx.listener(move |this, _, _, cx| {
            this.execute_sql(cur_q.clone(), cx);
        }),
    ));

    let mut q_body = div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_row()
                .px(px(10.0))
                .pb(px(6.0))
                .child(div().text_color(theme::green()).pr(px(8.0)).pt(px(2.0)).child("sql>"))
                .child(tui_input(
                    "in-sql-query",
                    &app.sql_query,
                    "SELECT * FROM v_diag_summary",
                    app.active_input == Some(InputField::SqlQuery),
                    false,
                    cx.listener(|this, _, _, cx| {
                        this.active_input = Some(InputField::SqlQuery);
                        this.sql_focused = "query";
                        cx.notify();
                    }),
                )),
        );
    if let Some(err) = &app.sql_error {
        q_body = q_body.child(
            div()
                .px(px(10.0))
                .py(px(4.0))
                .border_t_1()
                .border_color(theme::border_err())
                .text_color(theme::red())
                .child(format!("err: {err}")),
        );
    }

    let query_pane = tui_pane(
        "pane-sql-query",
        "2 query",
        Some(q_right.into_any_element()),
        app.sql_focused == "query",
        cx.listener(|this, _, _, cx| {
            this.sql_focused = "query";
            cx.notify();
        }),
        q_body,
    )
    .h(px(116.0))
    .flex_shrink_0();

    // Pane 3: Rows
    let mut rows_el = div()
        .id("sql-rows-scroll")
        .flex_1()
        .overflow_y_scroll()
        .px(px(10.0))
        .pb(px(8.0))
        .flex()
        .flex_col();

    match &app.sql_result {
        None => {
            rows_el = rows_el.child(div().py(px(6.0)).text_color(theme::fg_dim()).child("0 rows"));
        }
        Some(res) if res.rows.is_empty() => {
            rows_el = rows_el.child(div().py(px(6.0)).text_color(theme::fg_dim()).child("0 rows"));
        }
        Some(res) => {
            let mut hdr = div()
                .border_b_1()
                .border_color(theme::border())
                .py(px(4.0))
                .text_color(theme::fg_dim())
                .flex()
                .flex_row();
            for c in &res.columns {
                hdr = hdr.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .pr(px(12.0))
                        .truncate()
                        .child(c.clone()),
                );
            }
            rows_el = rows_el.child(hdr);

            for r in &res.rows {
                let mut row_div = div()
                    .py(px(2.0))
                    .hover(|s| s.bg(theme::bg_hover()))
                    .flex()
                    .flex_row();
                for cell in r {
                    row_div = row_div.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .pr(px(12.0))
                            .text_color(theme::fg())
                            .truncate()
                            .child(cell.clone()),
                    );
                }
                rows_el = rows_el.child(row_div);
            }
        }
    }

    let rows_pane = tui_pane(
        "pane-sql-rows",
        format!(
            "{} rows · {}",
            app.sql_result.as_ref().map(|r| r.rows.len()).unwrap_or(0),
            app.sql_active_item
        ),
        None,
        app.sql_focused == "rows",
        cx.listener(|this, _, _, cx| {
            this.sql_focused = "rows";
            cx.notify();
        }),
        rows_el,
    )
    .flex_1();

    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_row()
        .gap(px(12.0))
        .overflow_hidden()
        .child(schema_pane)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .flex()
                .flex_col()
                .gap(px(12.0))
                .overflow_hidden()
                .child(query_pane)
                .child(rows_pane),
        )
}
