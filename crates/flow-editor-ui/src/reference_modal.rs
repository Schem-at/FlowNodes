//! In-editor searchable Script Reference & Guides modal (`F1` / `Cmd+K` / `Docs`).
//!
//! Backed directly by `flow_api_spec` — the same single source of truth verified against
//! the live QuickJS-NG engine and powering autocomplete, hover tooltips, and signature help.
//!
//! Visual illustrations (`/docs/scripts/*.png`) are fetched lazily on demand ONLY when the
//! user views an entry or guide that references them — zero first-load or WASM bundle bloat,
//! and zero bundled Mojang assets.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use flow_api_spec::{
    API_SPECS, ApiCategory, ApiSpec, GuideBlock, GuideDoc, GuideSection, ReferenceHit,
    SCRIPT_GUIDES, SearchHitKind, find_for_symbol, search_reference,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Entity, InteractiveElement as _, IntoElement, MouseButton, ObjectFit,
    ParentElement as _, RenderImage, ScrollHandle, SharedString, StatefulInteractiveElement as _,
    Styled as _, StyledImage as _, deferred, div, img, px, rgba,
};
use gpui_component::Sizable as _;
use gpui_component::input::{Input, InputState};

use crate::icon_provider::render_block_thumbnail;
use crate::theme::{
    FONT_MONO, FONT_SANS, accent_ink, accent_invert_bg, accent_invert_text, accent_soft, bg_inset,
    bg_overlay, bg_panel, bg_surface, bg_surface_hover, border_active, border_control,
    border_strong, border_subtle, semantic_run_bg, semantic_run_hover, semantic_run_text,
    text_muted, text_primary, text_secondary,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReferenceMode {
    All,
    Api,
    Guides,
}

impl ReferenceMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Api => "API",
            Self::Guides => "Guides",
        }
    }
}

/// Lazy on-demand cache entry for host docs illustrations (`/docs/scripts/*.png`).
#[derive(Clone)]
pub enum DocImageEntry {
    Loading,
    Loaded {
        image: Arc<RenderImage>,
        width: u32,
        height: u32,
    },
    Unavailable,
}

/// State of the open Reference & Guides modal.
pub struct ReferenceModalState {
    pub query: String,
    pub mode: ReferenceMode,
    pub category: Option<ApiCategory>,
    pub selected: usize,
    pub hits: Vec<ReferenceHit>,
    pub list_scroll: ScrollHandle,
    pub detail_scroll: ScrollHandle,
    pub active_guide_section: Option<&'static str>,
    pub status_toast: Option<String>,
}

impl ReferenceModalState {
    /// Create a fresh modal state, optionally jumping straight to a symbol under the editor caret.
    pub fn open(initial_symbol: Option<&str>) -> Self {
        let mut state = Self {
            query: String::new(),
            mode: ReferenceMode::All,
            category: None,
            selected: 0,
            hits: Vec::new(),
            list_scroll: ScrollHandle::new(),
            detail_scroll: ScrollHandle::new(),
            active_guide_section: None,
            status_toast: None,
        };
        state.recompute_hits();

        if let Some(sym) = initial_symbol
            && let Some(spec) = find_for_symbol(sym)
        {
            if let Some(idx) = state
                .hits
                .iter()
                .position(|h| matches!(h.kind, SearchHitKind::Api(s) if s.id == spec.id))
            {
                state.selected = idx;
                state.list_scroll.scroll_to_item(idx);
            }
        }
        state
    }

    pub fn recompute_hits(&mut self) {
        let include_api = matches!(self.mode, ReferenceMode::All | ReferenceMode::Api);
        let include_guides = matches!(self.mode, ReferenceMode::All | ReferenceMode::Guides);
        let cat = if self.mode == ReferenceMode::Guides {
            None
        } else {
            self.category
        };
        self.hits = search_reference(&self.query, cat, include_api, include_guides);
        if self.hits.is_empty() {
            self.selected = 0;
        } else if self.selected >= self.hits.len() {
            self.selected = 0;
        }
    }

    pub fn set_query(&mut self, query: String) {
        if self.query != query {
            self.query = query;
            self.selected = 0;
            self.active_guide_section = None;
            self.recompute_hits();
            self.list_scroll.scroll_to_item(0);
        }
    }

    pub fn set_mode(&mut self, mode: ReferenceMode) {
        if self.mode != mode {
            self.mode = mode;
            if mode == ReferenceMode::Guides {
                self.category = None;
            }
            self.selected = 0;
            self.active_guide_section = None;
            self.recompute_hits();
            self.list_scroll.scroll_to_item(0);
        }
    }

    pub fn set_category(&mut self, cat: Option<ApiCategory>) {
        if self.category != cat {
            self.category = cat;
            if cat.is_some() && self.mode == ReferenceMode::Guides {
                self.mode = ReferenceMode::Api;
            }
            self.selected = 0;
            self.active_guide_section = None;
            self.recompute_hits();
            self.list_scroll.scroll_to_item(0);
        }
    }

    pub fn move_selection(&mut self, delta: isize) {
        if self.hits.is_empty() {
            return;
        }
        let len = self.hits.len() as isize;
        let next = (self.selected as isize + delta).rem_euclid(len) as usize;
        self.selected = next;
        self.active_guide_section = None;
        self.list_scroll.scroll_to_item(next);
    }

    pub fn active_hit(&self) -> Option<ReferenceHit> {
        self.hits.get(self.selected).copied()
    }

