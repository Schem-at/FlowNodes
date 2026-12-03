//! Pure-Rust TypeScript -> JavaScript compiler powered by `oxc`.
//!
//! Strips TypeScript annotations, type aliases, interfaces, `as` casts, and `export`
//! keywords so both Convention A (`function generate(...)`) and Convention B (simple
//! script bodies with top-level `return` / `await`) execute natively inside QuickJS-NG.

use crate::doc::{detect_code_entry, CodeEntryKind};
use crate::value::fnv_hash_str;
use oxc_allocator::Allocator;
use oxc_codegen::Codegen;
use oxc_parser::Parser;
use oxc_semantic::SemanticBuilder;
use oxc_span::SourceType;
use oxc_transformer::{TransformOptions, Transformer};
use std::collections::HashMap;
use std::path::Path;

/// Compiled JavaScript representation of a Format 3 `code` / `script` node.
#[derive(Clone, Debug)]
pub struct CompiledNodeCode {
    /// Complete JS expression that evaluates to an async function `(inputsBag) => Promise<Record<string, any>>`.
    pub entry_js: String,
    pub entry_kind: CodeEntryKind,
    /// True if the source uses non-deterministic APIs (`Math.random`, `Date.now`, `Schemati.`)
    /// and therefore must bypass per-node memoization.
    pub non_deterministic: bool,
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

/// Strip TypeScript syntax from arbitrary TS source and return clean ES2022 JavaScript.
pub fn strip_typescript(ts_source: &str) -> Result<String, String> {
    let allocator = Allocator::default();
    let source_type = SourceType::ts();
    let ret = Parser::new(&allocator, ts_source, source_type).parse();
    if !ret.diagnostics.is_empty() {
        let msg = ret
            .diagnostics
            .iter()
            .map(|e| e.to_string())
            .collect::<Vec<_>>()
            .join("; ");
        return Err(format!("TypeScript parse error: {msg}"));
    }

    let mut program = ret.program;
    let semantic = SemanticBuilder::new().build(&program);
    let scoping = semantic.semantic.into_scoping();

    let mut options = TransformOptions::default();
    options.typescript.only_remove_type_imports = false;

    let trans = Transformer::new(&allocator, Path::new("node.ts"), &options)
        .build_with_scoping(scoping, &mut program);
    if !trans.diagnostics.is_empty() {
        let msg = trans
            .diagnostics
            .iter()
            .map(|e| e.to_string())
            .collect::<Vec<_>>()
            .join("; ");
        return Err(format!("TypeScript transform error: {msg}"));
    }

    let printed = Codegen::new().build(&program);
    Ok(printed.code)
}

/// Compile a Format 3 `code` / `script` node into a standalone JS entry wrapper function:
/// `(async function(__rawInputs) { ... })` returning a normalized port-output object.
pub fn compile_node_source(source: &str) -> Result<CompiledNodeCode, String> {
    let non_deterministic = source.contains("Math.random")
        || source.contains("Date.now")
        || source.contains("Schemati.");
    let entry_kind = detect_code_entry(source);

    let entry_js = match &entry_kind {
        CodeEntryKind::GenerateBag { .. } => {
            let js = strip_typescript(source)?;
            let js = strip_export_keywords(&js);
            format!(
                "(async function(__rawInputs) {{\nconst __inputs = __rawInputs || {{}};\n{js}\nconst __res = await generate(__inputs);\nreturn __normalizeScriptReturn(__res);\n}})"
            )
        }
        CodeEntryKind::GeneratePositional { params, .. } => {
            let js = strip_typescript(source)?;
            let js = strip_export_keywords(&js);
            let args = params
                .iter()
                .map(|p| format!("__inputs[{}]", serde_json::to_string(p).unwrap()))
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "(async function(__rawInputs) {{\nconst __inputs = __rawInputs || {{}};\n{js}\nconst __res = await generate({args});\nreturn __normalizeScriptReturn(__res);\n}})"
            )
        }
        CodeEntryKind::SimpleScript => {
            // Wrap inside an async function BEFORE TS parsing so top-level `return` & `await` are legal TS!
            let wrapped_ts = format!(
                "async function __flow_script__(input: any, inputs: any) {{\n{source}\n}}"
            );
            let js = strip_typescript(&wrapped_ts)?;
            format!(
                "(async function(__rawInputs) {{\nconst __bag = __rawInputs || {{}};\nconst __inputApi = __makeInput(__bag);\n{js}\nconst __res = await __flow_script__(__inputApi, __bag);\nreturn __normalizeScriptReturn(__res);\n}})"
            )
        }
    };

    Ok(CompiledNodeCode {
        entry_js,
        entry_kind,
        non_deterministic,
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
