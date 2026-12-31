//! 取词计划和结果仲裁。提供器的执行、超时和取消由调用方负责。

use serde::{Deserialize, Serialize};

use crate::local::Confidence;

pub const PREFERRED_MINIMUM_SCORE: u8 = 80;
pub const WORD_TIMING_PREFER_MIN_SCORE: u8 = 70;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Source {
    #[serde(rename = "Netease")]
    NetEase,
    #[serde(rename = "NeteaseSearch")]
    NetEaseSearch,
    #[serde(rename = "LRCLIB")]
    Lrclib,
    #[serde(rename = "QQMusic")]
    QqMusic,
    Kugou,
    SodaMusic,
}

impl Source {
    pub fn id(self) -> &'static str {
        match self {
            Self::NetEase => "Netease",
            Self::NetEaseSearch => "NeteaseSearch",
            Self::Lrclib => "LRCLIB",
            Self::QqMusic => "QQMusic",
            Self::Kugou => "Kugou",
            Self::SodaMusic => "SodaMusic",
        }
    }

    pub const fn supports_word_timing(self) -> bool {
        !matches!(self, Self::Lrclib)
    }

    pub(crate) fn matches_playback(self, playback_source: &str) -> bool {
        let aliases: &[&str] = match self {
            Self::NetEase | Self::NetEaseSearch => &["cloudmusic", "netease", "163music"],
            Self::Lrclib => &[],
            Self::QqMusic => &["qqmusic"],
            Self::Kugou => &["kugou", "kgmusic"],
            Self::SodaMusic => &["sodamusic", "汽水音乐"],
        };
        aliases.iter().any(|alias| playback_source.contains(alias))
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OnlineRule {
    #[default]
    Default,
    Sequential,
    ParallelOrdered,
    ParallelFirstAvailable,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalMode {
    #[default]
    Disabled,
    First,
    FallbackOnly,
}

/// 缺失启用列表表示启用已注册来源，显式空列表表示全部关闭。
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct SourceSettings {
    pub enabled_source_ids: Option<Vec<String>>,
    pub priority_source_ids: Vec<String>,
    pub online_rule: OnlineRule,
    pub local_mode: LocalMode,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OnlinePlan {
    pub rule: OnlineRule,
    pub preferred: Option<Source>,
    pub sources: Vec<Source>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub prefer_word_by_word: bool,
}

impl SourceSettings {
    /// 来源注册顺序用于默认备用阶段和未指定手动顺序的来源。
    pub fn online_plan(&self, registered: &[Source]) -> OnlinePlan {
        let mut sources = Vec::new();
        if self.online_rule != OnlineRule::Default {
            for id in &self.priority_source_ids {
                if let Some(&source) = registered.iter().find(|source| source.id() == id.trim())
                    && !sources.contains(&source)
                {
                    sources.push(source);
                }
            }
        }
        for &source in registered {
            if !sources.contains(&source) {
                sources.push(source);
            }
        }
        if let Some(enabled) = &self.enabled_source_ids {
            sources.retain(|source| enabled.iter().any(|id| id.trim() == source.id()));
        }
        let preferred = (self.online_rule == OnlineRule::Default
            && sources.contains(&Source::QqMusic))
        .then_some(Source::QqMusic);
        sources.retain(|source| Some(*source) != preferred);
        OnlinePlan {
            rule: self.online_rule,
            preferred,
            sources,
            prefer_word_by_word: false,
        }
    }
}

/// 已完成来源的结果。临时失败由缺失的结果表示，交由重试策略处理。
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum Outcome {
    Available {
        score: u8,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        has_word_timing: bool,
    },
    ConfirmedNoLyrics {
        score: u8,
    },
}

impl Outcome {
    fn score(self) -> u8 {
        match self {
            Self::Available { score, .. } | Self::ConfirmedNoLyrics { score } => score,
        }
    }

    pub fn available(self) -> bool {
        matches!(self, Self::Available { .. })
    }

    pub fn has_word_timing(self) -> bool {
        matches!(
            self,
            Self::Available {
                has_word_timing: true,
                ..
            }
        )
    }
}

impl OnlinePlan {
    /// 默认优先源返回可用正文且达到门槛时，可以直接结束在线阶段；
    /// 开启逐字优先时仅逐字正文可提前收口，`ConfirmedNoLyrics` 不提前终止以免截胡他源真歌词。
    pub fn accepts_preferred(&self, result: OnlineResult) -> bool {
        if self.preferred != Some(result.source)
            || !result.outcome.available()
            || result.outcome.score() < PREFERRED_MINIMUM_SCORE
        {
            return false;
        }
        !self.prefer_word_by_word || result.outcome.has_word_timing()
    }

    /// 判断优先源是否已达到高分可用正文门槛，可先快速上屏（逐字优先时允许后续短窗口平滑升级）。
    pub fn fast_publishable_preferred(&self, result: OnlineResult) -> bool {
        self.preferred == Some(result.source)
            && result.outcome.available()
            && result.outcome.score() >= PREFERRED_MINIMUM_SCORE
    }

    /// 在默认在线规则下判断当前最佳可用结果是否已不可能被仍在途的来源击败，用于提前结束慢源等待。
    pub fn is_unbeatable_online(
        &self,
        completed: &[OnlineResult],
        pending: &[Source],
        playback_source: &str,
    ) -> Option<OnlineResult> {
        if self.rule != OnlineRule::Default {
            return None;
        }
        let selected = choose_online(self, completed, playback_source)?;
        if !selected.outcome.available() {
            return None;
        }
        let pb = playback_source.to_lowercase();
        let has_pending_playback = pending.iter().any(|source| source.matches_playback(&pb));
        let unbeatable = if self.prefer_word_by_word {
            let has_pending_word = pending.iter().any(|source| source.supports_word_timing());
            (selected.outcome.has_word_timing() && selected.source.matches_playback(&pb))
                || (selected.outcome.has_word_timing()
                    && selected.outcome.score() >= WORD_TIMING_PREFER_MIN_SCORE
                    && !has_pending_word)
                || (selected.outcome.has_word_timing()
                    && selected.outcome.score() == 100
                    && !has_pending_playback)
                || (!selected.outcome.has_word_timing()
                    && selected.source.matches_playback(&pb)
                    && !has_pending_word)
        } else {
            selected.source.matches_playback(&pb)
                || (selected.outcome.score() == 100 && !has_pending_playback)
        };
        unbeatable.then_some(selected)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OnlineResult {
    pub source: Source,
    pub outcome: Outcome,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LocalEvidence {
    pub score: u8,
    pub confidence: Confidence,
}

impl From<&crate::local::LocalMatch> for LocalEvidence {
    fn from(found: &crate::local::LocalMatch) -> Self {
        Self {
            score: found.score,
            confidence: found.confidence,
        }
    }
}

/// 选择已完成在线阶段的结果。并行抢先模式使用完成顺序，其余按计划顺序裁决。
pub fn choose_online(
    plan: &OnlinePlan,
    completed: &[OnlineResult],
    playback_source: &str,
) -> Option<OnlineResult> {
    let lookup = |source| {
        completed
            .iter()
            .find(|result| result.source == source)
            .copied()
    };
    let preferred = plan.preferred.and_then(lookup);
    let ordered = || {
        plan.preferred
            .into_iter()
            .chain(plan.sources.iter().copied())
            .filter_map(lookup)
    };
    if plan.rule == OnlineRule::Default {
        if preferred.is_some_and(|result| plan.accepts_preferred(result)) {
            return preferred;
        }
        let playback_source = playback_source.to_lowercase();
        let current_playback_available = ordered().find(|result| {
            result.outcome.available() && result.source.matches_playback(&playback_source)
        });
        if plan.prefer_word_by_word {
            if current_playback_available.is_some_and(|result| result.outcome.has_word_timing()) {
                return current_playback_available;
            }
            if let Some(best_word) = ordered()
                .filter(|result| {
                    result.outcome.has_word_timing()
                        && result.outcome.score() >= WORD_TIMING_PREFER_MIN_SCORE
                })
                .min_by_key(|result| std::cmp::Reverse(result.outcome.score()))
            {
                return Some(best_word);
            }
            if preferred.is_some_and(|result| {
                result.outcome.available() && result.outcome.score() >= PREFERRED_MINIMUM_SCORE
            }) {
                return preferred;
            }
        }
        return current_playback_available
            .or_else(|| {
                ordered()
                    .filter(|result| result.outcome.available())
                    .min_by_key(|result| std::cmp::Reverse(result.outcome.score()))
            })
            .or_else(|| ordered().find(|result| result.source.matches_playback(&playback_source)))
            .or_else(|| ordered().min_by_key(|result| std::cmp::Reverse(result.outcome.score())));
    }

    let available = if plan.rule == OnlineRule::ParallelFirstAvailable {
        completed
            .iter()
            .copied()
            .find(|result| result.outcome.available() && plan.sources.contains(&result.source))
    } else {
        ordered().find(|result| result.outcome.available())
    };
    available.or_else(|| ordered().next())
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "selection", rename_all = "snake_case", deny_unknown_fields)]
pub enum Selection {
    Local,
    Online { result: OnlineResult },
    TemporaryFailure,
}

/// 判断是否采纳本地结果。存在反证的本地结果仅在在线没有正文时兜底。
pub fn choose_result(
    mode: LocalMode,
    local: Option<LocalEvidence>,
    online: Option<OnlineResult>,
) -> Selection {
    if mode != LocalMode::Disabled
        && let Some(local) = local
        && (online.is_none_or(|result| !result.outcome.available())
            || mode == LocalMode::First
                && (local.confidence == Confidence::Corroborated
                    || local.confidence == Confidence::TitleOnly
                        && online.is_some_and(|result| {
                            local.score > result.outcome.score().saturating_add(20)
                        })))
    {
        return Selection::Local;
    }
    online.map_or(Selection::TemporaryFailure, |result| Selection::Online {
        result,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn avail(source: Source, score: u8, has_word_timing: bool) -> OnlineResult {
        OnlineResult {
            source,
            outcome: Outcome::Available {
                score,
                has_word_timing,
            },
        }
    }

    #[test]
    fn word_by_word_preference_prevents_lrc_from_hijacking_high_confidence_syllable_source() {
        let mut plan = SourceSettings::default().online_plan(&[
            Source::QqMusic,
            Source::NetEase,
            Source::Kugou,
            Source::Lrclib,
        ]);
        plan.prefer_word_by_word = true;

        // 网易云 LRC（100）不应截胡 QQMusic QRC（78）。
        let completed = [
            avail(Source::QqMusic, 78, true),
            avail(Source::NetEase, 100, false),
        ];
        assert_eq!(
            choose_online(&plan, &completed, "cloudmusic.exe").map(|r| r.source),
            Some(Source::QqMusic)
        );
        let mut line_plan = plan;
        line_plan.prefer_word_by_word = false;
        assert_eq!(
            choose_online(&line_plan, &completed, "cloudmusic.exe").map(|r| r.source),
            Some(Source::NetEase)
        );

        // 网易云自带逐字 YRC 时仍优先当前播放器来源。
        let mut plan = line_plan;
        plan.prefer_word_by_word = true;
        let both_word = [
            avail(Source::QqMusic, 78, true),
            avail(Source::NetEase, 100, true),
        ];
        assert_eq!(
            choose_online(&plan, &both_word, "cloudmusic.exe").map(|r| r.source),
            Some(Source::NetEase)
        );

        // 优先源 QQMusic 仅返 LRC（95）或确认无歌词时均不可提前收口；均无逐字则回落 QQ 可用正文。
        let qq_lrc = avail(Source::QqMusic, 95, false);
        assert!(!plan.accepts_preferred(qq_lrc));
        assert!(plan.accepts_preferred(avail(Source::QqMusic, 95, true)));
        assert!(!plan.accepts_preferred(OnlineResult {
            source: Source::QqMusic,
            outcome: Outcome::ConfirmedNoLyrics { score: 95 },
        }));
        assert_eq!(
            choose_online(&plan, &[qq_lrc, avail(Source::Kugou, 90, true)], "player")
                .map(|r| r.source),
            Some(Source::Kugou)
        );
        assert_eq!(
            choose_online(&plan, &[qq_lrc, avail(Source::Lrclib, 99, false)], "player")
                .map(|r| r.source),
            Some(Source::QqMusic)
        );

        // 低置信逐字源（65 < 70）不得截胡当前播放器的高分 LRC（100）。
        assert_eq!(
            choose_online(
                &plan,
                &[
                    avail(Source::QqMusic, 65, true),
                    avail(Source::NetEase, 100, false)
                ],
                "cloudmusic.exe"
            )
            .map(|r| r.source),
            Some(Source::NetEase)
        );
    }

    #[test]
    fn confirmed_no_lyrics_cannot_beat_available_lyrics_from_another_source() {
        let base_plan = SourceSettings::default().online_plan(&[
            Source::QqMusic,
            Source::NetEase,
            Source::Kugou,
            Source::Lrclib,
        ]);
        let qq_no_lyrics = OnlineResult {
            source: Source::QqMusic,
            outcome: Outcome::ConfirmedNoLyrics { score: 100 },
        };
        let ne_no_lyrics = OnlineResult {
            source: Source::NetEase,
            outcome: Outcome::ConfirmedNoLyrics { score: 100 },
        };
        let ne_available = avail(Source::NetEase, 95, false);
        let lrclib_available = avail(Source::Lrclib, 95, false);

        for prefer_word_by_word in [false, true] {
            let mut plan = SourceSettings::default().online_plan(&[
                Source::QqMusic,
                Source::NetEase,
                Source::Kugou,
                Source::Lrclib,
            ]);
            plan.prefer_word_by_word = prefer_word_by_word;

            // 优先源高分 ConfirmedNoLyrics 不得提前截胡，也不得击败其他源 Available。
            assert!(!plan.accepts_preferred(qq_no_lyrics));
            assert_eq!(
                choose_online(&plan, &[qq_no_lyrics, ne_available], "player"),
                Some(ne_available)
            );
            assert_eq!(
                choose_online(&plan, &[qq_no_lyrics, lrclib_available], "qqmusic.exe"),
                Some(lrclib_available)
            );

            // 当前播放器来源返回 ConfirmedNoLyrics(100) 不得击败其他源 Available(95)。
            assert_eq!(
                choose_online(&plan, &[ne_no_lyrics, lrclib_available], "cloudmusic.exe"),
                Some(lrclib_available)
            );
        }

        // 所有源均确认无歌词时仍保留高分或当前播放源的 ConfirmedNoLyrics。
        assert_eq!(
            choose_online(&base_plan, &[qq_no_lyrics, ne_no_lyrics], "cloudmusic.exe"),
            Some(ne_no_lyrics)
        );
    }

    #[test]
    fn supports_word_timing_and_fast_publishable_preferred() {
        assert!(!Source::Lrclib.supports_word_timing());
        for source in [
            Source::NetEase,
            Source::NetEaseSearch,
            Source::QqMusic,
            Source::Kugou,
            Source::SodaMusic,
        ] {
            assert!(source.supports_word_timing());
        }

        let mut plan = SourceSettings::default().online_plan(&[
            Source::QqMusic,
            Source::NetEase,
            Source::Kugou,
            Source::Lrclib,
        ]);
        plan.prefer_word_by_word = true;

        let qq_lrc_high = avail(Source::QqMusic, 80, false);
        let qq_lrc_low = avail(Source::QqMusic, 79, false);
        let qq_word = avail(Source::QqMusic, 90, true);
        let qq_no_lyrics = OnlineResult {
            source: Source::QqMusic,
            outcome: Outcome::ConfirmedNoLyrics { score: 100 },
        };
        let ne_lrc_high = avail(Source::NetEase, 100, false);

        assert!(!plan.accepts_preferred(qq_lrc_high));
        assert!(plan.fast_publishable_preferred(qq_lrc_high));
        assert!(!plan.fast_publishable_preferred(qq_lrc_low));
        assert!(plan.fast_publishable_preferred(qq_word));
        assert!(!plan.fast_publishable_preferred(qq_no_lyrics));
        assert!(!plan.fast_publishable_preferred(ne_lrc_high));
    }

    #[test]
    fn is_unbeatable_online_respects_word_timing_playback_and_rule() {
        let registered = [
            Source::QqMusic,
            Source::NetEase,
            Source::Kugou,
            Source::Lrclib,
        ];
        let mut word_plan = SourceSettings::default().online_plan(&registered);
        word_plan.prefer_word_by_word = true;

        // 逐字优先：当前播放器逐字结果不可击败（即使仍有其他逐字源在途）。
        let ne_word = avail(Source::NetEase, 85, true);
        assert_eq!(
            word_plan.is_unbeatable_online(
                &[ne_word],
                &[Source::Kugou, Source::Lrclib],
                "cloudmusic.exe"
            ),
            Some(ne_word)
        );

        // 逐字优先：非当前播放器高分逐字，若仅剩不支持逐字的 LRCLIB 则不可击败；仍有 NetEase 在途则需等待。
        let kg_word = avail(Source::Kugou, 90, true);
        assert_eq!(
            word_plan.is_unbeatable_online(&[kg_word], &[Source::Lrclib], "cloudmusic.exe"),
            Some(kg_word)
        );
        assert_eq!(
            word_plan.is_unbeatable_online(&[kg_word], &[Source::NetEase], "cloudmusic.exe"),
            None
        );

        // 逐字优先：100 分逐字仅在无当前播放源在途时不可击败。
        let kg_word_100 = avail(Source::Kugou, 100, true);
        assert_eq!(
            word_plan.is_unbeatable_online(&[kg_word_100], &[Source::NetEase], "player"),
            Some(kg_word_100)
        );
        assert_eq!(
            word_plan.is_unbeatable_online(&[kg_word_100], &[Source::NetEase], "cloudmusic.exe"),
            None
        );

        // 逐字优先：当前播放器 LRC 仅在无任何逐字源在途时不可击败。
        let ne_lrc = avail(Source::NetEase, 95, false);
        assert_eq!(
            word_plan.is_unbeatable_online(&[ne_lrc], &[Source::Kugou], "cloudmusic.exe"),
            None
        );
        assert_eq!(
            word_plan.is_unbeatable_online(&[ne_lrc], &[Source::Lrclib], "cloudmusic.exe"),
            Some(ne_lrc)
        );

        // 关闭逐字优先：当前播放器可用结果或无播放源在途时的 100 分结果即可提前收口。
        let line_plan = SourceSettings::default().online_plan(&registered);
        let kg_lrc_100 = avail(Source::Kugou, 100, false);
        assert_eq!(
            line_plan.is_unbeatable_online(&[ne_lrc], &[Source::Kugou], "cloudmusic.exe"),
            Some(ne_lrc)
        );
        assert_eq!(
            line_plan.is_unbeatable_online(&[kg_lrc_100], &[Source::NetEase], "player"),
            Some(kg_lrc_100)
        );
        assert_eq!(
            line_plan.is_unbeatable_online(&[kg_lrc_100], &[Source::NetEase], "cloudmusic.exe"),
            None
        );
        assert_eq!(
            line_plan.is_unbeatable_online(
                &[avail(Source::Kugou, 95, false)],
                &[Source::Lrclib],
                "player"
            ),
            None
        );

        // 非 Default 规则和 ConfirmedNoLyrics 均返回 None。
        let manual_plan = SourceSettings {
            online_rule: OnlineRule::ParallelOrdered,
            ..SourceSettings::default()
        }
        .online_plan(&registered);
        assert_eq!(
            manual_plan.is_unbeatable_online(&[ne_word], &[], "cloudmusic.exe"),
            None
        );
        assert_eq!(
            word_plan.is_unbeatable_online(
                &[OnlineResult {
                    source: Source::NetEase,
                    outcome: Outcome::ConfirmedNoLyrics { score: 100 },
                }],
                &[],
                "cloudmusic.exe"
            ),
            None
        );
    }
}
