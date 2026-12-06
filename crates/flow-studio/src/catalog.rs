use nucleation::blockpedia;
use nucleation::building::BlockPalette;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

/// Palette preset metadata matching `@flow/core/src/interface/blockCatalog.ts`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PalettePresetInfo {
    pub id: &'static str,
    pub label: &'static str,
}

pub const PALETTE_PRESETS: &[PalettePresetInfo] = &[
    PalettePresetInfo { id: "solid", label: "Solid blocks" },
    PalettePresetInfo { id: "survival", label: "Survival, full blocks" },
    PalettePresetInfo { id: "all", label: "All blocks" },
    PalettePresetInfo { id: "structural", label: "Structural" },
    PalettePresetInfo { id: "decorative", label: "Decorative" },
    PalettePresetInfo { id: "materials", label: "Materials" },
    PalettePresetInfo { id: "concrete", label: "Concrete" },
    PalettePresetInfo { id: "wool", label: "Wool" },
    PalettePresetInfo { id: "terracotta", label: "Terracotta" },
    PalettePresetInfo { id: "wood", label: "Wood" },
    PalettePresetInfo { id: "grayscale", label: "Grayscale" },
    PalettePresetInfo { id: "custom", label: "Custom list" },
];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PaletteChoice {
    #[serde(default = "default_preset")]
    pub preset: String,
    #[serde(default)]
    pub include: Vec<String>,
    #[serde(default)]
    pub exclude: Vec<String>,
    #[serde(default)]
    pub replace: HashMap<String, String>,
}

fn default_preset() -> String {
    "solid".to_owned()
}

impl Default for PaletteChoice {
    fn default() -> Self {
        Self {
            preset: "solid".to_owned(),
            include: Vec::new(),
            exclude: Vec::new(),
            replace: HashMap::new(),
        }
    }
}

/// Cached entry describing a Minecraft block from `nucleation::blockpedia`.
#[derive(Clone, Debug)]
pub struct BlockEntry {
    pub id: &'static str,
    pub display_name: String,
    pub rgb: Option<[u8; 3]>,
    pub kind: &'static str,
    pub tags: &'static [&'static str],
    #[allow(dead_code)]
    pub full_cube: bool,
    #[allow(dead_code)]
    pub transparent: bool,
}

