//! Community automation & event-script harness.
//!
//! Runs a Format 3 flow (or standalone JS/TS script) against a typed community event JSON
//! payload and optional item file bytes, collecting plain-JSON `effects` plus any extra
//! measurement data. Fails closed: any script error, timeout, malformed effect, or explicit
//! `{ refused: "..." }` verdict produces `ok: false` and an empty `effects` list.

use crate::doc::FlowDocument;
use crate::engine::{FlowEngine, RunStats};
use crate::providers::LogEntry;
use crate::value::FlowValue;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

/// Engine version tag included in automation/measurement provenance reports.
pub fn engine_version_string() -> String {
    format!("flow-engine/{}", env!("CARGO_PKG_VERSION"))
}

/// Structured plain-JSON result of running a community automation / measurement script.
///
/// The host site inspects `ok` and `effects` and applies effects through its own workflow
/// engine under the automation's role — scripts never mutate site state directly.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AutomationRunReport {
    pub ok: bool,
    pub effects: Vec<Value>,
    pub data: Map<String, Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub logs: Vec<LogEntry>,
    pub stats: RunStats,
    pub engine_version: String,
}

/// Wrap standalone JS/TS script code into a single-node Format 3 `FlowDocument` that needs
/// no schematic output and exposes whatever plain JSON or `effects` the script returns.
pub fn wrap_script_document(name: &str, code: &str) -> FlowDocument {
    let doc_json = json!({
        "format": 3,
        "id": "automation-script",
        "name": name,
        "version": "1.0.0",
        "nodes": [
            {
                "id": "script",
                "type": "code",
                "data": {
                    "label": name,
                    "code": code
                }
            }
        ],
        "edges": []
    });
    FlowDocument::from_json_str(&doc_json.to_string()).expect("valid synthetic FlowDocument")
}

/// Build the input map passed to an event/measurement script (`event` + optional `file`).
pub fn build_event_inputs(event: &Value, item_file: Option<(&str, &[u8])>) -> Map<String, Value> {
    let mut inputs = Map::new();
    inputs.insert("event".to_owned(), event.clone());
    if let Some((filename, bytes)) = item_file {
        let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
        inputs.insert(
            "file".to_owned(),
            json!({
                "name": filename,
                "size": bytes.len(),
                "base64": b64,
                "data": b64,
            }),
        );
    }
    inputs
}

/// Run a Format 3 flow document against a sample/live community event JSON and optional item
/// file, returning a fail-closed [`AutomationRunReport`].
pub fn run_event_document(
    engine: &mut FlowEngine,
    doc: &FlowDocument,
    event: &Value,
    item_file: Option<(&str, &[u8])>,
) -> AutomationRunReport {
    let inputs = build_event_inputs(event, item_file);
    let version = engine_version_string();

    match engine.run(doc, &inputs) {
        Err(err) => AutomationRunReport {
            ok: false,
            effects: Vec::new(),
            data: Map::new(),
            refused: None,
            error: Some(err.to_string()),
            logs: Vec::new(),
            stats: RunStats::default(),
            engine_version: version,
        },
        Ok(res) => {
            let mut data = Map::new();
            let mut effects: Vec<Value> = Vec::new();
            let mut refused: Option<String> = None;

            for (key, val) in &res.outputs {
                let json_val = flow_value_to_plain_json(val);
                if key == "effects" {
                    match extract_effects_array(&json_val) {
                        Ok(list) => effects.extend(list),
                        Err(msg) => {
                            return AutomationRunReport {
                                ok: false,
                                effects: Vec::new(),
                                data: Map::new(),
                                refused: None,
                                error: Some(msg),
                                logs: res.logs,
                                stats: res.stats,
                                engine_version: version,
                            };
                        }
                    }
                    continue;
                }
                if key == "refused"
                    && let Some(reason) = json_val.as_str()
                    && !reason.trim().is_empty()
                {
                    refused = Some(reason.trim().to_owned());
                    continue;
                }
                // If the script returned a single object under `output`/`result` containing `effects` or `refused`, unwrap it cleanly.
                if (key == "output" || key == "result")
                    && let Some(obj) = json_val.as_object()
                    && (obj.contains_key("effects") || obj.contains_key("refused"))
                {
                    for (sub_k, sub_v) in obj {
                        if sub_k == "effects" {
                            match extract_effects_array(sub_v) {
                                Ok(list) => effects.extend(list),
                                Err(msg) => {
                                    return AutomationRunReport {
                                        ok: false,
                                        effects: Vec::new(),
                                        data: Map::new(),
                                        refused: None,
                                        error: Some(msg),
                                        logs: res.logs,
                                        stats: res.stats,
                                        engine_version: version,
                                    };
                                }
                            }
                        } else if sub_k == "refused"
                            && let Some(reason) = sub_v.as_str()
                            && !reason.trim().is_empty()
                        {
                            refused = Some(reason.trim().to_owned());
                        } else {
                            data.insert(sub_k.clone(), sub_v.clone());
                        }
                    }
                    continue;
                }
                data.insert(key.clone(), json_val);
            }

            if let Some(reason) = refused {
                // Fail closed: a refused run applies no effects.
                return AutomationRunReport {
                    ok: false,
                    effects: Vec::new(),
                    data,
                    refused: Some(reason),
                    error: None,
                    logs: res.logs,
                    stats: res.stats,
                    engine_version: version,
                };
            }

            AutomationRunReport {
                ok: true,
                effects,
                data,
                refused: None,
                error: None,
                logs: res.logs,
                stats: res.stats,
                engine_version: version,
            }
        }
    }
}

