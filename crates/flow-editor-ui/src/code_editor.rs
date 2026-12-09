//! First-class TypeScript / Psychoscript code-editor intelligence for `flow-studio`.
//!
//! Works identically on native macOS and `wasm32-unknown-unknown` with zero extra
//! grammar-bundle bloat:
//! - Fast lexical + contextual TypeScript/Psychoscript `InputHighlighter` + brace folding
//! - Graph-aware LSP `CompletionProvider` (Flow runtime APIs, inferred variable methods,
//!   wired input port names, Minecraft block IDs, and local variables) + inline ghost text
//! - Markdown `HoverProvider` for all Flow / Nucleation globals, methods, and ports
//! - `DocumentColorProvider` for inline hex color swatches (`'#38bdf8'`, `'#1e3a8a'`)
//! - Live diagnostics (unbalanced brackets, unclosed strings, missing returns/ports)
//! - Active call-site signature hint helper

use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use anyhow::Result;
use gpui::{App, Context, Entity, HighlightStyle, SharedString, Task, Window, px};
use gpui_component::highlighter::{Diagnostic, DiagnosticSeverity};
use gpui_component::input::{
    CodeActionProvider, CompletionProvider, DefinitionProvider, DocumentColorProvider,
    EditorState, FoldRange, HighlightStyleResolver, HoverProvider, InputEdit, InputHighlighter,
    InputHighlighterFactory, Position, Rope, RopeExt, TabSize, highlight_contains,
};
use lsp_types::{
    CodeAction, CodeActionKind, Color, ColorInformation, CompletionContext, CompletionItem,
    CompletionItemKind, CompletionResponse, CompletionTextEdit, Documentation, Hover, HoverContents,
    InlineCompletionContext, InlineCompletionItem, InlineCompletionResponse, InsertTextFormat,
    LocationLink, MarkupContent, MarkupKind, TextEdit, Uri,
};

use flow_editor_core::catalog::catalog;

/// Metadata about a single input or output port on the currently selected code node.
#[derive(Clone, Debug, Default)]
pub struct PortHint {
    pub id: String,
    pub label: String,
    pub type_name: String,
}

/// Live graph context for the code node currently loaded in the editor.
#[derive(Clone, Debug, Default)]
pub struct EditorNodeContext {
    pub node_id: String,
    pub node_title: String,
    pub inputs: Vec<PortHint>,
    pub outputs: Vec<PortHint>,
}

pub use flow_editor_core::run_types::ScriptLineError;

/// Summary counts returned by [`analyze_flow_script`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScriptDiagnosticsSummary {
    pub errors: usize,
    pub warnings: usize,
    pub hints: usize,
    pub positions: Vec<Position>,
    pub line_errors: Vec<ScriptLineError>,
}

/// Configure a `gpui-component` [`EditorState`] with Flow syntax highlighting,
/// autocomplete, indentation-aware snippets, inline ghost suggestions, hover
/// documentation, Go to Definition (`Cmd+Click`), Quick Fixes (`Cmd+.`),
/// inline hex color swatches, folding, search (`Cmd+F`), and smart indentation.
pub fn configure_flow_editor(
    state: &mut EditorState,
    node_ctx: Arc<RwLock<EditorNodeContext>>,
    cx: &mut Context<EditorState>,
) {
    state.set_highlighter_factory(flow_highlighter_factory(), cx);
    state.set_tab_size(
        TabSize {
            tab_size: 2,
            hard_tabs: false,
        },
        cx,
    );

    let lsp = state.lsp_mut();
    lsp.completion_provider = Some(Rc::new(FlowCompletionProvider {
        ctx: node_ctx.clone(),
    }));
    lsp.hover_provider = Some(Rc::new(FlowHoverProvider {
        ctx: node_ctx.clone(),
    }));
    lsp.definition_provider = Some(Rc::new(FlowDefinitionProvider));
    lsp.code_action_providers = vec![Rc::new(FlowCodeActionProvider { ctx: node_ctx })];
    lsp.document_color_provider = Some(Rc::new(FlowDocumentColorProvider));
    lsp.completion_menu.max_width = px(400.0);
    lsp.set_completion_highlighter(Rc::new(highlight_contains));
}

/// Factory installing [`TsFlowHighlighter`] for TypeScript / JavaScript / Psychoscript / JSON.
pub fn flow_highlighter_factory() -> InputHighlighterFactory {
    Rc::new(|language| {
        let lang = language.to_ascii_lowercase();
        if matches!(
            lang.as_str(),
            "typescript" | "ts" | "tsx" | "javascript" | "js" | "jsx" | "psychoscript" | "json"
        ) {
            Some(Box::new(TsFlowHighlighter::new(language)))
        } else {
            None
        }
    })
}

// ============================================================================
// 1. Fast TypeScript / Psychoscript Syntax Highlighter + Brace Folding
// ============================================================================

struct TsFlowHighlighter {
    language: SharedString,
    tokens: Vec<(Range<usize>, &'static str)>,
}

impl TsFlowHighlighter {
    fn new(language: &str) -> Self {
        Self {
            language: language.to_owned().into(),
            tokens: Vec::new(),
        }
    }
}

impl InputHighlighter for TsFlowHighlighter {
    fn language(&self) -> SharedString {
        self.language.clone()
    }

    fn update(
        &mut self,
        _edit: Option<InputEdit>,
        text: &Rope,
        folding: bool,
        _window: &mut Window,
        cx: &mut Context<EditorState>,
    ) {
        let src = text.to_string();
        self.tokens = tokenize_ts_flow(&src);
        if folding {
            let folds = compute_brace_folds(&src);
            let entity = cx.entity();
            cx.defer(move |cx| {
                entity.update(cx, |editor, cx| {
                    editor.apply_highlighter_fold_candidates(folds, cx);
                });
            });
        }
    }

    fn styles(
        &self,
        range: &Range<usize>,
        resolver: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        if range.is_empty() {
            return Vec::new();
        }
        let mut out: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
        let mut cursor = range.start;

        // Binary-search the first token that could overlap `range.start`.
        let start_ix = self.tokens.partition_point(|(r, _)| r.end <= range.start);
        for (tok_range, scope) in &self.tokens[start_ix..] {
            if tok_range.start >= range.end {
                break;
            }
            let s = tok_range.start.max(range.start);
            let e = tok_range.end.min(range.end);
            if s >= e {
                continue;
            }
            if cursor < s {
                out.push((cursor..s, HighlightStyle::default()));
            }
            let style = resolver.style(scope).unwrap_or_default();
            out.push((s..e, style));
            cursor = e;
        }
        if cursor < range.end {
            out.push((cursor..range.end, HighlightStyle::default()));
        }
        out
    }

    fn fold_ranges(&self, text: &Rope) -> Vec<FoldRange> {
        compute_brace_folds(&text.to_string())
    }
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b == b'$'
}

fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

fn is_ts_keyword(word: &str) -> bool {
    matches!(
        word,
        "const"
            | "let"
            | "var"
            | "function"
            | "return"
            | "if"
            | "else"
            | "for"
            | "while"
            | "do"
            | "switch"
            | "case"
            | "default"
            | "break"
            | "continue"
            | "of"
            | "in"
            | "new"
            | "async"
            | "await"
            | "try"
            | "catch"
            | "finally"
            | "throw"
            | "typeof"
            | "instanceof"
            | "void"
            | "delete"
            | "import"
            | "export"
            | "from"
            | "as"
            | "type"
            | "interface"
            | "class"
            | "extends"
            | "implements"
            | "readonly"
            | "static"
            | "public"
            | "private"
            | "protected"
            | "enum"
            | "declare"
    )
}

fn is_ts_boolean_or_const(word: &str) -> bool {
    matches!(
        word,
        "true" | "false" | "null" | "undefined" | "NaN" | "Infinity"
    )
}

fn is_flow_special_var(word: &str) -> bool {
    matches!(word, "input" | "progress" | "this" | "super")
}

fn is_flow_type_or_global(word: &str) -> bool {
    matches!(
        word,
        "Build"
            | "Grid"
            | "Field"
            | "Material"
            | "Palette"
            | "Sim"
            | "BuildAnimation"
            | "Image"
            | "Mcfunction"
            | "McfunctionBuilder"
            | "Blocks"
            | "Calculator"
            | "Random"
            | "Easing"
            | "Table"
            | "Bytes"
            | "Progress"
            | "Logger"
            | "Schemati"
            | "world"
            | "console"
            | "Math"
            | "Array"
            | "Object"
            | "Map"
            | "Set"
            | "Promise"
            | "JSON"
            | "Number"
            | "String"
            | "Boolean"
            | "Uint8Array"
            | "Uint8ClampedArray"
            | "Int32Array"
            | "Float32Array"
    )
}

/// Tokenize TypeScript / Psychoscript source into sorted, non-overlapping semantic highlight spans.
pub fn tokenize_ts_flow(src: &str) -> Vec<(Range<usize>, &'static str)> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut out: Vec<(Range<usize>, &'static str)> = Vec::with_capacity(len / 5 + 16);
    let mut i = 0usize;
    let mut prev_non_ws_byte: Option<u8> = None;

    while i < len {
        let b = bytes[i];

        // Whitespace
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }

        // Line comment `// ...`
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            let start = i;
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            out.push((start..i, "comment"));
            continue;
        }

        // Block / JSDoc comment `/* ... */`
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let start = i;
            let is_doc = i + 2 < len && bytes[i + 2] == b'*';
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(len);
            out.push((start..i, if is_doc { "comment.doc" } else { "comment" }));
            continue;
        }

        // Single or double quoted string
        if b == b'\'' || b == b'"' {
            let quote = b;
            let mut seg_start = i;
            i += 1;
            while i < len {
                if bytes[i] == b'\\' && i + 1 < len {
                    if seg_start < i {
                        out.push((seg_start..i, "string"));
                    }
                    let esc_end = (i + 2).min(len);
                    out.push((i..esc_end, "string.escape"));
                    i = esc_end;
                    seg_start = i;
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                if bytes[i] == b'\n' {
                    break;
                }
                i += 1;
            }
            if seg_start < i {
                out.push((seg_start..i, "string"));
            }
            prev_non_ws_byte = Some(quote);
            continue;
        }

        // Template literal `` `...` `` with `${ ... }` interpolation highlighting
        if b == b'`' {
            let mut seg_start = i;
            i += 1;
            while i < len {
                if bytes[i] == b'\\' && i + 1 < len {
                    if seg_start < i {
                        out.push((seg_start..i, "string"));
                    }
                    let esc_end = (i + 2).min(len);
                    out.push((i..esc_end, "string.escape"));
                    i = esc_end;
                    seg_start = i;
                    continue;
                }
                if bytes[i] == b'$' && i + 1 < len && bytes[i + 1] == b'{' {
                    if seg_start < i {
                        out.push((seg_start..i, "string"));
                    }
                    out.push((i..i + 2, "keyword"));
                    i += 2;
                    let expr_start = i;
                    let mut depth = 1usize;
                    while i < len && depth > 0 {
                        match bytes[i] {
                            b'{' => depth += 1,
                            b'}' => depth -= 1,
                            _ => {}
                        }
                        if depth > 0 {
                            i += 1;
                        }
                    }
                    if expr_start < i {
                        for (sub_r, scope) in tokenize_ts_flow(&src[expr_start..i]) {
                            out.push((expr_start + sub_r.start..expr_start + sub_r.end, scope));
                        }
                    }
                    if i < len && bytes[i] == b'}' {
                        out.push((i..i + 1, "keyword"));
                        i += 1;
                    }
                    seg_start = i;
                    continue;
                }
                if bytes[i] == b'`' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            if seg_start < i {
                out.push((seg_start..i, "string"));
            }
            prev_non_ws_byte = Some(b'`');
            continue;
        }

        // Numeric literal
        if b.is_ascii_digit()
            || (b == b'.' && i + 1 < len && bytes[i + 1].is_ascii_digit())
        {
            let start = i;
            if b == b'0' && i + 1 < len && matches!(bytes[i + 1], b'x' | b'X' | b'b' | b'B' | b'o' | b'O')
            {
                i += 2;
                while i < len && (bytes[i].is_ascii_hexdigit() || bytes[i] == b'_') {
                    i += 1;
                }
            } else {
                while i < len && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                    i += 1;
                }
                if i < len && bytes[i] == b'.' && (i + 1 >= len || bytes[i + 1] != b'.') {
                    i += 1;
                    while i < len && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                        i += 1;
                    }
                }
                if i < len && matches!(bytes[i], b'e' | b'E') {
                    i += 1;
                    if i < len && matches!(bytes[i], b'+' | b'-') {
                        i += 1;
                    }
                    while i < len && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                        i += 1;
                    }
                }
            }
            out.push((start..i, "number"));
            prev_non_ws_byte = Some(b'0');
            continue;
        }

        // Identifier / keyword / function / type / property
        if is_ident_start(b) {
            let start = i;
            i += 1;
            while i < len && is_ident_continue(bytes[i]) {
                i += 1;
            }
            let word = &src[start..i];
            let mut look = i;
            while look < len && bytes[look].is_ascii_whitespace() {
                look += 1;
            }
            let next_byte = bytes.get(look).copied();
            let after_dot = prev_non_ws_byte == Some(b'.');

            let scope = if !after_dot && is_ts_keyword(word) {
                "keyword"
            } else if !after_dot && is_ts_boolean_or_const(word) {
                "boolean"
            } else if !after_dot && is_flow_special_var(word) {
                if next_byte == Some(b'(') {
                    "function"
                } else {
                    "variable.special"
                }
            } else if !after_dot && is_flow_type_or_global(word) {
                "type"
            } else if next_byte == Some(b'(') {
                "function"
            } else if after_dot
                || (next_byte == Some(b':')
                    && matches!(prev_non_ws_byte, Some(b'{') | Some(b',') | None))
            {
                "property"
            } else if word.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                && word.chars().any(|c| c.is_ascii_lowercase())
            {
                "type"
            } else {
                ""
            };

            if !scope.is_empty() {
                out.push((start..i, scope));
            }
            prev_non_ws_byte = Some(b'a');
            continue;
        }

        // Arrow operator `=>`
        if b == b'=' && i + 1 < len && bytes[i + 1] == b'>' {
            out.push((i..i + 2, "keyword"));
            i += 2;
            prev_non_ws_byte = Some(b'>');
            continue;
        }

        // Non-null assertion / logical / comparison operators highlighted subtly via attribute/keyword
        if matches!(b, b'!' | b'?' | b'=' | b'+' | b'-' | b'*' | b'/' | b'%' | b'<' | b'>' | b'&' | b'|')
        {
            let start = i;
            i += 1;
            while i < len
                && matches!(
                    bytes[i],
                    b'=' | b'&' | b'|' | b'?' | b'+' | b'-' | b'*' | b'>'
                )
                && i - start < 3
            {
                i += 1;
            }
            out.push((start..i, "attribute"));
            prev_non_ws_byte = Some(bytes[i - 1]);
            continue;
        }

        // Step over any single UTF-8 character (punctuation / brackets / non-ASCII)
        let ch_len = src[i..].chars().next().map_or(1, char::len_utf8);
        prev_non_ws_byte = Some(b);
        i += ch_len;
    }

    out
}

