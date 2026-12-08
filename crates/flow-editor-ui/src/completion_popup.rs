//! OpenSchematic-styled, caret-anchored code completion menu.
//!
//! Replaces `gpui-component`'s built-in `CompletionMenu` (which called `cx.propagate()`
//! on `Enter`/`MoveUp`/`MoveDown`, causing browser `beforeinput`/`selectionchange` events
//! to fire a second Enter newline or move the editor caret instead of navigating the list,
//! and lacked custom row visuals for Minecraft block pictures).
//!
//! Features:
//! - Synchronous acceptance on `Enter`, `Tab`, or mouse click (no newline leak, no focus loss).
//! - Clean wrapping `ArrowUp` / `ArrowDown` / `PageUp` / `PageDown` navigation with auto-scroll.
//! - Live filtering while typing or backspacing, `Escape` dismissal, `Ctrl+Space` on-demand open.
//! - Real Minecraft block pictures via [`crate::block_icons::render_block_thumbnail`] for block
//!   suggestions, plus a matching detail/documentation preview card in both Dark and Light themes.

use std::ops::Range;
use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AvailableSpace, Bounds, Element, ElementId, GlobalElementId, HighlightStyle,
    InspectorElementId, InteractiveElement as _, IntoElement, LayoutId, MouseButton,
    ParentElement as _, Pixels, Point, ScrollHandle, SharedString, Size,
    StatefulInteractiveElement as _, Style, Styled as _, StyledText, WeakEntity, Window, deferred,
    div, point, px, rgba,
};
use gpui_component::input::{EditorState, PrepaintCaretGeometry};
use lsp_types::{CompletionItem, CompletionItemKind, Documentation};

use flow_editor_core::catalog::catalog;
use flow_editor_core::item_catalog::{max_stack_size, pretty_item_label};

use crate::icon_provider::{render_block_thumbnail, render_item_thumbnail};
use crate::theme::{
    FONT_MONO, FONT_SANS, accent, accent_ink, bg_app, bg_overlay, bg_panel, bg_surface,
    bg_surface_active, bg_surface_hover, border_strong, border_subtle, current_palette,
    text_muted, text_primary, text_secondary,
};

const ROW_HEIGHT: f32 = 28.0;
const ROW_GAP: f32 = 2.0;
const ROW_STRIDE: f32 = ROW_HEIGHT + ROW_GAP;
const MAX_VISIBLE_ROWS: usize = 9;
const MAX_LIST_HEIGHT: f32 = ROW_STRIDE * MAX_VISIBLE_ROWS as f32;
const LIST_WIDTH: f32 = 380.0;
const DOC_WIDTH: f32 = 252.0;
const POPOVER_GAP: f32 = 6.0;
const CARET_GAP: f32 = 4.0;
const VIEWPORT_MARGIN: f32 = 8.0;

/// Extract the canonical Minecraft block ID from a block completion item's LSP `data` payload.
pub fn completion_block_id(item: &CompletionItem) -> Option<&str> {
    item.data
        .as_ref()
        .and_then(|v| v.get("blockId"))
        .and_then(|v| v.as_str())
}

/// Extract the canonical Minecraft item ID from an item completion item's LSP `data` payload.
pub fn completion_item_id(item: &CompletionItem) -> Option<&str> {
    item.data
        .as_ref()
        .and_then(|v| v.get("itemId"))
        .and_then(|v| v.as_str())
}

/// Pure, unit-testable state machine for the Flow Studio code completion menu.
pub struct StudioCompletionState {
    pub open: bool,
    pub items: Vec<CompletionItem>,
    pub selected_index: usize,
    pub query: String,
    pub trigger_offset: usize,
    pub scroll_handle: ScrollHandle,
    dismissed_at_offset: Option<usize>,
}

impl Default for StudioCompletionState {
    fn default() -> Self {
        Self::new()
    }
}

impl StudioCompletionState {
    pub fn new() -> Self {
        Self {
            open: false,
            items: Vec::new(),
            selected_index: 0,
            query: String::new(),
            trigger_offset: 0,
            scroll_handle: ScrollHandle::new(),
            dismissed_at_offset: None,
        }
    }

