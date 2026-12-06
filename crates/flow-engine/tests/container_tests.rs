//! End-to-end tests for Minecraft containers & block-data helpers, including real
//! `.schem` (Sponge) and `.litematic` binary encode -> decode round trips verifying
//! every block entity and entity survives intact.

use flow_engine::{FlowDocument, FlowEngine, FlowValue};
use serde_json::{Map, json};

fn run_script(code: &str, handle: &str) -> FlowValue {
    let doc = json!({
        "format": 3,
        "nodes": [
            { "id": "c", "type": "code", "data": { "label": "ContainerTest", "code": code } },
            { "id": "out", "type": "output", "data": { "label": "result" } }
        ],
        "edges": [{ "source": "c", "target": "out", "sourceHandle": handle }]
    });
    let doc = FlowDocument::from_json_str(&doc.to_string()).expect("valid doc");
    let mut engine = FlowEngine::new().expect("engine");
    let res = engine.run(&doc, &Map::new()).expect("script should succeed");
    res.outputs.get("result").cloned().expect("result output")
}

#[test]
fn containers_jukebox_lectern_sign_and_item_frame_round_trip_schem_and_litematic() {
    let script = r#"
const b = Build.create('Storage Room');
b.box(0, 0, 0, 7, 0, 3, 'minecraft:stone_bricks');

// 1. Chest with auto-slotted list + explicit slot + custom name
b.setChest(0, 1, 0, [
  ['minecraft:diamond', 12],
  ['minecraft:oak_planks', 130], // auto-splits into 64 + 64 + 2 across slots 1, 2, 3
  { slot: 26, id: 'minecraft:compass', count: 1, name: 'Home' },
], { facing: 'south', name: 'Treasure Chest' });

// 2. Hopper item filter (5 slots)
b.setHopper(1, 1, 0, [
  ['minecraft:emerald', 41],
  ['minecraft:stick', 1],
  ['minecraft:stick', 1],
  ['minecraft:stick', 1],
  ['minecraft:stick', 1],
], { facing: 'north', name: 'Emerald Filter' });

// 3. Dyed shulker box
b.setShulker(2, 1, 0, [['minecraft:torch', 32]], { color: 'cyan', facing: 'up', name: 'Light Kit' });

// 4. Dispenser & Dropper (9 slots)
b.setDispenser(3, 1, 0, [['minecraft:arrow', 64], ['minecraft:water_bucket', 1]], { facing: 'south' });
b.setDropper(4, 1, 0, [['minecraft:wooden_shovel', 1], ['minecraft:cobblestone', 1]], { facing: 'up' });

// 5. Blast furnace (input=0, fuel=1, output=2)
b.setFurnace(5, 1, 0, {
  kind: 'blast_furnace',
  input: ['minecraft:raw_iron', 64],
  fuel: ['minecraft:coal', 16],
  output: ['minecraft:iron_ingot', 8],
  facing: 'south',
});

// 6. Brewing stand (bottles 0..2, ingredient=3, fuel=4)
b.setBrewingStand(6, 1, 0, {
  bottles: ['minecraft:potion', null, 'minecraft:potion'],
  ingredient: 'minecraft:nether_wart',
  fuel: ['minecraft:blaze_powder', 20],
});

// 7. Barrel calibrated to comparator signal 9
b.setBarrel(7, 1, 0, [], { facing: 'up', signal: 9 });

// 8. Jukebox with music disc
b.setJukebox(0, 1, 2, 'pigstep');

// 9. Lectern with 2-page written book open to page 2
b.setLectern(1, 1, 2, ['Welcome to Storage', 'Flip the lever to sort.'], {
  title: 'Manual',
  author: 'Flow',
  facing: 'north',
  page: 2,
});

// 10. Glowing waxed oak sign with front & back lines
b.setSign(2, 1, 2, ['Storage Room', 'Level 1'], {
  wood: 'spruce',
  wall: false,
  rotation: 4,
  color: 'yellow',
  glowing: true,
  waxed: true,
  backLines: ['Back Side'],
});

// 11. Glow item frame entity
b.setItemFrame(3, 1, 2, 'minecraft:nether_star', { facing: 'south', glowing: true, rotation: 2 });

function verifyBuild(src, label) {
  const chest = src.getContainer(0, 1, 0);
  if (!chest || chest.customName !== 'Treasure Chest') throw new Error(label + ': chest name mismatch');
  if (chest.items.length !== 5) throw new Error(label + ': expected 5 chest slots (auto-split 130 planks), got ' + chest.items.length);
  if (chest.items[4].slot !== 26 || chest.items[4].id !== 'minecraft:compass') throw new Error(label + ': slot 26 compass missing');

  const hopper = src.getContainer(1, 1, 0);
  if (!hopper || hopper.slots !== 5 || hopper.items.length !== 5) throw new Error(label + ': hopper mismatch');

  const shulker = src.getContainer(2, 1, 0);
  if (!shulker || !shulker.block.includes('cyan_shulker_box') || shulker.items[0].count !== 32) throw new Error(label + ': shulker mismatch');

  const disp = src.getContainer(3, 1, 0);
  if (!disp || disp.slots !== 9 || disp.items.length !== 2) throw new Error(label + ': dispenser mismatch');

  const furn = src.getContainer(5, 1, 0);
  if (!furn || furn.slots !== 3 || furn.items.length !== 3) throw new Error(label + ': furnace mismatch');
  if (furn.items[0].id !== 'minecraft:raw_iron' || furn.items[1].id !== 'minecraft:coal' || furn.items[2].id !== 'minecraft:iron_ingot') {
    throw new Error(label + ': furnace slots wrong: ' + JSON.stringify(furn.items));
  }

  const brew = src.getContainer(6, 1, 0);
  if (!brew || brew.items.length !== 4) throw new Error(label + ': brewing stand mismatch: ' + JSON.stringify(brew));

  const barrel = src.getContainer(7, 1, 0);
  if (!barrel || barrel.signal !== 9) throw new Error(label + ': barrel signal expected 9, got ' + (barrel && barrel.signal));

  const juke = src.getContainer(0, 1, 2);
  if (!juke || !juke.items[0] || juke.items[0].id !== 'minecraft:music_disc_pigstep') {
    throw new Error(label + ': jukebox disc missing: ' + JSON.stringify(juke));
  }

  const lectern = src.getBlockEntity(1, 1, 2);
  if (!lectern || lectern.nbt.Page !== 1 || !lectern.nbt.Book) {
    throw new Error(label + ': lectern book/page missing: ' + JSON.stringify(lectern));
  }

  const sign = src.getBlockEntity(2, 1, 2);
  if (!sign || !sign.nbt.front_text || sign.nbt.is_waxed !== 1) {
    throw new Error(label + ': sign NBT missing: ' + JSON.stringify(sign));
  }
  const frontMsgs = sign.nbt.front_text.messages || [];
  if (!String(frontMsgs[0]).includes('Storage Room')) {
    throw new Error(label + ': sign front text missing: ' + JSON.stringify(frontMsgs));
  }

  const bom = src.itemCounts();
  const planks = bom.find(r => r.item === 'minecraft:oak_planks');
  if (!planks || planks.count !== 130) throw new Error(label + ': BOM oak_planks expected 130, got ' + JSON.stringify(planks));
  const disc = bom.find(r => r.item === 'minecraft:music_disc_pigstep');
  if (!disc || disc.count !== 1) throw new Error(label + ': BOM disc missing');
  const frameItem = bom.find(r => r.item === 'minecraft:nether_star');
  if (!frameItem || frameItem.count !== 1) throw new Error(label + ': BOM item_frame nether_star missing: ' + JSON.stringify(bom));
  return bom.length;
}

const origBom = verifyBuild(b, 'original');

// Round-trip 1: Sponge .schem
const schemOut = Blocks.export(b, 'schem');
const fromSchem = Build.fromBytes(Bytes.fromBase64(schemOut.base64), 'schem');
const schemBom = verifyBuild(fromSchem, 'schem');

// Round-trip 2: Litematica .litematic
const litOut = Blocks.export(b, 'litematic');
const fromLit = Build.fromBytes(Bytes.fromBase64(litOut.base64), 'litematic');
const litBom = verifyBuild(fromLit, 'litematic');

return { ok: true, origBom, schemBom, litBom };
"#;

    let out = run_script(script, "ok");
    assert!(matches!(out, FlowValue::Bool(true)), "unexpected output: {out:?}");
}

