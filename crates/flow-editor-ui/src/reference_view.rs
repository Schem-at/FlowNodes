//! Standalone embeddable searchable API Reference & Guides GPUI view (`"flow.reference"`).
//!
//! Takes its size from its parent (`size_full()`), opens no windows, follows `cx.theme()`
//! (with optional host [`StudioPalette`] override), and emits insert/copy/close events.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    App, AppContext as _, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render, Styled as _,
    Subscription, Window, canvas, div, px,
};
use gpui_component::ActiveTheme as _;
use gpui_component::input::{InputEvent, InputState};

use crate::icon_provider::{IconProvider, SwatchIconProvider, with_icon_provider};
use crate::reference_modal::{
    DocImageEntry, ReferenceModalAction, ReferenceModalState, render_reference_panel,
};
use crate::theme::{StudioPalette, with_palette};

/// Events emitted by [`FlowReferenceView`].
#[derive(Clone, Debug)]
pub enum FlowReferenceEvent {
    InsertCode(String),
    CopyCode(String),
    CloseRequested,
}

/// Embeddable searchable Reference & Guides panel backed by `flow_api_spec`.
pub struct FlowReferenceView {
    state: ReferenceModalState,
    search_input: Entity<InputState>,
    doc_images: HashMap<String, DocImageEntry>,
    icons: Arc<dyn IconProvider>,
    palette_override: Option<StudioPalette>,
    show_close: bool,
    panel_width: Rc<Cell<f32>>,
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<FlowReferenceEvent> for FlowReferenceView {}

impl Focusable for FlowReferenceView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl FlowReferenceView {
    pub fn new(
        initial_symbol: Option<&str>,
        icons: Arc<dyn IconProvider>,
        show_close: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = ReferenceModalState::open(initial_symbol);
        let initial_q = state.query.clone();
        let search_input = cx.new(|cx| {
            let mut st = InputState::new(window, cx)
                .placeholder("Search APIs, guides, or intent (e.g. hollow, gradient, chest)...");
            if !initial_q.is_empty() {
                st.set_value(initial_q, window, cx);
            }
            st
        });

        let sub = cx.subscribe_in(&search_input, window, |this, input, event, _window, cx| {
            if matches!(event, InputEvent::Change) {
                let q = input.read(cx).value().to_string();
                this.state.set_query(q);
                cx.notify();
            }
        });

        Self {
            state,
            search_input,
            doc_images: HashMap::new(),
            icons,
            palette_override: None,
            show_close,
            panel_width: Rc::new(Cell::new(0.0)),
            focus_handle: cx.focus_handle(),
            _subscriptions: vec![sub],
        }
    }

    pub fn new_default(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::new(None, Arc::new(SwatchIconProvider), false, window, cx)
    }

    pub fn set_palette_override(&mut self, pal: Option<StudioPalette>, cx: &mut Context<Self>) {
        self.palette_override = pal;
        cx.notify();
    }

    pub(crate) fn set_panel_width_hint(&self, width: f32) {
        if width > 1.0 && self.panel_width.get() <= 1.0 {
            self.panel_width.set(width);
        }
    }

    pub fn open_symbol(
        &mut self,
        symbol: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state = ReferenceModalState::open(symbol);
        let q = self.state.query.clone();
        self.search_input.update(cx, |inp, cx| {
            inp.set_value(q, window, cx);
            inp.focus(window, cx);
        });
        cx.notify();
    }

    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_input.update(cx, |inp, cx| inp.focus(window, cx));
    }

    fn handle_action(
        &mut self,
        action: ReferenceModalAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            ReferenceModalAction::Close => {
                cx.emit(FlowReferenceEvent::CloseRequested);
            }
            ReferenceModalAction::SelectIndex(ix) => {
                if ix < self.state.hits.len() {
                    self.state.selected = ix;
                    self.state.active_guide_section = None;
                    self.state.status_toast = None;
                }
            }
            ReferenceModalAction::SetMode(mode) => self.state.set_mode(mode),
            ReferenceModalAction::SetCategory(cat) => self.state.set_category(cat),
            ReferenceModalAction::QuickQuery(q) => {
                self.state.set_query(q.to_owned());
                self.search_input.update(cx, |inp, cx| {
                    inp.set_value(q.to_owned(), window, cx);
                });
            }
            ReferenceModalAction::InsertCode(code) => {
                self.state.status_toast = Some("Inserted into script".into());
                cx.emit(FlowReferenceEvent::InsertCode(code));
            }
            ReferenceModalAction::CopyCode(code) => {
                cx.write_to_clipboard(ClipboardItem::new_string(code.clone()));
                self.state.status_toast = Some("Copied snippet".into());
                cx.emit(FlowReferenceEvent::CopyCode(code));
            }
            ReferenceModalAction::SelectGuideSection(sec) => {
                self.state.active_guide_section = Some(sec);
            }
        }
        cx.notify();
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let ks = &ev.keystroke;
        if ks.modifiers.platform || ks.modifiers.control || ks.modifiers.alt {
            return;
        }
        match ks.key.as_str() {
            "up" => {
                self.state.move_selection(-1);
                cx.stop_propagation();
                cx.notify();
            }
            "down" => {
                self.state.move_selection(1);
                cx.stop_propagation();
                cx.notify();
            }
            "escape" if self.show_close => {
                cx.emit(FlowReferenceEvent::CloseRequested);
                cx.stop_propagation();
            }
            _ => {}
        }
    }
}

pub(crate) fn reference_left_pane_width(panel_width: f32) -> f32 {
    if panel_width > 0.0 && panel_width < 620.0 {
        (panel_width * 0.34).clamp(150.0, 200.0)
    } else if panel_width > 0.0 && panel_width < 900.0 {
        220.0
    } else {
        264.0
    }
}

impl Render for FlowReferenceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = self
            .palette_override
            .unwrap_or_else(|| StudioPalette::from_gpui_theme(cx.theme()));
        let measured_w = self.panel_width.get();
        let effective_w = if measured_w > 1.0 {
            measured_w
        } else {
            window.viewport_size().width.into()
        };
        let left_w = reference_left_pane_width(effective_w);
        let weak = cx.entity().downgrade();

        let width_cell = self.panel_width.clone();
        let weak_for_width = cx.entity().downgrade();
        let width_probe = canvas(
            move |bounds, _window, cx| {
                let w: f32 = bounds.size.width.into();
                if w > 1.0 {
                    let prev = width_cell.get();
                    if (w - prev).abs() > 4.0 {
                        let prev_left = reference_left_pane_width(prev);
                        let next_left = reference_left_pane_width(w);
                        width_cell.set(w);
                        if (prev_left - next_left).abs() > 1.0
                            && let Some(v) = weak_for_width.upgrade()
                        {
                            v.update(cx, |_, cx| cx.notify());
                        }
                    }
                }
            },
            |_, _, _, _| {},
        )
        .w_full()
        .h(px(0.0));

        with_palette(pal, || {
            with_icon_provider(&self.icons, || {
                let body = render_reference_panel(
                    &self.state,
                    &self.search_input,
                    &self.doc_images,
                    left_w,
                    self.show_close,
                    Rc::new(move |action, window, cx| {
                        if let Some(view) = weak.upgrade() {
                            view.update(cx, |this, cx| this.handle_action(action, window, cx));
                        }
                    }),
                );
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .track_focus(&self.focus_handle)
                    .on_key_down(cx.listener(Self::on_key_down))
                    .child(width_probe)
                    .child(div().flex_1().min_h(px(0.0)).w_full().child(body))
            })
        })
    }
}
