mod app;
mod bundle;
mod catalog;
mod flow_doc;
mod projection;
mod runner;
mod theme;
mod viewers;

use gpui::{App, AppContext, Application, Bounds, WindowBounds, WindowOptions, px, size};
use gpui_component::{Root, Theme, ThemeMode};
use std::path::PathBuf;

use crate::app::FlowStudioView;

const DEFAULT_FLOW_PATH: &str =
    "/Users/harrison/Documents/code/schemati/flow/flows/build-animation.json";

fn main() {
    let initial_path = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_FLOW_PATH));

    Application::new().run(move |cx: &mut App| {
        gpui_component::init(cx);
        Theme::change(ThemeMode::Dark, None, cx);

        let bounds = Bounds::centered(None, size(px(1480.0), px(900.0)), cx);
        let path = initial_path.clone();
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            move |window, cx| {
                let studio = cx.new(|cx| FlowStudioView::new(path, window, cx));
                cx.new(|cx| Root::new(studio, window, cx))
            },
        )
        .expect("Failed to open Flow Studio window");
        cx.activate(true);
    });
}
