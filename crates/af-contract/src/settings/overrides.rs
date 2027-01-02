//! 插件独立覆写与任务栏独立岛形态/样式枚举（从 `settings.rs` 拆出）。

use serde::{Deserialize, Serialize};

use super::{AccentSource, SurfaceMode, normalize_text, validate_hex_color};

/// 插件独立强调色覆写（默认继承全局 `AppearanceSettings.accent_source`，按需独立覆写）。
#[derive(Clone, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum PluginAccentOverride {
    #[default]
    FollowGlobal,
    System,
    FromCover,
    Custom {
        hex: String,
    },
}

impl PluginAccentOverride {
    pub const fn is_follow_global(&self) -> bool {
        matches!(self, Self::FollowGlobal)
    }

    pub fn custom_hex(&self) -> Option<&str> {
        match self {
            Self::Custom { hex } => Some(hex.as_str()),
            _ => None,
        }
    }

    /// 结合全局强调色配置解析当前插件最终生效的 `(AccentSource, custom_hex)`。
    pub fn resolve_source<'a>(
        &'a self,
        global_source: AccentSource,
        global_hex: Option<&'a str>,
    ) -> (AccentSource, Option<&'a str>) {
        match self {
            Self::FollowGlobal => (global_source, global_hex),
            Self::System => (AccentSource::System, None),
            Self::FromCover => (AccentSource::FromCover, None),
            Self::Custom { hex } => (AccentSource::Custom, Some(hex.as_str())),
        }
    }

    pub(super) fn normalize(&mut self) -> Result<(), &'static str> {
        if let Self::Custom { hex } = self {
            normalize_text(hex)?;
            validate_hex_color(hex)?;
        }
        Ok(())
    }
}

/// 独立任务栏岛（性能监控、计时器）表面材质覆写。
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginSurfaceOverride {
    /// 跟随全局任务栏材质；全局为 `CoverBackdrop` 时自动回退为 `Frosted` 磨砂。
    #[default]
    FollowGlobal,
    Transparent,
    Frosted,
}

impl PluginSurfaceOverride {
    pub const ALL: [Self; 3] = [Self::FollowGlobal, Self::Transparent, Self::Frosted];

    /// 解析独立岛最终生效的 `SurfaceMode`（`FollowGlobal` 下 `CoverBackdrop` 回退 `Frosted`）。
    pub const fn resolve_for_standalone(self, global: SurfaceMode) -> SurfaceMode {
        match self {
            Self::FollowGlobal => match global {
                SurfaceMode::Transparent => SurfaceMode::Transparent,
                SurfaceMode::Frosted | SurfaceMode::CoverBackdrop => SurfaceMode::Frosted,
            },
            Self::Transparent => SurfaceMode::Transparent,
            Self::Frosted => SurfaceMode::Frosted,
        }
    }
}