    /// Open or refresh the completion list.
    ///
    /// Preserves the previously highlighted item by label when filtering narrows the list,
    /// falling back to index `0`. Closes automatically if `items` is empty.
    pub fn open_with(
        &mut self,
        trigger_offset: usize,
        query: String,
        items: Vec<CompletionItem>,
    ) {
        if items.is_empty() {
            self.close();
            return;
        }
        let prev_label = self
            .open
            .then(|| self.items.get(self.selected_index).map(|i| i.label.clone()))
            .flatten();

        let next_index = prev_label
            .and_then(|lbl| items.iter().position(|i| i.label == lbl))
            .unwrap_or(0);

        self.open = true;
        self.items = items;
        self.selected_index = next_index.min(self.items.len().saturating_sub(1));
        self.query = query;
        self.trigger_offset = trigger_offset;
        self.dismissed_at_offset = None;
        self.ensure_selected_visible();
    }

    /// Move selection by `delta` rows, wrapping cleanly at the list ends.
    pub fn move_selection(&mut self, delta: isize) {
        if !self.open || self.items.is_empty() {
            return;
        }
        let len = self.items.len() as isize;
        let next = (self.selected_index as isize + delta).rem_euclid(len) as usize;
        self.selected_index = next;
        self.ensure_selected_visible();
    }

    /// Directly highlight `index` (e.g. from mouse hover) without scrolling abruptly.
    pub fn select_index(&mut self, index: usize) {
        if self.open && index < self.items.len() {
            self.selected_index = index;
        }
    }

    /// Currently highlighted completion item, if open and non-empty.
    pub fn selected_item(&self) -> Option<&CompletionItem> {
        self.open.then(|| self.items.get(self.selected_index)).flatten()
    }

    /// Dismiss the menu explicitly (e.g. `Escape`), remembering the cursor offset so
    /// non-typing redraws at the same offset do not immediately re-open it.
    pub fn dismiss(&mut self, cursor_offset: Option<usize>) {
        self.open = false;
        self.items.clear();
        self.selected_index = 0;
        self.query.clear();
        self.dismissed_at_offset = cursor_offset;
    }

    /// Close the menu and clear any dismissal latch.
    pub fn close(&mut self) {
        self.open = false;
        self.items.clear();
        self.selected_index = 0;
        self.query.clear();
        self.dismissed_at_offset = None;
    }

    pub fn was_dismissed_at(&self, offset: usize) -> bool {
        self.dismissed_at_offset == Some(offset)
    }

    fn ensure_selected_visible(&self) {
        if self.items.is_empty() {
            return;
        }
        let item_top = self.selected_index as f32 * ROW_STRIDE;
        let item_bottom = item_top + ROW_HEIGHT;
        let visible_h = (self.items.len().min(MAX_VISIBLE_ROWS) as f32) * ROW_STRIDE;
        // GPUI scroll offsets are negative as content scrolls down.
        let cur_top = (-f32::from(self.scroll_handle.offset().y)).max(0.0);
        let cur_bottom = cur_top + visible_h;

        let next_top = if item_top < cur_top {
            item_top
        } else if item_bottom > cur_bottom {
            (item_bottom - visible_h).max(0.0)
        } else {
            cur_top
        };

        if (next_top - cur_top).abs() > 0.5 {
            self.scroll_handle
                .set_offset(point(px(0.0), px(-next_top)));
        }
    }
}

/// Extract the query string currently being completed immediately before `offset` for label
/// highlighting inside the completion menu.
pub fn extract_completion_query(src: &str, offset: usize) -> String {
    let safe = offset.min(src.len());
    if !src.is_char_boundary(safe) {
        return String::new();
    }
    let before = &src[..safe];
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    let line_before = &before[line_start..];

    // Inside an open string literal: highlight what follows the opening quote.
    if let Some(q_idx) = find_last_unclosed_quote(line_before) {
        let typed = &line_before[q_idx + 1..];
        return typed.to_owned();
    }

    // Otherwise highlight the trailing identifier prefix.
    let bytes = before.as_bytes();
    let mut start = safe;
    while start > 0 && (bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_') {
        start -= 1;
    }
    before[start..safe].to_owned()
}

