//! 离屏视觉导出同帧布局 JSON 诊断报告（`DebugReport`）。
//!
//! 复用各导出模块的既有布局矩形，自动检查：
//! - 父容器越界（`out_of_bounds`）
//! - 同级非预期重叠（`sibling_overlap`）
//! - 文本超宽省略/溢出风险（`text_overflow`，仅记录字符数与宽度，不落盘原始文本）
//! - 非法或缺失父容器的几何定义

use std::path::Path;

use af_render::{FontFamily, FontSystem, Rect as DipRect};
use af_widgets::measure_text_width_dip;
use serde::{Deserialize, Serialize};

const SCHEMA_VERSION: u32 = 1;
const EPS_DIP: f32 = 0.5;
const TEXT_OVERFLOW_EPS_DIP: f32 = 1.0;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(in crate::native) struct DipBounds {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl DipBounds {
    pub(in crate::native) fn from_rect(r: DipRect) -> Self {
        Self {
            x: round2(r.x),
            y: round2(r.y),
            w: round2(r.w),
            h: round2(r.h),
        }
    }

    pub(in crate::native) fn from_xywh(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self {
            x: round2(x),
            y: round2(y),
            w: round2(w),
            h: round2(h),
        }
    }

    fn is_valid(&self) -> bool {
        self.x.is_finite()
            && self.y.is_finite()
            && self.w.is_finite()
            && self.h.is_finite()
            && self.w > 0.0
            && self.h > 0.0
    }

    fn right(&self) -> f32 {
        self.x + self.w
    }

    fn bottom(&self) -> f32 {
        self.y + self.h
    }
}

impl From<DipRect> for DipBounds {
    fn from(r: DipRect) -> Self {
        Self::from_rect(r)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(in crate::native) struct TextMetrics {
    pub chars: usize,
    pub measured_width_dip: f32,
    pub available_width_dip: f32,
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(in crate::native) struct LayoutRegion {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    pub kind: String,
    pub bounds_dip: DipBounds,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<TextMetrics>,
    #[serde(skip)]
    allow_overlap: bool,
    #[serde(skip)]
    allow_truncate: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(in crate::native) struct OutOfBoundsIssue {
    pub region_id: String,
    pub parent_id: String,
    pub bounds_dip: DipBounds,
    pub parent_bounds_dip: DipBounds,
    /// `[left, top, right, bottom]` 各边越界距离（DIP，> 0 表示溢出）。
    pub overflow_dip: [f32; 4],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(in crate::native) struct LayoutWarning {
    pub kind: String,
    pub region_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub other_region_id: Option<String>,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(in crate::native) struct DebugReport {
    pub schema_version: u32,
    pub case_id: String,
    pub image: String,
    pub dpi: u32,
    pub scale: f32,
    pub canvas_dip: [f32; 2],
    pub canvas_px: [u32; 2],
    pub regions: Vec<LayoutRegion>,
    pub out_of_bounds: Vec<OutOfBoundsIssue>,
    pub warnings: Vec<LayoutWarning>,
}

impl DebugReport {
    pub(in crate::native) fn new(
        case_id: impl Into<String>,
        image: impl Into<String>,
        dpi: u32,
        canvas_dip: [f32; 2],
        canvas_px: [u32; 2],
    ) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            case_id: case_id.into(),
            image: image.into(),
            dpi,
            scale: round2(dpi.max(1) as f32 / 96.0),
            canvas_dip: [round2(canvas_dip[0]), round2(canvas_dip[1])],
            canvas_px,
            regions: Vec::new(),
            out_of_bounds: Vec::new(),
            warnings: Vec::new(),
        }
    }

    pub(in crate::native) fn push_region(
        &mut self,
        id: impl Into<String>,
        parent: Option<&str>,
        kind: impl Into<String>,
        bounds: DipRect,
    ) {
        self.regions.push(LayoutRegion {
            id: id.into(),
            parent: parent.map(str::to_owned),
            kind: kind.into(),
            bounds_dip: DipBounds::from_rect(bounds),
            text: None,
            allow_overlap: false,
            allow_truncate: false,
        });
    }

    pub(in crate::native) fn push_region_allow_overlap(
        &mut self,
        id: impl Into<String>,
        parent: Option<&str>,
        kind: impl Into<String>,
        bounds: DipRect,
    ) {
        self.regions.push(LayoutRegion {
            id: id.into(),
            parent: parent.map(str::to_owned),
            kind: kind.into(),
            bounds_dip: DipBounds::from_rect(bounds),
            text: None,
            allow_overlap: true,
            allow_truncate: false,
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::native) fn push_text_region(
        &mut self,
        id: impl Into<String>,
        parent: Option<&str>,
        kind: impl Into<String>,
        bounds: DipRect,
        text: &str,
        size_dip: f32,
        weight: u16,
        family: FontFamily<'_>,
        available_width_dip: f32,
        fonts: &mut FontSystem,
    ) {
        self.push_text_region_inner(
            id,
            parent,
            kind,
            bounds,
            text,
            size_dip,
            weight,
            family,
            available_width_dip,
            fonts,
            false,
        );
    }

    /// 记录允许跑马灯/长文本省略的文本区域（`finalize` 仍输出诊断 warning，`validate_gate` 放行）。
    #[allow(clippy::too_many_arguments)]
    pub(in crate::native) fn push_text_region_truncatable(
        &mut self,
        id: impl Into<String>,
        parent: Option<&str>,
        kind: impl Into<String>,
        bounds: DipRect,
        text: &str,
        size_dip: f32,
        weight: u16,
        family: FontFamily<'_>,
        available_width_dip: f32,
        fonts: &mut FontSystem,
    ) {
        self.push_text_region_inner(
            id,
            parent,
            kind,
            bounds,
            text,
            size_dip,
            weight,
            family,
            available_width_dip,
            fonts,
            true,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn push_text_region_inner(
        &mut self,
        id: impl Into<String>,
        parent: Option<&str>,
        kind: impl Into<String>,
        bounds: DipRect,
        text: &str,
        size_dip: f32,
        weight: u16,
        family: FontFamily<'_>,
        available_width_dip: f32,
        fonts: &mut FontSystem,
        allow_truncate: bool,
    ) {
        let measured = measure_text_width_dip(fonts, text, size_dip, weight, family);
        let available = available_width_dip.max(0.0);
        let truncated = measured > available + TEXT_OVERFLOW_EPS_DIP;
        self.regions.push(LayoutRegion {
            id: id.into(),
            parent: parent.map(str::to_owned),
            kind: kind.into(),
            bounds_dip: DipBounds::from_rect(bounds),
            text: Some(TextMetrics {
                chars: text.chars().count(),
                measured_width_dip: round2(measured),
                available_width_dip: round2(available),
                truncated,
            }),
            allow_overlap: false,
            allow_truncate,
        });
    }

    pub(in crate::native) fn finalize(&mut self) {
        self.out_of_bounds.clear();
        self.warnings.clear();

        let canvas = DipBounds::from_xywh(0.0, 0.0, self.canvas_dip[0], self.canvas_dip[1]);

        for region in &self.regions {
            if !region.bounds_dip.is_valid() {
                self.warnings.push(LayoutWarning {
                    kind: "invalid_bounds".into(),
                    region_id: region.id.clone(),
                    other_region_id: None,
                    message: format!(
                        "invalid bounds {:?} (expected finite positive width/height)",
                        region.bounds_dip
                    ),
                });
                continue;
            }

            let (parent_id, parent_bounds) = match region.parent.as_deref() {
                None => ("canvas", canvas),
                Some(pid) => match self.regions.iter().find(|r| r.id == pid) {
                    Some(parent) => (pid, parent.bounds_dip),
                    None => {
                        self.warnings.push(LayoutWarning {
                            kind: "missing_parent".into(),
                            region_id: region.id.clone(),
                            other_region_id: Some(pid.to_owned()),
                            message: format!("parent region '{pid}' not found"),
                        });
                        continue;
                    }
                },
            };

            if parent_bounds.is_valid() {
                let left = (parent_bounds.x - region.bounds_dip.x).max(0.0);
                let top = (parent_bounds.y - region.bounds_dip.y).max(0.0);
                let right = (region.bounds_dip.right() - parent_bounds.right()).max(0.0);
                let bottom = (region.bounds_dip.bottom() - parent_bounds.bottom()).max(0.0);
                if left > EPS_DIP || top > EPS_DIP || right > EPS_DIP || bottom > EPS_DIP {
                    self.out_of_bounds.push(OutOfBoundsIssue {
                        region_id: region.id.clone(),
                        parent_id: parent_id.to_owned(),
                        bounds_dip: region.bounds_dip,
                        parent_bounds_dip: parent_bounds,
                        overflow_dip: [round2(left), round2(top), round2(right), round2(bottom)],
                    });
                }
            }

            if let Some(metrics) = &region.text
                && metrics.truncated
            {
                self.warnings.push(LayoutWarning {
                    kind: "text_overflow".into(),
                    region_id: region.id.clone(),
                    other_region_id: None,
                    message: format!(
                        "measured text width {:.2} DIP exceeds available {:.2} DIP ({} chars)",
                        metrics.measured_width_dip, metrics.available_width_dip, metrics.chars
                    ),
                });
            }
        }

        // 同级非预期重叠检查（按相同 parent 分组，跳过 allow_overlap）。
        for i in 0..self.regions.len() {
            let a = &self.regions[i];
            if a.allow_overlap || !a.bounds_dip.is_valid() {
                continue;
            }
            for j in (i + 1)..self.regions.len() {
                let b = &self.regions[j];
                if b.allow_overlap || !b.bounds_dip.is_valid() || a.parent != b.parent {
                    continue;
                }
                let ox = a.bounds_dip.right().min(b.bounds_dip.right())
                    - a.bounds_dip.x.max(b.bounds_dip.x);
                let oy = a.bounds_dip.bottom().min(b.bounds_dip.bottom())
                    - a.bounds_dip.y.max(b.bounds_dip.y);
                if ox > EPS_DIP && oy > EPS_DIP {
                    self.warnings.push(LayoutWarning {
                        kind: "sibling_overlap".into(),
                        region_id: a.id.clone(),
                        other_region_id: Some(b.id.clone()),
                        message: format!(
                            "siblings overlap by {:.2}x{:.2} DIP under parent {:?}",
                            ox, oy, a.parent
                        ),
                    });
                }
            }
        }
    }

    /// 执行 `finalize` 并校验布局门禁：拦截越界、重叠、非法/缺失父容器与非预期文本截断。
    pub(in crate::native) fn validate_gate(&mut self) -> Result<(), Vec<String>> {
        self.finalize();
        let mut violations = Vec::new();

        for issue in &self.out_of_bounds {
            violations.push(format!(
                "out_of_bounds:{} parent={} overflow={:?}",
                issue.region_id, issue.parent_id, issue.overflow_dip
            ));
        }

        for warning in &self.warnings {
            match warning.kind.as_str() {
                "sibling_overlap" => {
                    let other = warning.other_region_id.as_deref().unwrap_or("");
                    violations.push(format!(
                        "sibling_overlap:{} other={} {}",
                        warning.region_id, other, warning.message
                    ));
                }
                "invalid_bounds" | "missing_parent" => {
                    violations.push(format!(
                        "{}:{} {}",
                        warning.kind, warning.region_id, warning.message
                    ));
                }
                "text_overflow" => {
                    let allow_truncate = self
                        .regions
                        .iter()
                        .find(|r| r.id == warning.region_id)
                        .is_some_and(|r| r.allow_truncate);
                    if !allow_truncate {
                        violations.push(format!("unexpected_text_overflow:{}", warning.region_id));
                    }
                }
                _ => {}
            }
        }

        if violations.is_empty() {
            Ok(())
        } else {
            Err(violations)
        }
    }

    pub(in crate::native) fn write_alongside_png(
        &mut self,
        directory: &Path,
        png_filename: &str,
    ) -> Result<String, String> {
        self.finalize();
        let json_name = Path::new(png_filename)
            .with_extension("json")
            .to_string_lossy()
            .into_owned();
        let payload = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(directory.join(&json_name), payload).map_err(|e| e.to_string())?;
        Ok(json_name)
    }
}

fn round2(v: f32) -> f32 {
    if v.is_finite() {
        (v * 100.0).round() / 100.0
    } else {
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_nested_layout_reports_zero_issues() {
        let mut report = DebugReport::new("unit", "clean.png", 144, [200.0, 100.0], [300, 150]);
        report.push_region(
            "card",
            None,
            "surface",
            DipRect::new(10.0, 10.0, 180.0, 80.0),
        );
        report.push_region(
            "card.cover",
            Some("card"),
            "image",
            DipRect::new(20.0, 20.0, 48.0, 48.0),
        );
        report.push_region(
            "card.text",
            Some("card"),
            "text",
            DipRect::new(76.0, 20.0, 100.0, 48.0),
        );
        report.finalize();
        assert!(report.out_of_bounds.is_empty());
        assert!(report.warnings.is_empty());

        let encoded = serde_json::to_string(&report).unwrap();
        let decoded: DebugReport = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.regions.len(), 3);
        assert_eq!(decoded.dpi, 144);
        assert_eq!(decoded.scale, 1.5);
    }

    #[test]
    fn detects_out_of_bounds_and_sibling_overlap_respecting_allow_overlap() {
        let mut report = DebugReport::new("unit", "issues.png", 96, [100.0, 100.0], [100, 100]);
        report.push_region(
            "parent",
            None,
            "panel",
            DipRect::new(10.0, 10.0, 80.0, 80.0),
        );
        report.push_region(
            "child.oob",
            Some("parent"),
            "control",
            DipRect::new(20.0, 20.0, 80.0, 20.0),
        );
        report.push_region(
            "child.overlap",
            Some("parent"),
            "control",
            DipRect::new(30.0, 25.0, 20.0, 20.0),
        );
        report.push_region_allow_overlap(
            "child.allowed",
            Some("parent"),
            "overlay",
            DipRect::new(20.0, 20.0, 50.0, 50.0),
        );
        report.finalize();

        assert_eq!(report.out_of_bounds.len(), 1);
        assert_eq!(report.out_of_bounds[0].region_id, "child.oob");
        assert_eq!(report.out_of_bounds[0].overflow_dip, [0.0, 0.0, 10.0, 0.0]);

        let overlaps: Vec<_> = report
            .warnings
            .iter()
            .filter(|w| w.kind == "sibling_overlap")
            .collect();
        assert_eq!(overlaps.len(), 1);
        assert_eq!(overlaps[0].region_id, "child.oob");
        assert_eq!(
            overlaps[0].other_region_id.as_deref(),
            Some("child.overlap")
        );
    }

    #[test]
    fn detects_text_overflow_without_leaking_raw_text() {
        let mut fonts = af_render::new_font_system();
        let mut report = DebugReport::new("unit", "text.png", 96, [120.0, 40.0], [120, 40]);
        let secret_title = "SECRET_TRACK_TITLE_SHOULD_NOT_APPEAR_IN_REPORT";
        report.push_text_region(
            "title",
            None,
            "text",
            DipRect::new(4.0, 4.0, 32.0, 18.0),
            secret_title,
            14.0,
            600,
            FontFamily::SansSerif,
            32.0,
            &mut fonts,
        );
        report.finalize();

        let text_warnings: Vec<_> = report
            .warnings
            .iter()
            .filter(|w| w.kind == "text_overflow")
            .collect();
        assert_eq!(text_warnings.len(), 1);
        let serialized = serde_json::to_string(&report).unwrap();
        assert!(!serialized.contains(secret_title));
    }

    #[test]
    fn validate_gate_blocks_oob_overlap_invalid_missing_parent_and_unexpected_truncation() {
        let mut fonts = af_render::new_font_system();
        let mut report = DebugReport::new("unit", "gate.png", 96, [120.0, 80.0], [120, 80]);
        report.push_region("parent", None, "panel", DipRect::new(4.0, 4.0, 80.0, 72.0));
        report.push_region(
            "child.oob",
            Some("parent"),
            "control",
            DipRect::new(10.0, 10.0, 84.0, 20.0),
        );
        report.push_region(
            "child.overlap",
            Some("parent"),
            "control",
            DipRect::new(20.0, 14.0, 20.0, 20.0),
        );
        report.push_region(
            "child.invalid",
            Some("parent"),
            "control",
            DipRect::new(0.0, 0.0, 0.0, 10.0),
        );
        report.push_region(
            "child.orphan",
            Some("nonexistent"),
            "control",
            DipRect::new(4.0, 4.0, 10.0, 10.0),
        );
        report.push_text_region(
            "title.unexpected",
            Some("parent"),
            "text",
            DipRect::new(8.0, 40.0, 24.0, 16.0),
            "LONG_UNEXPECTED_TEXT_OVERFLOW_SAMPLE",
            14.0,
            600,
            FontFamily::SansSerif,
            24.0,
            &mut fonts,
        );
        report.push_text_region_truncatable(
            "title.marquee",
            Some("parent"),
            "text",
            DipRect::new(8.0, 58.0, 24.0, 16.0),
            "LONG_MARQUEE_TEXT_ALLOWED_TO_TRUNCATE",
            14.0,
            600,
            FontFamily::SansSerif,
            24.0,
            &mut fonts,
        );

        let violations = report.validate_gate().expect_err("gate must fail");
        assert!(violations.iter().any(|v| {
            v == "out_of_bounds:child.oob parent=parent overflow=[0.0, 0.0, 10.0, 0.0]"
        }));
        assert!(
            violations
                .iter()
                .any(|v| v.starts_with("sibling_overlap:child.oob"))
        );
        assert!(
            violations
                .iter()
                .any(|v| v.starts_with("invalid_bounds:child.invalid"))
        );
        assert!(
            violations
                .iter()
                .any(|v| v.starts_with("missing_parent:child.orphan"))
        );
        assert!(
            violations
                .iter()
                .any(|v| v == "unexpected_text_overflow:title.unexpected")
        );
        assert!(!violations.iter().any(|v| v.contains("title.marquee")));
        // `finalize` 仍保留 truncatable 区域的诊断 warning。
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.kind == "text_overflow" && w.region_id == "title.marquee")
        );
    }

    #[test]
    fn validate_gate_allows_clean_layout_and_truncatable_text() {
        let mut fonts = af_render::new_font_system();
        let mut report = DebugReport::new("unit", "ok.png", 96, [120.0, 60.0], [120, 60]);
        report.push_region("card", None, "surface", DipRect::new(4.0, 4.0, 112.0, 52.0));
        report.push_text_region_truncatable(
            "card.title",
            Some("card"),
            "text",
            DipRect::new(10.0, 10.0, 32.0, 18.0),
            "LONG_SCROLLING_TITLE_WITH_MARQUEE",
            14.0,
            600,
            FontFamily::SansSerif,
            32.0,
            &mut fonts,
        );

        assert_eq!(report.validate_gate(), Ok(()));
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.kind == "text_overflow" && w.region_id == "card.title")
        );
        let serialized = serde_json::to_string(&report).unwrap();
        assert!(!serialized.contains("allow_truncate"));
    }
}
