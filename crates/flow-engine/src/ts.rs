//! Pure-Rust TypeScript -> JavaScript compiler powered by `oxc`.
//!
//! Strips TypeScript annotations, type aliases, interfaces, `as` casts, and `export`
//! keywords so both Convention A (`function generate(...)`) and Convention B (simple
//! script bodies with top-level `return` / `await`) execute natively inside QuickJS-NG.

use crate::doc::{detect_code_entry, CodeEntryKind};
use crate::value::fnv_hash_str;
use oxc_allocator::Allocator;
use oxc_codegen::{Codegen, CodegenOptions};
use oxc_parser::Parser;
use oxc_semantic::SemanticBuilder;
use oxc_span::SourceType;
use oxc_transformer::{TransformOptions, Transformer};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Compact source-map token mapping generated JS `(dst_line, dst_col)` (0-based)
/// back to original user source `(src_line, src_col)` (0-based).
#[derive(Clone, Copy, Debug)]
pub struct SourceMapping {
    pub dst_line: u32,
    pub dst_col: u32,
    pub src_line: u32,
    pub src_col: u32,
}

/// Compiled JavaScript representation of a Format 3 `code` / `script` node.
#[derive(Clone, Debug)]
pub struct CompiledNodeCode {
    /// Complete JS expression that evaluates to an async function `(inputsBag) => Promise<Record<string, any>>`.
    pub entry_js: String,
    pub entry_kind: CodeEntryKind,
    /// True if the source uses non-deterministic APIs (`Math.random`, `Date.now`, `Schemati.`)
    /// and therefore must bypass per-node memoization.
    pub non_deterministic: bool,
    /// Number of wrapper lines in `entry_js` before the `oxc_codegen` output begins.
    pub wrapper_prefix_lines: u32,
    /// Number of synthetic header lines prepended before `source` prior to TS parsing.
    pub ts_header_lines: u32,
    /// Compact sorted token list mapping generated JS positions back to TS source positions.
    pub source_map: Vec<SourceMapping>,
}

impl CompiledNodeCode {
    /// Map a 1-based `(line, col)` reported by QuickJS inside `script.js` back to a
    /// 1-based `(line, col)` in the user's original script buffer.
    pub fn map_generated_location(&self, gen_line_1: u32, gen_col_1: u32) -> Option<(u32, u32)> {
        if gen_line_1 <= self.wrapper_prefix_lines {
            return None;
        }
        let dst_line = gen_line_1 - self.wrapper_prefix_lines - 1;
        let dst_col = gen_col_1.saturating_sub(1);

        // Find the last mapping on `dst_line` whose `dst_col <= dst_col` (or first on `dst_line`).
        let mut best: Option<SourceMapping> = None;
        for &m in &self.source_map {
            if m.dst_line < dst_line {
                continue;
            }
            if m.dst_line > dst_line {
                break;
            }
            if best.is_none() || m.dst_col <= dst_col {
                best = Some(m);
            } else {
                break;
            }
        }
        if let Some(m) = best {
            if m.src_line < self.ts_header_lines {
                return None;
            }
            let user_line = (m.src_line - self.ts_header_lines) + 1;
            let user_col = m.src_col + 1;
            return Some((user_line, user_col));
        }

        // Fallback if codegen emitted no token on this exact line: approximate via offset.
        if dst_line >= self.ts_header_lines {
            Some(((dst_line - self.ts_header_lines) + 1, gen_col_1.max(1)))
        } else {
            None
        }
    }
}

/// Hash-keyed compiler cache so repeated executions pay zero TS parse/transform cost.
#[derive(Default)]
pub struct TsCompilerCache {
    cache: HashMap<u64, CompiledNodeCode>,
}

impl TsCompilerCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn compile_node(&mut self, source: &str) -> Result<CompiledNodeCode, String> {
        let key = fnv_hash_str(source);
        if let Some(hit) = self.cache.get(&key) {
            return Ok(hit.clone());
        }
        let compiled = compile_node_source(source)?;
        if self.cache.len() >= 256 {
            self.cache.clear();
        }
        self.cache.insert(key, compiled.clone());
        Ok(compiled)
    }
}

