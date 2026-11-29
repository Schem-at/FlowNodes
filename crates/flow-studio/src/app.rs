use gpui::{
    AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, Window, div, px, rgba,
};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_graph::{GraphCanvasEvent, GraphCanvasView, GraphHooks, NodeId};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Arc;

use crate::bundle::{load_flow_bytes, pack_flow_bundle};
use crate::flow_doc::{
    FlowDocument, InterfaceItem, extract_node_ports, merge_fields, normalize_interface,
    unmerge_section,
};
use crate::projection::{
    FlowProjectionMap, build_flow_body_renderer, build_flow_can_connect_hook, project_flow_to_graph,
    sync_graph_to_flow,
};
use crate::runner::{FlowRunResult, run_flow_sync};

const SAMPLE_FLOWS_DIR: &str = "/Users/harrison/Documents/code/schemati/flow/flows";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RightTab {
    Inspector,
    Interface,
    Output,
}

pub struct FlowStudioView {
    flow: FlowDocument,
    source_path: PathBuf,
    projection: Arc<FlowProjectionMap>,
    canvas: Entity<GraphCanvasView>,
    code_input: Entity<InputState>,
    value_input: Entity<InputState>,
    editing_code_node: Option<String>,
    editing_value_node: Option<String>,
    suppress_editor_sync: bool,
    active_tab: RightTab,
    is_running: bool,
    last_run: Option<FlowRunResult>,
    status: String,
    sample_files: Vec<(String, PathBuf)>,
}

