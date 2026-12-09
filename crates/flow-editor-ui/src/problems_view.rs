//! Embeddable Problems / Diagnostics list GPUI view (`"flow.problems"`).
//!
//! Displays syntax (`oxc_parser`), runtime, and validation diagnostics across one or more
//! scripts/nodes with severity filtering and click-to-jump:
//! - Fills its parent (`size_full()`), opens no windows, never mutates global theme state,
//!   and follows `cx.theme()` via [`StudioPalette::from_gpui_theme`] + [`with_palette`].

use flow_editor_core::run_types::RunStatus;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Context, EventEmitter, FocusHandle, Focusable, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _, Window,
    div, px, rgba,
};
use gpui_component::ActiveTheme as _;

use crate::code_editor::{ScriptDiagnosticsSummary, extract_error_location, short_error_reason};
use crate::icons::{StudioIcon, has_studio_assets, icon};
use crate::theme::{
    FONT_MONO, FONT_SANS, StudioPalette, accent_invert_bg, accent_invert_text, bg_inset, bg_panel,
    bg_surface, bg_surface_hover, border_active, border_control, border_subtle, semantic_err,
    semantic_err_bg, semantic_err_border, semantic_err_text, semantic_ok, semantic_warn,
    text_muted, text_primary, text_secondary, with_palette,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ProblemSeverity {
    Error,
    Warning,
    Hint,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProblemFilter {
    #[default]
    All,
    Errors,
    Warnings,
}

/// One diagnostic row shown in [`FlowProblemsView`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProblemItem {
    pub doc_id: String,
    pub doc_title: String,
    pub severity: ProblemSeverity,
    pub source: String,
    pub line_1: Option<usize>,
    pub col_1: Option<usize>,
    pub message: String,
}

impl From<flow_workspace::WorkspaceProblem> for ProblemItem {
    fn from(p: flow_workspace::WorkspaceProblem) -> Self {
        let severity = match p.severity {
            flow_workspace::WorkspaceProblemSeverity::Error => ProblemSeverity::Error,
            flow_workspace::WorkspaceProblemSeverity::Warning => ProblemSeverity::Warning,
            flow_workspace::WorkspaceProblemSeverity::Info => ProblemSeverity::Hint,
        };
        let source = match p.source {
            flow_workspace::WorkspaceProblemSource::Syntax => "syntax",
            flow_workspace::WorkspaceProblemSource::Runtime => "runtime",
            flow_workspace::WorkspaceProblemSource::Save => "save",
            flow_workspace::WorkspaceProblemSource::Workspace => "workspace",
        };
        Self {
            doc_id: p.node_id.unwrap_or_default(),
            doc_title: p.node_label.unwrap_or_else(|| "Flow".to_owned()),
            severity,
            source: source.to_owned(),
            line_1: p.line_1,
            col_1: p.col_1,
            message: p.message,
        }
    }
}

/// Events emitted by [`FlowProblemsView`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FlowProblemsEvent {
    JumpTo {
        doc_id: String,
        line_1: usize,
        col_1: usize,
    },
}

/// Convert live [`ScriptDiagnosticsSummary`] entries into [`ProblemItem`]s.
pub fn problems_from_diagnostics(
    doc_id: &str,
    doc_title: &str,
    summary: &ScriptDiagnosticsSummary,
) -> Vec<ProblemItem> {
    summary
        .line_errors
        .iter()
        .map(|e| ProblemItem {
            doc_id: doc_id.to_owned(),
            doc_title: doc_title.to_owned(),
            severity: ProblemSeverity::Error,
            source: "syntax".to_owned(),
            line_1: Some(e.line_0 + 1),
            col_1: Some(e.col_1.max(1)),
            message: e.message.clone(),
        })
        .collect()
}

