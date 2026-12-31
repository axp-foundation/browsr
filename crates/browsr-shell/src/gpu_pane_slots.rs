//! Per-tab GPU pane texture slots and window uniform/surface builders for `gpu.rs`.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use browsr_present::{DamageRect, validate_canvas_budget};

use crate::error::ShellError;
use crate::gpu_sdf::{
    ContentLayerPipeline, GpuSharedContext, clamp_damage_rect, direct_damage_layout,
    select_alpha_mode, select_present_mode, select_surface_format, viewport_uniform_bytes,
};

pub(super) struct PaneTextureSlot {
    pub(super) texture: wgpu::Texture,
    pub(super) clip_uniform_buffer: Arc<wgpu::Buffer>,
    pub(super) bind_group: wgpu::BindGroup,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) uploaded_generation: u64,
}

#[derive(Clone, Copy)]
pub(crate) struct PaneUpload<'a> {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) rgba: &'a [u8],
    pub(crate) damage: DamageRect,
    pub(crate) generation: u64,
}

/// Resolve the upload sub-rectangle for a pane frame, promoting partial damage to a full
/// frame when allocating/resizing a slot, uploading for the first time, or skipping generations.
#[must_use]
pub(crate) fn resolve_pane_upload_rect(
    damage: DamageRect,
    width: u32,
    height: u32,
    needs_new: bool,
    prev_uploaded_gen: u64,
    next_gen: u64,
) -> Option<DamageRect> {
    if width == 0 || height == 0 {
        return None;
    }
    if needs_new || prev_uploaded_gen == 0 || next_gen > prev_uploaded_gen.saturating_add(1) {
        return Some(DamageRect {
            x: 0,
            y: 0,
            width,
            height,
        });
    }
    clamp_damage_rect(damage, width, height)
}

pub(super) fn upload_pane_slot(
    shared: &GpuSharedContext,
    slots: &mut HashMap<u64, PaneTextureSlot>,
    tab_id: u64,
    upload: PaneUpload<'_>,
) -> Result<(), ShellError> {
    let PaneUpload {
        width,
        height,
        rgba,
        damage,
        generation,
    } = upload;
    let expected_len = usize::try_from(
        validate_canvas_budget(width, height)
            .map_err(|err| ShellError::Present(err.to_string()))?,
    )
    .map_err(|_| ShellError::Present("canvas byte length overflow".to_owned()))?;
    if rgba.len() < expected_len {
        return Err(ShellError::Present(format!(
            "rgba buffer too small: got {}, need {expected_len}",
            rgba.len()
        )));
    }
    let needs_new = slots
        .get(&tab_id)
        .is_none_or(|s| s.width != width || s.height != height);
    let prev_gen = slots.get(&tab_id).map_or(0, |s| s.uploaded_generation);
    let Some(rect) =
        resolve_pane_upload_rect(damage, width, height, needs_new, prev_gen, generation)
    else {
        return Ok(());
    };
    let (offset, bytes_per_row) = direct_damage_layout(width, rect)
        .ok_or_else(|| ShellError::Present("damage layout byte offset overflow".to_owned()))?;
    if needs_new {
        let clip_buf = Arc::new(shared.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("axp-shell-pane-clip"),
            size: 32,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }));
        let (texture, bind_group) = create_pane_texture(
            &shared.device,
            &shared.content_pipeline,
            &clip_buf,
            width,
            height,
        );
        slots.insert(
            tab_id,
            PaneTextureSlot {
                texture,
                clip_uniform_buffer: clip_buf,
                bind_group,
                width,
                height,
                uploaded_generation: 0,
            },
        );
    }
    if let Some(slot) = slots.get_mut(&tab_id) {
        shared.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &slot.texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: rect.x,
                    y: rect.y,
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            rgba,
            wgpu::TexelCopyBufferLayout {
                offset,
                bytes_per_row: Some(bytes_per_row),
                rows_per_image: None,
            },
            wgpu::Extent3d {
                width: rect.width,
                height: rect.height,
                depth_or_array_layers: 1,
            },
        );
        slot.uploaded_generation = generation;
    }
    Ok(())
}

