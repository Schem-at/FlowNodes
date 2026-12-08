//! Adversarial limit-enforcement tests proving scripts cannot exceed configured wall-clock
//! deadlines, cooperative cancellation flags, block caps, or host memory caps through any
//! native host call by more than a small bounded amount.

use base64::Engine as _;
use flow_engine::export::encode_png;
use flow_engine::value::{FlowValue, RgbaImage};
use flow_engine::{EngineOptions, ErrorCode, FlowDocument, FlowEngine};
use serde_json::{json, Map};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn single_code_doc(code: &str) -> FlowDocument {
    FlowDocument::from_json_str(
        &json!({
            "format": 3,
            "nodes": [
                { "id": "c", "type": "code", "data": { "label": "Adversarial", "code": code } }
            ],
            "edges": []
        })
        .to_string(),
    )
    .expect("valid single-node document")
}

/// Build a compressed solid PNG of `w × h` pixels (~12 KiB for 2000×2000).
fn solid_png_base64(w: u32, h: u32) -> (Vec<u8>, String) {
    let data = [64u8, 160, 220, 255].repeat((w as usize) * (h as usize));
    let img = RgbaImage::from_rgba(w, h, data);
    let png = encode_png(&img).expect("encode solid png");
    let b64 = base64::engine::general_purpose::STANDARD.encode(&png);
    (png, b64)
}

/// Generate a dense subdivided icosahedron/grid OBJ mesh with `n * n * 2` triangles.
fn dense_grid_obj(n: usize) -> String {
    let mut out = String::with_capacity(n * n * 48);
    for z in 0..=n {
        for x in 0..=n {
            let fx = x as f32 / n as f32;
            let fz = z as f32 / n as f32;
            let fy = 0.25 + 0.1 * ((fx * 12.0).sin() * (fz * 12.0).cos());
            out.push_str(&format!("v {fx:.4} {fy:.4} {fz:.4}\n"));
        }
    }
    let stride = n + 1;
    for z in 0..n {
        for x in 0..n {
            let a = z * stride + x + 1;
            let b = a + 1;
            let c = a + stride;
            let d = c + 1;
            out.push_str(&format!("f {a} {b} {d}\nf {a} {d} {c}\n"));
        }
    }
    out
}

// ── 1. Uninterruptible native / rayon calls ─────────────────────────────────

#[test]
fn field_voxelize_12_layer_perlin3_aborts_promptly_on_150ms_deadline() {
    // Exact adversarial pattern from the connector audit: 12 stacked perlin3 noise
    // displacements evaluated across a ~1.73M voxel bounding box (under the 2M cap).
    let code = r#"
        let f = Field.sphere(58);
        for (let i = 0; i < 12; i++) {
            const n = Field.perlin3(0.05 + i * 0.01, 100 + i, 5);
            f = f.displace(n, 0.8);
        }
        return { s: f.voxelize(Material.solid("minecraft:stone"), { bounds: [-60, -60, -60, 59, 59, 59] }) };
    "#;
    let doc = single_code_doc(code);
    let mut engine = FlowEngine::with_options(EngineOptions {
        timeout_ms: 150,
        use_cache: false,
        ..Default::default()
    })
    .unwrap();

    let t0 = Instant::now();
    let err = engine.run(&doc, &Map::new()).unwrap_err();
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(err.code, ErrorCode::Timeout, "expected Timeout, got {err}");
    assert!(
        elapsed_ms < 350.0,
        "Field.voxelize overran 150ms deadline too far: {elapsed_ms:.1}ms"
    );
    eprintln!("[limit_tests] 12-layer perlin3 Field.voxelize 150ms deadline -> aborted in {elapsed_ms:.1}ms");
}

#[test]
fn field_voxelize_depth_material_and_cancel_flag_abort_promptly() {
    // Depth-aware material (`Material.islandTerrain()`) with 12-layer perlin3 + cancel flag.
    let code = r#"
        let f = Field.sphere(56);
        for (let i = 0; i < 10; i++) {
            f = f.displace(Field.perlin3(0.06 + i * 0.01, 10 + i, 5), 0.7);
        }
        return { s: f.voxelize(Material.islandTerrain(), { bounds: [-58, -58, -58, 57, 57, 57] }) };
    "#;
    let doc = single_code_doc(code);

    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_bg = Arc::clone(&cancel);
    let handle = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(40));
        cancel_bg.store(true, Ordering::Relaxed);
    });

    let mut engine = FlowEngine::with_options(EngineOptions {
        timeout_ms: 10_000,
        cancel: Some(cancel),
        use_cache: false,
        ..Default::default()
    })
    .unwrap();

    let t0 = Instant::now();
    let err = engine.run(&doc, &Map::new()).unwrap_err();
    let _ = handle.join();
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(err.code, ErrorCode::Cancelled, "expected Cancelled, got {err}");
    assert!(
        elapsed_ms < 300.0,
        "depth-aware Field.voxelize ignored cancel flag: {elapsed_ms:.1}ms"
    );
    eprintln!("[limit_tests] depth-material Field.voxelize 40ms cancel -> aborted in {elapsed_ms:.1}ms");
}

