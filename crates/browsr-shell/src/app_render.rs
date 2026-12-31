//! Frame preparation, GPU SDF + `R8Unorm` atlas rendering, direct web-pane damage upload,
//! and headless software fallback compositing for [`WindowCtx`].

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use browsr_present::{DamageRect, ViewportTransform};

use crate::app_windows::{DirtyFlags, WindowCtx, sync_ime_state, update_a11y_snapshot};
use crate::error::ShellError;
use crate::gpu::WindowGpuSurface;
use crate::gpu::sdf::emit_gpu_scene_and_hit_map;
use crate::interaction::{FrameHitMap, FrameHitTarget, UiInteractionState};
use crate::model::ShellState;
use crate::shell::layout::ShellLayout;
use crate::shell::paint::render_browser_frame_with_panes_and_hit_map;
use crate::shell::pane_presentation::{PaneFrameEntry, visible_dirty_pane_ids};
use crate::shell::vector::{clamp_scale_factor, scale_rect, scale_u32};
use crate::tokens::{resolve_theme_mode, tokens_for_theme};

/// Compute the clamped physical [`DamageRect`] covering `layout.content` within `(phys_w, phys_h)`.
#[must_use]
pub(crate) fn content_damage_rect(
    layout: &ShellLayout,
    phys_w: u32,
    phys_h: u32,
    scale: f32,
) -> DamageRect {
    let c = scale_rect(layout.content, scale);
    let clamped_x = c.x.min(phys_w);
    let clamped_y = c.y.min(phys_h);
    DamageRect {
        x: clamped_x,
        y: clamped_y,
        width: c.width.min(phys_w.saturating_sub(clamped_x)),
        height: c.height.min(phys_h.saturating_sub(clamped_y)),
    }
}

/// Borrowed state required to composite and upload a headless software frame.
pub(crate) struct FrameCompositeIo<'a> {
    pub(crate) state: &'a mut ShellState,
    pub(crate) interaction: &'a mut UiInteractionState,
    pub(crate) transform: &'a ViewportTransform,
    pub(crate) layout_revision: u64,
    pub(crate) system_dark: bool,
    pub(crate) latest_web_frame: Option<(u32, u32, &'a [u8])>,
    pub(crate) web_panes: &'a [(u64, u32, u32, &'a [u8])],
    pub(crate) last_layout: &'a mut Option<ShellLayout>,
    pub(crate) gpu: Option<&'a mut WindowGpuSurface>,
    pub(crate) web_pane_only: bool,
}

/// Render headless software chrome/internal pages, populate `FrameHitMap`, and upload if needed.
///
/// Used ONLY for headless screenshot/software tests when no live [`WindowGpuSurface`] is active.
pub(crate) fn composite_and_upload_frame(
    io: &mut FrameCompositeIo<'_>,
) -> Result<bool, ShellError> {
    let logical_w = io.transform.width.max(1);
    let logical_h = io.transform.height.max(1);
    let scale = clamp_scale_factor(io.transform.scale);
    let phys_w = scale_u32(logical_w, scale).max(1);
    let phys_h = scale_u32(logical_h, scale).max(1);
    io.state.context_menu.viewport = Some((logical_w, logical_h));

    let effective_theme = resolve_theme_mode(io.state.theme_mode, io.system_dark);
    let tokens = tokens_for_theme(effective_theme);
    if let Some(gpu) = io.gpu.as_mut() {
        gpu.set_clear_color_srgb([tokens.shell[0], tokens.shell[1], tokens.shell[2]]);
    }

    let mut internal_hit_map = FrameHitMap::new();
    internal_hit_map.invalidate(io.layout_revision);

    let saved_theme = io.state.theme_mode;
    io.state.theme_mode = effective_theme;
    let (layout, rgba) = render_browser_frame_with_panes_and_hit_map(
        io.state,
        io.interaction,
        phys_w,
        phys_h,
        scale,
        (io.latest_web_frame, io.web_panes),
        Some(&mut internal_hit_map),
    )?;
    io.state.theme_mode = saved_theme;

    let internal_hits = internal_hit_map
        .entries
        .into_iter()
        .filter_map(|e| match e.target {
            FrameHitTarget::InternalPage(hit) => Some(hit),
            _ => None,
        })
        .collect();
    let mut next_hit_map = FrameHitMap::new();
    next_hit_map.populate_from_layout_with_internal(
        &layout,
        io.state,
        io.layout_revision,
        internal_hits,
    );
    next_hit_map.populate_csd_edges(layout.window_w, layout.window_h, 6, None);
    io.interaction.hit_map = next_hit_map;

    let damage = if io.web_pane_only {
        content_damage_rect(&layout, phys_w, phys_h, scale)
    } else {
        DamageRect {
            x: 0,
            y: 0,
            width: phys_w,
            height: phys_h,
        }
    };
    *io.last_layout = Some(layout);
    if let Some(gpu) = io.gpu.as_mut() {
        gpu.upload_damage(phys_w, phys_h, &rgba, damage)?;
    }
    Ok(true)
}