/// Convenience wrapper to run raw JS/TS script code against an event JSON + optional item file.
pub fn run_event_script(
    engine: &mut FlowEngine,
    code: &str,
    event: &Value,
    item_file: Option<(&str, &[u8])>,
) -> AutomationRunReport {
    let doc = wrap_script_document("Automation", code);
    run_event_document(engine, &doc, event, item_file)
}

fn extract_effects_array(val: &Value) -> Result<Vec<Value>, String> {
    let Some(arr) = val.as_array() else {
        return Err("automation `effects` output must be an array of effect objects".to_owned());
    };
    for (idx, item) in arr.iter().enumerate() {
        let Some(obj) = item.as_object() else {
            return Err(format!("effects[{idx}] must be a JSON object"));
        };
        if !obj
            .get("type")
            .and_then(Value::as_str)
            .is_some_and(|t| !t.trim().is_empty())
        {
            return Err(format!("effects[{idx}] is missing a non-empty string `type`"));
        }
    }
    Ok(arr.clone())
}

fn flow_value_to_plain_json(val: &FlowValue) -> Value {
    match val {
        FlowValue::Null => Value::Null,
        FlowValue::Bool(b) => Value::Bool(*b),
        FlowValue::Number(n) => {
            if n.is_finite() && n.fract() == 0.0 && *n >= -9007199254740991.0 && *n <= 9007199254740991.0 {
                Value::Number(serde_json::Number::from(*n as i64))
            } else {
                serde_json::Number::from_f64(*n)
                    .map(Value::Number)
                    .unwrap_or(Value::Null)
            }
        }
        FlowValue::String(s) => Value::String(s.clone()),
        FlowValue::List(items) => Value::Array(items.iter().map(flow_value_to_plain_json).collect()),
        FlowValue::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                out.insert(k.clone(), flow_value_to_plain_json(v));
            }
            Value::Object(out)
        }
        other => other.to_json_summary(),
    }
}

// ── Built-in Example Community Automations ──────────────────────────────────

/// Example automation 1: Competition size-limit checker.
///
/// Reads the uploaded schematic via `input.file('file')` and competition bounds from
/// `event.definitions.fields` (falling back to 64x64x64, max 50,000 blocks). Records measured
/// dimensions, tags `within-limits` or `over-limit`, signs off on `size-check`, or leaves a
/// note explaining which limit was exceeded.
pub const EXAMPLE_SIZE_LIMIT_CHECKER: &str = r#"
const ev = input.event();
const file = input.file('file');
if (!file) {
  return { refused: 'No item file attached to measure.' };
}

const b = Build.fromBytes(file);
const m = Blocks.measure(b);
const [w, h, d] = m.dimensions;
const volume = w * h * d;
const blocks = m.block_count;

