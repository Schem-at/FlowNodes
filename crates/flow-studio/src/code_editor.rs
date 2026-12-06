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

use crate::catalog::catalog;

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

/// Summary counts returned by [`analyze_flow_script`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScriptDiagnosticsSummary {
    pub errors: usize,
    pub warnings: usize,
    pub hints: usize,
    pub positions: Vec<Position>,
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
        "Field"
            | "Material"
            | "Build"
            | "Grid"
            | "Schematic"
            | "SchematicUtils"
            | "Blocks"
            | "Calculator"
            | "Noise"
            | "Easing"
            | "Random"
            | "Image"
            | "Vec2"
            | "Vec3"
            | "Vec"
            | "Rom"
            | "Asm"
            | "Progress"
            | "Logger"
            | "Schemati"
            | "Nucleation"
            | "Bytes"
            | "Table"
            | "Mcfunction"
            | "Combinatorics"
            | "Pathfinding"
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
            | "console"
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

const INPUT_MEMBERS: &[ApiEntry] = &[
    ApiEntry {
        name: "slider",
        kind: CompletionItemKind::METHOD,
        signature: "slider(name: string, opts?: { min?: number; max?: number; step?: number; default?: number }): number",
        insert: "slider(",
        doc: "Reads a numeric slider input port. Declares an interactive slider control on the Flow graph.",
    },
    ApiEntry {
        name: "number",
        kind: CompletionItemKind::METHOD,
        signature: "number(name: string, opts?: { min?: number; max?: number; step?: number; default?: number }): number",
        insert: "number(",
        doc: "Reads a numeric input port (integer or floating-point).",
    },
    ApiEntry {
        name: "string",
        kind: CompletionItemKind::METHOD,
        signature: "string(name: string, defaultValue?: string): string",
        insert: "string(",
        doc: "Reads a text string input port.",
    },
    ApiEntry {
        name: "toggle",
        kind: CompletionItemKind::METHOD,
        signature: "toggle(name: string, defaultValue?: boolean): boolean",
        insert: "toggle(",
        doc: "Reads a boolean toggle switch input port.",
    },
    ApiEntry {
        name: "boolean",
        kind: CompletionItemKind::METHOD,
        signature: "boolean(name: string, defaultValue?: boolean): boolean",
        insert: "boolean(",
        doc: "Reads a boolean input port.",
    },
    ApiEntry {
        name: "block",
        kind: CompletionItemKind::METHOD,
        signature: "block(name: string, defaultBlock?: string): string",
        insert: "block(",
        doc: "Reads a Minecraft block ID input (e.g. `'stone_bricks'` or `'minecraft:oak_planks'`).",
    },
    ApiEntry {
        name: "palette",
        kind: CompletionItemKind::METHOD,
        signature: "palette(name: string, defaultPreset?: string): BlockPalette",
        insert: "palette(",
        doc: "Reads a block palette selection input (resolve with `Blocks.palette(...)`).",
    },
    ApiEntry {
        name: "enum",
        kind: CompletionItemKind::METHOD,
        signature: "enum(name: string, options: string[], defaultValue?: string): string",
        insert: "enum(",
        doc: "Reads an enumerated choice input.",
    },
    ApiEntry {
        name: "vec3",
        kind: CompletionItemKind::METHOD,
        signature: "vec3(name: string, defaultValue?: [number, number, number]): Vec3",
        insert: "vec3(",
        doc: "Reads a 3D coordinate `[x, y, z]` input.",
    },
    ApiEntry {
        name: "field",
        kind: CompletionItemKind::METHOD,
        signature: "field(name: string): Field | undefined",
        insert: "field(",
        doc: "Reads a signed-distance or noise `Field` wired from an upstream node.",
    },
    ApiEntry {
        name: "build",
        kind: CompletionItemKind::METHOD,
        signature: "build(name: string): Schematic",
        insert: "build(",
        doc: "Reads a mutable Nucleation `Build` / `Schematic` wired from an upstream node.",
    },
    ApiEntry {
        name: "schematic",
        kind: CompletionItemKind::METHOD,
        signature: "schematic(name: string): Schematic",
        insert: "schematic(",
        doc: "Reads a `Schematic` value from a connected input port or file.",
    },
    ApiEntry {
        name: "grid",
        kind: CompletionItemKind::METHOD,
        signature: "grid(name: string): Grid",
        insert: "grid(",
        doc: "Reads a 2D heightmap/scalar `Grid` from an upstream node.",
    },
    ApiEntry {
        name: "image",
        kind: CompletionItemKind::METHOD,
        signature: "image(name: string): PixelImage",
        insert: "image(",
        doc: "Reads an image asset input.",
    },
    ApiEntry {
        name: "file",
        kind: CompletionItemKind::METHOD,
        signature: "file(name: string): ToolFile",
        insert: "file(",
        doc: "Reads a binary or text file input.",
    },
    ApiEntry {
        name: "any",
        kind: CompletionItemKind::METHOD,
        signature: "any(name: string): any",
        insert: "any(",
        doc: "Reads any dynamically typed input value from a port.",
    },
];

