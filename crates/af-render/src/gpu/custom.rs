use wgpu::util::DeviceExt;

use super::{CLEAR, Encoding, Layer, Renderer, Target, fullscreen_pipeline, pass, texture_binding};

/// 已验证的本地 WGSL 效果。与编译它的设备绑定。
#[derive(Clone, Debug)]
pub struct ShaderEffect {
    device: wgpu::Device,
    pipeline: wgpu::RenderPipeline,
}

impl ShaderEffect {
    /// WGSL 提供 `fn effect(uv: vec2f, color: vec4f) -> vec4f`。
    /// `af_texture`、`af_sampler` 和 `af` 由固定接口注入。
    /// 调用方可以在后台线程等待编译并保留上一版有效资源。
    pub async fn compile(device: &wgpu::Device, source: &str) -> Result<Self, String> {
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let shader = format!("{}\n{}", include_str!("custom.wgsl"), source);
        let pipeline =
            fullscreen_pipeline(device, "af-render custom WGSL", &shader, "apply_effect");
        if let Some(error) = scope.pop().await {
            return Err(error.to_string());
        }
        Ok(Self {
            device: device.clone(),
            pipeline,
        })
    }
}

impl Renderer {
    pub(super) fn custom_effect(
        &mut self,
        job: &mut Encoding<'_>,
        input: &Target,
        layer: Layer,
        effect: &ShaderEffect,
        params: [f32; 4],
        extra: [[f32; 4]; 6],
    ) -> Result<Target, String> {
        if effect.device != *job.device {
            return Err("WGSL effect belongs to a different device".into());
        }
        let output = self.scratch(job);
        let [width, height] = job.size;
        let sanitize = |v: f32| if v.is_finite() { v } else { 0. };
        let r = layer.bounds;
        let uniform_data: [[f32; 4]; 9] = [
            [
                width as f32,
                height as f32,
                job.scale * 96.,
                job.time.as_secs_f32(),
            ],
            params.map(sanitize),
            [r.x, r.y, r.w, r.h].map(|v| sanitize(v * job.scale)),
            extra[0].map(sanitize),
            extra[1].map(sanitize),
            extra[2].map(sanitize),
            extra[3].map(sanitize),
            extra[4].map(sanitize),
            extra[5].map(sanitize),
        ];
        let uniforms = job
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("af-render shader inputs"),
                contents: bytemuck::cast_slice(&uniform_data),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let bindings = job.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("af-render shader bindings"),
            layout: &effect.pipeline.get_bind_group_layout(0),
            entries: &[
                texture_binding(0, &input.view),
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: uniforms.as_entire_binding(),
                },
            ],
        });
        {
            let mut render = pass(&mut job.encoder, &output.view, CLEAR);
            render.set_pipeline(&effect.pipeline);
            render.set_bind_group(0, &bindings, &[]);
            let [x, y, w, h] = job.region;
            render.set_scissor_rect(x, y, w, h);
            render.draw(0..3, 0..1);
        }
        Ok(output)
    }
}