/// Advance springs and apply any pending physical resize on `ctx` before rendering.
pub(crate) fn prepare_window_frame(state: &mut ShellState, ctx: &mut WindowCtx) {
    let animating = ctx.interaction.step(Instant::now());
    if animating {
        ctx.dirty
            .insert(DirtyFlags::CHROME.union(DirtyFlags::OVERLAY));
        if ctx.interaction.springs.scroll.is_moving() {
            state.internal_page_scroll_y =
                ctx.interaction.springs.scroll.offset_px.round().max(0.0) as u32;
        }
    }
    if let Some((pw, ph)) = ctx.pending_physical_size.take() {
        let (cw, ch) = crate::app_events::compute_viewport_size(pw, ph, ctx.transform.scale);
        ctx.transform.width = cw.max(1);
        ctx.transform.height = ch.max(1);
        ctx.transform.viewport_revision = ctx.transform.viewport_revision.saturating_add(1);
        ctx.bump_layout_revision();
        if let Some(gpu) = ctx.gpu.as_mut() {
            gpu.resize(pw, ph);
        }
    }
}

/// Return `true` only when at least one visible tab is a live web page with a fresh frame.
#[must_use]
pub(crate) fn should_draw_web_pane(state: &ShellState, web_pane_valid: bool) -> bool {
    if !web_pane_valid {
        return false;
    }
    let Some(ws) = state.active_workspace() else {
        return false;
    };
    if let Some(ref split) = ws.split_layout {
        let mut ids = Vec::new();
        collect_shell_split_ids(split, &mut ids);
        return ids.into_iter().any(|id| {
            ws.tabs
                .iter()
                .find(|t| t.tab_id == id)
                .is_some_and(|t| !crate::internal_pages::is_internal_url(t.shown_url()))
        });
    }
    state
        .active_tab()
        .is_some_and(|t| !crate::internal_pages::is_internal_url(t.shown_url()))
}

fn collect_shell_split_ids(node: &crate::split_layout::SplitNode, out: &mut Vec<u64>) {
    match node {
        crate::split_layout::SplitNode::Leaf { tab_id } => out.push(*tab_id),
        crate::split_layout::SplitNode::Split { first, second, .. } => {
            collect_shell_split_ids(first, out);
            collect_shell_split_ids(second, out);
        }
    }
}

