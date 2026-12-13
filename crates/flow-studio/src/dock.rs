//! Dockable workspace engine for Flow Studio built on `gpui_component::dock` (`gpui_base::dock`).
//!
//! Provides:
//! - Dockable panels for `Graph`, `Inspect`, and `Run & Outputs` so any combination can be
//!   tabbed together, split side-by-side or stacked vertically, zoomed full-screen, resized,
//!   or closed and reopened at will.
//! - A bespoke `StudioDockSkin` (`DockAreaRenderer` + `TabGroupRenderer`) styled directly with
//!   Flow Studio's obsidian/charcoal design tokens and Geist typography, with zero external SVG
//!   asset dependencies on either native macOS or `wasm32` web.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AnyElement, AnyView, App, AppContext as _, Axis, Context, CursorStyle, Div, Empty, Entity,
    EventEmitter, FocusHandle, Focusable, FontWeight, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, Render, SharedString, Stateful, StatefulInteractiveElement as _,
    Styled as _, Subscription, WeakEntity, Window, div, prelude::FluentBuilder as _, px, rgba, size,
};
use gpui_component::Placement;
use gpui_component::dock::{
    BasePanel, BasePanelView, DockArea, DockAreaRenderer, DockLayout, DragPanel, DropIndicator,
    NodeId, PanelEvent, PanelId, TabGroup, TabGroupContext, TabGroupRenderer,
};
use gpui_graph::GraphCanvasView;

use crate::app::FlowStudioView;
use crate::icons::{StudioIcon, icon};
use crate::theme::*;

/// Logical panels that can be docked, tabbed, split, maximized, or closed in Flow Studio.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StudioPanelKind {
    Graph,
    Code,
    Inspect,
    Run,
}

impl StudioPanelKind {
    pub const fn panel_name(self) -> &'static str {
        match self {
            Self::Graph => "flow.graph",
            Self::Code => "flow.code",
            Self::Inspect => "flow.inspect",
            Self::Run => "flow.run",
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::Graph => "Graph",
            Self::Code => "Code",
            Self::Inspect => "Inspect",
            Self::Run => "Run & Outputs",
        }
    }

    pub const fn closable(self) -> bool {
        match self {
            Self::Graph => false,
            Self::Code | Self::Inspect | Self::Run => true,
        }
    }

    /// Graph and Code hide the dock tab bar when alone in their pane (Graph stays distraction-free;
    /// Code renders its own IDE script-tab and action bar flush at the top). When tabbed with
    /// another panel (e.g. Code + Inspect in Studio/Split), the dock tab bar appears automatically.
    pub const fn hide_title_bar_when_alone(self) -> bool {
        matches!(self, Self::Graph | Self::Code)
    }

    pub fn from_panel_name(name: &str) -> Option<Self> {
        match name {
            "flow.graph" => Some(Self::Graph),
            "flow.code" => Some(Self::Code),
            "flow.inspect" => Some(Self::Inspect),
            "flow.run" => Some(Self::Run),
            _ => None,
        }
    }
}

/// Built-in one-click workspace layout presets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspacePreset {
    /// Code-first: full-height `Code` editor on the left, `Run & Outputs` (inputs + 3D view) on the right.
    Code,
    /// Studio: Graph top-left, tabbed `Code` / `Inspect` bottom-left, `Run & Outputs` on the right.
    Studio,
    /// Graph-first: full-height Graph on the left, tabbed `Run & Outputs` / `Code` / `Inspect` on the right.
    Default,
    /// Stacked split: Graph on the left, `Run & Outputs` on top and tabbed `Code` / `Inspect` below on the right.
    Split,
}

impl WorkspacePreset {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Code => "Code",
            Self::Studio => "Studio",
            Self::Default => "Graph",
            Self::Split => "Split",
        }
    }
}

