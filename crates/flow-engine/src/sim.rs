//! Pure-Rust `mc-tick` redstone simulation wrapper mirroring Nucleation's bridge wiring recipe.

use crate::error::{FlowError, RunGuard};
use crate::value::normalize_block_id;
use nucleation::formats::gametest::to_gametest_snbt;
use nucleation::UniversalSchematic;
use std::collections::BTreeMap;
use std::fmt::Write;

/// Settle mode when loading a schematic into a headless `mc-tick` simulation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SimSettleMode {
    InWorld,
    Placement,
    Quiet,
}

impl SimSettleMode {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_lowercase().as_str() {
            "placement" => Self::Placement,
            "quiet" => Self::Quiet,
            _ => Self::InWorld,
        }
    }
}

/// Step result returned to JS scripts by `sim.step()` / `sim.settle()`.
#[derive(Clone, Copy, Debug)]
pub struct SimStepReport {
    pub tick: u64,
    pub changes: usize,
    pub quiescent: bool,
}

/// Headless vanilla-accurate redstone simulation bound to a `UniversalSchematic`.
pub struct TickSim {
    sim: mc_tick::Simulation,
    origin: (i32, i32, i32),
    recorded: Option<mc_tick::RunTimeline>,
}

impl TickSim {
    pub fn from_schematic(
        schematic: &UniversalSchematic,
        settle: SimSettleMode,
        guard: &RunGuard,
    ) -> Result<Self, FlowError> {
        const MARGIN: i64 = 4;
        guard.check()?;
        let blocks = schematic.total_blocks().max(0) as usize;
        guard.check_blocks(blocks)?;

        let bbox = schematic.get_bounding_box();
        let dx = (bbox.max.0 as i64 - bbox.min.0 as i64).abs() + 1 + 2 * MARGIN;
        let dy = (bbox.max.1 as i64 - bbox.min.1 as i64).abs() + 1 + 2 * MARGIN;
        let dz = (bbox.max.2 as i64 - bbox.min.2 as i64).abs() + 1 + 2 * MARGIN;
        let padded_vol = (dx as u128)
            .saturating_mul(dy as u128)
            .saturating_mul(dz as u128);
        if padded_vol > guard.max_blocks_per_build as u128 {
            return Err(guard.trip(FlowError::memory_limit(format!(
                "Simulation volume ({padded_vol} cells including margin) exceeds max_blocks_per_build ({})",
                guard.max_blocks_per_build
            ))));
        }
        // Account for dense mc-tick world grid + SNBT structure representation (~8 B/cell + 16 B/block).
        let est_bytes = (padded_vol as usize)
            .saturating_mul(8)
            .saturating_add(blocks.saturating_mul(16));
        guard.reserve_host_bytes(est_bytes)?;

        let origin = bbox.min;
        let snbt = to_gametest_snbt(schematic);
        guard.check()?;
        let structure = mc_tick::Structure::parse(&snbt).map_err(|e| {
            FlowError::script(format!("parsing schematic structure for simulation: {e:?}"))
        })?;
        guard.check()?;
        let mut sim = wire_simulation(&structure, mc_tick::Pos::new(0, 0, 0), settle, &[], guard)?;
        sim.record_updates(true);
        Ok(Self {
            sim,
            origin,
            recorded: None,
        })
    }

    pub fn use_block(&mut self, x: i32, y: i32, z: i32) {
        self.sim.use_block(mc_tick::Pos::new(x, y, z));
    }

    pub fn place_block(&mut self, x: i32, y: i32, z: i32, state: &str) -> Result<String, String> {
        let desc = normalize_block_id(state);
        let id = self
            .sim
            .registry_mut()
            .intern(&desc)
            .map_err(|e| format!("interning {desc}: {e:?}"))?;
        let pos = mc_tick::Pos::new(x, y, z);
        self.sim.place_block(pos, id);
        Ok(self.get_block(x, y, z))
    }

    pub fn step(&mut self, ticks: u64, guard: &RunGuard) -> Result<SimStepReport, FlowError> {
        const SLICE: u64 = 4;
        let mut remaining = ticks;
        while remaining > 0 {
            guard.check()?;
            let chunk = remaining.min(SLICE);
            self.sim.run(chunk);
            remaining -= chunk;
        }
        guard.check()?;
        Ok(SimStepReport {
            tick: self.sim.tick_count(),
            changes: self.sim.recorded().len(),
            quiescent: self.sim.is_quiescent(),
        })
    }

