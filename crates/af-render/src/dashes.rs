use lyon::path::{Path, PathEvent, iterator::PathIterator, math::Point};

/// 在展平后的子路径上按实际距离推进虚线间隔，闭合接缝保留连接。
pub(crate) fn split(
    path: &Path,
    pattern: &[f32],
    offset: f32,
    tolerance: f32,
) -> Result<Path, String> {
    if pattern.is_empty()
        || !offset.is_finite()
        || pattern
            .iter()
            .any(|part| !part.is_finite() || *part < 0.001)
    {
        return Err("dash lengths must be finite and at least 0.001 DIP".into());
    }
    let count = pattern.len()
        * if pattern.len().is_multiple_of(2) {
            1
        } else {
            2
        };
    let length = |n: usize| f64::from(pattern[n % pattern.len()]);
    let period: f64 = (0..count).map(length).sum();
    let mut phase = f64::from(offset).rem_euclid(period);
    let mut first = 0;
    while phase >= length(first) && first + 1 < count {
        phase -= length(first);
        first += 1;
    }
    let mut builder = Path::builder();
    let mut points = Vec::new();
    for event in path.iter().flattened(tolerance.max(0.001)) {
        match event {
            PathEvent::Begin { at } => points.push(at),
            PathEvent::Line { to, .. } => points.push(to),
            PathEvent::End {
                first: start,
                close,
                ..
            } => {
                if close {
                    points.push(start);
                }
                let mut dash = first;
                let mut remaining = length(first) - phase;
                let mut line: Vec<Point> = Vec::new();
                let mut sections = Vec::new();
                for &[a, b] in points.array_windows() {
                    let distance = f64::from((b - a).length());
                    if !distance.is_finite() {
                        return Err("non-finite dash path".into());
                    }
                    let mut traveled = 0.;
                    while traveled < distance {
                        let advance = remaining.min(distance - traveled);
                        let next = traveled + advance;
                        if next == traveled || sections.len() > 250_000 {
                            return Err("dashed path exceeds subdivision budget".into());
                        }
                        if dash.is_multiple_of(2) {
                            if line.is_empty() {
                                line.push(a.lerp(b, (traveled / distance) as f32));
                            }
                            line.push(if next == distance {
                                b
                            } else {
                                a.lerp(b, (next / distance) as f32)
                            });
                        }
                        traveled = next;
                        remaining -= advance;
                        if remaining <= 1e-10 {
                            if !line.is_empty() {
                                sections.push(std::mem::take(&mut line));
                            }
                            dash = (dash + 1) % count;
                            remaining = length(dash);
                        }
                    }
                }
                if !line.is_empty() {
                    sections.push(line);
                }
                let joins_seam = close
                    && sections.first().and_then(|s| s.first()) == Some(&start)
                    && sections.last().and_then(|s| s.last()) == Some(&start);
                let closed = joins_seam && sections.len() == 1;
                if joins_seam && !closed {
                    let mut tail = sections.pop().unwrap();
                    tail.extend(sections[0].iter().copied().skip(1));
                    sections[0] = tail;
                }
                for section in sections {
                    builder.begin(section[0]);
                    let end = section.len() - usize::from(closed);
                    for &point in &section[1..end] {
                        builder.line_to(point);
                    }
                    builder.end(closed);
                }
                points.clear();
            }
            _ => unreachable!("flattened path has no curves"),
        }
    }
    Ok(builder.build())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn subpaths(path: &Path) -> Vec<(Vec<Point>, bool)> {
        let mut out = Vec::new();
        let mut current = Vec::new();
        for event in path.iter() {
            match event {
                PathEvent::Begin { at } => {
                    current.clear();
                    current.push(at);
                }
                PathEvent::Line { to, .. } => current.push(to),
                PathEvent::End { close, .. } => {
                    out.push((std::mem::take(&mut current), close));
                }
                _ => panic!("unexpected curve in dashed output"),
            }
        }
        out
    }

    fn polyline_len(points: &[Point], closed: bool) -> f32 {
        let mut sum: f32 = points.array_windows().map(|&[a, b]| (b - a).length()).sum();
        if closed && points.len() > 1 {
            sum += (*points.first().unwrap() - *points.last().unwrap()).length();
        }
        sum
    }

    #[test]
    fn rejects_empty_zero_negative_or_non_finite_patterns_and_offsets() {
        let mut b = Path::builder();
        b.begin([0., 0.].into());
        b.line_to([10., 0.].into());
        b.end(false);
        let line = b.build();

        assert!(split(&line, &[], 0., 0.1).is_err());
        assert!(split(&line, &[0., 4.], 0., 0.1).is_err());
        assert!(split(&line, &[4., 0.0005], 0., 0.1).is_err());
        assert!(split(&line, &[4., -2.], 0., 0.1).is_err());
        assert!(split(&line, &[f32::NAN, 2.], 0., 0.1).is_err());
        assert!(split(&line, &[f32::INFINITY, 2.], 0., 0.1).is_err());
        assert!(split(&line, &[4., 2.], f32::NAN, 0.1).is_err());
        assert!(split(&line, &[4., 2.], f32::NEG_INFINITY, 0.1).is_err());
    }

    #[test]
    fn empty_path_produces_no_subpaths() {
        let empty = Path::builder().build();
        let out = split(&empty, &[4., 2.], 0., 0.1).expect("empty path should succeed");
        assert!(subpaths(&out).is_empty());
    }

    #[test]
    fn odd_length_dash_pattern_doubles_to_alternating_cycle() {
        let mut b = Path::builder();
        b.begin([0., 0.].into());
        b.line_to([14., 0.].into());
        b.end(false);
        let line = b.build();

        // [4, 2, 1] 奇数长度倍增为 [4(实), 2(空), 1(实), 4(空), 2(实), 1(空)]，周期 14。
        let out = split(&line, &[4., 2., 1.], 0., 0.1).expect("odd pattern should succeed");
        let parts = subpaths(&out);
        assert_eq!(parts.len(), 3);
        let ranges: Vec<(f32, f32, bool)> = parts
            .iter()
            .map(|(pts, closed)| (pts[0].x, pts.last().unwrap().x, *closed))
            .collect();
        let expected = [(0., 4., false), (6., 7., false), (11., 13., false)];
        for ((ax, bx, closed), (ex_a, ex_b, ex_closed)) in ranges.into_iter().zip(expected) {
            assert_eq!(closed, ex_closed);
            assert!((ax - ex_a).abs() < 1e-4, "start {ax} != {ex_a}");
            assert!((bx - ex_b).abs() < 1e-4, "end {bx} != {ex_b}");
        }
    }

    #[test]
    fn closed_path_merges_seam_dash_while_open_polyline_keeps_endpoints_split() {
        let build_square = |closed: bool| {
            let mut b = Path::builder();
            b.begin([0., 0.].into());
            b.line_to([10., 0.].into());
            b.line_to([10., 10.].into());
            b.line_to([0., 10.].into());
            if !closed {
                b.line_to([0., 0.].into());
            }
            b.end(closed);
            b.build()
        };

        // 周长 40，pattern [6, 4]（周期 10），offset 2 -> 首段 [0..4] 与末段 [38..40] 在起点 (0,0) 相接。
        let closed_out = split(&build_square(true), &[6., 4.], 2., 0.1).unwrap();
        let closed_parts = subpaths(&closed_out);
        assert_eq!(closed_parts.len(), 4);
        assert!(closed_parts.iter().all(|(_, closed)| !*closed));
        assert!((polyline_len(&closed_parts[0].0, false) - 6.0).abs() < 1e-3);
        assert!(closed_parts[0].0.contains(&Point::new(0., 0.)));

        // 相同几何但未闭合（end(false)）时，首尾不跨起点合并，保持 5 段（4 + 6 + 6 + 6 + 2）。
        let open_out = split(&build_square(false), &[6., 4.], 2., 0.1).unwrap();
        let open_parts = subpaths(&open_out);
        assert_eq!(open_parts.len(), 5);
        assert!((polyline_len(&open_parts[0].0, false) - 4.0).abs() < 1e-3);
        assert!((polyline_len(&open_parts[4].0, false) - 2.0).abs() < 1e-3);

        // 单段实线覆盖整个闭合回路时，输出保留单个 close=true 子路径以维持拐角连接。
        let full_closed = split(&build_square(true), &[50., 10.], 0., 0.1).unwrap();
        let full_parts = subpaths(&full_closed);
        assert_eq!(full_parts.len(), 1);
        assert!(full_parts[0].1);
        assert!((polyline_len(&full_parts[0].0, true) - 40.0).abs() < 1e-3);
    }
}