/// Convert a byte offset inside `src` into 1-based `(line, col)` (UTF-8 char columns).
fn byte_offset_to_line_col(src: &str, byte_offset: usize) -> (usize, usize) {
    let mut clamped = byte_offset.min(src.len());
    while clamped > 0 && !src.is_char_boundary(clamped) {
        clamped -= 1;
    }
    let prefix = &src[..clamped];
    let line = prefix.bytes().filter(|&b| b == b'\n').count() + 1;
    let line_start = prefix.rfind('\n').map_or(0, |i| i + 1);
    let col = src[line_start..clamped].chars().count() + 1;
    (line, col)
}

fn format_oxc_diagnostics(
    kind: &str,
    user_source: &str,
    wrapper_prefix_bytes: usize,
    items: impl Iterator<Item = (String, Option<usize>)>,
) -> String {
    let parts: Vec<String> = items
        .take(3)
        .map(|(msg, raw_off)| {
            if let Some(off) = raw_off {
                let user_off = off.saturating_sub(wrapper_prefix_bytes);
                let (line, col) = byte_offset_to_line_col(user_source, user_off);
                format!("at line {line}, col {col}: {msg}")
            } else {
                msg
            }
        })
        .collect();
    if parts.len() == 1 && parts[0].starts_with("at line ") {
        format!("{kind} {}", parts[0])
    } else {
        format!("{kind}: {}", parts.join("; "))
    }
}

/// Strip TypeScript syntax from arbitrary TS source and return clean ES2022 JavaScript.
pub fn strip_typescript(ts_source: &str) -> Result<String, String> {
    strip_typescript_with_map(ts_source, ts_source, 0).map(|(code, _)| code)
}

fn strip_typescript_with_map(
    ts_source: &str,
    user_source: &str,
    wrapper_prefix_bytes: usize,
) -> Result<(String, Vec<SourceMapping>), String> {
    let allocator = Allocator::default();
    let source_type = SourceType::ts();
    let ret = Parser::new(&allocator, ts_source, source_type).parse();
    if !ret.diagnostics.is_empty() {
        return Err(format_oxc_diagnostics(
            "TypeScript parse error",
            user_source,
            wrapper_prefix_bytes,
            ret.diagnostics.iter().map(|e| {
                (
                    e.message.to_string(),
                    e.labels.first().map(|l| l.offset() as usize),
                )
            }),
        ));
    }

    let mut program = ret.program;
    let semantic = SemanticBuilder::new().build(&program);
    let scoping = semantic.semantic.into_scoping();

    let mut options = TransformOptions::default();
    options.typescript.only_remove_type_imports = false;

    let trans = Transformer::new(&allocator, Path::new("node.ts"), &options)
        .build_with_scoping(scoping, &mut program);
    if !trans.diagnostics.is_empty() {
        return Err(format_oxc_diagnostics(
            "TypeScript transform error",
            user_source,
            wrapper_prefix_bytes,
            trans.diagnostics.iter().map(|e| {
                (
                    e.message.to_string(),
                    e.labels.first().map(|l| l.offset() as usize),
                )
            }),
        ));
    }

    let codegen_opts = CodegenOptions {
        source_map_path: Some(PathBuf::from("node.ts")),
        ..CodegenOptions::default()
    };
    let printed = Codegen::new().with_options(codegen_opts).build(&program);
    let mappings: Vec<SourceMapping> = printed
        .map
        .map(|sm| {
            sm.get_tokens()
                .map(|t| SourceMapping {
                    dst_line: t.get_dst_line(),
                    dst_col: t.get_dst_col(),
                    src_line: t.get_src_line(),
                    src_col: t.get_src_col(),
                })
                .collect()
        })
        .unwrap_or_default();
    Ok((printed.code, mappings))
}

