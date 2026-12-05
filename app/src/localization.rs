/// 界面文字按英文原文查 `zh-Hans.lproj/Localizable.strings`，没有译文时就用英文原文。
/// 系统按设备语言（或"设置"里给 Lectio 单独选的语言）挑 lproj。
pub fn tr(english: &str) -> String {
    #[cfg(target_os = "ios")]
    {
        use objc2_foundation::{NSBundle, NSString};
        let key = NSString::from_str(english);
        NSBundle::mainBundle()
            .localizedStringForKey_value_table(&key, Some(&key), None)
            .to_string()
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