/// Convert a failed [`RunStatus`] into a runtime [`ProblemItem`], if any.
pub fn problem_from_run_status(
    doc_id: &str,
    doc_title: &str,
    status: &RunStatus,
) -> Option<ProblemItem> {
    if let RunStatus::Failed { message, location } = status {
        let loc = (*location).or_else(|| extract_error_location(message));
        Some(ProblemItem {
            doc_id: doc_id.to_owned(),
            doc_title: doc_title.to_owned(),
            severity: ProblemSeverity::Error,
            source: "runtime".to_owned(),
            line_1: loc.map(|(l, _)| l),
            col_1: loc.map(|(_, c)| c),
            message: short_error_reason(message),
        })
    } else {
        None
    }
}

/// Filter and sort problem items (errors first, then warnings, then line order).
pub fn filter_and_sort_problems(items: &[ProblemItem], filter: ProblemFilter) -> Vec<ProblemItem> {
    let mut out: Vec<ProblemItem> = items
        .iter()
        .filter(|p| match filter {
            ProblemFilter::All => true,
            ProblemFilter::Errors => p.severity == ProblemSeverity::Error,
            ProblemFilter::Warnings => p.severity == ProblemSeverity::Warning,
        })
        .cloned()
        .collect();
    out.sort_by_key(|p| {
        (
            p.severity,
            p.doc_title.clone(),
            p.line_1.unwrap_or(usize::MAX),
            p.col_1.unwrap_or(usize::MAX),
        )
    });
    out
}

/// Embeddable Problems panel listing script & flow errors with click-to-jump.
pub struct FlowProblemsView {
    items: Vec<ProblemItem>,
    filter: ProblemFilter,
    palette_override: Option<StudioPalette>,
    compact_embedded: bool,
    focus_handle: FocusHandle,
}

impl EventEmitter<FlowProblemsEvent> for FlowProblemsView {}

impl Focusable for FlowProblemsView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl FlowProblemsView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            items: Vec::new(),
            filter: ProblemFilter::All,
            palette_override: None,
            compact_embedded: false,
            focus_handle: cx.focus_handle(),
        }
    }

    pub fn set_problems(&mut self, items: Vec<ProblemItem>, cx: &mut Context<Self>) {
        self.items = items;
        cx.notify();
    }

    /// Synchronize problem rows directly from a shared [`flow_workspace::FlowWorkspace`].
    pub fn set_from_workspace(
        &mut self,
        ws: &flow_workspace::FlowWorkspace,
        cx: &mut Context<Self>,
    ) {
        self.items = ws.all_problems().into_iter().map(ProblemItem::from).collect();
        cx.notify();
    }

    /// When `true`, omits the standalone panel header and empty placeholder so hosts can embed
    /// compact clickable problem cards inside an output panel or drawer.
    pub fn set_compact_embedded(&mut self, compact: bool, cx: &mut Context<Self>) {
        if self.compact_embedded != compact {
            self.compact_embedded = compact;
            cx.notify();
        }
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn set_palette_override(&mut self, pal: Option<StudioPalette>, cx: &mut Context<Self>) {
        self.palette_override = pal;
        cx.notify();
    }

    pub fn counts(&self) -> (usize, usize) {
        let errs = self
            .items
            .iter()
            .filter(|p| p.severity == ProblemSeverity::Error)
            .count();
        let warns = self
            .items
            .iter()
            .filter(|p| p.severity == ProblemSeverity::Warning)
            .count();
        (errs, warns)
    }
}

