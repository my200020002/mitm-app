//! 界面设计令牌：统一的浅色 / 深色主题，冷灰基色 + 靛蓝强调色。
//! 通过 `Options::themes()` 注入，跟随系统外观自动切换。

use cpui::{BaseColor, Color, Theme};

/// 强调色：靛蓝，专业且不过分抢眼。
const ACCENT_LIGHT: u32 = 0x4f46e5; // indigo-600
const ACCENT_LIGHT_HOVER: u32 = 0x4338ca; // indigo-700
const ACCENT_LIGHT_ACTIVE: u32 = 0x3730a3; // indigo-800
const ACCENT_DARK: u32 = 0x818cf8; // indigo-400
const ACCENT_DARK_HOVER: u32 = 0xa5b4fc; // indigo-300
const ACCENT_DARK_ACTIVE: u32 = 0x6366f1; // indigo-500

/// 统一的尺寸令牌：更舒展的留白、更大的圆角、更清晰的层级。
fn refine(mut t: Theme, accent: Color, hover: Color, active: Color) -> Theme {
    t.accent = accent;
    t.accent_hover = hover;
    t.accent_active = active;
    t.ring = accent.alpha(0.28);
    t.selection = accent.alpha(0.18);

    // 圆角：小控件 5，按钮/输入 8，卡片 14 —— 更柔和现代。
    t.radius_sm = 5.0;
    t.radius = 8.0;
    t.radius_lg = 14.0;

    // 间距与行高：略微加大，减少拥挤感。
    t.spacing = 9.0;
    t.row_height = 30.0;
    t.control_height = 34.0;
    t.control_height_sm = 26.0;
    t.control_height_lg = 42.0;

    t
}

/// 浅色主题：Slate 冷灰，干净克制。
pub fn light() -> Theme {
    refine(
        Theme::light().with_base_color(BaseColor::Slate),
        Color::hex(ACCENT_LIGHT),
        Color::hex(ACCENT_LIGHT_HOVER),
        Color::hex(ACCENT_LIGHT_ACTIVE),
    )
}

/// 深色主题：Slate 冷灰，低对比不刺眼。
pub fn dark() -> Theme {
    refine(
        Theme::dark().with_base_color(BaseColor::Slate),
        Color::hex(ACCENT_DARK),
        Color::hex(ACCENT_DARK_HOVER),
        Color::hex(ACCENT_DARK_ACTIVE),
    )
}
