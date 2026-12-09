pub mod app;
pub mod block_icons;
pub use flow_editor_core::bundle;
pub use flow_editor_core::catalog;
pub use flow_editor_ui::code_editor;
pub use flow_editor_ui::completion_popup;
pub use flow_editor_ui::container_composer;
pub mod dock;
pub use flow_editor_core::flow_doc;
pub mod host;
pub use flow_editor_ui::icons;
pub use flow_editor_ui::inline_values;
pub mod item_icons;
pub use flow_editor_core::node_focus;
pub use flow_editor_ui::palette_composer;
pub use flow_editor_ui::projection;
pub use flow_editor_ui::reference_modal;
pub mod runner;
pub use flow_editor_core::snippets;
pub use flow_editor_ui::theme;
pub mod viewers;

/// Host icon provider backed by `flow-studio`'s dynamic `/pack.zip` block & item rasterizers.
pub struct PackIconProvider;

impl flow_editor_ui::IconProvider for PackIconProvider {
    fn block_icon(&self, block_id: &str) -> Option<std::sync::Arc<gpui::RenderImage>> {
        crate::block_icons::block_picture(block_id)
    }

    fn item_icon(&self, item_id: &str) -> Option<std::sync::Arc<gpui::RenderImage>> {
        crate::item_icons::item_picture(item_id)
    }
}

fn register_pack_icon_provider() {
    flow_editor_ui::set_default_icon_provider(std::sync::Arc::new(PackIconProvider));
}

fn register_studio_fonts(cx: &mut gpui::App) {
    let fonts: Vec<std::borrow::Cow<'static, [u8]>> = vec![
        std::borrow::Cow::Borrowed(
            include_bytes!("../assets/fonts/openmono/OpenMono-Regular.ttf").as_slice(),
        ),
        std::borrow::Cow::Borrowed(
            include_bytes!("../assets/fonts/openmono/OpenMono-Medium.ttf").as_slice(),
        ),
        std::borrow::Cow::Borrowed(
            include_bytes!("../assets/fonts/openmono/OpenMono-SemiBold.ttf").as_slice(),
        ),
        std::borrow::Cow::Borrowed(
            include_bytes!("../assets/fonts/openmono/OpenMono-Bold.ttf").as_slice(),
        ),
        // On wasm32, gpui_web maps `.SystemUIFont` to `"IBM Plex Sans"` during
        // framework initialization; keep Regular embedded as a fallback safety net.
        #[cfg(target_arch = "wasm32")]
        std::borrow::Cow::Borrowed(
            include_bytes!("../assets/fonts/ibm-plex-sans/IBMPlexSans-Regular.ttf").as_slice(),
        ),
    ];
    if let Err(error) = cx.text_system().add_fonts(fonts) {
        #[cfg(target_arch = "wasm32")]
        log::error!("failed to load studio fonts: {error:#}");
        #[cfg(not(target_arch = "wasm32"))]
        eprintln!("failed to load studio fonts: {error:#}");
    }
}

fn configure_studio_theme(cx: &mut gpui::App) {
    register_pack_icon_provider();
    // Never auto-hide the mouse cursor on key presses (e.g. holding Space to pan
    // triggers key_char = Some(" ") key-repeats that otherwise make the hand cursor vanish).
    cx.set_cursor_hide_mode(gpui::CursorHideMode::Never);
    gpui_component::init(cx);
    register_cross_platform_editor_keybindings(cx);
    gpui_component::Theme::change(gpui_component::ThemeMode::Dark, None, cx);
    let pal = crate::theme::current_palette();
    let hl = crate::theme::build_highlight_theme(&pal);
    gpui_component::Theme::update(cx, |theme| {
        theme.font_family = crate::theme::FONT_SANS.into();
        theme.mono_font_family = crate::theme::FONT_MONO.into();
        theme.colors.background = gpui::rgba(pal.bg_panel).into();
        theme.colors.foreground = gpui::rgba(pal.text_primary).into();
        theme.colors.border = gpui::rgba(pal.border_subtle).into();
        theme.colors.drag_border = gpui::rgba(pal.tab_active_indicator).into();
        theme.highlight_theme = hl;
    });
}