const FIELD_STATIC_MEMBERS: &[ApiEntry] = &[
    ApiEntry {
        name: "sphere",
        kind: CompletionItemKind::METHOD,
        signature: "Field.sphere(radius: number): Field",
        insert: "sphere(",
        doc: "Creates a 3D signed-distance sphere field centered at the origin.",
    },
    ApiEntry {
        name: "box",
        kind: CompletionItemKind::METHOD,
        signature: "Field.box(hx: number, hy: number, hz: number, round?: number): Field",
        insert: "box(",
        doc: "Creates a 3D SDF box field with half-extents `(hx, hy, hz)` and optional edge rounding.",
    },
    ApiEntry {
        name: "cylinder",
        kind: CompletionItemKind::METHOD,
        signature: "Field.cylinder(radius: number, height: number): Field",
        insert: "cylinder(",
        doc: "Creates a vertical 3D SDF cylinder field.",
    },
    ApiEntry {
        name: "capsule",
        kind: CompletionItemKind::METHOD,
        signature: "Field.capsule(ax, ay, az, bx, by, bz, radius): Field",
        insert: "capsule(",
        doc: "Creates a 3D SDF capsule between two points.",
    },
    ApiEntry {
        name: "torus",
        kind: CompletionItemKind::METHOD,
        signature: "Field.torus(majorRadius: number, minorRadius: number): Field",
        insert: "torus(",
        doc: "Creates a 3D SDF torus centered on the XZ plane.",
    },
    ApiEntry {
        name: "cone",
        kind: CompletionItemKind::METHOD,
        signature: "Field.cone(radius: number, height: number): Field",
        insert: "cone(",
        doc: "Creates a 3D SDF cone field.",
    },
    ApiEntry {
        name: "perlin2",
        kind: CompletionItemKind::METHOD,
        signature: "Field.perlin2(frequency: number, seed?: number, octaves?: number): Field",
        insert: "perlin2(",
        doc: "Creates a 2D fractal Perlin noise field (ideal for `Grid.fromField(...)`).",
    },
    ApiEntry {
        name: "perlin3",
        kind: CompletionItemKind::METHOD,
        signature: "Field.perlin3(frequency: number, seed?: number, octaves?: number): Field",
        insert: "perlin3(",
        doc: "Creates a 3D fractal Perlin noise field for caves, clouds, and terrain.",
    },
    ApiEntry {
        name: "simplex2",
        kind: CompletionItemKind::METHOD,
        signature: "Field.simplex2(frequency: number, seed?: number, octaves?: number): Field",
        insert: "simplex2(",
        doc: "Creates a 2D simplex noise field.",
    },
    ApiEntry {
        name: "simplex3",
        kind: CompletionItemKind::METHOD,
        signature: "Field.simplex3(frequency: number, seed?: number, octaves?: number): Field",
        insert: "simplex3(",
        doc: "Creates a 3D simplex noise field.",
    },
    ApiEntry {
        name: "worley",
        kind: CompletionItemKind::METHOD,
        signature: "Field.worley(frequency: number, seed?: number): Field",
        insert: "worley(",
        doc: "Creates a cellular / Worley Voronoi distance field.",
    },
    ApiEntry {
        name: "create",
        kind: CompletionItemKind::METHOD,
        signature: "Field.create(width: number, height: number, fn?: number | ((x, z) => number)): FieldData",
        insert: "create(",
        doc: "Creates a 2D numeric `FieldData` array.",
    },
    ApiEntry {
        name: "fromNoise",
        kind: CompletionItemKind::METHOD,
        signature: "Field.fromNoise(width: number, height: number, options?: FractalNoiseOptions): FieldData",
        insert: "fromNoise(",
        doc: "Generates a 2D `FieldData` heightmap directly from fractal noise.",
    },
    ApiEntry {
        name: "normalize",
        kind: CompletionItemKind::METHOD,
        signature: "Field.normalize(field: FieldData, lo?: number, hi?: number): FieldData",
        insert: "normalize(",
        doc: "Rescales a 2D `FieldData` into `[lo, hi]` (default `0..1`).",
    },
    ApiEntry {
        name: "terrace",
        kind: CompletionItemKind::METHOD,
        signature: "Field.terrace(field: FieldData, steps: number): FieldData",
        insert: "terrace(",
        doc: "Quantizes a 2D field into stepped contour terraces.",
    },
    ApiEntry {
        name: "toTerrain",
        kind: CompletionItemKind::METHOD,
        signature: "Field.toTerrain(field: FieldData, options?: { maxHeight?: number; surface?: string; fill?: string }): Schematic",
        insert: "toTerrain(",
        doc: "Converts a 2D height field into a Minecraft terrain `Schematic`.",
    },
    ApiEntry {
        name: "toImage",
        kind: CompletionItemKind::METHOD,
        signature: "Field.toImage(field: FieldData, palette?: string): Image",
        insert: "toImage(",
        doc: "Renders a 2D field to a color-mapped `Image`.",
    },
];

const FIELD_INSTANCE_MEMBERS: &[ApiEntry] = &[
    ApiEntry {
        name: "smoothUnion",
        kind: CompletionItemKind::METHOD,
        signature: "smoothUnion(other: Field, k: number): Field",
        insert: "smoothUnion(",
        doc: "Smooth polynomial CSG union with blend radius `k`.",
    },
    ApiEntry {
        name: "smoothSubtract",
        kind: CompletionItemKind::METHOD,
        signature: "smoothSubtract(other: Field, k: number): Field",
        insert: "smoothSubtract(",
        doc: "Smooth CSG subtraction with blend radius `k`.",
    },
    ApiEntry {
        name: "smoothIntersect",
        kind: CompletionItemKind::METHOD,
        signature: "smoothIntersect(other: Field, k: number): Field",
        insert: "smoothIntersect(",
        doc: "Smooth CSG intersection with blend radius `k`.",
    },
    ApiEntry {
        name: "union",
        kind: CompletionItemKind::METHOD,
        signature: "union(other: Field): Field",
        insert: "union(",
        doc: "Sharp CSG union (`min(a, b)`).",
    },
    ApiEntry {
        name: "subtract",
        kind: CompletionItemKind::METHOD,
        signature: "subtract(other: Field): Field",
        insert: "subtract(",
        doc: "Sharp CSG subtraction (`max(a, -b)`).",
    },
    ApiEntry {
        name: "intersect",
        kind: CompletionItemKind::METHOD,
        signature: "intersect(other: Field): Field",
        insert: "intersect(",
        doc: "Sharp CSG intersection (`max(a, b)`).",
    },
    ApiEntry {
        name: "translate",
        kind: CompletionItemKind::METHOD,
        signature: "translate(dx: number, dy: number, dz: number): Field",
        insert: "translate(",
        doc: "Translates the field by `(dx, dy, dz)` blocks.",
    },
    ApiEntry {
        name: "scale",
        kind: CompletionItemKind::METHOD,
        signature: "scale(factor: number): Field",
        insert: "scale(",
        doc: "Uniformly scales the SDF field.",
    },
    ApiEntry {
        name: "rotate",
        kind: CompletionItemKind::METHOD,
        signature: "rotate(rx: number, ry: number, rz: number): Field",
        insert: "rotate(",
        doc: "Rotates the field around X/Y/Z axes.",
    },
    ApiEntry {
        name: "shell",
        kind: CompletionItemKind::METHOD,
        signature: "shell(thickness: number): Field",
        insert: "shell(",
        doc: "Hollows the SDF into a surface shell of the given block thickness.",
    },
    ApiEntry {
        name: "offset",
        kind: CompletionItemKind::METHOD,
        signature: "offset(delta: number): Field",
        insert: "offset(",
        doc: "Expands (`delta > 0`) or erodes (`delta < 0`) the SDF surface.",
    },
    ApiEntry {
        name: "voxelize",
        kind: CompletionItemKind::METHOD,
        signature: "voxelize(material: Material | string, opts?: { name?: string; bounds?: [number, number, number, number, number, number] }): Schematic",
        insert: "voxelize(",
        doc: "Evaluates the SDF into a native Nucleation `Schematic` painted with `material`.",
    },
];

const MATERIAL_MEMBERS: &[ApiEntry] = &[
    ApiEntry {
        name: "oklabGradient",
        kind: CompletionItemKind::METHOD,
        signature: "Material.oklabGradient(fromHex: string, toHex: string, opts?: { family?: string; axis?: 'x' | 'y' | 'z'; min?: number; max?: number; dither?: boolean }): Material",
        insert: "oklabGradient(",
        doc: "Perceptually smooth OKLab color gradient across Minecraft blocks (supports `'concrete'`, `'terracotta'`, `'wool'`, `'stone'`, dithering, and axis bounds).",
    },
    ApiEntry {
        name: "solid",
        kind: CompletionItemKind::METHOD,
        signature: "Material.solid(blockId: string): Material",
        insert: "solid(",
        doc: "Uniform single-block material (e.g. `Material.solid('stone_bricks')`).",
    },
    ApiEntry {
        name: "noise",
        kind: CompletionItemKind::METHOD,
        signature: "Material.noise(blocks: string[], opts?: { frequency?: number; seed?: number }): Material",
        insert: "noise(",
        doc: "3D noise-blended multi-block material for natural stone/moss variation.",
    },
    ApiEntry {
        name: "gradient",
        kind: CompletionItemKind::METHOD,
        signature: "Material.gradient(blocks: string[], opts?: { axis?: 'x' | 'y' | 'z'; min?: number; max?: number; dither?: boolean }): Material",
        insert: "gradient(",
        doc: "Gradient across an explicit ordered list of Minecraft block IDs.",
    },
    ApiEntry {
        name: "checker",
        kind: CompletionItemKind::METHOD,
        signature: "Material.checker(blockA: string, blockB: string, scale?: number): Material",
        insert: "checker(",
        doc: "3D checkerboard pattern alternating between two blocks.",
    },
    ApiEntry {
        name: "stripes",
        kind: CompletionItemKind::METHOD,
        signature: "Material.stripes(blocks: string[], opts?: { axis?: 'x' | 'y' | 'z'; width?: number }): Material",
        insert: "stripes(",
        doc: "Banded strata / striped block material along an axis.",
    },
];

