pub mod app;
pub mod bundle;
pub mod catalog;
pub mod flow_doc;
pub mod host;
pub mod projection;
pub mod runner;
pub mod theme;
pub mod viewers;

#[cfg(not(target_arch = "wasm32"))]
pub fn run_native() {
    use gpui::{App, AppContext, Bounds, WindowBounds, WindowOptions, px, size};
    use gpui_component::{Root, Theme, ThemeMode};
    use std::path::PathBuf;

    use crate::app::FlowStudioView;

    const DEFAULT_FLOW_PATH: &str =
        "/Users/harrison/Documents/code/schemati/flow/flows/build-animation.json";

    let initial_path = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_FLOW_PATH));

    gpui_platform::application().run(move |cx: &mut App| {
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

#[cfg(target_arch = "wasm32")]
thread_local! {
    static APP_HANDLE: std::cell::RefCell<Option<gpui::ApplicationHandle>> =
        const { std::cell::RefCell::new(None) };
}

/// Official `gpui_web` WASM entrypoint for Flow Web SPA (`/studio/index.html`).
///
/// Uses `gpui_platform::single_threaded_web()` (WebGPU preferred, automatic WebGL2 fallback,
/// zero SharedArrayBuffer / COOP+COEP headers required) and retains the `ApplicationHandle`
/// in thread-local storage for the lifetime of the iframe.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn start_flow_studio() -> Result<(), wasm_bindgen::JsValue> {
    console_error_panic_hook::set_once();
    let _ = console_log::init_with_level(log::Level::Info);
    gpui_platform::web_init();

    let handle = gpui_platform::single_threaded_web().run_embedded(|cx: &mut gpui::App| {
        use gpui::AppContext as _;
        // The web platform starts with an empty font database; without fonts the
        // first text layout panics. IBM Plex Sans is the web text system's fallback family.
        let fonts: Vec<std::borrow::Cow<'static, [u8]>> = vec![
            std::borrow::Cow::Borrowed(include_bytes!("../assets/fonts/ibm-plex-sans/IBMPlexSans-Regular.ttf").as_slice()),
            std::borrow::Cow::Borrowed(include_bytes!("../assets/fonts/ibm-plex-sans/IBMPlexSans-Medium.ttf").as_slice()),
            std::borrow::Cow::Borrowed(include_bytes!("../assets/fonts/ibm-plex-sans/IBMPlexSans-SemiBold.ttf").as_slice()),
            std::borrow::Cow::Borrowed(include_bytes!("../assets/fonts/ibm-plex-sans/IBMPlexSans-Bold.ttf").as_slice()),
            std::borrow::Cow::Borrowed(include_bytes!("../assets/fonts/ibm-plex-sans/IBMPlexSans-Italic.ttf").as_slice()),
        ];
        if let Err(error) = cx.text_system().add_fonts(fonts) {
            log::error!("failed to load application fonts: {error:#}");
        }
        gpui_component::init(cx);
        gpui_component::Theme::change(gpui_component::ThemeMode::Dark, None, cx);

        cx.open_window(gpui::WindowOptions::default(), |window, cx| {
            let studio = cx.new(|cx| crate::app::FlowStudioView::new_web(window, cx));
            cx.new(|cx| gpui_component::Root::new(studio, window, cx))
        })
        .expect("Failed to open Flow Studio web window");
        cx.activate(true);
    });

    APP_HANDLE.with(|cell| {
        *cell.borrow_mut() = Some(handle);
    });
    Ok(())
}