fn compute_brace_folds(src: &str) -> Vec<FoldRange> {
    let mut stack: Vec<(u8, usize)> = Vec::new();
    let mut folds: Vec<FoldRange> = Vec::new();
    let mut line = 0usize;
    let bytes = src.as_bytes();
    let mut i = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    let mut in_backtick = false;
    let mut in_line_comment = false;
    let mut in_block_comment = false;

    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\n' {
            line += 1;
            in_line_comment = false;
            in_single = false;
            in_double = false;
            i += 1;
            continue;
        }
        if in_line_comment {
            i += 1;
            continue;
        }
        if in_block_comment {
            if b == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                in_block_comment = false;
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if in_single || in_double || in_backtick {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if (in_single && b == b'\'') || (in_double && b == b'"') || (in_backtick && b == b'`')
            {
                in_single = false;
                in_double = false;
                in_backtick = false;
            }
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() {
            if bytes[i + 1] == b'/' {
                in_line_comment = true;
                i += 2;
                continue;
            }
            if bytes[i + 1] == b'*' {
                in_block_comment = true;
                i += 2;
                continue;
            }
        }
        match b {
            b'\'' => in_single = true,
            b'"' => in_double = true,
            b'`' => in_backtick = true,
            b'{' | b'[' => stack.push((b, line)),
            b'}' | b']' => {
                let open = if b == b'}' { b'{' } else { b'[' };
                if let Some(pos) = stack.iter().rposition(|(ch, _)| *ch == open) {
                    let (_, start_line) = stack.remove(pos);
                    if line > start_line {
                        folds.push(FoldRange::new(start_line, line));
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }

    folds.sort_by_key(|f| (f.start_line, f.end_line));
    folds
}

// ============================================================================
// 2. Flow / Psychoscript / Nucleation API Knowledge Base
// ============================================================================

#[derive(Clone, Copy)]
struct ApiEntry {
    name: &'static str,
    kind: CompletionItemKind,
    signature: &'static str,
    insert: &'static str,
    doc: &'static str,
}

// Flow API entries come directly from `flow_api_spec` (single source of truth).

const MATH_MEMBERS: &[ApiEntry] = &[
    ApiEntry { name: "floor", kind: CompletionItemKind::METHOD, signature: "Math.floor(x: number): number", insert: "floor(", doc: "Rounds down to the largest integer <= `x`." },
    ApiEntry { name: "ceil", kind: CompletionItemKind::METHOD, signature: "Math.ceil(x: number): number", insert: "ceil(", doc: "Rounds up to the smallest integer >= `x`." },
    ApiEntry { name: "round", kind: CompletionItemKind::METHOD, signature: "Math.round(x: number): number", insert: "round(", doc: "Rounds to nearest integer." },
    ApiEntry { name: "max", kind: CompletionItemKind::METHOD, signature: "Math.max(...values: number[]): number", insert: "max(", doc: "Returns the largest argument." },
    ApiEntry { name: "min", kind: CompletionItemKind::METHOD, signature: "Math.min(...values: number[]): number", insert: "min(", doc: "Returns the smallest argument." },
    ApiEntry { name: "abs", kind: CompletionItemKind::METHOD, signature: "Math.abs(x: number): number", insert: "abs(", doc: "Returns absolute value." },
    ApiEntry { name: "sqrt", kind: CompletionItemKind::METHOD, signature: "Math.sqrt(x: number): number", insert: "sqrt(", doc: "Returns square root." },
    ApiEntry { name: "sin", kind: CompletionItemKind::METHOD, signature: "Math.sin(x: number): number", insert: "sin(", doc: "Sine of angle in radians." },
    ApiEntry { name: "cos", kind: CompletionItemKind::METHOD, signature: "Math.cos(x: number): number", insert: "cos(", doc: "Cosine of angle in radians." },
    ApiEntry { name: "pow", kind: CompletionItemKind::METHOD, signature: "Math.pow(base: number, exp: number): number", insert: "pow(", doc: "Raises `base` to power `exp`." },
    ApiEntry { name: "PI", kind: CompletionItemKind::CONSTANT, signature: "Math.PI: number", insert: "PI", doc: "Ratio of a circle's circumference to its diameter (`3.14159...`)." },
];

const JS_BUILTIN_GLOBALS: &[ApiEntry] = &[
    ApiEntry { name: "Math", kind: CompletionItemKind::MODULE, signature: "Math", insert: "Math.", doc: "Standard JavaScript Math object." },
    ApiEntry { name: "const", kind: CompletionItemKind::KEYWORD, signature: "const name = value;", insert: "const ", doc: "Declares a block-scoped constant binding." },
    ApiEntry { name: "let", kind: CompletionItemKind::KEYWORD, signature: "let name = value;", insert: "let ", doc: "Declares a mutable block-scoped variable." },
    ApiEntry { name: "else", kind: CompletionItemKind::KEYWORD, signature: "else { ... }", insert: "else {\n  \n}", doc: "Alternative branch for an `if` statement." },
    ApiEntry { name: "while", kind: CompletionItemKind::KEYWORD, signature: "while (condition) { ... }", insert: "while (condition) {\n  \n}", doc: "While loop statement." },
];

/// Map a Flow port's type name to the canonical `input.<method>('<id>')` declaration line.
pub fn input_snippet_for_port(port: &PortHint) -> String {
    let method = match port.type_name.to_ascii_lowercase().as_str() {
        "number" | "integer" | "int" | "float" => "number",
        "string" | "text" | "color" => "string",
        "enum" | "choice" => "choice",
        "boolean" | "bool" => "boolean",
        "block" => "block",
        "palette" => "palette",
        "field" => "field",
        "schematic" | "build" => "schematic",
        "grid" | "heightmap" => "grid",
        "image" => "image",
        "vec3" => "vec3",
        "file" => "file",
        _ => "any",
    };
    let var_name: String = port
        .id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect();
    let var_name = if var_name.is_empty() || var_name.as_bytes()[0].is_ascii_digit() {
        format!("_{var_name}")
    } else {
        var_name
    };
    format!("const {var_name} = input.{method}('{}');", port.id)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InferredType {
    Field,
    Build,
    Grid,
    Material,
    Palette,
    Sim,
    BuildAnimation,
    Image,
    McfunctionBuilder,
}

impl InferredType {
    fn receiver_key(self) -> &'static str {
        match self {
            Self::Field => "Field#",
            Self::Build => "Build#",
            Self::Grid => "Grid#",
            Self::Material => "Material",
            Self::Palette => "Palette#",
            Self::Sim => "Sim#",
            Self::BuildAnimation => "BuildAnimation#",
            Self::Image => "Image#",
            Self::McfunctionBuilder => "McfunctionBuilder#",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Field => "Field",
            Self::Build => "Build",
            Self::Grid => "Grid",
            Self::Material => "Material",
            Self::Palette => "Palette",
            Self::Sim => "Sim",
            Self::BuildAnimation => "BuildAnimation",
            Self::Image => "Image",
            Self::McfunctionBuilder => "McfunctionBuilder",
        }
    }
}

/// Extract the API symbol under or immediately before the caret (e.g. `"Field.smoothUnion"`,
/// `"b.hollowBox"`, `"input.slider"`, `"Material"`), falling back to the enclosing call site
/// when the caret is inside a function call's arguments, so `F1` / `Cmd+K` jumps straight to it.
pub fn symbol_at_cursor(src: &str, offset: usize) -> Option<String> {
    if src.is_empty() {
        return None;
    }
    let bytes = src.as_bytes();
    let mut off = offset.min(src.len());
    while off > 0 && !src.is_char_boundary(off) {
        off -= 1;
    }

    let extract_at = |pos: usize| -> Option<String> {
        let mut p = pos.min(bytes.len());
        if p < bytes.len() && !is_ident_continue(bytes[p]) && p > 0 && is_ident_continue(bytes[p - 1]) {
            p -= 1;
        }
        if p >= bytes.len() || !is_ident_continue(bytes[p]) {
            return None;
        }
        let mut start = p;
        while start > 0 && is_ident_continue(bytes[start - 1]) {
            start -= 1;
        }
        let mut end = p;
        while end < bytes.len() && is_ident_continue(bytes[end]) {
            end += 1;
        }
        let word = &src[start..end];
        if word.is_empty() {
            return None;
        }
        let mut dot = start;
        while dot > 0 && bytes[dot - 1].is_ascii_whitespace() {
            dot -= 1;
        }
        if dot > 0 && bytes[dot - 1] == b'.' {
            let mut r_end = dot - 1;
            while r_end > 0 && matches!(bytes[r_end - 1], b'!' | b'?') {
                r_end -= 1;
            }
            let mut r_start = r_end;
            while r_start > 0 && is_ident_continue(bytes[r_start - 1]) {
                r_start -= 1;
            }
            if r_start < r_end {
                let recv = &src[r_start..r_end];
                let var_types = infer_local_var_types(src);
                if let Some(ty) = var_types.get(recv) {
                    return Some(format!("{}.{}", ty.receiver_key(), word));
                }
                return Some(format!("{recv}.{word}"));
            }
        }
        Some(word.to_owned())
    };

    // 1. Direct token under cursor if it resolves in `flow_api_spec`
    if let Some(direct) = extract_at(off)
        && flow_api_spec::find_for_symbol(&direct).is_some()
    {
        return Some(direct);
    }

    // 2. Fall back to the enclosing function call name (e.g. cursor inside `input.block('material', |)`)
    let mut depth = 0i32;
    let mut scan = off;
    while scan > 0 {
        scan -= 1;
        match bytes[scan] {
            b')' => depth += 1,
            b'(' => {
                if depth == 0 {
                    let mut fn_end = scan;
                    while fn_end > 0 && bytes[fn_end - 1].is_ascii_whitespace() {
                        fn_end -= 1;
                    }
                    if fn_end > 0
                        && let Some(call_sym) = extract_at(fn_end - 1)
                        && flow_api_spec::find_for_symbol(&call_sym).is_some()
                    {
                        return Some(call_sym);
                    }
                    break;
                }
                depth -= 1;
            }
            _ => {}
        }
    }

    extract_at(off)
}

#[derive(Clone, Debug)]
struct LocalDecl {
    name: String,
    kind: CompletionItemKind,
    detail: String,
    span: Range<usize>,
}

fn collect_local_decls(src: &str) -> Vec<LocalDecl> {
    let mut decls: Vec<LocalDecl> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let var_types = infer_local_var_types(src);

    let mut push_decl = |name: String, kind: CompletionItemKind, detail: String, span: Range<usize>| {
        if !name.is_empty() && seen.insert(name.clone()) {
            decls.push(LocalDecl {
                name,
                kind,
                detail,
                span,
            });
        }
    };

    let mut line_offset = 0usize;
    for raw_line in src.split_inclusive('\n') {
        let trimmed_start = raw_line.len() - raw_line.trim_start().len();
        let trimmed = raw_line.trim();
        let abs_trimmed = line_offset + trimmed_start;

        // `function foo(a, b)`
        if let Some(rest) = trimmed.strip_prefix("function ") {
            let fn_off = abs_trimmed + "function ".len();
            let ws = rest.len() - rest.trim_start().len();
            let rest_t = &rest[ws..];
            let name_len = rest_t
                .bytes()
                .take_while(|b| is_ident_continue(*b))
                .count();
            if name_len > 0 {
                let name = rest_t[..name_len].to_owned();
                let sig_end = rest_t.find('{').unwrap_or(rest_t.len());
                let sig = format!("function {}", rest_t[..sig_end].trim());
                push_decl(
                    name,
                    CompletionItemKind::FUNCTION,
                    sig,
                    (fn_off + ws)..(fn_off + ws + name_len),
                );
                // Extract parameter names inside `(...)`
                if let (Some(lp), Some(rp)) = (rest_t.find('('), rest_t.find(')'))
                    && lp < rp
                {
                    let params_str = &rest_t[lp + 1..rp];
                    let params_base = fn_off + ws + lp + 1;
                    let mut p_cursor = 0usize;
                    for part in params_str.split(',') {
                        let p_ws = part.len() - part.trim_start().len();
                        let p_clean = part[p_ws..].trim_start_matches("...");
                        let dot_shift = part[p_ws..].len() - p_clean.len();
                        let pname_len = p_clean
                            .bytes()
                            .take_while(|b| is_ident_continue(*b))
                            .count();
                        if pname_len > 0 {
                            let pname = p_clean[..pname_len].to_owned();
                            let start = params_base + p_cursor + p_ws + dot_shift;
                            push_decl(
                                pname,
                                CompletionItemKind::VARIABLE,
                                "parameter".to_owned(),
                                start..(start + pname_len),
                            );
                        }
                        p_cursor += part.len() + 1;
                    }
                }
            }
        } else if let Some((kw_len, rest)) = trimmed
            .strip_prefix("const ")
            .map(|r| (6, r))
            .or_else(|| trimmed.strip_prefix("let ").map(|r| (4, r)))
            .or_else(|| trimmed.strip_prefix("var ").map(|r| (4, r)))
        {
            let rest_off = abs_trimmed + kw_len;
            let ws = rest.len() - rest.trim_start().len();
            let rest_t = &rest[ws..];
            if rest_t.starts_with('{') {
                // Destructuring: `const { a, b: alias } = ...`
                if let Some(close) = rest_t.find('}') {
                    let inside = &rest_t[1..close];
                    let base = rest_off + ws + 1;
                    let mut cur = 0usize;
                    for part in inside.split(',') {
                        let p_ws = part.len() - part.trim_start().len();
                        let p_trim = &part[p_ws..];
                        let (ident_slice, extra_off) = if let Some((_, rhs)) = p_trim.split_once(':') {
                            let rhs_ws = rhs.len() - rhs.trim_start().len();
                            let colon_idx = p_trim.find(':').unwrap_or(0);
                            (&rhs[rhs_ws..], colon_idx + 1 + rhs_ws)
                        } else {
                            (p_trim, 0)
                        };
                        let id_len = ident_slice
                            .bytes()
                            .take_while(|b| is_ident_continue(*b))
                            .count();
                        if id_len > 0 {
                            let name = ident_slice[..id_len].to_owned();
                            let start = base + cur + p_ws + extra_off;
                            push_decl(
                                name,
                                CompletionItemKind::VARIABLE,
                                "local variable".to_owned(),
                                start..(start + id_len),
                            );
                        }
                        cur += part.len() + 1;
                    }
                }
            } else {
                let name_len = rest_t
                    .bytes()
                    .take_while(|b| is_ident_continue(*b))
                    .count();
                if name_len > 0 {
                    let name = rest_t[..name_len].to_owned();
                    let detail = match var_types.get(&name) {
                        Some(ty) => format!("const: {}", ty.label()),
                        None => "local variable".to_owned(),
                    };
                    push_decl(
                        name,
                        CompletionItemKind::VARIABLE,
                        detail,
                        (rest_off + ws)..(rest_off + ws + name_len),
                    );
                }
            }
        } else if let Some(rest) = trimmed.strip_prefix("for") {
            // `for (let i = 0; ...)` or `for (const item of items)`
            if let Some(lp) = rest.find('(') {
                let inside = &rest[lp + 1..];
                let ws = inside.len() - inside.trim_start().len();
                let inside_t = &inside[ws..];
                if let Some((kw_len, after_kw)) = inside_t
                    .strip_prefix("let ")
                    .map(|r| (4, r))
                    .or_else(|| inside_t.strip_prefix("const ").map(|r| (6, r)))
                    .or_else(|| inside_t.strip_prefix("var ").map(|r| (4, r)))
                {
                    let name_len = after_kw
                        .bytes()
                        .take_while(|b| is_ident_continue(*b))
                        .count();
                    if name_len > 0 {
                        let name = after_kw[..name_len].to_owned();
                        let start = abs_trimmed + 3 + lp + 1 + ws + kw_len;
                        push_decl(
                            name,
                            CompletionItemKind::VARIABLE,
                            "loop variable".to_owned(),
                            start..(start + name_len),
                        );
                    }
                }
            }
        }

        line_offset += raw_line.len();
    }

    decls
}

fn infer_local_var_types(src: &str) -> HashMap<String, InferredType> {
    let mut map = HashMap::new();
    for line in src.lines() {
        let trimmed = line.trim();
        let rest = trimmed
            .strip_prefix("const ")
            .or_else(|| trimmed.strip_prefix("let "))
            .or_else(|| trimmed.strip_prefix("var "));
        let Some(rest) = rest else { continue };
        let Some((lhs, rhs)) = rest.split_once('=') else {
            continue;
        };
        let var_name = lhs
            .trim()
            .split(':')
            .next()
            .unwrap_or("")
            .trim()
            .to_owned();
        if var_name.is_empty() || !var_name.bytes().all(is_ident_continue) {
            continue;
        }
        let rhs = rhs.trim();
        if rhs.starts_with("Field.")
            || rhs.starts_with("input.field(")
            || rhs.contains(".smoothUnion(")
            || rhs.contains(".union(")
            || rhs.contains(".subtract(")
            || rhs.contains(".intersect(")
            || rhs.contains(".shell(")
            || rhs.contains(".displace(")
        {
            map.insert(var_name, InferredType::Field);
        } else if rhs.starts_with("Build.")
            || rhs.starts_with("world.create(")
            || rhs.starts_with("input.build(")
            || rhs.starts_with("input.schematic(")
            || rhs.contains(".voxelize(")
            || rhs.contains(".toHeightmap(")
            || rhs.contains(".toBiomes(")
            || rhs.contains("Blocks.pixelArt(")
            || rhs.contains("Blocks.extrudeFootprints(")
            || rhs.contains(".bake(")
            || rhs.contains(".toBuild(")
        {
            map.insert(var_name, InferredType::Build);
        } else if rhs.starts_with("Grid.")
            || rhs.starts_with("input.grid(")
            || rhs.contains(".normalize(")
            || rhs.contains(".erode(")
            || rhs.contains(".terrace(")
        {
            map.insert(var_name, InferredType::Grid);
        } else if rhs.starts_with("Material.") {
            map.insert(var_name, InferredType::Material);
        } else if rhs.starts_with("Palette.") && !rhs.starts_with("Palette.gradient(") {
            map.insert(var_name, InferredType::Palette);
        } else if rhs.starts_with("Sim.") {
            map.insert(var_name, InferredType::Sim);
        } else if rhs.starts_with("BuildAnimation.") {
            map.insert(var_name, InferredType::BuildAnimation);
        } else if rhs.starts_with("Image.") || rhs.starts_with("Blocks.image(") || rhs.starts_with("input.image(") {
            map.insert(var_name, InferredType::Image);
        } else if rhs.starts_with("Mcfunction.builder(") {
            map.insert(var_name, InferredType::McfunctionBuilder);
        }
    }
    map
}

fn spec_completion_kind(kind: flow_api_spec::ApiEntryKind) -> CompletionItemKind {
    match kind {
        flow_api_spec::ApiEntryKind::Class => CompletionItemKind::CLASS,
        flow_api_spec::ApiEntryKind::Module => CompletionItemKind::MODULE,
        flow_api_spec::ApiEntryKind::StaticMethod | flow_api_spec::ApiEntryKind::Method => {
            CompletionItemKind::METHOD
        }
        flow_api_spec::ApiEntryKind::Property => CompletionItemKind::PROPERTY,
        flow_api_spec::ApiEntryKind::Constant => CompletionItemKind::CONSTANT,
        flow_api_spec::ApiEntryKind::Function | flow_api_spec::ApiEntryKind::InputHelper => {
            CompletionItemKind::FUNCTION
        }
        flow_api_spec::ApiEntryKind::Topic => CompletionItemKind::TEXT,
    }
}

fn spec_member_insert_text(spec: &flow_api_spec::ApiSpec) -> String {
    match spec.kind {
        flow_api_spec::ApiEntryKind::Property | flow_api_spec::ApiEntryKind::Constant => {
            spec.name.to_owned()
        }
        _ => {
            if spec.params.is_empty() {
                format!("{}()", spec.name)
            } else {
                format!("{}(", spec.name)
            }
        }
    }
}

fn spec_global_insert_text(spec: &flow_api_spec::ApiSpec) -> String {
    match spec.kind {
        flow_api_spec::ApiEntryKind::Function => format!("{}(", spec.name),
        flow_api_spec::ApiEntryKind::Class | flow_api_spec::ApiEntryKind::Module => {
            format!("{}.", spec.name)
        }
        _ => spec.name.to_owned(),
    }
}

fn spec_hover_markdown(spec: &flow_api_spec::ApiSpec) -> String {
    let mut md = format!("```ts\n{}\n```\n\n{}", spec.signature, spec.summary);
    if !spec.details.is_empty() {
        md.push_str("\n\n");
        md.push_str(spec.details);
    }
    if !spec.errors.is_empty() {
        md.push_str("\n\n**Note:** ");
        md.push_str(spec.errors);
    }
    md
}

fn enclosing_options_spec(before: &str) -> Option<&'static [flow_api_spec::OptionSpec]> {
    let bytes = before.as_bytes();
    let mut brace_depth = 0i32;
    let mut open_brace = None;
    for idx in (0..bytes.len()).rev() {
        match bytes[idx] {
            b'}' => brace_depth += 1,
            b'{' => {
                if brace_depth == 0 {
                    open_brace = Some(idx);
                    break;
                }
                brace_depth -= 1;
            }
            _ => {}
        }
    }
    let brace_idx = open_brace?;
    let lookback_start = brace_idx.saturating_sub(500);
    let prefix_ctx = &before[lookback_start..brace_idx];
    let trimmed_pre = prefix_ctx.trim_end();
    if trimmed_pre.ends_with("return")
        || trimmed_pre.ends_with("else")
        || trimmed_pre.ends_with("try")
        || trimmed_pre.ends_with(')')
    {
        return None;
    }
    let spec_id = if prefix_ctx.contains("oklabGradient(") {
        "Material.oklabGradient"
    } else if prefix_ctx.contains(".setContainer(") {
        "Build#.setContainer"
    } else if prefix_ctx.contains(".setChest(") {
        "Build#.setChest"
    } else if prefix_ctx.contains(".setBarrel(") {
        "Build#.setBarrel"
    } else if prefix_ctx.contains(".setHopper(") {
        "Build#.setHopper"
    } else if prefix_ctx.contains(".setShulker(") {
        "Build#.setShulker"
    } else if prefix_ctx.contains(".setDispenser(") {
        "Build#.setDispenser"
    } else if prefix_ctx.contains(".setDropper(") {
        "Build#.setDropper"
    } else if prefix_ctx.contains(".setFurnace(") {
        "Build#.setFurnace"
    } else if prefix_ctx.contains(".setBrewingStand(") {
        "Build#.setBrewingStand"
    } else if prefix_ctx.contains(".setContainerSignal(") {
        "Build#.setContainerSignal"
    } else if prefix_ctx.contains(".setLectern(") {
        "Build#.setLectern"
    } else if prefix_ctx.contains(".setSign(") {
        "Build#.setSign"
    } else if prefix_ctx.contains(".setItemFrame(") {
        "Build#.setItemFrame"
    } else if prefix_ctx.contains(".voxelize(") {
        "Field#.voxelize"
    } else if prefix_ctx.contains("Grid.fromField(") {
        "Grid.fromField"
    } else if prefix_ctx.contains(".toHeightmap(") {
        "Grid#.toHeightmap"
    } else if prefix_ctx.contains(".toBiomes(") {
        "Grid#.toBiomes"
    } else if prefix_ctx.contains("pixelArt(") {
        "Blocks.pixelArt"
    } else if prefix_ctx.contains("imageToSchematic(") {
        "Palette#.imageToSchematic"
    } else if prefix_ctx.contains("voxelizeModel(") {
        "Blocks.voxelizeModel"
    } else if prefix_ctx.contains("input.slider(") {
        "input.slider"
    } else if prefix_ctx.contains(".paste(") {
        "Build#.paste"
    } else if prefix_ctx.contains("Image.fromField(") {
        "Image.fromField"
    } else {
        return None;
    };
    flow_api_spec::find_by_id(spec_id).map(|s| s.options)
}

fn spec_receiver_key<'a>(
    receiver: &str,
    var_types: &HashMap<String, InferredType>,
) -> Option<&'static str> {
    match receiver {
        "input" => Some("input"),
        "Field" => Some("Field"),
        "Material" => Some("Material"),
        "Build" => Some("Build"),
        "Grid" => Some("Grid"),
        "Blocks" => Some("Blocks"),
        "Palette" => Some("Palette"),
        "Sim" => Some("Sim"),
        "BuildAnimation" => Some("BuildAnimation"),
        "Image" => Some("Image"),
        "Mcfunction" => Some("Mcfunction"),
        "Calculator" => Some("Calculator"),
        "Random" => Some("Random"),
        "Easing" => Some("Easing"),
        "Table" => Some("Table"),
        "Bytes" => Some("Bytes"),
        "Progress" => Some("Progress"),
        "Logger" | "console" => Some("Logger"),
        "Schemati" => Some("Schemati"),
        "world" => Some("world"),
        other => var_types.get(other).map(|ty| ty.receiver_key()),
    }
}

fn option_insert_text(opt: &flow_api_spec::OptionSpec) -> String {
    match opt.default {
        Some(def) if !def.is_empty() && def != "inferred" && def != "required" && def != "none" => {
            format!("{}: {}", opt.name, def)
        }
        _ => format!("{}: ", opt.name),
    }
}

// ============================================================================
// 3. Context-Aware LSP CompletionProvider + Inline Ghost Suggestions
// ============================================================================

struct FlowCompletionProvider {
    ctx: Arc<RwLock<EditorNodeContext>>,
}

impl CompletionProvider for FlowCompletionProvider {
    fn completions(
        &self,
        _text: &Rope,
        _offset: usize,
        _trigger: CompletionContext,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Task<Result<CompletionResponse>> {
        // Popup completions are owned by `crate::completion_popup::StudioCompletionState`
        // so Flow Studio renders block pictures and consumes Enter/Tab/ArrowUp/ArrowDown
        // cleanly in capture phase without `gpui-component`'s built-in menu propagating
        // events into browser `beforeinput`/`selectionchange` handlers.
        Task::ready(Ok(CompletionResponse::Array(Vec::new())))
    }

    fn inline_completion(
        &self,
        rope: &Rope,
        offset: usize,
        _trigger: InlineCompletionContext,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Task<Result<InlineCompletionResponse>> {
        let src = rope.to_string();
        let node_ctx = self.ctx.read().map(|g| g.clone()).unwrap_or_default();
        let ghost = compute_inline_ghost(&src, offset, &node_ctx);
        let items = ghost
            .into_iter()
            .map(|insert_text| InlineCompletionItem {
                insert_text,
                insert_text_format: None,
                filter_text: None,
                range: None,
                command: None,
            })
            .collect();
        Task::ready(Ok(InlineCompletionResponse::Array(items)))
    }

    fn inline_completion_debounce(&self) -> Duration {
        Duration::from_millis(220)
    }

    fn is_completion_trigger(&self, _offset: usize, _new_text: &str, _cx: &mut App) -> bool {
        // Inline ghost completions still schedule unconditionally; popup completion
        // triggering is handled directly by `FlowStudioView`.
        false
    }
}

/// Whether `ch` (the character just typed before the cursor) should auto-trigger the popup.
pub fn is_popup_trigger_char(ch: char) -> bool {
    ch == '.' || ch == '\'' || ch == '"' || ch == ':' || ch.is_ascii_alphanumeric() || ch == '_'
}

#[allow(clippy::too_many_arguments)]
fn make_completion_item(
    text: &Rope,
    replace_range: Range<usize>,
    label: String,
    insert_text: String,
    kind: CompletionItemKind,
    detail: Option<String>,
    doc: Option<String>,
    sort_prefix: &str,
) -> CompletionItem {
    let start = text.offset_to_position(replace_range.start);
    let end = text.offset_to_position(replace_range.end);
    CompletionItem {
        label: label.clone(),
        kind: Some(kind),
        detail,
        documentation: doc.map(|value| {
            Documentation::MarkupContent(MarkupContent {
                kind: MarkupKind::Markdown,
                value,
            })
        }),
        sort_text: Some(format!("{sort_prefix}_{label}")),
        insert_text_format: Some(InsertTextFormat::PLAIN_TEXT),
        text_edit: Some(CompletionTextEdit::Edit(TextEdit {
            range: lsp_types::Range::new(start, end),
            new_text: insert_text,
        })),
        ..Default::default()
    }
}

/// Pure function computing context-aware completion items (also unit-tested directly).
pub fn compute_completions(
    src: &str,
    rope: &Rope,
    offset: usize,
    node_ctx: &EditorNodeContext,
) -> Vec<CompletionItem> {
    compute_completions_with_mode(src, rope, offset, node_ctx, false)
}

/// Compute context-aware completions. When `explicit` is `true` (e.g. `Ctrl+Space`),
/// relaxes minimum typed-character thresholds so block lists and top-level symbols
/// open immediately on demand.
pub fn compute_completions_with_mode(
    src: &str,
    rope: &Rope,
    offset: usize,
    node_ctx: &EditorNodeContext,
    explicit: bool,
) -> Vec<CompletionItem> {
    let safe_offset = offset.min(src.len());
    if !src.is_char_boundary(safe_offset) {
        return Vec::new();
    }
    let before = &src[..safe_offset];
    let bytes = before.as_bytes();

    // Never pop suggestions inside `// ...` or `/* ... */` comments
    if is_inside_comment(before) {
        return Vec::new();
    }

    // Case A: Inside a string literal on the current line (e.g. `input.field('fi` or `'stone_`)
    let line_start = before.rfind('\n').map_or(0, |idx| idx + 1);
    let line_before = &before[line_start..];
    if let Some((quote_col, quote_ch)) = find_open_string_quote(line_before) {
        let str_start = line_start + quote_col + 1;
        let typed = &src[str_start..safe_offset];
        let before_quote = line_before[..quote_col].trim_end();

        // A1: Wired input port names inside `input.<fn>('...')`
        if before_quote.ends_with('(') {
            let call_part = before_quote.trim_end_matches('(').trim_end();
            if call_part.contains("input.") {
                let mut items = Vec::new();
                for port in &node_ctx.inputs {
                    if typed.is_empty()
                        || port.id.to_lowercase().contains(&typed.to_lowercase())
                        || port.label.to_lowercase().contains(&typed.to_lowercase())
                    {
                        items.push(make_completion_item(
                            rope,
                            str_start..safe_offset,
                            port.id.clone(),
                            port.id.clone(),
                            CompletionItemKind::FIELD,
                            Some(format!("input port ({})", port.type_name)),
                            Some(format!(
                                "Wired input port **`{}`** (`{}`) — {}",
                                port.id, port.type_name, port.label
                            )),
                            "0",
                        ));
                    }
                }
                if !items.is_empty() {
                    return items;
                }
            }
        }

        // A1b: Option enum values inside `{ family: '...', axis: '...' }`
        if before_quote.ends_with("family:") {
            let families = ["concrete", "terracotta", "wool", "stone", "wood", "glass", "copper", "prismarine"];
            let mut items = Vec::new();
            for (idx, fam) in families.iter().enumerate() {
                if typed.is_empty() || fam.contains(&typed.to_ascii_lowercase()) {
                    items.push(make_completion_item(
                        rope,
                        str_start..safe_offset,
                        (*fam).to_owned(),
                        (*fam).to_owned(),
                        CompletionItemKind::ENUM_MEMBER,
                        Some("Material block family".to_owned()),
                        Some(format!("Restricts Oklab gradient matching to **`{fam}`** blocks.")),
                        &format!("0{idx:02}"),
                    ));
                }
            }
            if !items.is_empty() {
                return items;
            }
        }
        if before_quote.ends_with("axis:") {
            let axes = [("y", "Vertical gradient (bottom -> top)"), ("x", "East-West gradient"), ("z", "North-South gradient")];
            return axes
                .iter()
                .enumerate()
                .filter(|(_, (ax, _))| typed.is_empty() || ax.starts_with(&typed.to_ascii_lowercase()))
                .map(|(idx, (ax, desc))| {
                    make_completion_item(
                        rope,
                        str_start..safe_offset,
                        (*ax).to_owned(),
                        (*ax).to_owned(),
                        CompletionItemKind::ENUM_MEMBER,
                        Some((*desc).to_owned()),
                        None,
                        &format!("0{idx}"),
                    )
                })
                .collect();
        }

        if before_quote.ends_with("facing:") {
            let dirs = [
                ("north", "Facing north (-Z)"),
                ("south", "Facing south (+Z)"),
                ("east", "Facing east (+X)"),
                ("west", "Facing west (-X)"),
                ("up", "Facing up (+Y)"),
                ("down", "Facing down (-Y)"),
            ];
            return dirs
                .iter()
                .enumerate()
                .filter(|(_, (d, _))| typed.is_empty() || d.starts_with(&typed.to_ascii_lowercase()))
                .map(|(idx, (d, desc))| {
                    make_completion_item(
                        rope,
                        str_start..safe_offset,
                        (*d).to_owned(),
                        (*d).to_owned(),
                        CompletionItemKind::ENUM_MEMBER,
                        Some((*desc).to_owned()),
                        None,
                        &format!("0{idx}"),
                    )
                })
                .collect();
        }
        if before_quote.ends_with("color:") {
            let colors = [
                "white", "orange", "magenta", "light_blue", "yellow", "lime", "pink", "gray",
                "light_gray", "cyan", "purple", "blue", "brown", "green", "red", "black",
            ];
            return colors
                .iter()
                .enumerate()
                .filter(|(_, c)| typed.is_empty() || c.contains(&typed.to_ascii_lowercase()))
                .map(|(idx, c)| {
                    make_completion_item(
                        rope,
                        str_start..safe_offset,
                        (*c).to_owned(),
                        (*c).to_owned(),
                        CompletionItemKind::ENUM_MEMBER,
                        Some("Minecraft dye color".to_owned()),
                        None,
                        &format!("0{idx:02}"),
                    )
                })
                .collect();
        }
        if before_quote.ends_with("wood:") {
            let woods = [
                "oak", "spruce", "birch", "jungle", "acacia", "dark_oak", "mangrove", "cherry",
                "bamboo", "crimson", "warped", "pale_oak",
            ];
            return woods
                .iter()
                .enumerate()
                .filter(|(_, w)| typed.is_empty() || w.contains(&typed.to_ascii_lowercase()))
                .map(|(idx, w)| {
                    make_completion_item(
                        rope,
                        str_start..safe_offset,
                        (*w).to_owned(),
                        (*w).to_owned(),
                        CompletionItemKind::ENUM_MEMBER,
                        Some("Sign wood species".to_owned()),
                        None,
                        &format!("0{idx:02}"),
                    )
                })
                .collect();
        }
        if before_quote.ends_with("kind:") {
            let kinds = [
                ("furnace", "Standard furnace"),
                ("blast_furnace", "Blast furnace (ores)"),
                ("smoker", "Smoker (food)"),
            ];
            return kinds
                .iter()
                .enumerate()
                .filter(|(_, (k, _))| typed.is_empty() || k.contains(&typed.to_ascii_lowercase()))
                .map(|(idx, (k, desc))| {
                    make_completion_item(
                        rope,
                        str_start..safe_offset,
                        (*k).to_owned(),
                        (*k).to_owned(),
                        CompletionItemKind::ENUM_MEMBER,
                        Some((*desc).to_owned()),
                        None,
                        &format!("0{idx}"),
                    )
                })
                .collect();
        }

        // A1c: Music disc completions inside `.setJukebox(...)`
        let stmt_lookback_start = str_start.saturating_sub(420);
        let stmt_ctx_raw = &src[stmt_lookback_start..str_start];
        let stmt_ctx = stmt_ctx_raw
            .rsplit(';')
            .next()
            .unwrap_or(stmt_ctx_raw);
        if stmt_ctx.contains(".setJukebox(") {
            let clean_q = typed
                .strip_prefix("minecraft:")
                .unwrap_or(typed)
                .strip_prefix("music_disc_")
                .unwrap_or(typed)
                .to_ascii_lowercase();
            let has_ns = typed.starts_with("minecraft:");
            let items: Vec<CompletionItem> = flow_editor_core::item_catalog::MUSIC_DISCS
                .iter()
                .enumerate()
                .filter(|(_, (short, full))| {
                    clean_q.is_empty() || short.contains(&clean_q) || full.contains(&clean_q)
                })
                .map(|(idx, (short, full))| {
                    let label = if has_ns { (*full).to_owned() } else { (*short).to_owned() };
                    let insert = label.clone();
                    let mut item = make_completion_item(
                        rope,
                        str_start..safe_offset,
                        label,
                        insert,
                        CompletionItemKind::VALUE,
                        Some(format!("Music disc ({short})")),
                        Some(format!("Minecraft music disc **`{full}`**")),
                        &format!("0{idx:02}"),
                    );
                    item.data = Some(serde_json::json!({ "itemId": full }));
                    item
                })
                .collect();
            if !items.is_empty() {
                return items;
            }
        }

        // A1d: Minecraft item IDs with item pictures inside container / item-frame contexts
        let looks_like_item_ctx = stmt_ctx.contains(".setChest(")
            || stmt_ctx.contains(".setBarrel(")
            || stmt_ctx.contains(".setHopper(")
            || stmt_ctx.contains(".setShulker(")
            || stmt_ctx.contains(".setDispenser(")
            || stmt_ctx.contains(".setDropper(")
            || stmt_ctx.contains(".setFurnace(")
            || stmt_ctx.contains(".setBrewingStand(")
            || stmt_ctx.contains(".setItemFrame(")
            || (stmt_ctx.contains(".setContainer(") && stmt_ctx.contains('['))
            || before_quote.ends_with("signalItem:")
            || before_quote.ends_with("ingredient:")
            || before_quote.ends_with("fuel:")
            || before_quote.ends_with("bottles:")
            || (before_quote.ends_with("id:") && stmt_ctx.contains("set"));

        if looks_like_item_ctx && (explicit || typed.len() >= 1 || typed.starts_with("minecraft:")) {
            let has_ns = typed.starts_with("minecraft:");
            let clean_q = typed.strip_prefix("minecraft:").unwrap_or(typed);
            let matches = flow_editor_core::item_catalog::search_items(
                flow_editor_core::item_catalog::ItemCategory::All,
                clean_q,
                32,
            );
            if !matches.is_empty() {
                return matches
                    .into_iter()
                    .enumerate()
                    .map(|(idx, entry)| {
                        let short = entry
                            .id
                            .strip_prefix("minecraft:")
                            .unwrap_or(&entry.id)
                            .to_owned();
                        let label = if has_ns { entry.id.clone() } else { short.clone() };
                        let insert = if has_ns { entry.id.clone() } else { short };
                        let mut item = make_completion_item(
                            rope,
                            str_start..safe_offset,
                            label,
                            insert,
                            CompletionItemKind::VALUE,
                            Some(format!("{} · max {}", entry.label, entry.max_stack)),
                            Some(format!(
                                "Minecraft item **`{}`** ({}, max stack {})",
                                entry.id, entry.label, entry.max_stack
                            )),
                            &format!("0{idx:02}"),
                        );
                        item.data = Some(serde_json::json!({ "itemId": entry.id }));
                        item
                    })
                    .collect();
            }
        }

        // A2: Minecraft block IDs from Blockpedia catalog when in block context or typing a block prefix
        let looks_like_block_ctx = before_quote.contains("block(")
            || before_quote.contains(".box(")
            || before_quote.contains(".walls(")
            || before_quote.contains(".fill(")
            || before_quote.contains(".line(")
            || before_quote.contains(".set(")
            || before_quote.contains(".set_block(")
            || before_quote.contains(".replace(")
            || before_quote.contains(".sphere(")
            || before_quote.contains(".cylinder(")
            || before_quote.contains("solid(")
            || before_quote.contains("checker(")
            || before_quote.contains("strata(")
            || before_quote.ends_with("surface:")
            || before_quote.ends_with("subsurface:")
            || before_quote.ends_with("deep:")
            || before_quote.ends_with("block:")
            || before_quote.ends_with("material:")
            || before_quote.ends_with('[')
            || before_quote.ends_with(',')
            || typed.starts_with("minecraft:");
        let _ = quote_ch;

        if looks_like_block_ctx
            && (explicit
                || typed.len() >= 2
                || typed.starts_with("minecraft:")
                || before_quote.contains("block(")
                || before_quote.ends_with("surface:")
                || before_quote.contains("solid("))
        {
            let has_ns = typed.starts_with("minecraft:");
            let clean_q = typed.strip_prefix("minecraft:").unwrap_or(typed);
            let matches = catalog().search(clean_q, None, None, 32);
            if !matches.is_empty() {
                return matches
                    .into_iter()
                    .enumerate()
                    .map(|(idx, blk)| {
                        let short = blk.id.strip_prefix("minecraft:").unwrap_or(blk.id).to_owned();
                        let label = if has_ns { blk.id.to_owned() } else { short.clone() };
                        let insert = if has_ns { blk.id.to_owned() } else { short };
                        let mut item = make_completion_item(
                            rope,
                            str_start..safe_offset,
                            label,
                            insert,
                            CompletionItemKind::VALUE,
                            Some(blk.display_name.to_owned()),
                            Some(format!("Minecraft block **`{}`** (`{}`)", blk.id, blk.display_name)),
                            &format!("1{idx:02}"),
                        );
                        item.data = Some(serde_json::json!({ "blockId": blk.id }));
                        item
                    })
                    .collect();
            }
        }
        return Vec::new();
    }

    // Find current partial identifier prefix immediately before cursor
    let mut word_start = safe_offset;
    while word_start > 0 && is_ident_continue(bytes[word_start - 1]) {
        word_start -= 1;
    }
    let prefix = &src[word_start..safe_offset];
    let prefix_lower = prefix.to_ascii_lowercase();

    // Case B: Member completion after `.` (including `field!.` or chained `Field.box(...).`)
    let mut dot_pos = word_start;
    while dot_pos > 0 && bytes[dot_pos - 1].is_ascii_whitespace() {
        dot_pos -= 1;
    }
    if dot_pos > 0 && bytes[dot_pos - 1] == b'.' {
        let mut recv_end = dot_pos - 1;
        // Skip optional `!` or `?` (`field!.voxelize`)
        while recv_end > 0 && matches!(bytes[recv_end - 1], b'!' | b'?') {
            recv_end -= 1;
        }
        let var_types = infer_local_var_types(src);

        // Chained call e.g. `Field.box(...).` or `Grid.fromField(...).`
        let chained_receiver: Option<&'static str> = if recv_end > 0 && bytes[recv_end - 1] == b')' {
            let line_slice = &src[line_start..recv_end];
            if line_slice.contains("Field.") || line_slice.contains("smoothUnion(") || line_slice.contains(".shell(") {
                Some("Field#")
            } else if line_slice.contains("Grid.")
                || line_slice.contains(".normalize(")
                || line_slice.contains(".erode(")
                || line_slice.contains(".terrace(")
            {
                Some("Grid#")
            } else if line_slice.contains("Build.create(")
                || line_slice.contains("Build.fromBytes(")
                || line_slice.contains(".voxelize(")
                || line_slice.contains(".toHeightmap(")
                || line_slice.contains(".toBiomes(")
            {
                Some("Build#")
            } else if line_slice.contains("Palette.") && !line_slice.contains("Palette.gradient(") {
                Some("Palette#")
            } else if line_slice.contains("Sim.from(") {
                Some("Sim#")
            } else if line_slice.contains("BuildAnimation.create(") {
                Some("BuildAnimation#")
            } else if line_slice.contains("Image.create(") || line_slice.contains("Image.blank(") {
                Some("Image#")
            } else if line_slice.contains("Mcfunction.builder(") {
                Some("McfunctionBuilder#")
            } else {
                None
            }
        } else {
            None
        };

        let mut recv_start = recv_end;
        while recv_start > 0 && is_ident_continue(bytes[recv_start - 1]) {
            recv_start -= 1;
        }
        let receiver = &src[recv_start..recv_end];

        if chained_receiver.is_none() && receiver == "Math" {
            return MATH_MEMBERS
                .iter()
                .filter(|e| {
                    prefix_lower.is_empty()
                        || e.name.to_ascii_lowercase().contains(&prefix_lower)
                })
                .map(|e| {
                    let rank = if e.name.to_ascii_lowercase().starts_with(&prefix_lower) { "0" } else { "1" };
                    make_completion_item(
                        rope,
                        word_start..safe_offset,
                        e.name.to_owned(),
                        e.insert.to_owned(),
                        e.kind,
                        Some(e.signature.to_owned()),
                        Some(format!("```ts\n{}\n```\n\n{}", e.signature, e.doc)),
                        rank,
                    )
                })
                .collect();
        }

        let recv_key = chained_receiver.or_else(|| spec_receiver_key(receiver, &var_types));
        if let Some(key) = recv_key {
            return flow_api_spec::members_for_receiver(key)
                .into_iter()
                .filter(|s| {
                    prefix_lower.is_empty()
                        || s.name.to_ascii_lowercase().contains(&prefix_lower)
                })
                .map(|s| {
                    let rank = if s.name.to_ascii_lowercase().starts_with(&prefix_lower) {
                        "0"
                    } else {
                        "1"
                    };
                    make_completion_item(
                        rope,
                        word_start..safe_offset,
                        s.name.to_owned(),
                        spec_member_insert_text(s),
                        spec_completion_kind(s.kind),
                        Some(s.signature.to_owned()),
                        Some(spec_hover_markdown(s)),
                        rank,
                    )
                })
                .collect();
        }
        return Vec::new();
    }

    // Case C: Top-level / identifier / option-object / snippet completion
    let line_indent: String = line_before
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect();

    // C0: Option-object properties inside `{ ... }` calls like `Material.oklabGradient(..., { | })`
    if let Some(opt_props) = enclosing_options_spec(before) {
        let mut opt_items = Vec::new();
        for (idx, prop) in opt_props.iter().enumerate() {
            if prefix_lower.is_empty() || prop.name.to_ascii_lowercase().contains(&prefix_lower) {
                let rank = if prop.name.to_ascii_lowercase().starts_with(&prefix_lower) {
                    format!("0{idx:02}")
                } else {
                    format!("1{idx:02}")
                };
                let def_note = prop
                    .default
                    .map(|d| format!(" (default: `{d}`)"))
                    .unwrap_or_default();
                opt_items.push(make_completion_item(
                    rope,
                    word_start..safe_offset,
                    prop.name.to_owned(),
                    option_insert_text(prop),
                    CompletionItemKind::PROPERTY,
                    Some(prop.type_str.to_owned()),
                    Some(format!(
                        "```ts\n{}: {}\n```\n\n{}{}",
                        prop.name, prop.type_str, prop.doc, def_note
                    )),
                    &rank,
                ));
            }
        }
        if !opt_items.is_empty() {
            return opt_items;
        }
    }

    if prefix.is_empty() && !explicit {
        return Vec::new();
    }
    // Never auto-pop symbol/snippet suggestions while typing a numeric literal (e.g. `1`, `42`).
    if !explicit
        && prefix
            .as_bytes()
            .first()
            .is_some_and(|b| b.is_ascii_digit())
    {
        return Vec::new();
    }

    let mut items = Vec::new();

    // C1: Local variables, helper functions, parameters, and loop bindings declared in script
    for decl in collect_local_decls(src) {
        if decl.name != prefix && decl.name.to_ascii_lowercase().contains(&prefix_lower) {
            let rank = if decl.name.to_ascii_lowercase().starts_with(&prefix_lower) {
                "0"
            } else {
                "2"
            };
            items.push(make_completion_item(
                rope,
                word_start..safe_offset,
                decl.name.clone(),
                decl.name,
                decl.kind,
                Some(decl.detail),
                None,
                rank,
            ));
        }
    }

    // C2: Output port names when inside a `return { ... }` object
    if line_before.contains("return") && line_before.contains('{') {
        for out_port in &node_ctx.outputs {
            if out_port.id.to_ascii_lowercase().contains(&prefix_lower) {
                items.push(make_completion_item(
                    rope,
                    word_start..safe_offset,
                    out_port.id.clone(),
                    out_port.id.clone(),
                    CompletionItemKind::PROPERTY,
                    Some(format!("output port ({})", out_port.type_name)),
                    Some(format!(
                        "Declared output port **`{}`** (`{}`)",
                        out_port.id, out_port.type_name
                    )),
                    "0",
                ));
            }
        }
    }

    // C2b: Smart `return` completion expanding declared output ports
    if "return".contains(&prefix_lower) {
        let insert_ret = if node_ctx.outputs.is_empty() {
            "return { };".to_owned()
        } else {
            let names: Vec<&str> = node_ctx.outputs.iter().map(|p| p.id.as_str()).collect();
            format!("return {{ {} }};", names.join(", "))
        };
        let rank = if "return".starts_with(&prefix_lower) { "0" } else { "2" };
        items.push(make_completion_item(
            rope,
            word_start..safe_offset,
            "return".to_owned(),
            insert_ret.clone(),
            CompletionItemKind::SNIPPET,
            Some(insert_ret.clone()),
            Some(format!("```ts\n{insert_ret}\n```\n\nReturns this node's named output port map.")),
            rank,
        ));
    }

    // C2c: Indentation-aware verified Flow & JS/TS snippets with real tab stops
    for snip in flow_editor_core::snippets::FLOW_SNIPPETS {
        if let Some(score) = flow_editor_core::snippets::match_snippet_score(snip, &prefix_lower) {
            let expanded =
                flow_editor_core::snippets::expand_snippet_template(snip.body, 0, &line_indent);
            let rank = match score {
                0 => "0",
                1 => "0b",
                2 => "1b",
                _ => "2",
            };
            let mut item = make_completion_item(
                rope,
                word_start..safe_offset,
                snip.label.to_owned(),
                expanded.text.clone(),
                CompletionItemKind::SNIPPET,
                Some(format!("[{}] {}", snip.category, snip.detail)),
                Some(format!("```ts\n{}\n```\n\n{}", expanded.text, snip.doc)),
                rank,
            );
            item.data = Some(serde_json::json!({ "snippetTrigger": snip.trigger }));
            items.push(item);
        }
    }

    // C3: Flow runtime globals (single source of truth from `flow_api_spec`) + JS/TS keywords
    for s in flow_api_spec::members_for_receiver("global") {
        if s.name.to_ascii_lowercase().contains(&prefix_lower) {
            let rank = if s.name.to_ascii_lowercase().starts_with(&prefix_lower) {
                "1"
            } else {
                "3"
            };
            items.push(make_completion_item(
                rope,
                word_start..safe_offset,
                s.name.to_owned(),
                spec_global_insert_text(s),
                spec_completion_kind(s.kind),
                Some(s.signature.to_owned()),
                Some(spec_hover_markdown(s)),
                rank,
            ));
        }
    }
    for e in JS_BUILTIN_GLOBALS {
        if e.name.to_ascii_lowercase().contains(&prefix_lower) {
            let rank = if e.name.to_ascii_lowercase().starts_with(&prefix_lower) {
                "1"
            } else {
                "3"
            };
            items.push(make_completion_item(
                rope,
                word_start..safe_offset,
                e.name.to_owned(),
                e.insert.to_owned(),
                e.kind,
                Some(e.signature.to_owned()),
                Some(format!("```ts\n{}\n```\n\n{}", e.signature, e.doc)),
                rank,
            ));
        }
    }

    items.sort_by(|a, b| {
        a.sort_text
            .as_deref()
            .unwrap_or(&a.label)
            .cmp(b.sort_text.as_deref().unwrap_or(&b.label))
    });
    items
}

fn is_inside_comment(before: &str) -> bool {
    let bytes = before.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut quote: Option<u8> = None;
    let mut in_line_comment = false;
    let mut in_block_comment = false;
    while i < len {
        let b = bytes[i];
        if in_line_comment {
            if b == b'\n' {
                in_line_comment = false;
            }
            i += 1;
            continue;
        }
        if in_block_comment {
            if b == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
                in_block_comment = false;
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < len {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < len {
            if bytes[i + 1] == b'/' {
                in_line_comment = true;
                i += 2;
                continue;
            }
            if bytes[i + 1] == b'*' {
                in_block_comment = true;
                i += 2;
                continue;
            }
        }
        if matches!(b, b'\'' | b'"' | b'`') {
            quote = Some(b);
        }
        i += 1;
    }
    in_line_comment || in_block_comment
}

fn find_open_string_quote(line: &str) -> Option<(usize, u8)> {
    let bytes = line.as_bytes();
    let mut quote: Option<(usize, u8)> = None;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some((_, q)) = quote {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
        } else if b == b'\'' || b == b'"' {
            quote = Some((i, b));
        } else if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            return None;
        }
        i += 1;
    }
    quote
}

fn compute_inline_ghost(src: &str, offset: usize, node_ctx: &EditorNodeContext) -> Option<String> {
    let safe = offset.min(src.len());
    if !src.is_char_boundary(safe) {
        return None;
    }
    // Only suggest ghost text at end-of-line
    let after = &src[safe..];
    if !after.is_empty() && !after.starts_with('\n') && !after.starts_with('\r') {
        return None;
    }
    let line_start = src[..safe].rfind('\n').map_or(0, |i| i + 1);
    let raw_line = &src[line_start..safe];
    let indent: String = raw_line
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect();
    let line = raw_line.trim_start();
    if line.len() < 2 {
        return None;
    }

    // Suggest full `return { out1, out2 };` when typing `return`
    if (line == "return" || line == "return ") && !node_ctx.outputs.is_empty() {
        let names: Vec<&str> = node_ctx.outputs.iter().map(|p| p.id.as_str()).collect();
        let lead = if line.ends_with(' ') { "" } else { " " };
        return Some(format!("{lead}{{ {} }};", names.join(", ")));
    }
    // Suggest next unused wired input declaration when typing `const `
    if line == "const "
        && let Some(port) = node_ctx.inputs.iter().find(|p| {
            !src.contains(&format!("'{}'", p.id)) && !src.contains(&format!("\"{}\"", p.id))
        })
        && let Some(rest) = input_snippet_for_port(port).strip_prefix("const ")
    {
        return Some(rest.to_owned());
    }
    // Full loop / branch ghost preview when typing `for` or `if`
    if line == "for" || line == "for " {
        let lead = if line.ends_with(' ') { "" } else { " " };
        return Some(format!("{lead}(let i = 0; i < count; i++) {{\n{indent}  \n{indent}}}"));
    }
    if line == "if" || line == "if " {
        let lead = if line.ends_with(' ') { "" } else { " " };
        return Some(format!("{lead}(condition) {{\n{indent}  \n{indent}}}"));
    }
    if line == "progress(" {
        return Some("0.5, 'Working...');".to_owned());
    }
    if line.ends_with("Material.oklabGradient(") {
        return Some("'#38bdf8', '#1e3a8a', { family: 'concrete', axis: 'y', dither: true });".to_owned());
    }
    if line.ends_with(".voxelize(") {
        return Some("mat, { name: 'Output' });".to_owned());
    }
    None
}

// ============================================================================
// 4. Hover Documentation Provider
// ============================================================================

struct FlowHoverProvider {
    ctx: Arc<RwLock<EditorNodeContext>>,
}

impl HoverProvider for FlowHoverProvider {
    fn hover(
        &self,
        text: &Rope,
        offset: usize,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Task<Result<Option<Hover>>> {
        let src = text.to_string();
        let node_ctx = self.ctx.read().map(|g| g.clone()).unwrap_or_default();
        let hover = compute_hover(&src, text, offset, &node_ctx);
        Task::ready(Ok(hover))
    }
}

/// Structured hover documentation card for synchronous custom hover tooltips.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HoverDocCard {
    /// Byte range of the hovered identifier token in the source buffer.
    pub range: Range<usize>,
    /// Short category / kind badge (e.g. `"Build"`, `"Input"`, `"Math"`, `"Local"`).
    pub badge: String,
    /// Monospace type/call signature.
    pub signature: String,
    /// Concise summary explanation.
    pub summary: String,
    /// Optional secondary detail or error note.
    pub detail: Option<String>,
}

/// Resolve structured hover documentation for the identifier at byte `offset` in `src`.
pub fn compute_hover_doc_card(
    src: &str,
    offset: usize,
    node_ctx: &EditorNodeContext,
) -> Option<HoverDocCard> {
    if offset >= src.len() || !src.is_char_boundary(offset) {
        return None;
    }
    let bytes = src.as_bytes();
    if !is_ident_continue(bytes[offset]) {
        return None;
    }
    let mut start = offset;
    while start > 0 && is_ident_continue(bytes[start - 1]) {
        start -= 1;
    }
    let mut end = offset;
    while end < bytes.len() && is_ident_continue(bytes[end]) {
        end += 1;
    }
    // Skip comments and string literals so prose words don't trigger unrelated API tooltips.
    if is_inside_comment(&src[..start]) {
        return None;
    }
    let line_start = src[..start].rfind('\n').map_or(0, |i| i + 1);
    if find_open_string_quote(&src[line_start..start]).is_some() {
        return None;
    }

    let word = &src[start..end];
    let range = start..end;

    // Check if preceded by `<receiver>.`
    let mut receiver: Option<&str> = None;
    let mut dot_pos = start;
    while dot_pos > 0 && bytes[dot_pos - 1].is_ascii_whitespace() {
        dot_pos -= 1;
    }
    if dot_pos > 0 && bytes[dot_pos - 1] == b'.' {
        let mut r_end = dot_pos - 1;
        while r_end > 0 && matches!(bytes[r_end - 1], b'!' | b'?') {
            r_end -= 1;
        }
        let mut r_start = r_end;
        while r_start > 0 && is_ident_continue(bytes[r_start - 1]) {
            r_start -= 1;
        }
        if r_start < r_end {
            receiver = Some(&src[r_start..r_end]);
        }
    }

    let card_from_spec = |s: &flow_api_spec::ApiSpec, range: Range<usize>| -> HoverDocCard {
        let detail = if !s.details.is_empty() {
            Some(s.details.to_owned())
        } else if !s.errors.is_empty() {
            Some(format!("Note: {}", s.errors))
        } else {
            None
        };
        HoverDocCard {
            range,
            badge: s.category.short_label().to_owned(),
            signature: s.signature.to_owned(),
            summary: s.summary.to_owned(),
            detail,
        }
    };

    if let Some(recv) = receiver {
        if recv == "Math" {
            MATH_MEMBERS
                .iter()
                .find(|e| e.name == word)
                .map(|e| HoverDocCard {
                    range,
                    badge: "Math".to_owned(),
                    signature: e.signature.to_owned(),
                    summary: e.doc.to_owned(),
                    detail: None,
                })
        } else {
            let var_types = infer_local_var_types(src);
            spec_receiver_key(recv, &var_types)
                .and_then(|key| {
                    flow_api_spec::members_for_receiver(key)
                        .into_iter()
                        .find(|s| s.name == word)
                })
                .or_else(|| {
                    flow_api_spec::API_SPECS
                        .iter()
                        .find(|s| s.receiver != "topic" && s.name == word)
                })
                .map(|s| card_from_spec(s, range))
        }
    } else if let Some(s) = flow_api_spec::API_SPECS
        .iter()
        .find(|s| s.receiver == "global" && s.name == word)
    {
        Some(card_from_spec(s, range))
    } else if let Some(e) = JS_BUILTIN_GLOBALS.iter().find(|e| e.name == word) {
        Some(HoverDocCard {
            range,
            badge: "JS".to_owned(),
            signature: e.signature.to_owned(),
            summary: e.doc.to_owned(),
            detail: None,
        })
    } else if let Some(port) = node_ctx.inputs.iter().find(|p| p.id == word) {
        Some(HoverDocCard {
            range,
            badge: "Input".to_owned(),
            signature: format!("input port {}: {}", port.id, port.type_name),
            summary: format!("Input field {} connected to this node.", port.label),
            detail: None,
        })
    } else if let Some(port) = node_ctx.outputs.iter().find(|p| p.id == word) {
        Some(HoverDocCard {
            range,
            badge: "Output".to_owned(),
            signature: format!("output port {}: {}", port.id, port.type_name),
            summary: format!("Output port {} emitted by this node.", port.label),
            detail: None,
        })
    } else {
        let var_types = infer_local_var_types(src);
        var_types
            .get(word)
            .map(|ty| {
                let name = ty.label();
                HoverDocCard {
                    range: range.clone(),
                    badge: name.to_owned(),
                    signature: format!("const {word}: {name}"),
                    summary: format!("Inferred native Nucleation {name} handle."),
                    detail: None,
                }
            })
            .or_else(|| {
                collect_local_decls(src)
                    .into_iter()
                    .find(|d| d.name == word)
                    .map(|d| HoverDocCard {
                        range,
                        badge: "Local".to_owned(),
                        signature: d.detail,
                        summary: "Local declaration in this script.".to_owned(),
                        detail: None,
                    })
            })
    }
}

/// Pure hover lookup (also unit-tested directly).
pub fn compute_hover(
    src: &str,
    rope: &Rope,
    offset: usize,
    node_ctx: &EditorNodeContext,
) -> Option<Hover> {
    let card = compute_hover_doc_card(src, offset, node_ctx)?;
    let mut markdown = format!("```ts\n{}\n```\n\n{}", card.signature, card.summary);
    if let Some(detail) = card.detail {
        markdown.push_str("\n\n");
        markdown.push_str(&detail);
    }
    let range = lsp_types::Range::new(
        rope.offset_to_position(card.range.start),
        rope.offset_to_position(card.range.end),
    );
    Some(Hover {
        contents: HoverContents::Markup(MarkupContent {
            kind: MarkupKind::Markdown,
            value: markdown,
        }),
        range: Some(range),
    })
}

// ============================================================================
// 4b. Go to Definition Provider (`Cmd+Click` / `F12`)
// ============================================================================

struct FlowDefinitionProvider;

impl DefinitionProvider for FlowDefinitionProvider {
    fn definitions(
        &self,
        text: &Rope,
        offset: usize,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Task<Result<Vec<LocationLink>>> {
        let src = text.to_string();
        Task::ready(Ok(compute_definition(&src, text, offset)))
    }
}

/// Resolve a symbol under `offset` to its local declaration inside `src`.
pub fn compute_definition(src: &str, rope: &Rope, offset: usize) -> Vec<LocationLink> {
    if offset >= src.len() || !src.is_char_boundary(offset) {
        return Vec::new();
    }
    let bytes = src.as_bytes();
    if !is_ident_continue(bytes[offset]) {
        return Vec::new();
    }
    let mut start = offset;
    while start > 0 && is_ident_continue(bytes[start - 1]) {
        start -= 1;
    }
    let mut end = offset;
    while end < bytes.len() && is_ident_continue(bytes[end]) {
        end += 1;
    }
    let word = &src[start..end];
    let Some(decl) = collect_local_decls(src).into_iter().find(|d| d.name == word) else {
        return Vec::new();
    };
    let Ok(uri) = "file:///flow-script.ts".parse::<Uri>() else {
        return Vec::new();
    };
    let target_range = lsp_types::Range::new(
        rope.offset_to_position(decl.span.start),
        rope.offset_to_position(decl.span.end),
    );
    let origin_range = lsp_types::Range::new(
        rope.offset_to_position(start),
        rope.offset_to_position(end),
    );
    vec![LocationLink {
        origin_selection_range: Some(origin_range),
        target_uri: uri,
        target_range,
        target_selection_range: target_range,
    }]
}

// ============================================================================
// 4c. Code Actions / Quick Fixes (`Cmd+.`)
// ============================================================================

struct FlowCodeActionProvider {
    ctx: Arc<RwLock<EditorNodeContext>>,
}

impl CodeActionProvider for FlowCodeActionProvider {
    fn id(&self) -> SharedString {
        "flow-code-actions".into()
    }

    fn code_actions(
        &self,
        state: Entity<EditorState>,
        range: Range<usize>,
        _window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<CodeAction>>> {
        let src = state.read(cx).value().to_string();
        let node_ctx = self.ctx.read().map(|g| g.clone()).unwrap_or_default();
        Task::ready(Ok(compute_code_actions(&src, range, &node_ctx)))
    }

    fn perform_code_action(
        &self,
        state: Entity<EditorState>,
        action: CodeAction,
        _push_to_history: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<()>> {
        let Some(data) = action.data.as_ref() else {
            return Task::ready(Ok(()));
        };
        let kind = data.get("kind").and_then(|v| v.as_str()).unwrap_or("");
        let src = state.read(cx).value().to_string();
        let node_ctx = self.ctx.read().map(|g| g.clone()).unwrap_or_default();

        let next_src: Option<String> = match kind {
            "format" => Some(format_flow_script(&src)),
            "insert_return" => {
                let names: Vec<&str> = node_ctx.outputs.iter().map(|p| p.id.as_str()).collect();
                let ret_line = format!("return {{ {} }};", names.join(", "));
                let sep = if src.is_empty() || src.ends_with('\n') { "" } else { "\n" };
                Some(format!("{src}{sep}{ret_line}\n"))
            }
            "insert_missing_inputs" => {
                let missing: Vec<String> = node_ctx
                    .inputs
                    .iter()
                    .filter(|p| {
                        !src.contains(&format!("'{}'", p.id))
                            && !src.contains(&format!("\"{}\"", p.id))
                    })
                    .map(input_snippet_for_port)
                    .collect();
                if missing.is_empty() {
                    None
                } else {
                    let prefix = missing.join("\n");
                    if src.trim().is_empty() {
                        Some(format!("{prefix}\n"))
                    } else {
                        Some(format!("{prefix}\n{src}"))
                    }
                }
            }
            "fix_port_typo" => {
                let start = data.get("start").and_then(|v| v.as_u64()).map(|n| n as usize);
                let end = data.get("end").and_then(|v| v.as_u64()).map(|n| n as usize);
                let replacement = data.get("replacement").and_then(|v| v.as_str());
                if let (Some(s), Some(e), Some(rep)) = (start, end, replacement)
                    && s <= e
                    && e <= src.len()
                    && src.is_char_boundary(s)
                    && src.is_char_boundary(e)
                {
                    let mut out = String::with_capacity(src.len() + rep.len());
                    out.push_str(&src[..s]);
                    out.push_str(rep);
                    out.push_str(&src[e..]);
                    Some(out)
                } else {
                    None
                }
            }
            "wrap_for" | "wrap_if" | "wrap_try" => {
                let start = data.get("start").and_then(|v| v.as_u64()).map(|n| n as usize);
                let end = data.get("end").and_then(|v| v.as_u64()).map(|n| n as usize);
                if let (Some(s), Some(e)) = (start, end)
                    && s < e
                    && e <= src.len()
                    && src.is_char_boundary(s)
                    && src.is_char_boundary(e)
                {
                    let line_start = src[..s].rfind('\n').map_or(0, |idx| idx + 1);
                    let indent: String = src[line_start..s]
                        .chars()
                        .take_while(|c| *c == ' ' || *c == '\t')
                        .collect();
                    let body = src[s..e]
                        .lines()
                        .map(|l| format!("{indent}  {}", l.trim_start()))
                        .collect::<Vec<_>>()
                        .join("\n");
                    let wrapped = match kind {
                        "wrap_for" => format!("for (let i = 0; i < count; i++) {{\n{body}\n{indent}}}"),
                        "wrap_if" => format!("if (condition) {{\n{body}\n{indent}}}"),
                        _ => format!("try {{\n{body}\n{indent}}} catch (err) {{\n{indent}  Logger.warn(String(err));\n{indent}}}"),
                    };
                    let mut out = String::with_capacity(src.len() + wrapped.len());
                    out.push_str(&src[..s]);
                    out.push_str(&wrapped);
                    out.push_str(&src[e..]);
                    Some(out)
                } else {
                    None
                }
            }
            _ => None,
        };

        if let Some(updated) = next_src {
            state.update(cx, |editor, cx| {
                editor.replace_all(updated, window, cx);
            });
        }
        Task::ready(Ok(()))
    }
}

/// Pure Quick Fix / Code Action generator (also unit-tested directly).
pub fn compute_code_actions(
    src: &str,
    range: Range<usize>,
    node_ctx: &EditorNodeContext,
) -> Vec<CodeAction> {
    let mut actions = Vec::new();

    // 1. Typo fix for an unknown `input.*('...')` port near the cursor
    for call in find_input_port_calls(src) {
        let known = node_ctx.inputs.iter().any(|p| p.id == call.port_name);
        if !known
            && call.span.start.saturating_sub(8) <= range.end
            && range.start <= call.span.end + 8
            && let Some(best) = closest_port_name(&call.port_name, &node_ctx.inputs)
        {
            actions.push(CodeAction {
                title: format!("Replace '{}' with wired input '{best}'", call.port_name),
                kind: Some(CodeActionKind::QUICKFIX),
                is_preferred: Some(true),
                data: Some(serde_json::json!({
                    "kind": "fix_port_typo",
                    "start": call.span.start,
                    "end": call.span.end,
                    "replacement": best,
                })),
                ..Default::default()
            });
        }
    }

    // 2. Missing `return { ... };` statement when node has declared outputs
    if !node_ctx.outputs.is_empty() && !src.contains("return") {
        let names: Vec<&str> = node_ctx.outputs.iter().map(|p| p.id.as_str()).collect();
        actions.push(CodeAction {
            title: format!("Insert `return {{ {} }};`", names.join(", ")),
            kind: Some(CodeActionKind::QUICKFIX),
            is_preferred: Some(true),
            data: Some(serde_json::json!({ "kind": "insert_return" })),
            ..Default::default()
        });
    }

    // 3. Insert missing wired input declarations
    let missing_count = node_ctx
        .inputs
        .iter()
        .filter(|p| {
            !src.contains(&format!("'{}'", p.id)) && !src.contains(&format!("\"{}\"", p.id))
        })
        .count();
    if missing_count > 0 {
        actions.push(CodeAction {
            title: if missing_count == 1 {
                "Insert missing wired input declaration".to_owned()
            } else {
                format!("Insert {missing_count} missing wired input declarations")
            },
            kind: Some(CodeActionKind::QUICKFIX),
            data: Some(serde_json::json!({ "kind": "insert_missing_inputs" })),
            ..Default::default()
        });
    }

    // 4. Wrap non-empty selection in `for`, `if`, or `try / catch`
    if range.start < range.end && range.end <= src.len() {
        actions.push(CodeAction {
            title: "Wrap selection in `for` loop".to_owned(),
            kind: Some(CodeActionKind::REFACTOR),
            data: Some(serde_json::json!({ "kind": "wrap_for", "start": range.start, "end": range.end })),
            ..Default::default()
        });
        actions.push(CodeAction {
            title: "Wrap selection in `if` block".to_owned(),
            kind: Some(CodeActionKind::REFACTOR),
            data: Some(serde_json::json!({ "kind": "wrap_if", "start": range.start, "end": range.end })),
            ..Default::default()
        });
        actions.push(CodeAction {
            title: "Wrap selection in `try / catch`".to_owned(),
            kind: Some(CodeActionKind::REFACTOR),
            data: Some(serde_json::json!({ "kind": "wrap_try", "start": range.start, "end": range.end })),
            ..Default::default()
        });
    }

    // 5. Format document
    if !src.trim().is_empty() {
        let formatted = format_flow_script(src);
        if formatted != src {
            actions.push(CodeAction {
                title: "Format script".to_owned(),
                kind: Some(CodeActionKind::SOURCE),
                data: Some(serde_json::json!({ "kind": "format" })),
                ..Default::default()
            });
        }
    }

    actions
}

// ============================================================================
// 4d. Pure-Rust Auto-Formatter & `Cmd+/` Comment Toggle
// ============================================================================

/// Split `inner` on top-level commas, respecting quotes, block comments, and nested `()`, `[]`, `{}`.
fn split_top_level_commas(inner: &str) -> Vec<String> {
    let bytes = inner.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut depth = 0i32;
    let mut quote: Option<u8> = None;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        match b {
            b'\'' | b'"' | b'`' => quote = Some(b),
            b'{' | b'[' | b'(' => depth += 1,
            b'}' | b']' | b')' => depth -= 1,
            b',' if depth == 0 => {
                let item = inner[start..i].trim();
                if !item.is_empty() {
                    parts.push(item.to_owned());
                }
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    let tail = inner[start..].trim();
    if !tail.is_empty() {
        parts.push(tail.to_owned());
    }
    parts
}

/// True if `inner` contains a top-level `;` outside strings/comments (meaning it's a TS type
/// body or statement block rather than a comma-separated JS object literal).
fn has_top_level_semicolon(inner: &str) -> bool {
    let bytes = inner.as_bytes();
    let mut depth = 0i32;
    let mut quote: Option<u8> = None;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        match b {
            b'\'' | b'"' | b'`' => quote = Some(b),
            b'{' | b'[' | b'(' => depth += 1,
            b'}' | b']' | b')' => depth -= 1,
            b';' if depth == 0 => return true,
            _ => {}
        }
        i += 1;
    }
    false
}

/// True when `entries` are all short numeric/scalar tokens (e.g. bounds `[0, 0, 0, 12, 4, 12]`),
/// which should stay compact on one line instead of exploding vertically.
fn is_numeric_tuple(entries: &[String]) -> bool {
    !entries.is_empty()
        && entries.iter().all(|e| {
            let t = e.trim().trim_start_matches('-').trim_start_matches('+');
            !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        })
}

/// True if `suffix` after a closing `}` / `]` is purely closing delimiters, `;`, `,`, or a trailing comment.
fn is_clean_closing_suffix(suffix: &str) -> bool {
    let s = suffix.trim();
    let code_part = match s.find("//") {
        Some(pos) => s[..pos].trim(),
        None => s,
    };
    code_part
        .bytes()
        .all(|b| matches!(b, b'}' | b']' | b')' | b';' | b',' | b' '))
}

/// Find a single-line `{ ... }` object literal or `[ ... ]` array literal that should be
/// broken across multiple lines (Prettier-style) and return expanded lines.
fn expand_line_literals(line: &str, max_width: usize) -> Vec<String> {
    let trimmed = line.trim();
    // Never touch comment lines
    if trimmed.starts_with("//") || trimmed.starts_with("/*") || trimmed.starts_with('*') {
        return vec![trimmed.to_owned()];
    }

    // Scan for candidate balanced `{ ... }` or `[ ... ]` literals outside strings & comments.
    let bytes = trimmed.as_bytes();
    let mut i = 0usize;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() {
            if bytes[i + 1] == b'/' {
                break;
            }
            if bytes[i + 1] == b'*' {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
                continue;
            }
        }
        if matches!(b, b'\'' | b'"' | b'`') {
            quote = Some(b);
            i += 1;
            continue;
        }

        if b == b'{' || b == b'[' {
            // For `{`, verify it is an object literal (NOT an arrow function block `=> { ... }`,
            // NOT a TypeScript `type Foo = { ...; }` body, and NOT a statement block).
            let is_object_literal = if b == b'{' {
                let before = trimmed[..i].trim_end();
                let is_ts_type_decl = before.starts_with("type ")
                    || before.starts_with("interface ")
                    || before.starts_with("export type ")
                    || before.starts_with("export interface ");
                !is_ts_type_decl
                    && (before.is_empty()
                        || before.ends_with('(')
                        || before.ends_with(',')
                        || before.ends_with(':')
                        || before.ends_with('=')
                        || before.ends_with('[')
                        || before.ends_with("return"))
                    && !before.ends_with("=>")
            } else {
                true
            };
            if !is_object_literal {
                i += 1;
                continue;
            }

            // Find matching closing `}` or `]` on this same line.
            let close_b = if b == b'{' { b'}' } else { b']' };
            let mut depth = 1i32;
            let mut j = i + 1;
            let mut inner_quote: Option<u8> = None;
            let mut close_idx = None;
            while j < bytes.len() {
                let c = bytes[j];
                if let Some(q) = inner_quote {
                    if c == b'\\' && j + 1 < bytes.len() {
                        j += 2;
                        continue;
                    }
                    if c == q {
                        inner_quote = None;
                    }
                    j += 1;
                    continue;
                }
                if c == b'/' && j + 1 < bytes.len() {
                    if bytes[j + 1] == b'/' {
                        break;
                    }
                    if bytes[j + 1] == b'*' {
                        j += 2;
                        while j + 1 < bytes.len() && !(bytes[j] == b'*' && bytes[j + 1] == b'/') {
                            j += 1;
                        }
                        j = (j + 2).min(bytes.len());
                        continue;
                    }
                }
                if matches!(c, b'\'' | b'"' | b'`') {
                    inner_quote = Some(c);
                } else if c == b {
                    depth += 1;
                } else if c == close_b {
                    depth -= 1;
                    if depth == 0 {
                        close_idx = Some(j);
                        break;
                    }
                }
                j += 1;
            }

            if let Some(end_idx) = close_idx {
                let inner = trimmed[i + 1..end_idx].trim();
                let suffix = trimmed[end_idx..].trim_start();
                if has_top_level_semicolon(inner) || !is_clean_closing_suffix(suffix) {
                    i = end_idx + 1;
                    continue;
                }
                let entries = split_top_level_commas(inner);
                let has_nested_obj = inner.contains('{');
                let should_expand = if b == b'{' {
                    entries.len() >= 2 && (trimmed.len() > max_width || has_nested_obj)
                } else {
                    entries.len() >= 4
                        && trimmed.len() > max_width
                        && !is_numeric_tuple(&entries)
                };

                if should_expand {
                    let prefix = trimmed[..=i].trim_end().to_owned();
                    let suffix_owned = suffix.to_owned();
                    let mut out = vec![prefix];
                    for entry in entries {
                        let entry_with_comma = if entry.ends_with(',') {
                            entry
                        } else {
                            format!("{entry},")
                        };
                        // Recursively expand any nested long object inside this entry
                        out.extend(expand_line_literals(&entry_with_comma, max_width));
                    }
                    out.push(suffix_owned);
                    return out;
                }
            }
        }
        i += 1;
    }

    vec![trimmed.to_owned()]
}

/// Parse a Flow TypeScript/JavaScript script with Oxc using the same async wrapper used by
/// diagnostics and return the first syntax error `(message, 1-based line)` if invalid.
fn first_ts_syntax_error(src: &str) -> Option<(String, usize)> {
    if src.trim().is_empty() {
        return None;
    }
    const WRAP_HEADER: &str = "async function __flow__() {\n";
    const WRAP_FOOTER: &str = "\n}\n";
    let mut wrapped = String::with_capacity(WRAP_HEADER.len() + src.len() + WRAP_FOOTER.len());
    wrapped.push_str(WRAP_HEADER);
    wrapped.push_str(src);
    wrapped.push_str(WRAP_FOOTER);

    let allocator = oxc_allocator::Allocator::default();
    let source_type = oxc_span::SourceType::ts();
    let ret = oxc_parser::Parser::new(&allocator, &wrapped, source_type).parse();
    let err = ret.diagnostics.first()?;
    let raw_start = err
        .labels
        .first()
        .map(|l| l.offset() as usize)
        .unwrap_or(WRAP_HEADER.len());
    let off = raw_start.saturating_sub(WRAP_HEADER.len()).min(src.len());
    let line = src[..off].bytes().filter(|&b| b == b'\n').count() + 1;
    Some((err.message.to_string(), line))
}

/// Safe, syntax-validated Flow TypeScript formatter.
///
/// - Refuses to modify syntactically invalid / half-typed code, returning a clear `Err(reason)`
///   explaining the syntax error and line number so code is never damaged or lost.
/// - Re-parses the formatted output with Oxc before returning to guarantee formatting never
///   introduces a syntax error.
pub fn try_format_flow_script(src: &str) -> Result<String, String> {
    if let Some((msg, line)) = first_ts_syntax_error(src) {
        return Err(format!("Cannot format: {msg} (Ln {line})"));
    }
    let formatted = format_flow_script_inner(src);
    if let Some((msg, line)) = first_ts_syntax_error(&formatted) {
        return Err(format!(
            "Formatter left code unchanged (safety check: {msg} at Ln {line})"
        ));
    }
    Ok(formatted)
}

/// Pure-Rust indentation & structure formatter for TypeScript / Psychoscript node scripts.
///
/// Returns the original source unchanged if it has syntax errors or fails post-format validation.
pub fn format_flow_script(src: &str) -> String {
    try_format_flow_script(src).unwrap_or_else(|_| src.to_owned())
}

fn format_flow_script_inner(src: &str) -> String {
    let normalized = src.replace("\r\n", "\n").replace('\r', "\n");

    // Pass 1: expand long single-line object/array literals while preserving template literals
    // and block comments verbatim.
    let mut expanded_lines: Vec<String> = Vec::new();
    let mut pass1_block_comment = false;
    let mut pass1_template = false;
    for raw_line in normalized.split('\n') {
        if pass1_template {
            expanded_lines.push(raw_line.to_owned());
            let mut escaped = false;
            for b in raw_line.bytes() {
                if escaped {
                    escaped = false;
                    continue;
                }
                if b == b'\\' {
                    escaped = true;
                } else if b == b'`' {
                    pass1_template = false;
                }
            }
            continue;
        }
        let trimmed = raw_line.trim();
        if pass1_block_comment {
            expanded_lines.push(raw_line.to_owned());
            if trimmed.contains("*/") {
                pass1_block_comment = false;
            }
            continue;
        }
        if trimmed.is_empty() {
            expanded_lines.push(String::new());
            continue;
        }
        // Check if this line opens an unclosed template literal or block comment
        let mut opens_unclosed_special = false;
        let bytes = trimmed.as_bytes();
        let mut idx = 0usize;
        let mut q: Option<u8> = None;
        while idx < bytes.len() {
            let b = bytes[idx];
            if let Some(qc) = q {
                if b == b'\\' && idx + 1 < bytes.len() {
                    idx += 2;
                    continue;
                }
                if b == qc {
                    q = None;
                }
                idx += 1;
                continue;
            }
            if b == b'/' && idx + 1 < bytes.len() {
                if bytes[idx + 1] == b'/' {
                    break;
                }
                if bytes[idx + 1] == b'*' {
                    if !trimmed[idx + 2..].contains("*/") {
                        pass1_block_comment = true;
                        opens_unclosed_special = true;
                    }
                    break;
                }
            }
            if b == b'`' {
                let mut k = idx + 1;
                let mut closed = false;
                while k < bytes.len() {
                    if bytes[k] == b'\\' {
                        k += 2;
                        continue;
                    }
                    if bytes[k] == b'`' {
                        closed = true;
                        idx = k + 1;
                        break;
                    }
                    k += 1;
                }
                if !closed {
                    pass1_template = true;
                    opens_unclosed_special = true;
                    break;
                }
                continue;
            }
            if matches!(b, b'\'' | b'"') {
                q = Some(b);
            }
            idx += 1;
        }

        if opens_unclosed_special {
            expanded_lines.push(raw_line.to_owned());
        } else {
            expanded_lines.extend(expand_line_literals(trimmed, 76));
        }
    }

    // Pass 2: compute clean 2-space Prettier-style bracket indentation (each line adds at most
    // one indent level even when opening `(` and `{` together like `fn(a, {`) and collapse
    // excess blank lines.
    let mut out_lines: Vec<String> = Vec::new();
    let mut indent_stack: Vec<(u8, i32)> = Vec::new();
    let mut indent_level: i32 = 0;
    let mut in_block_comment = false;
    let mut in_template_str = false;
    let mut prev_blank = false;

    for raw_line in &expanded_lines {
        if in_template_str {
            out_lines.push(raw_line.trim_end().to_owned());
            let mut escaped = false;
            for b in raw_line.bytes() {
                if escaped {
                    escaped = false;
                    continue;
                }
                if b == b'\\' {
                    escaped = true;
                } else if b == b'`' {
                    in_template_str = false;
                }
            }
            prev_blank = false;
            continue;
        }

        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            if !prev_blank && !out_lines.is_empty() {
                out_lines.push(String::new());
                prev_blank = true;
            }
            continue;
        }
        prev_blank = false;

        // Pop leading closing delimiters (`}`, `]`, `)`) before computing this line's indent.
        let mut leading_close_count = 0usize;
        if !in_block_comment {
            for b in trimmed.bytes() {
                if matches!(b, b'}' | b']' | b')') {
                    leading_close_count += 1;
                    if let Some((_, added)) = indent_stack.pop() {
                        indent_level = (indent_level - added).max(0);
                    }
                } else {
                    break;
                }
            }
        }
        let is_switch_default = trimmed
            .strip_prefix("default:")
            .is_some_and(|rest| {
                let r = rest.trim();
                r.is_empty() || r.starts_with("//") || r.starts_with("/*") || r.starts_with('{')
            });
        let is_case_label = !in_block_comment
            && (trimmed.starts_with("case ") || is_switch_default);
        let is_chain_continuation = !in_block_comment
            && trimmed.starts_with('.')
            && !trimmed.starts_with("...");
        let line_indent = (indent_level - i32::from(is_case_label)
            + i32::from(is_chain_continuation))
        .max(0);

        let prefix = "  ".repeat(line_indent as usize);
        if in_block_comment {
            if trimmed.starts_with('*') {
                out_lines.push(format!("{prefix} {trimmed}"));
            } else {
                out_lines.push(format!("{prefix}{trimmed}"));
            }
        } else {
            out_lines.push(format!("{prefix}{trimmed}"));
        }

        // Scan the rest of the line (after leading closes) for brackets outside strings/comments.
        let bytes = trimmed.as_bytes();
        let mut i = leading_close_count;
        let mut quote: Option<u8> = None;
        let line_stack_base = indent_stack.len();
        let mut line_added_indent = false;

        while i < bytes.len() {
            let b = bytes[i];
            if in_block_comment {
                if b == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                    in_block_comment = false;
                    i += 2;
                } else {
                    i += 1;
                }
                continue;
            }
            if let Some(q) = quote {
                if b == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                    continue;
                }
                if b == q {
                    quote = None;
                }
                i += 1;
                continue;
            }
            if b == b'/' && i + 1 < bytes.len() {
                if bytes[i + 1] == b'/' {
                    break;
                }
                if bytes[i + 1] == b'*' {
                    in_block_comment = true;
                    i += 2;
                    continue;
                }
            }
            match b {
                b'\'' | b'"' => quote = Some(b),
                b'`' => {
                    let mut j = i + 1;
                    let mut closed = false;
                    while j < bytes.len() {
                        if bytes[j] == b'\\' {
                            j += 2;
                            continue;
                        }
                        if bytes[j] == b'`' {
                            closed = true;
                            i = j + 1;
                            break;
                        }
                        j += 1;
                    }
                    if !closed {
                        in_template_str = true;
                        break;
                    }
                    continue;
                }
                b'{' | b'[' | b'(' => {
                    let add = if !line_added_indent {
                        line_added_indent = true;
                        1
                    } else {
                        0
                    };
                    indent_stack.push((b, add));
                    indent_level += add;
                }
                b'}' | b']' | b')' => {
                    if let Some((_, added)) = indent_stack.pop() {
                        indent_level = (indent_level - added).max(0);
                        // If a same-line open+close pair consumed `line_added_indent`, allow a later
                        // opener on the same line (e.g. `if (cond) {`) to add the line's 1 level.
                        if added > 0 && indent_stack.len() <= line_stack_base {
                            line_added_indent = false;
                        }
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }

    while out_lines.last().is_some_and(|l| l.is_empty()) {
        out_lines.pop();
    }
    let mut result = out_lines.join("\n");
    if src.ends_with('\n') && !result.is_empty() {
        result.push('\n');
    }
    result
}

/// Toggle `// ` line comments on every line intersecting `selection` (`Cmd+/`).
///
/// Returns `(updated_source, new_cursor_offset)`.
pub fn toggle_line_comments(src: &str, selection: Range<usize>) -> (String, usize) {
    let safe_start = selection.start.min(src.len());
    let safe_end = selection.end.min(src.len()).max(safe_start);
    let block_start = src[..safe_start].rfind('\n').map_or(0, |i| i + 1);
    let effective_end = if safe_end > safe_start && src.as_bytes().get(safe_end - 1) == Some(&b'\n') {
        safe_end - 1
    } else {
        safe_end
    };
    let block_end = src[effective_end..]
        .find('\n')
        .map_or(src.len(), |rel| effective_end + rel);

    let slice = &src[block_start..block_end];
    let lines: Vec<&str> = slice.split('\n').collect();
    let non_empty: Vec<&&str> = lines.iter().filter(|l| !l.trim().is_empty()).collect();
    let all_commented = !non_empty.is_empty()
        && non_empty
            .iter()
            .all(|l| l.trim_start().starts_with("//"));

    let min_indent = non_empty
        .iter()
        .map(|l| l.len() - l.trim_start().len())
        .min()
        .unwrap_or(0);

    let toggled: Vec<String> = lines
        .into_iter()
        .map(|line| {
            if line.trim().is_empty() {
                line.to_owned()
            } else if all_commented {
                let ws = line.len() - line.trim_start().len();
                let rest = &line[ws..];
                let stripped = rest
                    .strip_prefix("// ")
                    .or_else(|| rest.strip_prefix("//"))
                    .unwrap_or(rest);
                format!("{}{}", &line[..ws], stripped)
            } else {
                let split_at = min_indent.min(line.len());
                format!("{}// {}", &line[..split_at], &line[split_at..])
            }
        })
        .collect();

    let replaced = toggled.join("\n");
    let delta = replaced.len() as isize - slice.len() as isize;
    let new_cursor = (safe_end as isize + delta).clamp(0, (src.len() as isize + delta).max(0)) as usize;

    let mut out = String::with_capacity((src.len() as isize + delta).max(0) as usize);
    out.push_str(&src[..block_start]);
    out.push_str(&replaced);
    out.push_str(&src[block_end..]);
    (out, new_cursor)
}

/// Compute the `[start_line, end_line]` inclusive 0-based line indices spanned by `selection`.
fn selected_line_span(src: &str, selection: &Range<usize>) -> (Vec<usize>, usize, usize) {
    let mut line_starts = vec![0usize];
    for (idx, b) in src.bytes().enumerate() {
        if b == b'\n' {
            line_starts.push(idx + 1);
        }
    }
    let len = src.len();
    let sel_start = selection.start.min(len);
    let sel_end = selection.end.min(len);
    let start_line = line_starts
        .partition_point(|&s| s <= sel_start)
        .saturating_sub(1);
    let end_anchor = if sel_end > sel_start
        && src.as_bytes().get(sel_end.saturating_sub(1)) == Some(&b'\n')
    {
        sel_end.saturating_sub(1)
    } else {
        sel_end
    };
    let end_line = line_starts
        .partition_point(|&s| s <= end_anchor)
        .saturating_sub(1)
        .max(start_line);
    (line_starts, start_line, end_line)
}

/// Move the line(s) touched by `selection` up (`delta = -1`) or down (`delta = 1`),
/// returning the updated text and updated cursor byte offset.
pub fn move_lines(src: &str, selection: Range<usize>, delta: isize) -> (String, usize) {
    let mut lines: Vec<&str> = src.split('\n').collect();
    if lines.len() <= 1 || delta == 0 {
        return (src.to_owned(), selection.start.min(src.len()));
    }
    let (line_starts, start_line, end_line) = selected_line_span(src, &selection);
    let col_in_start = selection
        .start
        .min(src.len())
        .saturating_sub(line_starts[start_line]);

    if delta < 0 {
        if start_line == 0 {
            return (src.to_owned(), selection.start.min(src.len()));
        }
        let above = lines.remove(start_line - 1);
        lines.insert(end_line, above);
        let new_start_line = start_line - 1;
        let out = lines.join("\n");
        let new_line_start: usize = lines[..new_start_line].iter().map(|l| l.len() + 1).sum();
        let new_cursor =
            (new_line_start + col_in_start.min(lines[new_start_line].len())).min(out.len());
        (out, new_cursor)
    } else {
        if end_line + 1 >= lines.len() {
            return (src.to_owned(), selection.start.min(src.len()));
        }
        let below = lines.remove(end_line + 1);
        lines.insert(start_line, below);
        let new_start_line = start_line + 1;
        let out = lines.join("\n");
        let new_line_start: usize = lines[..new_start_line].iter().map(|l| l.len() + 1).sum();
        let new_cursor =
            (new_line_start + col_in_start.min(lines[new_start_line].len())).min(out.len());
        (out, new_cursor)
    }
}

/// Duplicate the line(s) touched by `selection` directly below, returning the updated
/// text and the cursor byte offset placed on the duplicated copy.
pub fn duplicate_lines(src: &str, selection: Range<usize>) -> (String, usize) {
    let mut lines: Vec<&str> = src.split('\n').collect();
    let (line_starts, start_line, end_line) = selected_line_span(src, &selection);
    let col_in_start = selection
        .start
        .min(src.len())
        .saturating_sub(line_starts[start_line]);
    let block: Vec<&str> = lines[start_line..=end_line].to_vec();
    let block_len = block.len();
    for (i, line) in block.into_iter().enumerate() {
        lines.insert(end_line + 1 + i, line);
    }
    let out = lines.join("\n");
    let new_start_line = start_line + block_len;
    let new_line_start: usize = lines[..new_start_line].iter().map(|l| l.len() + 1).sum();
    let new_cursor =
        (new_line_start + col_in_start.min(lines[new_start_line].len())).min(out.len());
    (out, new_cursor)
}

/// Duplicate the line(s) touched by `selection` directly above (keeping the caret on the upper copy).
pub fn duplicate_lines_up(src: &str, selection: Range<usize>) -> (String, usize) {
    let mut lines: Vec<&str> = src.split('\n').collect();
    let (line_starts, start_line, end_line) = selected_line_span(src, &selection);
    let col_in_start = selection
        .start
        .min(src.len())
        .saturating_sub(line_starts[start_line]);
    let block: Vec<&str> = lines[start_line..=end_line].to_vec();
    for (i, line) in block.into_iter().enumerate() {
        lines.insert(start_line + i, line);
    }
    let out = lines.join("\n");
    let new_line_start: usize = lines[..start_line].iter().map(|l| l.len() + 1).sum();
    let new_cursor = (new_line_start + col_in_start.min(lines[start_line].len())).min(out.len());
    (out, new_cursor)
}

/// Find `(line_start, line_end)` byte offsets (excluding the trailing `\n`) for the line
/// containing `cursor`.
pub fn line_bounds_at(src: &str, cursor: usize) -> (usize, usize) {
    let pos = cursor.min(src.len());
    let bytes = src.as_bytes();
    let mut start = pos;
    while start > 0 && bytes[start - 1] != b'\n' {
        start -= 1;
    }
    let mut end = pos;
    while end < bytes.len() && bytes[end] != b'\n' {
        end += 1;
    }
    (start, end)
}

/// Whole-line clipboard payload for `Cmd/Ctrl+C` with an empty selection (VS Code convention:
/// the full current line ending with `\n`).
pub fn current_line_copy_text(src: &str, cursor: usize) -> String {
    let (start, end) = line_bounds_at(src, cursor);
    let line = src[start..end].trim_end_matches('\r');
    format!("{line}\n")
}

/// Whole-line cut calculation for `Cmd/Ctrl+X` with an empty selection.
///
/// Returns `(copied_line_with_newline, byte_range_to_delete, next_cursor_offset)`.
pub fn compute_line_cut(src: &str, cursor: usize) -> (String, Range<usize>, usize) {
    let copied = current_line_copy_text(src, cursor);
    let (del_range, next_cursor) = compute_delete_lines(src, cursor..cursor);
    (copied, del_range, next_cursor)
}

/// Delete all lines touched by `selection` (`Cmd/Ctrl+Shift+K` or empty-selection line cut).
///
/// Returns `(byte_range_to_delete, next_cursor_offset)`.
pub fn compute_delete_lines(src: &str, selection: Range<usize>) -> (Range<usize>, usize) {
    if src.is_empty() {
        return (0..0, 0);
    }
    let (line_starts, start_line, end_line) = selected_line_span(src, &selection);
    let bytes = src.as_bytes();
    let block_start = line_starts[start_line];
    let mut block_end = line_starts[end_line];
    while block_end < bytes.len() && bytes[block_end] != b'\n' {
        block_end += 1;
    }
    let col_in_start = selection
        .start
        .min(src.len())
        .saturating_sub(block_start);

    if block_end < bytes.len() {
        // Delete through the trailing `\n`; place cursor on the line that slides into `block_start`.
        let del_end = block_end + 1;
        let mut next_line_end = del_end;
        while next_line_end < bytes.len() && bytes[next_line_end] != b'\n' {
            next_line_end += 1;
        }
        let next_line_len = next_line_end - del_end;
        let next_cursor = block_start + col_in_start.min(next_line_len);
        (block_start..del_end, next_cursor)
    } else if block_start > 0 {
        // Deleting the last line(s): also remove the preceding `\n`.
        let del_start = block_start - 1;
        let prev_line_start = line_starts[start_line - 1];
        let prev_line_len = del_start - prev_line_start;
        let next_cursor = prev_line_start + col_in_start.min(prev_line_len);
        (del_start..block_end, next_cursor)
    } else {
        // Deleting the entire buffer.
        (0..block_end, 0)
    }
}

/// Compute where a whole-line paste inserts (start of current line, VS Code convention)
/// and the cursor's column within that line so the caret stays on the original line below.
pub fn compute_line_paste_offset(src: &str, cursor: usize) -> (usize, usize) {
    let (line_start, _) = line_bounds_at(src, cursor);
    let col = cursor.min(src.len()).saturating_sub(line_start);
    (line_start, col)
}

/// Expand the selection to cover the full current line (including its trailing `\n` if any),
/// or extend by one more line when full line(s) are already selected (`Cmd/Ctrl+L`).
pub fn expand_line_selection(src: &str, selection: Range<usize>) -> Range<usize> {
    let len = src.len();
    if len == 0 {
        return 0..0;
    }
    let bytes = src.as_bytes();
    let s = selection.start.min(len);
    let e = selection.end.min(len);
    let (line_start, _) = line_bounds_at(src, s);

    if s == line_start && e > s && e < len && bytes[e - 1] == b'\n' {
        // Already selecting full line(s) ending right after `\n`: extend through the next line.
        let (_, next_end) = line_bounds_at(src, e);
        let extended_end = if next_end < len && bytes[next_end] == b'\n' {
            next_end + 1
        } else {
            next_end
        };
        return line_start..extended_end;
    }

    let anchor_end = if e > s && bytes[e - 1] == b'\n' {
        e - 1
    } else {
        e
    };
    let (_, end_line_end) = line_bounds_at(src, anchor_end);
    let full_end = if end_line_end < len && bytes[end_line_end] == b'\n' {
        end_line_end + 1
    } else {
        end_line_end
    };
    line_start..full_end
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

/// Find the identifier/word byte range under or immediately before `cursor` (`Cmd/Ctrl+D`).
pub fn word_range_at(src: &str, cursor: usize) -> Option<Range<usize>> {
    let bytes = src.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let pos = cursor.min(bytes.len());
    let anchor = if pos < bytes.len() && is_word_byte(bytes[pos]) {
        pos
    } else if pos > 0 && is_word_byte(bytes[pos - 1]) {
        pos - 1
    } else {
        return None;
    };
    let mut start = anchor;
    while start > 0 && is_word_byte(bytes[start - 1]) {
        start -= 1;
    }
    let mut end = anchor + 1;
    while end < bytes.len() && is_word_byte(bytes[end]) {
        end += 1;
    }
    Some(start..end)
}

/// Find the next occurrence of `needle` in `src` starting at `after` (wrapping around),
/// skipping any range overlapping `existing` (`Cmd/Ctrl+D` add-next-occurrence).
pub fn next_occurrence_range(
    src: &str,
    needle: &str,
    existing: &[Range<usize>],
    after: usize,
) -> Option<Range<usize>> {
    if needle.is_empty() || needle.len() > src.len() {
        return None;
    }
    let whole_word = needle.bytes().all(is_word_byte);
    let is_valid = |start: usize| -> bool {
        let end = start + needle.len();
        if existing.iter().any(|r| r.start < end && start < r.end) {
            return false;
        }
        if whole_word {
            let bytes = src.as_bytes();
            let left_ok = start == 0 || !is_word_byte(bytes[start - 1]);
            let right_ok = end == bytes.len() || !is_word_byte(bytes[end]);
            if !left_ok || !right_ok {
                return false;
            }
        }
        true
    };

    let start_at = after.min(src.len());
    let mut search_from = start_at;
    while search_from <= src.len().saturating_sub(needle.len()) {
        if let Some(rel) = src[search_from..].find(needle) {
            let idx = search_from + rel;
            if is_valid(idx) {
                return Some(idx..(idx + needle.len()));
            }
            search_from = idx + 1;
            while search_from < src.len() && !src.is_char_boundary(search_from) {
                search_from += 1;
            }
        } else {
            break;
        }
    }
    // Wrap around from the start of the document.
    search_from = 0;
    while search_from < start_at && search_from <= src.len().saturating_sub(needle.len()) {
        if let Some(rel) = src[search_from..].find(needle) {
            let idx = search_from + rel;
            if idx >= start_at {
                break;
            }
            if is_valid(idx) {
                return Some(idx..(idx + needle.len()));
            }
            search_from = idx + 1;
            while search_from < src.len() && !src.is_char_boundary(search_from) {
                search_from += 1;
            }
        } else {
            break;
        }
    }
    None
}

/// Insert a blank line above the current line preserving indentation (`Shift+Cmd/Ctrl+Enter`).
///
/// Returns `(insert_range, text_to_insert, next_cursor_offset)`.
pub fn insert_line_above_edit(src: &str, cursor: usize) -> (Range<usize>, String, usize) {
    let (line_start, line_end) = line_bounds_at(src, cursor);
    let indent: String = src[line_start..line_end]
        .chars()
        .take_while(|&c| c == ' ' || c == '\t')
        .collect();
    let inserted = format!("{indent}\n");
    let next_cursor = line_start + indent.len();
    (line_start..line_start, inserted, next_cursor)
}

/// Extract a 1-based `(line, col)` location from a TypeScript parse or QuickJS runtime error string
/// (e.g., `at line 4, col 49: ...`, `at script.js:17:5`, `at <eval>:42:7`, `line 18`), if present.
/// Strip noisy wrapper prefixes/suffixes from a runtime or parse error so the inline error pill
/// and editor diagnostic message stay crisp and readable.
pub fn short_error_reason(raw: &str) -> String {
    let mut s = raw.trim();
    if let Some(rest) = s.strip_prefix("Node ")
        && let Some((_, after)) = rest.split_once("): ")
    {
        s = after.trim();
    }
    if let Some(rest) = s
        .strip_prefix("TypeScript parse error ")
        .or_else(|| s.strip_prefix("TypeScript transform error "))
        && let Some((_, after)) = rest.split_once(": ")
    {
        s = after.trim();
    }
    if let Some((_, after)) = s.split_once(": runtime: ") {
        s = after.trim();
    }
    if let Some(idx) = s.rfind(" (line ")
        && s.ends_with(')')
    {
        s = s[..idx].trim();
    }
    s.to_owned()
}

/// Compute `extract_error_location` from a compiler or QuickJS runtime error string.
pub fn extract_error_location(error_msg: &str) -> Option<(usize, usize)> {
    let bytes = error_msg.as_bytes();
    let lower = error_msg.to_ascii_lowercase();
    if let Some(pos) = lower.find("line ") {
        let rest = &lower[pos + 5..];
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if let Ok(ln) = digits.parse::<usize>()
            && ln > 0
        {
            let after_ln = &rest[digits.len()..];
            let col = after_ln
                .strip_prefix(", col ")
                .or_else(|| after_ln.strip_prefix(" col "))
                .or_else(|| after_ln.strip_prefix(":"))
                .and_then(|c_rest| {
                    let cd: String = c_rest.chars().take_while(|c| c.is_ascii_digit()).collect();
                    cd.parse::<usize>().ok()
                })
                .filter(|&c| c > 0)
                .unwrap_or(1);
            return Some((ln, col));
        }
    }
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b':' {
            let start = i + 1;
            let mut end = start;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
            if end > start {
                let next_ok = end == bytes.len()
                    || matches!(bytes[end], b':' | b')' | b' ' | b'\n' | b'\r' | b',');
                if next_ok
                    && let Ok(ln) = error_msg[start..end].parse::<usize>()
                    && ln > 0
                {
                    let col = if end < bytes.len() && bytes[end] == b':' {
                        let c_start = end + 1;
                        let mut c_end = c_start;
                        while c_end < bytes.len() && bytes[c_end].is_ascii_digit() {
                            c_end += 1;
                        }
                        error_msg[c_start..c_end]
                            .parse::<usize>()
                            .ok()
                            .filter(|&c| c > 0)
                            .unwrap_or(1)
                    } else {
                        1
                    };
                    return Some((ln, col));
                }
            }
        }
        i += 1;
    }
    None
}

/// Extract a 1-based line number from a QuickJS / TypeScript runtime error string
/// (e.g., `at <eval>:42:7`, `line 18`, `node.ts:9:3`), if present.
pub fn extract_error_line(error_msg: &str) -> Option<usize> {
    extract_error_location(error_msg).map(|(ln, _)| ln)
}

#[derive(Clone, Debug)]
struct InputPortCall {
    port_name: String,
    span: Range<usize>,
}

fn find_input_port_calls(src: &str) -> Vec<InputPortCall> {
    let mut calls = Vec::new();
    let bytes = src.as_bytes();
    let mut idx = 0usize;
    while let Some(rel) = src[idx..].find("input.") {
        let pos = idx + rel;
        let prev_ok = pos == 0 || !is_ident_continue(bytes[pos - 1]);
        idx = pos + 6;
        if !prev_ok {
            continue;
        }
        // Scan method name after `input.`
        let m_start = idx;
        while idx < bytes.len() && is_ident_continue(bytes[idx]) {
            idx += 1;
        }
        if idx == m_start {
            continue;
        }
        while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
            idx += 1;
        }
        if idx >= bytes.len() || bytes[idx] != b'(' {
            continue;
        }
        idx += 1;
        while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
            idx += 1;
        }
        if idx >= bytes.len() || !matches!(bytes[idx], b'\'' | b'"') {
            continue;
        }
        let quote = bytes[idx];
        let str_start = idx + 1;
        let mut str_end = str_start;
        while str_end < bytes.len() && bytes[str_end] != quote && bytes[str_end] != b'\n' {
            str_end += 1;
        }
        if str_end < bytes.len() && bytes[str_end] == quote && str_end > str_start {
            calls.push(InputPortCall {
                port_name: src[str_start..str_end].to_owned(),
                span: str_start..str_end,
            });
            idx = str_end + 1;
        }
    }
    calls
}

fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut curr = vec![0usize; b.len() + 1];
    for (i, &ca) in a.iter().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1)
                .min(curr[j] + 1)
                .min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b.len()]
}

