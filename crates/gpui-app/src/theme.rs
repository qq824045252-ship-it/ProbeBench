use gpui::{rgb, rgba, Rgba};

pub const FONT_MONO: &str = "JetBrains Mono";

pub fn bg() -> Rgba {
    rgb(0x111111)
}
pub fn bg_input() -> Rgba {
    rgb(0x151515)
}
pub fn bg_hover() -> Rgba {
    rgb(0x191919)
}
pub fn bg_hover_alt() -> Rgba {
    rgb(0x1e1e1e)
}
pub fn bg_btn_hover() -> Rgba {
    rgb(0x242424)
}
pub fn bg_backdrop() -> Rgba {
    rgba(0x000000b3)
}

pub fn fg() -> Rgba {
    rgb(0xd6d3cd)
}
pub fn fg_bright() -> Rgba {
    rgb(0xeeebe5)
}
pub fn fg_sub() -> Rgba {
    rgb(0xb5b2ab)
}
pub fn fg_muted() -> Rgba {
    rgb(0x8e8b84)
}
pub fn fg_dim() -> Rgba {
    rgb(0x76746e)
}
pub fn fg_faint() -> Rgba {
    rgb(0x55534e)
}
pub fn fg_branch() -> Rgba {
    rgb(0x4a4845)
}
pub fn fg_inv_sub() -> Rgba {
    rgb(0x333333)
}

pub fn border() -> Rgba {
    rgb(0x2c2c2c)
}
pub fn border_sub() -> Rgba {
    rgb(0x242424)
}
pub fn border_row() -> Rgba {
    rgb(0x1d1d1d)
}
pub fn border_grid() -> Rgba {
    rgb(0x222222)
}
pub fn border_input() -> Rgba {
    rgb(0x3a3a3a)
}
pub fn border_err() -> Rgba {
    rgb(0x3a2222)
}
pub fn border_focus() -> Rgba {
    rgb(0xa8a49c)
}

pub fn green() -> Rgba {
    rgb(0x87af87)
}
pub fn amber() -> Rgba {
    rgb(0xd7af5f)
}
pub fn red() -> Rgba {
    rgb(0xd75f5f)
}
pub fn blue() -> Rgba {
    rgb(0x7fa1c3)
}