const BUILD_STATIC_MEMBERS: &[ApiEntry] = &[
    ApiEntry {
        name: "create",
        kind: CompletionItemKind::METHOD,
        signature: "Build.create(name?: string): Build",
        insert: "create(",
        doc: "Creates a new empty native Nucleation `Build` / `Schematic` workspace.",
    },
    ApiEntry {
        name: "fromData",
        kind: CompletionItemKind::METHOD,
        signature: "Build.fromData(bytes: Uint8Array): Build",
        insert: "fromData(",
        doc: "Decodes a `.litematic`, `.schem`, or `.schematic` binary buffer into a `Build`.",
    },
];

const SCHEMATIC_INSTANCE_MEMBERS: &[ApiEntry] = &[
    ApiEntry {
        name: "box",
        kind: CompletionItemKind::METHOD,
        signature: "box(x0, y0, z0, x1, y1, z1, block: string): this",
        insert: "box(",
        doc: "Fills a solid axis-aligned cuboid from `(x0,y0,z0)` to `(x1,y1,z1)` inclusive.",
    },
    ApiEntry {
        name: "walls",
        kind: CompletionItemKind::METHOD,
        signature: "walls(x0, y0, z0, x1, y1, z1, block: string): this",
        insert: "walls(",
        doc: "Builds the four vertical perimeter walls of a cuboid (open top & bottom).",
    },
    ApiEntry {
        name: "hollowBox",
        kind: CompletionItemKind::METHOD,
        signature: "hollowBox(x0, y0, z0, x1, y1, z1, block: string): this",
        insert: "hollowBox(",
        doc: "Builds a 6-sided hollow cuboid shell.",
    },
    ApiEntry {
        name: "fill",
        kind: CompletionItemKind::METHOD,
        signature: "fill(x0, y0, z0, x1, y1, z1, block: string): this",
        insert: "fill(",
        doc: "Fills a cuboid region with `block`.",
    },
    ApiEntry {
        name: "fillExpr",
        kind: CompletionItemKind::METHOD,
        signature: "fillExpr(bounds: [x0, y0, z0, x1, y1, z1], expr: string, palette: string[]): this",
        insert: "fillExpr(",
        doc: "Native fast expression evaluator over a 3D bounding box; return palette index (`0..n-1`) or `-1` for air.",
    },
    ApiEntry {
        name: "fillColumn",
        kind: CompletionItemKind::METHOD,
        signature: "fillColumn(x, z, y0, y1, block: string): this",
        insert: "fillColumn(",
        doc: "Fills a vertical column from `y0` to `y1`.",
    },
    ApiEntry {
        name: "fillPlane",
        kind: CompletionItemKind::METHOD,
        signature: "fillPlane(x0, z0, x1, z1, y, block: string): this",
        insert: "fillPlane(",
        doc: "Fills a flat horizontal XZ rectangle at height `y`.",
    },
    ApiEntry {
        name: "line",
        kind: CompletionItemKind::METHOD,
        signature: "line(x0, y0, z0, x1, y1, z1, block: string): this",
        insert: "line(",
        doc: "Draws a 3D voxel line segment between two coordinates.",
    },
    ApiEntry {
        name: "sphere",
        kind: CompletionItemKind::METHOD,
        signature: "sphere(cx, cy, cz, radius, block: string, hollow?: boolean): this",
        insert: "sphere(",
        doc: "Places a solid or hollow voxel sphere.",
    },
    ApiEntry {
        name: "cylinder",
        kind: CompletionItemKind::METHOD,
        signature: "cylinder(cx, cy, cz, radius, height, block: string, hollow?: boolean): this",
        insert: "cylinder(",
        doc: "Places a vertical voxel cylinder.",
    },
    ApiEntry {
        name: "set",
        kind: CompletionItemKind::METHOD,
        signature: "set(x: number, y: number, z: number, block: string): this",
        insert: "set(",
        doc: "Sets a single block at `(x, y, z)`.",
    },
    ApiEntry {
        name: "set_block",
        kind: CompletionItemKind::METHOD,
        signature: "set_block(x: number, y: number, z: number, block: string): void",
        insert: "set_block(",
        doc: "Low-level single block setter.",
    },
    ApiEntry {
        name: "get_block",
        kind: CompletionItemKind::METHOD,
        signature: "get_block(x: number, y: number, z: number): string | null",
        insert: "get_block(",
        doc: "Returns the block ID at `(x, y, z)` or `null` if air/out-of-bounds.",
    },
    ApiEntry {
        name: "paste",
        kind: CompletionItemKind::METHOD,
        signature: "paste(other: Schematic, dx?: number, dy?: number, dz?: number, opts?: { skipAir?: boolean }): this",
        insert: "paste(",
        doc: "Pastes another schematic/build into this one at offset `(dx, dy, dz)`.",
    },
    ApiEntry {
        name: "merge",
        kind: CompletionItemKind::METHOD,
        signature: "merge(other: Schematic, options?: { at?: Vec3; skipAir?: boolean }): this",
        insert: "merge(",
        doc: "Merges another schematic with optional position and air-skipping.",
    },
    ApiEntry {
        name: "clone",
        kind: CompletionItemKind::METHOD,
        signature: "clone(): Schematic",
        insert: "clone()",
        doc: "Returns a deep copy of this schematic.",
    },
    ApiEntry {
        name: "mirror",
        kind: CompletionItemKind::METHOD,
        signature: "mirror(axis: 'x' | 'y' | 'z'): Schematic",
        insert: "mirror(",
        doc: "Returns a new schematic mirrored across the given axis.",
    },
    ApiEntry {
        name: "rotate",
        kind: CompletionItemKind::METHOD,
        signature: "rotate(degrees: number): Schematic",
        insert: "rotate(",
        doc: "Returns a new schematic rotated around Y by multiples of 90°.",
    },
    ApiEntry {
        name: "blockCount",
        kind: CompletionItemKind::METHOD,
        signature: "blockCount(): number",
        insert: "blockCount()",
        doc: "Returns total count of non-air blocks placed in this schematic.",
    },
    ApiEntry {
        name: "counts",
        kind: CompletionItemKind::METHOD,
        signature: "counts(includeAir?: boolean): Array<[string, number]>",
        insert: "counts(",
        doc: "Returns block frequency histogram sorted descending.",
    },
    ApiEntry {
        name: "blockCounts",
        kind: CompletionItemKind::METHOD,
        signature: "blockCounts(): Map<string, number>",
        insert: "blockCounts()",
        doc: "Returns a `Map<blockId, count>` of all placed blocks.",
    },
    ApiEntry {
        name: "blocks",
        kind: CompletionItemKind::METHOD,
        signature: "blocks(options?: { includeAir?: boolean }): SchematicBlock[]",
        insert: "blocks(",
        doc: "Iterates all blocks as `{ x, y, z, name }` records.",
    },
    ApiEntry {
        name: "bounds",
        kind: CompletionItemKind::PROPERTY,
        signature: "readonly bounds: { width, height, depth, min, max }",
        insert: "bounds",
        doc: "Bounding box dimensions and min/max coordinates of the schematic.",
    },
    ApiEntry {
        name: "heightmap",
        kind: CompletionItemKind::METHOD,
        signature: "heightmap(): { height: number[][]; surface: string[][] }",
        insert: "heightmap()",
        doc: "Computes top-most block Y elevation and surface block per `(x, z)` column.",
    },
];