fn find_last_unclosed_quote(line: &str) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut active: Option<(usize, u8)> = None;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some((_, q)) = active {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                active = None;
            }
        } else if b == b'\'' || b == b'"' {
            active = Some((i, b));
        }
        i += 1;
    }
    active.map(|(idx, _)| idx)
}

/// Case-insensitive contiguous match highlight range for `query` inside `label`.
pub fn match_highlight_ranges(query: &str, label: &str) -> Vec<Range<usize>> {
    let q = query.trim();
    if q.is_empty() {
        return Vec::new();
    }
    let label_lower = label.to_ascii_lowercase();
    let q_lower = q.to_ascii_lowercase();
    if let Some(pos) = label_lower.find(&q_lower) {
        let end = pos + q_lower.len();
        if end <= label.len() && label.is_char_boundary(pos) && label.is_char_boundary(end) {
            return vec![pos..end];
        }
    }
    if let Some(q_clean) = q.strip_prefix("minecraft:")
        && !q_clean.is_empty()
    {
        let q_clean_lower = q_clean.to_ascii_lowercase();
        let search_from = if label_lower.starts_with("minecraft:") {
            "minecraft:".len()
        } else {
            0
        };
        if let Some(rel) = label_lower[search_from..].find(&q_clean_lower) {
            let pos = search_from + rel;
            let end = pos + q_clean_lower.len();
            if end <= label.len() && label.is_char_boundary(pos) && label.is_char_boundary(end) {
                return vec![pos..end];
            }
        }
    }
    Vec::new()
}

fn kind_badge(kind: Option<CompletionItemKind>) -> (&'static str, u32) {
    let pal = current_palette();
    match kind {
        Some(CompletionItemKind::METHOD | CompletionItemKind::FUNCTION) => ("fn", pal.data_1),
        Some(CompletionItemKind::VARIABLE) => ("v", pal.data_2),
        Some(CompletionItemKind::FIELD | CompletionItemKind::PROPERTY) => ("p", pal.data_4),
        Some(CompletionItemKind::CLASS | CompletionItemKind::STRUCT | CompletionItemKind::MODULE) => {
            ("T", pal.data_3)
        }
        Some(CompletionItemKind::KEYWORD) => ("kw", pal.data_5),
        Some(CompletionItemKind::SNIPPET) => ("{}", accent_ink()),
        Some(CompletionItemKind::ENUM_MEMBER | CompletionItemKind::VALUE) => ("val", pal.data_6),
        Some(CompletionItemKind::CONSTANT) => ("c", pal.data_2),
        _ => ("·", text_muted()),
    }
}

fn doc_plain_summary(doc: &Documentation, duplicate_sig: Option<&str>) -> Option<String> {
    let raw = match doc {
        Documentation::String(s) => s.as_str(),
        Documentation::MarkupContent(mc) => mc.value.as_str(),
    };
    let mut lines = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.is_empty() {
            continue;
        }
        let cleaned = trimmed.replace("**", "").replace('`', "");
        if lines.is_empty() && duplicate_sig.is_some_and(|sig| sig.trim() == cleaned.trim()) {
            continue;
        }
        lines.push(cleaned);
    }
    if lines.is_empty() {
        None
    } else {
        Some(lines.join("\n"))
    }
}

