//! 界面语言：启动时按系统首选语言选择中文或英文。
//!
//! 只做两件事：保存当前语言，以及给界面文案一个中文/英文二选一的入口。
//! 数据文件里的内容（页面名、条目名）属于用户数据，不在这里翻译。

use std::sync::atomic::{AtomicU8, Ordering};

use cpui::Locale;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Zh,
    En,
}

/// 0 = 中文，1 = 英文，255 = 尚未选择（按系统初始化）。
static LANG: AtomicU8 = AtomicU8::new(255);

fn code(lang: Lang) -> u8 {
    match lang {
        Lang::Zh => 0,
        Lang::En => 1,
    }
}

fn from_code(value: u8) -> Option<Lang> {
    match value {
        0 => Some(Lang::Zh),
        1 => Some(Lang::En),
        _ => None,
    }
}

/// 按系统首选语言决定初始语言：`zh*` 用中文，其余用英文。
///
/// 测试固定用中文，避免 windows-latest 等英文 CI 环境下中文用例与快照不稳定。
pub fn system_language() -> Lang {
    #[cfg(test)]
    {
        Lang::Zh
    }
    #[cfg(not(test))]
    {
        match cpui::preferred_languages()
            .into_iter()
            .find(|tag| !tag.trim().is_empty())
        {
            Some(tag) if tag.to_ascii_lowercase().starts_with("zh") => Lang::Zh,
            Some(_) => Lang::En,
            None => Lang::Zh,
        }
    }
}

/// 启动时按系统语言初始化；之后可由设置覆盖。
pub fn init() -> Lang {
    let lang = system_language();
    set(lang);
    lang
}

pub fn set(lang: Lang) {
    LANG.store(code(lang), Ordering::Relaxed);
}

pub fn current() -> Lang {
    if let Some(lang) = from_code(LANG.load(Ordering::Relaxed)) {
        return lang;
    }
    let lang = system_language();
    set(lang);
    lang
}

pub fn is_en() -> bool {
    current() == Lang::En
}

/// 固定文案二选一。
pub fn pick(zh: &'static str, en: &'static str) -> &'static str {
    if is_en() { en } else { zh }
}

/// 动态文案二选一（调用处已经格式化好两种语言）。
pub fn choose(zh: String, en: String) -> String {
    if is_en() { en } else { zh }
}

/// 框架自带文字（对话框按钮、清除按钮、提示等）跟随同一套语言。
pub fn locale() -> Locale {
    if is_en() {
        Locale::en()
    } else {
        Locale::zh_cn()
    }
}
