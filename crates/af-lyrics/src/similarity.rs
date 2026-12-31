use std::collections::{HashMap, VecDeque};

// 按 WPF 固定依赖的 Jaro–Winkler 变体计算。按字符索引位置可避免逐个扫描匹配窗口。
pub(crate) fn jaro_winkler(left: &str, right: &str) -> f64 {
    if left.is_empty() || right.is_empty() {
        return 0.0;
    }
    if left == right {
        return 1.0;
    }
    let left: Vec<_> = left.encode_utf16().collect();
    let right: Vec<_> = right.encode_utf16().collect();
    let (shorter, longer) = if left.len() <= right.len() {
        (&left, &right)
    } else {
        (&right, &left)
    };
    let window = (longer.len() / 2).saturating_sub(1);
    let mut positions = HashMap::<_, VecDeque<_>>::new();
    for (index, &unit) in longer.iter().enumerate() {
        positions.entry(unit).or_default().push_back(index);
    }
    let mut paired = vec![false; longer.len()];
    let mut matches = Vec::new();
    for (index, unit) in shorter.iter().enumerate() {
        if let Some(positions) = positions.get_mut(unit) {
            while positions
                .front()
                .is_some_and(|&next| next < index.saturating_sub(window))
            {
                positions.pop_front();
            }
            if positions
                .front()
                .is_some_and(|&next| next <= index + window)
            {
                paired[positions.pop_front().unwrap()] = true;
                matches.push(unit);
            }
        }
    }
    if matches.is_empty() {
        return 0.0;
    }
    let transpositions = matches
        .iter()
        .copied()
        .zip(
            longer
                .iter()
                .zip(paired)
                .filter_map(|(unit, matched)| matched.then_some(unit)),
        )
        .filter(|(left, right)| left != right)
        .count()
        / 2;
    let count = matches.len() as f32;
    let jaro = f64::from(
        (count / shorter.len() as f32
            + count / longer.len() as f32
            + (count - transpositions as f32) / count)
            / 3.0,
    );
    if jaro > 0.7 {
        let prefix = shorter
            .iter()
            .zip(longer)
            .take_while(|(a, b)| a == b)
            .count();
        return jaro + 0.1_f64.min(1.0 / longer.len() as f64) * prefix as f64 * (1.0 - jaro);
    }
    jaro
}