const maxDim = (ev.definitions.fields && ev.definitions.fields.max_dimension) || 64;
const maxBlocks = (ev.definitions.fields && ev.definitions.fields.max_blocks) || 50000;

effects
  .setField('width', w, { measured: true })
  .setField('height', h, { measured: true })
  .setField('depth', d, { measured: true })
  .setField('volume', volume, { measured: true })
  .setField('block_count', blocks, { measured: true });

const violations = [];
if (w > maxDim || h > maxDim || d > maxDim) {
  violations.push(`dimensions ${w}x${h}x${d} exceed ${maxDim}-block limit`);
}
if (blocks > maxBlocks) {
  violations.push(`block count ${blocks} exceeds ${maxBlocks}`);
}

if (violations.length === 0) {
  effects
    .addTag('within-limits')
    .removeTag('over-limit')
    .signOff('size-check', { reason: `Measured ${w}x${h}x${d} (${blocks} blocks)` });
} else {
  effects
    .addTag('over-limit')
    .removeTag('within-limits')
    .note(`Failed size check: ${violations.join('; ')}`, { visibility: 'owner' });
}

return {
  effects,
  dimensions: [w, h, d],
  volume,
  block_count: blocks,
  within_limits: violations.length === 0,
};
"#;

/// Example automation 2: Palette and banned-block tagger.
///
/// Inspects every block used in the uploaded build, records `palette_size` and
/// `primary_block`, tags builds by material family (`redstone`, `wood-build`, `stonework`),
/// flags survival-banned blocks (`command_block`, `barrier`, `structure_void`, `bedrock`),
/// and fires a custom `needs-review` event when banned blocks are detected.
pub const EXAMPLE_PALETTE_TAGGER: &str = r#"
const ev = input.event();
const file = input.file('file');
if (!file) {
  return { refused: 'No item file attached for palette analysis.' };
}

const b = Build.fromBytes(file);
const counts = b.counts({ facts: true });
const total = counts.reduce((s, r) => s + r.count, 0);
const primary = counts.length > 0 ? counts[0].block : 'minecraft:air';

// Community survival-mode policy list (not a physical block property).
const BANNED = new Set([
  'minecraft:command_block',
  'minecraft:chain_command_block',
  'minecraft:repeating_command_block',
  'minecraft:barrier',
  'minecraft:structure_void',
  'minecraft:bedrock',
]);

const REDSTONE_KINDS = new Set([
  'minecraft:redstone_wire',
  'minecraft:repeater',
  'minecraft:comparator',
  'minecraft:observer',
  'minecraft:piston_base',
  'minecraft:piston_head',
  'minecraft:lever',
  'minecraft:button',
  'minecraft:pressure_plate',
  'minecraft:weighted_pressure_plate',
  'minecraft:redstone_lamp',
  'minecraft:redstone_torch',
  'minecraft:redstone_wall_torch',
  'minecraft:powered',
  'minecraft:target',
  'minecraft:hopper',
  'minecraft:dropper',
  'minecraft:dispenser',
  'minecraft:crafter',
]);

const bannedFound = [];
let redstoneCount = 0;
let woodCount = 0;
let stoneCount = 0;

for (const row of counts) {
  const base = row.block;
  const facts = row.facts;
  const tags = facts && Array.isArray(facts.tags) ? facts.tags : [];
  if (BANNED.has(base)) bannedFound.push({ block: base, count: row.count });
  if (facts && REDSTONE_KINDS.has(facts.kind)) {
    redstoneCount += row.count;
  }
  if (tags.includes('minecraft:planks') || tags.includes('minecraft:logs') || tags.includes('minecraft:wooden_slabs') || tags.includes('minecraft:wooden_stairs')) {
    woodCount += row.count;
  }
  if (tags.includes('minecraft:base_stone_overworld') || tags.includes('minecraft:stone_bricks') || tags.includes('minecraft:stone_ore_replaceables') || tags.includes('minecraft:deepslate_ore_replaceables') || base === 'minecraft:cobblestone') {
    stoneCount += row.count;
  }
}

effects
  .setField('palette_size', counts.length, { measured: true })
  .setField('primary_block', primary, { measured: true });

if (redstoneCount > 0) effects.addTag('redstone');
if (total > 0 && woodCount / total >= 0.25) effects.addTag('wood-build');
if (total > 0 && stoneCount / total >= 0.25) effects.addTag('stonework');