impl Render for FlowProblemsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = self
            .palette_override
            .unwrap_or_else(|| StudioPalette::from_gpui_theme(cx.theme()));
        let (err_count, warn_count) = self.counts();
        let visible = filter_and_sort_problems(&self.items, self.filter);
        let has_icons = has_studio_assets(cx);

        with_palette(pal, || {
            let header = div()
                .h(px(34.0))
                .px(px(10.0))
                .flex_shrink_0()
                .bg(rgba(bg_panel()))
                .border_b_1()
                .border_color(rgba(border_subtle()))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .when(has_icons, |el| {
                            el.child(icon(StudioIcon::Terminal, 12.5, text_secondary()))
                        })
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(rgba(text_primary()))
                                .child("Problems"),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .child(filter_chip(
                            "flow-prob-all",
                            format!("All ({})", self.items.len()),
                            self.filter == ProblemFilter::All,
                            cx.listener(|this, _, _, cx| {
                                this.filter = ProblemFilter::All;
                                cx.notify();
                            }),
                        ))
                        .child(filter_chip(
                            "flow-prob-err",
                            format!("Errors ({err_count})"),
                            self.filter == ProblemFilter::Errors,
                            cx.listener(|this, _, _, cx| {
                                this.filter = ProblemFilter::Errors;
                                cx.notify();
                            }),
                        ))
                        .child(filter_chip(
                            "flow-prob-warn",
                            format!("Warnings ({warn_count})"),
                            self.filter == ProblemFilter::Warnings,
                            cx.listener(|this, _, _, cx| {
                                this.filter = ProblemFilter::Warnings;
                                cx.notify();
                            }),
                        )),
                );

            let mut row_els: Vec<gpui::AnyElement> = Vec::new();
            if visible.is_empty() {
                if !self.compact_embedded {
                    row_els.push(
                        div()
                            .p(px(12.0))
                            .rounded(px(6.0))
                            .bg(rgba(bg_inset()))
                            .border_1()
                            .border_color(rgba(border_subtle()))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .text_size(px(11.5))
                            .text_color(rgba(semantic_ok()))
                            .child(
                                div()
                                    .w(px(6.0))
                                    .h(px(6.0))
                                    .rounded_full()
                                    .bg(rgba(semantic_ok())),
                            )
                            .child("No problems detected")
                            .into_any_element(),
                    );
                }
            } else {
                for (ix, item) in visible.into_iter().enumerate() {
                    let dot_color = match item.severity {
                        ProblemSeverity::Error => semantic_err(),
                        ProblemSeverity::Warning => semantic_warn(),
                        ProblemSeverity::Hint => text_muted(),
                    };
                    let row_bg = match item.severity {
                        ProblemSeverity::Error => semantic_err_bg(),
                        _ => bg_inset(),
                    };
                    let row_border = match item.severity {
                        ProblemSeverity::Error => semantic_err_border(),
                        _ => border_subtle(),
                    };
                    let msg_color = match item.severity {
                        ProblemSeverity::Error => semantic_err_text(),
                        _ => text_primary(),
                    };
                    let jump_loc =
                        item.line_1.map(|l| (item.doc_id.clone(), l, item.col_1.unwrap_or(1)));

                    row_els.push(
                        div()
                            .id(SharedString::from(format!("flow-prob-row-{ix}")))
                            .px(px(9.0))
                            .py(px(6.0))
                            .rounded(px(5.0))
                            .bg(rgba(row_bg))
                            .border_1()
                            .border_color(rgba(row_border))
                            .when(jump_loc.is_some(), |el| {
                                el.cursor_pointer().hover(|s| s.opacity(0.92))
                            })
                            .when_some(jump_loc, |el, (doc_id, line_1, col_1)| {
                                el.on_click(cx.listener(move |_this, _, _, cx| {
                                    cx.emit(FlowProblemsEvent::JumpTo {
                                        doc_id: doc_id.clone(),
                                        line_1,
                                        col_1,
                                    });
                                }))
                            })
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(5.0))
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .w(px(6.0))
                                                    .h(px(6.0))
                                                    .flex_shrink_0()
                                                    .rounded_full()
                                                    .bg(rgba(dot_color)),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(11.0))
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                    .text_color(rgba(text_primary()))
                                                    .truncate()
                                                    .child(item.doc_title),
                                            )
                                            .child(
                                                div()
                                                    .font_family(FONT_MONO)
                                                    .text_size(px(9.5))
                                                    .text_color(rgba(text_muted()))
                                                    .child(item.source),
                                            ),
                                    )
                                    .when_some(item.line_1, |el, ln| {
                                        let col = item.col_1.unwrap_or(1);
                                        el.child(
                                            div()
                                                .px(px(5.0))
                                                .py(px(1.5))
                                                .rounded(px(4.0))
                                                .bg(rgba(bg_panel()))
                                                .border_1()
                                                .border_color(rgba(row_border))
                                                .font_family(FONT_MONO)
                                                .text_size(px(10.0))
                                                .text_color(rgba(msg_color))
                                                .child(format!("Ln {ln}:{col} ↗")),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .font_family(FONT_MONO)
                                    .text_size(px(11.0))
                                    .text_color(rgba(msg_color))
                                    .child(item.message),
                            )
                            .into_any_element(),
                    );
                }
            }

            if self.compact_embedded {
                div()
                    .id("flow-problems-view")
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(5.0))
                    .font_family(FONT_SANS)
                    .track_focus(&self.focus_handle)
                    .children(row_els)
            } else {
                let list = div()
                    .id("flow-problems-scroll")
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scroll()
                    .p(px(8.0))
                    .flex()
                    .flex_col()
                    .gap(px(5.0))
                    .children(row_els);

                div()
                    .id("flow-problems-view")
                    .size_full()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .bg(rgba(bg_panel()))
                    .font_family(FONT_SANS)
                    .track_focus(&self.focus_handle)
                    .child(header)
                    .child(list)
            }
        })
    }
}