impl FlowStudioView {
    pub fn new(initial_path: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let sample_files = discover_sample_flows();
        let bytes = std::fs::read(&initial_path).unwrap_or_else(|e| {
            panic!("Failed to read flow file {}: {e}", initial_path.display());
        });
        let flow = load_flow_bytes(&bytes).unwrap_or_else(|e| {
            panic!("Failed to parse flow {}: {e}", initial_path.display());
        });

        let (graph, map) = project_flow_to_graph(&flow);
        let projection = Arc::new(map);
        let hooks = GraphHooks {
            can_connect: Some(build_flow_can_connect_hook(projection.clone())),
            ..Default::default()
        };
        let body_renderer = build_flow_body_renderer(projection.clone());

        let canvas = cx.new(|cx| {
            let mut view = GraphCanvasView::new(graph, cx);
            view.set_hooks(hooks);
            view.set_body_renderer(body_renderer);
            view
        });

        let code_input = cx.new(|cx| {
            InputState::new(window, cx)
                .code_editor("typescript")
                .line_number(true)
                .placeholder("Select a code node to edit TypeScript / Psychoscript...")
        });

        let value_input = cx.new(|cx| InputState::new(window, cx).placeholder("Field value..."));

        cx.subscribe_in(
            &canvas,
            window,
            |this, canvas, event: &GraphCanvasEvent, window, cx| match event {
                GraphCanvasEvent::GraphChanged => {
                    sync_graph_to_flow(&canvas.read(cx).graph, &this.projection, &mut this.flow);
                    cx.notify();
                }
                GraphCanvasEvent::SelectionChanged => {
                    this.sync_inspector_inputs_from_selection(window, cx);
                    cx.notify();
                }
                GraphCanvasEvent::NodeDoubleClicked(_id) => {
                    this.active_tab = RightTab::Inspector;
                    this.sync_inspector_inputs_from_selection(window, cx);
                    cx.notify();
                }
                GraphCanvasEvent::SectionCollapseToggled { .. } => {
                    sync_graph_to_flow(&canvas.read(cx).graph, &this.projection, &mut this.flow);
                    cx.notify();
                }
                GraphCanvasEvent::StatusMessage(msg) => {
                    this.status = msg.clone();
                    cx.notify();
                }
                GraphCanvasEvent::CanvasContextMenu { .. }
                | GraphCanvasEvent::NodeContextMenu { .. } => {}
            },
        )
        .detach();

        cx.subscribe(&code_input, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change)
                && !this.suppress_editor_sync
                && let Some(node_id) = this.editing_code_node.clone()
            {
                let updated = input.read(cx).value().to_string();
                if let Some(node) = this.flow.find_node_mut(&node_id) {
                    node.set_code(updated);
                    this.refresh_code_preview(&node_id, cx);
                }
            }
        })
        .detach();

        let status = format!(
            "Loaded {} ({} nodes, {} edges)",
            flow.name,
            flow.nodes.len(),
            flow.edges.len()
        );

        let mut studio = Self {
            flow,
            source_path: initial_path,
            projection,
            canvas,
            code_input,
            value_input,
            editing_code_node: None,
            editing_value_node: None,
            suppress_editor_sync: false,
            active_tab: RightTab::Inspector,
            is_running: false,
            last_run: None,
            status,
            sample_files,
        };
        studio.sync_inspector_inputs_from_selection(window, cx);
        studio
    }

    fn reproject_canvas(&mut self, fit_view: bool, cx: &mut Context<Self>) {
        let (graph, map) = project_flow_to_graph(&self.flow);
        let projection = Arc::new(map);
        let hooks = GraphHooks {
            can_connect: Some(build_flow_can_connect_hook(projection.clone())),
            ..Default::default()
        };
        let body_renderer = build_flow_body_renderer(projection.clone());
        self.projection = projection;

        self.canvas.update(cx, |canvas, cx| {
            canvas.set_hooks(hooks);
            canvas.set_body_renderer(body_renderer);
            canvas.set_graph(graph, fit_view, cx);
        });
    }

    fn refresh_code_preview(&mut self, node_id: &str, cx: &mut Context<Self>) {
        let mut new_map = (*self.projection).clone();
        if let Some(node) = self.flow.find_node(node_id) {
            let preview: Vec<String> = node
                .code()
                .unwrap_or("")
                .lines()
                .filter(|l| !l.trim().is_empty())
                .take(4)
                .map(|l| {
                    let trimmed = l.trim_end();
                    if trimmed.len() > 42 {
                        format!("{}…", &trimmed[..41])
                    } else {
                        trimmed.to_owned()
                    }
                })
                .collect();
            new_map.code_previews.insert(node_id.to_owned(), preview);
        }
        let projection = Arc::new(new_map);
        let renderer = build_flow_body_renderer(projection.clone());
        self.projection = projection;
        self.canvas.update(cx, |c, cx| {
            c.set_body_renderer(renderer);
            cx.notify();
        });
    }

    fn load_flow_from_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        match std::fs::read(&path).and_then(|b| {
            load_flow_bytes(&b).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
        }) {
            Ok(doc) => {
                self.status = format!(
                    "Loaded {} ({} nodes, {} edges)",
                    doc.name,
                    doc.nodes.len(),
                    doc.edges.len()
                );
                self.flow = doc;
                self.source_path = path;
                self.last_run = None;
                self.editing_code_node = None;
                self.editing_value_node = None;
                self.reproject_canvas(true, cx);
                self.sync_inspector_inputs_from_selection(window, cx);
                cx.notify();
            }
            Err(err) => {
                self.status = format!("Load failed: {err}");
                cx.notify();
            }
        }
    }

    fn sync_inspector_inputs_from_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected: Vec<NodeId> = self
            .canvas
            .read(cx)
            .graph
            .selection
            .nodes
            .iter()
            .cloned()
            .collect();

        if selected.len() == 1 {
            let id = selected[0].as_str().to_owned();
            if let Some(node) = self.flow.find_node(&id).cloned() {
                if node.node_type == "code" {
                    let code = node.code().unwrap_or("").to_owned();
                    self.editing_code_node = Some(id);
                    self.editing_value_node = None;
                    self.suppress_editor_sync = true;
                    self.code_input.update(cx, |input, cx| {
                        input.set_value(code, window, cx);
                    });
                    self.suppress_editor_sync = false;
                    return;
                }
                if node.is_field_node() {
                    let val_str = node
                        .effective_value()
                        .map(|v| match v {
                            Value::String(s) => s,
                            other => other.to_string(),
                        })
                        .unwrap_or_default();
                    self.editing_code_node = None;
                    self.editing_value_node = Some(id);
                    self.value_input.update(cx, |input, cx| {
                        input.set_value(val_str, window, cx);
                    });
                    return;
                }
            }
        }
        self.editing_code_node = None;
        self.editing_value_node = None;
    }

    fn apply_selected_input_value(&mut self, cx: &mut Context<Self>) {
        let Some(node_id) = self.editing_value_node.clone() else {
            return;
        };
        let raw = self.value_input.read(cx).value().to_string();
        let parsed = serde_json::from_str::<Value>(&raw).unwrap_or(Value::String(raw.clone()));
        if let Some(node) = self.flow.find_node_mut(&node_id) {
            node.set_canvas_value(parsed);
            self.status = format!("Updated input \"{node_id}\" = {raw}");
            self.reproject_canvas(false, cx);
            cx.notify();
        }
    }

    fn reset_selected_input_default(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(node_id) = self.editing_value_node.clone() else {
            return;
        };
        if let Some(node) = self.flow.find_node_mut(&node_id) {
            if let Some(obj) = node.data.as_object_mut() {
                obj.remove("value");
            }
            self.status = format!("Reset \"{node_id}\" to field default");
            self.reproject_canvas(false, cx);
            self.sync_inspector_inputs_from_selection(window, cx);
            cx.notify();
        }
    }

    fn merge_selected_nodes(&mut self, cx: &mut Context<Self>) {
        let selected: Vec<String> = self
            .canvas
            .read(cx)
            .graph
            .selection
            .nodes
            .iter()
            .map(|id| id.as_str().to_owned())
            .collect();
        match merge_fields(&self.flow, &selected, "Group") {
            Ok(new_iface) => {
                self.flow.interface = Some(new_iface);
                self.status = format!("Merged {} field(s) into a section card", selected.len());
                self.reproject_canvas(false, cx);
                cx.notify();
            }
            Err(err) => {
                self.status = format!("Merge refused: {err}");
                cx.notify();
            }
        }
    }

    fn unmerge_section_by_id(&mut self, section_id: &str, cx: &mut Context<Self>) {
        match unmerge_section(&self.flow, section_id) {
            Ok(new_iface) => {
                self.flow.interface = Some(new_iface);
                self.status = format!("Unmerged section \"{section_id}\"");
                self.reproject_canvas(false, cx);
                cx.notify();
            }
            Err(err) => {
                self.status = format!("Unmerge refused: {err}");
                cx.notify();
            }
        }
    }

    fn toggle_section_emit_object(&mut self, section_id: &str, cx: &mut Context<Self>) {
        let mut iface = normalize_interface(&self.flow);
        let mut toggled = None;
        for item in &mut iface.inputs {
            if let InterfaceItem::Section { section } = item
                && section.id == section_id
            {
                let next = !section.emit_object.unwrap_or(false);
                if !next && self.flow.edges.iter().any(|e| e.source == section_id) {
                    self.status = format!(
                        "Cannot disable emitObject on \"{}\" while its object port is wired.",
                        section.label
                    );
                    cx.notify();
                    return;
                }
                section.emit_object = if next { Some(true) } else { None };
                toggled = Some((section.label.clone(), next));
            }
        }
        if let Some((label, enabled)) = toggled {
            self.flow.interface = Some(iface);
            self.status = format!(
                "Section \"{label}\" emitObject: {}",
                if enabled { "ON (header port active)" } else { "OFF" }
            );
            self.reproject_canvas(false, cx);
            cx.notify();
        }
    }

    fn save_export(&mut self, as_bundle: bool, cx: &mut Context<Self>) {
        // Sync latest canvas edits before saving
        let g = self.canvas.read(cx).graph.clone();
        sync_graph_to_flow(&g, &self.projection, &mut self.flow);

        // Save inside workspace `exports/` so read-only reference flows are never modified.
        let exports_dir = PathBuf::from("/Users/harrison/RustroverProjects/FlowNodes/exports");
        let _ = std::fs::create_dir_all(&exports_dir);
        let stem = if self.flow.id.is_empty() {
            "flow"
        } else {
            &self.flow.id
        };
        let dest = if as_bundle {
            exports_dir.join(format!("{stem}.flow"))
        } else {
            exports_dir.join(format!("{stem}.json"))
        };

        let res = if as_bundle {
            pack_flow_bundle(&self.flow).and_then(|bytes| {
                std::fs::write(&dest, &bytes)?;
                Ok(bytes.len())
            })
        } else {
            self.flow.to_json_pretty().and_then(|text| {
                std::fs::write(&dest, text.as_bytes())?;
                Ok(text.len())
            })
        };

        match res {
            Ok(bytes) => {
                self.status = format!(
                    "Saved {} ({:.1} KiB)",
                    dest.display(),
                    bytes as f64 / 1024.0
                );
            }
            Err(err) => {
                self.status = format!("Save failed: {err}");
            }
        }
        cx.notify();
    }

    fn run_current_flow(&mut self, cx: &mut Context<Self>) {
        if self.is_running {
            return;
        }
        let g = self.canvas.read(cx).graph.clone();
        sync_graph_to_flow(&g, &self.projection, &mut self.flow);

        let flow_snapshot = self.flow.clone();
        self.is_running = true;
        self.active_tab = RightTab::Output;
        self.status = format!("Running {}...", flow_snapshot.name);
        cx.notify();

        let task = cx
            .background_executor()
            .spawn(async move { run_flow_sync(&flow_snapshot) });

        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |studio, cx| {
                studio.is_running = false;
                if result.success {
                    if let Some(stats) = &result.stats {
                        studio.status = format!(
                            "Ran {} nodes in {:.1}ms (compile {:.1}ms, run {:.1}ms)",
                            stats.node_count, stats.total_ms, stats.compile_ms, stats.run_ms
                        );
                    } else {
                        studio.status = "Flow run completed".to_owned();
                    }
                } else {
                    studio.status = format!(
                        "Flow run failed: {}",
                        result.error.as_deref().unwrap_or("unknown error")
                    );
                }
                studio.last_run = Some(result);
                cx.notify();
            });
        })
        .detach();
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let can_undo = self.canvas.read(cx).commands.can_undo();
        let can_redo = self.canvas.read(cx).commands.can_redo();
        let snap_on = self.canvas.read(cx).graph.snap_to_grid;
        let selected_nodes: Vec<String> = self
            .canvas
            .read(cx)
            .graph
            .selection
            .nodes
            .iter()
            .map(|id| id.as_str().to_owned())
            .collect();
        let selected_section = if selected_nodes.len() == 1
            && self.projection.section_members.contains_key(&selected_nodes[0])
        {
            Some(selected_nodes[0].clone())
        } else {
            None
        };

        let sample_pills: Vec<_> = self
            .sample_files
            .iter()
            .take(5)
            .map(|(name, path)| {
                let is_active = self.source_path == *path;
                let path_clone = path.clone();
                let short = name.trim_end_matches(".json").to_owned();
                div()
                    .id(SharedString::from(format!("sample-{short}")))
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .text_xs()
                    .bg(if is_active {
                        rgba(0x2563ebff)
                    } else {
                        rgba(0x1f2636ff)
                    })
                    .text_color(if is_active {
                        rgba(0xffffffff)
                    } else {
                        rgba(0xcbd5e1ff)
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.load_flow_from_path(path_clone.clone(), window, cx);
                    }))
                    .child(short)
            })
            .collect();

        div()
            .h(px(46.0))
            .px_3()
            .bg(rgba(0x151924ff))
            .border_b_1()
            .border_color(rgba(0x283044ff))
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_sm()
                            .text_color(rgba(0x60a5faff))
                            .child("Flow Studio"),
                    )
                    .child(div().w(px(1.0)).h(px(18.0)).bg(rgba(0x283044ff)))
                    .children(sample_pills),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(toolbar_btn(
                        "btn-undo",
                        "Undo",
                        can_undo,
                        false,
                        cx.listener(|this, _, _, cx| {
                            this.canvas.update(cx, |c, cx| c.undo(cx));
                        }),
                    ))
                    .child(toolbar_btn(
                        "btn-redo",
                        "Redo",
                        can_redo,
                        false,
                        cx.listener(|this, _, _, cx| {
                            this.canvas.update(cx, |c, cx| c.redo(cx));
                        }),
                    ))
                    .child(toolbar_btn(
                        "btn-fit",
                        "Fit",
                        true,
                        false,
                        cx.listener(|this, _, _, cx| {
                            this.canvas.update(cx, |c, cx| {
                                c.fit_to_content();
                                cx.notify();
                            });
                        }),
                    ))
                    .child(toolbar_btn(
                        "btn-snap",
                        if snap_on { "Snap: ON" } else { "Snap" },
                        true,
                        snap_on,
                        cx.listener(|this, _, _, cx| {
                            this.canvas.update(cx, |c, cx| c.toggle_snap_to_grid(cx));
                        }),
                    ))
                    .child(toolbar_btn(
                        "btn-frame",
                        "+Frame",
                        true,
                        false,
                        cx.listener(|this, _, _, cx| {
                            this.canvas
                                .update(cx, |c, cx| c.add_frame_around_selection("Stage", cx));
                        }),
                    ))
                    .child(toolbar_btn(
                        "btn-reroute",
                        "+Reroute",
                        true,
                        false,
                        cx.listener(|this, _, _, cx| {
                            this.canvas.update(cx, |c, cx| c.add_reroute_at_center(cx));
                        }),
                    ))
                    .child(toolbar_btn(
                        "btn-merge",
                        "Merge",
                        selected_nodes.len() >= 2,
                        false,
                        cx.listener(|this, _, _, cx| this.merge_selected_nodes(cx)),
                    ))
                    .child({
                        let sec = selected_section.clone();
                        toolbar_btn(
                            "btn-unmerge",
                            "Unmerge",
                            sec.is_some(),
                            false,
                            cx.listener(move |this, _, _, cx| {
                                if let Some(id) = &sec {
                                    this.unmerge_section_by_id(id, cx);
                                }
                            }),
                        )
                    })
                    .child(div().w(px(1.0)).h(px(18.0)).bg(rgba(0x283044ff)))
                    .child(toolbar_btn(
                        "btn-save-json",
                        "Save .json",
                        true,
                        false,
                        cx.listener(|this, _, _, cx| this.save_export(false, cx)),
                    ))
                    .child(toolbar_btn(
                        "btn-save-flow",
                        "Save .flow",
                        true,
                        false,
                        cx.listener(|this, _, _, cx| this.save_export(true, cx)),
                    ))
                    .child(
                        div()
                            .id("btn-run-flow")
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .cursor_pointer()
                            .bg(if self.is_running {
                                rgba(0xca8a04ff)
                            } else {
                                rgba(0x16a34aff)
                            })
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgba(0xffffffff))
                            .on_click(cx.listener(|this, _, _, cx| this.run_current_flow(cx)))
                            .child(if self.is_running { "Running..." } else { "▶ Run Flow" }),
                    ),
            )
    }

    fn render_inspector_tab(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let selected: Vec<NodeId> = self
            .canvas
            .read(cx)
            .graph
            .selection
            .nodes
            .iter()
            .cloned()
            .collect();

        if selected.is_empty() {
            let desc = self
                .flow
                .description()
                .unwrap_or("Select any node or section card on the canvas to inspect or edit it.")
                .to_owned();
            return div()
                .flex_1()
                .p_3()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(self.flow.name.clone()),
                )
                .child(div().text_xs().text_color(rgba(0x94a3b8ff)).child(desc))
                .child(
                    div()
                        .p_2()
                        .rounded_md()
                        .bg(rgba(0x0f131dff))
                        .border_1()
                        .border_color(rgba(0x283044ff))
                        .flex()
                        .flex_col()
                        .gap_1()
                        .text_xs()
                        .text_color(rgba(0xcbd5e1ff))
                        .child(format!("Format: {}", self.flow.format))
                        .child(format!("Nodes: {}", self.flow.nodes.len()))
                        .child(format!("Edges: {}", self.flow.edges.len()))
                        .child("Double-click a code node to open the live TypeScript editor."),
                );
        }

        if selected.len() > 1 {
            return div()
                .flex_1()
                .p_3()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(format!("{} nodes selected", selected.len())),
                )
                .child(
                    div()
                        .id("inspector-merge-btn")
                        .px_3()
                        .py_2()
                        .rounded_md()
                        .cursor_pointer()
                        .bg(rgba(0x2563ebff))
                        .text_xs()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgba(0xffffffff))
                        .on_click(cx.listener(|this, _, _, cx| this.merge_selected_nodes(cx)))
                        .child("Merge Selected Fields into Section Card"),
                );
        }

        let sel_id = selected[0].as_str().to_owned();

        // Check if this is a derived Section card
        if self.projection.section_members.contains_key(&sel_id) {
            let iface = self.flow.normalized_interface();
            let found = iface
                .inputs
                .iter()
                .chain(iface.outputs.iter())
                .find_map(|item| match item {
                    InterfaceItem::Section { section } if section.id == sel_id => {
                        Some(section.clone())
                    }
                    _ => None,
                });
            if let Some(sec) = found {
                let emit_on = sec.emit_object == Some(true);
                let sec_id_toggle = sec.id.clone();
                let sec_id_unmerge = sec.id.clone();
                let member_rows: Vec<_> = sec
                    .items
                    .iter()
                    .filter_map(|r| self.flow.find_node(&r.field))
                    .map(|n| {
                        let ty = n
                            .field()
                            .map(|f| f.field_type.display_name())
                            .unwrap_or_else(|| n.node_type.clone());
                        let val = n
                            .effective_value()
                            .map(|v| v.to_string())
                            .unwrap_or_default();
                        div()
                            .p_2()
                            .rounded_md()
                            .bg(rgba(0x0f131dff))
                            .border_1()
                            .border_color(rgba(0x283044ff))
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_xs()
                            .child(div().text_color(rgba(0xe5e7ebff)).child(n.label()))
                            .child(
                                div()
                                    .text_color(rgba(0x94a3b8ff))
                                    .child(format!("{ty} = {val}")),
                            )
                    })
                    .collect();

                return div()
                    .flex_1()
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child(format!("Section: {}", sec.label)),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgba(0x38bdf8ff))
                                    .child(sec.id.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .id("sec-toggle-emit")
                                    .px_2()
                                    .py_1()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .bg(if emit_on {
                                        rgba(0xca8a04ff)
                                    } else {
                                        rgba(0x283044ff)
                                    })
                                    .text_xs()
                                    .text_color(rgba(0xffffffff))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.toggle_section_emit_object(&sec_id_toggle, cx);
                                    }))
                                    .child(if emit_on {
                                        "emitObject: ON ({ } port)"
                                    } else {
                                        "Enable emitObject port"
                                    }),
                            )
                            .child(
                                div()
                                    .id("sec-unmerge-btn")
                                    .px_2()
                                    .py_1()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .bg(rgba(0x7f1d1dff))
                                    .text_xs()
                                    .text_color(rgba(0xfecacaff))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.unmerge_section_by_id(&sec_id_unmerge, cx);
                                    }))
                                    .child("Unmerge"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .children(member_rows),
                    );
            }
        }

        // Standard Flow node
        let Some(node) = self.flow.find_node(&sel_id).cloned() else {
            return div()
                .flex_1()
                .p_3()
                .text_xs()
                .text_color(rgba(0x94a3b8ff))
                .child(format!("Graph node: {sel_id} (reroute / helper)"));
        };

        let ports = extract_node_ports(&node);
        let port_summary = format!(
            "Inputs: {}  •  Outputs: {}",
            if ports.inputs.is_empty() {
                "none".to_owned()
            } else {
                ports
                    .inputs
                    .iter()
                    .map(|p| format!("{}:{}", p.id, p.flow_type.display_name()))
                    .collect::<Vec<_>>()
                    .join(", ")
            },
            if ports.outputs.is_empty() {
                "none".to_owned()
            } else {
                ports
                    .outputs
                    .iter()
                    .map(|p| format!("{}:{}", p.id, p.flow_type.display_name()))
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        );

        let mut panel = div()
            .flex_1()
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(node.label()),
                    )
                    .child(
                        div()
                            .px_2()
                            .py_0p5()
                            .rounded_md()
                            .bg(rgba(0x312e81ff))
                            .text_xs()
                            .text_color(rgba(0xc4b5fdff))
                            .child(node.node_type.clone()),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgba(0x94a3b8ff))
                    .child(port_summary),
            );

        if node.node_type == "code" {
            panel = panel
                .child(
                    div()
                        .text_xs()
                        .text_color(rgba(0x94a3b8ff))
                        .child("Code Editor (TypeScript / Psychoscript — live synced):"),
                )
                .child(
                    div()
                        .flex_1()
                        .min_h(px(360.0))
                        .child(Input::new(&self.code_input).h_full()),
                );
        } else if node.is_field_node() {
            if let Some(field) = node.field() {
                panel = panel
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgba(0xcbd5e1ff))
                            .child(format!(
                                "Field: {} ({})",
                                field.name,
                                field.field_type.display_name()
                            )),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgba(0x94a3b8ff))
                            .child(field.description.unwrap_or_default()),
                    )
                    .child(Input::new(&self.value_input))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .id("btn-apply-val")
                                    .px_3()
                                    .py_1()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .bg(rgba(0x2563ebff))
                                    .text_xs()
                                    .text_color(rgba(0xffffffff))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.apply_selected_input_value(cx);
                                    }))
                                    .child("Apply Value"),
                            )
                            .child(
                                div()
                                    .id("btn-reset-val")
                                    .px_3()
                                    .py_1()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .bg(rgba(0x283044ff))
                                    .text_xs()
                                    .text_color(rgba(0xe2e8f0ff))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.reset_selected_input_default(window, cx);
                                    }))
                                    .child("Reset to Default"),
                            ),
                    );
            }
        } else {
            let pretty = serde_json::to_string_pretty(&node.data).unwrap_or_default();
            panel = panel.child(
                div()
                    .flex_1()
                    .p_2()
                    .rounded_md()
                    .bg(rgba(0x0d1017ff))
                    .border_1()
                    .border_color(rgba(0x283044ff))
                    .text_xs()
                    .text_color(rgba(0xcbd5e1ff))
                    .overflow_hidden()
                    .child(pretty),
            );
        }

        panel
    }

    fn render_interface_tab(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let iface = normalize_interface(&self.flow);

        let render_list = |items: &[InterfaceItem], is_input: bool| -> Vec<_> {
            items
                .iter()
                .map(|item| match item {
                    InterfaceItem::Field(r) => {
                        let label = self
                            .flow
                            .find_node(&r.field)
                            .map(|n| n.label())
                            .unwrap_or_else(|| r.field.clone());
                        let val = self
                            .flow
                            .find_node(&r.field)
                            .and_then(|n| n.effective_value())
                            .map(|v| format!(" = {v}"))
                            .unwrap_or_default();
                        div()
                            .p_2()
                            .rounded_md()
                            .bg(rgba(0x0f131dff))
                            .border_1()
                            .border_color(rgba(0x283044ff))
                            .text_xs()
                            .text_color(rgba(0xe5e7ebff))
                            .child(format!("• {label}{val}"))
                    }
                    InterfaceItem::Section { section } => {
                        let emit_on = section.emit_object == Some(true);
                        let sid_emit = section.id.clone();
                        let sid_unmerge = section.id.clone();
                        let rows: Vec<_> = section
                            .items
                            .iter()
                            .map(|r| {
                                let lbl = self
                                    .flow
                                    .find_node(&r.field)
                                    .map(|n| n.label())
                                    .unwrap_or_else(|| r.field.clone());
                                div()
                                    .pl_2()
                                    .text_xs()
                                    .text_color(rgba(0x94a3b8ff))
                                    .child(format!("– {lbl}"))
                            })
                            .collect();

                        div()
                            .p_2()
                            .rounded_md()
                            .bg(rgba(0x131926ff))
                            .border_1()
                            .border_color(rgba(0x334155ff))
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(rgba(0x38bdf8ff))
                                            .child(format!(
                                                "{} ({})",
                                                section.label,
                                                section.items.len()
                                            )),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .children(if is_input {
                                                vec![
                                                    div()
                                                        .id(SharedString::from(format!(
                                                            "iface-emit-{}",
                                                            section.id
                                                        )))
                                                        .px_1p5()
                                                        .py_0p5()
                                                        .rounded_sm()
                                                        .cursor_pointer()
                                                        .bg(if emit_on {
                                                            rgba(0xca8a04ff)
                                                        } else {
                                                            rgba(0x283044ff)
                                                        })
                                                        .text_xs()
                                                        .text_color(rgba(0xffffffff))
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                this.toggle_section_emit_object(
                                                                    &sid_emit, cx,
                                                                );
                                                            },
                                                        ))
                                                        .child("{ }"),
                                                ]
                                            } else {
                                                vec![]
                                            })
                                            .child(
                                                div()
                                                    .id(SharedString::from(format!(
                                                        "iface-unmerge-{}",
                                                        section.id
                                                    )))
                                                    .px_1p5()
                                                    .py_0p5()
                                                    .rounded_sm()
                                                    .cursor_pointer()
                                                    .bg(rgba(0x7f1d1dff))
                                                    .text_xs()
                                                    .text_color(rgba(0xfecacaff))
                                                    .on_click(cx.listener(
                                                        move |this, _, _, cx| {
                                                            this.unmerge_section_by_id(
                                                                &sid_unmerge, cx,
                                                            );
                                                        },
                                                    ))
                                                    .child("Unmerge"),
                                            ),
                                    ),
                            )
                            .children(rows)
                    }
                })
                .collect()
        };

        div()
            .flex_1()
            .p_3()
            .flex()
            .flex_col()
            .gap_3()
            .overflow_hidden()
            .child(
                div()
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgba(0x94a3b8ff))
                    .child("INPUTS"),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(render_list(&iface.inputs, true)),
            )
            .child(
                div()
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgba(0x94a3b8ff))
                    .child("OUTPUTS"),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(render_list(&iface.outputs, false)),
            )
    }

    fn render_output_tab(&self) -> impl IntoElement {
        if self.is_running {
            return div()
                .flex_1()
                .p_3()
                .text_xs()
                .text_color(rgba(0xfacc15ff))
                .child("Executing flow via @flow/runtime...");
        }

        let Some(res) = &self.last_run else {
            return div()
                .flex_1()
                .p_3()
                .text_xs()
                .text_color(rgba(0x94a3b8ff))
                .child("Click \"▶ Run Flow\" in the toolbar to execute the current graph and inspect live outputs and timings.");
        };

        let stats_banner = if let Some(stats) = &res.stats {
            format!(
                "Runner: {}  •  Nodes: {}  •  Compile: {:.1}ms  •  Run: {:.1}ms  •  Total: {:.1}ms  •  #{}",
                res.runner_label,
                stats.node_count,
                stats.compile_ms,
                stats.run_ms,
                stats.total_ms,
                stats.hash
            )
        } else {
            format!("Runner: {}", res.runner_label)
        };

        div()
            .flex_1()
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .overflow_hidden()
            .child(
                div()
                    .p_2()
                    .rounded_md()
                    .bg(if res.success {
                        rgba(0x14532d66)
                    } else {
                        rgba(0x7f1d1d66)
                    })
                    .border_1()
                    .border_color(if res.success {
                        rgba(0x22c55eff)
                    } else {
                        rgba(0xef4444ff)
                    })
                    .text_xs()
                    .text_color(rgba(0xf8fafcff))
                    .child(stats_banner),
            )
            .children(res.error.as_ref().map(|err| {
                div()
                    .p_2()
                    .rounded_md()
                    .bg(rgba(0x450a0aff))
                    .text_xs()
                    .text_color(rgba(0xfecacaff))
                    .child(err.clone())
            }))
            .child(
                div()
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgba(0x94a3b8ff))
                    .child("OUTPUTS"),
            )
            .child(
                div()
                    .flex_1()
                    .p_2()
                    .rounded_md()
                    .bg(rgba(0x0d1017ff))
                    .border_1()
                    .border_color(rgba(0x283044ff))
                    .text_xs()
                    .text_color(rgba(0x34d399ff))
                    .overflow_hidden()
                    .child(if res.outputs_pretty.is_empty() {
                        "(no outputs)".to_owned()
                    } else {
                        res.outputs_pretty.clone()
                    }),
            )
            .children((!res.logs.is_empty()).then(|| {
                div()
                    .p_2()
                    .rounded_md()
                    .bg(rgba(0x0f131dff))
                    .border_1()
                    .border_color(rgba(0x283044ff))
                    .text_xs()
                    .text_color(rgba(0x94a3b8ff))
                    .child(res.logs.join("\n"))
            }))
    }
}