/// Render dirty layers via GPU SDF + `R8Unorm` glyph/icon atlas, upload only web-pane damage
/// directly to `pane_texture`, present via `render_scene`, sync AccessKit if `A11Y` dirty, and sync IME.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_window_frame(
    state: &mut ShellState,
    ctx: &mut WindowCtx,
    system_dark: bool,
    latest_web_frame: Option<&(u32, u32, DamageRect, Arc<[u8]>)>,
    pane_frames: &mut HashMap<u64, PaneFrameEntry>,
    web_pane_valid: &mut bool,
    sideband: Option<&crate::sideband_bridge::SidebandBridgeHandle>,
    last_a11y_tree: &mut Option<(u64, accesskit::TreeUpdate)>,
    render_pass_count: &mut u64,
    skipped_present_retry: &mut bool,
) -> Result<(), ShellError> {
    prepare_window_frame(state, ctx);

    #[cfg(target_os = "linux")]
    let memfd_frame =
        sideband.and_then(crate::sideband_bridge::SidebandBridgeHandle::take_latest_memfd_frame);
    #[cfg(not(target_os = "linux"))]
    let _ = sideband;
    #[cfg(target_os = "linux")]
    let mut direct_memfd_tab: Option<u64> = None;
    #[cfg(target_os = "linux")]
    if let Some(ref mf) = memfd_frame {
        if let Some(dt) = mf.devtools.as_ref() {
            state.devtools.apply_snapshot((**dt).clone());
            ctx.dirty.insert(DirtyFlags::CHROME);
        }
        let key = if mf.tab_id == 0 {
            state.active_tab().map_or(0, |t| t.tab_id)
        } else {
            mf.tab_id
        };
        if !mf.as_rgba_slice().is_empty() {
            if ctx.gpu.is_some() {
                direct_memfd_tab = Some(key);
            } else {
                crate::shell::pane_presentation::record_pane_frame_entry(
                    pane_frames,
                    key,
                    mf.width,
                    mf.height,
                    mf.damage,
                    Arc::from(mf.as_rgba_slice().to_vec()),
                );
            }
        }
        let any_web = should_draw_web_pane(state, true);
        if any_web {
            if !*web_pane_valid {
                *web_pane_valid = true;
                ctx.dirty.insert(DirtyFlags::CHROME);
            }
            ctx.dirty.insert(DirtyFlags::CONTENT);
        }
    }

    let draw_web = should_draw_web_pane(state, *web_pane_valid || !pane_frames.is_empty());
    let web_upload: Option<(u32, u32, DamageRect, &[u8])> = if draw_web {
        #[cfg(target_os = "linux")]
        {
            memfd_frame
                .as_ref()
                .map(|f| (f.width, f.height, f.damage, f.as_rgba_slice()))
                .or_else(|| latest_web_frame.map(|(w, h, dmg, rgba)| (*w, *h, *dmg, rgba.as_ref())))
        }
        #[cfg(not(target_os = "linux"))]
        {
            latest_web_frame.map(|(w, h, dmg, rgba)| (*w, *h, *dmg, rgba.as_ref()))
        }
    } else {
        None
    };
    #[cfg(target_os = "linux")]
    let direct_memfd = direct_memfd_tab.and_then(|tab_id| {
        memfd_frame
            .as_ref()
            .map(|f| (tab_id, f.width, f.height, f.damage, f.as_rgba_slice()))
    });
    #[cfg(not(target_os = "linux"))]
    let direct_memfd: Option<(u64, u32, u32, DamageRect, &[u8])> = None;

    if ctx.gpu.is_some() {
        let gpu_input = GpuFrameInput {
            draw_web,
            web_upload,
            direct_memfd,
            pane_frames,
        };
        render_window_frame_gpu(
            state,
            ctx,
            system_dark,
            gpu_input,
            render_pass_count,
            skipped_present_retry,
        )?;
    } else if ctx.dirty.any_visual() || ctx.last_layout.is_none() {
        let web_panes: Vec<(u64, u32, u32, &[u8])> = pane_frames
            .iter()
            .map(|(&id, e)| (id, e.width, e.height, e.rgba.as_ref()))
            .collect();
        render_window_frame_headless_fallback(
            state,
            ctx,
            system_dark,
            web_upload.map(|(w, h, _, rgba)| (w, h, rgba)),
            &web_panes,
            render_pass_count,
        )?;
    }

    finish_window_frame_sync(state, ctx, last_a11y_tree);
    Ok(())
}

