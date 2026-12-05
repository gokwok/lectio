/// 界面文字按英文原文查 lproj 里的 `Localizable.strings`，没有译文时就用英文原文。
/// 查哪个 lproj：「账户 › 语言」里选了就用选的，跟随系统时用系统按设备语言挑的。
pub fn tr(english: &str) -> String {
    #[cfg(target_os = "ios")]
    {
        use objc2_foundation::NSString;
        let key = NSString::from_str(english);
        STRINGS.with(|strings| {
            strings
                .borrow_mut()
                .get_or_insert_with(strings_bundle)
                .localizedStringForKey_value_table(&key, Some(&key), None)
                .to_string()
        })
    }
    #[cfg(not(target_os = "ios"))]
    english.to_owned()
}

/// 带数字的文字用 `{0}`、`{1}` 占位：中文语序可以和英文不同。
pub fn tr_numbers(english: &str, numbers: &[usize]) -> String {
    numbers
        .iter()
        .enumerate()
        .fold(tr(english), |text, (index, number)| {
            text.replace(&format!("{{{index}}}"), &number.to_string())
        })
}

#[cfg(target_os = "ios")]
thread_local! {
    /// 现在查字用的 lproj。换语言时清掉，下一次 `tr` 重新挑。
    static STRINGS: std::cell::RefCell<Option<objc2::rc::Retained<objc2_foundation::NSBundle>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(target_os = "ios")]
fn strings_bundle() -> objc2::rc::Retained<objc2_foundation::NSBundle> {
    use objc2_foundation::{NSBundle, NSString};
    let main = NSBundle::mainBundle();
    main.pathForResource_ofType(
        Some(&NSString::from_str(language_code())),
        Some(&NSString::from_str("lproj")),
    )
    .and_then(|path| NSBundle::bundleWithPath(&path))
    .unwrap_or(main)
}

/// 现在界面用的语言：`zh-Hans` 或 `en`。
#[cfg(target_os = "ios")]
fn language_code() -> &'static str {
    use objc2_foundation::{NSBundle, NSString, NSUserDefaults};
    let chosen = match Language::stored() {
        Language::Chinese => true,
        Language::English => false,
        // 跟随系统：App 自己的 AppleLanguages 去掉以后，这里读到的是设备的语言顺序。
        // 不用 NSBundle 启动时挑好的那个：启动时可能还选着别的语言。
        Language::System => {
            let main = NSBundle::mainBundle();
            let preferences = NSUserDefaults::standardUserDefaults()
                .stringArrayForKey(&NSString::from_str("AppleLanguages"));
            preferences
                .map(|preferences| {
                    NSBundle::preferredLocalizationsFromArray_forPreferences(
                        &main.localizations(),
                        Some(&preferences),
                    )
                })
                .unwrap_or_else(|| main.preferredLocalizations())
                .firstObject()
                .is_some_and(|code| code.to_string().starts_with("zh"))
        }
    };
    if chosen { "zh-Hans" } else { "en" }
}

/// 界面语言：跟随系统，或者单给 Lectio 选一种。存的就是 iOS「设置 › Lectio › 语言」用的 AppleLanguages，
/// 两边改的是同一个值。系统自己的界面（相册、键盘）要下次打开 Lectio 才换。
#[cfg(target_os = "ios")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    System,
    Chinese,
    English,
}

#[cfg(target_os = "ios")]
impl Language {
    pub const ALL: [Language; 3] = [Language::System, Language::Chinese, Language::English];

    pub fn stored() -> Language {
        use objc2_foundation::{NSArray, NSBundle, NSString, NSUserDefaults};
        let Some(bundle_id) = NSBundle::mainBundle().bundleIdentifier() else {
            return Language::System;
        };
        // 只看 App 自己那一份：标准查找会落到全局的设备语言上。
        let first = NSUserDefaults::standardUserDefaults()
            .persistentDomainForName(&bundle_id)
            .and_then(|domain| domain.objectForKey(&NSString::from_str("AppleLanguages")))
            .and_then(|languages| languages.downcast::<NSArray>().ok())
            .and_then(|languages| languages.firstObject())
            .and_then(|first| first.downcast::<NSString>().ok())
            .map(|first| first.to_string());
        match first.as_deref() {
            Some(code) if code.starts_with("zh") => Language::Chinese,
            Some(code) if code.starts_with("en") => Language::English,
            _ => Language::System,
        }
    }

    /// 语言用它自己的写法，不翻译：切到看不懂的语言后也找得回来。
    pub fn name(self) -> String {
        match self {
            Language::System => tr("Automatic"),
            Language::Chinese => "简体中文".to_owned(),
            Language::English => "English".to_owned(),
        }
    }

    /// 存下，Lectio 自己的字从下一次 `tr` 起就换。
    pub fn save(self) {
        use objc2_foundation::{NSArray, NSString, NSUserDefaults};
        let defaults = NSUserDefaults::standardUserDefaults();
        let key = NSString::from_str("AppleLanguages");
        match self {
            Language::System => defaults.removeObjectForKey(&key),
            Language::Chinese | Language::English => {
                let code = NSString::from_str(if self == Language::Chinese {
                    "zh-Hans"
                } else {
                    "en"
                });
                let languages = NSArray::from_retained_slice(&[code]);
                unsafe { defaults.setObject_forKey(Some(&languages), &key) };
            }
        }
        STRINGS.with(|strings| strings.borrow_mut().take());
    }

    /// 现在界面实际用的语言的名字：跟随系统时说明跟到了哪种。
    pub fn current_name() -> String {
        if language_code() == "zh-Hans" {
            Language::Chinese.name()
        } else {
            Language::English.name()
        }
    }
}
