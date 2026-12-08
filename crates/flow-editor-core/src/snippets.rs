//! Verified Flow Studio code snippets and live tab-stop navigation session.
//!
//! Snippets use standard `${N:default}` / `$N` / `$0` placeholder syntax:
//! - Tab stops are visited in ascending numeric order (`1`, `2`, ..., `0`).
//! - Accepting a snippet expands its template with the current line's indentation, inserts
//!   the default values, and highlights stop `#1` so typing immediately replaces it.
//! - Pressing `Tab` jumps to the next stop, `Shift+Tab` jumps back, and `Escape` (or
//!   arriving at `$0`) exits snippet mode.
//! - Every API snippet in [`FLOW_SNIPPETS`] is verified against `flow-engine` in the test
//!   suite so inserted code is guaranteed to run cleanly.

use std::collections::BTreeMap;
use std::ops::Range;

/// How a snippet is verified in automated `flow-engine` execution tests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnippetVerify {
    /// Complete script snippet that executes standalone in `FlowEngine` as inserted.
    Standalone,
    /// Statement/helper snippet wrapped with `(prefix, suffix)` to execute in `FlowEngine`.
    Wrapped {
        prefix: &'static str,
        suffix: &'static str,
    },
}

/// Static definition of a code editor snippet.
#[derive(Clone, Copy, Debug)]
pub struct SnippetDef {
    pub trigger: &'static str,
    pub label: &'static str,
    pub category: &'static str,
    pub detail: &'static str,
    pub doc: &'static str,
    /// Extra search keywords so natural queries (e.g. "redstone", "heightmap", "gradient") match.
    pub keywords: &'static [&'static str],
    /// Template using `${1:default}` / `$0` tab-stop placeholders.
    pub body: &'static str,
    pub verify: SnippetVerify,
}

/// Expanded snippet text together with ordered document-absolute tab-stop byte ranges.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExpandedSnippet {
    pub text: String,
    /// Ordered stop ranges (`1`, `2`, ..., `0`) in UTF-8 byte offsets relative to `base_offset`.
    pub stops: Vec<Range<usize>>,
}

/// Expand a snippet template with `${N:default}` / `$N` / `$0` placeholders and indent
/// every continuation line by `line_indent`.
pub fn expand_snippet_template(
    template: &str,
    base_offset: usize,
    line_indent: &str,
) -> ExpandedSnippet {
    let mut text = String::with_capacity(template.len() + 32);
    // Map stop index -> first placeholder span (start..end relative to `text`).
    let mut stop_map: BTreeMap<u32, Range<usize>> = BTreeMap::new();
    let bytes = template.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;

    while i < len {
        let b = bytes[i];
        if b == b'\n' {
            text.push('\n');
            text.push_str(line_indent);
            i += 1;
            continue;
        }
        if b == b'$' && i + 1 < len {
            // `${N:default}` or `${N}`
            if bytes[i + 1] == b'{' {
                let mut j = i + 2;
                let num_start = j;
                while j < len && bytes[j].is_ascii_digit() {
                    j += 1;
                }
                if j > num_start && j < len && (bytes[j] == b':' || bytes[j] == b'}') {
                    if let Ok(idx) = template[num_start..j].parse::<u32>() {
                        let default_start = if bytes[j] == b':' { j + 1 } else { j };
                        // Find matching `}`
                        let mut k = default_start;
                        let mut depth = 1usize;
                        while k < len && depth > 0 {
                            if bytes[k] == b'\\' && k + 1 < len {
                                k += 2;
                                continue;
                            }
                            if bytes[k] == b'{' {
                                depth += 1;
                            } else if bytes[k] == b'}' {
                                depth -= 1;
                                if depth == 0 {
                                    break;
                                }
                            }
                            k += 1;
                        }
                        if depth == 0 {
                            let default_raw = &template[default_start..k];
                            let out_start = text.len();
                            for ch in default_raw.chars() {
                                if ch == '\n' {
                                    text.push('\n');
                                    text.push_str(line_indent);
                                } else {
                                    text.push(ch);
                                }
                            }
                            let out_end = text.len();
                            stop_map.entry(idx).or_insert(out_start..out_end);
                            i = k + 1;
                            continue;
                        }
                    }
                }
            } else if bytes[i + 1].is_ascii_digit() {
                // `$0`, `$1`, ...
                let mut j = i + 1;
                while j < len && bytes[j].is_ascii_digit() {
                    j += 1;
                }
                if let Ok(idx) = template[i + 1..j].parse::<u32>() {
                    let pos = text.len();
                    if idx == 0 {
                        stop_map.insert(0, pos..pos);
                    } else if let Some(prev_range) = stop_map.get(&idx).cloned() {
                        // Mirror earlier placeholder's default value for `$N`
                        let mirrored = text[prev_range].to_owned();
                        text.push_str(&mirrored);
                    } else {
                        stop_map.insert(idx, pos..pos);
                    }
                    i = j;
                    continue;
                }
            }
        }
        // Regular UTF-8 character
        let ch = template[i..].chars().next().unwrap_or(' ');
        text.push(ch);
        i += ch.len_utf8();
    }

    let final_pos = text.len();
    let mut stops: Vec<Range<usize>> = Vec::with_capacity(stop_map.len() + 1);
    let mut exit_stop: Option<Range<usize>> = None;
    for (idx, r) in stop_map {
        let abs = (base_offset + r.start)..(base_offset + r.end);
        if idx == 0 {
            exit_stop = Some(abs);
        } else {
            stops.push(abs);
        }
    }
    stops.push(exit_stop.unwrap_or((base_offset + final_pos)..(base_offset + final_pos)));

    ExpandedSnippet { text, stops }
}

/// Active tab-stop navigation session in the code editor.
#[derive(Clone, Debug)]
pub struct SnippetSession {
    pub stops: Vec<Range<usize>>,
    pub active_idx: usize,
    doc_len: usize,
}

impl SnippetSession {
    /// Start a session if there is at least one interactive stop before `$0`.
    pub fn start(stops: Vec<Range<usize>>, doc_len: usize) -> Option<(Self, Range<usize>)> {
        let first = stops.first()?.clone();
        if stops.len() <= 1 && first.is_empty() {
            return None;
        }
        let session = Self {
            stops,
            active_idx: 0,
            doc_len,
        };
        Some((session, first))
    }

    pub fn step_label(&self) -> String {
        let total = self.stops.len().max(1);
        let cur = (self.active_idx + 1).min(total);
        format!("Snippet {cur}/{total} · Tab next · Esc exit")
    }