    /// Collect all host doc image paths currently visible in the selected detail view so the
    /// caller can lazily fetch only the images the user is actually looking at.
    pub fn visible_doc_image_paths(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        let Some(hit) = self.active_hit() else {
            return out;
        };
        match hit.kind {
            SearchHitKind::Api(spec) => {
                if let Some(p) = spec.doc_image {
                    out.push(p);
                }
            }
            SearchHitKind::Guide { guide, .. } => {
                for sec in guide.sections {
                    for blk in sec.blocks {
                        if let GuideBlock::Image { path, .. } = blk {
                            out.push(*path);
                        }
                    }
                }
            }
        }
        out
    }
}

/// Interactive actions emitted by the Reference & Guides modal.
#[derive(Clone, Debug)]
pub enum ReferenceModalAction {
    Close,
    SelectIndex(usize),
    SetMode(ReferenceMode),
    SetCategory(Option<ApiCategory>),
    QuickQuery(&'static str),
    InsertCode(String),
    CopyCode(String),
    SelectGuideSection(&'static str),
}

/// Decode raw PNG/JPEG/WebP bytes into a GPUI `RenderImage` (downscaled if huge to stay light on memory).
pub fn decode_doc_image_bytes(bytes: &[u8]) -> Option<(Arc<RenderImage>, u32, u32)> {
    let dyn_img = image::load_from_memory(bytes).ok()?;
    let resized = if dyn_img.width() > 960 {
        dyn_img.thumbnail(960, 640)
    } else {
        dyn_img
    };
    let rgba = resized.to_rgba8();
    let (w, h) = rgba.dimensions();
    let render = crate::preview_provider::rgba_to_render_image(w, h, rgba.into_raw())?;
    Some((render, w, h))
}

#[cfg(not(target_arch = "wasm32"))]
pub fn load_doc_image_native(path: &str) -> Option<(Arc<RenderImage>, u32, u32)> {
    let rel = path.trim_start_matches('/');
    let candidates = [
        std::path::PathBuf::from(rel),
        std::path::PathBuf::from("../openschematic/public").join(rel),
    ];
    for p in candidates {
        if let Ok(bytes) = std::fs::read(&p)
            && let Some(decoded) = decode_doc_image_bytes(&bytes)
        {
            return Some(decoded);
        }
    }
    None
}

/// Render the Reference & Guides content filling its parent container (`size_full()`),
/// suitable for embedding directly inside a `panel-lib` panel (`FlowReferenceView`) or drawer.
#[allow(clippy::too_many_arguments)]
pub fn render_reference_panel(
    state: &ReferenceModalState,
    search_input: &Entity<InputState>,
    doc_images: &HashMap<String, DocImageEntry>,
    left_w: f32,
    show_close: bool,
    on_action: Rc<dyn Fn(ReferenceModalAction, &mut gpui::Window, &mut gpui::App)>,
) -> AnyElement {
    render_reference_card(state, search_input, doc_images, left_w, show_close, on_action)
        .size_full()
        .into_any_element()
}

/// Render the centered Reference & Guides modal overlay.
#[allow(clippy::too_many_arguments)]
pub fn render_reference_modal(
    state: &ReferenceModalState,
    search_input: &Entity<InputState>,
    doc_images: &HashMap<String, DocImageEntry>,
    window_w: f32,
    window_h: f32,
    on_action: Rc<dyn Fn(ReferenceModalAction, &mut gpui::Window, &mut gpui::App)>,
) -> AnyElement {
    let modal_w = (window_w - 64.0).clamp(680.0, 1080.0);
    let modal_h = (window_h - 64.0).clamp(480.0, 760.0);
    let left_w = if modal_w < 820.0 { 248.0 } else { 290.0 };
    let backdrop_close = on_action.clone();

    let modal_card = render_reference_card(state, search_input, doc_images, left_w, true, on_action)
        .w(px(modal_w))
        .h(px(modal_h))
        .rounded(px(12.0))
        .border_1()
        .border_color(rgba(border_strong()))
        .shadow_xl()
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_scroll(|_, _, cx| cx.stop_propagation());

    deferred(
        div()
            .id("reference-modal-backdrop")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(0x0000007a))
            .occlude()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                backdrop_close(ReferenceModalAction::Close, window, cx);
            })
            .child(modal_card),
    )
    .with_priority(60)
    .into_any_element()
}

