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
use gpui::{App, Context, HighlightStyle, SharedString, Task, Window, px};
use gpui_component::highlighter::{Diagnostic, DiagnosticSeverity};
use gpui_component::input::{
    CompletionProvider, DocumentColorProvider, EditorState, FoldRange, HighlightStyleResolver,
    HoverProvider, InputEdit, InputHighlighter, InputHighlighterFactory, Position, Rope, RopeExt,
    TabSize, highlight_contains,
};
use lsp_types::{
    Color, ColorInformation, CompletionContext, CompletionItem, CompletionItemKind,
    CompletionResponse, CompletionTextEdit, Documentation, Hover, HoverContents,
    InlineCompletionContext, InlineCompletionItem, InlineCompletionResponse, InsertTextFormat,
    MarkupContent, MarkupKind, TextEdit,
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
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScriptDiagnosticsSummary {
    pub errors: usize,
    pub warnings: usize,
    pub hints: usize,
}

/// Configure a `gpui-component` [`EditorState`] with Flow syntax highlighting,
/// autocomplete, inline ghost suggestions, hover documentation, inline hex color
/// swatches, folding, search (`Cmd+F`), and smart indentation.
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
    lsp.hover_provider = Some(Rc::new(FlowHoverProvider { ctx: node_ctx }));
    lsp.document_color_provider = Some(Rc::new(FlowDocumentColorProvider));
    lsp.completion_menu.max_width = px(380.0);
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
    ApiEntry { name: "return", kind: CompletionItemKind::KEYWORD, signature: "return { outputPort: value };", insert: "return { ", doc: "Returns this node's named output port map." },
    ApiEntry { name: "for", kind: CompletionItemKind::KEYWORD, signature: "for (let i = 0; i < n; i++) { ... }", insert: "for (let ", doc: "For loop statement." },
    ApiEntry { name: "if", kind: CompletionItemKind::KEYWORD, signature: "if (condition) { ... }", insert: "if (", doc: "Conditional branch statement." },
    ApiEntry { name: "function", kind: CompletionItemKind::KEYWORD, signature: "function name(params) { ... }", insert: "function ", doc: "Declares a helper function." },
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InferredType {
    Field,
    Schematic,
    Grid,
    Material,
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
        if rhs.starts_with("Field.") || rhs.starts_with("input.field(") {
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
        } else if rhs.starts_with("Grid.") || rhs.starts_with("input.grid(") {
            map.insert(var_name, InferredType::Grid);
        } else if rhs.starts_with("Material.") {
            map.insert(var_name, InferredType::Material);
        }
    }
    map
}