/// `gpui-base` gates all `cmd-*` and macOS `alt-*` Input/Editor keybindings behind
/// `#[cfg(target_os = "macos")]`, which compiles to `false` on `wasm32-unknown-unknown`
/// even when the browser runs on macOS. Registering them here ensures `Cmd+Z` / `Ctrl+Z`,
/// `Cmd+Shift+Z` / `Ctrl+Shift+Z`, `Cmd+A/C/X/V/F/.`, and word/line navigation work
/// identically across macOS, Windows/Linux, and Web.
fn register_cross_platform_editor_keybindings(cx: &mut gpui::App) {
    use gpui::KeyBinding;
    use gpui_component::input::{
        Copy, Cut, DeleteToBeginningOfLine, DeleteToNextWordEnd, DeleteToPreviousWordStart,
        MoveEnd, MoveHome, MoveToEnd, MoveToNextWord, MoveToPreviousWord, MoveToStart, Paste, Redo,
        Replace, Search, SelectAll, SelectToEnd, SelectToEndOfLine, SelectToNextWordEnd,
        SelectToPreviousWordStart, SelectToStart, SelectToStartOfLine, ShowCompletions,
        ToggleCodeActions, Undo,
    };

    const CTX: &str = "Input";
    cx.bind_keys([
        // Always support both Cmd and Ctrl Undo/Redo everywhere (including wasm32 on macOS)
        KeyBinding::new("cmd-z", Undo, Some(CTX)),
        KeyBinding::new("ctrl-z", Undo, Some(CTX)),
        KeyBinding::new("cmd-shift-z", Redo, Some(CTX)),
        KeyBinding::new("ctrl-shift-z", Redo, Some(CTX)),
        KeyBinding::new("cmd-y", Redo, Some(CTX)),
        KeyBinding::new("ctrl-y", Redo, Some(CTX)),
        // Clipboard & selection
        KeyBinding::new("cmd-a", SelectAll, Some(CTX)),
        KeyBinding::new("cmd-c", Copy, Some(CTX)),
        KeyBinding::new("cmd-x", Cut, Some(CTX)),
        KeyBinding::new("cmd-v", Paste, Some(CTX)),
        // Search, Replace, Completions & Quick Fixes
        KeyBinding::new("cmd-f", Search, Some(CTX)),
        KeyBinding::new("ctrl-f", Search, Some(CTX)),
        KeyBinding::new("cmd-alt-f", Replace, Some(CTX)),
        KeyBinding::new("ctrl-h", Replace, Some(CTX)),
        KeyBinding::new("ctrl-space", ShowCompletions, Some(CTX)),
        KeyBinding::new("cmd-.", ToggleCodeActions, Some(CTX)),
        KeyBinding::new("ctrl-.", ToggleCodeActions, Some(CTX)),
        // macOS line / document / word navigation & deletion on Web
        KeyBinding::new("cmd-left", MoveHome, Some(CTX)),
        KeyBinding::new("cmd-right", MoveEnd, Some(CTX)),
        KeyBinding::new("shift-cmd-left", SelectToStartOfLine, Some(CTX)),
        KeyBinding::new("shift-cmd-right", SelectToEndOfLine, Some(CTX)),
        KeyBinding::new("cmd-up", MoveToStart, Some(CTX)),
        KeyBinding::new("cmd-down", MoveToEnd, Some(CTX)),
        KeyBinding::new("cmd-shift-up", SelectToStart, Some(CTX)),
        KeyBinding::new("cmd-shift-down", SelectToEnd, Some(CTX)),
        KeyBinding::new("alt-left", MoveToPreviousWord, Some(CTX)),
        KeyBinding::new("alt-right", MoveToNextWord, Some(CTX)),
        KeyBinding::new("alt-shift-left", SelectToPreviousWordStart, Some(CTX)),
        KeyBinding::new("alt-shift-right", SelectToNextWordEnd, Some(CTX)),
        KeyBinding::new("cmd-backspace", DeleteToBeginningOfLine, Some(CTX)),
        KeyBinding::new("alt-backspace", DeleteToPreviousWordStart, Some(CTX)),
        KeyBinding::new("alt-delete", DeleteToNextWordEnd, Some(CTX)),
    ]);
}