fn render_reference_card(
    state: &ReferenceModalState,
    search_input: &Entity<InputState>,
    doc_images: &HashMap<String, DocImageEntry>,
    left_w: f32,
    show_close: bool,
    on_action: Rc<dyn Fn(ReferenceModalAction, &mut gpui::Window, &mut gpui::App)>,
) -> gpui::Stateful<gpui::Div> {
    let close_btn = on_action.clone();

    let api_count = API_SPECS.len();
    let guide_count = SCRIPT_GUIDES.len();
    let compact = left_w <= 200.0;

    // Header bar: Search input + Mode tabs + Close button
    let header = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(if compact { 6.0 } else { 10.0 }))
        .px(px(if compact { 10.0 } else { 14.0 }))
        .py(px(if compact { 8.0 } else { 10.0 }))
        .border_b_1()
        .border_color(rgba(border_subtle()))
        .bg(rgba(bg_panel()))
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(6.0))
                .px(px(if compact { 6.0 } else { 8.0 }))
                .py(px(3.0))
                .rounded(px(6.0))
                .bg(rgba(accent_soft()))
                .border_1()
                .border_color(rgba(border_active()))
                .text_size(px(11.0))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(rgba(accent_ink()))
                .child("Docs"),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(if compact { 110.0 } else { 180.0 }))
                .child(Input::new(search_input).small().cleanable(true)),
        )
        .child({
            let mut seg = div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(2.0))
                .p(px(2.0))
                .rounded(px(7.0))
                .bg(rgba(bg_inset()))
                .border_1()
                .border_color(rgba(border_subtle()));
            for mode in [ReferenceMode::All, ReferenceMode::Api, ReferenceMode::Guides] {
                let active = state.mode == mode;
                let cb = on_action.clone();
                let label: SharedString = match mode {
                    ReferenceMode::All => "All".into(),
                    ReferenceMode::Api if compact => "API".into(),
                    ReferenceMode::Api => format!("API ({api_count})").into(),
                    ReferenceMode::Guides if compact => "Guides".into(),
                    ReferenceMode::Guides => format!("Guides ({guide_count})").into(),
                };
                seg = seg.child(
                    div()
                        .id(SharedString::from(format!("ref-mode-{}", mode.label())))
                        .px(px(if compact { 6.0 } else { 9.0 }))
                        .py(px(4.0))
                        .rounded(px(5.0))
                        .cursor_pointer()
                        .text_size(px(11.0))
                        .font_weight(if active {
                            gpui::FontWeight::SEMIBOLD
                        } else {
                            gpui::FontWeight::MEDIUM
                        })
                        .bg(rgba(if active {
                            accent_invert_bg()
                        } else {
                            0x00000000
                        }))
                        .text_color(rgba(if active {
                            accent_invert_text()
                        } else {
                            text_secondary()
                        }))
                        .hover(|s| {
                            if active {
                                s
                            } else {
                                s.bg(rgba(bg_surface_hover()))
                                    .text_color(rgba(text_primary()))
                            }
                        })
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            cx.stop_propagation();
                            cb(ReferenceModalAction::SetMode(mode), window, cx);
                        })
                        .child(label),
                );
            }
            seg
        })
        .when(show_close, |el| {
            el.child(
                div()
                    .id("ref-modal-close")
                    .flex_shrink_0()
                    .px(px(if compact { 6.0 } else { 8.0 }))
                    .py(px(4.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .bg(rgba(bg_surface()))
                    .border_1()
                    .border_color(rgba(border_control()))
                    .text_size(px(11.0))
                    .text_color(rgba(text_secondary()))
                    .hover(|s| s.bg(rgba(bg_surface_hover())).text_color(rgba(text_primary())))
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        close_btn(ReferenceModalAction::Close, window, cx);
                    })
                    .child("Esc"),
            )
        });

    // Category filter bar (visible in All & API modes)
    let category_bar = (state.mode != ReferenceMode::Guides).then(|| {
        let mut bar = div()
            .id("ref-cat-strip")
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(4.0))
            .px(px(if compact { 10.0 } else { 12.0 }))
            .py(px(5.0))
            .border_b_1()
            .border_color(rgba(border_subtle()))
            .bg(rgba(bg_overlay()));

        // "All" pill
        let all_active = state.category.is_none();
        let cb_all = on_action.clone();
        bar = bar.child(
            div()
                .id("ref-cat-all")
                .flex_shrink_0()
                .px(px(8.0))
                .py(px(2.5))
                .rounded(px(999.0))
                .cursor_pointer()
                .text_size(px(10.5))
                .font_weight(if all_active {
                    gpui::FontWeight::SEMIBOLD
                } else {
                    gpui::FontWeight::MEDIUM
                })
                .bg(rgba(if all_active { accent_soft() } else { bg_surface() }))
                .border_1()
                .border_color(rgba(if all_active {
                    border_active()
                } else {
                    border_subtle()
                }))
                .text_color(rgba(if all_active {
                    accent_ink()
                } else {
                    text_secondary()
                }))
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    cb_all(ReferenceModalAction::SetCategory(None), window, cx);
                })
                .child("All"),
        );

        for &cat in ApiCategory::ALL {
            let active = state.category == Some(cat);
            let cb = on_action.clone();
            bar = bar.child(
                div()
                    .id(SharedString::from(format!("ref-cat-{}", cat.short_label())))
                    .flex_shrink_0()
                    .px(px(8.0))
                    .py(px(2.5))
                    .rounded(px(999.0))
                    .cursor_pointer()
                    .text_size(px(10.5))
                    .font_weight(if active {
                        gpui::FontWeight::SEMIBOLD
                    } else {
                        gpui::FontWeight::MEDIUM
                    })
                    .bg(rgba(if active { accent_soft() } else { bg_surface() }))
                    .border_1()
                    .border_color(rgba(if active {
                        border_active()
                    } else {
                        border_subtle()
                    }))
                    .text_color(rgba(if active {
                        accent_ink()
                    } else {
                        text_secondary()
                    }))
                    .hover(|s| s.bg(rgba(bg_surface_hover())).text_color(rgba(text_primary())))
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        cb(ReferenceModalAction::SetCategory(Some(cat)), window, cx);
                    })
                    .child(cat.short_label()),
            );
        }
        bar
    });

    // Left results list
    let left_pane = render_results_list(state, left_w, on_action.clone());

    // Right detail pane
    let right_pane = render_detail_pane(state, doc_images, on_action.clone());

    // Footer status / shortcut bar
    let footer_hint = if compact {
        "↑↓ · Enter insert · Esc close"
    } else {
        "↑↓ navigate · Enter insert · Esc close · Live-verified against flow-engine"
    };
    let footer = div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .px(px(if compact { 10.0 } else { 14.0 }))
        .py(px(6.0))
        .border_t_1()
        .border_color(rgba(border_subtle()))
        .bg(rgba(bg_panel()))
        .text_size(px(10.5))
        .text_color(rgba(text_muted()))
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(format!("{} results", state.hits.len()))
                .when_some(state.status_toast.as_ref(), |el, msg| {
                    el.child(
                        div()
                            .px(px(7.0))
                            .py(px(1.5))
                            .rounded(px(4.0))
                            .bg(rgba(accent_soft()))
                            .text_color(rgba(accent_ink()))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child(msg.clone()),
                    )
                }),
        )
        .child(div().min_w_0().truncate().child(footer_hint));

    div()
        .id("reference-modal-card")
        .flex()
        .flex_col()
        .overflow_hidden()
        .bg(rgba(bg_overlay()))
        .font_family(FONT_SANS)
        .child(header)
        .when_some(category_bar, |el, bar| el.child(bar))
        .child(
            div()
                .flex_1()
                .min_h(px(0.0))
                .flex()
                .flex_row()
                .overflow_hidden()
                .child(left_pane)
                .child(right_pane),
        )
        .child(footer)
}