    pub fn settle(&mut self, budget: u64, guard: &RunGuard) -> Result<SimStepReport, FlowError> {
        const SLICE: u64 = 4;
        let mut remaining = budget;
        while remaining > 0 && !self.sim.is_quiescent() {
            guard.check()?;
            let chunk = remaining.min(SLICE);
            self.sim.run_until_quiescent(chunk);
            remaining -= chunk;
        }
        guard.check()?;
        Ok(SimStepReport {
            tick: self.sim.tick_count(),
            changes: self.sim.recorded().len(),
            quiescent: self.sim.is_quiescent(),
        })
    }

    pub fn get_block(&self, x: i32, y: i32, z: i32) -> String {
        let id = self.sim.world().get(mc_tick::Pos::new(x, y, z));
        self.sim
            .registry()
            .descriptor(id)
            .unwrap_or("minecraft:air")
            .to_owned()
    }

    pub fn tick_count(&self) -> u64 {
        self.sim.tick_count()
    }

    pub fn record_timeline(&mut self) {
        self.recorded = None;
        self.sim.record_timeline();
    }

    pub fn stop_timeline(&mut self) {
        if let Some(tl) = self.sim.stop_timeline() {
            self.recorded = Some(tl);
        }
    }

    pub fn machine_graph_json(&self) -> String {
        let mut scratch = self.sim.registry().clone();
        let mut table = mc_tick::BehaviourTable::default();
        let rules = mc_tick::register_all_at(&mut scratch, &mut table, mc_tick::Pos::new(0, 0, 0));
        let graph = mc_tick::machine_graph::analyse(self.sim.world(), self.sim.registry(), &rules);
        graph.to_json()
    }

    pub fn timeline_activity_json(&self) -> String {
        let view_opt = self
            .sim
            .timeline_view()
            .or_else(|| self.recorded.as_ref().map(mc_tick::timeline::TimelineView::of));
        let Some(timeline) = view_opt else {
            return "{\"start\":0,\"end\":0,\"ticks\":[]}".to_owned();
        };
        let mut active: BTreeMap<u64, [u32; 3]> = BTreeMap::new();
        for change in timeline.changes {
            active.entry(change.tick).or_default()[0] += 1;
        }
        for input in timeline.inputs {
            active.entry(input.tick()).or_default()[1] += 1;
        }
        for piston in timeline.pistons {
            active.entry(piston.tick).or_default()[2] += 1;
        }
        let mut json = format!(
            "{{\"start\":{},\"end\":{},\"ticks\":[",
            timeline.start_tick, timeline.end_tick
        );
        for (i, (tick, counts)) in active.iter().enumerate() {
            if i > 0 {
                json.push(',');
            }
            let _ = write!(
                json,
                "{{\"tick\":{},\"changes\":{},\"inputs\":{},\"pistons\":{}}}",
                tick, counts[0], counts[1], counts[2]
            );
        }
        json.push_str("]}");
        json
    }

    /// Bake the current simulation world into a brand new schematic.
    pub fn bake(&self, name: &str, guard: &RunGuard) -> Result<UniversalSchematic, FlowError> {
        guard.check()?;
        let mut out = UniversalSchematic::new(name.to_owned());
        let mut count = 0usize;
        for (pos, id) in self.sim.world().iter_non_air() {
            if count & 1023 == 0 {
                guard.check()?;
            }
            let Some(descriptor) = self.sim.registry().descriptor(id) else {
                continue;
            };
            if descriptor == "minecraft:air" || descriptor.starts_with("minecraft:moving_piston") {
                continue;
            }
            count += 1;
            if count > guard.max_blocks_per_build {
                guard.check_blocks(count)?;
            }
            let _ = out.set_block_from_string(pos.x, pos.y, pos.z, descriptor);
        }
        guard.check_and_charge_schematic(&out)?;
        Ok(out)
    }