/// Compile a Format 3 `code` / `script` node into a standalone JS entry wrapper function:
/// `(async function(__rawInputs) { ... })` returning a normalized port-output object.
pub fn compile_node_source(source: &str) -> Result<CompiledNodeCode, String> {
    let non_deterministic = source.contains("Math.random")
        || source.contains("Date.now")
        || source.contains("Schemati.");
    let entry_kind = detect_code_entry(source);

    let (entry_js, wrapper_prefix_lines, ts_header_lines, source_map) = match &entry_kind {
        CodeEntryKind::GenerateBag { .. } => {
            let (js, map) = strip_typescript_with_map(source, source, 0)?;
            let js = strip_export_keywords(&js);
            let wrapped = format!(
                "(async function(__rawInputs) {{\nconst __inputs = __rawInputs || {{}};\nconst effects = Effects.create();\n{js}\nconst __res = await generate(__inputs);\nreturn __normalizeScriptReturn(__res);\n}})"
            );
            (wrapped, 3u32, 0u32, map)
        }
        CodeEntryKind::GeneratePositional { params, .. } => {
            let (js, map) = strip_typescript_with_map(source, source, 0)?;
            let js = strip_export_keywords(&js);
            let args = params
                .iter()
                .map(|p| format!("__inputs[{}]", serde_json::to_string(p).unwrap()))
                .collect::<Vec<_>>()
                .join(", ");
            let wrapped = format!(
                "(async function(__rawInputs) {{\nconst __inputs = __rawInputs || {{}};\nconst effects = Effects.create();\n{js}\nconst __res = await generate({args});\nreturn __normalizeScriptReturn(__res);\n}})"
            );
            (wrapped, 3u32, 0u32, map)
        }
        CodeEntryKind::SimpleScript => {
            // Wrap inside an async function BEFORE TS parsing so top-level `return` & `await` are legal TS!
            const HEADER: &str = "async function __flow_script__(input: any, inputs: any, effects: any) {\n";
            let wrapped_ts = format!("{HEADER}{source}\n}}");
            let (js, map) = strip_typescript_with_map(&wrapped_ts, source, HEADER.len())?;
            let wrapped = format!(
                "(async function(__rawInputs) {{\nconst __bag = __rawInputs || {{}};\nconst __inputApi = __makeInput(__bag);\nconst __effectsApi = Effects.create();\n{js}\nconst __res = await __flow_script__(__inputApi, __bag, __effectsApi);\nreturn __normalizeScriptReturn(__res);\n}})"
            );
            (wrapped, 4u32, 1u32, map)
        }
    };

    Ok(CompiledNodeCode {
        entry_js,
        entry_kind,
        non_deterministic,
        wrapper_prefix_lines,
        ts_header_lines,
        source_map,
    })
}

/// Remove ES module `export ` / `export default ` prefixes after TS stripping so code runs inside
/// a plain function body without needing a module loader.
fn strip_export_keywords(js: &str) -> String {
    let mut out = String::with_capacity(js.len());
    for line in js.lines() {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("export default ") {
            let indent_len = line.len() - trimmed.len();
            out.push_str(&line[..indent_len]);
            out.push_str(rest);
        } else if let Some(rest) = trimmed.strip_prefix("export ") {
            if rest.starts_with("function ")
                || rest.starts_with("async function ")
                || rest.starts_with("const ")
                || rest.starts_with("let ")
                || rest.starts_with("var ")
                || rest.starts_with("class ")
            {
                let indent_len = line.len() - trimmed.len();
                out.push_str(&line[..indent_len]);
                out.push_str(rest);
            } else {
                out.push_str(line);
            }
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_ts_types_for_generate_bag() {
        let src = r#"
type Inputs = { radius: number; block: string };
type Outputs = { field: Field };
function generate(inputs: Inputs): Outputs {
  const r: number = Math.max(1, inputs.radius as number);
  return { field: Field.sphere(r) };
}
"#;
        let compiled = compile_node_source(src).expect("compile");
        assert!(matches!(
            compiled.entry_kind,
            CodeEntryKind::GenerateBag { is_async: false }
        ));
        assert!(!compiled.entry_js.contains("type Inputs"));
        assert!(!compiled.entry_js.contains("as number"));
        assert!(compiled.entry_js.contains("Field.sphere"));
    }

    #[test]
    fn compiles_simple_script_with_top_level_return() {
        let src = r#"
const n: number = input.slider('count', { min: 1, max: 10, default: 4 });
return { doubled: n * 2 };
"#;
        let compiled = compile_node_source(src).expect("compile");
        assert_eq!(compiled.entry_kind, CodeEntryKind::SimpleScript);
        assert!(compiled.entry_js.contains("__flow_script__"));
        assert!(compiled.entry_js.contains("__makeInput"));
    }
}