/// Shared visibility flags updated by dock panel lifecycle hooks (`set_active` / `on_removed`)
/// so `FlowStudioView` knows at any instant which panels are mounted on screen.
#[derive(Clone, Default)]
pub struct PanelVisibility {
    pub graph: Rc<Cell<bool>>,
    pub code: Rc<Cell<bool>>,
    pub inspect: Rc<Cell<bool>>,
    pub run: Rc<Cell<bool>>,
}

impl PanelVisibility {
    pub fn flag(&self, kind: StudioPanelKind) -> Rc<Cell<bool>> {
        match kind {
            StudioPanelKind::Graph => self.graph.clone(),
            StudioPanelKind::Code => self.code.clone(),
            StudioPanelKind::Inspect => self.inspect.clone(),
            StudioPanelKind::Run => self.run.clone(),
        }
    }

    pub fn is_visible(&self, kind: StudioPanelKind) -> bool {
        match kind {
            StudioPanelKind::Graph => self.graph.get(),
            StudioPanelKind::Code => self.code.get(),
            StudioPanelKind::Inspect => self.inspect.get(),
            StudioPanelKind::Run => self.run.get(),
        }
    }
}

/// Dockable panel hosting the node-graph canvas.
pub struct GraphDockPanel {
    canvas: Entity<GraphCanvasView>,
    studio: WeakEntity<FlowStudioView>,
    active_flag: Rc<Cell<bool>>,
}

impl GraphDockPanel {
    pub fn new(
        canvas: Entity<GraphCanvasView>,
        studio: WeakEntity<FlowStudioView>,
        active_flag: Rc<Cell<bool>>,
    ) -> Self {
        Self {
            canvas,
            studio,
            active_flag,
        }
    }
}

impl EventEmitter<PanelEvent> for GraphDockPanel {}

impl Focusable for GraphDockPanel {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.canvas.focus_handle(cx)
    }
}

impl BasePanel for GraphDockPanel {
    fn panel_name(&self) -> &'static str {
        StudioPanelKind::Graph.panel_name()
    }

    fn closable(&self, _: &App) -> bool {
        StudioPanelKind::Graph.closable()
    }

    fn zoomable(&self, _: &App) -> bool {
        true
    }

    fn set_active(&mut self, active: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.active_flag.set(active);
        let studio = self.studio.clone();
        cx.defer(move |cx| {
            let _ = studio.update(cx, |_, cx| cx.notify());
        });
    }

    fn on_removed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.active_flag.set(false);
        let studio = self.studio.clone();
        cx.defer(move |cx| {
            let _ = studio.update(cx, |_, cx| cx.notify());
        });
    }
}

impl Render for GraphDockPanel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.canvas.clone())
    }
}

/// Dockable panel delegating its body rendering to `FlowStudioView` (`Inspect` or `Run & Outputs`).
pub struct StudioContentPanel {
    kind: StudioPanelKind,
    studio: WeakEntity<FlowStudioView>,
    focus: FocusHandle,
    active_flag: Rc<Cell<bool>>,
    _studio_obs: Subscription,
}

impl StudioContentPanel {
    pub fn new(
        kind: StudioPanelKind,
        studio_entity: &Entity<FlowStudioView>,
        active_flag: Rc<Cell<bool>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let _studio_obs = cx.observe(studio_entity, |_, _, cx| cx.notify());
        Self {
            kind,
            studio: studio_entity.downgrade(),
            focus: cx.focus_handle(),
            active_flag,
            _studio_obs,
        }
    }
}

impl EventEmitter<PanelEvent> for StudioContentPanel {}

impl Focusable for StudioContentPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl BasePanel for StudioContentPanel {
    fn panel_name(&self) -> &'static str {
        self.kind.panel_name()
    }

    fn closable(&self, _: &App) -> bool {
        self.kind.closable()
    }

    fn zoomable(&self, _: &App) -> bool {
        true
    }

    fn set_active(&mut self, active: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.active_flag.set(active);
        let studio = self.studio.clone();
        cx.defer(move |cx| {
            let _ = studio.update(cx, |_, cx| cx.notify());
        });
    }

    fn on_added_to(&mut self, _: WeakEntity<TabGroup>, _: &mut Window, cx: &mut Context<Self>) {
        let studio = self.studio.clone();
        cx.defer(move |cx| {
            let _ = studio.update(cx, |_, cx| cx.notify());
        });
    }

    fn on_removed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.active_flag.set(false);
        let studio = self.studio.clone();
        cx.defer(move |cx| {
            let _ = studio.update(cx, |_, cx| cx.notify());
        });
    }
}

