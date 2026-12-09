//! Headless TypeScript / Psychoscript syntax parsing and parse-gated input synchronization.
//!
//! Uses `oxc_parser` directly with zero GPUI or `lsp-types` dependencies so workspace tests
//! and Blaze builds stay lean and millisecond-fast.

use flow_editor_core::flow_doc::{
    FlowDocument, ScriptInputsSyncResult, sync_script_inputs_from_source,
};
use serde::{Deserialize, Serialize};

const WRAP_HEADER: &str = "async function __flow__() {\n";
const WRAP_FOOTER: &str = "\n}\n";

/// A headless syntax diagnostic located at a 1-based line and column in a script body.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyntaxDiagnostic {
    pub line_1: usize,
    pub col_1: usize,
    pub message: String,
    pub help: Option<String>,
}

/// Outcome of parse-gated script input synchronization.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScriptInputsSyncStatus {
    /// Source parsed cleanly and the document was reconciled against its `input.<kind>(...)` calls.
    Synced(ScriptInputsSyncResult),
    /// Source has TypeScript syntax errors: the last good inputs were preserved untouched.
    ParseError { errors: usize },
    /// Code node was missing or had no source.
    Skipped,
}

/// Parse a Flow TypeScript / Psychoscript body with `oxc_parser` and return 1-based diagnostics.
pub fn parse_script_diagnostics(src: &str) -> Vec<SyntaxDiagnostic> {
    if src.trim().is_empty() {
        return Vec::new();
    }
    let mut wrapped = String::with_capacity(WRAP_HEADER.len() + src.len() + WRAP_FOOTER.len());
    wrapped.push_str(WRAP_HEADER);
    wrapped.push_str(src);
    wrapped.push_str(WRAP_FOOTER);

    let allocator = oxc_allocator::Allocator::default();
    let ret = oxc_parser::Parser::new(&allocator, &wrapped, oxc_span::SourceType::ts()).parse();
    let header_len = WRAP_HEADER.len();
    let src_len = src.len();

    ret.diagnostics
        .into_iter()
        .map(|err| {
            let raw_start = err
                .labels
                .first()
                .map(|lbl| lbl.offset() as usize)
                .unwrap_or(header_len);
            let clamped = raw_start.saturating_sub(header_len).min(src_len);
            let (line_1, col_1) = byte_offset_to_line_col_1(src, clamped);
            SyntaxDiagnostic {
                line_1,
                col_1,
                message: err.message.to_string(),
                help: err.help.as_ref().map(|h| h.to_string()),
            }
        })
        .collect()
}

/// Returns the count of `oxc_parser` TypeScript syntax errors for a Flow script body.
pub fn script_syntax_error_count(src: &str) -> usize {
    parse_script_diagnostics(src).len()
}

/// Synchronize a single-script [`FlowDocument`]'s inputs from `code_node_id`'s source **only when
/// the source parses cleanly** via `oxc_parser`.
///
/// When the script has syntax errors, the document's existing inputs stay untouched so the Inputs
/// panel keeps showing the last good inputs while the Problems view reports the syntax error.
pub fn sync_script_inputs_if_valid(
    doc: &mut FlowDocument,
    code_node_id: &str,
) -> ScriptInputsSyncStatus {
    let Some(src) = doc
        .find_node(code_node_id)
        .and_then(|n| n.code())
        .map(str::to_owned)
    else {
        return ScriptInputsSyncStatus::Skipped;
    };
    let err_count = script_syntax_error_count(&src);
    if err_count > 0 {
        return ScriptInputsSyncStatus::ParseError { errors: err_count };
    }
    let res = sync_script_inputs_from_source(doc, code_node_id);
    ScriptInputsSyncStatus::Synced(res)
}

fn byte_offset_to_line_col_1(src: &str, offset: usize) -> (usize, usize) {
    let clamped = offset.min(src.len());
    // Ensure UTF-8 boundary
    let mut safe = clamped;
    while safe > 0 && !src.is_char_boundary(safe) {
        safe -= 1;
    }
    let prefix = &src[..safe];
    let line_1 = prefix.bytes().filter(|&b| b == b'\n').count() + 1;
    let line_start = prefix.rfind('\n').map(|idx| idx + 1).unwrap_or(0);
    let col_1 = prefix[line_start..].chars().count() + 1;
    (line_1, col_1)
}