#[test]
fn grid_erode_from_field_and_blur_respect_deadlines() {
    // 1. Heavy Grid.erode on 1024×1024 with 512 iterations under 150ms deadline.
    let erode_doc = single_code_doc(
        r#"
        const g = Grid.fromField(Field.perlin2(0.03, 7, 2), 1024, 1024);
        return { g: g.erode(512, 0.001, 0.4) };
        "#,
    );
    let mut engine = FlowEngine::with_options(EngineOptions {
        timeout_ms: 150,
        use_cache: false,
        ..Default::default()
    })
    .unwrap();
    let t0 = Instant::now();
    let err = engine.run(&erode_doc, &Map::new()).unwrap_err();
    let erode_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(err.code, ErrorCode::Timeout, "erode expected Timeout, got {err}");
    assert!(
        erode_ms < 300.0,
        "Grid.erode overran 150ms deadline: {erode_ms:.1}ms"
    );
    eprintln!("[limit_tests] Grid.erode 1024x1024x512 150ms deadline -> aborted in {erode_ms:.1}ms");

    // 2. Heavy Grid.fromField with 8-layer perlin3 on 512×512 under 100ms deadline.
    let from_field_doc = single_code_doc(
        r#"
        let f = Field.perlin3(0.04, 1, 6);
        for (let i = 0; i < 8; i++) f = f.displace(Field.perlin3(0.05 + i * 0.01, 20 + i, 5), 1.0);
        return { g: Grid.fromField(f, 512, 512) };
        "#,
    );
    let mut engine = FlowEngine::with_options(EngineOptions {
        timeout_ms: 100,
        use_cache: false,
        ..Default::default()
    })
    .unwrap();
    let t0 = Instant::now();
    let err = engine.run(&from_field_doc, &Map::new()).unwrap_err();
    let ff_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(err.code, ErrorCode::Timeout, "fromField expected Timeout, got {err}");
    assert!(
        ff_ms < 250.0,
        "Grid.fromField overran 100ms deadline: {ff_ms:.1}ms"
    );
    eprintln!("[limit_tests] Grid.fromField 512x512 heavy perlin 100ms deadline -> aborted in {ff_ms:.1}ms");

    // 3. Heavy Grid.blur(64) on 1024×1024 under 100ms deadline.
    let blur_doc = single_code_doc(
        r#"
        const g = Grid.create(1024, 1024, 0.5);
        return { g: g.blur(64) };
        "#,
    );
    let mut engine = FlowEngine::with_options(EngineOptions {
        timeout_ms: 100,
        use_cache: false,
        ..Default::default()
    })
    .unwrap();
    let t0 = Instant::now();
    let err = engine.run(&blur_doc, &Map::new()).unwrap_err();
    let blur_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(err.code, ErrorCode::Timeout, "blur expected Timeout, got {err}");
    assert!(
        blur_ms < 250.0,
        "Grid.blur overran 100ms deadline: {blur_ms:.1}ms"
    );
    eprintln!("[limit_tests] Grid.blur(64) 1024x1024 100ms deadline -> aborted in {blur_ms:.1}ms");
}