#[test]
fn comparator_signal_solver_is_exact_for_0_through_15_across_all_container_sizes() {
    let script = r#"
const b = Build.create('Comparator Calibration');
const containers = [
  ['minecraft:furnace[facing=north]', 3],
  ['minecraft:hopper[facing=down]', 5],
  ['minecraft:dispenser[facing=north]', 9],
  ['minecraft:barrel[facing=up]', 27],
  ['minecraft:chest[facing=north]', 27],
];

for (let c = 0; c < containers.length; c++) {
  const [block, slots] = containers[c];
  for (let sig = 0; sig <= 15; sig++) {
    b.setContainerSignal(sig, 0, c, block, sig);
    const read = b.getContainer(sig, 0, c);
    if (!read || read.signal !== sig) {
      throw new Error(`Mismatch for ${block} (${slots} slots) target=${sig}, got=${read && read.signal}`);
    }
  }
}

// Verify unstackable filler item (wooden_shovel, stack=1) works cleanly on a 27-slot barrel
b.setContainerSignal(0, 1, 0, 'minecraft:barrel[facing=up]', 8, { signalItem: 'minecraft:wooden_shovel' });
const shovelBarrel = b.getContainer(0, 1, 0);
if (shovelBarrel.signal !== 8) {
  throw new Error('Expected signal 8 with wooden_shovel, got ' + shovelBarrel.signal);
}

return { verified: true };
"#;

    let out = run_script(script, "verified");
    assert!(matches!(out, FlowValue::Bool(true)), "unexpected output: {out:?}");
}

