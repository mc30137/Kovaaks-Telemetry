//! 全局中英文双语切换支持（`src/gui/i18n.rs`）。
//!
//! 采用编译期零分配静态字面量分派，点击顶部语言胶囊即可整应用瞬时切换中/英文。

/// 界面显示语言（默认中文，支持顶部一键切换中 / 英文）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum UiLang {
    #[default]
    Zh,
    En,
}

/// 零分配静态双语文案选择器
#[inline]
pub(crate) const fn tr(lang: UiLang, zh: &'static str, en: &'static str) -> &'static str {
    match lang {
        UiLang::Zh => zh,
        UiLang::En => en,
    }
}