impl Render for StudioContentPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(studio) = self.studio.upgrade() else {
            return div().size_full().bg(rgba(bg_panel())).into_any_element();
        };
        let kind = self.kind;
        let body = studio.update(cx, |studio, studio_cx| match kind {
            StudioPanelKind::Code => studio.render_code_panel(studio_cx),
            StudioPanelKind::Inspect => studio.render_inspector_panel(studio_cx),
            StudioPanelKind::Run => studio.render_run_panel(studio_cx),
            StudioPanelKind::Graph => div().size_full().into_any_element(),
        });
        div()
            .size_full()
            .bg(rgba(bg_panel()))
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(body)
            .into_any_element()
    }
}

/// Build a `DockLayout` for one of the studio workspace presets.
pub fn build_preset_layout(
    preset: WorkspacePreset,
    graph: &Entity<GraphDockPanel>,
    code: &Entity<StudioContentPanel>,
    inspect: &Entity<StudioContentPanel>,
    run: &Entity<StudioContentPanel>,
) -> DockLayout {
    build_preset_layout_for_width(preset, false, graph, code, inspect, run)
}

/// Build a `DockLayout` for one of the studio workspace presets, stacking panes vertically
/// on narrow/mobile viewports (`is_narrow == true`, e.g. `< 680 px`) so the code editor and
/// Run & Outputs panels each receive full viewport width instead of being crushed side-by-side.
pub fn build_preset_layout_for_width(
    preset: WorkspacePreset,
    is_narrow: bool,
    graph: &Entity<GraphDockPanel>,
    code: &Entity<StudioContentPanel>,
    inspect: &Entity<StudioContentPanel>,
    run: &Entity<StudioContentPanel>,
) -> DockLayout {
    if is_narrow {
        return match preset {
            WorkspacePreset::Code => DockLayout::v_split()
                .child(DockLayout::tabs().panel(code.clone()), None)
                .child(DockLayout::tabs().panel(run.clone()), None),
            WorkspacePreset::Studio => DockLayout::v_split()
                .child(
                    DockLayout::tabs()
                        .panel(graph.clone())
                        .panel(code.clone())
                        .panel(inspect.clone())
                        .active_index(0),
                    None,
                )
                .child(DockLayout::tabs().panel(run.clone()), None),
            WorkspacePreset::Default | WorkspacePreset::Split => DockLayout::v_split()
                .child(DockLayout::tabs().panel(graph.clone()), None)
                .child(
                    DockLayout::tabs()
                        .panel(run.clone())
                        .panel(code.clone())
                        .panel(inspect.clone())
                        .active_index(0),
                    None,
                ),
        };
    }

    match preset {
        WorkspacePreset::Code => DockLayout::h_split()
            .child(DockLayout::tabs().panel(code.clone()), None)
            .child(DockLayout::tabs().panel(run.clone()), Some(px(520.0))),
        WorkspacePreset::Studio => DockLayout::h_split()
            .child(
                DockLayout::v_split()
                    .child(DockLayout::tabs().panel(graph.clone()), None)
                    .child(
                        DockLayout::tabs()
                            .panel(code.clone())
                            .panel(inspect.clone())
                            .active_index(0),
                        Some(px(330.0)),
                    ),
                None,
            )
            .child(DockLayout::tabs().panel(run.clone()), Some(px(450.0))),
        WorkspacePreset::Default => DockLayout::h_split()
            .child(DockLayout::tabs().panel(graph.clone()), None)
            .child(
                DockLayout::tabs()
                    .panel(run.clone())
                    .panel(code.clone())
                    .panel(inspect.clone())
                    .active_index(0),
                Some(px(450.0)),
            ),
        WorkspacePreset::Split => DockLayout::h_split()
            .child(DockLayout::tabs().panel(graph.clone()), None)
            .child(
                DockLayout::v_split()
                    .child(DockLayout::tabs().panel(run.clone()), None)
                    .child(
                        DockLayout::tabs()
                            .panel(code.clone())
                            .panel(inspect.clone())
                            .active_index(0),
                        None,
                    ),
                Some(px(460.0)),
            ),
    }
}