const GRID_STATIC_MEMBERS: &[ApiEntry] = &[
    ApiEntry {
        name: "fromField",
        kind: CompletionItemKind::METHOD,
        signature: "Grid.fromField(field: Field, width: number, depth: number): Grid",
        insert: "fromField(",
        doc: "Samples a 2D noise/SDF `Field` onto a `width × depth` native scalar `Grid`.",
    },
    ApiEntry {
        name: "create",
        kind: CompletionItemKind::METHOD,
        signature: "Grid.create<T>(width: number, height: number, value: T | ((x, z) => T)): T[][]",
        insert: "create(",
        doc: "Creates a 2D array grid filled by value or `(x, z)` callback.",
    },
    ApiEntry {
        name: "bfs",
        kind: CompletionItemKind::METHOD,
        signature: "Grid.bfs(grid, start: { x, z }, goal: { x, z }, passable: (x, z) => boolean): GridCell[] | null",
        insert: "bfs(",
        doc: "Breadth-first shortest path on a 2D grid.",
    },
    ApiEntry {
        name: "neighbors4",
        kind: CompletionItemKind::METHOD,
        signature: "Grid.neighbors4(grid, x: number, z: number): GridCell[]",
        insert: "neighbors4(",
        doc: "Returns orthogonal 4-connected neighbor cells inside grid bounds.",
    },
    ApiEntry {
        name: "neighbors8",
        kind: CompletionItemKind::METHOD,
        signature: "Grid.neighbors8(grid, x: number, z: number): GridCell[]",
        insert: "neighbors8(",
        doc: "Returns 8-connected neighbor cells inside grid bounds.",
    },
];

const GRID_INSTANCE_MEMBERS: &[ApiEntry] = &[
    ApiEntry {
        name: "normalize",
        kind: CompletionItemKind::METHOD,
        signature: "normalize(): Grid",
        insert: "normalize()",
        doc: "Normalizes all grid values linearly into `[0, 1]`.",
    },
    ApiEntry {
        name: "erode",
        kind: CompletionItemKind::METHOD,
        signature: "erode(iterations: number, rate?: number, deposition?: number): Grid",
        insert: "erode(",
        doc: "Runs hydraulic/thermal terrain erosion over the heightmap.",
    },
    ApiEntry {
        name: "terrace",
        kind: CompletionItemKind::METHOD,
        signature: "terrace(steps: number): Grid",
        insert: "terrace(",
        doc: "Quantizes elevations into stepped contour terraces.",
    },
    ApiEntry {
        name: "blur",
        kind: CompletionItemKind::METHOD,
        signature: "blur(radius?: number): Grid",
        insert: "blur(",
        doc: "Smooths the 2D scalar grid with a box/Gaussian kernel.",
    },
    ApiEntry {
        name: "clamp",
        kind: CompletionItemKind::METHOD,
        signature: "clamp(min: number, max: number): Grid",
        insert: "clamp(",
        doc: "Clamps grid entries into `[min, max]`.",
    },
    ApiEntry {
        name: "get",
        kind: CompletionItemKind::METHOD,
        signature: "get(x: number, z: number): number",
        insert: "get(",
        doc: "Reads the scalar elevation at `(x, z)`.",
    },
    ApiEntry {
        name: "set",
        kind: CompletionItemKind::METHOD,
        signature: "set(x: number, z: number, value: number): this",
        insert: "set(",
        doc: "Writes a scalar value at `(x, z)`.",
    },
    ApiEntry {
        name: "toArray",
        kind: CompletionItemKind::METHOD,
        signature: "toArray(): number[]",
        insert: "toArray()",
        doc: "Copies the entire grid into a flat row-major JS array in one fast native call (`z * width + x`).",
    },
    ApiEntry {
        name: "fromArray",
        kind: CompletionItemKind::METHOD,
        signature: "Grid.fromArray(width: number, height: number, values: number[]): Grid",
        insert: "fromArray(",
        doc: "Builds a native `Grid` from a flat row-major array in one bulk call.",
    },
    ApiEntry {
        name: "toBiomes",
        kind: CompletionItemKind::METHOD,
        signature: "toBiomes(moisture: Grid, opts: { amplitude: number; waterY?: number; biomes: BiomeRule[] }): Schematic",
        insert: "toBiomes(",
        doc: "Extrudes elevation + moisture grids into a multi-biome Minecraft terrain `Schematic`.",
    },
    ApiEntry {
        name: "toImage",
        kind: CompletionItemKind::METHOD,
        signature: "toImage(palette?: 'terrain' | 'viridis' | 'grayscale' | 'magma'): Image",
        insert: "toImage(",
        doc: "Renders the grid heightmap to an image.",
    },
];

const BLOCKS_MEMBERS: &[ApiEntry] = &[
    ApiEntry {
        name: "palette",
        kind: CompletionItemKind::METHOD,
        signature: "Blocks.palette(choice?: Partial<BlockPalette>): ResolvedPalette",
        insert: "palette(",
        doc: "Resolves a `BlockPalette` preset + include/exclude/replace rules against Nucleation.",
    },
    ApiEntry {
        name: "image",
        kind: CompletionItemKind::METHOD,
        signature: "Blocks.image(file: unknown, width?: number): Promise<PixelImage>",
        insert: "image(",
        doc: "Decodes and optionally resizes an uploaded image into RGBA `PixelImage`.",
    },
    ApiEntry {
        name: "skin",
        kind: CompletionItemKind::METHOD,
        signature: "Blocks.skin(username: string): Promise<SkinProfile>",
        insert: "skin(",
        doc: "Fetches a Minecraft player's skin texture and slim/classic model metadata.",
    },
    ApiEntry {
        name: "pixelArt",
        kind: CompletionItemKind::METHOD,
        signature: "Blocks.pixelArt(image: PixelImage, palette: ResolvedPalette, orientation?: string, dither?: boolean): Schematic",
        insert: "pixelArt(",
        doc: "Converts a `PixelImage` into a Minecraft block pixel-art `Schematic`.",
    },
    ApiEntry {
        name: "statue",
        kind: CompletionItemKind::METHOD,
        signature: "Blocks.statue(skin: SkinProfile, palette: ResolvedPalette, scale?: number, overlay?: string, parts?: string[]): Schematic",
        insert: "statue(",
        doc: "Builds a 3D Minecraft player statue schematic from a `SkinProfile`.",
    },
    ApiEntry {
        name: "measure",
        kind: CompletionItemKind::METHOD,
        signature: "Blocks.measure(schematic): { dimensions, block_count, blocks_used, palette_size, placed }",
        insert: "measure(",
        doc: "Computes dimensions and material bill-of-quantities for a schematic.",
    },
    ApiEntry {
        name: "export",
        kind: CompletionItemKind::METHOD,
        signature: "Blocks.export(schematic, format?: 'litematic' | 'schem' | 'nbt'): { base64, format }",
        insert: "export(",
        doc: "Serializes a schematic into the chosen Minecraft schematic format.",
    },
];