if (bannedFound.length > 0) {
  effects
    .addTag('contains-banned-blocks')
    .note(`Banned blocks found: ${bannedFound.map((x) => `${x.block} x${x.count}`).join(', ')}`, { visibility: 'staff' })
    .fire('needs-review', { itemId: ev.item ? ev.item.id : null, banned: bannedFound });
} else {
  effects.removeTag('contains-banned-blocks');
}

return {
  effects,
  palette_size: counts.length,
  primary_block: primary,
  banned: bannedFound,
};
"#;

/// Example automation 3: Block palette and solid/transparent/air density analyzer.
///
/// Measures whole-schematic dimensions (including multi-region `.litematic` files) and
/// classifies every non-air block in a single pass using `b.counts({ facts: true })`
/// backed by Nucleation's `blockpedia` (`solid = full_cube && !transparent`,
/// `see-through = everything else non-air`; no regexes or block-name lists). Emits
/// `effects.setField(...)` for each measured metric alongside the full named summary.
pub const EXAMPLE_PALETTE_DENSITY: &str = r#"
const file = input.file('file');
if (!file) return { refused: 'No schematic file' };

const b = Build.fromBytes(file);
const m = Blocks.measure(b);
const [w, h, d] = m.dimensions;
const volume = w * h * d;
if (!volume) return { refused: 'Empty schematic' };

let solid = 0;
let transparent = 0;
const palette = [];

for (const { block, count, facts } of b.counts({ facts: true })) {
  palette.push({ block, count });
  if (facts && facts.full_cube && !facts.transparent) {
    solid += count;
  } else {
    transparent += count;
  }
}

const blocks = solid + transparent;
const air = Math.max(0, volume - blocks);
const pct = (n) => Math.round((n / volume) * 1000) / 10;

const solidPercent = pct(solid);
const transparentPercent = pct(transparent);
const airPercent = pct(air);
const densityPercent = pct(blocks);

effects
  .setField('width', w, { measured: true })
  .setField('height', h, { measured: true })
  .setField('length', d, { measured: true })
  .setField('volume', volume, { measured: true })
  .setField('blocks', blocks, { measured: true })
  .setField('palette_size', palette.length, { measured: true })
  .setField('solid_percent', solidPercent, { measured: true })
  .setField('transparent_percent', transparentPercent, { measured: true })
  .setField('air_percent', airPercent, { measured: true })
  .setField('density_percent', densityPercent, { measured: true });

return {
  effects,
  width: w,
  height: h,
  length: d,
  volume,
  blocks,
  palette_size: palette.length,
  palette,
  main_blocks: palette.slice(0, 5).map(({ block }) => block.replace(/^minecraft:/, '')),
  solid_blocks: solid,
  transparent_blocks: transparent,
  air_blocks: air,
  solid_percent: solidPercent,
  transparent_percent: transparentPercent,
  air_percent: airPercent,
  density_percent: densityPercent,
};
"#;

/// Example automation 3: Pure event/field/tag verification gate (no file needed).
///
/// Triggered when measured fields change on a door submission: checks `repeatable`,
/// `open_ticks`, and `close_ticks`, applies the `instant` tag when both times are `<= 4` gt,
/// gives an automated `verify` sign-off, and fires a custom `door-verified` event.
pub const EXAMPLE_VERIFICATION_GATE: &str = r#"
const ev = input.event();
const f = ev.fields || {};

if (typeof f.open_ticks !== 'number' || typeof f.close_ticks !== 'number') {
  effects.note('Waiting for measured open_ticks and close_ticks before verification.', { visibility: 'staff' });
  return { effects, ready: false };
}

if (f.repeatable === false) {
  effects
    .addTag('not-repeatable')
    .removeTag('verified')
    .note('Door did not return to its initial state across repeat cycles.', { visibility: 'owner' });
  return { effects, ready: false };
}

effects.removeTag('not-repeatable').addTag('ready-for-review');
if (f.open_ticks <= 4 && f.close_ticks <= 4) {
  effects.addTag('instant');
}
effects
  .signOff('verify', { reason: `Measured ${f.open_ticks}gt open / ${f.close_ticks}gt close` })
  .fire('door-verified', {
    itemId: ev.item ? ev.item.id : null,
    open_ticks: f.open_ticks,
    close_ticks: f.close_ticks,
  });