fn closest_port_name<'a>(typed: &str, ports: &'a [PortHint]) -> Option<&'a str> {
    let typed_l = typed.to_ascii_lowercase();
    ports
        .iter()
        .map(|p| (p.id.as_str(), edit_distance(&typed_l, &p.id.to_ascii_lowercase())))
        .filter(|(id, dist)| *dist <= 3.max(id.len() / 2))
        .min_by_key(|(_, dist)| *dist)
        .map(|(id, _)| id)
}

// ============================================================================
// 5. Document Color Provider (inline swatches for '#38bdf8', '#1e3a8a', etc.)
// ============================================================================

struct FlowDocumentColorProvider;

impl DocumentColorProvider for FlowDocumentColorProvider {
    fn document_colors(
        &self,
        _text: &Rope,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Task<Result<Vec<ColorInformation>>> {
        // Inline colour swatches and underlines are rendered by `crate::inline_values`
        // so text is never obscured by opaque background fills.
        Task::ready(Ok(Vec::new()))
    }
}

/// Find `#RRGGBB` / `#RRGGBBAA` hex colors in source for inline editor color swatches.
pub fn extract_hex_colors(src: &str, rope: &Rope) -> Vec<ColorInformation> {
    let bytes = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'#' {
            let start = i;
            let mut end = i + 1;
            while end < bytes.len() && bytes[end].is_ascii_hexdigit() && end - start <= 9 {
                end += 1;
            }
            let hex = &src[start + 1..end];
            let valid_boundary = end >= bytes.len() || !bytes[end].is_ascii_alphanumeric();
            if valid_boundary && (hex.len() == 6 || hex.len() == 8) {
                if let (Ok(r), Ok(g), Ok(b)) = (
                    u8::from_str_radix(&hex[0..2], 16),
                    u8::from_str_radix(&hex[2..4], 16),
                    u8::from_str_radix(&hex[4..6], 16),
                ) {
                    let a = if hex.len() == 8 {
                        u8::from_str_radix(&hex[6..8], 16).unwrap_or(255)
                    } else {
                        255
                    };
                    out.push(ColorInformation {
                        range: lsp_types::Range::new(
                            rope.offset_to_position(start),
                            rope.offset_to_position(end),
                        ),
                        color: Color {
                            red: r as f32 / 255.0,
                            green: g as f32 / 255.0,
                            blue: b as f32 / 255.0,
                            alpha: a as f32 / 255.0,
                        },
                    });
                }
                i = end;
                continue;
            }
        }
        i += 1;
    }
    out
}