pub(super) fn prune_slots(slots: &mut HashMap<u64, PaneTextureSlot>, live_ids: &HashSet<u64>) {
    slots.retain(|id, _| live_ids.contains(id));
}

pub(super) fn build_surface_config(
    shared: &GpuSharedContext,
    surface: &wgpu::Surface<'_>,
    width: u32,
    height: u32,
) -> Result<wgpu::SurfaceConfiguration, ShellError> {
    let caps = surface.get_capabilities(&shared.adapter);
    let format = if caps.formats.contains(&shared.surface_format) {
        shared.surface_format
    } else {
        select_surface_format(&caps.formats)
            .ok_or_else(|| ShellError::Surface("no supported surface formats".to_owned()))?
    };
    Ok(wgpu::SurfaceConfiguration {
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        format,
        color_space: wgpu::SurfaceColorSpace::Auto,
        width,
        height,
        present_mode: select_present_mode(&caps.present_modes),
        alpha_mode: select_alpha_mode(&caps.alpha_modes),
        view_formats: Vec::new(),
        desired_maximum_frame_latency: 1,
    })
}

pub(super) fn build_window_uniforms(
    shared: &GpuSharedContext,
    width: u32,
    height: u32,
) -> (
    wgpu::Buffer,
    Arc<wgpu::Buffer>,
    wgpu::BindGroup,
    wgpu::BindGroup,
    wgpu::BindGroup,
) {
    let viewport_buffer = shared.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("axp-shell-viewport-uniform"),
        size: 16,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    shared
        .queue
        .write_buffer(&viewport_buffer, 0, &viewport_uniform_bytes(width, height));

    let clip_uniform_buffer = Arc::new(shared.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("axp-shell-content-clip-uniform"),
        size: 32,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    }));
    shared
        .queue
        .write_buffer(&clip_uniform_buffer, 0, &[0u8; 32]);

    let sdf_viewport_bg = shared
        .sdf_pipeline
        .create_viewport_bind_group(&shared.device, &viewport_buffer);
    let glyph_bg = {
        let atlas = shared
            .glyph_atlas
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        shared.glyph_pipeline.create_bind_group(
            &shared.device,
            &viewport_buffer,
            atlas.texture_view(),
        )
    };
    let rgba_icon_bg = {
        let atlas = shared
            .rgba_icon_atlas
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        shared.rgba_icon_pipeline.create_bind_group(
            &shared.device,
            &viewport_buffer,
            atlas.texture_view(),
        )
    };
    (
        viewport_buffer,
        clip_uniform_buffer,
        sdf_viewport_bg,
        glyph_bg,
        rgba_icon_bg,
    )
}

pub(super) fn create_pane_texture(
    device: &wgpu::Device,
    content_pipeline: &ContentLayerPipeline,
    clip_uniform_buffer: &wgpu::Buffer,
    width: u32,
    height: u32,
) -> (wgpu::Texture, wgpu::BindGroup) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("axp-shell-pane-texture"),
        size: wgpu::Extent3d {
            width: width.max(1),
            height: height.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let bind_group = content_pipeline.create_bind_group(device, &view, clip_uniform_buffer);
    (texture, bind_group)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_pane_upload_rect_promotes_on_new_first_or_skipped_generation() {
        let partial = DamageRect {
            x: 10,
            y: 20,
            width: 30,
            height: 40,
        };
        let full = DamageRect {
            x: 0,
            y: 0,
            width: 200,
            height: 100,
        };
        assert_eq!(
            resolve_pane_upload_rect(partial, 200, 100, true, 5, 6),
            Some(full)
        );
        assert_eq!(
            resolve_pane_upload_rect(partial, 200, 100, false, 0, 1),
            Some(full)
        );
        assert_eq!(
            resolve_pane_upload_rect(partial, 200, 100, false, 3, 5),
            Some(full)
        );
        assert_eq!(
            resolve_pane_upload_rect(partial, 200, 100, false, 3, 4),
            Some(partial)
        );
        assert_eq!(resolve_pane_upload_rect(partial, 0, 100, true, 0, 1), None);
    }
}