const CALCULATOR_MEMBERS: &[ApiEntry] = &[
    ApiEntry {
        name: "clamp",
        kind: CompletionItemKind::METHOD,
        signature: "Calculator.clamp(value: number, min: number, max: number): number",
        insert: "clamp(",
        doc: "Clamps `value` to `[min, max]`.",
    },
    ApiEntry {
        name: "lerp",
        kind: CompletionItemKind::METHOD,
        signature: "Calculator.lerp(a: number, b: number, t: number): number",
        insert: "lerp(",
        doc: "Linearly interpolates between `a` and `b` by `t`.",
    },
    ApiEntry {
        name: "remap",
        kind: CompletionItemKind::METHOD,
        signature: "Calculator.remap(value, inMin, inMax, outMin, outMax): number",
        insert: "remap(",
        doc: "Maps `value` from `[inMin, inMax]` into `[outMin, outMax]`.",
    },
    ApiEntry {
        name: "distance2D",
        kind: CompletionItemKind::METHOD,
        signature: "Calculator.distance2D(x1, y1, x2, y2): number",
        insert: "distance2D(",
        doc: "Euclidean distance in 2D.",
    },
    ApiEntry {
        name: "distance3D",
        kind: CompletionItemKind::METHOD,
        signature: "Calculator.distance3D(x1, y1, z1, x2, y2, z2): number",
        insert: "distance3D(",
        doc: "Euclidean distance in 3D.",
    },
    ApiEntry {
        name: "degToRad",
        kind: CompletionItemKind::METHOD,
        signature: "Calculator.degToRad(degrees: number): number",
        insert: "degToRad(",
        doc: "Converts degrees to radians.",
    },
    ApiEntry {
        name: "radToDeg",
        kind: CompletionItemKind::METHOD,
        signature: "Calculator.radToDeg(radians: number): number",
        insert: "radToDeg(",
        doc: "Converts radians to degrees.",
    },
];

const NOISE_MEMBERS: &[ApiEntry] = &[
    ApiEntry {
        name: "get2D",
        kind: CompletionItemKind::METHOD,
        signature: "Noise.get2D(x: number, y: number, frequency?: number): number",
        insert: "get2D(",
        doc: "2D coherent noise in `[-1, 1]`.",
    },
    ApiEntry {
        name: "get3D",
        kind: CompletionItemKind::METHOD,
        signature: "Noise.get3D(x: number, y: number, z: number, frequency?: number): number",
        insert: "get3D(",
        doc: "3D coherent noise in `[-1, 1]`.",
    },
    ApiEntry {
        name: "getFractal2D",
        kind: CompletionItemKind::METHOD,
        signature: "Noise.getFractal2D(x, y, opts?: { octaves?, frequency?, lacunarity?, persistence? }): number",
        insert: "getFractal2D(",
        doc: "Multi-octave fractal 2D noise.",
    },
    ApiEntry {
        name: "getFractal3D",
        kind: CompletionItemKind::METHOD,
        signature: "Noise.getFractal3D(x, y, z, opts?: FractalNoiseOptions): number",
        insert: "getFractal3D(",
        doc: "Multi-octave fractal 3D noise.",
    },
    ApiEntry {
        name: "worley",
        kind: CompletionItemKind::METHOD,
        signature: "Noise.worley(x, y, opts?: { frequency?, jitter? }): number",
        insert: "worley(",
        doc: "2D Worley / Voronoi cellular noise.",
    },
];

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

const TOP_LEVEL_GLOBALS: &[ApiEntry] = &[
    ApiEntry { name: "input", kind: CompletionItemKind::VARIABLE, signature: "const input: FlowInputReader", insert: "input.", doc: "Reads typed inputs and upstream wired ports (`input.slider(...)`, `input.field(...)`, `input.build(...)`, `input.block(...)`)." },
    ApiEntry { name: "progress", kind: CompletionItemKind::FUNCTION, signature: "progress(fraction: number, message?: string): void", insert: "progress(", doc: "Reports node execution progress (`0.0..1.0`) with a live status line." },
    ApiEntry { name: "Field", kind: CompletionItemKind::CLASS, signature: "declare const Field", insert: "Field.", doc: "3D Signed-Distance Field (SDF) & fractal noise primitives (`Field.sphere`, `Field.box`, `Field.perlin2`, ...)." },
    ApiEntry { name: "Material", kind: CompletionItemKind::CLASS, signature: "declare const Material", insert: "Material.", doc: "Procedural voxel materials for `field.voxelize(mat)` (`Material.oklabGradient`, `Material.solid`, `Material.noise`)." },
    ApiEntry { name: "Build", kind: CompletionItemKind::CLASS, signature: "declare const Build", insert: "Build.", doc: "Native Nucleation schematic builder (`Build.create('name')`)." },
    ApiEntry { name: "Grid", kind: CompletionItemKind::CLASS, signature: "declare const Grid", insert: "Grid.", doc: "2D scalar heightmap & erosion grid (`Grid.fromField`, `.erode`, `.toBiomes`)." },
    ApiEntry { name: "Schematic", kind: CompletionItemKind::CLASS, signature: "declare class Schematic", insert: "Schematic", doc: "Minecraft schematic container with voxel geometry, transforms, and counts." },
    ApiEntry { name: "Blocks", kind: CompletionItemKind::MODULE, signature: "declare const Blocks", insert: "Blocks.", doc: "Palette resolution, skins, pixel art, statues, measurement, and export helpers." },
    ApiEntry { name: "Palette", kind: CompletionItemKind::CLASS, signature: "declare class Palette", insert: "Palette.", doc: "Minecraft block palettes (`concrete`, `wool`, `terracotta`, `wood`, `fromBlocks`, `gradient`, `blocks`, `sorted`)." },
    ApiEntry { name: "Calculator", kind: CompletionItemKind::MODULE, signature: "declare const Calculator", insert: "Calculator.", doc: "Math & interpolation utilities (`clamp`, `lerp`, `remap`, `distance3D`)." },
    ApiEntry { name: "Noise", kind: CompletionItemKind::MODULE, signature: "declare const Noise", insert: "Noise.", doc: "2D/3D Perlin, fractal, and Worley cellular noise generators." },
    ApiEntry { name: "Random", kind: CompletionItemKind::MODULE, signature: "declare const Random", insert: "Random.", doc: "Deterministic seeded RNG, hashing, `int`, `pick`, and `shuffle`." },
    ApiEntry { name: "Image", kind: CompletionItemKind::CLASS, signature: "declare class Image", insert: "Image.", doc: "RGBA pixel buffer creation, ramps, and field-to-image colormaps." },
    ApiEntry { name: "Vec2", kind: CompletionItemKind::CLASS, signature: "class Vec2(x?, y?)", insert: "Vec2", doc: "2D vector class." },
    ApiEntry { name: "Vec3", kind: CompletionItemKind::CLASS, signature: "class Vec3(x?, y?, z?)", insert: "Vec3", doc: "3D vector class / `[x, y, z]` tuple." },
    ApiEntry { name: "Rom", kind: CompletionItemKind::MODULE, signature: "declare const Rom", insert: "Rom.", doc: "ISA-agnostic ROM data encoding & spatial placement layout." },
    ApiEntry { name: "Asm", kind: CompletionItemKind::MODULE, signature: "declare const Asm", insert: "Asm.", doc: "Declarative two-pass assembler construction kit (`Asm.define`)." },
    ApiEntry { name: "Progress", kind: CompletionItemKind::MODULE, signature: "declare const Progress", insert: "Progress.", doc: "Structured progress reporting (`report`, `step`, `tick`, `log`)." },
    ApiEntry { name: "Logger", kind: CompletionItemKind::MODULE, signature: "declare const Logger", insert: "Logger.", doc: "Runtime logging (`log`, `warn`, `error`, `debug`)." },
    ApiEntry { name: "Schemati", kind: CompletionItemKind::MODULE, signature: "declare const Schemati", insert: "Schemati.", doc: "Schemat.io platform API (`searchSchematics`, `loadSchematic`, `getTags`)." },
    ApiEntry { name: "Math", kind: CompletionItemKind::MODULE, signature: "Math", insert: "Math.", doc: "Standard JavaScript Math object." },
    ApiEntry { name: "const", kind: CompletionItemKind::KEYWORD, signature: "const name = value;", insert: "const ", doc: "Declares a block-scoped constant binding." },
    ApiEntry { name: "let", kind: CompletionItemKind::KEYWORD, signature: "let name = value;", insert: "let ", doc: "Declares a mutable block-scoped variable." },
    ApiEntry { name: "else", kind: CompletionItemKind::KEYWORD, signature: "else { ... }", insert: "else {\n  \n}", doc: "Alternative branch for an `if` statement." },
    ApiEntry { name: "while", kind: CompletionItemKind::KEYWORD, signature: "while (condition) { ... }", insert: "while (condition) {\n  \n}", doc: "While loop statement." },
];

