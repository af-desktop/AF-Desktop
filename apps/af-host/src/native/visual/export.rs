use std::io::Write as _;

use af_skin::{BuiltinSkinId, Skin, SystemEnv};

use super::{
    super::render::visual::Artwork,
    scene::{
        CoverProgressStyle, LABELS, Panel, Preview, ReplicaOptions, ReplicaSurfaceMode, Scene,
        Variant,
    },
};
use crate::presentation::Rect;

pub(in crate::native) fn parse_export_args(args: &[String]) -> Result<(&str, Variant), String> {
    const USAGE: &str = "Usage: --visual-export <directory> [--variant a|b|c|r]";
    let Some((directory, rest)) = args.split_first() else {
        return Err(USAGE.into());
    };
    if directory.is_empty() || directory.starts_with("--") {
        return Err(USAGE.into());
    }
    let variant = match rest {
        [] => Variant::Default,
        [flag, value] if flag == "--variant" => Variant::parse(value).ok_or(USAGE)?,
        [flag] => {
            let value = flag.strip_prefix("--variant=").ok_or(USAGE)?;
            Variant::parse(value).ok_or(USAGE)?
        }
        _ => return Err(USAGE.into()),
    };
    Ok((directory.as_str(), variant))
}

pub(in crate::native) fn offscreen_device()
-> Result<(wgpu::AdapterInfo, wgpu::Device, wgpu::Queue), String> {
    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    descriptor.backends = wgpu::Backends::DX12;
    let instance = wgpu::Instance::new(descriptor);
    let adapter = af_render::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::LowPower,
        ..Default::default()
    }))
    .map_err(|e| e.to_string())?;
    let (device, queue) = af_render::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        memory_hints: wgpu::MemoryHints::MemoryUsage,
        ..Default::default()
    }))
    .map_err(|e| e.to_string())?;
    Ok((adapter.get_info(), device, queue))
}

pub(in crate::native) fn export(
    directory: &std::path::Path,
    variant: Variant,
) -> Result<(), String> {
    use af_render::offscreen;
    let (adapter, device, queue) = offscreen_device()?;
    let mut renderer = af_render::Renderer::new(&device, &queue, offscreen::FORMAT)?;
    let artwork = Artwork::new((&renderer, &device, &queue), true)?;
    let mut fonts = af_render::new_font_system();
    std::fs::create_dir_all(directory).map_err(|e| e.to_string())?;
    let images = if variant == Variant::Replica {
        export_replica(
            directory,
            &mut renderer,
            &device,
            &queue,
            &artwork,
            &mut fonts,
        )?
    } else {
        let preview_scene = Scene {
            size: (800, 480),
            scale: 1.,
            panels: Preview::new().panels((800, 480), 1.).map(Some),
            backdrop: true,
            glass: true,
            transparency: true,
            playing: true,
            hover: None,
            focus: None,
            phase: 1.,
            labels: &LABELS[2],
            contrast: None,
            variant,
            replica: ReplicaOptions::default(),
        };
        let strip_scene = Scene {
            size: (320, 64),
            scale: 1.,
            panels: [
                None,
                Some(Panel {
                    body: Rect {
                        x: 24,
                        y: 14,
                        w: 272,
                        h: 36,
                    },
                    compact: true,
                }),
            ],
            backdrop: false,
            glass: true,
            transparency: true,
            playing: true,
            hover: None,
            focus: None,
            phase: 1.,
            labels: &LABELS[2],
            contrast: None,
            variant,
            replica: ReplicaOptions::default(),
        };
        let mut save = |name: &str, scene: &Scene, theme_id: &str| {
            let (w, h) = scene.size;
            let target = offscreen::try_target(&device, [w, h])?;
            let encoder = renderer.encode(
                &device,
                &queue,
                &target,
                &artwork.frame_with_skin(scene, theme_id, false),
                &mut fonts,
            )?;
            let mut pixels = offscreen::read(&device, &queue, &target, encoder)?;
            offscreen::unpremultiply(&mut pixels);
            image::save_buffer(directory.join(name), &pixels, w, h, image::ColorType::Rgba8)
                .map_err(|e| e.to_string())
        };
        let mut images = Vec::with_capacity(2 + BuiltinSkinId::ALL.len());
        save(
            "media-preview.png",
            &preview_scene,
            BuiltinSkinId::DarkFrosted.as_str(),
        )?;
        images.push("media-preview.png".to_owned());
        save(
            "media-strip.png",
            &strip_scene,
            BuiltinSkinId::DarkFrosted.as_str(),
        )?;
        images.push("media-strip.png".to_owned());
        for skin_id in BuiltinSkinId::ALL {
            let name = format!("skin-{}.png", skin_id.as_str());
            save(&name, &preview_scene, skin_id.as_str())?;
            images.push(name);
        }
        images
    };
    let _ = writeln!(
        std::io::stdout(),
        "{}",
        serde_json::json!({
            "case_id": "shared-render-offscreen", "dpi": 96, "adapter": adapter.name,
            "variant": variant.as_str(),
            "images": images,
        })
    );
    Ok(())
}

fn resolve_replica_skin(theme_id: Option<&str>, seed: Option<[u8; 4]>, scene: &Scene) -> Skin {
    let env = SystemEnv {
        system_light: false,
        transparency_enabled: scene.transparency,
        system_high_contrast: scene
            .contrast
            .map(|([r, g, b], [sr, sg, sb])| ([r, g, b, 255], [sr, sg, sb, 255])),
        system_accent: None,
    };
    if let Some(id) = theme_id {
        Skin::resolve(id, env).skin
    } else if let Some(seed_color) = seed {
        let generated = Skin::from_seed(seed_color, true);
        let id = generated.id.clone();
        Skin::resolve_with_custom(&id, &[generated], env).skin
    } else {
        Skin::resolve(BuiltinSkinId::DarkFrosted.as_str(), env).skin
    }
}