// ============================================================================
// 6. Live Diagnostics + Signature Hint Helper
// ============================================================================

pub use flow_workspace::{
    ScriptInputsSyncStatus, script_syntax_error_count, sync_script_inputs_if_valid,
};

/// Lint a Flow TypeScript / Psychoscript node body using the real Oxc TypeScript parser
/// plus Flow-specific port & return checks, producing pinpoint LSP diagnostics.
pub fn analyze_flow_script(
    rope: &Rope,
    node_ctx: &EditorNodeContext,
) -> (Vec<Diagnostic>, ScriptDiagnosticsSummary) {
    let src = rope.to_string();
    let mut diags: Vec<Diagnostic> = Vec::new();
    let mut summary = ScriptDiagnosticsSummary::default();

    // 1. Full TypeScript/JavaScript syntax parse via `oxc_parser`
    if !src.trim().is_empty() {
        const WRAP_HEADER: &str = "async function __flow__() {\n";
        const WRAP_FOOTER: &str = "\n}\n";
        let mut wrapped = String::with_capacity(WRAP_HEADER.len() + src.len() + WRAP_FOOTER.len());
        wrapped.push_str(WRAP_HEADER);
        wrapped.push_str(&src);
        wrapped.push_str(WRAP_FOOTER);

        let allocator = oxc_allocator::Allocator::default();
        let source_type = oxc_span::SourceType::ts();
        let ret = oxc_parser::Parser::new(&allocator, &wrapped, source_type).parse();

        for err in ret.diagnostics {
            let (raw_start, raw_len) = err
                .labels
                .first()
                .map(|lbl| (lbl.offset() as usize, lbl.len() as usize))
                .unwrap_or((WRAP_HEADER.len(), 1));

            let mut start = raw_start.saturating_sub(WRAP_HEADER.len()).min(src.len());
            while start > 0 && !src.is_char_boundary(start) {
                start -= 1;
            }
            let mut end = (start + raw_len.max(1)).min(src.len());
            while end < src.len() && !src.is_char_boundary(end) {
                end += 1;
            }
            if end == start && start > 0 {
                let mut prev = start - 1;
                while prev > 0 && !src.is_char_boundary(prev) {
                    prev -= 1;
                }
                start = prev;
            }

            let p0 = rope.offset_to_position(start);
            let p1 = rope.offset_to_position(end);
            let msg = err.message.to_string();
            summary.line_errors.push(ScriptLineError {
                line_0: p0.line as usize,
                col_1: p0.character as usize + 1,
                message: msg.clone(),
            });
            diags.push(
                Diagnostic::new(p0..p1, msg)
                    .with_severity(DiagnosticSeverity::Error)
                    .with_source("ts"),
            );
            summary.errors += 1;
        }
    }

    // 2. Check for missing `return` when node declares output ports
    if !src.trim().is_empty() && !node_ctx.outputs.is_empty() && !src.contains("return") {
        let last_line = src.lines().count().saturating_sub(1) as u32;
        let expected: Vec<&str> = node_ctx.outputs.iter().map(|p| p.id.as_str()).collect();
        diags.push(
            Diagnostic::new(
                Position::new(last_line, 0)..Position::new(last_line, 1),
                format!(
                    "Node has output port(s) `{}` but no `return {{ ... }}` statement",
                    expected.join(", ")
                ),
            )
            .with_severity(DiagnosticSeverity::Warning)
            .with_source("flow"),
        );
        summary.warnings += 1;
    }

    // 3. Check `input.<method>('port')` references against declared input ports
    if !node_ctx.inputs.is_empty() {
        for call in find_input_port_calls(&src) {
            if !node_ctx.inputs.iter().any(|p| p.id == call.port_name) {
                let p0 = rope.offset_to_position(call.span.start);
                let p1 = rope.offset_to_position(call.span.end);
                let msg = match closest_port_name(&call.port_name, &node_ctx.inputs) {
                    Some(suggestion) => format!(
                        "Unknown input port `{}` — did you mean `{suggestion}`? (Cmd+. for Quick Fix)",
                        call.port_name
                    ),
                    None => format!(
                        "Input port `{}` is not declared on this node (use Sync from Code to add it)",
                        call.port_name
                    ),
                };
                diags.push(
                    Diagnostic::new(p0..p1, msg)
                        .with_severity(DiagnosticSeverity::Warning)
                        .with_source("flow"),
                );
                summary.warnings += 1;
            }
        }
    }

    summary.positions = diags.iter().map(|d| d.range.start).collect();
    (diags, summary)
}