    /// Reconcile stop ranges after a user edit inside the active stop.
    /// Returns `false` if the cursor jumped outside the active stop and the session should end.
    pub fn on_document_edit(&mut self, new_doc_len: usize, new_cursor: usize) -> bool {
        let delta = new_doc_len as isize - self.doc_len as isize;
        self.doc_len = new_doc_len;
        let Some(active) = self.stops.get(self.active_idx).cloned() else {
            return false;
        };
        let new_active_end = (active.end as isize + delta).max(active.start as isize) as usize;
        if new_cursor < active.start || new_cursor > new_active_end.min(new_doc_len) {
            return false;
        }
        self.stops[self.active_idx].end = new_active_end.min(new_doc_len);
        // Shift every stop located at or after the previous `active.end`
        let prev_end = active.end;
        for (i, stop) in self.stops.iter_mut().enumerate() {
            if i == self.active_idx {
                continue;
            }
            if stop.start >= prev_end {
                stop.start = ((stop.start as isize + delta).max(0) as usize).min(new_doc_len);
                stop.end = ((stop.end as isize + delta).max(stop.start as isize) as usize)
                    .min(new_doc_len);
            }
        }
        true
    }

    /// Advance to the next tab stop (`Tab`). Returns `(next_range, session_finished)`.
    pub fn next_stop(&mut self, doc_len: usize) -> (Range<usize>, bool) {
        if self.active_idx + 1 >= self.stops.len() {
            let last = self
                .stops
                .last()
                .cloned()
                .unwrap_or(doc_len..doc_len);
            return (last.start.min(doc_len)..last.end.min(doc_len), true);
        }
        self.active_idx += 1;
        let r = self.stops[self.active_idx].clone();
        let clamped = r.start.min(doc_len)..r.end.min(doc_len);
        let finished = self.active_idx + 1 >= self.stops.len() && clamped.is_empty();
        (clamped, finished)
    }

    /// Move to the previous tab stop (`Shift+Tab`).
    pub fn prev_stop(&mut self, doc_len: usize) -> Option<Range<usize>> {
        if self.active_idx == 0 {
            return None;
        }
        self.active_idx -= 1;
        let r = self.stops[self.active_idx].clone();
        Some(r.start.min(doc_len)..r.end.min(doc_len))
    }
}