#[test]
fn blocks_voxelize_model_enforces_memory_and_deadline_limits() {
    let obj_text = dense_grid_obj(120); // 28,800 triangles
    let obj_b64 = base64::engine::general_purpose::STANDARD.encode(obj_text.as_bytes());

    let doc = FlowDocument::from_json_str(
        &json!({
            "format": 3,
            "nodes": [
                { "id": "a", "type": "asset", "data": { "assetType": "binary", "base64": obj_b64 } },
                {
                    "id": "c",
                    "type": "code",
                    "data": {
                        "code": r#"
                            const res = Blocks.voxelizeModel(
                                { data: inputs.obj, name: "dense.obj" },
                                Palette.solid(),
                                { target_size: 200, hollow: false }
                            );
                            return { s: res.schematic };
                        "#
                    }
                }
            ],
            "edges": [{ "source": "a", "target": "c", "targetHandle": "obj" }]
        })
        .to_string(),
    )
    .unwrap();

    // 1. Tight host memory budget rejects plan.volume * 4 BEFORE voxelizing.
    let mut mem_engine = FlowEngine::with_options(EngineOptions {
        max_total_host_bytes: 2 * 1024 * 1024,
        max_blocks_per_build: 2_000_000,
        use_cache: false,
        ..Default::default()
    })
    .unwrap();
    let mem_err = mem_engine.run(&doc, &Map::new()).unwrap_err();
    assert_eq!(
        mem_err.code,
        ErrorCode::MemoryLimit,
        "voxelizeModel memory cap: {mem_err}"
    );

    // 2. Tight 40ms deadline on heavy filled voxelization aborts promptly.
    let mut time_engine = FlowEngine::with_options(EngineOptions {
        timeout_ms: 40,
        max_blocks_per_build: 2_000_000,
        max_total_host_bytes: 128 * 1024 * 1024,
        use_cache: false,
        ..Default::default()
    })
    .unwrap();
    let t0 = Instant::now();
    let time_err = time_engine.run(&doc, &Map::new()).unwrap_err();
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(
        time_err.code,
        ErrorCode::Timeout,
        "voxelizeModel timeout: {time_err}"
    );
    assert!(
        elapsed_ms < 200.0,
        "Blocks.voxelizeModel overran 40ms deadline: {elapsed_ms:.1}ms"
    );
    eprintln!("[limit_tests] Blocks.voxelizeModel 40ms deadline -> aborted in {elapsed_ms:.1}ms");
}

// ── 2. blocksImage decompression bomb & RunGuard memory accounting ──────────

#[test]
fn blocks_image_rejects_decompression_bomb_and_charges_host_bytes() {
    // Exact connector-report repro: 2000×2000 solid PNG (~12 KB compressed -> 16 MB RGBA).
    let (png_bytes, png_b64) = solid_png_base64(2000, 2000);
    assert!(
        png_bytes.len() < 100_000,
        "expected tiny compressed PNG, got {} bytes",
        png_bytes.len()
    );

    let decode_doc = FlowDocument::from_json_str(
        &json!({
            "format": 3,
            "nodes": [
                { "id": "a", "type": "asset", "data": { "assetType": "binary", "base64": png_b64 } },
                { "id": "c", "type": "code", "data": { "code": "const img = Blocks.image(inputs.raw); return { w: img.width, h: img.height };" } }
            ],
            "edges": [{ "source": "a", "target": "c", "targetHandle": "raw" }]
        })
        .to_string(),
    )
    .unwrap();

    // 1. Under a 4 MiB host byte cap, 16 MB RGBA decode MUST fail with MemoryLimit BEFORE decoding.
    let mut tight = FlowEngine::with_options(EngineOptions {
        max_total_host_bytes: 4 * 1024 * 1024,
        use_cache: false,
        ..Default::default()
    })
    .unwrap();
    let err = tight.run(&decode_doc, &Map::new()).unwrap_err();
    assert_eq!(
        err.code,
        ErrorCode::MemoryLimit,
        "2000x2000 PNG under 4 MiB cap must return MemoryLimit, got {err}"
    );

    // 2. Under a 32 MiB host byte cap, it succeeds AND charges >= 16,000,000 host bytes (not 0!).
    let mut roomy = FlowEngine::with_options(EngineOptions {
        max_total_host_bytes: 32 * 1024 * 1024,
        use_cache: false,
        ..Default::default()
    })
    .unwrap();
    let res = roomy.run(&decode_doc, &Map::new()).expect("fits in 32 MiB");
    assert_eq!(res.outputs["w"].as_f64(), Some(2000.0));
    assert_eq!(res.outputs["h"].as_f64(), Some(2000.0));
    assert!(
        res.stats.host_bytes_used >= 16_000_000,
        "Blocks.image must charge decoded RGBA bytes to RunGuard, got {}",
        res.stats.host_bytes_used
    );

    // 3. Resize bomb: tiny 1×1 PNG requested at width=10000 (400 MB RGBA) -> MemoryLimit.
    let (_, tiny_b64) = solid_png_base64(1, 1);
    let resize_bomb_doc = FlowDocument::from_json_str(
        &json!({
            "format": 3,
            "nodes": [
                { "id": "a", "type": "asset", "data": { "assetType": "binary", "base64": tiny_b64 } },
                { "id": "c", "type": "code", "data": { "code": "const img = Blocks.image(inputs.raw, 10000); return { w: img.width };" } }
            ],
            "edges": [{ "source": "a", "target": "c", "targetHandle": "raw" }]
        })
        .to_string(),
    )
    .unwrap();
    let resize_err = roomy.run(&resize_bomb_doc, &Map::new()).unwrap_err();
    assert_eq!(
        resize_err.code,
        ErrorCode::MemoryLimit,
        "resize bomb must return MemoryLimit, got {resize_err}"
    );

    // 4. Asset node image decompression bomb under 4 MiB budget -> MemoryLimit BEFORE full decode.
    let asset_img_doc = FlowDocument::from_json_str(
        &json!({
            "format": 3,
            "nodes": [
                { "id": "a", "type": "asset", "data": { "assetType": "image", "base64": png_b64 } },
                { "id": "o", "type": "output", "data": { "label": "img" } }
            ],
            "edges": [{ "source": "a", "target": "o" }]
        })
        .to_string(),
    )
    .unwrap();
    let asset_err = tight.run(&asset_img_doc, &Map::new()).unwrap_err();
    assert_eq!(
        asset_err.code,
        ErrorCode::MemoryLimit,
        "asset image bomb must return MemoryLimit, got {asset_err}"
    );
}