fn render_window_frame_headless_fallback(
    state: &mut ShellState,
    ctx: &mut WindowCtx,
    system_dark: bool,
    web_slice: Option<(u32, u32, &[u8])>,
    web_panes: &[(u64, u32, u32, &[u8])],
    render_pass_count: &mut u64,
) -> Result<(), ShellError> {
    let web_pane_only = !ctx.dirty.contains(DirtyFlags::CHROME)
        && !ctx.dirty.contains(DirtyFlags::OVERLAY)
        && !ctx.dirty.contains(DirtyFlags::SURFACE_RESIZE)
        && ctx.last_layout.is_some()
        && ctx.dirty.contains(DirtyFlags::CONTENT);
    let mut frame_io = FrameCompositeIo {
        state,
        interaction: &mut ctx.interaction,
        transform: &ctx.transform,
        layout_revision: ctx.layout_revision,
        system_dark,
        latest_web_frame: web_slice,
        web_panes,
        last_layout: &mut ctx.last_layout,
        gpu: None,
        web_pane_only,
    };
    let _ = composite_and_upload_frame(&mut frame_io)?;
    ctx.dirty.remove(
        DirtyFlags::CHROME
            .union(DirtyFlags::OVERLAY)
            .union(DirtyFlags::CONTENT)
            .union(DirtyFlags::SURFACE_RESIZE),
    );
    *render_pass_count = render_pass_count.saturating_add(1);
    Ok(())
}

fn finish_window_frame_sync(
    state: &ShellState,
    ctx: &mut WindowCtx,
    last_a11y_tree: &mut Option<(u64, accesskit::TreeUpdate)>,
) {
    if ctx.dirty.contains(DirtyFlags::A11Y) {
        let mut a11y_dirty = true;
        if let Some(adapter) = ctx.accesskit.as_mut() {
            crate::a11y::sync_a11y_tree_if_dirty(
                adapter,
                &mut a11y_dirty,
                state,
                "Browsr",
                ctx.transform.width,
                ctx.transform.height,
            );
        }
        update_a11y_snapshot(state, Some(&ctx.window), &ctx.transform, last_a11y_tree);
        ctx.dirty.remove(DirtyFlags::A11Y);
    }
    sync_ime_state(
        state,
        &ctx.transform,
        ctx.last_layout.as_ref(),
        &mut ctx.last_ime_allowed,
        &mut ctx.last_ime_area,
        &ctx.window,
    );
    if ctx.interaction.is_animating() && ctx.visible {
        ctx.schedule_redraw();
    }
}