/// Build the deferred, caret-anchored completion popover element to attach inside the
/// code editor container.
pub fn render_completion_popup(
    editor: WeakEntity<EditorState>,
    state: &StudioCompletionState,
    on_accept: Rc<dyn Fn(usize, &mut Window, &mut App)>,
    on_hover: Rc<dyn Fn(usize, &mut Window, &mut App)>,
    on_dismiss: Rc<dyn Fn(&mut Window, &mut App)>,
) -> Option<AnyElement> {
    if !state.open || state.items.is_empty() {
        return None;
    }

    let items = state.items.clone();
    let selected_index = state.selected_index.min(items.len().saturating_sub(1));
    let query = state.query.clone();
    let scroll_handle = state.scroll_handle.clone();

    Some(
        deferred(CaretAnchoredCompletionPopup::new(
            editor,
            move |anchor, bounds_right, window, _cx| {
                let right_limit = f32::from(bounds_right)
                    .max(LIST_WIDTH + VIEWPORT_MARGIN * 2.0)
                    .min(f32::from(window.viewport_size().width));
                let show_doc_side =
                    f32::from(anchor.x) + LIST_WIDTH + POPOVER_GAP + DOC_WIDTH + VIEWPORT_MARGIN
                        <= right_limit;

                let rows: Vec<AnyElement> = items
                    .iter()
                    .enumerate()
                    .map(|(ix, item)| {
                        let is_selected = ix == selected_index;
                        let block_id = completion_block_id(item);
                        let item_id = completion_item_id(item);
                        let highlights: Vec<(Range<usize>, HighlightStyle)> =
                            match_highlight_ranges(&query, &item.label)
                                .into_iter()
                                .map(|r| {
                                    (
                                        r,
                                        HighlightStyle {
                                            color: Some(rgba(accent_ink()).into()),
                                            font_weight: Some(gpui::FontWeight::SEMIBOLD),
                                            ..Default::default()
                                        },
                                    )
                                })
                                .collect();

                        let leading: AnyElement = if let Some(iid) = item_id {
                            render_item_thumbnail(iid, 20.0)
                        } else if let Some(bid) = block_id {
                            render_block_thumbnail(bid, 20.0)
                        } else {
                            let (glyph, col) = kind_badge(item.kind);
                            div()
                                .w(px(20.0))
                                .h(px(20.0))
                                .flex_shrink_0()
                                .rounded(px(4.0))
                                .bg(rgba(bg_surface()))
                                .border_1()
                                .border_color(rgba(border_subtle()))
                                .flex()
                                .items_center()
                                .justify_center()
                                .font_family(FONT_MONO)
                                .text_size(px(9.5))
                                .text_color(rgba(col))
                                .child(glyph)
                                .into_any_element()
                        };

                        let on_accept_row = on_accept.clone();
                        let on_hover_row = on_hover.clone();
                        let detail_text = item.detail.clone();

                        div()
                            .id(SharedString::from(format!("studio-compl-row-{ix}")))
                            .h(px(ROW_HEIGHT))
                            .w_full()
                            .px(px(7.0))
                            .rounded(px(4.0))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .border_l_2()
                            .border_color(if is_selected {
                                rgba(accent())
                            } else {
                                rgba(0x0000_0000)
                            })
                            .bg(if is_selected {
                                rgba(bg_surface_active())
                            } else {
                                rgba(0x0000_0000)
                            })
                            .hover(|s| {
                                if is_selected {
                                    s.bg(rgba(bg_surface_active()))
                                } else {
                                    s.bg(rgba(bg_surface_hover()))
                                }
                            })
                            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                cx.stop_propagation();
                                (on_accept_row)(ix, window, cx);
                            })
                            .on_hover(move |hovered, window, cx| {
                                if *hovered {
                                    (on_hover_row)(ix, window, cx);
                                }
                            })
                            .child(leading)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .font_family(FONT_MONO)
                                            .text_size(px(12.0))
                                            .text_color(if is_selected {
                                                rgba(text_primary())
                                            } else {
                                                rgba(text_secondary())
                                            })
                                            .truncate()
                                            .child(
                                                StyledText::new(item.label.clone())
                                                    .with_highlights(highlights),
                                            ),
                                    )
                                    .when_some(detail_text, |this, detail| {
                                        this.child(
                                            div()
                                                .max_w(px(124.0))
                                                .text_size(px(10.5))
                                                .font_family(FONT_SANS)
                                                .text_color(rgba(text_muted()))
                                                .truncate()
                                                .child(detail),
                                        )
                                    }),
                            )
                            .into_any_element()
                    })
                    .collect();

                let list_height = ((items.len().min(MAX_VISIBLE_ROWS) as f32) * ROW_STRIDE)
                    .min(MAX_LIST_HEIGHT);

                let list_card = div()
                    .id("studio-completion-list-card")
                    .occlude()
                    .w(px(LIST_WIDTH))
                    .rounded(px(6.0))
                    .bg(rgba(bg_overlay()))
                    .border_1()
                    .border_color(rgba(border_strong()))
                    .shadow_lg()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id("studio-completion-scroll")
                            .h(px(list_height + 8.0))
                            .p(px(4.0))
                            .overflow_y_scroll()
                            .track_scroll(&scroll_handle)
                            .flex()
                            .flex_col()
                            .gap(px(ROW_GAP))
                            .children(rows),
                    )
                    .child(
                        div()
                            .h(px(22.0))
                            .px(px(8.0))
                            .bg(rgba(bg_app()))
                            .border_t_1()
                            .border_color(rgba(border_subtle()))
                            .flex()
                            .items_center()
                            .justify_between()
                            .font_family(FONT_SANS)
                            .text_size(px(10.0))
                            .text_color(rgba(text_muted()))
                            .child("↑↓ navigate · ↵ / Tab accept · Esc close")
                            .child(format!("{}/{}", selected_index + 1, items.len())),
                    );

                let selected = &items[selected_index];
                let doc_card = build_selected_preview_card(selected);
                let on_dismiss_out = on_dismiss.clone();

                div()
                    .id("studio-completion-popover")
                    .occlude()
                    .flex()
                    .when(show_doc_side, |d| d.flex_row().items_start())
                    .when(!show_doc_side, |d| d.flex_col().items_start())
                    .gap(px(POPOVER_GAP))
                    .on_scroll(|_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(list_card)
                    .when_some(doc_card, |d, card| d.child(card))
                    .on_mouse_down_out(move |_, window, cx| {
                        (on_dismiss_out)(window, cx);
                    })
                    .into_any_element()
            },
        ))
        .with_priority(2)
        .into_any_element(),
    )
}