return { effects, ready: true };
"#;

/// Library script: Measure a piston door.
///
/// Built purely from the generic `Sim` and `Measure` helpers. Accepts an uploaded schematic
/// via `input.file('file')` (plus optional `event.fields.settle`, `event.fields.origin`,
/// `event.fields.cycles`, `event.fields.settleBudget`), detects levers/buttons and the
/// largest doorway opening, measures `open_ticks`, `close_ticks`, `doorway: { w, h }`,
/// `repeatable`, `inputs`, and `engine`, emits community `effects`, or returns
/// `{ refused: reason, engine }` cleanly when the build cannot be modeled.
pub const EXAMPLE_MEASURE_PISTON_DOOR: &str = r#"
// Measure a piston door — generic library script built from Sim and Measure helpers.
// Input: uploaded schematic (input.file('file')), optional event.fields overrides
// (settle, origin, seed, cycles, warmupTicks, closeBudget, openBudget, holdBudget, quietWindow).
const ev = input.event();
const file = input.file('file');
const opts = (ev.fields && typeof ev.fields === 'object') ? ev.fields : {};
const settle = typeof opts.settle === 'string' && opts.settle ? opts.settle : 'in-world';
const explicitCycles = typeof opts.cycles === 'number' && opts.cycles >= 1 ? Math.round(opts.cycles) : null;
const targetCycles = explicitCycles ?? 2;
const warmupTicks = typeof opts.warmupTicks === 'number' && opts.warmupTicks >= 0 ? Math.round(opts.warmupTicks) : 40;
const closeBudget = typeof opts.closeBudget === 'number' && opts.closeBudget >= 10
  ? Math.round(opts.closeBudget)
  : (typeof opts.settleBudget === 'number' && opts.settleBudget >= 10 ? Math.round(opts.settleBudget) : 2000);
const openBudget = typeof opts.openBudget === 'number' && opts.openBudget >= 10
  ? Math.round(opts.openBudget)
  : (typeof opts.settleBudget === 'number' && opts.settleBudget >= 10 ? Math.round(opts.settleBudget) : 400000);
const holdBudget = typeof opts.holdBudget === 'number' && opts.holdBudget >= 0 ? Math.round(opts.holdBudget) : 4000;
const quietWindow = typeof opts.quietWindow === 'number' && opts.quietWindow >= 1 ? Math.round(opts.quietWindow) : 120;
const stableClearTicks = typeof opts.stableClearTicks === 'number' && opts.stableClearTicks >= 1
  ? Math.round(opts.stableClearTicks)
  : Math.min(200, Math.max(2, Math.floor(openBudget / 4)));
const stableSolidTicks = typeof opts.stableSolidTicks === 'number' && opts.stableSolidTicks >= 1
  ? Math.round(opts.stableSolidTicks)
  : Math.min(100, Math.max(2, Math.floor(closeBudget / 4)));

const simOpts = { settle, record: false };
if (Array.isArray(opts.origin) && opts.origin.length === 3) {
  simOpts.origin = opts.origin;
}
if (typeof opts.seed === 'number') {
  simOpts.seed = opts.seed;
}

if (!file) {
  return {
    refused: 'No item file attached to measure.',
    engine: { name: 'mc-tick', settle, origin: simOpts.origin || null },
  };
}

let build;
try {
  build = Build.fromBytes(file);
} catch (err) {
  return {
    refused: String(err && err.message ? err.message : err),
    engine: { name: 'mc-tick', settle, origin: simOpts.origin || null },
  };
}

const audit = Sim.blockEntityAudit(build);
let sim;
try {
  sim = Sim.from(build, simOpts);
} catch (err) {
  return {
    refused: String(err && err.message ? err.message : err),
    engine: {
      name: 'mc-tick',
      settle,
      origin: simOpts.origin || build.simulationOrigin(),
      block_entity_audit: audit,
    },
  };
}

