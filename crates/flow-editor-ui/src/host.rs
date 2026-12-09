//! Host capability trait implemented by each environment embedding FlowNodes editor views
//! (website bridge, desktop studio, or in-game `panel-lib` connector).

use std::sync::Arc;

use flow_editor_core::host::{HostCapabilities, ScriptDocument};

/// Operations an embeddable editor view delegates to its host.
///
/// Embedded views never touch the filesystem, spawn `flow-runner` directly, or open OS windows;
/// every external effect goes through this trait.
pub trait FlowEditorHost: Send + Sync {
    /// Advertise which host actions (save, run, external links, in-world preview) are available.
    fn capabilities(&self) -> HostCapabilities {
        HostCapabilities::default()
    }

    /// Persist updated source text for a script document (`Cmd/Ctrl+S` or Save button).
    fn save_script(&self, _doc: &ScriptDocument) -> Result<(), String> {
        Ok(())
    }

    /// Trigger execution of the script document (`Cmd/Ctrl+Enter` or Run button).
    ///
    /// In game, the connector runs this through its isolated `flow-runner` process with
    /// limits and consent checks, updates the Litematica placement / WorldEdit clipboard,
    /// and feeds status/errors back to the view via `FlowCodeEditorView::set_run_status`.
    fn run_script(&self, _doc: &ScriptDocument) -> Result<(), String> {
        Ok(())
    }

    /// Notify the host whenever the script source changes (optional, for host-side dirty tracking).
    fn on_source_changed(&self, _doc_id: &str, _source: &str) {}

    /// Open an external documentation URL (if `capabilities().can_open_url` is true).
    fn open_url(&self, _url: &str) {}
}

/// No-op host for previews, stories, and unit tests.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoopEditorHost;

impl FlowEditorHost for NoopEditorHost {}

type ScriptActionCb = Arc<dyn Fn(&ScriptDocument) -> Result<(), String> + Send + Sync>;
type SourceChangeCb = Arc<dyn Fn(&str, &str) + Send + Sync>;
type OpenUrlCb = Arc<dyn Fn(&str) + Send + Sync>;

/// Closure-backed [`FlowEditorHost`] so thin hosts like `panel_host::register_view("flow.code", ...)`
/// can wire save/run/change callbacks in a few lines without defining a boilerplate struct.
pub struct CallbackEditorHost {
    caps: HostCapabilities,
    on_save: Option<ScriptActionCb>,
    on_run: Option<ScriptActionCb>,
    on_change: Option<SourceChangeCb>,
    on_open_url: Option<OpenUrlCb>,
}

impl CallbackEditorHost {
    pub fn new(caps: HostCapabilities) -> Self {
        Self {
            caps,
            on_save: None,
            on_run: None,
            on_change: None,
            on_open_url: None,
        }
    }

    pub fn on_save(
        mut self,
        f: impl Fn(&ScriptDocument) -> Result<(), String> + Send + Sync + 'static,
    ) -> Self {
        self.on_save = Some(Arc::new(f));
        self
    }

    pub fn on_run(
        mut self,
        f: impl Fn(&ScriptDocument) -> Result<(), String> + Send + Sync + 'static,
    ) -> Self {
        self.on_run = Some(Arc::new(f));
        self
    }

    pub fn on_change(mut self, f: impl Fn(&str, &str) + Send + Sync + 'static) -> Self {
        self.on_change = Some(Arc::new(f));
        self
    }

    pub fn on_open_url(mut self, f: impl Fn(&str) + Send + Sync + 'static) -> Self {
        self.on_open_url = Some(Arc::new(f));
        self
    }
}

impl FlowEditorHost for CallbackEditorHost {
    fn capabilities(&self) -> HostCapabilities {
        self.caps
    }

    fn save_script(&self, doc: &ScriptDocument) -> Result<(), String> {
        if let Some(f) = &self.on_save {
            f(doc)
        } else {
            Ok(())
        }
    }

    fn run_script(&self, doc: &ScriptDocument) -> Result<(), String> {
        if let Some(f) = &self.on_run {
            f(doc)
        } else {
            Ok(())
        }
    }

    fn on_source_changed(&self, doc_id: &str, source: &str) {
        if let Some(f) = &self.on_change {
            f(doc_id, source);
        }
    }

    fn open_url(&self, url: &str) {
        if let Some(f) = &self.on_open_url {
            f(url);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn callback_host_dispatches_save_and_run() {
        let saved = Arc::new(Mutex::new(Vec::<String>::new()));
        let ran = Arc::new(Mutex::new(Vec::<String>::new()));
        let saved_c = Arc::clone(&saved);
        let ran_c = Arc::clone(&ran);

        let host = CallbackEditorHost::new(HostCapabilities {
            can_save: true,
            can_run: true,
            can_open_url: false,
            in_world_preview: true,
            async_save: true,
        })
        .on_save(move |doc| {
            saved_c.lock().unwrap().push(doc.source.clone());
            Ok(())
        })
        .on_run(move |doc| {
            ran_c.lock().unwrap().push(doc.id.clone());
            Ok(())
        });

        let doc = ScriptDocument {
            id: "pillar.ts".into(),
            title: "pillar.ts".into(),
            source: "const b = Build.create();".into(),
            subtitle: None,
        };
        assert!(host.save_script(&doc).is_ok());
        assert!(host.run_script(&doc).is_ok());
        assert_eq!(saved.lock().unwrap().as_slice(), ["const b = Build.create();"]);
        assert_eq!(ran.lock().unwrap().as_slice(), ["pillar.ts"]);
    }
}
