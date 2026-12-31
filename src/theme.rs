// ShareX theme tokens (ShareXTheme.axaml, GPL-3.0).

use crate::gfx::Color;

const ACCENT_START: Color = Color::hex(0x09AAFF);
const ACCENT_FG: Color = Color::hex(0x111111);
const ACCENT_ICON: Color = Color::hex(0x09AAFF);
const RECORD_BG: Color = Color::hex(0xB8323F);
const RECORD_HOVER: Color = Color::hex(0xCA3E4B);
const RECORD_PRESSED: Color = Color::hex(0xA02935);

#[derive(Clone, Copy)]
pub struct Palette {
    pub dark: bool,
    pub accent_start: Color,
    pub accent_fg: Color,
    pub accent_text: Color,
    pub accent_border: Color,
    pub accent_icon: Color,
    pub text: Color,
    pub text_secondary: Color,
    pub bg_panel: Color,
    pub bg_popup: Color,
    pub bg_menu: Color,
    pub bg_toolbar: Color,
    pub border: Color,
    pub control_bg: Color,
    pub control_hover: Color,
    pub control_border: Color,
    pub separator: Color,
    pub record_bg: Color,
    pub record_hover: Color,
    pub record_pressed: Color,
}

pub const fn dark() -> Palette {
    Palette {
        dark: true,
        accent_start: ACCENT_START,
        accent_fg: ACCENT_FG,
        accent_text: Color::hex(0x0EACFF),
        accent_border: Color::hex(0x09AAFF),
        accent_icon: ACCENT_ICON,
        text: Color::hex(0xD8DADB),
        text_secondary: Color::hex(0xD8DADB),
        bg_panel: Color::hex(0x242424),
        bg_popup: Color::hex(0x2E2E2E),
        bg_menu: Color::hex(0x2B2B2B),
        bg_toolbar: Color::hex(0x222222),
        border: Color::hex(0x1F1F1F),
        control_bg: Color::hex(0x2E2E2E),
        control_hover: Color::hex(0x3A3A3A),
        control_border: Color::hex(0x1F1F1F),
        separator: Color::hex(0x333333),
        record_bg: RECORD_BG,
        record_hover: RECORD_HOVER,
        record_pressed: RECORD_PRESSED,
    }
}

pub const fn light() -> Palette {
    Palette {
        dark: false,
        accent_start: ACCENT_START,
        accent_fg: ACCENT_FG,
        accent_text: Color::hex(0x0670A8),
        accent_border: Color::hex(0x078DD4),
        accent_icon: ACCENT_ICON,
        text: Color::hex(0x4E4E4E),
        text_secondary: Color::hex(0x4E4E4E),
        bg_panel: Color::hex(0xFDFDFD),
        bg_popup: Color::hex(0xFDFDFD),
        bg_menu: Color::hex(0xF2F2F2),
        bg_toolbar: Color::hex(0xFDFDFD),
        border: Color::hex(0xE5E5E8),
        control_bg: Color::hex(0xF5F5F7),
        control_hover: Color::hex(0xEBEBEF),
        control_border: Color::hex(0xDBDBDF),
        separator: Color::hex(0xE3E3E3),
        record_bg: RECORD_BG,
        record_hover: RECORD_HOVER,
        record_pressed: RECORD_PRESSED,
    }
}

