//! 编译内嵌的品牌静态图标与开源许可声明，确保单可执行文件零外部文件依赖。

/// 深色主题品牌图标（PNG）。
pub const ICON_DARK_PNG: &[u8] = include_bytes!("../../../assets/icon_dark.png");

/// 浅色主题品牌图标（PNG）。
pub const ICON_LIGHT_PNG: &[u8] = include_bytes!("../../../assets/icon_light.png");

/// Windows 应用品牌图标（ICO）。
pub const APP_ICON_ICO: &[u8] = include_bytes!("../../../assets/af-desktop.ico");

/// 项目主开源许可证全文（GPL-3.0-only）。
pub const LICENSE_TEXT: &str = include_str!("../../../LICENSE");

/// 第三方依赖与设计参考开源声明全文。
pub const THIRD_PARTY_NOTICES_TEXT: &str = include_str!("../../../THIRD-PARTY-NOTICES.md");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_brand_assets_and_notices_are_valid() {
        assert!(ICON_DARK_PNG.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(ICON_LIGHT_PNG.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(APP_ICON_ICO.starts_with(&[0x00, 0x00, 0x01, 0x00]));
        assert!(LICENSE_TEXT.contains("GNU GENERAL PUBLIC LICENSE"));
        assert!(LICENSE_TEXT.contains("Version 3"));
        assert!(THIRD_PARTY_NOTICES_TEXT.contains("Third-Party Notices"));
        assert!(THIRD_PARTY_NOTICES_TEXT.contains("GPL-3.0-only"));
    }
}