const PALETTE_STATIC_MEMBERS: &[ApiEntry] = &[
    ApiEntry { name: "gradient", kind: CompletionItemKind::METHOD, signature: "Palette.gradient(from: string, to: string, steps?: number, family?: string): string[]", insert: "gradient('minecraft:deepslate', 'minecraft:white_concrete', 6, 'solid')", doc: "Generates a smooth Oklab array of Minecraft block IDs between two blocks or hex colours." },
    ApiEntry { name: "fromBlocks", kind: CompletionItemKind::METHOD, signature: "Palette.fromBlocks(blocks: string[]): Palette", insert: "fromBlocks(['minecraft:stone', 'minecraft:andesite'])", doc: "Creates a custom Palette from an array of Minecraft block IDs." },
    ApiEntry { name: "concrete", kind: CompletionItemKind::METHOD, signature: "Palette.concrete(): Palette", insert: "concrete()", doc: "All 16 concrete blocks." },
    ApiEntry { name: "wool", kind: CompletionItemKind::METHOD, signature: "Palette.wool(): Palette", insert: "wool()", doc: "All 16 wool blocks." },
    ApiEntry { name: "terracotta", kind: CompletionItemKind::METHOD, signature: "Palette.terracotta(): Palette", insert: "terracotta()", doc: "Terracotta and dyed terracotta blocks." },
    ApiEntry { name: "wood", kind: CompletionItemKind::METHOD, signature: "Palette.wood(): Palette", insert: "wood()", doc: "Wood planks and log building blocks." },
    ApiEntry { name: "grayscale", kind: CompletionItemKind::METHOD, signature: "Palette.grayscale(): Palette", insert: "grayscale()", doc: "Monochrome neutral gray, black, and white building blocks." },
    ApiEntry { name: "solid", kind: CompletionItemKind::METHOD, signature: "Palette.solid(): Palette", insert: "solid()", doc: "All opaque full-cube building blocks." },
    ApiEntry { name: "all", kind: CompletionItemKind::METHOD, signature: "Palette.all(): Palette", insert: "all()", doc: "Full buildable Minecraft block palette." },
];

const PALETTE_INSTANCE_MEMBERS: &[ApiEntry] = &[
    ApiEntry { name: "blocks", kind: CompletionItemKind::METHOD, signature: "blocks(): string[]", insert: "blocks()", doc: "Returns all Minecraft block IDs in this palette as a string array." },
    ApiEntry { name: "ids", kind: CompletionItemKind::METHOD, signature: "ids(): string[]", insert: "ids()", doc: "Alias for `blocks()`: returns all block IDs in this palette." },
    ApiEntry { name: "sorted", kind: CompletionItemKind::METHOD, signature: "sorted(by?: 'lightness' | 'light_to_dark' | 'hue' | 'name'): string[]", insert: "sorted('lightness')", doc: "Returns this palette's block IDs ordered perceptually by Oklab lightness, hue, or name." },
    ApiEntry { name: "gradient", kind: CompletionItemKind::METHOD, signature: "gradient(from: string, to: string, steps?: number): string[]", insert: "gradient('minecraft:black_wool', 'minecraft:white_wool', 6)", doc: "Generates an Oklab gradient of `steps` blocks drawn from this palette." },
    ApiEntry { name: "closest", kind: CompletionItemKind::METHOD, signature: "closest(r: number, g: number, b: number): string", insert: "closest(128, 128, 128)", doc: "Returns the nearest Minecraft block ID in this palette for an RGB colour." },
    ApiEntry { name: "len", kind: CompletionItemKind::METHOD, signature: "len(): number", insert: "len()", doc: "Number of blocks in this palette." },
    ApiEntry { name: "forMaterial", kind: CompletionItemKind::METHOD, signature: "forMaterial(transparent?: boolean): Palette", insert: "forMaterial(false)", doc: "Filters this palette to opaque or glass blocks." },
];

struct OptionPropEntry {
    name: &'static str,
    insert: &'static str,
    detail: &'static str,
    doc: &'static str,
}

const GRADIENT_OPTION_PROPS: &[OptionPropEntry] = &[
    OptionPropEntry { name: "family", insert: "family: 'concrete'", detail: "'concrete' | 'terracotta' | 'wool' | 'stone' | 'wood' | 'glass'", doc: "Block family filter for palette matching." },
    OptionPropEntry { name: "axis", insert: "axis: 'y'", detail: "'x' | 'y' | 'z'", doc: "World axis along which the gradient interpolates." },
    OptionPropEntry { name: "min", insert: "min: -16", detail: "number", doc: "Start coordinate along the gradient axis." },
    OptionPropEntry { name: "max", insert: "max: 16", detail: "number", doc: "End coordinate along the gradient axis." },
    OptionPropEntry { name: "dither", insert: "dither: true", detail: "boolean", doc: "Apply ordered dithering to soften block transitions." },
    OptionPropEntry { name: "palette", insert: "palette: []", detail: "string[]", doc: "Explicit list of Minecraft block IDs to sample from." },
    OptionPropEntry { name: "stops", insert: "stops: []", detail: "ColorStop[]", doc: "Custom multi-stop color ramp." },
];

