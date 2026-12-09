//! Host-supplied block and item icon provider with deterministic color-swatch fallback.
//!
//! Neither `flow-editor-core` nor `flow-editor-ui` bundles Mojang textures:
//! - On the website/desktop, `flow-studio` registers a `PackIconProvider` reading `/pack.zip`.
//! - In game, Slice 1 uses [`SwatchIconProvider`] (deterministic blockpedia/item color swatches),
//!   and Slice 2+ can plug in Minecraft's own rendered block/item textures.

use std::cell::RefCell;
use std::sync::{Arc, RwLock};

use flow_editor_core::catalog::catalog;
use flow_editor_core::item_catalog::fallback_item_color;
use gpui::{
    AnyElement, IntoElement as _, ObjectFit, RenderImage, Styled as _, StyledImage as _, div, img,
    px, rgba,
};

/// Pluggable host capability that turns a Minecraft block or item ID into a GPUI [`RenderImage`].
pub trait IconProvider: Send + Sync {
    /// Return a cached/rendered picture for a Minecraft block ID (e.g. `"minecraft:stone_bricks"`).
    fn block_icon(&self, _block_id: &str) -> Option<Arc<RenderImage>> {
        None
    }

    /// Return a cached/rendered picture for a Minecraft item ID (e.g. `"minecraft:diamond"`).
    fn item_icon(&self, _item_id: &str) -> Option<Arc<RenderImage>> {
        None
    }
}

/// Default zero-asset icon provider: always returns `None` so callers fall back to crisp,
/// deterministic color swatches derived from `nucleation::blockpedia` and item categories.
#[derive(Clone, Copy, Debug, Default)]
pub struct SwatchIconProvider;

impl IconProvider for SwatchIconProvider {}

static DEFAULT_PROVIDER: RwLock<Option<Arc<dyn IconProvider>>> = RwLock::new(None);

thread_local! {
    static SCOPED_PROVIDER: RefCell<Option<Arc<dyn IconProvider>>> = const { RefCell::new(None) };
}

/// Register a process-default icon provider (used by whole-app hosts like `flow-studio`).
/// Embedded views in multi-panel hosts should prefer [`with_icon_provider`] per render call.
pub fn set_default_icon_provider(provider: Arc<dyn IconProvider>) {
    if let Ok(mut guard) = DEFAULT_PROVIDER.write() {
        *guard = Some(provider);
    }
}

/// Scope a specific [`IconProvider`] for the duration of `f` (e.g. inside an embedded view's
/// `render` method), without mutating global app state.
pub fn with_icon_provider<R>(provider: &Arc<dyn IconProvider>, f: impl FnOnce() -> R) -> R {
    SCOPED_PROVIDER.with(|cell| {
        let prev = cell.replace(Some(Arc::clone(provider)));
        struct Reset<'a>(&'a RefCell<Option<Arc<dyn IconProvider>>>, Option<Arc<dyn IconProvider>>);
        impl Drop for Reset<'_> {
            fn drop(&mut self) {
                self.0.replace(self.1.take());
            }
        }
        let _guard = Reset(cell, prev);
        f()
    })
}

pub(crate) fn active_provider() -> Option<Arc<dyn IconProvider>> {
    SCOPED_PROVIDER
        .with(|cell| cell.borrow().clone())
        .or_else(|| DEFAULT_PROVIDER.read().ok().and_then(|g| g.clone()))
}

pub(crate) fn with_optional_icon_provider<R>(
    provider: Option<&Arc<dyn IconProvider>>,
    f: impl FnOnce() -> R,
) -> R {
    if let Some(p) = provider {
        with_icon_provider(p, f)
    } else {
        f()
    }
}

/// Render a `size_px × size_px` block picture using an explicit provider (falling back to a
/// deterministic blockpedia RGB swatch when unavailable).
pub fn render_block_thumbnail_with(
    provider: Option<&dyn IconProvider>,
    block_id: &str,
    size_px: f32,
) -> AnyElement {
    if let Some(picture) = provider.and_then(|p| p.block_icon(block_id)) {
        img(picture)
            .w(px(size_px))
            .h(px(size_px))
            .flex_shrink_0()
            .object_fit(ObjectFit::Contain)
            .into_any_element()
    } else {
        let [r, g, b] = catalog().block_rgb(block_id);
        let swatch = ((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | 0xff;
        div()
            .w(px(size_px))
            .h(px(size_px))
            .flex_shrink_0()
            .rounded(px(3.0))
            .bg(rgba(swatch))
            .into_any_element()
    }
}

/// Render a `size_px × size_px` item picture using an explicit provider (falling back to a
/// deterministic colored badge when unavailable).
pub fn render_item_thumbnail_with(
    provider: Option<&dyn IconProvider>,
    item_id: &str,
    size_px: f32,
) -> AnyElement {
    if let Some(picture) = provider.and_then(|p| p.item_icon(item_id)) {
        img(picture)
            .w(px(size_px))
            .h(px(size_px))
            .flex_shrink_0()
            .object_fit(ObjectFit::Contain)
            .into_any_element()
    } else {
        let swatch = fallback_item_color(item_id);
        div()
            .w(px(size_px))
            .h(px(size_px))
            .flex_shrink_0()
            .rounded(px(3.0))
            .bg(rgba(swatch))
            .into_any_element()
    }
}

/// Render a block thumbnail using the active scoped or host-registered [`IconProvider`].
pub fn render_block_thumbnail(block_id: &str, size_px: f32) -> AnyElement {
    let provider = active_provider();
    render_block_thumbnail_with(provider.as_deref(), block_id, size_px)
}

/// Render an item thumbnail using the active scoped or host-registered [`IconProvider`].
pub fn render_item_thumbnail(item_id: &str, size_px: f32) -> AnyElement {
    let provider = active_provider();
    render_item_thumbnail_with(provider.as_deref(), item_id, size_px)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingProvider(AtomicUsize);
    impl IconProvider for CountingProvider {
        fn block_icon(&self, _block_id: &str) -> Option<Arc<RenderImage>> {
            self.0.fetch_add(1, Ordering::SeqCst);
            None
        }
    }

    #[test]
    fn scoped_icon_provider_overrides_without_mutating_global() {
        let p: Arc<dyn IconProvider> = Arc::new(CountingProvider(AtomicUsize::new(0)));
        with_icon_provider(&p, || {
            let active = active_provider().expect("scoped provider should be active");
            assert!(active.block_icon("minecraft:stone").is_none());
        });
        // Outside scope, scoped cell is restored.
        let p_ref = p.as_ref() as *const dyn IconProvider;
        let _ = p_ref;
        assert!(SCOPED_PROVIDER.with(|c| c.borrow().is_none()));
    }
}
