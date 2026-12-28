use crate::theme;
use gpui::{
    div, px, AnyElement, ClickEvent, Div, ElementId, FontWeight, InteractiveElement, IntoElement,
    MouseButton, MouseDownEvent, ParentElement, SharedString, Stateful, StatefulInteractiveElement,
    Styled, Window,
};

/// Authentic ratatui / lazygit wireframe pane:
/// uniform #111111 canvas, 1px hairline border, title & right bar embedded inline in the top rule.
pub fn tui_pane(
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    right: Option<AnyElement>,
    focused: bool,
    on_focus: impl Fn(&MouseDownEvent, &mut Window, &mut gpui::App) + 'static,
    body: impl IntoElement,
) -> Stateful<Div> {
    let border_col = if focused {
        theme::border_focus()
    } else {
        theme::border()
    };
    let title_col = if focused {
        theme::fg_bright()
    } else {
        theme::fg_muted()
    };

    let mut header_row = div()
        .flex_shrink_0()
        .h(px(20.0))
        .px(px(8.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .border_b_1()
        .border_color(theme::border_grid())
        .child(
            div()
                .text_color(title_col)
                .font_weight(if focused {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .whitespace_nowrap()
                .truncate()
                .child(title.into()),
        );

    if let Some(right_el) = right {
        header_row = header_row.child(
            div()
                .flex_shrink_0()
                .text_color(theme::fg_dim())
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .whitespace_nowrap()
                .child(right_el),
        );
    }

    div()
        .id(id)
        .relative()
        .flex()
        .flex_col()
        .min_h_0()
        .min_w_0()
        .border_1()
        .border_color(border_col)
        .bg(theme::bg())
        .on_mouse_down(MouseButton::Left, on_focus)
        .child(header_row)
        .child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(body),
        )
}

/// Reverse-video or flat terminal action trigger.
pub fn tui_btn(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    let base = div()
        .id(id)
        .px(px(6.0))
        .py(px(2.0))
        .cursor_pointer()
        .whitespace_nowrap()
        .on_click(on_click)
        .child(label.into());

    if active {
        base.bg(theme::fg())
            .text_color(theme::bg())
            .font_weight(FontWeight::SEMIBOLD)
    } else {
        base.text_color(theme::fg_sub())
            .hover(|s| s.bg(theme::bg_btn_hover()).text_color(theme::fg_bright()))
    }
}

/// Terminal bracket checkbox: [x] label / [ ] label
pub fn tui_check(
    id: impl Into<ElementId>,
    checked: bool,
    label: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .cursor_pointer()
        .whitespace_nowrap()
        .text_color(if checked {
            theme::fg()
        } else {
            theme::fg_dim()
        })
        .hover(|s| s.text_color(theme::fg_sub()))
        .on_click(on_click)
        .child(
            div()
                .text_color(if checked {
                    theme::green()
                } else {
                    theme::fg_faint()
                })
                .child(if checked { "[x]" } else { "[ ]" }),
        )
        .child(label.into())
}

/// Terminal numeric parameter row with [-] / [+] step buttons.
#[allow(clippy::too_many_arguments)]
pub fn tui_stepper(
    id_prefix: &str,
    label: &str,
    value_text: String,
    warn: bool,
    on_dec: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
    on_inc: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .py(px(2.0))
        .child(
            div()
                .text_color(theme::fg_muted())
                .truncate()
                .child(label.to_string()),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .flex_shrink_0()
                .child(
                    div()
                        .text_color(if warn { theme::amber() } else { theme::fg() })
                        .child(value_text),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("{id_prefix}-dec")))
                        .px(px(4.0))
                        .cursor_pointer()
                        .text_color(theme::fg_muted())
                        .hover(|s| s.bg(theme::bg_btn_hover()).text_color(theme::fg_bright()))
                        .on_click(on_dec)
                        .child("[-]"),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("{id_prefix}-inc")))
                        .px(px(4.0))
                        .cursor_pointer()
                        .text_color(theme::fg_muted())
                        .hover(|s| s.bg(theme::bg_btn_hover()).text_color(theme::fg_bright()))
                        .on_click(on_inc)
                        .child("[+]"),
                ),
        )
}

/// Pure-GPUI inline terminal text input (underline style, block cursor when active).
pub fn tui_input(
    id: impl Into<ElementId>,
    value: &str,
    placeholder: &str,
    active: bool,
    boxed: bool,
    on_activate: impl Fn(&MouseDownEvent, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    let display = if active {
        format!("{value}█")
    } else if value.is_empty() {
        placeholder.to_string()
    } else {
        value.to_string()
    };

    let text_col = if !active && value.is_empty() {
        theme::fg_faint()
    } else {
        theme::fg_bright()
    };

    let base = div()
        .id(id)
        .min_w_0()
        .cursor_text()
        .text_color(text_col)
        .on_mouse_down(MouseButton::Left, on_activate)
        .child(display);

    let base = if boxed { base.w_full() } else { base.flex_1() };

    if boxed {
        base.bg(theme::bg_input())
            .border_1()
            .border_color(if active {
                theme::border_focus()
            } else {
                theme::border()
            })
            .p(px(6.0))
    } else {
        base.border_b_1()
            .border_color(if active {
                theme::fg()
            } else {
                theme::border_input()
            })
            .py(px(2.0))
    }
}

pub fn ascii_bar(ratio: f64, len: usize) -> String {
    let clamped = ratio.clamp(0.0, 1.0);
    let filled = (clamped * len as f64).round() as usize;
    let filled = filled.min(len);
    format!("{}{}", "█".repeat(filled), "░".repeat(len - filled))
}
