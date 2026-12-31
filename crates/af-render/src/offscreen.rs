//! 开发示例和夹具的阻塞读回。窗口与输入线程不调用此模块。
use std::time::Duration;

pub const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// 校验非零且不超过设备 2D 纹理上限后创建离屏渲染目标。
pub fn try_target(
    device: &wgpu::Device,
    [width, height]: [u32; 2],
) -> Result<wgpu::Texture, String> {
    let max_dim = device.limits().max_texture_dimension_2d;
    if width == 0 || height == 0 || width > max_dim || height > max_dim {
        return Err(format!(
            "invalid offscreen target dimensions {width}x{height} (max {max_dim})"
        ));
    }
    Ok(device.create_texture(&wgpu::TextureDescriptor {
        label: Some("af-render offscreen"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    }))
}

/// 读回 `target` 的预乘 sRGB 字节，去掉 GPU 拷贝行的填充。
pub fn read(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    mut encoder: wgpu::CommandEncoder,
) -> Result<Vec<u8>, String> {
    let max_dim = device.limits().max_texture_dimension_2d;
    let (width, height) = (texture.width(), texture.height());
    if width == 0 || height == 0 || width > max_dim || height > max_dim {
        return Err(format!(
            "invalid offscreen readback dimensions {width}x{height} (max {max_dim})"
        ));
    }
    if texture.format() != FORMAT
        || texture.sample_count() != 1
        || texture.dimension() != wgpu::TextureDimension::D2
        || texture.depth_or_array_layers() != 1
        || !texture.usage().contains(wgpu::TextureUsages::COPY_SRC)
    {
        return Err("incompatible offscreen readback target".into());
    }
    let row = width
        .checked_mul(4)
        .ok_or("offscreen row byte length overflow")?;
    let stride = row.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let byte_size = u64::from(stride) * u64::from(height);
    let max_buffer = device.limits().max_buffer_size;
    if byte_size > max_buffer {
        return Err(format!(
            "offscreen readback size {byte_size} exceeds device limit {max_buffer}"
        ));
    }
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("af-render readback"),
        size: byte_size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(stride),
                rows_per_image: None,
            },
        },
        texture.size(),
    );
    let submission = queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            let _ = tx.send(result);
        });
    device
        .poll(wgpu::PollType::Wait {
            submission_index: Some(submission),
            timeout: Some(Duration::from_secs(5)),
        })
        .map_err(|e| e.to_string())?;
    rx.try_recv()
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    let mapped = buffer
        .slice(..)
        .get_mapped_range()
        .map_err(|e| e.to_string())?;
    Ok(mapped
        .chunks_exact(stride as usize)
        .flat_map(|row_data| row_data[..row as usize].iter().copied())
        .collect())
}

/// PNG 等格式使用直通 alpha。仅对离屏读回的 RGBA8 数据转换。
pub fn unpremultiply(pixels: &mut [u8]) {
    for pixel in pixels.as_chunks_mut::<4>().0 {
        let a = u32::from(pixel[3]);
        for c in &mut pixel[..3] {
            *c = ((u32::from(*c) * 255 + a / 2).checked_div(a).unwrap_or(0)).min(255) as u8;
        }
    }
}