fn render_results_list(
    state: &ReferenceModalState,
    width: f32,
    on_action: Rc<dyn Fn(ReferenceModalAction, &mut gpui::Window, &mut gpui::App)>,
) -> AnyElement {
    let mut list = div()
        .id("reference-results-scroll")
        .w(px(width))
        .flex_shrink_0()
        .h_full()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .p(px(8.0))
        .bg(rgba(bg_panel()))
        .border_r_1()
        .border_color(rgba(border_subtle()))
        .overflow_y_scroll()
        .track_scroll(&state.list_scroll)
        .on_scroll(|_, _, cx| cx.stop_propagation());

    if state.hits.is_empty() {
        let mut empty = div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .p(px(10.0))
            .child(
                div()
                    .text_size(px(12.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgba(text_primary()))
                    .child("No matches found"),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(rgba(text_muted()))
                    .child("Try searching by plain-language intent:"),
            );

        let mut chips = div().flex().flex_wrap().gap(px(5.0));
        for intent in [
            "hollow",
            "gradient",
            "rotate",
            "erode",
            "dither",
            "chest",
            "shopping list",
        ] {
            let cb = on_action.clone();
            chips = chips.child(
                div()
                    .id(SharedString::from(format!("ref-intent-{intent}")))
                    .px(px(7.0))
                    .py(px(3.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .bg(rgba(bg_surface()))
                    .border_1()
                    .border_color(rgba(border_control()))
                    .text_size(px(10.5))
                    .text_color(rgba(text_secondary()))
                    .hover(|s| s.bg(rgba(bg_surface_hover())).text_color(rgba(text_primary())))
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        cb(ReferenceModalAction::QuickQuery(intent), window, cx);
                    })
                    .child(intent),
            );
        }
        empty = empty.child(chips);
        list = list.child(empty);
        return list.into_any_element();
    }

    // Cap rendered rows at 200 (API_SPECS + SCRIPT_GUIDES is ~185 total, so everything is reachable)
    for (idx, hit) in state.hits.iter().take(220).enumerate() {
        let active = idx == state.selected;
        let cb = on_action.clone();
        match hit.kind {
            SearchHitKind::Api(spec) => {
                let badge = spec.kind.badge();
                let title = spec.display_title();
                let (badge_bg, badge_fg) = badge_colors(badge);
                list = list.child(
                    div()
                        .id(SharedString::from(format!("ref-hit-{idx}")))
                        .flex_shrink_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .px(px(8.0))
                        .py(px(6.0))
                        .rounded(px(6.0))
                        .cursor_pointer()
                        .border_l_2()
                        .border_color(rgba(if active { border_active() } else { 0x00000000 }))
                        .bg(rgba(if active { accent_soft() } else { 0x00000000 }))
                        .hover(|s| {
                            if active {
                                s
                            } else {
                                s.bg(rgba(bg_surface_hover()))
                            }
                        })
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            cx.stop_propagation();
                            cb(ReferenceModalAction::SelectIndex(idx), window, cx);
                        })
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .min_w(px(0.0))
                                .child(
                                    div()
                                        .px(px(4.5))
                                        .py(px(1.0))
                                        .rounded(px(4.0))
                                        .bg(rgba(badge_bg))
                                        .text_size(px(9.5))
                                        .font_family(FONT_MONO)
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(rgba(badge_fg))
                                        .child(badge),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .truncate()
                                        .font_family(FONT_MONO)
                                        .text_size(px(11.5))
                                        .font_weight(if active {
                                            gpui::FontWeight::SEMIBOLD
                                        } else {
                                            gpui::FontWeight::MEDIUM
                                        })
                                        .text_color(rgba(if active {
                                            accent_ink()
                                        } else {
                                            text_primary()
                                        }))
                                        .child(title),
                                ),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(10.5))
                                .text_color(rgba(text_muted()))
                                .child(spec.summary),
                        ),
                );
            }
            SearchHitKind::Guide { guide, section } => {
                let sub: SharedString = match section {
                    Some(sec) => format!("§ {}", sec.title).into(),
                    None => guide.excerpt.into(),
                };
                list = list.child(
                    div()
                        .id(SharedString::from(format!("ref-hit-{idx}")))
                        .flex_shrink_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .px(px(8.0))
                        .py(px(6.0))
                        .rounded(px(6.0))
                        .cursor_pointer()
                        .border_l_2()
                        .border_color(rgba(if active { border_active() } else { 0x00000000 }))
                        .bg(rgba(if active { accent_soft() } else { 0x00000000 }))
                        .hover(|s| {
                            if active {
                                s
                            } else {
                                s.bg(rgba(bg_surface_hover()))
                            }
                        })
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            cx.stop_propagation();
                            cb(ReferenceModalAction::SelectIndex(idx), window, cx);
                        })
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .min_w(px(0.0))
                                .child(
                                    div()
                                        .px(px(5.0))
                                        .py(px(1.0))
                                        .rounded(px(4.0))
                                        .bg(rgba(0x10b98126))
                                        .text_size(px(9.5))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(rgba(0x10b981ff))
                                        .child(format!("G{}", guide.order)),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .truncate()
                                        .text_size(px(11.5))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(rgba(if active {
                                            accent_ink()
                                        } else {
                                            text_primary()
                                        }))
                                        .child(guide.title),
                                ),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(10.5))
                                .text_color(rgba(text_muted()))
                                .child(sub),
                        ),
                );
            }
        }
    }

    list.into_any_element()
}