const VOXELIZE_OPTION_PROPS: &[OptionPropEntry] = &[
    OptionPropEntry { name: "name", insert: "name: 'Output'", detail: "string", doc: "Display name stored in the schematic metadata." },
    OptionPropEntry { name: "bounds", insert: "bounds: { min: [-32, -32, -32], max: [32, 32, 32] }", detail: "Bounds3D", doc: "Explicit bounding box override for voxel sampling." },
    OptionPropEntry { name: "padding", insert: "padding: 2", detail: "number", doc: "Extra voxel padding around inferred SDF bounds." },
    OptionPropEntry { name: "origin", insert: "origin: [0, 0, 0]", detail: "[number, number, number]", doc: "Schematic placement origin offset." },
];

const FIELD_OPTION_PROPS: &[OptionPropEntry] = &[
    OptionPropEntry { name: "center", insert: "center: [0, 0, 0]", detail: "[number, number, number]", doc: "Center point of the primitive." },
    OptionPropEntry { name: "size", insert: "size: [16, 16, 16]", detail: "[number, number, number]", doc: "Box dimensions `[w, h, d]`." },
    OptionPropEntry { name: "radius", insert: "radius: 8", detail: "number", doc: "Primitive radius in blocks." },
    OptionPropEntry { name: "height", insert: "height: 16", detail: "number", doc: "Height along the Y axis." },
    OptionPropEntry { name: "seed", insert: "seed: 42", detail: "number", doc: "Deterministic noise seed." },
    OptionPropEntry { name: "scale", insert: "scale: 0.05", detail: "number", doc: "Spatial frequency multiplier." },
    OptionPropEntry { name: "octaves", insert: "octaves: 4", detail: "number", doc: "Number of fBm noise octaves." },
];

const BUILD_OPTION_PROPS: &[OptionPropEntry] = &[
    OptionPropEntry { name: "name", insert: "name: 'Build'", detail: "string", doc: "Schematic name." },
    OptionPropEntry { name: "author", insert: "author: ''", detail: "string", doc: "Optional author metadata." },
    OptionPropEntry { name: "description", insert: "description: ''", detail: "string", doc: "Optional description metadata." },
];

/// Map a Flow port's type name to the canonical `input.<method>('<id>')` declaration line.
pub fn input_snippet_for_port(port: &PortHint) -> String {
    let method = match port.type_name.to_ascii_lowercase().as_str() {
        "number" | "integer" | "int" | "float" => "number",
        "string" | "text" | "enum" => "string",
        "boolean" | "bool" => "boolean",
        "block" => "block",
        "field" => "field",
        "schematic" | "build" => "schematic",
        "grid" | "heightmap" => "grid",
        "image" => "image",
        "vec3" => "vec3",
        "color" => "color",
        "file" => "file",
        _ => "get",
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
    Schematic,
    Grid,
    Material,
    Palette,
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
                        Some(InferredType::Field) => "const: Field".to_owned(),
                        Some(InferredType::Schematic) => "const: Schematic".to_owned(),
                        Some(InferredType::Grid) => "const: Grid".to_owned(),
                        Some(InferredType::Material) => "const: Material".to_owned(),
                        Some(InferredType::Palette) => "const: Palette".to_owned(),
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
            || rhs.contains(".smoothSubtract(")
            || rhs.contains(".translate(")
            || rhs.contains(".rotate")
        {
            map.insert(var_name, InferredType::Field);
        } else if rhs.starts_with("Build.")
            || rhs.starts_with("new Schematic")
            || rhs.starts_with("Schematic.")
            || rhs.starts_with("input.build(")
            || rhs.starts_with("input.schematic(")
            || rhs.contains(".voxelize(")
            || rhs.contains(".toBiomes(")
            || rhs.contains(".toTerrain(")
            || rhs.contains("Blocks.pixelArt(")
            || rhs.contains("Blocks.statue(")
        {
            map.insert(var_name, InferredType::Schematic);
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
        }
    }
    map
}

fn enclosing_options_call(before: &str) -> Option<&'static [OptionPropEntry]> {
    // Walk backward to find an unclosed `{` whose enclosing call is a known Flow API.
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
    // Look up to 200 bytes before `{` for the enclosing function call name.
    let lookback_start = brace_idx.saturating_sub(200);
    let prefix_ctx = &before[lookback_start..brace_idx];
    // Skip if this `{` is a statement block (`for (...) {`, `if (...) {`, `function ... {`, `return {`)
    let trimmed_pre = prefix_ctx.trim_end();
    if trimmed_pre.ends_with("return")
        || trimmed_pre.ends_with("else")
        || trimmed_pre.ends_with("try")
        || trimmed_pre.ends_with(')')
    {
        // Only treat `)` as statement block; call options look like `fn(a, {` or `fn({`
        if trimmed_pre.ends_with(')') || trimmed_pre.ends_with("return") || trimmed_pre.ends_with("else") || trimmed_pre.ends_with("try") {
            return None;
        }
    }
    if prefix_ctx.contains("oklabGradient(") || prefix_ctx.contains("Material.gradient(") {
        Some(GRADIENT_OPTION_PROPS)
    } else if prefix_ctx.contains(".voxelize(") {
        Some(VOXELIZE_OPTION_PROPS)
    } else if prefix_ctx.contains("Build.create(") {
        Some(BUILD_OPTION_PROPS)
    } else if prefix_ctx.contains("Field.") {
        Some(FIELD_OPTION_PROPS)
    } else {
        None
    }
}

fn members_for_receiver<'a>(
    receiver: &str,
    var_types: &HashMap<String, InferredType>,
) -> Option<&'a [ApiEntry]> {
    match receiver {
        "input" => Some(INPUT_MEMBERS),
        "Field" => Some(FIELD_STATIC_MEMBERS),
        "Material" => Some(MATERIAL_MEMBERS),
        "Build" => Some(BUILD_STATIC_MEMBERS),
        "Grid" => Some(GRID_STATIC_MEMBERS),
        "Schematic" => Some(SCHEMATIC_INSTANCE_MEMBERS),
        "Blocks" => Some(BLOCKS_MEMBERS),
        "Palette" => Some(PALETTE_STATIC_MEMBERS),
        "Calculator" => Some(CALCULATOR_MEMBERS),
        "Noise" => Some(NOISE_MEMBERS),
        "Math" => Some(MATH_MEMBERS),
        other => match var_types.get(other) {
            Some(InferredType::Field) => Some(FIELD_INSTANCE_MEMBERS),
            Some(InferredType::Schematic) => Some(SCHEMATIC_INSTANCE_MEMBERS),
            Some(InferredType::Grid) => Some(GRID_INSTANCE_MEMBERS),
            Some(InferredType::Material) => Some(MATERIAL_MEMBERS),
            Some(InferredType::Palette) => Some(PALETTE_INSTANCE_MEMBERS),
            None => None,
        },
    }
}

