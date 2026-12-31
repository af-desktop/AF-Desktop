use super::*;

#[test]
fn bars_keep_a_minimum_height_with_the_correct_anchor() {
    let levels = [0.0, 0.5, 1.0];
    let normal = layout(Style::Bars, &levels, Settings::default());
    let mirrored = layout(Style::MirroredBars, &levels, Settings::default());
    assert_eq!(normal.width_dip, 10.0);
    let (Shape::Rectangles(normal), Shape::Rectangles(mirrored)) = (normal.shape, mirrored.shape)
    else {
        panic!("Expected bar rectangles");
    };
    assert_eq!(normal[0].height_dip, 3.0);
    assert_eq!(normal[1].x_dip, 4.0);
    for (normal, mirrored) in normal.iter().zip(&mirrored) {
        assert_eq!(normal.y_dip + normal.height_dip, 26.0);
        assert_eq!(mirrored.y_dip + mirrored.height_dip / 2.0, 13.0);
        assert_eq!(normal.height_dip, mirrored.height_dip);
    }
    assert_eq!(normal[2].height_dip, 26.0);
}

#[test]
fn pixel_columns_quantize_levels_and_keep_one_dot_in_silence() {
    let layout = layout(Style::PixelBars, &[0.0, 0.5, 1.0], Settings::default());
    let Shape::Rectangles(dots) = layout.shape else {
        panic!("Expected pixel rectangles");
    };
    for (x, expected) in [(0.0, 1), (4.0, 5), (8.0, 9)] {
        assert_eq!(dots.iter().filter(|dot| dot.x_dip == x).count(), expected);
    }
    assert_eq!(dots[0].y_dip, 24.0);
    assert_eq!(dots.last().unwrap().y_dip, 0.0);
    assert!(dots.iter().all(|dot| dot.height_dip == 2.0));
}

#[test]
fn waveform_is_symmetric_and_keeps_interpolation_inside_content() {
    let layout = layout(
        Style::Waveform,
        &[0.0, 1.0, f32::NAN, 0.5],
        Settings::default(),
    );
    let Shape::Outline(outline) = layout.shape else {
        panic!("Expected waveform points");
    };
    let (upper, lower) = outline.split_at(outline.len() / 2);
    assert_eq!(upper.len(), 19);
    assert_eq!(
        upper[0],
        Point {
            x_dip: 0.0,
            y_dip: 13.0
        }
    );
    assert_eq!(upper[6].y_dip, 0.5);
    assert_eq!(upper[12].y_dip, 13.0);
    assert_eq!(upper.last().unwrap().x_dip, layout.width_dip);
    for (top, bottom) in upper.iter().zip(lower.iter().rev()) {
        assert_eq!(top.x_dip, bottom.x_dip);
        assert!((top.y_dip + bottom.y_dip - 26.0).abs() < 1e-12);
        assert!(top.y_dip >= 0.5 && bottom.y_dip <= 25.5);
    }
}