fn render_detail_pane(
    state: &ReferenceModalState,
    doc_images: &HashMap<String, DocImageEntry>,
    on_action: Rc<dyn Fn(ReferenceModalAction, &mut gpui::Window, &mut gpui::App)>,
) -> AnyElement {
    let mut pane = div()
        .id("reference-detail-scroll")
        .flex_1()
        .min_w(px(0.0))
        .h_full()
        .flex()
        .flex_col()
        .gap(px(14.0))
        .p(px(18.0))
        .bg(rgba(bg_overlay()))
        .overflow_y_scroll()
        .track_scroll(&state.detail_scroll)
        .on_scroll(|_, _, cx| cx.stop_propagation());

    let Some(hit) = state.active_hit() else {
        pane = pane.child(
            div()
                .text_size(px(12.5))
                .text_color(rgba(text_muted()))
                .child("Select an API symbol or guide on the left, or start typing to search."),
        );
        return pane.into_any_element();
    };

    match hit.kind {
        SearchHitKind::Api(spec) => {
            pane = render_api_detail(pane, spec, doc_images, on_action);
        }
        SearchHitKind::Guide { guide, section } => {
            pane = render_guide_detail(
                pane,
                guide,
                state.active_guide_section.or(section.map(|s| s.id)),
                doc_images,
                on_action,
            );
        }
    }

    pane.into_any_element()
}

