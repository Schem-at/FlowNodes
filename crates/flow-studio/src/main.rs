mod bundle;
mod flow_doc;
mod projection;

use gpui::{
    App, AppContext, Application, Bounds, Context, Entity, IntoElement, ParentElement, Render,
    SharedString, Styled, Window, WindowBounds, WindowOptions, div, px, rgba, size,
};
use gpui_graph::{GraphCanvasEvent, GraphCanvasView, GraphHooks};
use std::path::PathBuf;
use std::sync::Arc;

use crate::bundle::load_flow_bytes;
use crate::flow_doc::FlowDocument;
use crate::projection::{
    FlowProjectionMap, build_flow_body_renderer, build_flow_can_connect_hook, project_flow_to_graph,
    sync_graph_to_flow,
};

const DEFAULT_FLOW_PATH: &str =
    "/Users/harrison/Documents/code/schemati/flow/flows/build-animation.json";

struct VerticalSliceApp {
    flow: FlowDocument,
    projection: Arc<FlowProjectionMap>,
    canvas: Entity<GraphCanvasView>,
    status: String,
}

impl VerticalSliceApp {
    fn new(path: PathBuf, cx: &mut Context<Self>) -> Self {
        let bytes = std::fs::read(&path).unwrap_or_else(|e| {
            panic!("Failed to read flow file {}: {e}", path.display());
        });
        let flow = load_flow_bytes(&bytes).unwrap_or_else(|e| {
            panic!("Failed to parse flow {}: {e}", path.display());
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

        cx.subscribe(&canvas, |this, canvas, event: &GraphCanvasEvent, cx| {
            match event {
                GraphCanvasEvent::GraphChanged => {
                    let g = canvas.read(cx).graph.clone();
                    sync_graph_to_flow(&g, &this.projection, &mut this.flow);
                }
                GraphCanvasEvent::StatusMessage(msg) => {
                    this.status = msg.clone();
                    cx.notify();
                }
                _ => {}
            }
        })
        .detach();

        let status = format!(
            "Loaded {} ({} nodes, {} edges)",
            flow.name,
            flow.nodes.len(),
            flow.edges.len()
        );
        Self {
            flow,
            projection,
            canvas,
            status,
        }
    }
}

impl Render for VerticalSliceApp {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgba(0x0d1016ff))
            .text_color(rgba(0xe5e7ebff))
            .child(
                div()
                    .h(px(40.0))
                    .px_3()
                    .bg(rgba(0x161b26ff))
                    .border_b_1()
                    .border_color(rgba(0x283044ff))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_sm()
                                    .child("Flow Studio"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgba(0x94a3b8ff))
                                    .child(SharedString::from(self.flow.name.clone())),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgba(0x94a3b8ff))
                            .child(SharedString::from(self.status.clone())),
                    ),
            )
            .child(div().flex_1().size_full().child(self.canvas.clone()))
    }
}

fn main() {
    let initial_path = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_FLOW_PATH));

    Application::new().run(move |cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1360.0), px(860.0)), cx);
        let path = initial_path.clone();
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            move |_, cx| cx.new(|cx| VerticalSliceApp::new(path, cx)),
        )
        .expect("Failed to open Flow Studio window");
        cx.activate(true);
    });
}