fn build_selected_preview_card(item: &CompletionItem) -> Option<AnyElement> {
    if let Some(item_id) = completion_item_id(item) {
        let display_name = pretty_item_label(item_id);
        let stack_meta = format!("Max stack: {}", max_stack_size(item_id));
        return Some(
            div()
                .id("studio-completion-item-card")
                .occlude()
                .w(px(DOC_WIDTH))
                .p(px(10.0))
                .rounded(px(6.0))
                .bg(rgba(bg_overlay()))
                .border_1()
                .border_color(rgba(border_strong()))
                .shadow_lg()
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(
                    div()
                        .w(px(40.0))
                        .h(px(40.0))
                        .flex_shrink_0()
                        .rounded(px(6.0))
                        .bg(rgba(bg_panel()))
                        .border_1()
                        .border_color(rgba(border_subtle()))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(render_item_thumbnail(item_id, 32.0)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .font_family(FONT_SANS)
                                .text_size(px(12.0))
                                .text_color(rgba(text_primary()))
                                .truncate()
                                .child(display_name),
                        )
                        .child(
                            div()
                                .font_family(FONT_MONO)
                                .text_size(px(10.5))
                                .text_color(rgba(accent_ink()))
                                .truncate()
                                .child(item_id.to_owned()),
                        )
                        .child(
                            div()
                                .font_family(FONT_SANS)
                                .text_size(px(10.0))
                                .text_color(rgba(text_muted()))
                                .truncate()
                                .child(stack_meta),
                        ),
                )
                .into_any_element(),
        );
    }

    if let Some(block_id) = completion_block_id(item) {
        let entry = catalog().get(block_id);
        let display_name = entry
            .map(|e| e.display_name.clone())
            .or_else(|| item.detail.clone())
            .unwrap_or_else(|| block_id.to_owned());
        let kind_meta = entry.map(|e| {
            let short_kind = e.kind.strip_prefix("minecraft:").unwrap_or(e.kind);
            if e.full_cube {
                format!("Full cube · {short_kind}")
            } else {
                format!("Non-cube · {short_kind}")
            }
        });

        return Some(
            div()
                .id("studio-completion-block-card")
                .occlude()
                .w(px(DOC_WIDTH))
                .p(px(10.0))
                .rounded(px(6.0))
                .bg(rgba(bg_overlay()))
                .border_1()
                .border_color(rgba(border_strong()))
                .shadow_lg()
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(
                    div()
                        .w(px(40.0))
                        .h(px(40.0))
                        .flex_shrink_0()
                        .rounded(px(6.0))
                        .bg(rgba(bg_panel()))
                        .border_1()
                        .border_color(rgba(border_subtle()))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(render_block_thumbnail(block_id, 32.0)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .font_family(FONT_SANS)
                                .text_size(px(12.0))
                                .text_color(rgba(text_primary()))
                                .truncate()
                                .child(display_name),
                        )
                        .child(
                            div()
                                .font_family(FONT_MONO)
                                .text_size(px(10.5))
                                .text_color(rgba(accent_ink()))
                                .truncate()
                                .child(block_id.to_owned()),
                        )
                        .when_some(kind_meta, |d, meta| {
                            d.child(
                                div()
                                    .font_family(FONT_SANS)
                                    .text_size(px(10.0))
                                    .text_color(rgba(text_muted()))
                                    .truncate()
                                    .child(meta),
                            )
                        }),
                )
                .into_any_element(),
        );
    }

    let sig = item.detail.clone();
    let doc_text = item
        .documentation
        .as_ref()
        .and_then(|d| doc_plain_summary(d, sig.as_deref()));
    if doc_text.is_none() && sig.is_none() {
        return None;
    }

    Some(
        div()
            .id("studio-completion-doc-card")
            .occlude()
            .w(px(DOC_WIDTH))
            .p(px(10.0))
            .rounded(px(6.0))
            .bg(rgba(bg_overlay()))
            .border_1()
            .border_color(rgba(border_strong()))
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .when_some(sig, |d, s| {
                d.child(
                    div()
                        .px(px(6.0))
                        .py(px(4.0))
                        .rounded(px(4.0))
                        .bg(rgba(bg_panel()))
                        .border_1()
                        .border_color(rgba(border_subtle()))
                        .font_family(FONT_MONO)
                        .text_size(px(11.0))
                        .text_color(rgba(text_primary()))
                        .child(s),
                )
            })
            .when_some(doc_text, |d, text| {
                d.child(
                    div()
                        .font_family(FONT_SANS)
                        .text_size(px(11.5))
                        .text_color(rgba(text_secondary()))
                        .child(text),
                )
            })
            .into_any_element(),
    )
}