fn render_api_detail(
    mut pane: gpui::Stateful<gpui::Div>,
    spec: &'static ApiSpec,
    doc_images: &HashMap<String, DocImageEntry>,
    on_action: Rc<dyn Fn(ReferenceModalAction, &mut gpui::Window, &mut gpui::App)>,
) -> gpui::Stateful<gpui::Div> {
    let title = spec.display_title();
    let badge = spec.kind.badge();
    let (badge_bg, badge_fg) = badge_colors(badge);

    // Title + Action buttons row
    let mut top_row = div()
        .flex_shrink_0()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .px(px(6.0))
                        .py(px(2.0))
                        .rounded(px(5.0))
                        .bg(rgba(badge_bg))
                        .text_size(px(10.5))
                        .font_family(FONT_MONO)
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgba(badge_fg))
                        .child(badge),
                )
                .child(
                    div()
                        .font_family(FONT_MONO)
                        .text_size(px(16.0))
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(rgba(text_primary()))
                        .child(title),
                )
                .child(
                    div()
                        .px(px(7.0))
                        .py(px(2.0))
                        .rounded(px(999.0))
                        .bg(rgba(bg_surface()))
                        .border_1()
                        .border_color(rgba(border_subtle()))
                        .text_size(px(10.0))
                        .text_color(rgba(text_muted()))
                        .child(spec.category.label()),
                ),
        );

    let mut actions = div().flex().items_center().gap(px(6.0));
    if !spec.insert.is_empty() {
        let cb = on_action.clone();
        let code = spec.insert.to_owned();
        actions = actions.child(
            div()
                .id("ref-insert-call")
                .px(px(10.0))
                .py(px(5.0))
                .rounded(px(6.0))
                .cursor_pointer()
                .bg(rgba(semantic_run_bg()))
                .text_size(px(11.0))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(rgba(semantic_run_text()))
                .hover(|s| s.bg(rgba(semantic_run_hover())))
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    cb(ReferenceModalAction::InsertCode(code.clone()), window, cx);
                })
                .child("Insert call"),
        );
    }
    if !spec.example.is_empty() {
        let cb = on_action.clone();
        let code = spec.example.to_owned();
        actions = actions.child(
            div()
                .id("ref-insert-example-top")
                .px(px(9.0))
                .py(px(5.0))
                .rounded(px(6.0))
                .cursor_pointer()
                .bg(rgba(bg_surface()))
                .border_1()
                .border_color(rgba(border_control()))
                .text_size(px(11.0))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(rgba(text_primary()))
                .hover(|s| s.bg(rgba(bg_surface_hover())))
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    cb(ReferenceModalAction::InsertCode(code.clone()), window, cx);
                })
                .child("Insert example"),
        );
    }
    top_row = top_row.child(actions);
    pane = pane.child(top_row);

    // Signature well
    pane = pane.child(
        div()
            .flex_shrink_0()
            .px(px(12.0))
            .py(px(8.0))
            .rounded(px(7.0))
            .bg(rgba(bg_inset()))
            .border_1()
            .border_color(rgba(border_subtle()))
            .font_family(FONT_MONO)
            .text_size(px(12.0))
            .text_color(rgba(accent_ink()))
            .child(spec.signature),
    );

    // Summary & details
    pane = pane.child(
        div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .text_size(px(13.0))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(rgba(text_primary()))
                    .child(spec.summary),
            )
            .when(!spec.details.is_empty(), |el| {
                el.child(
                    div()
                        .text_size(px(12.0))
                        .line_height(px(18.0))
                        .text_color(rgba(text_secondary()))
                        .child(spec.details),
                )
            }),
    );

    // Visual strip: block pictures + colour swatches
    if !spec.blocks.is_empty() || !spec.swatches.is_empty() {
        let mut strip = div().flex_shrink_0().flex().flex_wrap().items_center().gap(px(8.0));
        for &blk in spec.blocks {
            let short = blk.strip_prefix("minecraft:").unwrap_or(blk);
            strip = strip.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .px(px(7.0))
                    .py(px(4.0))
                    .rounded(px(6.0))
                    .bg(rgba(bg_surface()))
                    .border_1()
                    .border_color(rgba(border_subtle()))
                    .child(render_block_thumbnail(blk, 20.0))
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .text_size(px(10.5))
                            .text_color(rgba(text_secondary()))
                            .child(short),
                    ),
            );
        }
        for &hex in spec.swatches {
            let hex_str = format!("#{:06x}", hex >> 8);
            strip = strip.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .px(px(7.0))
                    .py(px(4.0))
                    .rounded(px(6.0))
                    .bg(rgba(bg_surface()))
                    .border_1()
                    .border_color(rgba(border_subtle()))
                    .child(
                        div()
                            .w(px(14.0))
                            .h(px(14.0))
                            .rounded(px(3.0))
                            .bg(rgba(hex))
                            .border_1()
                            .border_color(rgba(border_strong())),
                    )
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .text_size(px(10.5))
                            .text_color(rgba(text_secondary()))
                            .child(hex_str),
                    ),
            );
        }
        pane = pane.child(strip);
    }

    // Lazy-loaded host docs illustration (if present)
    if let Some(img_path) = spec.doc_image {
        pane = pane.child(render_doc_image_figure(
            img_path,
            spec.summary,
            doc_images.get(img_path),
        ));
    }

    // Parameters table
    if !spec.params.is_empty() {
        let mut tbl = div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .rounded(px(7.0))
            .border_1()
            .border_color(rgba(border_subtle()))
            .overflow_hidden()
            .child(
                div()
                    .px(px(10.0))
                    .py(px(5.0))
                    .bg(rgba(bg_panel()))
                    .border_b_1()
                    .border_color(rgba(border_subtle()))
                    .text_size(px(10.5))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgba(text_muted()))
                    .child("PARAMETERS"),
            );
        for (i, param) in spec.params.iter().enumerate() {
            tbl = tbl.child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(10.0))
                    .px(px(10.0))
                    .py(px(6.0))
                    .when(i > 0, |el| el.border_t_1().border_color(rgba(border_subtle())))
                    .bg(rgba(bg_surface()))
                    .child(
                        div()
                            .w(px(110.0))
                            .flex_shrink_0()
                            .font_family(FONT_MONO)
                            .text_size(px(11.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgba(text_primary()))
                            .child(param.name),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .font_family(FONT_MONO)
                                            .text_size(px(10.5))
                                            .text_color(rgba(accent_ink()))
                                            .child(param.type_str),
                                    )
                                    .when_some(param.default, |el, def| {
                                        el.child(
                                            div()
                                                .px(px(5.0))
                                                .py(px(0.5))
                                                .rounded(px(4.0))
                                                .bg(rgba(bg_inset()))
                                                .font_family(FONT_MONO)
                                                .text_size(px(10.0))
                                                .text_color(rgba(text_muted()))
                                                .child(format!("= {def}")),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(rgba(text_secondary()))
                                    .child(param.doc),
                            ),
                    ),
            );
        }
        pane = pane.child(tbl);
    }

    // Options bag table
    if !spec.options.is_empty() {
        let mut tbl = div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .rounded(px(7.0))
            .border_1()
            .border_color(rgba(border_subtle()))
            .overflow_hidden()
            .child(
                div()
                    .px(px(10.0))
                    .py(px(5.0))
                    .bg(rgba(bg_panel()))
                    .border_b_1()
                    .border_color(rgba(border_subtle()))
                    .text_size(px(10.5))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgba(text_muted()))
                    .child("OPTIONS BAG (`opts = { ... }`)"),
            );
        for (i, opt) in spec.options.iter().enumerate() {
            tbl = tbl.child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(10.0))
                    .px(px(10.0))
                    .py(px(6.0))
                    .when(i > 0, |el| el.border_t_1().border_color(rgba(border_subtle())))
                    .bg(rgba(bg_surface()))
                    .child(
                        div()
                            .w(px(110.0))
                            .flex_shrink_0()
                            .font_family(FONT_MONO)
                            .text_size(px(11.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgba(text_primary()))
                            .child(opt.name),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .font_family(FONT_MONO)
                                            .text_size(px(10.5))
                                            .text_color(rgba(accent_ink()))
                                            .child(opt.type_str),
                                    )
                                    .when_some(opt.default, |el, def| {
                                        el.child(
                                            div()
                                                .px(px(5.0))
                                                .py(px(0.5))
                                                .rounded(px(4.0))
                                                .bg(rgba(bg_inset()))
                                                .font_family(FONT_MONO)
                                                .text_size(px(10.0))
                                                .text_color(rgba(text_muted()))
                                                .child(format!("default: {def}")),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(rgba(text_secondary()))
                                    .child(opt.doc),
                            ),
                    ),
            );
        }
        pane = pane.child(tbl);
    }

    // Returns row
    pane = pane.child(
        div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(8.0))
            .text_size(px(11.5))
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgba(text_muted()))
                    .child("Returns:"),
            )
            .child(
                div()
                    .px(px(7.0))
                    .py(px(2.0))
                    .rounded(px(5.0))
                    .bg(rgba(bg_inset()))
                    .font_family(FONT_MONO)
                    .text_size(px(11.0))
                    .text_color(rgba(text_primary()))
                    .child(spec.returns),
            ),
    );

    // Errors / limits callout
    if !spec.errors.is_empty() {
        pane = pane.child(
            div()
                .flex_shrink_0()
                .px(px(11.0))
                .py(px(8.0))
                .rounded(px(7.0))
                .bg(rgba(0xf59e0b1a))
                .border_1()
                .border_color(rgba(0xf59e0b55))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(10.5))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgba(0xf59e0bff))
                        .child("Errors & limits"),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(rgba(text_primary()))
                        .child(spec.errors),
                ),
        );
    }

    // Runnable Example card
    if !spec.example.is_empty() {
        pane = pane.child(render_code_example_card(
            "Runnable example (verified in flow-engine)",
            spec.example,
            "api-ex",
            on_action,
        ));
    }

    pane
}