    /// Write settled non-air states back into an existing schematic using its original min offset.
    pub fn bake_to(
        &self,
        schem: &mut UniversalSchematic,
        guard: &RunGuard,
    ) -> Result<u32, FlowError> {
        guard.check()?;
        let (mx, my, mz) = self.origin;
        let mut changed = 0u32;
        for (seen, (pos, id)) in self.sim.world().iter_non_air().enumerate() {
            if seen & 1023 == 0 {
                guard.check()?;
            }
            let Some(descriptor) = self.sim.registry().descriptor(id) else {
                continue;
            };
            let (x, y, z) = (pos.x + mx, pos.y + my, pos.z + mz);
            if schem
                .get_block(x, y, z)
                .is_some_and(|current| current.to_string() == descriptor)
            {
                continue;
            }
            if schem.set_block_from_string(x, y, z, descriptor).is_ok() {
                changed += 1;
                if changed & 1023 == 0 {
                    guard.check_blocks(schem.total_blocks().max(0) as usize)?;
                }
            }
        }
        guard.check_blocks(schem.total_blocks().max(0) as usize)?;
        Ok(changed)
    }
}

fn wire_simulation(
    structure: &mc_tick::Structure,
    hash_origin: mc_tick::Pos,
    settle: SimSettleMode,
    extra_states: &[&str],
    guard: &RunGuard,
) -> Result<mc_tick::Simulation, FlowError> {
    use mc_tick::{Pos, Simulation};
    const MARGIN: i32 = 4;

    guard.check()?;
    let mut sim = Simulation::new(structure.bounds(MARGIN));
    {
        let (registry, world) = sim.registry_and_world_mut();
        structure.place(world, registry, Pos::new(0, 0, 0));
    }
    guard.check()?;

    let mut wanted: Vec<String> = vec!["minecraft:redstone_block".to_owned()];
    wanted.extend(extra_states.iter().map(|s| (*s).to_owned()));
    for (_, stacks) in &structure.inventories {
        for stack in stacks {
            wanted.extend(mc_tick::vanilla::dispensable_states(&stack.id));
        }
    }
    for descriptor in &wanted {
        sim.registry_mut()
            .intern(descriptor)
            .map_err(|e| FlowError::script(format!("interning {descriptor}: {e:?}")))?;
    }
    for pos in &structure.block_entities {
        sim.mark_block_entity(*pos);
    }
    for (pos, strength) in &structure.comparator_outputs {
        sim.set_comparator_output(*pos, *strength);
    }
    for (pos, stacks) in &structure.inventories {
        let entry = structure
            .blocks
            .iter()
            .find(|(p, _)| p == pos)
            .map(|(_, e)| *e)
            .ok_or_else(|| FlowError::script(format!("inventory at {pos:?} with no block")))?;
        let name = structure.palette[entry]
            .split('[')
            .next()
            .unwrap_or_default()
            .to_owned();
        let slots = mc_tick::vanilla::container_slots(&name).ok_or_else(|| {
            FlowError::script(format!("{name} has an inventory but no slot count"))
        })?;
        sim.set_inventory(
            *pos,
            mc_tick::Inventory {
                slots,
                stacks: stacks.clone(),
                blocked_slots: structure.blocked_slots_at(*pos),
            },
        );
    }
    mc_tick::intern_companions(sim.registry_mut());
    {
        let mut table = std::mem::take(sim.behaviours_mut());
        mc_tick::register_all_at(sim.registry_mut(), &mut table, hash_origin);
        *sim.behaviours_mut() = table;
    }
    if let Some(report) = sim.unknown_report() {
        return Err(FlowError::script(format!(
            "blocks without behaviour: {report}"
        )));
    }
    {
        let (solidity, frictions, heights, webs) = mc_tick::vanilla::physics_tables(sim.registry());
        sim.set_physics_tables(solidity, frictions, heights, webs);
        let (water_kinds, bubble_kinds) = mc_tick::vanilla::fluid_tables(sim.registry());
        sim.set_fluid_tables(water_kinds, bubble_kinds);
        let (rails, conductors) = mc_tick::vanilla::rail_tables(sim.registry());
        sim.set_rail_tables(rails, conductors);
    }
    guard.check()?;

    match settle {
        SimSettleMode::Quiet => {}
        SimSettleMode::InWorld => {
            sim.settle();
        }
        SimSettleMode::Placement => {
            sim.settle();
            let mut remaining = 120u64;
            while remaining > 0 && !sim.is_quiescent() {
                guard.check()?;
                let chunk = remaining.min(4);
                sim.run_until_quiescent(chunk);
                remaining -= chunk;
            }
        }
    }
    guard.check()?;

    Ok(sim)
}