fn collect_local_identifiers(src: &str) -> Vec<String> {
    let mut locals = Vec::new();
    for line in src.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed
            .strip_prefix("const ")
            .or_else(|| trimmed.strip_prefix("let "))
            .or_else(|| trimmed.strip_prefix("var "))
            .or_else(|| trimmed.strip_prefix("function "))
        {
            let name: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '$')
                .collect();
            if !name.is_empty() && !locals.contains(&name) {
                locals.push(name);
            }
        }
    }
    locals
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
        "Calculator" => Some(CALCULATOR_MEMBERS),
        "Noise" => Some(NOISE_MEMBERS),
        "Math" => Some(MATH_MEMBERS),
        other => match var_types.get(other) {
            Some(InferredType::Field) => Some(FIELD_INSTANCE_MEMBERS),
            Some(InferredType::Schematic) => Some(SCHEMATIC_INSTANCE_MEMBERS),
            Some(InferredType::Grid) => Some(GRID_INSTANCE_MEMBERS),
            Some(InferredType::Material) => Some(MATERIAL_MEMBERS),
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
        text: &Rope,
        offset: usize,
        _trigger: CompletionContext,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Task<Result<CompletionResponse>> {
        let src = text.to_string();
        let node_ctx = self.ctx.read().map(|g| g.clone()).unwrap_or_default();
        let items = compute_completions(&src, text, offset, &node_ctx);
        Task::ready(Ok(CompletionResponse::Array(items)))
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

    fn is_completion_trigger(&self, _offset: usize, new_text: &str, _cx: &mut App) -> bool {
        let Some(ch) = new_text.chars().last() else {
            return false;
        };
        ch == '.' || ch == '\'' || ch == '"' || ch.is_ascii_alphanumeric() || ch == '_'
    }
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
    let safe_offset = offset.min(src.len());
    if !src.is_char_boundary(safe_offset) {
        return Vec::new();
    }
    let before = &src[..safe_offset];
    let bytes = before.as_bytes();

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

        // A2: Minecraft block IDs from Blockpedia catalog when in block context or typing a block prefix
        let looks_like_block_ctx = before_quote.contains("block(")
            || before_quote.contains(".box(")
            || before_quote.contains(".walls(")
            || before_quote.contains(".fill(")
            || before_quote.contains(".line(")
            || before_quote.contains(".set(")
            || before_quote.contains(".set_block(")
            || before_quote.contains(".sphere(")
            || before_quote.contains(".cylinder(")
            || before_quote.contains("solid(")
            || before_quote.ends_with("surface:")
            || before_quote.ends_with("subsurface:")
            || before_quote.ends_with("deep:")
            || before_quote.ends_with('[')
            || before_quote.ends_with(',')
            || typed.starts_with("minecraft:");
        let _ = quote_ch;

        if looks_like_block_ctx && (typed.len() >= 2 || before_quote.contains("block(") || before_quote.ends_with("surface:")) {
            let clean_q = typed.strip_prefix("minecraft:").unwrap_or(typed);
            let matches = catalog().search(clean_q, None, None, 20);
            if !matches.is_empty() {
                return matches
                    .into_iter()
                    .enumerate()
                    .map(|(idx, blk)| {
                        let short = blk.id.strip_prefix("minecraft:").unwrap_or(blk.id).to_owned();
                        let insert = if typed.starts_with("minecraft:") {
                            blk.id.to_owned()
                        } else {
                            short.clone()
                        };
                        make_completion_item(
                            rope,
                            str_start..safe_offset,
                            short,
                            insert,
                            CompletionItemKind::VALUE,
                            Some(blk.display_name.to_owned()),
                            Some(format!("Minecraft block **`{}`** (`{}`)", blk.id, blk.display_name)),
                            &format!("1{idx:02}"),
                        )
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

    // Case C: Top-level / identifier completion (local vars + output port hints + Flow globals + keywords)
    if prefix.is_empty() {
        return Vec::new();
    }

    let mut items = Vec::new();

    // C1: Local variables declared in script
    for local in collect_local_identifiers(src) {
        if local != prefix && local.to_ascii_lowercase().contains(&prefix_lower) {
            let rank = if local.to_ascii_lowercase().starts_with(&prefix_lower) {
                "0"
            } else {
                "2"
            };
            items.push(make_completion_item(
                rope,
                word_start..safe_offset,
                local.clone(),
                local,
                CompletionItemKind::VARIABLE,
                Some("local variable".to_owned()),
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

    items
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
    let line = src[line_start..safe].trim_start();
    if line.len() < 4 {
        return None;
    }

    // Suggest full `return { out1, out2 };` when typing `return`
    if (line == "return" || line == "return ") && !node_ctx.outputs.is_empty() {
        let names: Vec<&str> = node_ctx.outputs.iter().map(|p| p.id.as_str()).collect();
        let lead = if line.ends_with(' ') { "" } else { " " };
        return Some(format!("{lead}{{ {} }};", names.join(", ")));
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
        var_types.get(word).map(|ty| {
            let name = match ty {
                InferredType::Field => "Field",
                InferredType::Schematic => "Schematic / Build",
                InferredType::Grid => "Grid",
                InferredType::Material => "Material",
            };
            format!("```ts\nconst {word}: {name}\n```\n\nInferred native Nucleation `{name}` handle.")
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
// 5. Document Color Provider (inline swatches for '#38bdf8', '#1e3a8a', etc.)
// ============================================================================

struct FlowDocumentColorProvider;

impl DocumentColorProvider for FlowDocumentColorProvider {
    fn document_colors(
        &self,
        text: &Rope,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Task<Result<Vec<ColorInformation>>> {
        let src = text.to_string();
        Task::ready(Ok(extract_hex_colors(&src, text)))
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

/// Lint a Flow TypeScript / Psychoscript node body and produce LSP diagnostics.
pub fn analyze_flow_script(
    rope: &Rope,
    node_ctx: &EditorNodeContext,
) -> (Vec<Diagnostic>, ScriptDiagnosticsSummary) {
    let src = rope.to_string();
    let bytes = src.as_bytes();
    let mut diags: Vec<Diagnostic> = Vec::new();
    let mut summary = ScriptDiagnosticsSummary::default();

    let mut stack: Vec<(u8, usize)> = Vec::new();
    let mut i = 0usize;
    let mut in_line_comment = false;
    let mut in_block_comment = false;
    let mut in_quote: Option<(u8, usize)> = None;

    while i < bytes.len() {
        let b = bytes[i];
        if in_line_comment {
            if b == b'\n' {
                in_line_comment = false;
            }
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
        if let Some((q, q_start)) = in_quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == q {
                in_quote = None;
            } else if b == b'\n' && q != b'`' {
                let p0 = rope.offset_to_position(q_start);
                let p1 = rope.offset_to_position(i);
                diags.push(
                    Diagnostic::new(p0..p1, "Unterminated string literal")
                        .with_severity(DiagnosticSeverity::Error)
                        .with_source("flow"),
                );
                summary.errors += 1;
                in_quote = None;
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
            b'\'' | b'"' | b'`' => in_quote = Some((b, i)),
            b'(' | b'[' | b'{' => stack.push((b, i)),
            b')' | b']' | b'}' => {
                let expected_open = match b {
                    b')' => b'(',
                    b']' => b'[',
                    _ => b'{',
                };
                match stack.last().copied() {
                    Some((open, _)) if open == expected_open => {
                        stack.pop();
                    }
                    _ => {
                        let p0 = rope.offset_to_position(i);
                        let p1 = rope.offset_to_position((i + 1).min(bytes.len()));
                        diags.push(
                            Diagnostic::new(
                                p0..p1,
                                format!("Unexpected closing `{}`", b as char),
                            )
                            .with_severity(DiagnosticSeverity::Error)
                            .with_source("flow"),
                        );
                        summary.errors += 1;
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }

    if let Some((q, q_start)) = in_quote {
        let p0 = rope.offset_to_position(q_start);
        let p1 = rope.offset_to_position(bytes.len());
        diags.push(
            Diagnostic::new(p0..p1, format!("Unterminated `{}` literal", q as char))
                .with_severity(DiagnosticSeverity::Error)
                .with_source("flow"),
        );
        summary.errors += 1;
    }

    for (open, pos) in stack {
        let close = match open {
            b'(' => ')',
            b'[' => ']',
            _ => '}',
        };
        let p0 = rope.offset_to_position(pos);
        let p1 = rope.offset_to_position((pos + 1).min(bytes.len()));
        diags.push(
            Diagnostic::new(p0..p1, format!("Unclosed `{}` — expected `{close}`", open as char))
                .with_severity(DiagnosticSeverity::Error)
                .with_source("flow"),
        );
        summary.errors += 1;
    }

    // Check for missing `return` when node declares output ports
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
}