#[test]
fn brace_shorthands_work_in_build_set_and_round_trip() {
    let script = r#"
const b = Build.create('Brace Shorthands');
b.box(0, 0, 0, 3, 0, 0, 'minecraft:stone_bricks');
b.set(0, 1, 0, 'minecraft:barrel[facing=up]{signal=13}');
b.set(1, 1, 0, 'minecraft:chest[facing=south]{items=[diamond*64,emerald*12]}');
b.set(2, 1, 0, 'minecraft:jukebox{record=pigstep}');
b.set(3, 1, 0, 'minecraft:hopper{signal=5,item=stick,Lock:"key1"}');

function check(src, label) {
  const barrel = src.getContainer(0, 1, 0);
  if (!barrel || barrel.signal !== 13) {
    throw new Error(label + ': barrel signal expected 13, got ' + JSON.stringify(barrel));
  }
  const chest = src.getContainer(1, 1, 0);
  if (!chest || chest.items.length !== 2 || chest.items[0].id !== 'minecraft:diamond' || chest.items[0].count !== 64 || chest.items[1].id !== 'minecraft:emerald' || chest.items[1].count !== 12) {
    throw new Error(label + ': chest items mismatch: ' + JSON.stringify(chest));
  }
  const juke = src.getContainer(2, 1, 0);
  if (!juke || !juke.items[0] || juke.items[0].id !== 'minecraft:music_disc_pigstep') {
    throw new Error(label + ': jukebox record mismatch: ' + JSON.stringify(juke));
  }
  const hopper = src.getContainer(3, 1, 0);
  const hopperBe = src.getBlockEntity(3, 1, 0);
  if (!hopper || hopper.signal !== 5 || !hopperBe || hopperBe.nbt.Lock !== 'key1') {
    throw new Error(label + ': hopper signal/Lock mismatch: ' + JSON.stringify({ hopper, hopperBe }));
  }
  const bom = src.itemCounts();
  if (!bom.some(r => r.item === 'minecraft:diamond' && r.count === 64)) {
    throw new Error(label + ': diamond missing from BOM');
  }
}

check(b, 'original');
const schemOut = Blocks.export(b, 'schem');
check(Build.fromBytes(Bytes.fromBase64(schemOut.base64), 'schem'), 'schem');
const litOut = Blocks.export(b, 'litematic');
check(Build.fromBytes(Bytes.fromBase64(litOut.base64), 'litematic'), 'litematic');
return { ok: true };
"#;

    let out = run_script(script, "ok");
    assert!(matches!(out, FlowValue::Bool(true)), "unexpected output: {out:?}");
}

#[test]
fn parse_and_runtime_errors_report_accurate_user_line_and_column() {
    let run_err = |code: &str| -> String {
        let doc = json!({
            "format": 3,
            "nodes": [
                { "id": "c", "type": "code", "data": { "label": "Build pillar", "code": code } },
                { "id": "out", "type": "output", "data": { "label": "schematic" } }
            ],
            "edges": [{ "source": "c", "target": "out", "sourceHandle": "schematic" }]
        });
        let doc = FlowDocument::from_json_str(&doc.to_string()).expect("valid doc");
        let mut engine = FlowEngine::new().expect("engine");
        engine
            .run(&doc, &Map::new())
            .expect_err("expected script error")
            .message
    };

    // 1. User's exact syntax error on line 4 (brace shorthand left outside string)
    let parse_msg = run_err(
        "const b = Build.create('Pillar');\n\
         const x = 0, y = 1, z = 0;\n\
         \n\
         b.set(x, y, z, \"minecraft:barrel{signal=13}\"), {items=[diamond*64,emerald*12]};\n\
         return { schematic: b };",
    );
    assert!(
        parse_msg.contains("line 4, col"),
        "expected line 4, col in parse error, got: {parse_msg}"
    );
    assert!(
        parse_msg.contains("Invalid assignment in object literal"),
        "expected parser reason in message, got: {parse_msg}"
    );

    // 2. Runtime host error inside b.set(...) on line 6 (after blank line + TS interface)
    // Must point to user's line 6, NOT prelude.js!
    let host_msg = run_err(
        "interface Cfg { s: number }\n\
         const cfg: Cfg = { s: 99 };\n\
         \n\
         const b = Build.create('Bad Signal');\n\
         // Trigger host error on line 6:\n\
         b.set(0, 1, 0, `minecraft:barrel{signal=${cfg.s}}`);\n\
         return { schematic: b };",
    );
    assert!(
        host_msg.contains("line 6, col"),
        "expected exact user line 6 in runtime host error (not prelude.js), got: {host_msg}"
    );

    // 3. JS ReferenceError on line 5
    let ref_msg = run_err(
        "const b = Build.create('RefErr');\n\
         \n\
         const a = 1;\n\
         const c = 2;\n\
         const bad = missingIdentifier + a + c;\n\
         return { schematic: b };",
    );
    assert!(
        ref_msg.contains("line 5, col"),
        "expected exact user line 5 in JS ReferenceError, got: {ref_msg}"
    );
}