/// Inspect the enclosing function call around `cursor` and return its signature hint.
pub fn active_signature_hint(src: &str, cursor: usize) -> Option<String> {
    let safe = cursor.min(src.len());
    if !src.is_char_boundary(safe) {
        return None;
    }
    let bytes = &src.as_bytes()[..safe];
    let mut depth = 0i32;
    let mut open_paren = None;
    for idx in (0..bytes.len()).rev() {
        match bytes[idx] {
            b')' => depth += 1,
            b'(' => {
                if depth == 0 {
                    open_paren = Some(idx);
                    break;
                }
                depth -= 1;
            }
            b';' | b'{' if depth == 0 => break,
            _ => {}
        }
    }
    let paren_idx = open_paren?;
    let mut name_end = paren_idx;
    while name_end > 0 && bytes[name_end - 1].is_ascii_whitespace() {
        name_end -= 1;
    }
    let mut name_start = name_end;
    while name_start > 0 && is_ident_continue(bytes[name_start - 1]) {
        name_start -= 1;
    }
    if name_start >= name_end {
        return None;
    }
    let fn_name = &src[name_start..name_end];

    // Check optional receiver before `.`
    let mut dot_pos = name_start;
    while dot_pos > 0 && bytes[dot_pos - 1].is_ascii_whitespace() {
        dot_pos -= 1;
    }
    if dot_pos > 0 && bytes[dot_pos - 1] == b'.' {
        let mut r_end = dot_pos - 1;
        while r_end > 0 && matches!(bytes[r_end - 1], b'!' | b'?') {
            r_end -= 1;
        }
        let mut r_start = r_end;
        while r_start > 0 && is_ident_continue(bytes[r_start - 1]) {
            r_start -= 1;
        }
        let recv = &src[r_start..r_end];
        if recv == "Math" {
            if let Some(entry) = MATH_MEMBERS.iter().find(|e| e.name == fn_name) {
                return Some(entry.signature.to_owned());
            }
        }
        let var_types = infer_local_var_types(src);
        if let Some(spec) = spec_receiver_key(recv, &var_types)
            .and_then(|key| {
                flow_api_spec::members_for_receiver(key)
                    .into_iter()
                    .find(|s| s.name == fn_name)
            })
            .or_else(|| {
                flow_api_spec::API_SPECS
                    .iter()
                    .find(|s| s.receiver != "topic" && s.name == fn_name)
            })
        {
            return Some(spec.signature.to_owned());
        }
    } else if let Some(spec) = flow_api_spec::API_SPECS
        .iter()
        .find(|s| s.receiver == "global" && s.name == fn_name)
    {
        return Some(spec.signature.to_owned());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenizes_flow_typescript_with_keywords_strings_numbers_and_calls() {
        let src = r#"const field = input.field('field');
const mat = Material.oklabGradient('#38bdf8', '#1e3a8a', { min: -16, dither: true });
return { schematic: field!.voxelize(mat) };"#;
        let tokens = tokenize_ts_flow(src);
        assert!(tokens.iter().any(|(r, s)| &src[r.clone()] == "const" && *s == "keyword"));
        assert!(tokens.iter().any(|(r, s)| &src[r.clone()] == "input" && *s == "variable.special"));
        assert!(tokens.iter().any(|(r, s)| &src[r.clone()] == "Material" && *s == "type"));
        assert!(tokens.iter().any(|(r, s)| &src[r.clone()] == "oklabGradient" && *s == "function"));
        assert!(tokens.iter().any(|(r, s)| &src[r.clone()] == "'#38bdf8'" && *s == "string"));
        assert!(tokens.iter().any(|(r, s)| &src[r.clone()] == "16" && *s == "number"));
        assert!(tokens.iter().any(|(r, s)| &src[r.clone()] == "true" && *s == "boolean"));
    }

    #[test]
    fn completes_inferred_field_methods_and_wired_input_ports() {
        let ctx = EditorNodeContext {
            node_id: "n1".into(),
            node_title: "Fill".into(),
            inputs: vec![PortHint {
                id: "field".into(),
                label: "Field".into(),
                type_name: "Field".into(),
            }],
            outputs: vec![PortHint {
                id: "schematic".into(),
                label: "Schematic".into(),
                type_name: "schematic".into(),
            }],
        };

        let src = "const f = input.field('fi";
        let rope = Rope::from(src);
        let items = compute_completions(src, &rope, src.len(), &ctx);
        assert!(items.iter().any(|i| i.label == "field"));

        let src2 = "const f = input.field('field');\nf!.vox";
        let rope2 = Rope::from(src2);
        let items2 = compute_completions(src2, &rope2, src2.len(), &ctx);
        assert!(items2.iter().any(|i| i.label == "voxelize"));
    }

    #[test]
    fn extracts_hex_colors_hover_docs_and_diagnostics() {
        let src = "const mat = Material.oklabGradient('#38bdf8', '#1e3a8a');\n";
        let rope = Rope::from(src);
        let colors = extract_hex_colors(src, &rope);
        assert_eq!(colors.len(), 2);

        let ctx = EditorNodeContext {
            outputs: vec![PortHint {
                id: "schematic".into(),
                label: "Schematic".into(),
                type_name: "schematic".into(),
            }],
            ..Default::default()
        };
        let (diags, summary) = analyze_flow_script(&rope, &ctx);
        assert_eq!(summary.errors, 0);
        assert_eq!(summary.warnings, 1); // missing return
        assert_eq!(diags.len(), 1);

        let off = src.find("oklabGradient").unwrap() + 2;
        let hover = compute_hover(src, &rope, off, &ctx);
        assert!(hover.is_some());

        let sig = active_signature_hint("Material.oklabGradient('#38", 26);
        assert!(sig.as_deref().unwrap_or("").contains("oklabGradient"));
    }

    #[test]
    fn expands_indented_for_snippet_and_option_bag_completions() {
        let ctx = EditorNodeContext {
            inputs: vec![PortHint {
                id: "radius".into(),
                label: "Radius".into(),
                type_name: "number".into(),
            }],
            outputs: vec![PortHint {
                id: "schematic".into(),
                label: "Schematic".into(),
                type_name: "schematic".into(),
            }],
            ..Default::default()
        };

        let src = "if (true) {\n  for";
        let rope = Rope::from(src);
        let items = compute_completions(src, &rope, src.len(), &ctx);
        let for_item = items.iter().find(|i| i.label == "for").expect("for snippet");
        let Some(CompletionTextEdit::Edit(edit)) = for_item.text_edit.as_ref() else {
            panic!("expected text_edit");
        };
        assert_eq!(
            edit.new_text,
            "for (let i = 0; i < count; i++) {\n    \n  }"
        );

        let opt_src = "Material.oklabGradient('#fff', '#000', { fam";
        let opt_rope = Rope::from(opt_src);
        let opt_items = compute_completions(opt_src, &opt_rope, opt_src.len(), &ctx);
        assert!(opt_items.iter().any(|i| i.label == "family"));
    }

    #[test]
    fn formats_toggles_comments_resolves_definitions_and_quick_fixes() {
        let messy = "if (true) {\nconst x = 1;\nfor (let i = 0; i < 4; i++) {\nLogger.log(i);\n}\n}";
        let formatted = format_flow_script(messy);
        assert_eq!(
            formatted,
            "if (true) {\n  const x = 1;\n  for (let i = 0; i < 4; i++) {\n    Logger.log(i);\n  }\n}"
        );
        assert_eq!(format_flow_script(&formatted), formatted);

        // Multi-property dictionary & nested return expansion (Prettier-style)
        let dict_src = concat!(
            "const mat = Material.oklabGradient('#38bdf8', '#1e3a8a', { family: 'concrete', axis: 'y', min: -16, max: 16, dither: true });\n",
            "const schematic = field!.voxelize(mat, { name: 'SDF blend' });\n",
            "return { schematic, definition: { blocks: schematic.blockCount() } };"
        );
        let dict_fmt = format_flow_script(dict_src);
        assert_eq!(
            dict_fmt,
            concat!(
                "const mat = Material.oklabGradient('#38bdf8', '#1e3a8a', {\n",
                "  family: 'concrete',\n",
                "  axis: 'y',\n",
                "  min: -16,\n",
                "  max: 16,\n",
                "  dither: true,\n",
                "});\n",
                "const schematic = field!.voxelize(mat, { name: 'SDF blend' });\n",
                "return {\n",
                "  schematic,\n",
                "  definition: { blocks: schematic.blockCount() },\n",
                "};"
            )
        );
        assert_eq!(format_flow_script(&dict_fmt), dict_fmt);

        let (commented, _) = toggle_line_comments("  const a = 1;\n  const b = 2;", 2..20);
        assert_eq!(commented, "  // const a = 1;\n  // const b = 2;");
        let (uncommented, _) = toggle_line_comments(&commented, 2..commented.len());
        assert_eq!(uncommented, "  const a = 1;\n  const b = 2;");

        let def_src = "function makeBox(size) {\n  return size * 2;\n}\nconst v = makeBox(4);";
        let def_rope = Rope::from(def_src);
        let use_off = def_src.rfind("makeBox").unwrap() + 2;
        let defs = compute_definition(def_src, &def_rope, use_off);
        assert_eq!(defs.len(), 1);
        assert_eq!(defs[0].target_selection_range.start.line, 0);

        let ctx = EditorNodeContext {
            inputs: vec![PortHint {
                id: "radius".into(),
                label: "Radius".into(),
                type_name: "number".into(),
            }],
            outputs: vec![PortHint {
                id: "schematic".into(),
                label: "Schematic".into(),
                type_name: "schematic".into(),
            }],
            ..Default::default()
        };
        let typo_src = "const r = input.number('radiuz');";
        let typo_rope = Rope::from(typo_src);
        let (diags, summary) = analyze_flow_script(&typo_rope, &ctx);
        assert_eq!(summary.warnings, 2); // missing return + unknown port typo
        assert_eq!(diags.len(), 2);
        let actions = compute_code_actions(typo_src, 25..28, &ctx);
        assert!(actions.iter().any(|a| a.title.contains("radius")));
        assert!(actions.iter().any(|a| a.title.contains("return { schematic }")));

        // Real TypeScript syntax validation via Oxc catches invalid statements like `let 1 = a;`
        let bad_ts = "const field = input.field('field');\nlet 1 = a;\nreturn { schematic: field };";
        let bad_rope = Rope::from(bad_ts);
        let (bad_diags, bad_summary) = analyze_flow_script(&bad_rope, &EditorNodeContext::default());
        assert!(bad_summary.errors >= 1, "expected Oxc syntax error for `let 1 = a;`");
        assert_eq!(bad_diags[0].range.start.line, 1);

        // Valid TypeScript with non-null assertions & top-level return parses cleanly with 0 errors
        let good_ts = "const field = input.field('field');\nconst schematic = field!.voxelize(mat, { name: 'SDF' });\nreturn { schematic, definition: { blocks: schematic.blockCount() } };";
        let good_rope = Rope::from(good_ts);
        let (_, good_summary) = analyze_flow_script(&good_rope, &EditorNodeContext::default());
        assert_eq!(good_summary.errors, 0);

        // Move lines up/down and duplicate lines
        let lines_src = "const a = 1;\nconst b = 2;\nconst c = 3;";
        let (moved_down, cur_down) = move_lines(lines_src, 2..2, 1);
        assert_eq!(moved_down, "const b = 2;\nconst a = 1;\nconst c = 3;");
        assert_eq!(cur_down, "const b = 2;\n".len() + 2);
        let (moved_up, cur_up) = move_lines(&moved_down, cur_down..cur_down, -1);
        assert_eq!(moved_up, lines_src);
        assert_eq!(cur_up, 2);

        let (dup, dup_cur) = duplicate_lines(lines_src, 15..15);
        assert_eq!(dup, "const a = 1;\nconst b = 2;\nconst b = 2;\nconst c = 3;");
        assert_eq!(dup_cur, "const a = 1;\nconst b = 2;\n".len() + 2);

        // Runtime & parse error line + column extraction
        assert_eq!(extract_error_line("ReferenceError: x is not defined at <eval>:17:5"), Some(17));
        assert_eq!(extract_error_location("ReferenceError: x is not defined at <eval>:17:5"), Some((17, 5)));
        assert_eq!(
            extract_error_location("Node 'Build pillar' (build): TypeScript parse error at line 4, col 49: Invalid assignment in object literal"),
            Some((4, 49))
        );
        assert_eq!(
            extract_error_location("Node 'Build pillar' (build): Build pillar: runtime: Signal strength must be between 0 and 15 (line 6, col 1)"),
            Some((6, 1))
        );
        assert_eq!(extract_error_line("SyntaxError on line 42: unexpected token"), Some(42));
        assert_eq!(extract_error_line("Script cancelled"), None);

        // Editor live diagnostics capture exact line_errors for the user's broken brace line
        let broken = "const b = Build.create('P');\nb.set(0, 1, 0, \"minecraft:barrel{signal=13}\"), {items=[diamond*64,emerald*12]};\nreturn { schematic: b };";
        let broken_rope = Rope::from(broken);
        let (_diags, sum) = analyze_flow_script(&broken_rope, &EditorNodeContext::default());
        assert_eq!(sum.errors, 1);
        assert_eq!(sum.line_errors.len(), 1);
        assert_eq!(sum.line_errors[0].line_0, 1);
        assert!(sum.line_errors[0].col_1 > 40);
        assert!(sum.line_errors[0].message.contains("Invalid assignment"));
    }

    #[test]
    fn block_completions_include_block_id_metadata_and_rank_prefixes_first() {
        let ctx = EditorNodeContext::default();
        let src = "b.set(0, 0, 0, 'minecraft:stone";
        let rope = Rope::from(src);
        let items = compute_completions(src, &rope, src.len(), &ctx);
        assert!(!items.is_empty(), "expected block completions for minecraft:stone");
        assert_eq!(items[0].label, "minecraft:stone");
        assert_eq!(
            crate::completion_popup::completion_block_id(&items[0]),
            Some("minecraft:stone")
        );
        assert!(
            items.iter().take(10).any(|i| i.label == "minecraft:stone_bricks"),
            "stone_bricks should rank near the top for 'stone' query"
        );

        // Explicit Ctrl+Space inside empty quotes triggers block suggestions immediately
        let empty_q = "b.set(0, 0, 0, '";
        let empty_rope = Rope::from(empty_q);
        assert!(compute_completions(empty_q, &empty_rope, empty_q.len(), &ctx).is_empty());
        let explicit_items =
            compute_completions_with_mode(empty_q, &empty_rope, empty_q.len(), &ctx, true);
        assert!(!explicit_items.is_empty());
        assert!(crate::completion_popup::completion_block_id(&explicit_items[0]).is_some());

        // Explicit Ctrl+Space on empty line opens top-level symbols
        let blank_rope = Rope::from("");
        let top = compute_completions_with_mode("", &blank_rope, 0, &ctx, true);
        assert!(top.iter().any(|i| i.label == "Field"));

        // Never auto-pop completions inside `//` comments, `/* */` comments, or while typing numbers
        let comment_src = "// pad line 1";
        assert!(
            compute_completions(comment_src, &Rope::from(comment_src), comment_src.len(), &ctx)
                .is_empty()
        );
        let block_comment_src = "/* sphere ";
        assert!(
            compute_completions(
                block_comment_src,
                &Rope::from(block_comment_src),
                block_comment_src.len(),
                &ctx
            )
            .is_empty()
        );
        let num_src = "const x = 1";
        assert!(compute_completions(num_src, &Rope::from(num_src), num_src.len(), &ctx).is_empty());
    }

    #[test]
    fn vscode_line_clipboard_and_selection_helpers() {
        let src = "const a = 1;\n  const b = 2;\nconst c = a + b;";

        // Empty-selection line copy returns full line ending in `\n`
        assert_eq!(current_line_copy_text(src, 4), "const a = 1;\n");
        assert_eq!(current_line_copy_text(src, 18), "  const b = 2;\n");
        assert_eq!(current_line_copy_text(src, src.len()), "const c = a + b;\n");

        // Empty-selection line cut deletes middle line + trailing `\n`
        let (copied, del_range, next_cur) = compute_line_cut(src, 18);
        assert_eq!(copied, "  const b = 2;\n");
        let mut after_cut = src.to_owned();
        after_cut.replace_range(del_range, "");
        assert_eq!(after_cut, "const a = 1;\nconst c = a + b;");
        assert_eq!(next_cur, "const a = 1;\n".len() + 5);

        // Empty-selection line cut on last line removes preceding `\n`
        let (last_copied, last_del, last_cur) = compute_line_cut(src, src.len() - 1);
        assert_eq!(last_copied, "const c = a + b;\n");
        let mut after_last = src.to_owned();
        after_last.replace_range(last_del, "");
        assert_eq!(after_last, "const a = 1;\n  const b = 2;");
        assert!(last_cur <= after_last.len());

        // Whole-line paste inserts at start of current line & preserves column
        let (paste_off, paste_col) = compute_line_paste_offset(src, 18);
        assert_eq!(paste_off, 13);
        assert_eq!(paste_col, 5);

        // Cmd+L selects line including `\n`, and pressing again extends to next line
        let l1 = expand_line_selection(src, 4..4);
        assert_eq!(&src[l1.clone()], "const a = 1;\n");
        let l2 = expand_line_selection(src, l1);
        assert_eq!(&src[l2.clone()], "const a = 1;\n  const b = 2;\n");
        let l3 = expand_line_selection(src, l2);
        assert_eq!(&src[l3.clone()], src);

        // Cmd+D selects word under cursor, then finds next whole-word occurrence
        let w1 = word_range_at(src, 7).expect("word `a`");
        assert_eq!(&src[w1.clone()], "a");
        let w2 = next_occurrence_range(src, "a", std::slice::from_ref(&w1), w1.end)
            .expect("second `a`");
        assert_eq!(&src[w2.clone()], "a");
        assert!(w2.start > w1.end);

        // Shift+Cmd+Enter inserts indented blank line above
        let (ins_range, ins_text, ins_cur) = insert_line_above_edit(src, 18);
        assert_eq!(ins_range, 13..13);
        assert_eq!(ins_text, "  \n");
        assert_eq!(ins_cur, 15);

        // Shift+Alt+Up duplicates line upward keeping caret on upper copy
        let (dup_up, dup_up_cur) = duplicate_lines_up("a\nb\nc", 2..2);
        assert_eq!(dup_up, "a\nb\nb\nc");
        assert_eq!(dup_up_cur, 2);
    }

    #[test]
    fn format_is_safe_idempotent_on_examples_snippets_and_rejects_broken_code() {
        // 1. Syntactically broken / half-typed code is left untouched with a clear error
        let broken_cases = [
            "const x = [ 'minecraft:white_wool',",
            "function foo(a, b {\n  return a + b;\n}",
            "const b = Build.create('unclosed);",
            "if (x > 0) {\n  b.set(0, 0, 0, 'stone');",
            "const a = ;",
        ];
        for broken in broken_cases {
            let err = try_format_flow_script(broken)
                .expect_err(&format!("expected syntax error for broken input: {broken}"));
            assert!(err.starts_with("Cannot format:"), "got: {err}");
            assert_eq!(
                format_flow_script(broken),
                broken,
                "fallback must never alter invalid code"
            );
        }

        // 2. Arrow functions, TypeScript types, numeric bounds, chained methods, and inline values survive intact
        let tricky = r#"
type Inputs = { radius: number; block: string; hollow: boolean };
const f = (x: number) => { const y = x + 1, z = y * 2; return z; };
const g = Grid.fromField(Field.perlin2(0.07, 11, 3), 32, 32)
.normalize()
.terrace(6)
.blur(1);
const b = Build.create('Wave');
b.fillExpr([0, 0, 0, 12, 4, 12], 'if y <= 2.0 + sin(x * 0.5) * 1.5 { 1 } else { 0 }', ['minecraft:prismarine_bricks']);
const blocks = ['minecraft:white_wool', 'minecraft:light_gray_wool', 'minecraft:gray_wool', 'minecraft:black_wool'];
const c = '#0ea5e9';
return { schematic: b };
"#;
        let fmt1 = try_format_flow_script(tricky).expect("tricky valid TS must format cleanly");
        assert!(fmt1.contains("  .normalize()"), "chained method calls must keep continuation indent:\n{fmt1}");
        assert!(
            fmt1.contains("[0, 0, 0, 12, 4, 12]"),
            "numeric bounds tuple must stay compact on one line:\n{fmt1}"
        );
        assert_eq!(
            try_format_flow_script(&fmt1).expect("second pass"),
            fmt1,
            "formatter must be idempotent"
        );

        // 2b. `default: 10,` inside an object literal must stay indented (not dedented like switch `default:`)
        let obj_default = "const h = input.slider('height', {\nmin: 4,\nmax: 24,\ndefault: 10,\n});";
        let fmt_def = try_format_flow_script(obj_default).expect("format obj with default prop");
        assert!(
            fmt_def.contains("  default: 10,"),
            "`default:` object property must be indented 2 spaces, got:\n{fmt_def}"
        );
        // Short single-line `input.slider` option bag stays on one line
        let short_slider = "const height = input.slider('height', { min: 4, max: 24, default: 10 });";
        assert_eq!(
            try_format_flow_script(short_slider).expect("short slider"),
            short_slider
        );

        // 3. Every snippet in FLOW_SNIPPETS formats cleanly & idempotently
        for snip in flow_editor_core::snippets::FLOW_SNIPPETS {
            let exp = flow_editor_core::snippets::expand_snippet_template(snip.body, 0, "");
            let fmt = try_format_flow_script(&exp.text).unwrap_or_else(|e| {
                panic!("snippet `{}` failed format: {e}\n{}", snip.trigger, exp.text)
            });
            assert_eq!(
                try_format_flow_script(&fmt).expect("idempotent"),
                fmt,
                "snippet `{}` format was not idempotent",
                snip.trigger
            );
        }

        // 4. Every code node across all 18 vendored reference flows formats cleanly & idempotently
        let flows_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../flow-engine/tests/fixtures/flows");
        if flows_dir.exists() {
            let mut stack = vec![flows_dir];
            let mut checked_nodes = 0usize;
            while let Some(dir) = stack.pop() {
                for entry in std::fs::read_dir(dir).unwrap() {
                    let path = entry.unwrap().path();
                    if path.is_dir() {
                        stack.push(path);
                    } else if path.extension().and_then(|s| s.to_str()) == Some("json") {
                        let raw = std::fs::read_to_string(&path).unwrap();
                        let val: serde_json::Value = serde_json::from_str(&raw).unwrap();
                        if let Some(nodes) = val.get("nodes").and_then(|n| n.as_array()) {
                            for node in nodes {
                                if let Some(code) = node
                                    .get("data")
                                    .and_then(|d| d.get("code"))
                                    .and_then(|c| c.as_str())
                                {
                                    let f1 = try_format_flow_script(code).unwrap_or_else(|e| {
                                        panic!(
                                            "flow {} node failed format: {e}",
                                            path.display()
                                        )
                                    });
                                    let f2 = try_format_flow_script(&f1).unwrap_or_else(|e| {
                                        panic!(
                                            "flow {} node failed 2nd format pass: {e}",
                                            path.display()
                                        )
                                    });
                                    assert_eq!(
                                        f1, f2,
                                        "flow {} node format not idempotent",
                                        path.display()
                                    );
                                    checked_nodes += 1;
                                }
                            }
                        }
                    }
                }
            }
            assert!(checked_nodes >= 20, "expected >= 20 example code nodes, checked {checked_nodes}");
        }
    }

    #[test]
    fn completes_items_and_music_discs_with_item_id_metadata() {
        let chest_src = "const b = Build.create('S');\nb.setChest(0, 1, 0, [['dia";
        let rope = Rope::from(chest_src);
        let ctx = EditorNodeContext::default();
        let items = compute_completions(chest_src, &rope, chest_src.len(), &ctx);
        let diamond = items
            .iter()
            .find(|i| crate::completion_popup::completion_item_id(i) == Some("minecraft:diamond"));
        assert!(
            diamond.is_some(),
            "expected minecraft:diamond completion with itemId metadata; got {:?}",
            items.iter().map(|i| &i.label).collect::<Vec<_>>()
        );

        let juke_src = "const b = Build.create('J');\nb.setJukebox(0, 1, 0, 'pig";
        let jrope = Rope::from(juke_src);
        let discs = compute_completions(juke_src, &jrope, juke_src.len(), &ctx);
        let pigstep = discs.iter().find(|i| {
            crate::completion_popup::completion_item_id(i) == Some("minecraft:music_disc_pigstep")
        });
        assert!(
            pigstep.is_some(),
            "expected pigstep disc completion with itemId metadata; got {:?}",
            discs.iter().map(|i| &i.label).collect::<Vec<_>>()
        );
    }

    #[test]
    fn hover_doc_card_resolves_api_calls_and_skips_comments_and_strings() {
        let src = "// b.set in comment\nconst height = input.slider('height', { min: 4, max: 20, default: 7 });\nconst b = Build.create('Beacon');\nb.box(0, 0, 0, 2, 0, 2, 'minecraft:stone_bricks');\nb.set(1, height, 1, 'minecraft:lantern');\nb.setBlock(0, 1, 0, 'stone');\n";
        let ctx = EditorNodeContext::default();

        // Comment word is ignored
        let comment_off = src.find("b.set in comment").unwrap() + 2;
        assert!(compute_hover_doc_card(src, comment_off, &ctx).is_none());

        // String literal is ignored
        let str_off = src.find("lantern").unwrap() + 2;
        assert!(compute_hover_doc_card(src, str_off, &ctx).is_none());

        // input.slider
        let slider_off = src.find("slider").unwrap() + 2;
        let slider = compute_hover_doc_card(src, slider_off, &ctx).expect("hover for input.slider");
        assert!(slider.signature.contains("slider"));

        // Build.create
        let create_off = src.find("create").unwrap() + 2;
        let create = compute_hover_doc_card(src, create_off, &ctx).expect("hover for Build.create");
        assert!(create.signature.contains("create"));

        // b.box
        let box_off = src.find("b.box").unwrap() + 3;
        let box_card = compute_hover_doc_card(src, box_off, &ctx).expect("hover for b.box");
        assert!(box_card.signature.contains("box"));

        // b.set
        let set_off = src.find("b.set(").unwrap() + 3;
        let set_card = compute_hover_doc_card(src, set_off, &ctx).expect("hover for b.set");
        assert!(set_card.signature.contains("set("));

        // b.setBlock (cross-receiver fallback to Sim#setBlock)
        let set_block_off = src.find("setBlock").unwrap() + 3;
        let set_block =
            compute_hover_doc_card(src, set_block_off, &ctx).expect("hover for b.setBlock");
        assert!(set_block.signature.contains("setBlock"));
    }

    #[test]
    fn parse_error_preserves_last_good_inputs_and_reports_diagnostic() {
        use flow_editor_core::flow_doc::{FlowDocument, FlowNode, FlowPosition, FlowType};
        use crate::inputs_view::visible_input_rows;

        let mut doc = FlowDocument {
            id: "script".into(),
            name: "Script".into(),
            format: 3,
            version: None,
            metadata: None,
            interface: None,
            nodes: vec![
                FlowNode {
                    id: "height".into(),
                    node_type: "input".into(),
                    position: FlowPosition { x: 20.0, y: 20.0 },
                    data: serde_json::json!({
                        "field": { "name": "height", "type": { "kind": "number", "min": 4, "max": 24, "default": 10 } },
                        "value": 14
                    }),
                    extra: Default::default(),
                },
                FlowNode {
                    id: "build".into(),
                    node_type: "code".into(),
                    position: FlowPosition { x: 320.0, y: 20.0 },
                    data: serde_json::json!({
                        "label": "Build",
                        "code": "const height = input.slider('height', { min: 4, max: 24, default: 10 });\nreturn { schematic: Build.create('P') };",
                        "contract": { "inputs": { "height": { "kind": "number" } }, "outputs": { "schematic": { "kind": "schematic" } } }
                    }),
                    extra: Default::default(),
                },
            ],
            edges: vec![],
            extra: Default::default(),
        };

        // 1. Mid-typing broken TypeScript -> ParseError, last good `height` (value 14) stays intact!
        let broken = "const value = input.schematic(\"val\nreturn { schematic: Build.create('P') };";
        doc.find_node_mut("build").unwrap().set_code(broken.to_owned());
        let status = sync_script_inputs_if_valid(&mut doc, "build");
        assert!(matches!(status, ScriptInputsSyncStatus::ParseError { errors } if errors > 0));
        let rows_during_err = visible_input_rows(&doc);
        assert_eq!(rows_during_err.len(), 1);
        assert_eq!(rows_during_err[0].field.name, "height");
        assert_eq!(rows_during_err[0].value, Some(serde_json::json!(14)));

        // Analyzer reports the syntax problem so Problems view shows it live.
        let rope = Rope::from(broken);
        let (_, summary) = analyze_flow_script(&rope, &EditorNodeContext::default());
        assert!(summary.errors > 0, "broken script must report parse error");

        // 2. Completing `const value = input.schematic("value");` parses cleanly and updates inputs!
        let fixed = "const value = input.schematic(\"value\");\nreturn { schematic: Build.create('P') };";
        doc.find_node_mut("build").unwrap().set_code(fixed.to_owned());
        let status2 = sync_script_inputs_if_valid(&mut doc, "build");
        match status2 {
            ScriptInputsSyncStatus::Synced(res) => {
                assert!(res.changed);
                assert_eq!(res.added, vec!["value".to_owned()]);
                assert_eq!(res.removed, vec!["height".to_owned()]);
            }
            other => panic!("expected Synced, got {other:?}"),
        }
        let rows_after = visible_input_rows(&doc);
        assert_eq!(rows_after.len(), 1);
        assert_eq!(rows_after[0].field.name, "value");
        assert!(matches!(rows_after[0].field.field_type, FlowType::Schematic { .. }));
    }
}