const engine = {
  name: 'mc-tick',
  settle: sim.settleMode(),
  origin: sim.origin(),
  known_origin: sim.hasKnownOrigin(),
  motion_semantics: sim.motionSemantics(),
  block_entity_audit: audit,
};

const refuse = (reason, extra = {}) => ({ refused: String(reason), engine, ...extra });

// Warmup: let saved entities settle and catch immediate warmup refusals.
if (warmupTicks > 0) {
  try {
    sim.runChecked(warmupTicks);
  } catch (err) {
    return refuse(err && err.message ? err.message : err);
  }
}

const foundInputs = Measure.findInputs(sim);
if (foundInputs.length === 0) {
  return refuse('No lever or button input found in build.', { inputs: [] });
}

let bestInput = null;
let bestOpening = null;
const detectBudget = Math.max(closeBudget, 400);
for (const inp of foundInputs) {
  let opening;
  try {
    opening = Measure.detectOpening(sim, inp.pos, {
      settleBudget: detectBudget,
      quietWindow: Math.min(quietWindow, 120),
    });
  } catch (err) {
    return refuse(err && err.message ? err.message : err, { inputs: foundInputs });
  }
  if (opening.found) {
    const area = opening.width * opening.height;
    const bestArea = bestOpening ? bestOpening.width * bestOpening.height : -1;
    if (area > bestArea) {
      bestInput = inp;
      bestOpening = opening;
    }
  }
}

if (!bestInput || !bestOpening) {
  return refuse('Activating inputs did not open or close any doorway.', { inputs: foundInputs });
}

const snapshotMap = () => {
  const m = new Map();
  for (const row of sim.snapshot()) {
    m.set(row.pos[0] + ',' + row.pos[1] + ',' + row.pos[2], row.state);
  }
  return m;
};
const diffCount = (a, b) => {
  let n = 0;
  for (const [k, v] of a.entries()) if (b.get(k) !== v) n++;
  for (const k of b.keys()) if (!a.has(k)) n++;
  return n;
};

const startMap = snapshotMap();
const [ix, iy, iz] = bestInput.pos;
const openPerCycle = [];
const closePerCycle = [];
const returnedPerCycle = [];

const runHold = () => {
  if (holdBudget > 0) {
    Measure.waitUntilQuiet(sim, { maxTicks: holdBudget, quietWindow });
  }
};