fn all_api_tables() -> &'static [(&'static str, &'static [ApiEntry])] {
    &[
        ("input", INPUT_MEMBERS),
        ("Field", FIELD_STATIC_MEMBERS),
        ("Field", FIELD_INSTANCE_MEMBERS),
        ("Material", MATERIAL_MEMBERS),
        ("Build", BUILD_STATIC_MEMBERS),
        ("Schematic", SCHEMATIC_INSTANCE_MEMBERS),
        ("Grid", GRID_STATIC_MEMBERS),
        ("Grid", GRID_INSTANCE_MEMBERS),
        ("Blocks", BLOCKS_MEMBERS),
        ("Palette", PALETTE_STATIC_MEMBERS),
        ("Palette", PALETTE_INSTANCE_MEMBERS),
        ("Calculator", CALCULATOR_MEMBERS),
        ("Noise", NOISE_MEMBERS),
        ("Math", MATH_MEMBERS),
    ]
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
        let chained_table = if recv_end > 0 && bytes[recv_end - 1] == b')' {
            let line_slice = &src[line_start..recv_end];
            if line_slice.contains("Field.") || line_slice.contains("smoothUnion(") || line_slice.contains("translate(") {
                Some(FIELD_INSTANCE_MEMBERS)
            } else if line_slice.contains("Grid.fromField(")
                || line_slice.contains(".normalize(")
                || line_slice.contains(".erode(")
                || line_slice.contains(".terrace(")
            {
                Some(GRID_INSTANCE_MEMBERS)
            } else if line_slice.contains("Build.create(") || line_slice.contains(".voxelize(") {
                Some(SCHEMATIC_INSTANCE_MEMBERS)
            } else {
                None
            }
        } else {
            None
        };

        let table = if let Some(t) = chained_table {
            Some(t)
        } else {
            let mut recv_start = recv_end;
            while recv_start > 0 && is_ident_continue(bytes[recv_start - 1]) {
                recv_start -= 1;
            }
            let receiver = &src[recv_start..recv_end];
            members_for_receiver(receiver, &var_types)
        };

        if let Some(entries) = table {
            return entries
                .iter()
                .filter(|e| {
                    prefix_lower.is_empty()
                        || e.name.to_ascii_lowercase().contains(&prefix_lower)
                })
                .map(|e| {
                    let rank = if e.name.to_ascii_lowercase().starts_with(&prefix_lower) {
                        "0"
                    } else {
                        "1"
                    };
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
        return Vec::new();
    }

    // Case C: Top-level / identifier / option-object / snippet completion
    let line_indent: String = line_before
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect();

    // C0: Option-object properties inside `{ ... }` calls like `Material.oklabGradient(..., { | })`
    if let Some(opt_props) = enclosing_options_call(before) {
        let mut opt_items = Vec::new();
        for (idx, prop) in opt_props.iter().enumerate() {
            if prefix_lower.is_empty() || prop.name.to_ascii_lowercase().contains(&prefix_lower) {
                let rank = if prop.name.to_ascii_lowercase().starts_with(&prefix_lower) {
                    format!("0{idx:02}")
                } else {
                    format!("1{idx:02}")
                };
                opt_items.push(make_completion_item(
                    rope,
                    word_start..safe_offset,
                    prop.name.to_owned(),
                    prop.insert.to_owned(),
                    CompletionItemKind::PROPERTY,
                    Some(prop.detail.to_owned()),
                    Some(format!("```ts\n{}: {}\n```\n\n{}", prop.name, prop.detail, prop.doc)),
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
    for snip in crate::snippets::FLOW_SNIPPETS {
        if let Some(score) = crate::snippets::match_snippet_score(snip, &prefix_lower) {
            let expanded = crate::snippets::expand_snippet_template(snip.body, 0, &line_indent);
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

    // C3: Flow runtime globals & TypeScript keywords
    for e in TOP_LEVEL_GLOBALS {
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

/// Pure hover lookup (also unit-tested directly).
pub fn compute_hover(
    src: &str,
    rope: &Rope,
    offset: usize,
    node_ctx: &EditorNodeContext,
) -> Option<Hover> {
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
    let word = &src[start..end];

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

    let markdown = if let Some(recv) = receiver {
        let var_types = infer_local_var_types(src);
        members_for_receiver(recv, &var_types)
            .and_then(|tbl| tbl.iter().find(|e| e.name == word))
            .or_else(|| {
                all_api_tables()
                    .iter()
                    .flat_map(|(_, tbl)| tbl.iter())
                    .find(|e| e.name == word)
            })
            .map(|e| format!("```ts\n{}\n```\n\n{}", e.signature, e.doc))
    } else if let Some(e) = TOP_LEVEL_GLOBALS.iter().find(|e| e.name == word) {
        Some(format!("```ts\n{}\n```\n\n{}", e.signature, e.doc))
    } else if let Some(port) = node_ctx.inputs.iter().find(|p| p.id == word) {
        Some(format!(
            "```ts\ninput port {}: {}\n```\n\nInput field **{}** connected to this node.",
            port.id, port.type_name, port.label
        ))
    } else if let Some(port) = node_ctx.outputs.iter().find(|p| p.id == word) {
        Some(format!(
            "```ts\noutput port {}: {}\n```\n\nOutput port **{}** emitted by this node.",
            port.id, port.type_name, port.label
        ))
    } else {
        let var_types = infer_local_var_types(src);
        var_types
            .get(word)
            .map(|ty| {
                let name = match ty {
                    InferredType::Field => "Field",
                    InferredType::Schematic => "Schematic / Build",
                    InferredType::Grid => "Grid",
                    InferredType::Material => "Material",
                    InferredType::Palette => "Palette",
                };
                format!("```ts\nconst {word}: {name}\n```\n\nInferred native Nucleation `{name}` handle.")
            })
            .or_else(|| {
                collect_local_decls(src)
                    .into_iter()
                    .find(|d| d.name == word)
                    .map(|d| format!("```ts\n{}\n```\n\nLocal declaration in this script.", d.detail))
            })
    }?;

    let range = lsp_types::Range::new(
        rope.offset_to_position(start),
        rope.offset_to_position(end),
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

/// Extract a 1-based line number from a QuickJS / TypeScript runtime error string
/// (e.g., `at <eval>:42:7`, `line 18`, `node.ts:9:3`), if present.
pub fn extract_error_line(error_msg: &str) -> Option<usize> {
    let bytes = error_msg.as_bytes();
    let lower = error_msg.to_ascii_lowercase();
    if let Some(pos) = lower.find("line ") {
        let rest = &lower[pos + 5..];
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if let Ok(n) = digits.parse::<usize>()
            && n > 0
        {
            return Some(n);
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
                    && let Ok(n) = error_msg[start..end].parse::<usize>()
                    && n > 0
                {
                    return Some(n);
                }
            }
        }
        i += 1;
    }
    None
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
        let var_types = infer_local_var_types(src);
        if let Some(entry) = members_for_receiver(recv, &var_types)
            .and_then(|tbl| tbl.iter().find(|e| e.name == fn_name))
            .or_else(|| {
                all_api_tables()
                    .iter()
                    .flat_map(|(_, tbl)| tbl.iter())
                    .find(|e| e.name == fn_name)
            })
        {
            return Some(entry.signature.to_owned());
        }
    } else if let Some(entry) = TOP_LEVEL_GLOBALS.iter().find(|e| e.name == fn_name) {
        return Some(entry.signature.to_owned());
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

        // Runtime error line extraction
        assert_eq!(extract_error_line("ReferenceError: x is not defined at <eval>:17:5"), Some(17));
        assert_eq!(extract_error_line("SyntaxError on line 42: unexpected token"), Some(42));
        assert_eq!(extract_error_line("Script cancelled"), None);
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
        for snip in crate::snippets::FLOW_SNIPPETS {
            let exp = crate::snippets::expand_snippet_template(snip.body, 0, "");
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
}