// ── 3. Five native helpers from Section 2.3 + extra host calls ──────────────

#[test]
fn five_native_helpers_enforce_memory_and_block_limits() {
    // 3.1 buildPaste: repeated non-overlapping pastes cannot bypass max_blocks_per_build or host bytes.
    let paste_blocks_doc = single_code_doc(
        r#"
        const stamp = Build.create("stamp");
        stamp.box(0, 0, 0, 19, 19, 19, "stone"); // 8,000 blocks
        const dst = Build.create("dst");
        for (let i = 0; i < 5; i++) {
            dst.paste(stamp, i * 25, 0, 0); // 40,000 blocks total
        }
        return { n: dst.blockCount() };
        "#,
    );
    let mut engine = FlowEngine::with_options(EngineOptions {
        max_blocks_per_build: 15_000,
        use_cache: false,
        ..Default::default()
    })
    .unwrap();
    let err = engine.run(&paste_blocks_doc, &Map::new()).unwrap_err();
    assert_eq!(err.code, ErrorCode::MemoryLimit, "buildPaste block cap: {err}");

    // buildPaste sparse offset bomb (pasting 1 block at (400,400,400) onto (0,0,0)).
    let paste_sparse_doc = single_code_doc(
        r#"
        const a = Build.create("a"); a.set(0, 0, 0, "stone");
        const b = Build.create("b"); b.set(0, 0, 0, "stone");
        a.paste(b, 250, 250, 250);
        return { n: a.blockCount() };
        "#,
    );
    let mut tight_mem = FlowEngine::with_options(EngineOptions {
        max_total_host_bytes: 2 * 1024 * 1024,
        use_cache: false,
        ..Default::default()
    })
    .unwrap();
    let err = tight_mem.run(&paste_sparse_doc, &Map::new()).unwrap_err();
    assert_eq!(err.code, ErrorCode::MemoryLimit, "buildPaste sparse bounds: {err}");

    // 3.2 palImageToSchematic: enforces max_blocks_per_build, host bytes, and timeout.
    let pal_img_doc = single_code_doc(
        r#"
        const w = 150, h = 150; // 22,500 blocks
        const rgba = new Uint8Array(w * h * 4);
        rgba.fill(255);
        const s = Palette.solid().imageToSchematic(rgba, w, h, { dither: "none" });
        return { n: s.blockCount() };
        "#,
    );
    let err = engine.run(&pal_img_doc, &Map::new()).unwrap_err();
    assert_eq!(
        err.code,
        ErrorCode::MemoryLimit,
        "palImageToSchematic block cap: {err}"
    );

    let pal_img_ok = single_code_doc(
        r#"
        const w = 32, h = 32;
        const rgba = new Uint8Array(w * h * 4);
        rgba.fill(255);
        const s = Palette.solid().imageToSchematic(rgba, w, h, { dither: "none" });
        return { n: s.blockCount() };
        "#,
    );
    let ok = engine.run(&pal_img_ok, &Map::new()).unwrap();
    assert!(
        ok.stats.host_bytes_used >= 32 * 32 * 4,
        "palImageToSchematic must charge host_bytes_used, got {}",
        ok.stats.host_bytes_used
    );

    // 3.3 simCreate: enforces padded simulation volume against max_blocks_per_build & host bytes.
    let sim_big_doc = single_code_doc(
        r#"
        const b = Build.create("circuit");
        b.box(0, 0, 0, 29, 29, 29, "stone"); // 27,000 blocks -> padded 38^3 = 54,872 cells
        const s = Sim.from(b, "quiet");
        return { t: s.tickCount() };
        "#,
    );
    let mut sim_tight = FlowEngine::with_options(EngineOptions {
        max_blocks_per_build: 30_000,
        max_total_host_bytes: 256 * 1024,
        use_cache: false,
        ..Default::default()
    })
    .unwrap();
    let err = sim_tight.run(&sim_big_doc, &Map::new()).unwrap_err();
    assert_eq!(err.code, ErrorCode::MemoryLimit, "simCreate memory cap: {err}");

    let sim_small_doc = single_code_doc(
        r#"
        const b = Build.create("small");
        b.set(0, 0, 0, "stone");
        const s = Sim.from(b, "quiet");
        return { t: s.tickCount() };
        "#,
    );
    let ok = engine.run(&sim_small_doc, &Map::new()).unwrap();
    assert!(
        ok.stats.host_bytes_used > 0,
        "simCreate must charge host_bytes_used, got {}",
        ok.stats.host_bytes_used
    );

    // 3.4 blocksPixelArt: enforces max_blocks_per_build & host bytes.
    let pixel_art_doc = single_code_doc(
        r#"
        const img = Image.create(150, 150);
        img.fill(180, 90, 40, 255);
        const s = Blocks.pixelArt(img, Palette.solid(), { dither: "none" });
        return { n: s.blockCount() };
        "#,
    );
    let err = engine.run(&pixel_art_doc, &Map::new()).unwrap_err();
    assert_eq!(
        err.code,
        ErrorCode::MemoryLimit,
        "blocksPixelArt block cap: {err}"
    );

    let pixel_art_ok = single_code_doc(
        r#"
        const img = Image.create(32, 32);
        img.fill(180, 90, 40, 255);
        const s = Blocks.pixelArt(img, Palette.solid(), { dither: "none" });
        return { n: s.blockCount() };
        "#,
    );
    let ok = engine.run(&pixel_art_ok, &Map::new()).unwrap();
    assert!(
        ok.stats.host_bytes_used >= 32 * 32 * 4,
        "blocksPixelArt must charge host_bytes_used, got {}",
        ok.stats.host_bytes_used
    );

    // 3.5 blocksExtrudeFootprints: enforces max_blocks_per_build & host bytes.
    let extrude_big_doc = single_code_doc(
        r#"
        const s = Blocks.extrudeFootprints([
            { polygon: [[0,0],[200,0],[200,200],[0,200]], height: 100, block: "stone" }
        ], "grass_block", "tower");
        return { n: s.blockCount() };
        "#,
    );
    let err = engine.run(&extrude_big_doc, &Map::new()).unwrap_err();
    assert_eq!(
        err.code,
        ErrorCode::MemoryLimit,
        "blocksExtrudeFootprints cap: {err}"
    );

    let extrude_ok = single_code_doc(
        r#"
        const s = Blocks.extrudeFootprints([
            { polygon: [[0,0],[10,0],[10,10],[0,10]], height: 5, block: "stone" }
        ], "grass_block", "small");
        return { n: s.blockCount() };
        "#,
    );
    let ok = engine.run(&extrude_ok, &Map::new()).unwrap();
    assert!(
        ok.stats.host_bytes_used > 0,
        "blocksExtrudeFootprints must charge host_bytes_used, got {}",
        ok.stats.host_bytes_used
    );
}