fn render_guide_detail(
    mut pane: gpui::Stateful<gpui::Div>,
    guide: &'static GuideDoc,
    active_section_id: Option<&'static str>,
    doc_images: &HashMap<String, DocImageEntry>,
    on_action: Rc<dyn Fn(ReferenceModalAction, &mut gpui::Window, &mut gpui::App)>,
) -> gpui::Stateful<gpui::Div> {
    // Guide header
    pane = pane.child(
        div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .px(px(7.0))
                            .py(px(2.0))
                            .rounded(px(5.0))
                            .bg(rgba(0x10b98126))
                            .text_size(px(10.5))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgba(0x10b981ff))
                            .child(format!("Guide {} of {}", guide.order, SCRIPT_GUIDES.len())),
                    )
                    .child(
                        div()
                            .text_size(px(17.0))
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(rgba(text_primary()))
                            .child(guide.title),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .line_height(px(18.0))
                    .text_color(rgba(text_secondary()))
                    .child(guide.excerpt),
            ),
    );

    // Section filter pills
    if guide.sections.len() > 1 {
        let mut pills = div().flex_shrink_0().flex().flex_wrap().gap(px(5.0));
        for sec in guide.sections {
            let active = active_section_id == Some(sec.id);
            let cb = on_action.clone();
            let sid = sec.id;
            pills = pills.child(
                div()
                    .id(SharedString::from(format!("ref-gsec-{sid}")))
                    .px(px(8.0))
                    .py(px(3.0))
                    .rounded(px(999.0))
                    .cursor_pointer()
                    .bg(rgba(if active { accent_soft() } else { bg_surface() }))
                    .border_1()
                    .border_color(rgba(if active {
                        border_active()
                    } else {
                        border_subtle()
                    }))
                    .text_size(px(10.5))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(rgba(if active {
                        accent_ink()
                    } else {
                        text_secondary()
                    }))
                    .hover(|s| s.bg(rgba(bg_surface_hover())).text_color(rgba(text_primary())))
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        cb(ReferenceModalAction::SelectGuideSection(sid), window, cx);
                    })
                    .child(sec.title),
            );
        }
        pane = pane.child(pills);
    }

    // Order sections so a jumped-to section floats to the top if chosen, otherwise natural order
    let mut ordered: Vec<&'static GuideSection> = guide.sections.iter().collect();
    if let Some(target_id) = active_section_id
        && let Some(pos) = ordered.iter().position(|s| s.id == target_id)
        && pos > 0
    {
        let chosen = ordered.remove(pos);
        ordered.insert(0, chosen);
    }

    for (s_idx, sec) in ordered.into_iter().enumerate() {
        let mut sec_div = div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .pt(px(if s_idx == 0 { 2.0 } else { 10.0 }))
            .when(s_idx > 0, |el| el.border_t_1().border_color(rgba(border_subtle())))
            .child(
                div()
                    .text_size(px(14.0))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(rgba(text_primary()))
                    .child(sec.title),
            );

        for (b_idx, blk) in sec.blocks.iter().enumerate() {
            match blk {
                GuideBlock::Paragraph(text) => {
                    sec_div = sec_div.child(
                        div()
                            .text_size(px(12.2))
                            .line_height(px(19.0))
                            .text_color(rgba(text_secondary()))
                            .child(*text),
                    );
                }
                GuideBlock::Bullets(items) => {
                    let mut ul = div().flex().flex_col().gap(px(5.0)).pl(px(4.0));
                    for item in *items {
                        ul = ul.child(
                            div()
                                .flex()
                                .items_start()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .text_color(rgba(accent_ink()))
                                        .child("•"),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .text_size(px(12.0))
                                        .line_height(px(18.0))
                                        .text_color(rgba(text_secondary()))
                                        .child(*item),
                                ),
                        );
                    }
                    sec_div = sec_div.child(ul);
                }
                GuideBlock::Callout { title, body } => {
                    sec_div = sec_div.child(
                        div()
                            .px(px(12.0))
                            .py(px(9.0))
                            .rounded(px(7.0))
                            .bg(rgba(accent_soft()))
                            .border_l_2()
                            .border_color(rgba(border_active()))
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgba(accent_ink()))
                                    .child(*title),
                            )
                            .child(
                                div()
                                    .text_size(px(11.8))
                                    .line_height(px(17.5))
                                    .text_color(rgba(text_primary()))
                                    .child(*body),
                            ),
                    );
                }
                GuideBlock::Code { label, code, .. } => {
                    sec_div = sec_div.child(render_code_example_card(
                        label,
                        code,
                        &format!("g-{}-{s_idx}-{b_idx}", guide.order),
                        on_action.clone(),
                    ));
                }
                GuideBlock::Image { path, caption } => {
                    sec_div = sec_div.child(render_doc_image_figure(
                        path,
                        caption,
                        doc_images.get(*path),
                    ));
                }
            }
        }
        pane = pane.child(sec_div);
    }

    pane
}