fn filter_chip(
    id: &'static str,
    label: String,
    active: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(SharedString::from(id))
        .h(px(22.0))
        .px(px(7.0))
        .rounded(px(4.0))
        .cursor_pointer()
        .bg(rgba(if active {
            accent_invert_bg()
        } else {
            bg_surface()
        }))
        .border_1()
        .border_color(rgba(if active {
            border_active()
        } else {
            border_control()
        }))
        .hover(move |s| {
            if active {
                s.opacity(0.92)
            } else {
                s.bg(rgba(bg_surface_hover()))
            }
        })
        .flex()
        .items_center()
        .text_size(px(10.5))
        .text_color(rgba(if active {
            accent_invert_text()
        } else {
            text_secondary()
        }))
        .on_click(on_click)
        .child(label)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flow_editor_core::run_types::ScriptLineError;

    #[test]
    fn problems_filter_sorts_errors_before_warnings_and_extracts_locations() {
        let summary = ScriptDiagnosticsSummary {
            errors: 1,
            warnings: 0,
            hints: 0,
            positions: vec![],
            line_errors: vec![ScriptLineError {
                line_0: 4,
                col_1: 12,
                message: "Unexpected token".into(),
            }],
        };
        let mut items = problems_from_diagnostics("pillar.ts", "pillar.ts", &summary);
        items.push(ProblemItem {
            doc_id: "pillar.ts".into(),
            doc_title: "pillar.ts".into(),
            severity: ProblemSeverity::Warning,
            source: "lint".into(),
            line_1: Some(2),
            col_1: Some(1),
            message: "Unused variable".into(),
        });
        if let Some(rt) = problem_from_run_status(
            "pillar.ts",
            "pillar.ts",
            &RunStatus::Failed {
                message: "Node Build (build): runtime: ReferenceError: foo is not defined (line 3:5)"
                    .into(),
                location: None,
            },
        ) {
            items.push(rt);
        }

        let all = filter_and_sort_problems(&items, ProblemFilter::All);
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].severity, ProblemSeverity::Error);
        assert_eq!(all[0].line_1, Some(3));
        assert_eq!(all[1].line_1, Some(5));
        assert_eq!(all[2].severity, ProblemSeverity::Warning);

        assert_eq!(filter_and_sort_problems(&items, ProblemFilter::Errors).len(), 2);
        assert_eq!(filter_and_sort_problems(&items, ProblemFilter::Warnings).len(), 1);
    }
}