/// Create the studio `DockArea` with our custom `StudioDockSkin`.
pub fn create_studio_dock_area(window: &mut Window, cx: &mut App) -> Entity<DockArea> {
    cx.new(|cx| {
        DockArea::new("flow-studio-dock", Some(1), window, cx).with_renderer(Rc::new(StudioDockSkin))
    })
}

/// Custom obsidian/charcoal dock skin over `gpui_base::dock`.
pub struct StudioDockSkin;

impl DockAreaRenderer for StudioDockSkin {
    fn frame(&self, _: &mut Window, _: &mut App) -> Stateful<Div> {
        div().id("flow-dock-area").bg(rgba(bg_app()))
    }

    fn center_frame(&self, _: &mut Window, _: &mut App) -> Stateful<Div> {
        div().id("flow-dock-center").bg(rgba(bg_app()))
    }

    fn split_frame(&self, node: NodeId, _: Axis, _: &mut Window, _: &mut App) -> Stateful<Div> {
        div()
            .id(("flow-dock-split", node.as_u64()))
            .bg(rgba(bg_app()))
    }

    fn tab_group_renderer(&self) -> Rc<dyn TabGroupRenderer> {
        Rc::new(StudioTabGroupSkin)
    }
}

struct StudioTabGroupSkin;

struct DragTabGhost {
    title: SharedString,
}

impl Render for DragTabGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_3()
            .py(px(5.0))
            .rounded(px(6.0))
            .bg(rgba(bg_overlay()))
            .border_1()
            .border_color(rgba(border_active()))
            .text_size(px(11.0))
            .font_family(FONT_SANS)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgba(text_primary()))
            .child(self.title.to_uppercase())
    }
}

fn panel_display_title(panel: &std::sync::Arc<dyn BasePanelView>, cx: &App) -> SharedString {
    let name = panel.panel_name(cx);
    StudioPanelKind::from_panel_name(name)
        .map(|kind| SharedString::from(kind.title()))
        .unwrap_or_else(|| SharedString::from(name))
}

fn panel_icon(panel: &std::sync::Arc<dyn BasePanelView>, cx: &App) -> StudioIcon {
    match StudioPanelKind::from_panel_name(panel.panel_name(cx)) {
        Some(StudioPanelKind::Code) => StudioIcon::Code,
        Some(StudioPanelKind::Inspect) => StudioIcon::Sliders,
        Some(StudioPanelKind::Run) => StudioIcon::Terminal,
        Some(StudioPanelKind::Graph) | None => StudioIcon::Layers,
    }
}

fn panel_hides_chrome_alone(panel: &std::sync::Arc<dyn BasePanelView>, cx: &App) -> bool {
    StudioPanelKind::from_panel_name(panel.panel_name(cx))
        .is_some_and(StudioPanelKind::hide_title_bar_when_alone)
}

impl TabGroupRenderer for StudioTabGroupSkin {
    fn frame(&self, group: &TabGroupContext, _: &mut Window, _: &mut App) -> Stateful<Div> {
        div()
            .id(("flow-tab-group", group.node().as_u64()))
            .bg(rgba(bg_panel()))
    }

    fn content_frame(&self, group: &TabGroupContext, _: &mut Window, _: &mut App) -> Stateful<Div> {
        div()
            .id(("flow-tab-content-frame", group.node().as_u64()))
            .relative()
            .bg(rgba(bg_app()))
    }

