use objc2::MainThreadMarker;
use objc2_foundation::{NSString, NSUserDefaults};
use objc2_ui_kit::{UIApplication, UIUserInterfaceStyle, UIWindowScene};

/// App 的外观：跟随系统、浅色、深色。存在 UserDefaults：启动时书库还没打开就要用它定状态栏。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interface {
    System,
    Light,
    Dark,
}

const KEY: &str = "LectioInterfaceStyle";

impl Interface {
    pub const ALL: [Interface; 3] = [Interface::System, Interface::Light, Interface::Dark];

    pub fn stored() -> Interface {
        match NSUserDefaults::standardUserDefaults().integerForKey(&NSString::from_str(KEY)) {
            1 => Interface::Light,
            2 => Interface::Dark,
            _ => Interface::System,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Interface::System => "Automatic",
            Interface::Light => "Light",
            Interface::Dark => "Dark",
        }
    }

    pub fn style(self) -> UIUserInterfaceStyle {
        match self {
            Interface::System => UIUserInterfaceStyle::Unspecified,
            Interface::Light => UIUserInterfaceStyle::Light,
            Interface::Dark => UIUserInterfaceStyle::Dark,
        }
    }

    /// 存下并立刻作用到 App 的每个窗口。阅读器开着书时窗口外观归书的主题管，关书时再回到这里。
    pub fn save(self, mtm: MainThreadMarker) {
        let value = match self {
            Interface::System => 0,
            Interface::Light => 1,
            Interface::Dark => 2,
        };
        NSUserDefaults::standardUserDefaults().setInteger_forKey(value, &NSString::from_str(KEY));
        apply(mtm);
    }
}

/// 现在该不该是深色：选了浅色、深色就照选的，跟随系统时看窗口场景（场景不受窗口覆盖影响）。
pub fn dark(mtm: MainThreadMarker) -> bool {
    match Interface::stored() {
        Interface::Light => false,
        Interface::Dark => true,
        Interface::System => UIApplication::sharedApplication(mtm)
            .connectedScenes()
            .iter()
            .find_map(|scene| {
                let scene = scene.downcast_ref::<UIWindowScene>()?;
                Some(unsafe { scene.traitCollection().userInterfaceStyle() })
            })
            .is_some_and(|style| style == UIUserInterfaceStyle::Dark),
    }
}

pub fn apply(mtm: MainThreadMarker) {
    let style = Interface::stored().style();
    for scene in UIApplication::sharedApplication(mtm).connectedScenes() {
        let Some(scene) = scene.downcast_ref::<UIWindowScene>() else {
            continue;
        };
        for window in scene.windows() {
            window.setOverrideUserInterfaceStyle(style);
        }
    }
    crate::ios::set_status_bar_style(if dark(mtm) {
        gpui_ios::StatusBarContentStyle::Light
    } else {
        gpui_ios::StatusBarContentStyle::Dark
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RadioMotion {
    Still,
    Breathe,
}

impl RadioMotion {
    pub const ALL: [Self; 2] = [Self::Still, Self::Breathe];
    const KEY: &str = "LectioRadioMotion";

    pub fn stored() -> Self {
        match NSUserDefaults::standardUserDefaults().integerForKey(&NSString::from_str(Self::KEY)) {
            1 => Self::Breathe,
            _ => Self::Still,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Still => "Still",
            Self::Breathe => "Breathing",
        }
    }

    pub fn save(self) {
        let value = match self {
            Self::Still => 0,
            Self::Breathe => 1,
        };
        NSUserDefaults::standardUserDefaults()
            .setInteger_forKey(value, &NSString::from_str(Self::KEY));
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RadioStyle {
    Grid,
    CdPlayer,
    Tuner,
}

impl RadioStyle {
    pub const ALL: [Self; 3] = [Self::Grid, Self::CdPlayer, Self::Tuner];
    const KEY: &str = "LectioRadioStyle";

    pub fn stored() -> Self {
        match NSUserDefaults::standardUserDefaults().integerForKey(&NSString::from_str(Self::KEY)) {
            1 => Self::CdPlayer,
            2 => Self::Tuner,
            _ => Self::Grid,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Grid => "Grid",
            Self::CdPlayer => "CD Player",
            Self::Tuner => "FM Receiver",
        }
    }

    pub fn save(self) {
        let value = match self {
            Self::Grid => 0,
            Self::CdPlayer => 1,
            Self::Tuner => 2,
        };
        NSUserDefaults::standardUserDefaults()
            .setInteger_forKey(value, &NSString::from_str(Self::KEY));
    }
}