fn render_code_example_card(
    label: &str,
    code: &str,
    id_prefix: &str,
    on_action: Rc<dyn Fn(ReferenceModalAction, &mut gpui::Window, &mut gpui::App)>,
) -> AnyElement {
    let cb_ins = on_action.clone();
    let cb_cpy = on_action;
    let code_ins = code.to_owned();
    let code_cpy = code.to_owned();

    div()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .rounded(px(8.0))
        .border_1()
        .border_color(rgba(border_subtle()))
        .bg(rgba(bg_inset()))
        .overflow_hidden()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .px(px(10.0))
                .py(px(6.0))
                .bg(rgba(bg_panel()))
                .border_b_1()
                .border_color(rgba(border_subtle()))
                .child(
                    div()
                        .text_size(px(10.5))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgba(text_muted()))
                        .child(label.to_owned()),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .child(
                            div()
                                .id(SharedString::from(format!("{id_prefix}-copy")))
                                .px(px(7.0))
                                .py(px(2.5))
                                .rounded(px(5.0))
                                .cursor_pointer()
                                .bg(rgba(bg_surface()))
                                .border_1()
                                .border_color(rgba(border_control()))
                                .text_size(px(10.5))
                                .text_color(rgba(text_secondary()))
                                .hover(|s| {
                                    s.bg(rgba(bg_surface_hover()))
                                        .text_color(rgba(text_primary()))
                                })
                                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                    cx.stop_propagation();
                                    cb_cpy(
                                        ReferenceModalAction::CopyCode(code_cpy.clone()),
                                        window,
                                        cx,
                                    );
                                })
                                .child("Copy"),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("{id_prefix}-insert")))
                                .px(px(8.0))
                                .py(px(2.5))
                                .rounded(px(5.0))
                                .cursor_pointer()
                                .bg(rgba(semantic_run_bg()))
                                .text_size(px(10.5))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(rgba(semantic_run_text()))
                                .hover(|s| s.bg(rgba(semantic_run_hover())))
                                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                    cx.stop_propagation();
                                    cb_ins(
                                        ReferenceModalAction::InsertCode(code_ins.clone()),
                                        window,
                                        cx,
                                    );
                                })
                                .child("Insert into code"),
                        ),
                ),
        )
        .child(
            div()
                .p(px(11.0))
                .font_family(FONT_MONO)
                .text_size(px(11.5))
                .line_height(px(17.5))
                .text_color(rgba(text_primary()))
                .child(code.to_owned()),
        )
        .into_any_element()
}

fn render_doc_image_figure(
    path: &str,
    caption: &str,
    entry: Option<&DocImageEntry>,
) -> AnyElement {
    let mut fig = div()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .p(px(8.0))
        .rounded(px(8.0))
        .bg(rgba(bg_surface()))
        .border_1()
        .border_color(rgba(border_subtle()));

    match entry {
        Some(DocImageEntry::Loaded {
            image,
            width,
            height,
        }) => {
            let aspect = (*height as f32 / (*width).max(1) as f32).clamp(0.25, 1.0);
            let display_h = (520.0 * aspect).clamp(140.0, 300.0);
            fig = fig.child(
                div()
                    .w_full()
                    .h(px(display_h))
                    .rounded(px(5.0))
                    .overflow_hidden()
                    .bg(rgba(bg_inset()))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        img(Arc::clone(image))
                            .w_full()
                            .h(px(display_h))
                            .object_fit(ObjectFit::Contain),
                    ),
            );
        }
        Some(DocImageEntry::Loading) | None => {
            fig = fig.child(
                div()
                    .w_full()
                    .h(px(110.0))
                    .rounded(px(5.0))
                    .bg(rgba(bg_inset()))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(11.0))
                    .text_color(rgba(text_muted()))
                    .child(format!("Loading illustration ({path})…")),
            );
        }
        Some(DocImageEntry::Unavailable) => {
            // Gracefully show caption without a broken image box
        }
    }

    fig.child(
        div()
            .text_size(px(11.0))
            .text_color(rgba(text_muted()))
            .child(caption.to_owned()),
    )
    .into_any_element()
}

fn badge_colors(badge: &str) -> (u32, u32) {
    match badge {
        "cls" => (0x3b82f626, 0x60a5faff),
        "mod" => (0x8b5cf626, 0xa78bfaff),
        "fn" => (0x06b6d426, 0x22d3eeff),
        "in" => (0x10b98126, 0x34d399ff),
        "prop" | "const" => (0xf59e0b26, 0xfbbf24ff),
        _ => (0x64748b26, 0x94a3b8ff),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_directly_to_symbol_under_cursor_and_searches_intent() {
        let mut st = ReferenceModalState::open(Some("Field.smoothUnion"));
        let Some(hit) = st.active_hit() else {
            panic!("expected active hit");
        };
        assert!(matches!(hit.kind, SearchHitKind::Api(s) if s.id == "Field#.smoothUnion"));

        st.set_query("hollow".to_owned());
        assert!(!st.hits.is_empty());
        assert!(
            st.hits
                .iter()
                .take(5)
                .any(|h| matches!(h.kind, SearchHitKind::Api(s) if s.id == "Build#.hollowBox" || s.id == "Field#.shell"))
        );

        st.set_mode(ReferenceMode::Guides);
        st.set_query(String::new());
        assert_eq!(st.hits.len(), SCRIPT_GUIDES.len());
    }

    #[test]
    fn collects_visible_doc_images_lazily_only_for_selected_entry() {
        let st = ReferenceModalState::open(Some("Field.sphere"));
        assert_eq!(
            st.visible_doc_image_paths(),
            vec!["/docs/scripts/ref-primitives.png"]
        );

        let st_no_img = ReferenceModalState::open(Some("Build.create"));
        assert!(st_no_img.visible_doc_image_paths().is_empty());
    }
}
