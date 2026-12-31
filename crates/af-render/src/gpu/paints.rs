use bytemuck::Zeroable;

use crate::{Color, Gradient, GradientPosition, GradientStop, Paint, Shape};

use super::{Image, Renderer, Vertex, bind, encode, premultiply, upload};

/// 可复用的多色标纹理，始终在线性预乘空间插值。
pub struct GradientRamp(Image);

impl Renderer {
    /// 以递增顺序提供两个或更多色标。首尾色可延伸到 0 和 1。
    pub fn gradient(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        stops: &[GradientStop],
    ) -> Result<GradientRamp, String> {
        if stops.len() < 2
            || stops.iter().any(|s| !(0. ..=1.).contains(&s.at))
            || stops.windows(2).any(|pair| pair[0].at > pair[1].at)
        {
            return Err("gradient stops must be ordered in 0..=1".into());
        }
        // 1024 像素色带可复用现有纹理批次，亚像素级色标变化需要直接求值。
        const SAMPLES: u32 = 1024;
        let mut index = 0;
        let data: Vec<u8> = (0..SAMPLES)
            .flat_map(|i| {
                let u = i as f32 / (SAMPLES - 1) as f32;
                while index + 1 < stops.len() - 1 && u >= stops[index + 1].at {
                    index += 1;
                }
                let [a, b] = [stops[index], stops[index + 1]];
                let t = if a.at == b.at {
                    f32::from(u >= a.at)
                } else {
                    ((u - a.at) / (b.at - a.at)).clamp(0., 1.)
                };
                let a = premultiply(a.color);
                let b = premultiply(b.color);
                let [r, g, b, alpha] =
                    std::array::from_fn(|channel| a[channel] + t * (b[channel] - a[channel]));
                [
                    encode(r),
                    encode(g),
                    encode(b),
                    (alpha * 255.).round() as u8,
                ]
            })
            .collect();
        let texture = upload(device, queue, [SAMPLES, 1], &data);
        Ok(GradientRamp(bind(
            device,
            &self.layout,
            &self.sampler,
            &texture.create_view(&Default::default()),
        )))
    }
}

fn finite_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() { value } else { fallback }
}

fn sanitize_scale(scale: f32) -> f32 {
    finite_or(scale, 1.0).max(0.0)
}

fn sanitize_non_negative_px(dip: f32, scale: f32) -> f32 {
    finite_or(finite_or(dip, 0.0).max(0.0) * scale, 0.0)
}

fn sanitize_params([x, y, u, v]: [f32; 4]) -> [f32; 4] {
    [
        finite_or(x, 0.0),
        finite_or(y, 0.0),
        finite_or(u, 0.0),
        finite_or(v, 0.0),
    ]
}

enum PaintData {
    Solid(Color),
    Outline {
        color: Color,
        width_dip: f32,
    },
    Linear {
        from: [f32; 2],
        to: [f32; 2],
        stops: Gradient,
    },
    Radial {
        center: [f32; 2],
        radii: [f32; 2],
        stops: Gradient,
    },
    Image,
    Ramp {
        position: GradientPosition,
        dither: bool,
    },
    Backdrop {
        tint: Color,
        blur_dip: f32,
    },
}

fn build_paint_vertex(paint: PaintData, scale: f32) -> Vertex {
    let scale = sanitize_scale(scale);
    let mut base = Vertex::zeroed();
    match paint {
        PaintData::Solid(color) => {
            base.colors = [premultiply(color); 3];
        }
        PaintData::Outline { color, width_dip } => {
            base.colors = [premultiply(color); 3];
            base.style = [0., 5., 0., sanitize_non_negative_px(width_dip, scale)];
        }
        PaintData::Linear {
            from: [x, y],
            to: [u, v],
            stops,
        }
        | PaintData::Radial {
            center: [x, y],
            radii: [u, v],
            stops,
        } => {
            let kind = if matches!(paint, PaintData::Linear { .. }) {
                1.
            } else {
                2.
            };
            base.style = [0., kind, finite_or(stops.middle, 0.5).clamp(0.0, 1.0), 0.];
            base.params = sanitize_params([x, y, u, v]);
            base.colors = stops.colors.map(premultiply);
        }
        PaintData::Image => {
            base.style[1] = 3.;
        }
        PaintData::Ramp { position, dither } => {
            let (kind, params) = match position {
                GradientPosition::Linear {
                    from: [x, y],
                    to: [u, v],
                } => (6., [x, y, u, v]),
                GradientPosition::Radial {
                    center: [x, y],
                    radii: [u, v],
                } => (7., [x, y, u, v]),
            };
            base.style = [0., kind, f32::from(dither), 0.];
            base.params = sanitize_params(params);
        }
        PaintData::Backdrop { tint, blur_dip } => {
            base.style = [0., 4., 0., sanitize_non_negative_px(blur_dip, scale)];
            base.colors = [premultiply(tint); 3];
        }
    }
    base
}

