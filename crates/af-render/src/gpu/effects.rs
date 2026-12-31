use wgpu::util::DeviceExt;

use crate::{Effect, EffectSource};

use super::{CLEAR, Encoding, Layer, Renderer, Target, pass, premultiply, texture_binding};

impl Renderer {
    pub(super) fn apply_effect(
        &mut self,
        job: &mut Encoding<'_>,
        source: Target,
        lower: &Target,
        layer: Layer,
        effect: Option<&Effect>,
    ) -> Result<(Target, Option<Target>), String> {
        let Some(effect) = effect else {
            return Ok((source, None));
        };
        let (where_, output) = match *effect {
            Effect::Blur {
                source: where_,
                radius_dip,
            } => {
                let input = effect_input(where_, &source, lower);
                (where_, self.blur(job, input, radius_dip))
            }
            Effect::BlurSaturated {
                source: where_,
                radius_dip,
                saturation,
            } => {
                let input = effect_input(where_, &source, lower);
                (
                    where_,
                    self.blur_saturated(job, input, radius_dip, saturation),
                )
            }
            Effect::Bloom {
                source: where_,
                radius_dip,
                threshold,
                intensity,
            } => {
                let input = effect_input(where_, &source, lower);
                let threshold = finite(threshold, 1.);
                let strength = finite(intensity, 8.);
                if strength == 0. || threshold == 1. {
                    return Ok((source, None));
                }
                let bright = self.filter(
                    job,
                    input,
                    input,
                    [[1., 0., 0., threshold], [0.; 4], [0.; 4]],
                );
                let glow = self.blur(job, &bright, radius_dip);
                (
                    where_,
                    self.filter(
                        job,
                        input,
                        &glow,
                        [[2., 0., 0., strength], [0.; 4], [0.; 4]],
                    ),
                )
            }
            Effect::Glass {
                radius_dip,
                corner_dip,
                tint,
            } => {
                let blur = self.blur(job, lower, radius_dip);
                let r = layer.bounds;
                let params = [
                    [3., 0., 0., finite(corner_dip, r.w.min(r.h)) * job.scale],
                    [r.x, r.y, r.w, r.h].map(|v| v * job.scale),
                    premultiply(tint),
                ];
                (
                    EffectSource::Backdrop,
                    self.filter(job, &blur, lower, params),
                )
            }
            Effect::Wgsl {
                source: where_,
                ref program,
                params,
            } => {
                let input = effect_input(where_, &source, lower);
                (
                    where_,
                    self.custom_effect(job, input, layer, program, params, [[0.; 4]; 6])?,
                )
            }
            Effect::WgslWithData {
                source: where_,
                ref program,
                params,
                extra,
            } => {
                let input = effect_input(where_, &source, lower);
                (
                    where_,
                    self.custom_effect(job, input, layer, program, params, extra)?,
                )
            }
        };
        Ok(match where_ {
            EffectSource::Layer => (output, None),
            EffectSource::Backdrop => (source, Some(output)),
        })
    }

    fn blur(&mut self, job: &mut Encoding<'_>, image: &Target, radius_dip: f32) -> Target {
        let radius = finite(radius_dip, 96.) * job.scale;
        if radius == 0. {
            return image.clone();
        }
        let horizontal = self.filter(job, image, image, [[0., radius, 0., 0.], [0.; 4], [0.; 4]]);
        self.filter(
            job,
            &horizontal,
            &horizontal,
            [[0., 0., radius, 0.], [0.; 4], [0.; 4]],
        )
    }

    fn blur_saturated(
        &mut self,
        job: &mut Encoding<'_>,
        image: &Target,
        radius_dip: f32,
        saturation: f32,
    ) -> Target {
        let radius = finite(radius_dip, 96.) * job.scale;
        let sat = finite(saturation, 3.0);
        if radius == 0. && (sat - 1.0).abs() <= 1e-4 {
            return image.clone();
        }
        if radius == 0. {
            return self.filter(job, image, image, [[0., 0., 0., sat], [0.; 4], [0.; 4]]);
        }
        let horizontal = self.filter(job, image, image, [[0., radius, 0., 0.], [0.; 4], [0.; 4]]);
        self.filter(
            job,
            &horizontal,
            &horizontal,
            [[0., 0., radius, sat], [0.; 4], [0.; 4]],
        )
    }

    fn filter(
        &mut self,
        job: &mut Encoding<'_>,
        input: &Target,
        auxiliary: &Target,
        parameters: [[f32; 4]; 3],
    ) -> Target {
        let output = self.scratch(job);
        let pipeline = self.effects_pipeline(job.device).clone();
        let params = job
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("af-render effect parameters"),
                contents: bytemuck::cast_slice(&parameters),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let binding = job.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("af-render effect resources"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                texture_binding(0, &input.view),
                texture_binding(1, &auxiliary.view),
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: params.as_entire_binding(),
                },
            ],
        });
        {
            let mut render = pass(&mut job.encoder, &output.view, CLEAR);
            render.set_pipeline(&pipeline);
            render.set_bind_group(0, &binding, &[]);
            let [x, y, w, h] = job.region;
            render.set_scissor_rect(x, y, w, h);
            render.draw(0..3, 0..1);
        }
        output
    }
}

fn effect_input<'a>(source: EffectSource, layer: &'a Target, lower: &'a Target) -> &'a Target {
    match source {
        EffectSource::Layer => layer,
        EffectSource::Backdrop => lower,
    }
}

fn finite(value: f32, max: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0., max)
    } else {
        0.
    }
}