    fn render_tab_bar(
        &self,
        group: &TabGroupContext,
        _: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let visible_indices: Vec<usize> = group
            .panels()
            .iter()
            .enumerate()
            .filter(|(_, p)| p.visible(cx))
            .map(|(ix, _)| ix)
            .collect();

        if visible_indices.is_empty() {
            return Empty.into_any_element();
        }

        // Keep Graph canvas chrome-free when it's the sole panel in its pane and not zoomed.
        if visible_indices.len() == 1 && !group.is_zoomed() {
            let panel = &group.panels()[visible_indices[0]];
            if panel_hides_chrome_alone(panel, cx) {
                return Empty.into_any_element();
            }
        }

        let node_id = group.node().as_u64();
        let active_ix = group.active_ix();
        let draggable = group.is_draggable();
        let droppable = group.is_droppable();
        let is_zoomed = group.is_zoomed();

        let mut tabs_row = div()
            .id(("flow-tab-strip", node_id))
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .flex()
            .flex_row()
            .items_stretch()
            .overflow_hidden();

        for ix in visible_indices {
            let panel = &group.panels()[ix];
            let title = panel_display_title(panel, cx);
            let _ = panel_icon(panel, cx);
            let panel_id = panel.panel_id(cx);
            let is_active = ix == active_ix;
            let closable = group.is_panel_closable(panel_id, cx);
            let drag = draggable.then(|| group.drag_panel(ix, cx)).flatten();

            let group_for_select = group.clone();
            let group_for_drop = group.clone();
            let group_for_close = group.clone();

            let mut tab = div()
                .id((SharedString::from(format!("dock-tab-{node_id}-{ix}")), ix))
                .relative()
                .h_full()
                .px(px(12.0))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(7.0))
                .border_r_1()
                .border_color(rgba(border_subtle()))
                .when(is_active, |s| {
                    s.bg(rgba(bg_panel()))
                        .text_color(rgba(text_primary()))
                        .font_weight(FontWeight::SEMIBOLD)
                })
                .when(!is_active, |s| {
                    s.bg(rgba(bg_panel()))
                        .text_color(rgba(text_muted()))
                        .hover(|h| h.bg(rgba(bg_surface())).text_color(rgba(text_primary())))
                })
                .text_size(px(11.0))
                .whitespace_nowrap()
                .cursor(if draggable {
                    CursorStyle::OpenHand
                } else {
                    CursorStyle::PointingHand
                })
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    group_for_select.select_tab(ix, window, cx);
                })
                .when_some(drag, |this, drag| {
                    let ghost_title = title.clone();
                    this.on_drag(drag, move |drag, offset, _, cx| {
                        cx.stop_propagation();
                        drag.set_drag_offset(offset);
                        drag.set_preview_size(size(px(140.0), px(28.0)));
                        cx.new(|_| DragTabGhost {
                            title: ghost_title.clone(),
                        })
                    })
                })
                .when(droppable, |this| {
                    this.drag_over::<DragPanel>(|style, _, _, _| {
                        style.bg(rgba(bg_surface()))
                    })
                    .on_drop(move |drag: &DragPanel, window, cx| {
                        group_for_drop.drop_panel(drag.clone(), Some(ix), true, window, cx);
                    })
                });

            // OpenSchematic TileHeader leading dot: red on active panel tab, muted dot on inactive
            tab = tab
                .child(
                    div()
                        .w(px(6.0))
                        .h(px(6.0))
                        .flex_shrink_0()
                        .rounded_full()
                        .bg(if is_active {
                            rgba(accent())
                        } else {
                            rgba(dot_color())
                        }),
                )
                .child(title.to_uppercase());

            if closable {
                tab = tab.child(
                    div()
                        .id((SharedString::from(format!("dock-close-{node_id}-{ix}")), ix))
                        .w(px(18.0))
                        .h(px(18.0))
                        .rounded(px(4.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|s| s.bg(rgba(bg_surface())))
                        .active(|s| s.opacity(0.75))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            group_for_close.close(panel_id, window, cx);
                        })
                        .child(icon(StudioIcon::Close, 10.5, text_muted())),
                );
            }

            if is_active {
                tab = tab.child(
                    div()
                        .absolute()
                        .left(px(0.0))
                        .right(px(0.0))
                        .bottom_0()
                        .h(px(1.5))
                        .bg(rgba(accent())),
                );
            }

            tabs_row = tabs_row.child(tab);
        }

        // Trailing empty space in the tab bar accepts panel drops to append as a tab.
        let group_for_trail_drop = group.clone();
        tabs_row = tabs_row.child(
            div()
                .id(("flow-tab-trail", node_id))
                .flex_1()
                .h_full()
                .when(droppable, |this| {
                    this.drag_over::<DragPanel>(|style, _, _, _| {
                        style.bg(rgba(bg_surface_hover()))
                    })
                    .on_drop(move |drag: &DragPanel, window, cx| {
                        group_for_trail_drop.drop_panel(drag.clone(), None, true, window, cx);
                    })
                }),
        );

        let group_for_zoom = group.clone();
        let zoom_btn = div()
            .id(("flow-tab-zoom", node_id))
            .w(px(24.0))
            .h(px(22.0))
            .rounded(px(4.0))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .when(is_zoomed, |s| s.bg(rgba(bg_surface_active())))
            .hover(|s| s.bg(rgba(bg_surface_hover())))
            .active(|s| s.opacity(0.8))
            .on_click(move |_, window, cx| {
                group_for_zoom.toggle_zoom(window, cx);
            })
            .child(icon(
                if is_zoomed {
                    StudioIcon::Minimize
                } else {
                    StudioIcon::Maximize
                },
                12.5,
                if is_zoomed { text_primary() } else { text_muted() },
            ));

        div()
            .id(("flow-tab-bar", node_id))
            .h(px(34.0))
            .w_full()
            .flex_shrink_0()
            .bg(rgba(bg_panel()))
            .border_b_1()
            .border_color(rgba(border_subtle()))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(tabs_row)
            .child(
                div()
                    .px(px(6.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(2.0))
                    .child(zoom_btn),
            )
            .into_any_element()
    }

    fn render_active_panel(
        &self,
        panel: AnyView,
        group: &TabGroupContext,
        _: &mut Window,
        _: &mut App,
    ) -> AnyElement {
        if group.is_collapsed() {
            return Empty.into_any_element();
        }
        div()
            .size_full()
            .flex_1()
            .min_h(px(0.0))
            .overflow_hidden()
            .child(panel)
            .into_any_element()
    }

    fn render_drop_indicator(
        &self,
        indicator: DropIndicator,
        _: &mut Window,
        _: &mut App,
    ) -> Option<AnyElement> {
        let to = indicator.to();
        let label = match indicator.placement() {
            Some(Placement::Left) => "Split Left",
            Some(Placement::Right) => "Split Right",
            Some(Placement::Top) => "Split Top",
            Some(Placement::Bottom) => "Split Bottom",
            None => "Stack as Tab",
        };

        Some(
            div()
                .absolute()
                .left(to.origin().x + px(4.0))
                .top(to.origin().y + px(4.0))
                .w((to.size().width - px(8.0)).max(px(16.0)))
                .h((to.size().height - px(8.0)).max(px(16.0)))
                .rounded(px(8.0))
                .bg(rgba(accent_soft()))
                .border_1()
                .border_color(rgba(accent()))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .px(px(10.0))
                        .py(px(4.0))
                        .rounded(px(6.0))
                        .bg(rgba(bg_overlay()))
                        .border_1()
                        .border_color(rgba(border_active()))
                        .text_size(px(11.0))
                        .font_family(FONT_SANS)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgba(text_primary()))
                        .child(label.to_uppercase()),
                )
                .into_any_element(),
        )
    }
}

/// Helper to check whether a given panel entity is currently present anywhere in `DockArea`.
pub fn is_panel_in_dock<P: BasePanel>(area: &DockArea, panel: &Entity<P>) -> bool {
    area.panel(PanelId::from(panel.entity_id())).is_some()
}
