//! Structured in-editor Scripting Guides (matching all 7 OpenSchematic documentation guides).
//!
//! Pure static text with lazy-loaded host image URLs (`/docs/scripts/*.png`) so the WASM
//! bundle stays lightweight and never bundles Mojang assets. Every `runnable: true` code block
//! is executed against `FlowEngine` in `flow-engine/tests/api_parity_tests.rs`.

/// Content block inside a guide section.
#[derive(Clone, Copy, Debug)]
pub enum GuideBlock {
    Paragraph(&'static str),
    Bullets(&'static [&'static str]),
    Callout {
        title: &'static str,
        body: &'static str,
    },
    Code {
        label: &'static str,
        code: &'static str,
        runnable: bool,
    },
    Image {
        /// Host-relative image path, e.g. `"/docs/scripts/ref-primitives.png"`.
        path: &'static str,
        caption: &'static str,
    },
}

/// One titled section inside a [`GuideDoc`].
#[derive(Clone, Copy, Debug)]
pub struct GuideSection {
    pub id: &'static str,
    pub title: &'static str,
    pub blocks: &'static [GuideBlock],
}

impl GuideSection {
    pub fn body_contains_ci(&self, needle_lower: &str) -> bool {
        for blk in self.blocks {
            match blk {
                GuideBlock::Paragraph(t) => {
                    if t.to_ascii_lowercase().contains(needle_lower) {
                        return true;
                    }
                }
                GuideBlock::Bullets(items) => {
                    if items
                        .iter()
                        .any(|i| i.to_ascii_lowercase().contains(needle_lower))
                    {
                        return true;
                    }
                }
                GuideBlock::Callout { title, body } => {
                    if title.to_ascii_lowercase().contains(needle_lower)
                        || body.to_ascii_lowercase().contains(needle_lower)
                    {
                        return true;
                    }
                }
                GuideBlock::Code { label, code, .. } => {
                    if label.to_ascii_lowercase().contains(needle_lower)
                        || code.to_ascii_lowercase().contains(needle_lower)
                    {
                        return true;
                    }
                }
                GuideBlock::Image { caption, .. } => {
                    if caption.to_ascii_lowercase().contains(needle_lower) {
                        return true;
                    }
                }
            }
        }
        false
    }
}

/// One complete Scripting Guide readable inside the Reference & Guides modal.
#[derive(Clone, Copy, Debug)]
pub struct GuideDoc {
    pub slug: &'static str,
    pub order: u8,
    pub title: &'static str,
    pub excerpt: &'static str,
    pub sections: &'static [GuideSection],
}