for (let c = 0; c < targetCycles; c++) {
  if (bestOpening.initialState === 'closed') {
    sim.use(ix, iy, iz);
    const openRes = Measure.ticksUntilClear(sim, bestOpening.box, {
      mode: 'passable',
      maxTicks: openBudget,
      stableTicks: stableClearTicks,
      requireBlockedFirst: true,
    });
    if (openRes.refusal) return refuse(openRes.refusal, { inputs: foundInputs });
    if (!openRes.reached || openRes.ticks === null) {
      if (c === 0) {
        return refuse(`Doorway didn't open within ${openBudget} ticks.`, { inputs: foundInputs });
      }
      openPerCycle.push(null);
      returnedPerCycle.push(false);
      break;
    }
    openPerCycle.push(openRes.ticks);
    try {
      runHold();
    } catch (err) {
      return refuse(err && err.message ? err.message : err, { inputs: foundInputs });
    }

    sim.use(ix, iy, iz);
    const closeRes = Measure.ticksUntilSolid(sim, bestOpening.box, {
      maxTicks: closeBudget,
      stableTicks: stableSolidTicks,
    });
    if (closeRes.refusal) return refuse(closeRes.refusal, { inputs: foundInputs });
    if (!closeRes.reached || closeRes.ticks === null) {
      if (c === 0) {
        return refuse(`Doorway didn't close within ${closeBudget} ticks.`, { inputs: foundInputs });
      }
      closePerCycle.push(null);
      returnedPerCycle.push(false);
      break;
    }
    closePerCycle.push(closeRes.ticks);
    try {
      runHold();
    } catch (err) {
      return refuse(err && err.message ? err.message : err, { inputs: foundInputs });
    }
  } else {
    sim.use(ix, iy, iz);
    const closeRes = Measure.ticksUntilSolid(sim, bestOpening.box, {
      maxTicks: closeBudget,
      stableTicks: stableSolidTicks,
    });
    if (closeRes.refusal) return refuse(closeRes.refusal, { inputs: foundInputs });
    if (!closeRes.reached || closeRes.ticks === null) {
      if (c === 0) {
        return refuse(`Doorway didn't close within ${closeBudget} ticks.`, { inputs: foundInputs });
      }
      closePerCycle.push(null);
      returnedPerCycle.push(false);
      break;
    }
    closePerCycle.push(closeRes.ticks);
    try {
      runHold();
    } catch (err) {
      return refuse(err && err.message ? err.message : err, { inputs: foundInputs });
    }

    sim.use(ix, iy, iz);
    const openRes = Measure.ticksUntilClear(sim, bestOpening.box, {
      mode: 'passable',
      maxTicks: openBudget,
      stableTicks: stableClearTicks,
      requireBlockedFirst: true,
    });
    if (openRes.refusal) return refuse(openRes.refusal, { inputs: foundInputs });
    if (!openRes.reached || openRes.ticks === null) {
      if (c === 0) {
        return refuse(`Doorway didn't open within ${openBudget} ticks.`, { inputs: foundInputs });
      }
      openPerCycle.push(null);
      returnedPerCycle.push(false);
      break;
    }
    openPerCycle.push(openRes.ticks);
    try {
      runHold();
    } catch (err) {
      return refuse(err && err.message ? err.message : err, { inputs: foundInputs });
    }
  }

  const diffs = diffCount(startMap, snapshotMap());
  const moving = sim.movingBlocks().length;
  returnedPerCycle.push(diffs === 0 && moving === 0);

  // For very slow doors (>10k ticks/cycle) when cycles was not explicitly requested,
  // avoid running a duplicate 100k+ tick opening; instead verify the fast stroke repeats
  // on cycle 2 (if the door started open) alongside the full post-cycle state check above.
  if (c === 0 && explicitCycles === null && (openPerCycle[0] + closePerCycle[0]) > 10000) {
    if (bestOpening.initialState === 'open') {
      sim.use(ix, iy, iz);
      const close2 = Measure.ticksUntilSolid(sim, bestOpening.box, {
        maxTicks: closeBudget,
        stableTicks: stableSolidTicks,
      });
      if (close2.refusal) return refuse(close2.refusal, { inputs: foundInputs });
      closePerCycle.push(close2.reached ? close2.ticks : null);
    }
    break;
  }
}

const openTicks = openPerCycle[0] ?? null;
const closeTicks = closePerCycle[0] ?? null;
if (openTicks === null || closeTicks === null) {
  return refuse(
    openTicks === null
      ? `Doorway didn't open within ${openBudget} ticks.`
      : `Doorway didn't close within ${closeBudget} ticks.`,
    { inputs: foundInputs }
  );
}

const timingsConsistent =
  openPerCycle.every((t) => t !== null && t === openTicks) &&
  closePerCycle.every((t) => t !== null && t === closeTicks);
const repeatable = returnedPerCycle.every(Boolean) && timingsConsistent;

const doorwayLabel = `${bestOpening.width}x${bestOpening.height}`;
const doorwayBox = {
  w: bestOpening.width,
  h: bestOpening.height,
  box: bestOpening.box,
  axis: bestOpening.axis,
};

effects
  .setField('open_ticks', openTicks, { measured: true })
  .setField('close_ticks', closeTicks, { measured: true })
  .setField('doorway', doorwayLabel, { measured: true })
  .setField('repeatable', repeatable, { measured: true });

if (repeatable) {
  effects.removeTag('not-repeatable');
  if (openTicks <= 4 && closeTicks <= 4) {
    effects.addTag('instant', { reason: `Opened in ${openTicks}gt, closed in ${closeTicks}gt` });
  }
} else {
  effects
    .addTag('not-repeatable', { reason: 'Door did not return to initial state across cycles' })
    .note('Door failed repeatability across test cycles.', { visibility: 'owner' });
}

if (audit.missing_total > 0 && audit.summary) {
  effects.note(audit.summary, { visibility: 'staff' });
}

return {
  open_ticks: openTicks,
  close_ticks: closeTicks,
  doorway: doorwayLabel,
  doorway_box: doorwayBox,
  repeatable,
  inputs: foundInputs,
  engine,
  effects,
};
"#;