#[test]
fn additional_host_calls_enforce_memory_bounds_and_deadlines() {
    // 1. Sparse build.set (0,0,0) + (255,255,255) cannot silently allocate a 64 MiB dense Region.
    let sparse_set_doc = single_code_doc(
        r#"
        const b = Build.create("sparse");
        b.set(0, 0, 0, "stone");
        b.set(255, 255, 255, "stone");
        return { n: b.blockCount() };
        "#,
    );
    let mut tight = FlowEngine::with_options(EngineOptions {
        max_total_host_bytes: 4 * 1024 * 1024,
        use_cache: false,
        ..Default::default()
    })
    .unwrap();
    let err = tight.run(&sparse_set_doc, &Map::new()).unwrap_err();
    assert_eq!(err.code, ErrorCode::MemoryLimit, "sparse buildSet: {err}");

    // 2. Huge build.line cannot exceed max_total_host_bytes or max_blocks_per_build.
    let huge_line_doc = single_code_doc(
        r#"
        const b = Build.create("line");
        b.line(0, 0, 0, 1500000, 0, 0, "stone");
        return { n: b.blockCount() };
        "#,
    );
    let err = tight.run(&huge_line_doc, &Map::new()).unwrap_err();
    assert_eq!(err.code, ErrorCode::MemoryLimit, "huge buildLine: {err}");

    // 3. Repeated Grid.normalize() in a loop accumulates against max_total_host_bytes.
    let grid_loop_doc = single_code_doc(
        r#"
        let g = Grid.create(256, 256, 0.5); // 256 KB
        for (let i = 0; i < 30; i++) {
            g = g.normalize(); // 30 * 256 KB = 7.5 MB > 4 MiB cap
        }
        return { w: g.width };
        "#,
    );
    let err = tight.run(&grid_loop_doc, &Map::new()).unwrap_err();
    assert_eq!(err.code, ErrorCode::MemoryLimit, "grid normalize loop: {err}");

    // 4. BuildAnimation.setBlock enforces max_blocks_per_build.
    let anim_doc = single_code_doc(
        r#"
        const a = BuildAnimation.create("anim");
        for (let i = 0; i < 200; i++) {
            a.setBlock(i, 0, 0, "stone");
        }
        return { b: a.toBuild() };
        "#,
    );
    let mut anim_tight = FlowEngine::with_options(EngineOptions {
        max_blocks_per_build: 50,
        use_cache: false,
        ..Default::default()
    })
    .unwrap();
    let err = anim_tight.run(&anim_doc, &Map::new()).unwrap_err();
    assert_eq!(err.code, ErrorCode::MemoryLimit, "animSetBlock cap: {err}");

    // 5. Flat 1-high Build.fillExpr (1000×1×1000 = 1M voxels) still respects tight deadline.
    let flat_expr_doc = single_code_doc(
        r#"
        const b = Build.create("flat");
        b.fillExpr([0, 0, 0, 999, 0, 999], "sin(x*0.03)+cos(z*0.03)+sin(x*0.07+z*0.07)+2", ["stone", "dirt", "oak_planks"]);
        return { n: b.blockCount() };
        "#,
    );
    let mut fast_timeout = FlowEngine::with_options(EngineOptions {
        timeout_ms: 25,
        use_cache: false,
        ..Default::default()
    })
    .unwrap();
    let t0 = Instant::now();
    let err = fast_timeout.run(&flat_expr_doc, &Map::new()).unwrap_err();
    let flat_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(err.code, ErrorCode::Timeout, "flat fillExpr timeout: {err}");
    assert!(
        flat_ms < 200.0,
        "flat fillExpr overran 25ms deadline: {flat_ms:.1}ms"
    );

    // 6. Heavy Palette.all().imageToSchematic (512×512 = 262k pixels × ~700 blocks) respects deadline.
    let quantize_timeout_doc = single_code_doc(
        r#"
        const w = 512, h = 512;
        const rgba = new Uint8Array(w * h * 4);
        for (let i = 0; i < rgba.length; i += 4) {
            rgba[i] = i & 255;
            rgba[i + 1] = (i >> 2) & 255;
            rgba[i + 2] = (i >> 4) & 255;
            rgba[i + 3] = 255;
        }
        const s = Palette.all().imageToSchematic(rgba, w, h, { dither: "floyd_steinberg" });
        return { n: s.blockCount() };
        "#,
    );
    let mut quant_engine = FlowEngine::with_options(EngineOptions {
        timeout_ms: 80,
        use_cache: false,
        ..Default::default()
    })
    .unwrap();
    let t0 = Instant::now();
    let err = quant_engine.run(&quantize_timeout_doc, &Map::new()).unwrap_err();
    let quant_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(err.code, ErrorCode::Timeout, "quantize timeout: {err}");
    assert!(
        quant_ms < 220.0,
        "palImageToSchematic overran 80ms deadline: {quant_ms:.1}ms"
    );
    eprintln!("[limit_tests] Palette.all().imageToSchematic 512x512 80ms deadline -> aborted in {quant_ms:.1}ms");
}

