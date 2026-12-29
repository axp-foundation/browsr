//! Window-independent UI layout, unified control tree, command dispatch,
//! input events, and AccessKit projection for `browsr`.

mod accessibility;
mod commands;
mod controls;
mod controls_chrome;
mod error;
mod frame_scene;
mod input;
mod layout;
mod layout_chrome_ext;
mod layout_sidebar;
mod layout_toolbar;
mod layout_types;
mod reconcile;
mod routes;
mod split_layout;

pub use accessibility::{build_accesskit_tree, node_id_from_opaque};
pub use commands::{
    ActorOrigin, CommandDispatcher, CommandOutcome, UiCommand, UiCommandHandler, UiState,
};
pub use controls::{
    ControlLayer, ControlNode, ControlNodeAction, ControlRegistry, ControlSurface,
    UiSensitiveReason, UiSensitiveRect, build_chrome_control_tree, command_for_hit,
    opaque_control_id,
};
pub use error::UiError;
pub use frame_scene::{
    ChromeDisplayList, ChromeTokens, DisplayCommand, FrameScene, HitTestEntry, HitTestTree,
    ScaledMaskRect, SensitiveRegionMasks, compute_frame_scene,
};
pub use input::{
    ImePhase, UiInputEvent, UiKeyEvent, UiModifiers, UiPointerButton, UiPointerEvent, UiScrollUnit,
    route_pointer_hit,
};
pub use layout::{
    CANVAS_INSET_PX, SIDEBAR_BREAKPOINT_NARROW_PX, SIDEBAR_NARROW_PX, SIDEBAR_RAIL_PX,
    SIDEBAR_WIDE_PX, TOOLBAR_HEIGHT_PX, compute_chrome_layout, hit_test_chrome, omnibox_input_rect,
    split_handle_rect, toolbar_overflow_button_rect,
};
pub use layout_chrome_ext::{
    COMMAND_PALETTE_MAX_ROWS, CommandPaletteRects, DevToolsDock, DevToolsHeaderRects,
    MIN_TOP_TAB_W_PX, TOP_NEW_TAB_RESERVE_PX, TOP_TAB_GAP_PX, clamp_top_tab_strip_rects,
    command_palette_rects, devtools_header_rects, devtools_tabs_for_dock,
    layout_devtools_dock_for_mode,
};
pub use layout_sidebar::{sidebar_foot_rect, sidebar_space_switcher_rect};
pub use layout_toolbar::{ChromeToolbarRects, chrome_toolbar_rects, tab_close_button_rect};
pub use layout_types::{
    ChromeHitTarget, ChromeLayout, DevToolsTab, LayoutInput, PixelRect, ProfileRowInput,
    SidebarMode, SpaceLayoutItem, TabLayoutItem,
};
pub use reconcile::{
    DiscrepancyKind, InventoryDiscrepancy, InventoryReconciliationReport,
    reconcile_chrome_inventories,
};
pub use routes::{PROTOTYPE_ROUTES, RouteKind, RouteMeta, lookup_route, parse_browsr_url};
pub use split_layout::{SplitAxis, SplitNode};
