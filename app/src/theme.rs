use gpui::{FontWeight, Rgba, rgb};

/// 阅读主题。
#[derive(PartialEq)]
pub struct Theme {
    /// 设置里按名字存主题。
    pub name: &'static str,
    pub background: u32,
    pub text: u32,
    /// 页眉、页码、图注。
    pub muted: u32,
    pub serif: bool,
    pub weight: FontWeight,
    pub heading_weight: FontWeight,
    /// 底色是深色：状态栏、玻璃按钮和面板跟着它取深浅。Light 外观下的 Quiet 也是深色。
    pub dark: bool,
}

impl Theme {
    pub fn background(&self) -> Rgba {
        rgb(self.background)
    }

    pub fn text(&self) -> Rgba {
        rgb(self.text)
    }

    pub fn muted(&self) -> Rgba {
        rgb(self.muted)
    }

    /// 出版方 CSS 的灰字落在正文色到底色之间：录屏里 #444 约在 17% 处（扉页副标题，第 2.6 秒），
    /// #555 约 27%（章节编号，第 4 秒），#666 约 37%（扉页作者和简介），每 0x11 深浅差 10%。
    pub fn grey(&self, level: u8) -> Rgba {
        let share = ((f32::from(level) - 39.0) / 170.0).clamp(0.0, 1.0);
        let (text, background) = (self.text(), self.background());
        let toward = |from: f32, to: f32| from + (to - from) * share;
        Rgba {
            r: toward(text.r, background.r),
            g: toward(text.g, background.g),
            b: toward(text.b, background.b),
            a: 1.0,
        }
    }
}

// 颜色取自录屏：第 52、72 秒“Themes & Settings”里的六个色块，和第 4–10 秒的 Calm 阅读页。
// 录屏被 HDR 整体压暗（白≈129，黑仍是 0），按 Original 色块为白、界面黑字为黑、γ≈1.21 还原，
// γ 用系统次要文字色（目录里的“Page”）校准。muted 没有直接样本的，按 Calm 里 muted 在
// 正文色和底色之间的位置（约 54%）推出。
pub const THEMES: [Theme; 6] = [
    Theme {
        name: "Original",
        background: 0xFFFFFF,
        text: 0x000000,
        muted: 0x8A8A8A,
        serif: false,
        weight: FontWeight::NORMAL,
        heading_weight: FontWeight::SEMIBOLD,
        dark: false,
    },
    Theme {
        name: "Quiet",
        background: 0x757579,
        text: 0xCDCDD1,
        muted: 0x9D9DA1,
        serif: false,
        weight: FontWeight::NORMAL,
        heading_weight: FontWeight::SEMIBOLD,
        dark: true,
    },
    Theme {
        name: "Paper",
        background: 0xF4F4F4,
        text: 0x3E3C3C,
        muted: 0xA0A0A0,
        serif: true,
        weight: FontWeight::NORMAL,
        heading_weight: FontWeight::SEMIBOLD,
        dark: false,
    },
    Theme {
        name: "Bold",
        background: 0xFFFFFF,
        text: 0x3C3A3E,
        muted: 0xA5A5A5,
        serif: false,
        weight: FontWeight::SEMIBOLD,
        heading_weight: FontWeight::BOLD,
        dark: false,
    },
    Theme {
        name: "Calm",
        background: 0xF2EDDF,
        text: 0x544D3E,
        muted: 0xA9A699,
        serif: false,
        // 录屏第 8 秒的正文竖笔平均 3.4px（3x），苹方 Regular 4.8px、Light 3.5px。
        weight: FontWeight::LIGHT,
        heading_weight: FontWeight::SEMIBOLD,
        dark: false,
    },
    Theme {
        name: "Focus",
        background: 0xFEFBF9,
        text: 0x2F2E26,
        muted: 0x9E9D97,
        serif: false,
        weight: FontWeight::NORMAL,
        heading_weight: FontWeight::SEMIBOLD,
        dark: false,
    },
];

// 外观选 Dark（或跟随到深色）时用的六个主题，字体和字重同上，只换颜色。录屏没有演示深色外观（清单 I19），
// 这些颜色按 iOS 26 Apple 图书深色下的样子取：Original、Bold 是纯黑底，其余是带着各自色调的深底，
// 字色压到不刺眼的亮度，muted 仍在字色和底色之间约 54% 处。
pub const DARK_THEMES: [Theme; 6] = [
    Theme {
        background: 0x000000,
        text: 0xDCDCDE,
        muted: 0x77777A,
        dark: true,
        ..THEMES[0]
    },
    Theme {
        background: 0x1C1C1E,
        text: 0x9A9AA0,
        muted: 0x58585C,
        dark: true,
        ..THEMES[1]
    },
    Theme {
        background: 0x1E1E1E,
        text: 0xC6C4C4,
        muted: 0x6C6B6B,
        dark: true,
        ..THEMES[2]
    },
    Theme {
        background: 0x000000,
        text: 0xF2F2F4,
        muted: 0x828284,
        dark: true,
        ..THEMES[3]
    },
    Theme {
        background: 0x2A2621,
        text: 0xCDC4B2,
        muted: 0x7A7367,
        dark: true,
        ..THEMES[4]
    },
    Theme {
        background: 0x1B1A17,
        text: 0xE4E0D4,
        muted: 0x7D7A73,
        dark: true,
        ..THEMES[5]
    },
];