fn replica_preview_scene(replica: ReplicaOptions) -> Scene {
    Scene {
        size: (800, 480),
        scale: 1.,
        panels: [
            Some(Panel {
                body: Rect {
                    x: 140,
                    y: 128,
                    w: 360,
                    h: 140,
                },
                compact: false,
            }),
            Some(Panel {
                body: Rect {
                    x: 220,
                    y: 428,
                    w: 360,
                    h: 44,
                },
                compact: true,
            }),
        ],
        backdrop: true,
        glass: true,
        transparency: true,
        playing: true,
        hover: None,
        focus: None,
        phase: 1.,
        labels: &LABELS[2],
        contrast: None,
        variant: Variant::Replica,
        replica,
    }
}

fn replica_strip_scene(width: i32, playing: bool, replica: ReplicaOptions) -> Scene {
    let pad_x = 20;
    let canvas_w = (width + pad_x * 2) as u32;
    Scene {
        size: (canvas_w, 76),
        scale: 1.,
        panels: [
            None,
            Some(Panel {
                body: Rect {
                    x: pad_x,
                    y: 16,
                    w: width,
                    h: 44,
                },
                compact: true,
            }),
        ],
        backdrop: false,
        glass: true,
        transparency: true,
        playing,
        hover: None,
        focus: None,
        phase: 1.,
        labels: &LABELS[2],
        contrast: None,
        variant: Variant::Replica,
        replica,
    }
}

fn export_replica(
    directory: &std::path::Path,
    renderer: &mut af_render::Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    artwork: &Artwork,
    fonts: &mut glyphon::FontSystem,
) -> Result<Vec<String>, String> {
    use af_render::offscreen;
    let mut images = Vec::with_capacity(12);
    let mut save = |name: &str, scene: &Scene, skin: &Skin| -> Result<(), String> {
        let (w, h) = scene.size;
        let target = offscreen::try_target(device, [w, h])?;
        let meshes = artwork.prepare_replica_meshes(scene, skin)?;
        let frame = artwork.frame_for_skin(scene, skin, &meshes);
        let encoder = renderer.encode(device, queue, &target, &frame, fonts)?;
        let mut pixels = offscreen::read(device, queue, &target, encoder)?;
        offscreen::unpremultiply(&mut pixels);
        image::save_buffer(directory.join(name), &pixels, w, h, image::ColorType::Rgba8)
            .map_err(|e| e.to_string())?;
        images.push(name.to_owned());
        Ok(())
    };

    let warm_seed = artwork.warm_cover_seed();
    let cool_seed = artwork.cool_cover_seed();

    let preview_scene = replica_preview_scene(ReplicaOptions::default());
    let warm_skin = resolve_replica_skin(None, Some(warm_seed), &preview_scene);
    save("media-preview.png", &preview_scene, &warm_skin)?;

    let playing_strip = replica_strip_scene(
        360,
        true,
        ReplicaOptions {
            bottom_progress: true,
            ..Default::default()
        },
    );
    save("media-strip.png", &playing_strip, &warm_skin)?;

    for skin_id in BuiltinSkinId::ALL {
        let name = format!("skin-{}.png", skin_id.as_str());
        let builtin = resolve_replica_skin(Some(skin_id.as_str()), None, &preview_scene);
        save(&name, &preview_scene, &builtin)?;
    }

    save("r-playing.png", &playing_strip, &warm_skin)?;

    let paused_strip = replica_strip_scene(360, false, ReplicaOptions::default());
    save("r-paused.png", &paused_strip, &warm_skin)?;

    let no_media_strip = replica_strip_scene(
        48,
        false,
        ReplicaOptions {
            has_media: false,
            blurred_cover_backdrop: false,
            ..Default::default()
        },
    );
    let system_skin = resolve_replica_skin(
        Some(BuiltinSkinId::DarkFrosted.as_str()),
        None,
        &no_media_strip,
    );
    save("r-no-media.png", &no_media_strip, &system_skin)?;

    let fill_strip = replica_strip_scene(
        360,
        true,
        ReplicaOptions {
            cover_progress: CoverProgressStyle::Fill,
            progress: 0.56,
            ..Default::default()
        },
    );
    save("r-fill.png", &fill_strip, &warm_skin)?;

    let line_strip = replica_strip_scene(
        360,
        true,
        ReplicaOptions {
            cover_progress: CoverProgressStyle::Line,
            progress: 0.64,
            ..Default::default()
        },
    );
    save("r-line.png", &line_strip, &warm_skin)?;

    let cool_preview = replica_preview_scene(ReplicaOptions {
        use_cool_cover: true,
        ..Default::default()
    });
    let cool_skin = resolve_replica_skin(None, Some(cool_seed), &cool_preview);
    save("r-cool-seed.png", &cool_preview, &cool_skin)?;

    let transparent_preview = replica_preview_scene(ReplicaOptions {
        surface_mode: ReplicaSurfaceMode::Transparent,
        blurred_cover_backdrop: false,
        ..Default::default()
    });
    save("r-transparent.png", &transparent_preview, &warm_skin)?;

    Ok(images)
}