fn caret_top(geometry: PrepaintCaretGeometry) -> Pixels {
    geometry.cursor_bounds().origin.y + geometry.scroll_offset().y
}

fn caret_anchor(geometry: PrepaintCaretGeometry) -> Point<Pixels> {
    Point::new(
        (geometry.cursor_bounds().origin.x - px(CARET_GAP)).max(px(VIEWPORT_MARGIN)),
        caret_top(geometry) + geometry.line_height() + px(CARET_GAP),
    )
}

fn fit_popup_origin(
    anchor: Point<Pixels>,
    popup_size: Size<Pixels>,
    geometry: PrepaintCaretGeometry,
    viewport: Size<Pixels>,
) -> Point<Pixels> {
    let editor_right = geometry.input_bounds().right();
    let horiz_limit = if editor_right > popup_size.width + px(VIEWPORT_MARGIN * 2.0) {
        editor_right.min(viewport.width)
    } else {
        viewport.width
    };
    let max_x = (horiz_limit - popup_size.width - px(VIEWPORT_MARGIN)).max(px(VIEWPORT_MARGIN));
    let x = anchor.x.min(max_x).max(px(VIEWPORT_MARGIN));

    let space_below = viewport.height - anchor.y - px(VIEWPORT_MARGIN);
    let space_above = caret_top(geometry) - px(CARET_GAP) - px(VIEWPORT_MARGIN);
    let y = if popup_size.height <= space_below || space_above <= space_below {
        anchor.y
    } else {
        (caret_top(geometry) - px(CARET_GAP) - popup_size.height).max(px(VIEWPORT_MARGIN))
    };

    Point::new(x, y)
}

