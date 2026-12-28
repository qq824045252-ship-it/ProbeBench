use crate::app::{InputField, ProbeBenchApp};
use crate::theme;
use crate::tui::{tui_btn, tui_input, tui_pane};
use gpui::{
    div, px, Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled,
};

pub fn render_config(app: &ProbeBenchApp, cx: &mut Context<ProbeBenchApp>) -> impl IntoElement {
    let doc = &app.snapshot.doctor;
    let hw_on = app.snapshot.state.hardware_online;

    // Pane 1: Doctor
    let mut doc_list = div()
        .id("cfg-doc-scroll")
        .flex_1()
        .overflow_y_scroll()
        .px(px(10.0))
        .pb(px(8.0))
        .flex()
        .flex_col()
        .gap(px(6.0));

    for chk in &doc.checks {
        let st_col = match chk.status.as_str() {
            "ok" => theme::green(),
            "warn" => theme::amber(),
            _ => theme::red(),
        };
        let mut left = div()
            .min_w_0()
            .flex()
            .flex_col()
            .child(div().text_color(theme::fg()).child(chk.name.clone()))
            .child(div().text_color(theme::fg_dim()).child(chk.detail.clone()));
        if let Some(rem) = &chk.remediation {
            left = left.child(div().text_color(theme::amber()).child(rem.clone()));
        }
        doc_list = doc_list.child(
            div()
                .border_b_1()
                .border_color(theme::border_row())
                .pb(px(6.0))
                .flex()
                .flex_row()
                .items_start()
                .justify_between()
                .gap(px(12.0))
                .child(left)
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(st_col)
                        .child(chk.status.to_uppercase()),
                ),
        );
    }

    if let Some(scan) = &app.cfg_scan_result {
        doc_list = doc_list.child(
            div()
                .pt(px(4.0))
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_between()
                        .text_color(theme::fg_dim())
                        .child("usb scan")
                        .child(tui_btn("cfg-scan-x", "[x]", false, cx.listener(|this, _, _, cx| {
                            this.cfg_scan_result = None;
                            cx.notify();
                        }))),
                )
                .child(div().text_color(theme::fg_sub()).child(scan.clone())),
        );
    }

    let doc_pane = tui_pane(
        "pane-cfg-doc",
        format!("1 doctor · {}", doc.overall),
        Some(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .children(app.cfg_feedback.clone().map(|f| div().text_color(theme::green()).child(f)))
                .child(tui_btn(
                    "cfg-hw-tog",
                    if hw_on { "[go-offline]" } else { "[go-online]" },
                    false,
                    cx.listener(|this, _, _, cx| {
                        this.snapshot.state.hardware_online = !this.snapshot.state.hardware_online;
                        this.cfg_feedback = Some(if this.snapshot.state.hardware_online {
                            "hw=online".into()
                        } else {
                            "hw=offline (.spt)".into()
                        });
                        cx.notify();
                    }),
                ))
                .child(tui_btn(
                    "cfg-scan-btn",
                    "[scan]",
                    false,
                    cx.listener(|this, _, _, cx| {
                        this.cfg_scan_result = Some(
                            "[\n  {\"port\": \"/dev/ttyACM0\", \"desc\": \"DAPLink CMSIS-DAP\"},\n  {\"port\": \"/dev/ttyACM1\", \"desc\": \"ESP32-S3 USB-JTAG\"},\n  {\"driver\": \"fx2lafw\", \"desc\": \"WeAct 24MHz 8ch\"}\n]".into(),
                        );
                        cx.notify();
                    }),
                ))
                .into_any_element(),
        ),
        app.cfg_focused == "doc",
        cx.listener(|this, _, _, cx| {
            this.cfg_focused = "doc";
            cx.notify();
        }),
        doc_list,
    )
    .h(px(330.0))
    .flex_shrink_0();

    // Pane 2: Notes & Annotations
    let mut dev_tabs = div().flex().flex_row().gap(px(4.0));
    for d in &app.snapshot.devices {
        let did = d.id.clone();
        let dnote = d.note.clone();
        dev_tabs = dev_tabs.child(tui_btn(
            SharedString::from(format!("cfg-ndev-{did}")),
            did.clone(),
            app.cfg_note_device == did,
            cx.listener(move |this, _, _, cx| {
                this.cfg_note_device = did.clone();
                this.cfg_note_text = dnote.clone();
                cx.notify();
            }),
        ));
    }

    let mut ann_list = div().flex().flex_col().gap(px(2.0));
    for a in &app.snapshot.annotations {
        ann_list = ann_list.child(
            div()
                .py(px(2.0))
                .hover(|s| s.bg(theme::bg_hover()))
                .flex()
                .flex_row()
                .justify_between()
                .gap(px(8.0))
                .child(div().text_color(theme::fg()).child(a.label.clone()))
                .child(
                    div()
                        .text_color(theme::fg_dim())
                        .child(format!(
                            "{} {}",
                            a.annotation_id,
                            a.device_id.as_deref().unwrap_or("ws")
                        )),
                ),
        );
    }

    let notes_pane = tui_pane(
        "pane-cfg-notes",
        "2 notes & annotations",
        Some(dev_tabs.into_any_element()),
        app.cfg_focused == "notes",
        cx.listener(|this, _, _, cx| {
            this.cfg_focused = "notes";
            cx.notify();
        }),
        div()
            .id("cfg-notes-scroll")
            .flex_1()
            .overflow_y_scroll()
            .px(px(10.0))
            .pb(px(8.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_between()
                            .text_color(theme::fg_dim())
                            .child(format!("{}.note", app.cfg_note_device))
                            .child(tui_btn("cfg-save-note", "[save]", true, cx.listener(|this, _, _, cx| {
                                this.save_device_note(cx);
                            }))),
                    )
                    .child(tui_input(
                        "in-cfg-note",
                        &app.cfg_note_text,
                        "device wiring & frequency note",
                        app.active_input == Some(InputField::ConfigNoteText),
                        true,
                        cx.listener(|this, _, _, cx| {
                            this.active_input = Some(InputField::ConfigNoteText);
                            this.cfg_focused = "notes";
                            cx.notify();
                        }),
                    )),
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
                            .items_center()
                            .gap(px(8.0))
                            .child(div().text_color(theme::green()).child("+"))
                            .child(tui_input(
                                "in-cfg-ann",
                                &app.cfg_ann_label,
                                "new annotation label",
                                app.active_input == Some(InputField::ConfigAnnLabel),
                                false,
                                cx.listener(|this, _, _, cx| {
                                    this.active_input = Some(InputField::ConfigAnnLabel);
                                    this.cfg_focused = "notes";
                                    cx.notify();
                                }),
                            ))
                            .child(tui_btn("cfg-add-ann", "[add]", false, cx.listener(|this, _, _, cx| {
                                this.add_annotation(cx);
                            }))),
                    )
                    .child(ann_list),
            ),
    )
    .flex_1();

    // Pane 3: workspace.toml buffer with line numbers
    let line_count = app.cfg_toml_text.lines().count().max(1);
    let mut gutter = div()
        .w(px(36.0))
        .flex_shrink_0()
        .border_r_1()
        .border_color(theme::border_grid())
        .py(px(8.0))
        .pr(px(8.0))
        .flex()
        .flex_col()
        .items_end()
        .text_color(theme::fg_faint());
    for i in 1..=line_count {
        gutter = gutter.child(format!("{i}"));
    }

    let toml_pane = tui_pane(
        "pane-cfg-toml",
        format!("3 {}", app.snapshot.state.workspace_path),
        Some(
            tui_btn(
                "cfg-apply-toml",
                "[:w apply]",
                true,
                cx.listener(|this, _, _, cx| {
                    this.apply_workspace_toml(cx);
                }),
            )
            .into_any_element(),
        ),
        app.cfg_focused == "toml",
        cx.listener(|this, _, _, cx| {
            this.cfg_focused = "toml";
            cx.notify();
        }),
        div()
            .id("cfg-toml-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_row()
            .child(gutter)
            .child(
                div()
                    .flex_1()
                    .p(px(8.0))
                    .child(tui_input(
                        "in-cfg-toml",
                        &app.cfg_toml_text,
                        "",
                        app.active_input == Some(InputField::ConfigToml),
                        false,
                        cx.listener(|this, _, _, cx| {
                            this.active_input = Some(InputField::ConfigToml);
                            this.cfg_focused = "toml";
                            cx.notify();
                        }),
                    )),
            ),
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
                .w(px(620.0))
                .flex_shrink_0()
                .flex()
                .flex_col()
                .gap(px(12.0))
                .min_h_0()
                .child(doc_pane)
                .child(notes_pane),
        )
        .child(toml_pane)
}