struct GpuFrameInput<'a> {
    draw_web: bool,
    web_upload: Option<(u32, u32, DamageRect, &'a [u8])>,
    direct_memfd: Option<(u64, u32, u32, DamageRect, &'a [u8])>,
    pane_frames: &'a HashMap<u64, PaneFrameEntry>,
}

fn render_window_frame_gpu(
    state: &mut ShellState,
    ctx: &mut WindowCtx,
    system_dark: bool,
    input: GpuFrameInput<'_>,
    render_pass_count: &mut u64,
    skipped_present_retry: &mut bool,
) -> Result<(), ShellError> {
    let GpuFrameInput {
        draw_web,
        web_upload,
        direct_memfd,
        pane_frames,
    } = input;
    let Some(gpu) = ctx.gpu.as_mut() else {
        return Ok(());
    };
    let visual_dirty = ctx.dirty.any_visual() || ctx.last_layout.is_none();
    if visual_dirty {
        let rebuild_scene = ctx.last_layout.is_none()
            || ctx.dirty.contains(DirtyFlags::CHROME)
            || ctx.dirty.contains(DirtyFlags::OVERLAY)
            || ctx.dirty.contains(DirtyFlags::SURFACE_RESIZE);
        if let Some(ws) = state.active_workspace() {
            let live: HashSet<u64> = ws.tabs.iter().map(|t| t.tab_id).collect();
            gpu.prune_pane_textures(&live);
        }
        if rebuild_scene {
            let logical_w = ctx.transform.width.max(1);
            let logical_h = ctx.transform.height.max(1);
            let scale = clamp_scale_factor(ctx.transform.scale);
            let phys_w = scale_u32(logical_w, scale).max(1);
            let phys_h = scale_u32(logical_h, scale).max(1);
            state.context_menu.viewport = Some((logical_w, logical_h));

            let effective_theme = resolve_theme_mode(state.theme_mode, system_dark);
            let saved_theme = state.theme_mode;
            state.theme_mode = effective_theme;
            let (layout, next_hit_map) = emit_gpu_scene_and_hit_map(
                state,
                &ctx.interaction,
                phys_w,
                phys_h,
                scale,
                gpu.shared(),
                ctx.layout_revision,
                &mut ctx.cached_scene,
            );
            state.theme_mode = saved_theme;
            if !draw_web {
                ctx.cached_scene.draw_content = false;
            }
            ctx.last_layout = Some(layout);
            ctx.interaction.hit_map = next_hit_map;
        } else if !draw_web {
            ctx.cached_scene.draw_content = false;
        }
        if draw_web {
            upload_gpu_web_panes(
                gpu,
                state,
                ctx.last_layout.as_ref(),
                ctx.dirty.contains(DirtyFlags::CONTENT),
                direct_memfd,
                pane_frames,
                web_upload,
            )?;
        }
        ctx.dirty.remove(
            DirtyFlags::CHROME
                .union(DirtyFlags::OVERLAY)
                .union(DirtyFlags::CONTENT)
                .union(DirtyFlags::SURFACE_RESIZE),
        );
        *render_pass_count = render_pass_count.saturating_add(1);
    }

    let window = &ctx.window;
    match gpu.render_scene(&ctx.cached_scene, || window.pre_present_notify())? {
        crate::gpu::PresentOutcome::Presented => *skipped_present_retry = false,
        crate::gpu::PresentOutcome::PresentedSuboptimal
        | crate::gpu::PresentOutcome::NeedsReconfigure => {
            let s = ctx.window.inner_size();
            ctx.pending_physical_size = Some((s.width, s.height));
            ctx.mark_dirty_and_schedule(DirtyFlags::SURFACE_RESIZE);
        }
        crate::gpu::PresentOutcome::SkippedOccluded
        | crate::gpu::PresentOutcome::SkippedTimeout => {
            *skipped_present_retry = ctx.visible;
        }
        crate::gpu::PresentOutcome::SkippedZeroSize => {}
    }
    // A menu can close under a pointer that does not move.
    ctx.refresh_cursor();
    Ok(())
}

fn upload_gpu_web_panes(
    gpu: &mut WindowGpuSurface,
    state: &ShellState,
    layout: Option<&ShellLayout>,
    content_dirty: bool,
    direct_memfd: Option<(u64, u32, u32, DamageRect, &[u8])>,
    pane_frames: &HashMap<u64, PaneFrameEntry>,
    web_upload: Option<(u32, u32, DamageRect, &[u8])>,
) -> Result<(), ShellError> {
    if let Some((tab_id, width, height, damage, rgba)) = direct_memfd {
        let generation = gpu
            .pane_uploaded_generation(tab_id)
            .unwrap_or(0)
            .saturating_add(1);
        gpu.upload_pane_damage_slice(
            tab_id,
            crate::gpu::PaneUpload {
                width,
                height,
                rgba,
                damage,
                generation,
            },
        )?;
    }
    let direct_id = direct_memfd.map(|(id, ..)| id);
    let dirty_ids = visible_dirty_pane_ids(state, layout, pane_frames, {
        let g = &*gpu;
        move |id| g.pane_uploaded_generation(id)
    });
    for tab_id in dirty_ids {
        if Some(tab_id) != direct_id
            && let Some(entry) = pane_frames.get(&tab_id)
        {
            gpu.upload_pane_damage(tab_id, entry)?;
        }
    }
    if content_dirty && let Some((w, h, dmg, rgba)) = web_upload {
        gpu.upload_damage(w, h, rgba, dmg)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_draw_web_pane_skips_empty_tabs_internal_pages_and_stale_frames() {
        let mut state = ShellState::new_host_backed();
        // Empty tabs -> never draw stale web pane.
        assert!(!should_draw_web_pane(&state, true));

        // Internal browsr:// page -> never draw web pane.
        state.reconcile_host_tabs(
            &[(1, "Home".to_owned(), "browsr://home".to_owned())],
            Some(1),
        );
        assert!(!should_draw_web_pane(&state, true));

        // Live web page with stale frame (valid=false) -> skip until fresh frame arrives.
        state.reconcile_host_tabs(
            &[(2, "Example".to_owned(), "https://example.com".to_owned())],
            Some(2),
        );
        assert!(!should_draw_web_pane(&state, false));
        assert!(should_draw_web_pane(&state, true));
    }
}