impl BlockEntry {
    pub fn swatch_rgba(&self) -> u32 {
        let [r, g, b] = self.rgb.unwrap_or([128, 128, 128]);
        ((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | 0xff
    }

    pub fn has_tag(&self, tag: &str) -> bool {
        if tag.contains(':') {
            self.tags.contains(&tag)
        } else {
            self.tags
                .iter()
                .any(|t| t.strip_prefix("minecraft:") == Some(tag))
        }
    }

    pub fn matches_kind(&self, block_kind: &str) -> bool {
        if block_kind.contains(':') {
            self.kind == block_kind
        } else {
            self.kind.strip_prefix("minecraft:") == Some(block_kind)
        }
    }
}

/// Normalize `"stone"` or `"minecraft:oak_stairs[facing=north]"` -> `"minecraft:stone"` / `"minecraft:oak_stairs"`.
pub fn canonical_block_id(raw: &str) -> String {
    let base = raw
        .trim()
        .split('[')
        .next()
        .unwrap_or("")
        .split('{')
        .next()
        .unwrap_or("");
    if base.contains(':') {
        base.to_owned()
    } else {
        format!("minecraft:{base}")
    }
}

fn pretty_block_name(id: &str) -> String {
    let short = id.strip_prefix("minecraft:").unwrap_or(id);
    short
        .split('_')
        .map(|w| {
            let mut chars = w.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Global cached Minecraft block catalog backed directly by `nucleation::blockpedia`.
pub struct BlockCatalog {
    entries: Vec<BlockEntry>,
    by_id: HashMap<&'static str, usize>,
    preset_cache: HashMap<&'static str, Vec<String>>,
}

static CATALOG: OnceLock<BlockCatalog> = OnceLock::new();

pub fn catalog() -> &'static BlockCatalog {
    CATALOG.get_or_init(BlockCatalog::build)
}

impl BlockCatalog {
    fn build() -> Self {
        let mut entries: Vec<BlockEntry> = blockpedia::all_blocks()
            .map(|facts| BlockEntry {
                id: facts.id,
                display_name: pretty_block_name(facts.id),
                rgb: facts.extras.color.map(|c| c.rgb),
                kind: facts.kind,
                tags: facts.tags,
                full_cube: facts.full_cube,
                transparent: facts.transparent,
            })
            .collect();
        entries.sort_by_key(|e| e.id);

        let by_id: HashMap<&'static str, usize> = entries
            .iter()
            .enumerate()
            .map(|(i, e)| (e.id, i))
            .collect();

        let mut preset_cache = HashMap::new();
        let presets: [(&'static str, BlockPalette); 11] = [
            ("solid", BlockPalette::new_solid()),
            (
                "survival",
                BlockPalette::builder().survival_obtainable_only().build(),
            ),
            ("all", BlockPalette::new_all()),
            ("structural", BlockPalette::new_structural()),
            ("decorative", BlockPalette::new_decorative()),
            ("materials", BlockPalette::new_materials()),
            ("concrete", BlockPalette::new_concrete()),
            ("wool", BlockPalette::new_wool()),
            ("terracotta", BlockPalette::new_terracotta()),
            ("wood", BlockPalette::new_wood()),
            ("grayscale", BlockPalette::new_grayscale()),
        ];
        for (name, pal) in presets {
            let mut ids: Vec<String> = pal.block_ids().map(|s| s.to_owned()).collect();
            ids.sort();
            ids.dedup();
            preset_cache.insert(name, ids);
        }
        preset_cache.insert("custom", Vec::new());

        Self {
            entries,
            by_id,
            preset_cache,
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn all(&self) -> &[BlockEntry] {
        &self.entries
    }

    pub fn get(&self, id: &str) -> Option<&BlockEntry> {
        let canon = canonical_block_id(id);
        self.by_id.get(canon.as_str()).map(|&i| &self.entries[i])
    }

    /// Return accurate block RGB from `nucleation::blockpedia`, or a deterministic muted fallback.
    pub fn block_rgb(&self, id: &str) -> [u8; 3] {
        if let Some(entry) = self.get(id)
            && let Some(rgb) = entry.rgb
        {
            return rgb;
        }
        // Deterministic muted color fallback for unknown/modded blocks
        let mut h: u32 = 0x811c_9dc5;
        for b in id.as_bytes() {
            h ^= *b as u32;
            h = h.wrapping_mul(0x0100_0193);
        }
        [
            80 + ((h & 0x7f) as u8),
            80 + (((h >> 8) & 0x7f) as u8),
            80 + (((h >> 16) & 0x7f) as u8),
        ]
    }

    pub fn is_air(id: &str) -> bool {
        let canon = canonical_block_id(id);
        matches!(
            canon.as_str(),
            "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air" | "minecraft:structure_void"
        )
    }

    /// Search Minecraft blocks with optional `tag` and `blockKind` constraints.
    ///
    /// When `query` is non-empty, results are ranked so exact matches come first, followed by
    /// ID/display-name prefix matches, word-boundary (`_<query>`) matches, and general substring
    /// matches (preserving alphabetical order within each tier).
    pub fn search(
        &self,
        query: &str,
        tag_filter: Option<&str>,
        kind_filter: Option<&str>,
        limit: usize,
    ) -> Vec<&BlockEntry> {
        let q = query.trim().to_lowercase();
        let word_q = (!q.is_empty()).then(|| format!("_{q}"));
        let mut ranked: Vec<(u8, &BlockEntry)> = Vec::new();
        for entry in &self.entries {
            if Self::is_air(entry.id) {
                continue;
            }
            if let Some(tag) = tag_filter
                && !tag.is_empty()
                && !entry.has_tag(tag)
            {
                continue;
            }
            if let Some(kind) = kind_filter
                && !kind.is_empty()
                && !entry.matches_kind(kind)
            {
                continue;
            }
            if q.is_empty() {
                ranked.push((0, entry));
                if ranked.len() >= limit {
                    break;
                }
                continue;
            }
            let id_short = entry.id.strip_prefix("minecraft:").unwrap_or(entry.id);
            let disp_lower = entry.display_name.to_lowercase();
            let tier = if id_short == q || disp_lower == q {
                0
            } else if id_short.starts_with(&q) || disp_lower.starts_with(&q) {
                1
            } else if word_q
                .as_deref()
                .is_some_and(|wq| id_short.contains(wq))
            {
                2
            } else if id_short.contains(&q) || disp_lower.contains(&q) {
                3
            } else {
                continue;
            };
            ranked.push((tier, entry));
        }
        if !q.is_empty() {
            ranked.sort_by_key(|(tier, _)| *tier);
            ranked.truncate(limit);
        }
        ranked.into_iter().map(|(_, entry)| entry).collect()
    }

    pub fn preset_blocks(&self, preset_id: &str) -> &[String] {
        self.preset_cache
            .get(preset_id)
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }

    /// Resolve a full `PaletteChoice` (`preset` + `include` - `exclude` with `replace`).
    pub fn resolve_palette(&self, choice: &PaletteChoice) -> Vec<String> {
        let mut set: Vec<String> = if choice.preset == "custom" {
            Vec::new()
        } else {
            self.preset_blocks(&choice.preset).to_vec()
        };
        let mut seen: HashSet<String> = set.iter().cloned().collect();
        for inc in &choice.include {
            let c = canonical_block_id(inc);
            if seen.insert(c.clone()) {
                set.push(c);
            }
        }
        let excluded: HashSet<String> = choice
            .exclude
            .iter()
            .map(|e| canonical_block_id(e))
            .collect();
        set.retain(|id| !excluded.contains(id));

        if !choice.replace.is_empty() {
            let repl: HashMap<String, String> = choice
                .replace
                .iter()
                .map(|(k, v)| (canonical_block_id(k), canonical_block_id(v)))
                .collect();
            for item in &mut set {
                if let Some(to) = repl.get(item) {
                    *item = to.clone();
                }
            }
        }
        set
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blockpedia_catalog_loads_and_filters() {
        let cat = catalog();
        assert!(cat.len() > 500, "expected full vanilla blockpedia, got {}", cat.len());

        let stone = cat.get("stone").expect("minecraft:stone must exist");
        assert_eq!(stone.id, "minecraft:stone");
        assert!(stone.rgb.is_some());
        assert!(stone.full_cube);

        // Search by substring
        let bricks = cat.search("stone_bricks", None, None, 20);
        assert!(bricks.iter().any(|b| b.id == "minecraft:stone_bricks"));

        // Tag filter
        let wools = cat.search("", Some("wool"), None, 50);
        assert!(wools.len() >= 16, "expected >= 16 wool blocks, got {}", wools.len());
        assert!(wools.iter().all(|b| b.has_tag("wool")));

        // Kind filter
        let stairs = cat.search("oak", None, Some("stair"), 50);
        assert!(!stairs.is_empty());
        assert!(stairs.iter().all(|b| b.matches_kind("stair")));
    }

    #[test]
    fn palette_presets_resolve_accurately() {
        let cat = catalog();
        assert_eq!(cat.preset_blocks("concrete").len(), 16);
        assert_eq!(cat.preset_blocks("wool").len(), 16);
        assert!(cat.preset_blocks("solid").len() > 50);
        assert!(cat.preset_blocks("survival").len() > 50);
        assert!(cat.preset_blocks("wood").len() >= 6);

        let choice = PaletteChoice {
            preset: "concrete".to_owned(),
            include: vec!["minecraft:gold_block".to_owned()],
            exclude: vec!["minecraft:white_concrete".to_owned()],
            replace: HashMap::new(),
        };
        let resolved = cat.resolve_palette(&choice);
        assert!(resolved.contains(&"minecraft:gold_block".to_owned()));
        assert!(!resolved.contains(&"minecraft:white_concrete".to_owned()));
        assert_eq!(resolved.len(), 16);
    }
}