struct CaretAnchoredCompletionPopup {
    editor: WeakEntity<EditorState>,
    build: Box<dyn Fn(Point<Pixels>, Pixels, &mut Window, &mut App) -> AnyElement>,
    content: Option<AnyElement>,
}

impl CaretAnchoredCompletionPopup {
    fn new(
        editor: WeakEntity<EditorState>,
        build: impl Fn(Point<Pixels>, Pixels, &mut Window, &mut App) -> AnyElement + 'static,
    ) -> Self {
        Self {
            editor,
            build: Box::new(build),
            content: None,
        }
    }
}

impl Element for CaretAnchoredCompletionPopup {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let layout_id = window.request_layout(Style::default(), [], cx);
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(editor) = self.editor.upgrade() else {
            return;
        };
        let Some(geometry) = editor.read(cx).prepaint_caret_geometry() else {
            return;
        };
        let anchor = caret_anchor(geometry);
        let bounds_right = geometry.input_bounds().right();
        let mut content = (self.build)(anchor, bounds_right, window, cx);
        let viewport = window.viewport_size();
        let size = content.layout_as_root(
            Size {
                width: AvailableSpace::Definite(viewport.width),
                height: AvailableSpace::Definite(viewport.height),
            },
            window,
            cx,
        );
        let origin = fit_popup_origin(anchor, size, geometry, viewport);
        content.prepaint_at(origin, window, cx);
        self.content = Some(content);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(content) = self.content.as_mut() {
            content.paint(window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_items(labels: &[&str]) -> Vec<CompletionItem> {
        labels
            .iter()
            .map(|l| CompletionItem {
                label: (*l).to_owned(),
                ..Default::default()
            })
            .collect()
    }

    #[test]
    fn wraps_navigation_and_preserves_selection_while_filtering() {
        let mut st = StudioCompletionState::new();
        st.open_with(6, String::new(), sample_items(&["sphere", "box", "cylinder"]));
        assert!(st.open);
        assert_eq!(st.selected_index, 0);

        st.move_selection(1);
        assert_eq!(st.selected_index, 1);
        assert_eq!(st.selected_item().unwrap().label, "box");

        st.move_selection(2); // wraps from 1 -> 0
        assert_eq!(st.selected_index, 0);

        st.move_selection(-1); // wraps from 0 -> 2
        assert_eq!(st.selected_index, 2);
        assert_eq!(st.selected_item().unwrap().label, "cylinder");

        // Filtering that still contains "cylinder" keeps it highlighted.
        st.open_with(7, "c".into(), sample_items(&["capsule", "cylinder", "cone"]));
        assert_eq!(st.selected_index, 1);
        assert_eq!(st.selected_item().unwrap().label, "cylinder");

        // Filtering out "cylinder" resets cleanly to 0.
        st.open_with(8, "ca".into(), sample_items(&["capsule"]));
        assert_eq!(st.selected_index, 0);
        assert_eq!(st.selected_item().unwrap().label, "capsule");

        // Empty list closes popup.
        st.open_with(9, "caz".into(), Vec::new());
        assert!(!st.open);
    }

    #[test]
    fn dismiss_remembers_offset_until_next_open() {
        let mut st = StudioCompletionState::new();
        st.open_with(10, "sp".into(), sample_items(&["sphere"]));
        st.dismiss(Some(10));
        assert!(!st.open);
        assert!(st.was_dismissed_at(10));
        assert!(!st.was_dismissed_at(11));

        st.open_with(11, "sph".into(), sample_items(&["sphere"]));
        assert!(st.open);
        assert!(!st.was_dismissed_at(10));
    }

    #[test]
    fn extracts_queries_and_highlights_block_and_identifier_matches() {
        assert_eq!(extract_completion_query("const f = Field.cy", 18), "cy");
        assert_eq!(
            extract_completion_query("b.set(0, 0, 0, 'minecraft:stone_b", 33),
            "minecraft:stone_b"
        );
        assert_eq!(
            match_highlight_ranges("stone", "stone_bricks"),
            vec![0..5]
        );
        assert_eq!(
            match_highlight_ranges("minecraft:brick", "minecraft:stone_bricks"),
            vec![16..21]
        );
    }
}