/// Complete catalog of verified Flow Studio & TypeScript/JavaScript snippets.
pub const FLOW_SNIPPETS: &[SnippetDef] = &[
    // ── Shapes & SDF Booleans ─────────────────────────────────────────────────
    SnippetDef {
        trigger: "sphere",
        label: "sphere",
        category: "Shapes & SDF",
        detail: "SDF sphere -> voxelize schematic",
        doc: "Builds a solid voxel sphere with `Field.sphere`.",
        keywords: &["sdf", "field", "ball", "shape", "voxelize"],
        body: "const ${1:shape} = Field.sphere(${2:8});\nreturn { schematic: ${1:shape}.voxelize('${3:minecraft:stone_bricks}', { name: '${4:Sphere}' }) };$0",
        verify: SnippetVerify::Standalone,
    },
    SnippetDef {
        trigger: "box",
        label: "box",
        category: "Shapes & SDF",
        detail: "Rounded SDF box -> voxelize schematic",
        doc: "Builds a beveled box using `Field.box(hx, hy, hz, round)`.",
        keywords: &["sdf", "cube", "rect", "field", "bevel", "shape"],
        body: "const ${1:shape} = Field.box(${2:6}, ${3:4}, ${4:6}, ${5:0.5});\nreturn { schematic: ${1:shape}.voxelize('${6:minecraft:deepslate_bricks}', { name: '${7:Box}' }) };$0",
        verify: SnippetVerify::Standalone,
    },
    SnippetDef {
        trigger: "cylinder",
        label: "cylinder",
        category: "Shapes & SDF",
        detail: "Upright SDF cylinder -> voxelize",
        doc: "Builds an upright Y-axis cylinder with `Field.cylinder(r, halfH)`.",
        keywords: &["sdf", "pillar", "column", "tower", "field", "shape"],
        body: "const ${1:pillar} = Field.cylinder(${2:5}, ${3:6});\nreturn { schematic: ${1:pillar}.voxelize('${4:minecraft:sandstone}', { name: '${5:Cylinder}' }) };$0",
        verify: SnippetVerify::Standalone,
    },
    SnippetDef {
        trigger: "torus",
        label: "torus",
        category: "Shapes & SDF",
        detail: "Horizontal SDF torus ring -> voxelize",
        doc: "Builds a horizontal ring with `Field.torus(majorR, minorR)`.",
        keywords: &["sdf", "ring", "donut", "arch", "field", "shape"],
        body: "const ${1:ring} = Field.torus(${2:8}, ${3:2.5});\nreturn { schematic: ${1:ring}.voxelize('${4:minecraft:gold_block}', { name: '${5:Torus}' }) };$0",
        verify: SnippetVerify::Standalone,
    },
    SnippetDef {
        trigger: "sdf",
        label: "sdf",
        category: "Shapes & SDF",
        detail: "SDF smoothUnion + hollow shell shrine",
        doc: "Blends a cylinder base and dome sphere with `smoothUnion` and hollows it with `shell`.",
        keywords: &["boolean", "smoothUnion", "shell", "dome", "hollow", "field"],
        body: "const base = Field.cylinder(${1:5}, ${2:4});\nconst dome = Field.sphere(${1:5}).translate(0, ${2:4}, 0);\nconst ${3:shrine} = base.smoothUnion(dome, ${4:1.5}).shell(${5:1});\nreturn { schematic: ${3:shrine}.voxelize('${6:minecraft:sandstone}', { name: '${7:Shrine}' }) };$0",
        verify: SnippetVerify::Standalone,
    },
    SnippetDef {
        trigger: "subtract",
        label: "subtract",
        category: "Shapes & SDF",
        detail: "Carve one SDF shape out of another",
        doc: "Subtracts a cutout SDF from a base volume using `.subtract(...)`.",
        keywords: &["sdf", "boolean", "carve", "arch", "doorway", "cutout"],
        body: "const ${1:outer} = Field.box(${2:6}, ${3:5}, ${4:6});\nconst ${5:cutout} = Field.sphere(${6:4.5}).translate(0, 1, 0);\nreturn { schematic: ${1:outer}.subtract(${5:cutout}).voxelize('${7:minecraft:stone_bricks}') };$0",
        verify: SnippetVerify::Standalone,
    },
    SnippetDef {
        trigger: "displace",
        label: "displace",
        category: "Shapes & SDF",
        detail: "Organic 3D Perlin-displaced SDF rock",
        doc: "Displaces a sphere surface with 3D Perlin noise (`Field.perlin3`) for organic shapes.",
        keywords: &["sdf", "noise", "perlin3", "organic", "boulder", "rock", "asteroid"],
        body: "const noise = Field.perlin3(${1:0.12}, ${2:42}, ${3:3});\nconst ${4:rock} = Field.sphere(${5:7}).displace(noise, ${6:2.0});\nreturn { schematic: ${4:rock}.voxelize('${7:minecraft:andesite}', { name: '${8:Boulder}' }) };$0",
        verify: SnippetVerify::Standalone,
    },
    SnippetDef {
        trigger: "voxelize",
        label: "voxelize",
        category: "Shapes & SDF",
        detail: "field.voxelize(mat, { name })",
        doc: "Voxelizes an SDF `Field` into a `Build` schematic.",
        keywords: &["sdf", "field", "schematic", "build"],
        body: "const ${1:schematic} = ${2:field}.voxelize(${3:mat}, { name: '${4:Output}' });$0",
        verify: SnippetVerify::Wrapped {
            prefix: "const field = Field.sphere(4);\nconst mat = Material.solid('minecraft:stone');\n",
            suffix: "\nreturn { schematic };",
        },
    },

    // ── Materials, Palettes & Block Arrays ───────────────────────────────────
    SnippetDef {
        trigger: "palette",
        label: "palette",
        category: "Materials & Palettes",
        detail: "Block array literal (editable inline)",
        doc: "Declares an ordered Minecraft block array with an inline Palette Composer pill.",
        keywords: &["blocks", "array", "wool", "concrete", "list", "colors"],
        body: "const ${1:blocks} = [\n  '${2:minecraft:white_wool}',\n  '${3:minecraft:light_gray_wool}',\n  '${4:minecraft:gray_wool}',\n];$0",
        verify: SnippetVerify::Wrapped {
            prefix: "",
            suffix: "\nconst b = Build.create('Palette');\nblocks.forEach((blk, i) => b.set(i, 0, 0, blk));\nreturn { schematic: b };",
        },
    },
    SnippetDef {
        trigger: "palgrad",
        label: "palgrad",
        category: "Materials & Palettes",
        detail: "Palette.gradient(from, to, steps, family)",
        doc: "Generates a perceptually smooth Oklab array of Minecraft blocks between two blocks or hex colours.",
        keywords: &["palette", "gradient", "blocks", "array", "ramp", "oklab", "fade"],
        body: "const ${1:blocks} = Palette.gradient('${2:minecraft:deepslate}', '${3:minecraft:white_concrete}', ${4:6}, '${5:solid}');$0",
        verify: SnippetVerify::Wrapped {
            prefix: "",
            suffix: "\nconst b = Build.create('Gradient');\nblocks.forEach((blk, i) => b.set(i, 0, 0, blk));\nreturn { schematic: b };",
        },
    },
    SnippetDef {
        trigger: "gradient",
        label: "gradient",
        category: "Materials & Palettes",
        detail: "Material.oklabGradient(colorA, colorB, opts)",
        doc: "Creates a smooth Oklab block-palette gradient `Material` along an axis.",
        keywords: &["material", "oklab", "color", "fade", "concrete", "wool"],
        body: "const ${1:mat} = Material.oklabGradient('${2:#38bdf8}', '${3:#1e3a8a}', {\n  family: '${4:concrete}',\n  axis: '${5:y}',\n  min: ${6:-8},\n  max: ${7:8},\n  dither: ${8:true},\n});$0",
        verify: SnippetVerify::Wrapped {
            prefix: "",
            suffix: "\nreturn { schematic: Field.sphere(5).voxelize(mat) };",
        },
    },
    SnippetDef {
        trigger: "weighted",
        label: "weighted",
        category: "Materials & Palettes",
        detail: "Material.weighted(blocks, weights, seed)",
        doc: "Deterministic random block mix for weathered stone or textured walls.",
        keywords: &["material", "texture", "weathered", "random", "mix", "blocks"],
        body: "const ${1:mat} = Material.weighted(\n  ['${2:minecraft:stone_bricks}', '${3:minecraft:mossy_stone_bricks}', '${4:minecraft:cracked_stone_bricks}'],\n  [${5:0.65}, ${6:0.2}, ${7:0.15}],\n  ${8:17},\n);$0",
        verify: SnippetVerify::Wrapped {
            prefix: "",
            suffix: "\nreturn { schematic: Field.box(4, 4, 4).voxelize(mat) };",
        },
    },
    SnippetDef {
        trigger: "bytag",
        label: "bytag",
        category: "Materials & Palettes",
        detail: "Material.byTag({ 1: matA, 2: matB })",
        doc: "Paints tagged SDF parts with different materials and optional seam blending.",
        keywords: &["material", "tag", "multi", "sdf", "blend"],
        body: "const body = Field.box(${1:5}, ${2:4}, ${1:5}, 0.5).tag(1);\nconst roof = Field.sphere(${1:5}).translate(0, ${2:4}, 0).tag(2);\nconst mat = Material.byTag({\n  1: '${3:minecraft:stone_bricks}',\n  2: '${4:minecraft:oxidized_copper}',\n}, ${5:true});\nreturn { schematic: body.union(roof).voxelize(mat) };$0",
        verify: SnippetVerify::Standalone,
    },

    // ── Noise Terrain, Grids & Biomes ────────────────────────────────────────
    SnippetDef {
        trigger: "terrain",
        label: "terrain",
        category: "Terrain & Grids",
        detail: "Eroded Perlin heightmap + terrain map image",
        doc: "Samples 2D Perlin noise into a `Grid`, runs thermal erosion, and builds both a 3D schematic and 2D terrain map.",
        keywords: &["grid", "noise", "perlin", "heightmap", "erode", "landscape", "water"],
        body: "const raw = Grid.fromField(Field.perlin2(${1:0.08}, ${2:42}, ${3:4}), ${4:32}, ${4:32}).normalize();\nconst ${5:grid} = raw.erode(${6:12}, 0.03, 0.3).normalize();\nreturn {\n  schematic: ${5:grid}.toHeightmap({ amplitude: ${7:16}, waterY: ${8:4}, water: 'minecraft:water' }),\n  map: Image.fromField(${5:grid}, 'terrain'),\n};$0",
        verify: SnippetVerify::Standalone,
    },
    SnippetDef {
        trigger: "biomes",
        label: "biomes",
        category: "Terrain & Grids",
        detail: "Multi-biome elevation + moisture terrain",
        doc: "Combines elevation and moisture grids using `grid.toBiomes(moisture, opts)`.",
        keywords: &["grid", "terrain", "desert", "snow", "forest", "landscape", "noise"],
        body: "const elev = Grid.fromField(Field.perlin2(${1:0.06}, ${2:7}, 4), ${3:32}, ${3:32}).normalize();\nconst moist = Grid.fromField(Field.perlin2(0.05, ${4:99}, 3), ${3:32}, ${3:32}).normalize();\nreturn {\n  schematic: elev.toBiomes(moist, {\n    amplitude: ${5:20},\n    waterY: ${6:5},\n    biomes: [\n      { min_elev: 0.72, surface: 'minecraft:snow_block', subsurface: 'minecraft:stone' },\n      { max_moist: 0.38, surface: 'minecraft:sand', subsurface: 'minecraft:sandstone' },\n      { surface: 'minecraft:grass_block', subsurface: 'minecraft:dirt' },\n    ],\n  }),\n};$0",
        verify: SnippetVerify::Standalone,
    },
    SnippetDef {
        trigger: "terrace",
        label: "terrace",
        category: "Terrain & Grids",
        detail: "Terraced & smoothed plateau heightmap",
        doc: "Quantizes a noise grid into stepped plateaus with `.terrace(steps).blur(radius)`.",
        keywords: &["grid", "terrain", "mesa", "steps", "plateau", "blur"],
        body: "const g = Grid.fromField(Field.perlin2(${1:0.07}, ${2:11}, 3), ${3:32}, ${3:32})\n  .normalize()\n  .terrace(${4:6})\n  .blur(${5:1});\nreturn { schematic: g.toHeightmap({ amplitude: ${6:18}, waterY: 0, water: false, surface: '${7:minecraft:terracotta}' }) };$0",
        verify: SnippetVerify::Standalone,
    },

    // ── Direct Build & Stamping ──────────────────────────────────────────────
    SnippetDef {
        trigger: "build",
        label: "build",
        category: "Build & Stamping",
        detail: "Direct Build.create with hollowBox & doorway",
        doc: "Creates a direct block canvas (`Build.create`), draws walls, carves a doorway, and adds a lantern.",
        keywords: &["schematic", "hollowBox", "walls", "tower", "blocks", "set"],
        body: "const ${1:b} = Build.create('${2:Mini Tower}');\n${1:b}.hollowBox(0, 0, 0, ${3:4}, ${4:5}, ${3:4}, '${5:minecraft:stone_bricks}');\n${1:b}.box(2, 1, 0, 2, 2, 0, 'minecraft:air');\n${1:b}.set(2, ${4:5} + 1, 2, '${6:minecraft:lantern}');\nreturn { schematic: ${1:b}, total: ${1:b}.blockCount() };$0",
        verify: SnippetVerify::Standalone,
    },
    SnippetDef {
        trigger: "stamp",
        label: "stamp",
        category: "Build & Stamping",
        detail: "Stamp & rotate a modular build around a courtyard",
        doc: "Builds one reusable module and stamps rotated copies with `.paste(mod, dx, dy, dz)` and `.rotateY(90)`.",
        keywords: &["build", "paste", "rotateY", "modular", "repeat", "courtyard"],
        body: "const mod = Build.create('Module');\nmod.box(0, 0, 0, 2, ${1:3}, 0, '${2:minecraft:stone_bricks}');\nmod.set(1, ${1:3} + 1, 0, '${3:minecraft:lantern}');\nconst scene = Build.create('${4:Courtyard}');\nfor (let i = 0; i < 4; i++) {\n  scene.paste(mod, i * ${5:4}, 0, 0);\n  mod.rotateY(90);\n}\nreturn { schematic: scene };$0",
        verify: SnippetVerify::Standalone,
    },
    SnippetDef {
        trigger: "fillexpr",
        label: "fillexpr",
        category: "Build & Stamping",
        detail: "b.fillExpr(bounds, expr, palette)",
        doc: "Evaluates a native per-voxel math formula across bounds without JS loop overhead.",
        keywords: &["build", "formula", "math", "wave", "sin", "expr", "pattern"],
        body: "const ${1:b} = Build.create('${2:Wave Tile}');\n${1:b}.fillExpr(\n  [0, 0, 0, ${3:12}, ${4:4}, ${3:12}],\n  '${5:if y <= 2.0 + sin(x * 0.5) * 1.5 { 1 } else { 0 }}',\n  ['${6:minecraft:prismarine_bricks}'],\n);\nreturn { schematic: ${1:b} };$0",
        verify: SnippetVerify::Standalone,
    },
    SnippetDef {
        trigger: "bom",
        label: "bom",
        category: "Build & Stamping",
        detail: "Bill of materials (counts + CSV table)",
        doc: "Computes sorted block counts from a `Build` and formats them as a downloadable CSV table.",
        keywords: &["counts", "table", "csv", "materials", "list", "measure"],
        body: "const ${1:counts} = ${2:b}.counts();\nconst ${3:csv} = Table.toCsv(${1:counts});$0",
        verify: SnippetVerify::Wrapped {
            prefix: "const b = Build.create('T');\nb.set(0, 0, 0, 'minecraft:stone');\n",
            suffix: "\nreturn { schematic: b, bom: csv };",
        },
    },

    // ── Containers & Block Data ──────────────────────────────────────────────
    SnippetDef {
        trigger: "chest",
        label: "chest",
        category: "Containers & Block Data",
        detail: "b.setChest(x, y, z, items, opts)",
        doc: "Places a chest filled with items (auto-splits stacks > 64) with optional facing and custom name.",
        keywords: &["container", "storage", "chest", "items", "loot", "nbt"],
        body: "${1:b}.setChest(${2:0}, ${3:1}, ${4:0}, [\n  ['${5:minecraft:diamond}', ${6:12}],\n  ['${7:minecraft:oak_planks}', ${8:64}],\n], { facing: '${9:south}', name: '${10:Supply Chest}' });$0",
        verify: SnippetVerify::Wrapped {
            prefix: "const b = Build.create('Storage');\n",
            suffix: "\nreturn { schematic: b };",
        },
    },
    SnippetDef {
        trigger: "barrel",
        label: "barrel",
        category: "Containers & Block Data",
        detail: "b.setBarrel(x, y, z, items, opts)",
        doc: "Places a 27-slot barrel facing any direction (`north`/`south`/`east`/`west`/`up`/`down`).",
        keywords: &["container", "storage", "barrel", "items", "comparator"],
        body: "${1:b}.setBarrel(${2:0}, ${3:1}, ${4:0}, [\n  ['${5:minecraft:torch}', ${6:32}],\n], { facing: '${7:up}' });$0",
        verify: SnippetVerify::Wrapped {
            prefix: "const b = Build.create('Storage');\n",
            suffix: "\nreturn { schematic: b };",
        },
    },
    SnippetDef {
        trigger: "hopper",
        label: "hopper",
        category: "Containers & Block Data",
        detail: "b.setHopper(...) — classic 41-1-1-1-1 item filter",
        doc: "Places a 5-slot hopper configured as a standard Minecraft item sorter filter (41 target + 4 filler items).",
        keywords: &["container", "redstone", "hopper", "sorter", "filter", "storage"],
        body: "${1:b}.setHopper(${2:0}, ${3:1}, ${4:0}, [\n  ['${5:minecraft:diamond}', 41],\n  ['${6:minecraft:stick}', 1],\n  ['${6:minecraft:stick}', 1],\n  ['${6:minecraft:stick}', 1],\n  ['${6:minecraft:stick}', 1],\n], { facing: '${7:north}' });$0",
        verify: SnippetVerify::Wrapped {
            prefix: "const b = Build.create('Sorter');\n",
            suffix: "\nreturn { schematic: b };",
        },
    },
    SnippetDef {
        trigger: "shulker",
        label: "shulker",
        category: "Containers & Block Data",
        detail: "b.setShulker(x, y, z, items, { color })",
        doc: "Places a dyed 27-slot shulker box pre-loaded with kit items.",
        keywords: &["container", "storage", "shulker", "box", "kit", "color"],
        body: "${1:b}.setShulker(${2:0}, ${3:1}, ${4:0}, [\n  ['${5:minecraft:stone_bricks}', ${6:64}],\n  ['${7:minecraft:torch}', ${8:32}],\n], { color: '${9:cyan}', facing: '${10:up}', name: '${11:Build Kit}' });$0",
        verify: SnippetVerify::Wrapped {
            prefix: "const b = Build.create('Kit');\n",
            suffix: "\nreturn { schematic: b };",
        },
    },
    SnippetDef {
        trigger: "dispenser",
        label: "dispenser",
        category: "Containers & Block Data",
        detail: "b.setDispenser(x, y, z, items, opts)",
        doc: "Places a 9-slot dispenser loaded with arrows, buckets, or redstone payloads.",
        keywords: &["container", "redstone", "dispenser", "dropper", "arrow", "bucket"],
        body: "${1:b}.setDispenser(${2:0}, ${3:1}, ${4:0}, [\n  ['${5:minecraft:arrow}', ${6:64}],\n  ['${7:minecraft:water_bucket}', 1],\n], { facing: '${8:south}' });$0",
        verify: SnippetVerify::Wrapped {
            prefix: "const b = Build.create('Trap');\n",
            suffix: "\nreturn { schematic: b };",
        },
    },
    SnippetDef {
        trigger: "furnace",
        label: "furnace",
        category: "Containers & Block Data",
        detail: "b.setFurnace(x, y, z, { kind, input, fuel, output })",
        doc: "Places a furnace, blast furnace, or smoker with named input, fuel, and output slots.",
        keywords: &["container", "furnace", "blast_furnace", "smoker", "smelt", "fuel"],
        body: "${1:b}.setFurnace(${2:0}, ${3:1}, ${4:0}, {\n  kind: '${5:blast_furnace}',\n  input: ['${6:minecraft:raw_iron}', ${7:64}],\n  fuel: ['${8:minecraft:coal}', ${9:16}],\n  facing: '${10:south}',\n});$0",
        verify: SnippetVerify::Wrapped {
            prefix: "const b = Build.create('Smelter');\n",
            suffix: "\nreturn { schematic: b };",
        },
    },
    SnippetDef {
        trigger: "brewing",
        label: "brewing",
        category: "Containers & Block Data",
        detail: "b.setBrewingStand(x, y, z, { bottles, ingredient, fuel })",
        doc: "Places a brewing stand loaded with potion bottles, brewing ingredient, and blaze powder fuel.",
        keywords: &["container", "brewing", "potion", "blaze_powder", "nether_wart"],
        body: "${1:b}.setBrewingStand(${2:0}, ${3:1}, ${4:0}, {\n  bottles: ['minecraft:potion', 'minecraft:potion', 'minecraft:potion'],\n  ingredient: '${5:minecraft:nether_wart}',\n  fuel: ['minecraft:blaze_powder', ${6:20}],\n});$0",
        verify: SnippetVerify::Wrapped {
            prefix: "const b = Build.create('Alchemy');\n",
            suffix: "\nreturn { schematic: b };",
        },
    },
    SnippetDef {
        trigger: "csig",
        label: "csig",
        category: "Containers & Block Data",
        detail: "b.setContainerSignal(x, y, z, block, signal)",
        doc: "Calibrates a container with exact minimal items to emit a specific redstone comparator signal (`0–15`).",
        keywords: &["comparator", "signal", "redstone", "power", "calibrate", "barrel", "hopper"],
        body: "${1:b}.setContainerSignal(${2:0}, ${3:1}, ${4:0}, '${5:minecraft:barrel[facing=up]}', ${6:8});$0",
        verify: SnippetVerify::Wrapped {
            prefix: "const b = Build.create('Redstone');\n",
            suffix: "\nreturn { schematic: b };",
        },
    },
    SnippetDef {
        trigger: "jukebox",
        label: "jukebox",
        category: "Containers & Block Data",
        detail: "b.setJukebox(x, y, z, disc)",
        doc: "Places a jukebox loaded with a vanilla music disc (`'pigstep'`, `'cat'`, `'otherside'`, …).",
        keywords: &["jukebox", "music", "disc", "record", "pigstep", "nbt"],
        body: "${1:b}.setJukebox(${2:0}, ${3:1}, ${4:0}, '${5:pigstep}');$0",
        verify: SnippetVerify::Wrapped {
            prefix: "const b = Build.create('Lounge');\n",
            suffix: "\nreturn { schematic: b };",
        },
    },
    SnippetDef {
        trigger: "lectern",
        label: "lectern",
        category: "Containers & Block Data",
        detail: "b.setLectern(x, y, z, pages, { title, author, page })",
        doc: "Places a lectern holding a multi-page written book open to a specific page (for reading or comparator signal).",
        keywords: &["lectern", "book", "written_book", "pages", "comparator", "manual"],
        body: "${1:b}.setLectern(${2:0}, ${3:1}, ${4:0}, [\n  '${5:Welcome to the build!}',\n  '${6:Flip the lever to start.}',\n], { title: '${7:Guide}', author: '${8:Builder}', facing: '${9:south}', page: ${10:1} });$0",
        verify: SnippetVerify::Wrapped {
            prefix: "const b = Build.create('Library');\n",
            suffix: "\nreturn { schematic: b };",
        },
    },
    SnippetDef {
        trigger: "sign",
        label: "sign",
        category: "Containers & Block Data",
        detail: "b.setSign(x, y, z, lines, opts)",
        doc: "Places a standing, wall, or hanging sign with front/back lines, wood type, dye color, glow, and wax.",
        keywords: &["sign", "text", "label", "wall_sign", "hanging_sign", "glowing"],
        body: "${1:b}.setSign(${2:0}, ${3:1}, ${4:0}, ['${5:Storage Room}', '${6:Level 1}'], {\n  wood: '${7:spruce}',\n  color: '${8:white}',\n  glowing: ${9:true},\n  waxed: ${10:true},\n});$0",
        verify: SnippetVerify::Wrapped {
            prefix: "const b = Build.create('Label');\n",
            suffix: "\nreturn { schematic: b };",
        },
    },
    SnippetDef {
        trigger: "itemframe",
        label: "itemframe",
        category: "Containers & Block Data",
        detail: "b.setItemFrame(x, y, z, item, opts)",
        doc: "Attaches an item frame or glow item frame displaying an item (with optional facing, rotation, invisible/fixed).",
        keywords: &["item_frame", "glow_item_frame", "display", "entity", "icon", "label"],
        body: "${1:b}.setItemFrame(${2:0}, ${3:1}, ${4:0}, '${5:minecraft:nether_star}', { facing: '${6:south}', glowing: ${7:true} });$0",
        verify: SnippetVerify::Wrapped {
            prefix: "const b = Build.create('Display');\n",
            suffix: "\nreturn { schematic: b };",
        },
    },
    SnippetDef {
        trigger: "itembom",
        label: "itembom",
        category: "Containers & Block Data",
        detail: "Item shopping list across all containers (b.itemCounts())",
        doc: "Aggregates every item stored across all chests, barrels, hoppers, jukeboxes, and item frames into a CSV table.",
        keywords: &["items", "bom", "shopping", "list", "counts", "table", "csv"],
        body: "const ${1:items} = ${2:b}.itemCounts();\nconst ${3:itemCsv} = Table.toCsv(${1:items});$0",
        verify: SnippetVerify::Wrapped {
            prefix: "const b = Build.create('T');\nb.setChest(0, 0, 0, [['minecraft:diamond', 8]]);\n",
            suffix: "\nreturn { schematic: b, items: itemCsv };",
        },
    },

    // ── Inputs (every kind) ──────────────────────────────────────────────────
    SnippetDef {
        trigger: "inslider",
        label: "inslider",
        category: "Inputs",
        detail: "input.slider(name, { min, max, step, default })",
        doc: "Declares a numeric slider input with range and default value.",
        keywords: &["input", "slider", "range", "param", "number"],
        body: "const ${1:radius} = input.slider('${2:radius}', { min: ${3:2}, max: ${4:24}, step: ${5:1}, default: ${6:8} });$0",
        verify: SnippetVerify::Wrapped {
            prefix: "",
            suffix: "\nreturn { value: radius };",
        },
    },
    SnippetDef {
        trigger: "innumber",
        label: "innumber",
        category: "Inputs",
        detail: "input.number(name, defaultValue)",
        doc: "Declares a numeric input parameter.",
        keywords: &["input", "number", "int", "float", "param"],
        body: "const ${1:count} = input.number('${2:count}', ${3:10});$0",
        verify: SnippetVerify::Wrapped {
            prefix: "",
            suffix: "\nreturn { value: count };",
        },
    },
    SnippetDef {
        trigger: "inblock",
        label: "inblock",
        category: "Inputs",
        detail: "input.block(name, defaultBlock)",
        doc: "Declares a Minecraft block picker input.",
        keywords: &["input", "block", "material", "param"],
        body: "const ${1:block} = input.block('${2:block}', '${3:minecraft:stone_bricks}');$0",
        verify: SnippetVerify::Wrapped {
            prefix: "",
            suffix: "\nconst b = Build.create('B'); b.set(0, 0, 0, block); return { schematic: b };",
        },
    },
    SnippetDef {
        trigger: "intoggle",
        label: "intoggle",
        category: "Inputs",
        detail: "input.toggle(name, defaultValue)",
        doc: "Declares a boolean checkbox / toggle input.",
        keywords: &["input", "boolean", "bool", "checkbox", "flag", "param"],
        body: "const ${1:hollow} = input.toggle('${2:hollow}', ${3:true});$0",
        verify: SnippetVerify::Wrapped {
            prefix: "",
            suffix: "\nreturn { value: hollow };",
        },
    },
    SnippetDef {
        trigger: "inchoice",
        label: "inchoice",
        category: "Inputs",
        detail: "input.choice(name, options, defaultValue)",
        doc: "Declares a dropdown choice / enum input.",
        keywords: &["input", "select", "enum", "dropdown", "options", "param"],
        body: "const ${1:style} = input.choice('${2:style}', ['${3:oak}', '${4:spruce}', '${5:birch}'], '${3:oak}');$0",
        verify: SnippetVerify::Wrapped {
            prefix: "",
            suffix: "\nreturn { value: style };",
        },
    },
    SnippetDef {
        trigger: "inpalette",
        label: "inpalette",
        category: "Inputs",
        detail: "Blocks.palette(input.palette(name, opts))",
        doc: "Declares a configurable block palette input and resolves it with `Blocks.palette(...)`.",
        keywords: &["input", "palette", "blocks", "preset", "param"],
        body: "const ${1:pal} = Blocks.palette(input.palette('${2:palette}', { preset: '${3:concrete}' }));$0",
        verify: SnippetVerify::Wrapped {
            prefix: "",
            suffix: "\nreturn { count: pal.ids.length };",
        },
    },
    SnippetDef {
        trigger: "instring",
        label: "instring",
        category: "Inputs",
        detail: "input.text(name, defaultValue)",
        doc: "Declares a text / string input.",
        keywords: &["input", "text", "string", "name", "label", "param"],
        body: "const ${1:title} = input.text('${2:title}', '${3:My Build}');$0",
        verify: SnippetVerify::Wrapped {
            prefix: "",
            suffix: "\nreturn { value: title };",
        },
    },
    SnippetDef {
        trigger: "invec3",
        label: "invec3",
        category: "Inputs",
        detail: "input.vec3(name, [x, y, z])",
        doc: "Declares a 3D vector `[x, y, z]` input.",
        keywords: &["input", "vec3", "vector", "offset", "position", "param"],
        body: "const ${1:offset} = input.vec3('${2:offset}', [${3:0}, ${4:0}, ${5:0}]);$0",
        verify: SnippetVerify::Wrapped {
            prefix: "",
            suffix: "\nreturn { value: offset };",
        },
    },
    SnippetDef {
        trigger: "infile",
        label: "infile",
        category: "Inputs",
        detail: "input.file(name)",
        doc: "Declares an uploaded file input (image, schematic, or 3D mesh; returns `null` until uploaded).",
        keywords: &["input", "file", "upload", "image", "obj", "glb", "schem"],
        body: "const ${1:file} = input.file('${2:file}');$0",
        verify: SnippetVerify::Wrapped {
            prefix: "",
            suffix: "\nreturn { hasFile: Boolean(file) };",
        },
    },

    // ── Outputs (every kind) ─────────────────────────────────────────────────
    SnippetDef {
        trigger: "retschem",
        label: "retschem",
        category: "Outputs",
        detail: "return { schematic }",
        doc: "Returns a single 3D schematic output.",
        keywords: &["return", "output", "schematic", "build"],
        body: "return { schematic: ${1:b} };$0",
        verify: SnippetVerify::Wrapped {
            prefix: "const b = Build.create('Out'); b.set(0, 0, 0, 'minecraft:stone');\n",
            suffix: "",
        },
    },
    SnippetDef {
        trigger: "retbundle",
        label: "retbundle",
        category: "Outputs",
        detail: "return { schematic, litematic, bom }",
        doc: "Returns a multi-output bundle with 3D schematic, downloadable `.litematic` export, and CSV bill of materials.",
        keywords: &["return", "output", "bundle", "export", "litematic", "bom", "table", "csv"],
        body: "return {\n  schematic: ${1:b},\n  litematic: Blocks.export(${1:b}, '${2:litematic}'),\n  bom: Table.toCsv(${1:b}.counts()),\n};$0",
        verify: SnippetVerify::Wrapped {
            prefix: "const b = Build.create('Out'); b.set(0, 0, 0, 'minecraft:stone');\n",
            suffix: "",
        },
    },
    SnippetDef {
        trigger: "retimg",
        label: "retimg",
        category: "Outputs",
        detail: "return { schematic, preview }",
        doc: "Returns both a 3D schematic and a 2D `Image` preview.",
        keywords: &["return", "output", "image", "png", "preview"],
        body: "return {\n  schematic: ${1:b},\n  preview: ${2:img},\n};$0",
        verify: SnippetVerify::Wrapped {
            prefix: "const b = Build.create('Out'); b.set(0, 0, 0, 'minecraft:stone');\nconst img = Image.create(4, 4).fill(56, 189, 248, 255);\n",
            suffix: "",
        },
    },

    // ── Pixel Art ────────────────────────────────────────────────────────────
    SnippetDef {
        trigger: "pixelart",
        label: "pixelart",
        category: "Pixel Art",
        detail: "Procedural gradient Image -> Blocks.pixelArt",
        doc: "Draws an RGBA `Image` gradient and converts it to dithered Minecraft pixel art.",
        keywords: &["image", "dither", "bayer4", "wall", "mapart", "palette", "blocks"],
        body: "const size = ${1:16};\nconst img = Image.create(size, size);\nfor (let y = 0; y < size; y++) {\n  const [r, g, b] = Image.ramp([[30, 58, 138], [249, 115, 22]], y / (size - 1));\n  for (let x = 0; x < size; x++) img.setPixel(x, y, r, g, b, 255);\n}\nreturn {\n  schematic: Blocks.pixelArt(img, Palette.${2:concrete}(), { orientation: '${3:wall_xy}', dither: '${4:bayer4}' }),\n  preview: img,\n};$0",
        verify: SnippetVerify::Standalone,
    },
    SnippetDef {
        trigger: "imgart",
        label: "imgart",
        category: "Pixel Art",
        detail: "Uploaded image -> Blocks.image -> Blocks.pixelArt",
        doc: "Converts an uploaded PNG/JPEG/WebP `input.file` into Minecraft pixel art (with a procedural fallback before upload).",
        keywords: &["image", "upload", "file", "pixelArt", "photo", "dither"],
        body: "const file = input.file('${1:image}');\nconst width = input.slider('${2:width}', { min: 8, max: 128, step: 4, default: ${3:32} });\nconst pal = Blocks.palette(input.palette('palette', { preset: '${4:concrete}' }));\nconst img = file ? Blocks.image(file, width) : Image.create(16, 16).fill(56, 189, 248, 255);\nreturn {\n  schematic: Blocks.pixelArt(img, pal, { orientation: '${5:wall_xy}', dither: '${6:floyd_steinberg}' }),\n  preview: img,\n};$0",
        verify: SnippetVerify::Standalone,
    },

    // ── Redstone Simulation ──────────────────────────────────────────────────
    SnippetDef {
        trigger: "sim",
        label: "sim",
        category: "Redstone Sim",
        detail: "Barrel + comparator + wire + Sim.from + settle + bakeTo",
        doc: "Creates a tick-accurate redstone signal meter bench, settles the circuit, and bakes live block states back into the build.",
        keywords: &["redstone", "circuit", "timeline", "tick", "lamp", "comparator", "settle"],
        body: "const b = Build.create('${1:Redstone Bench}');\nb.box(0, 0, 0, 10, 0, 2, 'minecraft:smooth_stone');\nb.setBarrelSignal(0, 1, 1, ${2:7}, 'east');\nb.set(1, 1, 1, 'minecraft:comparator[facing=west,mode=compare]');\nfor (let i = 0; i < 8; i++) {\n  b.set(2 + i, 1, 1, 'minecraft:redstone_wire');\n}\nconst sim = Sim.from(b).recordTimeline();\nconst res = sim.settle(${3:40});\nsim.bakeTo(b);\nreturn { schematic: b, endWire: sim.get(8, 1, 1), ticks: res.tick };$0",
        verify: SnippetVerify::Standalone,
    },
    SnippetDef {
        trigger: "barrel",
        label: "barrel",
        category: "Redstone Sim",
        detail: "b.setBarrelSignal(x, y, z, signal, facing)",
        doc: "Places a barrel filled to emit an exact redstone comparator signal (`0..15`).",
        keywords: &["redstone", "comparator", "signal", "strength", "container"],
        body: "${1:b}.setBarrelSignal(${2:0}, ${3:0}, ${4:0}, ${5:7}, '${6:up}');$0",
        verify: SnippetVerify::Wrapped {
            prefix: "const b = Build.create('Barrel');\n",
            suffix: "\nreturn { schematic: b };",
        },
    },

    // ── Animation ────────────────────────────────────────────────────────────
    SnippetDef {
        trigger: "anim",
        label: "anim",
        category: "Animation",
        detail: "BuildAnimation drop-and-pop construction replay",
        doc: "Records ordered block placements into a `BuildAnimation` with drop-and-pop timing.",
        keywords: &["animation", "replay", "timelapse", "drop", "steps", "buildAnimation"],
        body: "const anim = BuildAnimation.create('${1:Build Replay}')\n  .setDropAndPop(${2:500}, ${3:6})\n  .setStepMs(${4:60});\nfor (let y = 0; y < ${5:5}; y++) {\n  anim.setBlock(0, y, 0, '${6:minecraft:stone_bricks}');\n}\nreturn { schematic: anim.toBuild(), durationMs: anim.durationMs() };$0",
        verify: SnippetVerify::Standalone,
    },

    // ── General JS / TS Control Flow & Helpers ───────────────────────────────
    SnippetDef {
        trigger: "for",
        label: "for",
        category: "Control Flow",
        detail: "for (let i = 0; i < count; i++) { ... }",
        doc: "Indexed `for` loop with tab stops on index variable and bound.",
        keywords: &["loop", "iterate", "repeat"],
        body: "for (let ${1:i} = 0; ${1:i} < ${2:count}; ${1:i}++) {\n  $0\n}",
        verify: SnippetVerify::Wrapped {
            prefix: "const count = 4;\nlet sum = 0;\n",
            suffix: "\nreturn { sum };",
        },
    },
    SnippetDef {
        trigger: "forof",
        label: "forof",
        category: "Control Flow",
        detail: "for (const item of items) { ... }",
        doc: "`for..of` iteration loop over an array or block list.",
        keywords: &["loop", "iterate", "array", "each"],
        body: "for (const ${1:item} of ${2:items}) {\n  $0\n}",
        verify: SnippetVerify::Wrapped {
            prefix: "const items = ['minecraft:stone'];\n",
            suffix: "\nreturn { count: items.length };",
        },
    },
    SnippetDef {
        trigger: "forxyz",
        label: "forxyz",
        category: "Control Flow",
        detail: "Nested 3D voxel loop (y, z, x)",
        doc: "Nested 3D `y / z / x` voxel iteration loop.",
        keywords: &["loop", "3d", "voxel", "grid", "volume", "blocks"],
        body: "for (let y = 0; y < ${1:height}; y++) {\n  for (let z = 0; z < ${2:depth}; z++) {\n    for (let x = 0; x < ${3:width}; x++) {\n      $0\n    }\n  }\n}",
        verify: SnippetVerify::Wrapped {
            prefix: "const height = 2, depth = 2, width = 2;\n",
            suffix: "\nreturn { ok: true };",
        },
    },
    SnippetDef {
        trigger: "if",
        label: "if",
        category: "Control Flow",
        detail: "if (condition) { ... }",
        doc: "Conditional `if` block.",
        keywords: &["branch", "cond"],
        body: "if (${1:condition}) {\n  $0\n}",
        verify: SnippetVerify::Wrapped {
            prefix: "const condition = true;\n",
            suffix: "\nreturn { ok: true };",
        },
    },
    SnippetDef {
        trigger: "ifelse",
        label: "ifelse",
        category: "Control Flow",
        detail: "if (condition) { ... } else { ... }",
        doc: "Conditional `if / else` block.",
        keywords: &["branch", "else", "cond"],
        body: "if (${1:condition}) {\n  ${2:// then}\n} else {\n  $0\n}",
        verify: SnippetVerify::Wrapped {
            prefix: "const condition = false;\n",
            suffix: "\nreturn { ok: true };",
        },
    },
    SnippetDef {
        trigger: "switch",
        label: "switch",
        category: "Control Flow",
        detail: "switch (value) { case ...: default: }",
        doc: "Multi-branch `switch` statement.",
        keywords: &["branch", "case", "choice", "enum"],
        body: "switch (${1:style}) {\n  case '${2:oak}':\n    ${3:// handle case}\n    break;\n  default:\n    $0\n}",
        verify: SnippetVerify::Wrapped {
            prefix: "const style = 'oak';\n",
            suffix: "\nreturn { ok: true };",
        },
    },
    SnippetDef {
        trigger: "function",
        label: "function",
        category: "Control Flow",
        detail: "function name(params) { ... }",
        doc: "Declares a named helper function.",
        keywords: &["fn", "helper", "def"],
        body: "function ${1:helper}(${2:x}) {\n  $0\n  return ${2:x};\n}",
        verify: SnippetVerify::Wrapped {
            prefix: "",
            suffix: "\nreturn { out: helper(42) };",
        },
    },
    SnippetDef {
        trigger: "fn",
        label: "fn",
        category: "Control Flow",
        detail: "function helper(x) { ... }",
        doc: "Quick helper function template.",
        keywords: &["function", "helper", "def"],
        body: "function ${1:helper}(${2:x}) {\n  $0\n  return ${2:x};\n}",
        verify: SnippetVerify::Wrapped {
            prefix: "",
            suffix: "\nreturn { out: helper(7) };",
        },
    },
    SnippetDef {
        trigger: "arrow",
        label: "arrow",
        category: "Control Flow",
        detail: "const fn = (x) => ...",
        doc: "Declares a concise arrow helper function.",
        keywords: &["lambda", "fn", "function", "callback"],
        body: "const ${1:fn} = (${2:x}) => ${3:x};$0",
        verify: SnippetVerify::Wrapped {
            prefix: "",
            suffix: "\nreturn { out: fn(5) };",
        },
    },
    SnippetDef {
        trigger: "try",
        label: "try",
        category: "Control Flow",
        detail: "try { ... } catch (err) { ... }",
        doc: "Error-handling `try / catch` block logging warnings via `Logger`.",
        keywords: &["catch", "error", "exception"],
        body: "try {\n  ${1:// work}\n} catch (${2:err}) {\n  Logger.warn(String(${2:err}));\n}$0",
        verify: SnippetVerify::Wrapped {
            prefix: "",
            suffix: "\nreturn { ok: true };",
        },
    },
    SnippetDef {
        trigger: "rng",
        label: "rng",
        category: "Control Flow",
        detail: "const rng = Random.seeded(42)",
        doc: "Creates a deterministic seeded RNG (`() => number` in `[0, 1)`).",
        keywords: &["random", "seed", "deterministic", "pick"],
        body: "const ${1:rng} = Random.seeded(${2:42});$0",
        verify: SnippetVerify::Wrapped {
            prefix: "",
            suffix: "\nreturn { sample: rng() };",
        },
    },
];