#[test]
fn tiled_voxelize_matches_direct_nucleation_output_deterministically() {
    use nucleation::sdf::{Field, Material, VoxelPipeline};

    // 1. Non-depth material on a displaced sphere spanning multiple 32/64/16 tiles.
    let doc_solid = single_code_doc(
        r#"
        const f = Field.sphere(24).displace(Field.perlin3(0.09, 42, 3), 2.5);
        return { s: f.voxelize(Material.solid("minecraft:stone")) };
        "#,
    );
    let mut engine = FlowEngine::with_options(EngineOptions {
        use_cache: false,
        ..Default::default()
    })
    .unwrap();
    let res = engine.run(&doc_solid, &Map::new()).unwrap();
    let FlowValue::Schematic(tiled) = &res.outputs["s"] else {
        panic!("expected schematic");
    };

    let ref_field = Field::sphere(24.0)
        .unwrap()
        .displace(&Field::perlin_fbm3(0.09, 42, 3).unwrap(), 2.5)
        .unwrap();
    let ref_schem = VoxelPipeline::new(ref_field, Material::solid("minecraft:stone"))
        .to_schematic(None, "ref")
        .unwrap();
    assert_eq!(tiled.total_blocks(), ref_schem.total_blocks());
    for (pos, state) in ref_schem.iter_blocks() {
        assert_eq!(
            tiled.get_block(pos.x, pos.y, pos.z).map(ToString::to_string),
            Some(state.to_string()),
            "mismatch at {pos:?}"
        );
    }

    // 2. Depth-aware Material.islandTerrain() spanning multiple XZ column tiles.
    let doc_depth = single_code_doc(
        r#"
        const f = Field.sphere(22).displace(Field.perlin3(0.08, 17, 3), 2.0);
        return { s: f.voxelize(Material.islandTerrain()) };
        "#,
    );
    let res_depth = engine.run(&doc_depth, &Map::new()).unwrap();
    let FlowValue::Schematic(tiled_depth) = &res_depth.outputs["s"] else {
        panic!("expected schematic");
    };
    assert!(tiled_depth.total_blocks() > 30_000);
    // Verify grass_block, dirt, and stone/cobblestone/andesite layers are all present.
    let counts = tiled_depth.count_block_types();
    let has_grass = counts.iter().any(|(b, n)| b.get_name() == "minecraft:grass_block" && *n > 0);
    let has_dirt = counts.iter().any(|(b, n)| b.get_name() == "minecraft:dirt" && *n > 0);
    let has_stone = counts.iter().any(|(b, n)| b.get_name() == "minecraft:stone" && *n > 0);
    assert!(has_grass && has_dirt && has_stone, "islandTerrain layers must match");
}