impl Render for FlowStudioView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tab_btn = |id: &'static str, label: &'static str, tab: RightTab, active: RightTab, cx: &mut Context<Self>| {
            let is_active = tab == active;
            div()
                .id(id)
                .flex_1()
                .py_2()
                .cursor_pointer()
                .flex()
                .justify_center()
                .text_xs()
                .font_weight(if is_active {
                    gpui::FontWeight::SEMIBOLD
                } else {
                    gpui::FontWeight::NORMAL
                })
                .bg(if is_active {
                    rgba(0x1e2536ff)
                } else {
                    rgba(0x131722ff)
                })
                .border_b_2()
                .border_color(if is_active {
                    rgba(0x60a5faff)
                } else {
                    rgba(0x283044ff)
                })
                .text_color(if is_active {
                    rgba(0xf8fafcff)
                } else {
                    rgba(0x94a3b8ff)
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.active_tab = tab;
                    cx.notify();
                }))
                .child(label)
        };

        let right_content = match self.active_tab {
            RightTab::Inspector => self.render_inspector_tab(cx).into_any_element(),
            RightTab::Interface => self.render_interface_tab(cx).into_any_element(),
            RightTab::Output => self.render_output_tab().into_any_element(),
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgba(0x0d1016ff))
            .text_color(rgba(0xe5e7ebff))
            .child(self.render_toolbar(cx))
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .flex()
                    .flex_row()
                    .overflow_hidden()
                    .child(div().flex_1().h_full().child(self.canvas.clone()))
                    .child(
                        div()
                            .w(px(420.0))
                            .h_full()
                            .bg(rgba(0x131722ff))
                            .border_l_1()
                            .border_color(rgba(0x283044ff))
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .child(tab_btn(
                                        "tab-inspector",
                                        "Inspector & Code",
                                        RightTab::Inspector,
                                        self.active_tab,
                                        cx,
                                    ))
                                    .child(tab_btn(
                                        "tab-interface",
                                        "Interface",
                                        RightTab::Interface,
                                        self.active_tab,
                                        cx,
                                    ))
                                    .child(tab_btn(
                                        "tab-output",
                                        "Run Output",
                                        RightTab::Output,
                                        self.active_tab,
                                        cx,
                                    )),
                            )
                            .child(right_content),
                    ),
            )
            .child(
                div()
                    .h(px(28.0))
                    .px_3()
                    .bg(rgba(0x111520ff))
                    .border_t_1()
                    .border_color(rgba(0x283044ff))
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_xs()
                    .text_color(rgba(0x94a3b8ff))
                    .child(SharedString::from(self.status.clone()))
                    .child("Drag ports: connect • Alt+Drag: cut wires • Dbl-click wire: reroute • Scroll: pan • ⌘+Scroll: zoom • F: fit • G: snap"),
            )
    }
}

fn toolbar_btn(
    id: &'static str,
    label: &'static str,
    enabled: bool,
    active: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    let bg = if active {
        rgba(0x2563ebff)
    } else if enabled {
        rgba(0x232938ff)
    } else {
        rgba(0x1a1e27ff)
    };
    let fg = if active {
        rgba(0xffffffff)
    } else if enabled {
        rgba(0xe2e8f0ff)
    } else {
        rgba(0x475569ff)
    };
    let el = div()
        .id(id)
        .px_2()
        .py_1()
        .rounded_md()
        .bg(bg)
        .text_xs()
        .text_color(fg)
        .child(label);
    if enabled {
        el.cursor_pointer().on_click(on_click)
    } else {
        el
    }
}

fn discover_sample_flows() -> Vec<(String, PathBuf)> {
    let preferred = [
        "build-animation.json",
        "sdf-playground.json",
        "island-cabin-builder.json",
        "circuit-lab.json",
        "skin-statue.json",
    ];
    let dir = PathBuf::from(SAMPLE_FLOWS_DIR);
    let mut out = Vec::new();
    for name in preferred {
        let p = dir.join(name);
        if p.exists() {
            out.push((name.to_owned(), p));
        }
    }
    out
}
