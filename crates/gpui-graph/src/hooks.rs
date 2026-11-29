use gpui::{AnyElement, Hsla, Window};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use crate::ids::NodeId;
use crate::model::{GraphNode, GraphState, PortEndpoint, SectionRow};

/// Connection validation hook: returns `Ok(())` if `src` can connect to `dst`,
/// or `Err(reason)` explaining why the wire is rejected.
pub type CanConnectFn =
    Arc<dyn Fn(&GraphState, &PortEndpoint, &PortEndpoint) -> Result<(), String> + Send + Sync>;

/// Optional custom node-body renderer returning an arbitrary GPUI `AnyElement`.
///
/// This lets consumer apps (like `flow-studio`) embed sliders, code previews,
/// type badges, or custom widgets inside any graph node without coupling
/// `gpui-graph` to domain widgets or `gpui-component`.
pub type NodeBodyRenderer =
    Rc<dyn Fn(&GraphNode, &GraphState, f32, &mut Window) -> Option<AnyElement>>;

/// Optional custom renderer for an individual row inside a `NodeKind::Section` card.
///
/// When returning `Some(element)`, the returned element replaces the default static
/// value preview on the right side of the row, enabling live inline controls (sliders,
/// toggles, swatches) right inside section cards on the canvas.
pub type SectionRowRenderer =
    Rc<dyn Fn(&GraphNode, &SectionRow, f32, &mut Window) -> Option<AnyElement>>;

/// Optional copy/paste serialization hooks so host applications can mirror
/// graph clipboard payloads with domain metadata (e.g. Flow format-3 JSON).
pub trait CopyPasteHook: Send + Sync {
    fn serialize_selection(&self, graph: &GraphState) -> Option<String>;
    fn deserialize_into(&self, payload: &str, graph: &mut GraphState) -> Result<Vec<NodeId>, String>;
}

/// Optional pure-Rust syntax-highlighting abstraction so `gpui-graph` remains
/// free of native-only C/tree-sitter dependencies and stays `gpui_web` compatible.
#[derive(Clone, Debug, PartialEq)]
pub struct HighlightSpan {
    pub range: Range<usize>,
    pub color: Hsla,
}

pub trait SyntaxHighlighter: Send + Sync {
    fn highlight(&self, language: &str, source: &str) -> Vec<HighlightSpan>;
}

/// Collection of optional host hooks attached to a `GraphCanvasView`.
#[derive(Clone, Default)]
pub struct GraphHooks {
    pub can_connect: Option<CanConnectFn>,
    pub copy_paste: Option<Arc<dyn CopyPasteHook>>,
    pub syntax_highlighter: Option<Arc<dyn SyntaxHighlighter>>,
}

impl GraphHooks {
    pub fn can_connect(
        &self,
        graph: &GraphState,
        src: &PortEndpoint,
        dst: &PortEndpoint,
    ) -> Result<(), String> {
        if src.node == dst.node {
            return Err("Cannot connect a node to itself".to_owned());
        }
        if let Some(hook) = &self.can_connect {
            hook(graph, src, dst)
        } else {
            Ok(())
        }
    }
}