#[test]
fn block_entity_nbt_allocations_are_charged_to_run_memory_limit() {
    let mem_cap = 16 * 1024 * 1024; // 16 MiB — matches the connector-tab repro

    // 1. 10,000 unique signs with 4 KB text each via Build.set block-string SNBT (~40 MB+).
    let set_nbt_doc = single_code_doc(
        r#"
        const b = Build.create("sign_nbt_bomb");
        const pad = "x".repeat(4000);
        for (let i = 0; i < 10000; i++) {
            b.set(i, 0, 0, `minecraft:oak_sign{front_text:{messages:["sign_${i}_${pad}","","",""]}}`);
        }
        return { b };
        "#,
    );
    let mut engine = FlowEngine::with_options(EngineOptions {
        max_total_host_bytes: mem_cap,
        max_memory_bytes: mem_cap,
        use_cache: false,
        ..Default::default()
    })
    .unwrap();
    let err = engine.run(&set_nbt_doc, &Map::new()).unwrap_err();
    assert_eq!(err.code, ErrorCode::MemoryLimit, "b.set sign NBT bomb: {err}");

    // 2. 10,000 unique signs with 4 KB text each via Build.setSign (~40 MB+).
    let set_sign_doc = single_code_doc(
        r#"
        const b = Build.create("sign_helper_bomb");
        const pad = "y".repeat(4000);
        for (let i = 0; i < 10000; i++) {
            b.setSign(i, 0, 0, [`sign_${i}_${pad}`]);
        }
        return { b };
        "#,
    );
    let err = engine.run(&set_sign_doc, &Map::new()).unwrap_err();
    assert_eq!(err.code, ErrorCode::MemoryLimit, "b.setSign bomb: {err}");

    // 3. 10,000 unique signs with 4 KB text each via Build.setBlockEntity (~40 MB+).
    let set_be_doc = single_code_doc(
        r#"
        const b = Build.create("be_bomb");
        const pad = "z".repeat(4000);
        for (let i = 0; i < 10000; i++) {
            b.setBlockEntity(i, 0, 0, "minecraft:sign", `{front_text:{messages:["be_${i}_${pad}","","",""]}}`);
        }
        return { b };
        "#,
    );
    let err = engine.run(&set_be_doc, &Map::new()).unwrap_err();
    assert_eq!(err.code, ErrorCode::MemoryLimit, "b.setBlockEntity bomb: {err}");

    // 4. 10,000 unique lecterns with 4 KB book pages (~40 MB+).
    let lectern_doc = single_code_doc(
        r#"
        const b = Build.create("lectern_bomb");
        const pad = "p".repeat(4000);
        for (let i = 0; i < 10000; i++) {
            b.setLectern(i, 0, 0, [`page_${i}_${pad}`]);
        }
        return { b };
        "#,
    );
    let err = engine.run(&lectern_doc, &Map::new()).unwrap_err();
    assert_eq!(err.code, ErrorCode::MemoryLimit, "b.setLectern bomb: {err}");

    // 5. 10,000 unique named containers with 4 KB item names (~40 MB+).
    let container_doc = single_code_doc(
        r#"
        const b = Build.create("chest_bomb");
        const pad = "c".repeat(4000);
        for (let i = 0; i < 10000; i++) {
            b.setChest(i, 0, 0, [{ slot: 0, id: "minecraft:diamond", count: 1, name: `item_${i}_${pad}` }]);
        }
        return { b };
        "#,
    );
    let err = engine.run(&container_doc, &Map::new()).unwrap_err();
    assert_eq!(err.code, ErrorCode::MemoryLimit, "b.setChest bomb: {err}");

    // 6. Build.box filling 20,000 NBT block entities in a single call under a 2 MiB host budget.
    let box_nbt_doc = single_code_doc(
        r#"
        const b = Build.create("box_nbt_bomb");
        b.box(0, 0, 0, 19, 19, 49, 'minecraft:oak_sign{front_text:{messages:["hi","","",""]}}');
        return { b };
        "#,
    );
    let mut small_engine = FlowEngine::with_options(EngineOptions {
        max_total_host_bytes: 2 * 1024 * 1024,
        use_cache: false,
        ..Default::default()
    })
    .unwrap();
    let err = small_engine.run(&box_nbt_doc, &Map::new()).unwrap_err();
    assert_eq!(err.code, ErrorCode::MemoryLimit, "b.box NBT bomb: {err}");

    // 7. Build.paste duplicating a sign-heavy schematic repeatedly under a 4 MiB host budget.
    let paste_nbt_doc = single_code_doc(
        r#"
        const stamp = Build.create("stamp");
        const pad = "m".repeat(2000);
        for (let i = 0; i < 200; i++) {
            stamp.setSign(i, 0, 0, [`s_${i}_${pad}`]);
        }
        const dst = Build.create("dst");
        for (let r = 0; r < 20; r++) {
            dst.paste(stamp, 0, r, 0);
        }
        return { dst };
        "#,
    );
    let mut paste_engine = FlowEngine::with_options(EngineOptions {
        max_total_host_bytes: 4 * 1024 * 1024,
        use_cache: false,
        ..Default::default()
    })
    .unwrap();
    let err = paste_engine.run(&paste_nbt_doc, &Map::new()).unwrap_err();
    assert_eq!(err.code, ErrorCode::MemoryLimit, "b.paste sign-NBT bomb: {err}");

    // 8. Positive accounting check: a small sign build stays well within 16 MiB and reports
    //    host_bytes_used proportional to the sign NBT stored.
    let small_sign_doc = single_code_doc(
        r#"
        const b = Build.create("small_signs");
        const pad = "s".repeat(4000);
        for (let i = 0; i < 100; i++) {
            b.setSign(i, 0, 0, [`ok_${i}_${pad}`]);
        }
        return { b };
        "#,
    );
    let res = engine.run(&small_sign_doc, &Map::new()).expect("100 signs fit under 16 MiB");
    assert!(
        res.stats.host_bytes_used >= 450_000,
        "expected >= 450 KB charged for 100 x 4 KB signs, got {}",
        res.stats.host_bytes_used
    );
}