/// Match score for a snippet against a lowercase prefix/query (lower is better; `None` = no match).
pub fn match_snippet_score(snip: &SnippetDef, query_lower: &str) -> Option<u8> {
    if query_lower.is_empty() {
        return Some(2);
    }
    let trig = snip.trigger.to_ascii_lowercase();
    if trig == query_lower {
        return Some(0);
    }
    if trig.starts_with(query_lower) {
        return Some(1);
    }
    if snip
        .keywords
        .iter()
        .any(|kw| kw.to_ascii_lowercase().starts_with(query_lower))
    {
        return Some(2);
    }
    if trig.contains(query_lower)
        || snip
            .keywords
            .iter()
            .any(|kw| kw.to_ascii_lowercase().contains(query_lower))
        || snip.detail.to_ascii_lowercase().contains(query_lower)
    {
        return Some(3);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(not(target_arch = "wasm32"))]
    use flow_engine::{FlowDocument, FlowEngine};
    #[cfg(not(target_arch = "wasm32"))]
    use serde_json::{Map, json};

    #[test]
    fn expands_tab_stops_mirrors_and_indent_correctly() {
        let tpl = "for (let ${1:i} = 0; ${1:i} < ${2:count}; ${1:i}++) {\n  $0\n}";
        let exp = expand_snippet_template(tpl, 10, "  ");
        assert_eq!(exp.text, "for (let i = 0; i < count; i++) {\n    \n  }");
        // Stops: #1 ("i"), #2 ("count"), #0 (empty cursor inside body)
        assert_eq!(exp.stops.len(), 3);
        let rel = |r: &Range<usize>| &exp.text[r.start - 10..r.end - 10];
        assert_eq!(rel(&exp.stops[0]), "i");
        assert_eq!(rel(&exp.stops[1]), "count");
        assert_eq!(rel(&exp.stops[2]), "");

        // Test live offset tracking as user types over stop #1 ("i" -> "idx")
        let doc_len = 10 + exp.text.len();
        let (mut session, first) = SnippetSession::start(exp.stops.clone(), doc_len).unwrap();
        assert_eq!(first, exp.stops[0]);
        // Typing "idx" over "i" adds +2 bytes
        let new_doc_len = doc_len + 2;
        assert!(session.on_document_edit(new_doc_len, first.start + 3));
        let (second, finished) = session.next_stop(new_doc_len);
        assert!(!finished);
        assert_eq!(second, (exp.stops[1].start + 2)..(exp.stops[1].end + 2));
        let (third, finished_end) = session.next_stop(new_doc_len);
        assert!(finished_end);
        assert_eq!(third.start, exp.stops[2].start + 2);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn every_snippet_executes_cleanly_in_flow_engine() {
        let mut engine = FlowEngine::new().expect("create flow engine");
        assert!(
            FLOW_SNIPPETS.len() >= 35,
            "expected a comprehensive snippet catalog, found {}",
            FLOW_SNIPPETS.len()
        );

        for snip in FLOW_SNIPPETS {
            let expanded = expand_snippet_template(snip.body, 0, "");
            assert!(
                !expanded.text.contains("${"),
                "snippet `{}` left unexpanded placeholder in: {}",
                snip.trigger,
                expanded.text
            );
            let script = match snip.verify {
                SnippetVerify::Standalone => expanded.text.clone(),
                SnippetVerify::Wrapped { prefix, suffix } => {
                    format!("{prefix}{}{suffix}", expanded.text)
                }
            };
            let flow = FlowDocument::from_json_str(
                &json!({
                    "format": 3,
                    "name": format!("Snippet {}", snip.trigger),
                    "nodes": [
                        {
                            "id": "code",
                            "type": "code",
                            "position": { "x": 0, "y": 0 },
                            "data": { "code": script }
                        }
                    ],
                    "edges": []
                })
                .to_string(),
            )
            .expect("valid test flow");
            let res = engine.run(&flow, &Map::new());
            assert!(
                res.is_ok(),
                "snippet `{}` failed to run in FlowEngine!\nError: {:?}\nExpanded code:\n{}",
                snip.trigger,
                res.err(),
                script
            );
        }
    }
}