#[cfg(not(target_arch = "wasm32"))]
pub fn run_native() {
    use gpui::{App, AppContext, Bounds, WindowBounds, WindowOptions, px, size};
    use gpui_component::Root;
    use std::path::PathBuf;

    use crate::app::FlowStudioView;

    let initial_path = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("FLOW_INITIAL_PATH").map(PathBuf::from))
        .unwrap_or_else(|| {
            PathBuf::from("crates/flow-engine/tests/fixtures/flows/build-animation.json")
        });

    gpui_platform::application()
        .with_assets(crate::icons::StudioAssets)
        .run(move |cx: &mut App| {
        register_studio_fonts(cx);
        configure_studio_theme(cx);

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
    static STUDIO_ENTITY: std::cell::RefCell<Option<gpui::WeakEntity<crate::app::FlowStudioView>>> =
        const { std::cell::RefCell::new(None) };
}

/// Tells the graph canvas two things a browser build cannot see through GPUI's events: whether
/// shortcuts use Cmd or Ctrl on this machine, and whether each `wheel` event came from a mouse
/// wheel or a trackpad. GPUI reports both as pixel scrolls; the canvas zooms on one and pans on
/// the other.
#[cfg(target_arch = "wasm32")]
fn describe_input_devices() {
    use gpui_graph::input::{self, WheelDevice};
    use wasm_bindgen::{JsCast as _, JsValue, closure::Closure};

    let Some(window) = web_sys::window() else {
        return;
    };
    let read = |object: &JsValue, key: &str| {
        js_sys::Reflect::get(object, &JsValue::from_str(key)).unwrap_or(JsValue::UNDEFINED)
    };

    let navigator = read(&window, "navigator");
    let machine = format!(
        "{} {}",
        read(&navigator, "platform").as_string().unwrap_or_default(),
        read(&navigator, "userAgent").as_string().unwrap_or_default()
    );
    let apple = ["Mac", "iPhone", "iPad"].iter().any(|name| machine.contains(name));
    input::set_primary_modifier_is_platform(apple);

    // Runs in the capture phase on the window, so it is ahead of GPUI's own listener.
    let classify = Closure::<dyn FnMut(JsValue)>::new(move |event: JsValue| {
        let number = |key: &str| read(&event, key).as_f64();
        let delta_y = number("deltaY").unwrap_or(0.0);
        // The legacy field counts wheel notches in 120s. A trackpad on macOS reports exactly
        // -3 x deltaY there; a wheel reports whole notches that do not follow deltaY.
        let notches = number("wheelDeltaY").filter(|v| *v != 0.0);
        let device = if number("deltaMode").unwrap_or(0.0) != 0.0 {
            WheelDevice::Wheel
        } else if number("deltaX").unwrap_or(0.0) != 0.0 {
            WheelDevice::Trackpad
        } else {
            match notches {
                Some(n) if (n + 3.0 * delta_y).abs() < 0.01 => WheelDevice::Trackpad,
                Some(n) if n % 120.0 == 0.0 => WheelDevice::Wheel,
                _ => WheelDevice::Trackpad,
            }
        };
        input::note_wheel_device(Some(device));
    });
    let _ = window.add_event_listener_with_callback_and_bool(
        "wheel",
        classify.as_ref().unchecked_ref(),
        true,
    );
    classify.forget();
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
    describe_input_devices();

    let handle = gpui_platform::single_threaded_web()
        .with_assets(crate::icons::StudioAssets)
        .run_embedded(|cx: &mut gpui::App| {
        use gpui::AppContext as _;
        register_studio_fonts(cx);
        configure_studio_theme(cx);

        cx.open_window(gpui::WindowOptions::default(), |window, cx| {
            let studio = cx.new(|cx| crate::app::FlowStudioView::new_web(window, cx));
            let weak = studio.downgrade();
            STUDIO_ENTITY.with(|cell| {
                *cell.borrow_mut() = Some(weak);
            });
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

/// Dynamically update Flow Studio's theme (`"dark"` | `"light"`) and optional JSON hex color
/// overrides (`'{"bgApp":"#ffffff","canvasBg":"#f5f5f7"}'`) at runtime from the host SPA.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn set_flow_studio_theme(mode: &str, overrides_json: Option<String>) {
    let parsed_mode = crate::theme::StudioThemeMode::parse(mode);
    let overrides: Option<serde_json::Map<String, serde_json::Value>> = overrides_json
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok());
    crate::theme::set_theme(parsed_mode, overrides.as_ref());
    crate::viewers::webgl_viewport::refresh_theme();
    APP_HANDLE.with(|app_cell| {
        if let Some(handle) = app_cell.borrow().as_ref() {
            let _ = handle.update(|cx| {
                STUDIO_ENTITY.with(|ent_cell| {
                    if let Some(weak) = ent_cell.borrow().as_ref() {
                        let _ = weak.update(cx, |studio, cx| {
                            studio.apply_studio_theme(parsed_mode, overrides.as_ref(), cx);
                        });
                    }
                });
            });
        }
    });
}