pub(super) fn prepare_paint<'a>(
    blank: &'a Image,
    paint: Paint<'a>,
    scale: f32,
) -> (Vertex, &'a Image) {
    let (data, image) = match paint {
        Paint::Solid(color) => (PaintData::Solid(color), blank),
        Paint::Outline { color, width_dip } => (PaintData::Outline { color, width_dip }, blank),
        Paint::Linear { from, to, stops } => (PaintData::Linear { from, to, stops }, blank),
        Paint::Radial {
            center,
            radii,
            stops,
        } => (
            PaintData::Radial {
                center,
                radii,
                stops,
            },
            blank,
        ),
        Paint::Image(image) => (PaintData::Image, image),
        Paint::Ramp {
            ramp,
            position,
            dither,
        } => (PaintData::Ramp { position, dither }, &ramp.0),
        Paint::Backdrop {
            source,
            tint,
            blur_dip,
        } => (PaintData::Backdrop { tint, blur_dip }, source),
    };
    (build_paint_vertex(data, scale), image)
}

pub(super) fn prepare_shape(vertex: &mut Vertex, shape: Shape, scale: f32) {
    let scale = sanitize_scale(scale);
    vertex.shape = match shape {
        Shape::Rectangle { radius_dip } => {
            [0., sanitize_non_negative_px(radius_dip, scale), 0., 0.]
        }
        Shape::Ellipse => [1., 0., 0., 0.],
        Shape::Ring { width_dip } => [2., sanitize_non_negative_px(width_dip, scale), 0., 0.],
        Shape::Arc {
            width_dip,
            start,
            sweep,
            round,
        } => {
            let width_px = sanitize_non_negative_px(width_dip, scale);
            let start = finite_or(start, 0.0);
            let sweep = finite_or(sweep, 0.0);
            let start = if sweep < 0. {
                finite_or(start + sweep, 0.0)
            } else {
                start
            };
            [
                if round { 4. } else { 3. },
                width_px,
                start,
                sweep.abs().min(std::f32::consts::TAU),
            ]
        }
        Shape::Superellipse { exponent } => [5., finite_or(exponent, 2.0).clamp(2., 12.), 0., 0.],
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_vertex_finite(vertex: &Vertex) {
        assert!(
            vertex.shape.iter().all(|v| v.is_finite()),
            "non-finite shape: {:?}",
            vertex.shape
        );
        assert!(
            vertex.style.iter().all(|v| v.is_finite()),
            "non-finite style: {:?}",
            vertex.style
        );
        assert!(
            vertex.params.iter().all(|v| v.is_finite()),
            "non-finite params: {:?}",
            vertex.params
        );
    }

    #[test]
    fn non_finite_paint_and_shape_inputs_are_sanitized() {
        let non_finite = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY];
        let color = [120, 180, 240, 255];

        for bad in non_finite {
            for scale in [bad, -2.0, 1.5] {
                let gradient = Gradient {
                    colors: [color; 3],
                    middle: bad,
                };
                let paints = [
                    PaintData::Outline {
                        color,
                        width_dip: bad,
                    },
                    PaintData::Linear {
                        from: [bad, bad],
                        to: [bad, bad],
                        stops: gradient,
                    },
                    PaintData::Radial {
                        center: [bad, bad],
                        radii: [bad, bad],
                        stops: gradient,
                    },
                    PaintData::Ramp {
                        position: GradientPosition::Linear {
                            from: [bad, bad],
                            to: [bad, bad],
                        },
                        dither: true,
                    },
                    PaintData::Ramp {
                        position: GradientPosition::Radial {
                            center: [bad, bad],
                            radii: [bad, bad],
                        },
                        dither: false,
                    },
                    PaintData::Backdrop {
                        tint: color,
                        blur_dip: bad,
                    },
                ];
                let shapes = [
                    Shape::Rectangle { radius_dip: bad },
                    Shape::Ellipse,
                    Shape::Ring { width_dip: bad },
                    Shape::Arc {
                        width_dip: bad,
                        start: bad,
                        sweep: bad,
                        round: true,
                    },
                    Shape::Arc {
                        width_dip: bad,
                        start: 1.0,
                        sweep: -bad,
                        round: false,
                    },
                    Shape::Superellipse { exponent: bad },
                ];

                for paint in paints {
                    let base = build_paint_vertex(paint, scale);
                    assert_vertex_finite(&base);
                    for shape in shapes {
                        let mut vertex = base;
                        prepare_shape(&mut vertex, shape, scale);
                        assert_vertex_finite(&vertex);
                    }
                }
            }
        }

        let mut superellipse = Vertex::zeroed();
        prepare_shape(
            &mut superellipse,
            Shape::Superellipse { exponent: f32::NAN },
            1.0,
        );
        assert_eq!(superellipse.shape[1], 2.0);

        let backdrop = build_paint_vertex(
            PaintData::Backdrop {
                tint: color,
                blur_dip: -4.0,
            },
            2.0,
        );
        assert_eq!(backdrop.style[3], 0.0);
    }
}
