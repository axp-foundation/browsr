//! One-time registration of process-wide DOM, layout, and CPU-clock hooks.

use std::sync::Once;

use crate::js::window_named_index::SlabDomNamedExt;

/// Register `browsr-engine-dom`, `browsr-engine-layout`, and CPU-clock hooks once.
pub(crate) fn ensure_dom_hooks() {
    static HOOK_INIT: Once = Once::new();
    HOOK_INIT.call_once(|| {
        crate::js::window_named_index::register_dom_hooks_init(ensure_dom_hooks);
        crate::attachments::register_forget_animations_hook(crate::css::forget_animations);
        crate::attachments::register_named_mutation_hooks(crate::attachments::NamedMutationHooks {
            subtree_inserted: |dom, parent, child| {
                dom.note_subtree_inserted_for_named(parent, child)
            },
            subtree_removed: |dom, parent, child| dom.note_subtree_removed_for_named(parent, child),
            children_cleared: |dom, parent| dom.note_children_cleared_for_named(parent),
            attr_changed: |dom, slot, is_id, old_val| {
                dom.note_attr_changed_for_named(slot, is_id, old_val);
            },
        });
        crate::layout::register_system_fallback_hook(
            crate::font_fallback_cache::resolve_system_fallback_with_id_for_char,
        );
        crate::layout::register_image_dimension_probe_hook(|bytes| {
            crate::images::probe_image_dimensions(bytes)
                .ok()
                .map(|dims| (dims.width, dims.height))
        });
        crate::js::paint_bridge::register_image_decode_hook(|bytes| {
            crate::images::decode_image_rgba(bytes)
                .map(|img| crate::js::paint_bridge::DecodedImageRgba {
                    width: img.width,
                    height: img.height,
                    rgba: img.rgba,
                })
                .map_err(|err| err.to_string())
        });
        crate::js::paint_bridge::register_image_dims_hook(|bytes| {
            crate::images::probe_image_dimensions(bytes)
                .ok()
                .map(|dims| (dims.width, dims.height))
        });
        crate::js::canvas_bridge::register_canvas2d_factory(
            super::paint_bridge_impl::create_canvas2d_backend,
        );
        crate::js::layout_bridge::register_inner_text_hook(|dom, slot| {
            use crate::inner_text::SlabDomInnerTextExt;
            dom.inner_text(slot)
        });
        crate::js::layout_bridge::register_not_rendered_hook(crate::layout::is_not_rendered);
        crate::js::layout_bridge::register_transform_translation_hook(
            crate::layout::resolve_transform_translation,
        );
        crate::js::doc_layout_runtime::register_doc_layout_runtime(
            &super::layout_bridge_impl::EngineDocLayoutRuntime,
        );
        crate::js::layout_queries_bridge::register_layout_queries_bridge(
            &super::layout_queries_impl::EngineLayoutQueriesBridge,
        );
        crate::js::hit_style_bridge::register_hit_style_bridge(
            &super::hit_style_impl::EngineHitStyleBridge,
        );
        crate::js::selection_bridge::register_selection_bridge(
            &super::selection_bridge_impl::EngineSelectionBridge,
        );
        #[cfg(feature = "bench-cpu-clock")]
        crate::js::register_cpu_clock_hook(browsr_ipc::current_thread_cpu_time_ns);
    });
}