pub const SCRIPT_GUIDES: &[GuideDoc] = &[
    // =========================================================================
    // 1. GETTING STARTED
    // =========================================================================
    GuideDoc {
        slug: "scripts-getting-started",
        order: 1,
        title: "Getting started with scripts",
        excerpt: "Write your first Minecraft schematic generator in the browser, wire sliders and block pickers, and export .schem or .litematic files.",
        sections: &[
            GuideSection {
                id: "gs-first-script",
                title: "Your first script",
                blocks: &[
                    GuideBlock::Paragraph(
                        "A script is a small JavaScript or TypeScript program that builds Minecraft structures from parameters. Every time you move a slider, pick a block, or press Cmd/Ctrl+Enter, it runs inside your browser and updates the 3D preview.",
                    ),
                    GuideBlock::Code {
                        label: "Simple stone pillar with a hanging lantern",
                        code: "const height = input.slider('height', { min: 3, max: 20, default: 7 });\nconst block = input.block('block', 'minecraft:stone_bricks');\n\nconst b = Build.create('Pillar');\nb.box(0, 0, 0, 2, 0, 2, 'minecraft:polished_deepslate');\nb.box(1, 1, 1, 1, height, 1, block);\nb.set(1, height + 1, 1, 'minecraft:lantern');\nreturn { schematic: b };",
                        runnable: true,
                    },
                    GuideBlock::Bullets(&[
                        "input.slider / input.block declare interactive controls you can tweak inline beside your code or in the Inputs drawer.",
                        "Build.create('Pillar') starts an empty 3D schematic; coordinates are integers (+X east, +Y up, +Z south).",
                        "return { schematic: b } displays the Build in the live 3D viewer with layer slicing and .schem export.",
                    ]),
                ],
            },
            GuideSection {
                id: "gs-modes",
                title: "Editor modes & shortcuts",
                blocks: &[
                    GuideBlock::Bullets(&[
                        "Code mode (Cmd/Ctrl+1): Full-screen code editor with pinned live 3D output beside it and inline controls.",
                        "Graph / Split / Studio (Cmd/Ctrl+2..4): Wire multiple code nodes, Switches, Repeats, and Bundles on a canvas.",
                        "Run now: Cmd/Ctrl+Enter (or leave Auto enabled to re-run shortly after typing stops).",
                        "Format code: Shift+Alt+F (or toolbar Format). Reference & Guides: F1 or Cmd/Ctrl+K.",
                        "Block & colour pickers: Click any inline block pill, colour swatch, or block array [...] in your code to edit visually.",
                    ]),
                ],
            },
            GuideSection {
                id: "gs-next",
                title: "Where to go next",
                blocks: &[
                    GuideBlock::Bullets(&[
                        "Organic domes, arches, and gradients → Shapes, distance fields & materials.",
                        "Islands, hydraulic erosion, and stamping sub-builds → Terrain grids, builds & stamping.",
                        "Multi-node pipelines, pixel art, and exports → Graphs, inputs, outputs & exports.",
                        "Tick-by-tick redstone testing & animations → Redstone simulation & animation.",
                    ]),
                ],
            },
        ],
    },
    // =========================================================================
    // 2. SHAPES, DISTANCE FIELDS & MATERIALS
    // =========================================================================
    GuideDoc {
        slug: "scripts-fields-and-materials",
        order: 2,
        title: "Shapes, distance fields, and materials",
        excerpt: "Sculpt arches, domes, and smooth organic forms with Field SDFs, combine them with booleans, and paint with weighted noise, Oklab gradients, or tags.",
        sections: &[
            GuideSection {
                id: "fm-primitives",
                title: "Signed distance primitives",
                blocks: &[
                    GuideBlock::Paragraph(
                        "Instead of placing blocks one by one, a Field describes a 3D shape mathematically: negative values are inside (solid), zero is the surface, and positive values are outside (empty). Start from any bounded primitive and call .voxelize(material).",
                    ),
                    GuideBlock::Image {
                        path: "/docs/scripts/ref-primitives.png",
                        caption: "Built-in Field primitives: sphere, box (with optional rounding), ellipsoid, cylinder, and torus.",
                    },
                    GuideBlock::Code {
                        label: "Hollow dome with arched doorway",
                        code: "const dome = Field.sphere(9)\n  .subtract(Field.box(12, 10, 12).translate(0, -10, 0))\n  .shell(1);\nconst doorway = Field.cylinder(2.5, 12).rotate(90, 0, 0).translate(0, 1, 0);\nreturn { schematic: dome.subtract(doorway).voxelize('minecraft:quartz_bricks') };",
                        runnable: true,
                    },
                ],
            },
            GuideSection {
                id: "fm-booleans",
                title: "Booleans, smooth blending & shells",
                blocks: &[
                    GuideBlock::Paragraph(
                        "Combine shapes with .union(), .smoothUnion(other, k), .subtract(cutout), and .intersect(mask). Use .shell(t) to hollow any solid into walls roughly 2*t blocks thick, and .displace(Field.perlin3(...), amp) for weathered rock.",
                    ),
                    GuideBlock::Image {
                        path: "/docs/scripts/compare-smooth-union.png",
                        caption: "Effect of increasing smoothUnion blend radius k from a crisp joint (k=0) to an organic fillet.",
                    },
                    GuideBlock::Image {
                        path: "/docs/scripts/compare-shell.png",
                        caption: "Solid sphere versus .shell(0.75) and .shell(1.5) cross-sections.",
                    },
                    GuideBlock::Callout {
                        title: "Degrees, not radians",
                        body: "Field.rotate(rx, ry, rz) takes DEGREES (90, 180, 45). Passing Math.PI / 2 rotates by only 1.57°.",
                    },
                ],
            },
            GuideSection {
                id: "fm-materials",
                title: "Procedural materials & tagging",
                blocks: &[
                    GuideBlock::Paragraph(
                        "Pass a Material to .voxelize(mat) to paint blocks procedurally: Material.weighted() breaks up flat walls with weathered variants, Material.oklabGradient() transitions smoothly along X/Y/Z, and Field.tag(n) + Material.byTag() paints multiple sub-parts in one pass.",
                    ),
                    GuideBlock::Image {
                        path: "/docs/scripts/ref-materials.png",
                        caption: "Material styles: solid, weighted stone weathering, Oklab gradient, islandTerrain, and byTag.",
                    },
                    GuideBlock::Code {
                        label: "Tagged multi-material archway",
                        code: "const arch = Field.torus(7, 2).rotate(90, 0, 0).tag(1);\nconst plinth = Field.box(9, 2, 4, 0.5).translate(0, -6, 0).tag(2);\nconst mat = Material.byTag({\n  1: Material.oklabGradient('#1d4ed8', '#f59e0b', { family: 'terracotta', axis: 'y', min: -6, max: 9 }),\n  2: Material.weighted(['minecraft:stone_bricks', 'minecraft:mossy_stone_bricks', 'minecraft:cracked_stone_bricks'], [0.6, 0.2, 0.2], 7),\n});\nreturn { schematic: arch.union(plinth).voxelize(mat) };",
                        runnable: true,
                    },
                ],
            },
        ],
    },
    // =========================================================================
    // 3. TERRAIN GRIDS, BUILDS & STAMPING
    // =========================================================================
    GuideDoc {
        slug: "scripts-terrain-and-builds",
        order: 3,
        title: "Terrain grids, builds, and stamping",
        excerpt: "Generate heightmaps from Perlin noise, carve realistic valleys with hydraulic erosion, terrace mesas, and stamp rotated structures across the landscape.",
        sections: &[
            GuideSection {
                id: "tb-heightmaps",
                title: "Building & eroding heightmaps",
                blocks: &[
                    GuideBlock::Paragraph(
                        "A Grid is a 2D array of elevations (width × depth). Sample Field.perlin2 into a Grid, multiply by a radial mask for an island, sculpt with .erode() or .terrace(), and turn it into layered Minecraft terrain with .toHeightmap().",
                    ),
                    GuideBlock::Image {
                        path: "/docs/scripts/compare-erosion.png",
                        caption: "Raw Perlin hills compared against hydraulic erosion (.erode) carving ridges and valleys.",
                    },
                    GuideBlock::Image {
                        path: "/docs/scripts/compare-terraces.png",
                        caption: "Smooth hills versus stepped mesa shelves created with .terrace(steps, sharpness).",
                    },
                    GuideBlock::Code {
                        label: "Eroded alpine ridge with water",
                        code: "const size = 36;\nconst g = Grid.fromField(Field.perlin2(0.07, 42, 4), size, size)\n  .normalize()\n  .erode(20, 0.04, 0.25);\nreturn {\n  schematic: g.toHeightmap({ amplitude: 20, waterY: 5 }),\n};",
                        runnable: true,
                    },
                ],
            },
            GuideSection {
                id: "tb-stamping",
                title: "Stamping & transforming Builds",
                blocks: &[
                    GuideBlock::Paragraph(
                        "Build a reusable watchtower, lantern post, or tree once in its own Build, then rotate (.rotateY(1..3)), mirror (.flipX() / .flipZ()), and stamp it onto your terrain with terrain.paste(part, x, y, z). Directional block states (stairs, logs, trapdoors) rotate automatically.",
                    ),
                    GuideBlock::Code {
                        label: "Stamp four rotated corner towers around a courtyard",
                        code: "const tower = Build.create('Tower');\ntower.hollowBox(0, 0, 0, 3, 5, 3, 'minecraft:stone_bricks');\ntower.set(0, 6, 0, 'minecraft:stone_brick_stairs[facing=south]');\ntower.set(1, 6, 1, 'minecraft:lantern');\n\nconst fort = Build.create('Fort');\nfort.box(0, 0, 0, 11, 0, 11, 'minecraft:cobblestone');\nfort.paste(tower, 0, 1, 0);\ntower.rotateY(90); fort.paste(tower, 8, 1, 0);\ntower.rotateY(90); fort.paste(tower, 8, 1, 8);\ntower.rotateY(90); fort.paste(tower, 0, 1, 8);\nreturn { schematic: fort };",
                        runnable: true,
                    },
                ],
            },
        ],
    },
    // =========================================================================
    // 4. GRAPHS, INPUTS, OUTPUTS & EXPORTS
    // =========================================================================
    GuideDoc {
        slug: "scripts-graph-inputs-outputs",
        order: 4,
        title: "Graphs, inputs, outputs, and exports",
        excerpt: "Organize larger builds into multi-node graphs, pick the right input controls, turn images into dithered pixel art, and export .schem, .litematic, and .mcfunction files.",
        sections: &[
            GuideSection {
                id: "gio-styles",
                title: "Simple scripts vs function generate(inputs)",
                blocks: &[
                    GuideBlock::Paragraph(
                        "Code nodes support both simple top-level scripts (calling input.* helpers and ending with return { ... }) and typed function generate(inputs) blocks for multi-node graphs where upstream wires feed into `inputs`.",
                    ),
                    GuideBlock::Code {
                        label: "Typed generate(inputs) function",
                        code: "function generate(inputs: { radius?: number; wall?: string }) {\n  const r = inputs.radius ?? 5;\n  const wall = inputs.wall ?? 'minecraft:stone_bricks';\n  return { schematic: Field.cylinder(r, 4).shell(0.8).voxelize(wall) };\n}",
                        runnable: true,
                    },
                ],
            },
            GuideSection {
                id: "gio-pixel-art",
                title: "Pixel art & dithering",
                blocks: &[
                    GuideBlock::Paragraph(
                        "Pair Image.create(w, h) (or an uploaded PNG decoded via Blocks.image(file)) with Blocks.pixelArt(img, palette, { orientation, dither }). Floyd-Steinberg and Bayer 4×4 dithering turn smooth gradients into rich block walls.",
                    ),
                    GuideBlock::Image {
                        path: "/docs/scripts/compare-dither.png",
                        caption: "Comparison of nearest-color ('none'), Bayer 4×4 ('bayer4'), and Floyd-Steinberg dithering.",
                    },
                    GuideBlock::Code {
                        label: "Procedural sunset mural + .litematic export",
                        code: "const img = Image.create(24, 16);\nconst stops = [[40, 25, 90], [190, 65, 90], [245, 160, 60], [255, 230, 140]];\nfor (let y = 0; y < 16; y++) {\n  const [r, g, b] = Image.ramp(stops, y / 15);\n  for (let x = 0; x < 24; x++) img.setPixel(x, y, r, g, b, 255);\n}\nconst mural = Blocks.pixelArt(img, Palette.concrete(), { orientation: 'vertical', dither: 'floyd_steinberg' });\nreturn { schematic: mural, artwork: img, litematic: Blocks.export(mural, 'litematic') };",
                        runnable: true,
                    },
                ],
            },
            GuideSection {
                id: "gio-multistage",
                title: "Multi-stage graphs & exports",
                blocks: &[
                    GuideBlock::Bullets(&[
                        "Split large builds into Geometry → Painting → Assembly stages, or add Switch / Branch / Repeat / Map / Bundle nodes in Graph or Studio mode.",
                        "Return Blocks.export(b, 'schem' | 'litematic' | 'mcstructure') for direct downloads.",
                        "Return Mcfunction.builder()...toString() for datapack command files.",
                        "Return Table.toCsv(b.counts()) for survival shopping lists.",
                    ]),
                    GuideBlock::Image {
                        path: "/docs/scripts/example-sunken-citadel.png",
                        caption: "Example multi-stage graph output: eroded lagoon terrain combined with watchtowers, aqueducts, and a gradient dome.",
                    },
                ],
            },
        ],
    },
    // =========================================================================
    // 5. REDSTONE SIMULATION & ANIMATION
    // =========================================================================
    GuideDoc {
        slug: "scripts-simulation-and-animation",
        order: 5,
        title: "Redstone simulation and build animations",
        excerpt: "Verify redstone contraptions tick by tick with Sim, check truth tables automatically, and sequence drop-and-pop build animations.",
        sections: &[
            GuideSection {
                id: "sa-sim",
                title: "Simulating redstone circuits",
                blocks: &[
                    GuideBlock::Paragraph(
                        "Sim.from(build) loads your schematic into a deterministic tick-by-tick Minecraft redstone simulator. Flip levers with sim.use(x, y, z), advance game ticks with sim.step(n) or sim.settle(max), probe outputs with sim.get(x, y, z), and snapshot the lit circuit with sim.bake().",
                    ),
                    GuideBlock::Code {
                        label: "Flip a lever, settle, and verify the lamp turns on",
                        code: "const b = Build.create('Lamp Test');\nb.box(0, 0, 0, 3, 0, 0, 'minecraft:smooth_stone');\nb.set(0, 1, 0, 'minecraft:lever[face=floor,facing=east,powered=false]');\nb.set(1, 1, 0, 'minecraft:redstone_wire');\nb.set(2, 1, 0, 'minecraft:redstone_wire');\nb.set(3, 1, 0, 'minecraft:redstone_lamp');\n\nconst sim = Sim.from(b);\nsim.use(0, 1, 0);\nconst settled = sim.settle(40);\nreturn {\n  schematic: sim.bake('Powered'),\n  settled,\n  lamp: sim.get(3, 1, 0),\n};",
                        runnable: true,
                    },
                    GuideBlock::Callout {
                        title: "Game ticks vs redstone ticks",
                        body: "Minecraft runs at 20 game ticks per second; 1 redstone tick (e.g. a 1-delay repeater) equals 2 game ticks. Use sim.settle(200) for combinational circuits, or sim.step(n) for clocks.",
                    },
                ],
            },
            GuideSection {
                id: "sa-anim",
                title: "Sequencing BuildAnimation timelapses",
                blocks: &[
                    GuideBlock::Paragraph(
                        "BuildAnimation lets you assign every block to an integer sequence group (such as its Y layer or radial ring). Return the animation directly to watch blocks drop and pop into place in the 3D viewer.",
                    ),
                    GuideBlock::Code {
                        label: "Layer-by-layer drop-and-pop tower",
                        code: "const anim = BuildAnimation.create('Rising Tower');\nanim.setStepMs(120).setDropAndPop(300, 4);\nfor (let y = 0; y < 6; y++) {\n  for (let x = 0; x < 3; x++) {\n    for (let z = 0; z < 3; z++) {\n      if (x === 0 || x === 2 || z === 0 || z === 2) {\n        anim.setBlock(x, y, z, 'minecraft:stone_bricks');\n      }\n    }\n  }\n}\nanim.setBlock(1, 6, 1, 'minecraft:lantern');\nreturn { animation: anim, schematic: anim.toBuild() };",
                        runnable: true,
                    },
                ],
            },
        ],
    },
    // =========================================================================
    // 6. RECIPES & TROUBLESHOOTING
    // =========================================================================
    GuideDoc {
        slug: "scripts-recipes-and-troubleshooting",
        order: 6,
        title: "Recipes and troubleshooting",
        excerpt: "Copy-pasteable recipes for domes, weathering, doorways, shopping lists, and block states, plus fixes for every common error message.",
        sections: &[
            GuideSection {
                id: "rt-recipes",
                title: "Quick building recipes",
                blocks: &[
                    GuideBlock::Code {
                        label: "Weathered masonry wall (Material.weighted)",
                        code: "const wall = Field.box(6, 4, 1, 0);\nconst mat = Material.weighted(\n  ['minecraft:stone_bricks', 'minecraft:mossy_stone_bricks', 'minecraft:cracked_stone_bricks', 'minecraft:cobblestone'],\n  [0.5, 0.2, 0.2, 0.1],\n  42,\n);\nreturn { schematic: wall.voxelize(mat) };",
                        runnable: true,
                    },
                    GuideBlock::Code {
                        label: "Directional porch with stairs, logs, and hanging lantern",
                        code: "const b = Build.create('Porch');\nb.box(0, 0, 0, 4, 0, 2, 'minecraft:stone_bricks');\nb.box(0, 1, 0, 0, 3, 0, 'minecraft:spruce_log[axis=y]');\nb.box(4, 1, 0, 4, 3, 0, 'minecraft:spruce_log[axis=y]');\nb.box(1, 3, 0, 3, 3, 0, 'minecraft:spruce_log[axis=x]');\nb.box(1, 1, 2, 3, 1, 2, 'minecraft:stone_brick_stairs[facing=north,half=bottom]');\nb.set(2, 2, 0, 'minecraft:lantern[hanging=true]');\nreturn { schematic: b };",
                        runnable: true,
                    },
                    GuideBlock::Code {
                        label: "Survival shopping list CSV",
                        code: "const b = Build.create('Room');\nb.box(0, 0, 0, 6, 0, 6, 'minecraft:stone_bricks');\nb.walls(0, 1, 0, 6, 3, 6, 'minecraft:oak_planks');\nconst list = b.counts().map(({ block, count }) => ({ block: block.replace('minecraft:', ''), count }));\nreturn { schematic: b, shoppingList: list, csv: Table.toCsv(list) };",
                        runnable: true,
                    },
                ],
            },
            GuideSection {
                id: "rt-errors",
                title: "Common errors & fixes",
                blocks: &[
                    GuideBlock::Bullets(&[
                        "'field is unbounded — explicit bounds required': Pass { bounds: [x1, y1, z1, x2, y2, z2] } to .voxelize() when using Field.perlin3, Field.expr without bounds, or .addConst().",
                        "'blend k must be finite and >= 0' / 'value must be positive': Clamp smoothUnion k >= 0 and skip .shell(t) when t <= 0.",
                        "Rotated shape barely moved: Field.rotate(rx, ry, rz) expects DEGREES (90), not radians (Math.PI / 2).",
                        "hollowBox filled a flat frame solid: When x1===x2, y1===y2, or z1===z2 every cell is on an outer face; draw 4 beams with b.box() instead.",
                        "'The script ran out of time' (20 s): Tighten { bounds }, reduce .erode() passes, or replace triple-nested JS loops with Field.voxelize / b.fillExpr.",
                        "'SDF sampling volume exceeds limit 256000000': Tighten { bounds } tightly around your shape (doubling each side multiplies volume by 8×).",
                        "'Blocks.skin / Schemati.* requires HostProviders': Online calls are disabled in the browser sandbox; use input.file or procedural textures.",
                    ]),
                ],
            },
            GuideSection {
                id: "rt-containers",
                title: "Containers, redstone signals & block data",
                blocks: &[
                    GuideBlock::Paragraph(
                        "Fill chests, barrels, hoppers, shulker boxes, dispensers, furnaces, brewing stands, jukeboxes, lecterns, signs, and item frames with either typed helpers (b.setChest, b.setHopper, b.setSign, …) or Nucleation's inline {…} brace shorthands on b.set(). All block entities and entities round-trip cleanly into .schem and .litematic files.",
                    ),
                    GuideBlock::Code {
                        label: "Storage kit, comparator calibration & brace shorthands",
                        code: "const b = Build.create('Storage Kit');\nb.setChest(0, 0, 0, [['minecraft:diamond', 12], ['minecraft:oak_planks', 130]], { facing: 'south', name: 'Loot' });\nb.setHopper(1, 0, 0, [['minecraft:emerald', 41], ['minecraft:stick', 1], ['minecraft:stick', 1], ['minecraft:stick', 1], ['minecraft:stick', 1]]);\nb.set(2, 0, 0, 'minecraft:barrel[facing=up]{signal=13}');\nb.set(3, 0, 0, 'minecraft:jukebox{record=pigstep}');\nb.setSign(4, 0, 0, ['Storage', 'Level 1'], { wood: 'spruce', glowing: true, waxed: true });\nreturn { schematic: b, items: Table.toCsv(b.itemCounts()) };",
                        runnable: true,
                    },
                    GuideBlock::Bullets(&[
                        "Inline brace shorthands on b.set(): {signal=13}, {signal=9,item=stick}, {items=[diamond*64,emerald*12]}, {record=pigstep}, and raw SNBT fields like Lock:\"key\" or LootTable:\"...\".",
                        "Typed helpers: b.setChest, b.setBarrel, b.setHopper, b.setShulker, b.setDispenser, b.setDropper, b.setFurnace, b.setBrewingStand, b.setContainerSignal, b.setJukebox, b.setLectern, b.setSign, b.setItemFrame.",
                        "Inspect & count: b.getContainer(x, y, z) returns slots, items, customName, and comparator signal (0–15); b.itemCounts() aggregates every item across the build for a survival shopping list.",
                    ]),
                ],
            },
        ],
    },
    // =========================================================================
    // 7. SCRIPT API OVERVIEW & BROWSER LIMITS
    // =========================================================================
    GuideDoc {
        slug: "scripts-api-reference",
        order: 7,
        title: "Script API overview & browser limits",
        excerpt: "High-level map of every global class, namespace, input helper, expression rule, and browser safety ceiling — paired with the live-verified API Reference.",
        sections: &[
            GuideSection {
                id: "ar-map",
                title: "Global API map",
                blocks: &[
                    GuideBlock::Bullets(&[
                        "3D Voxels & Containers: Build (create, fromBytes, set with {signal=/items=/record=}, box, hollowBox, walls, sphere, line, paste, fillExpr, rotateY, flipX, counts, setChest/Barrel/Hopper/Shulker/Dispenser/Furnace/BrewingStand/Jukebox/Lectern/Sign/ItemFrame, getContainer, itemCounts).",
                        "3D Shapes & Painting: Field (sphere, box, ellipsoid, cylinder, torus, perlin2/3, expr, smoothUnion, subtract, shell, displace, tag, voxelize) & Material (solid, weighted, oklabGradient, islandTerrain, byTag).",
                        "2D Terrain: Grid (create, fromField, fromArray, normalize, clamp, terrace, blur, erode, toHeightmap, toBiomes).",
                        "Palettes & Pixel Art: Palette (concrete, wool, terracotta, wood, grayscale, solid, fromBlocks, sorted, gradient) & Image + Blocks (pixelArt, export, measure, voxelizeModel, extrudeFootprints).",
                        "Redstone & Timelapses: Sim (from, use, place, step, settle, get, bake, recordTimeline) & BuildAnimation.",
                        "Commands & Utilities: Mcfunction.builder(), Calculator, Random, Easing, Table, Bytes, Progress, Logger/console, input.*.",
                    ]),
                ],
            },
            GuideSection {
                id: "ar-limits",
                title: "Browser run limits",
                blocks: &[
                    GuideBlock::Bullets(&[
                        "Run timeout: 20 seconds (aim for < 1–2 seconds for responsive sliders).",
                        "Blocks per Build: 60,000,000 max (~500,000 recommended for smooth 3D orbiting).",
                        "Single .voxelize() box: 256,000,000 voxels.",
                        "Grid terrain: 2048 × 2048 cells (4,194,304).",
                        "Image buffer: 64,000,000 bytes (~4000 × 4000 RGBA).",
                        "Single downloadable file / output: 16 MiB.",
                        "Graph Repeat / Map execution: 5,000 steps / depth 16.",
                    ]),
                    GuideBlock::Callout {
                        title: "Live parity guarantee",
                        body: "Every API entry in the Reference tab is checked automatically against the live QuickJS-NG engine in automated tests, and every code example is executed to verify it succeeds.",
                    },
                ],
            },
        ],
    },
];
