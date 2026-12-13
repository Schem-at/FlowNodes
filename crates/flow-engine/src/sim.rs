//! Pure-Rust `mc-tick` redstone simulation wrapper backed directly by Nucleation's
//! public `nucleation::tick` loader, settle modes, entity refusals, provenance origins,
//! collision checks, and `ApertureWatch` measurement API.

use crate::error::{FlowError, RunGuard};
use nucleation::tick::{
    from_schematic as load_tick_simulation, ApertureMeasurement, ApertureWatch, Bounds, Pos,
    Simulation, StopReason, TickSettleMode,
};
use nucleation::UniversalSchematic;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write;

/// Largest build the simulator accepts, in cells (matches Nucleation's `MAX_VOLUME`).
pub const MAX_SIM_VOLUME: usize = 8_000_000;

/// Settle mode when loading a schematic into a headless `mc-tick` simulation.
///
/// Matches `nucleation::tick::TickSettleMode` / `TickSimulation`:
/// - `Placement`: vanilla `onPlace` pass + ordered neighbor settle (build saved at rest / script-built).
/// - `Quiet`: `onPlace` only, no settle (knownShape capture).
/// - `InWorld`: neither — preserves a build recorded mid-state in the world it stood in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SimSettleMode {
    Placement,
    Quiet,
    InWorld,
}

impl SimSettleMode {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "placement" => Ok(Self::Placement),
            "quiet" => Ok(Self::Quiet),
            "in-world" | "in_world" | "inworld" => Ok(Self::InWorld),
            other => Err(format!(
                "invalid settle mode '{other}' (expected 'placement', 'quiet', or 'in-world')"
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Placement => "placement",
            Self::Quiet => "quiet",
            Self::InWorld => "in-world",
        }
    }

    pub fn to_tick_settle_mode(self) -> TickSettleMode {
        match self {
            Self::Placement => TickSettleMode::Placement,
            Self::Quiet => TickSettleMode::Quiet,
            Self::InWorld => TickSettleMode::InWorld,
        }
    }
}

/// Options accepted by `Sim.from(build, opts)`.
#[derive(Clone, Debug)]
pub struct SimLoadOptions {
    pub settle: SimSettleMode,
    /// Optional explicit world-coordinate origin for `(0, 0, 0)` of the simulation.
    /// When `None`, defaults to `schematic.simulation_origin()` if saved, else `bbox.min`.
    pub origin: Option<(i32, i32, i32)>,
    /// Extra block-state descriptors to pre-intern alongside `minecraft:redstone_block`.
    pub extra_states: Vec<String>,
    /// Optional RNG seed (`java.util.Random` LCG) applied immediately after load.
    pub seed: Option<i64>,
    /// Whether to keep per-tick change recording enabled (default `true`).
    /// Pass `false` for long simulations (e.g., 209/608 piston doors) to avoid log growth.
    pub record: bool,
}

impl Default for SimLoadOptions {
    fn default() -> Self {
        Self {
            settle: SimSettleMode::Placement,
            origin: None,
            extra_states: Vec::new(),
            seed: None,
            record: true,
        }
    }
}

/// Step result returned to JS scripts by `sim.step()` / `sim.settle()`.
#[derive(Clone, Debug)]
pub struct SimStepReport {
    pub tick: u64,
    pub changes: usize,
    pub quiescent: bool,
    pub stopped: &'static str,
    pub refusal: Option<String>,
}

/// Per-tick state summary of a watched inclusive 3D box in simulation coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RegionSample {
    pub tick: u64,
    pub total: usize,
    pub air: usize,
    pub passable: usize,
    pub solid: usize,
    pub moving: usize,
    pub has_collision: bool,
    pub all_air: bool,
    pub all_passable: bool,
    pub all_solid: bool,
}

/// Result returned by native `wait_for_clear` / `wait_for_solid` aperture helpers.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WaitApertureReport {
    pub reached: bool,
    pub ticks: Option<u64>,
    pub first_clear_tick: Option<u64>,
    pub stable_clear_tick: Option<u64>,
    pub observed_ticks: u64,
    pub final_tick: u64,
    pub refusal: Option<String>,
}

/// Result returned by native `wait_for_block_quiet`.
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BlockQuietReport {
    pub quiet: bool,
    pub ticks_elapsed: u64,
    pub quiet_streak: u64,
    pub final_tick: u64,
}

#[derive(Clone, Debug)]
struct RegionWatch {
    min: (i32, i32, i32),
    max: (i32, i32, i32),
    active: bool,
    samples: Vec<RegionSample>,
}

/// Headless vanilla-accurate redstone simulation bound to a `UniversalSchematic`.
pub struct TickSim {
    sim: Simulation,
    /// Schematic bounding-box minimum (used by `bake_to` to map local (0,0,0) back to schematic space).
    schem_min: (i32, i32, i32),
    /// World origin passed to redstone hashing & physics.
    hash_origin: Pos,
    /// True when `origin` was supplied explicitly or recovered from `schematic.simulation_origin()`.
    has_known_origin: bool,
    settle_mode: SimSettleMode,
    checkpoints: Vec<mc_tick::Checkpoint>,
    recorded: Option<mc_tick::RunTimeline>,
    watchers: Vec<RegionWatch>,
}

impl TickSim {
    pub fn from_schematic(
        schematic: &UniversalSchematic,
        settle: SimSettleMode,
        guard: &RunGuard,
    ) -> Result<Self, FlowError> {
        Self::from_schematic_with_options(
            schematic,
            SimLoadOptions {
                settle,
                ..SimLoadOptions::default()
            },
            guard,
        )
    }

    pub fn from_schematic_with_options(
        schematic: &UniversalSchematic,
        opts: SimLoadOptions,
        guard: &RunGuard,
    ) -> Result<Self, FlowError> {
        const MARGIN: i64 = 4;
        guard.check()?;
        let blocks = schematic.total_blocks().max(0) as usize;
        guard.check_blocks(blocks)?;

        let bbox = schematic.get_bounding_box();
        let size_x = bbox.max.0.saturating_sub(bbox.min.0).saturating_add(1).max(1);
        let size_y = bbox.max.1.saturating_sub(bbox.min.1).saturating_add(1).max(1);
        let size_z = bbox.max.2.saturating_sub(bbox.min.2).saturating_add(1).max(1);

        // Check FlowEngine's memory/block caps before invoking Nucleation's loader
        // (which also enforces the 8M-cell pre-conversion volume refusal).
        let volume = (size_x as i128) * (size_y as i128) * (size_z as i128);
        if volume <= MAX_SIM_VOLUME as i128 {
            let dx = i64::from(size_x) + 2 * MARGIN;
            let dy = i64::from(size_y) + 2 * MARGIN;
            let dz = i64::from(size_z) + 2 * MARGIN;
            let padded_vol = (dx as u128)
                .saturating_mul(dy as u128)
                .saturating_mul(dz as u128);
            if padded_vol > guard.max_blocks_per_build as u128 {
                return Err(guard.trip(FlowError::memory_limit(format!(
                    "Simulation volume ({padded_vol} cells including margin) exceeds max_blocks_per_build ({})",
                    guard.max_blocks_per_build
                ))));
            }
            let est_bytes = (padded_vol as usize)
                .saturating_mul(8)
                .saturating_add(blocks.saturating_mul(16));
            guard.reserve_host_bytes(est_bytes)?;
        }

        let saved_origin = schematic.simulation_origin();
        let origin_tuple = opts.origin.or(saved_origin).unwrap_or(bbox.min);
        let has_known_origin = opts.origin.is_some() || saved_origin.is_some();
        let hash_origin = Pos::new(origin_tuple.0, origin_tuple.1, origin_tuple.2);
        let extras_ref: Vec<&str> = opts.extra_states.iter().map(String::as_str).collect();

        guard.check()?;
        let mut sim = load_tick_simulation(
            schematic,
            opts.settle.to_tick_settle_mode(),
            hash_origin,
            &extras_ref,
        )
        .map_err(|e| FlowError::script(e.to_string()))?;
        if !opts.record {
            sim.discard_recording();
        }
        if let Some(seed) = opts.seed {
            sim.set_rng_seed(seed);
        }
        guard.check()?;

        Ok(Self {
            sim,
            schem_min: bbox.min,
            hash_origin,
            has_known_origin,
            settle_mode: opts.settle,
            checkpoints: Vec::new(),
            recorded: None,
            watchers: Vec::new(),
        })
    }

    /// Report blocks whose simulated behaviour depends on missing block-entity data.
    /// Matches `TickSimulation::block_entity_audit_json` verbatim.
    pub fn block_entity_audit_json(schematic: &UniversalSchematic) -> String {
        block_entity_audit(schematic)
    }

    pub fn origin(&self) -> (i32, i32, i32) {
        (self.hash_origin.x, self.hash_origin.y, self.hash_origin.z)
    }

    pub fn has_known_origin(&self) -> bool {
        self.has_known_origin
    }

    pub fn discard_recording(&mut self) {
        self.sim.discard_recording();
    }

    pub fn refusal(&self) -> Option<&str> {
        self.sim.refusal()
    }

    pub fn has_block_collision(
        &self,
        a: (i32, i32, i32),
        b: (i32, i32, i32),
    ) -> Result<bool, String> {
        if let Some(reason) = self.sim.refusal() {
            return Err(reason.to_owned());
        }
        let bounds = normalized_bounds(&self.sim, a, b)?;
        Ok(self.sim.has_block_collision(bounds))
    }

    pub fn measure_aperture(
        &mut self,
        a: (i32, i32, i32),
        b: (i32, i32, i32),
        ticks: u64,
        required_ticks: u64,
        guard: &RunGuard,
    ) -> Result<ApertureMeasurement, FlowError> {
        if ticks < required_ticks {
            return Err(FlowError::script(
                "observation window is shorter than the required clear interval",
            ));
        }
        let bounds = normalized_bounds(&self.sim, a, b).map_err(FlowError::script)?;
        let mut watch = ApertureWatch::new(&self.sim, bounds, required_ticks)
            .map_err(FlowError::script)?;
        let has_watchers = self.has_active_watchers();
        for i in 0..ticks {
            if i & 63 == 0 {
                guard.check()?;
            }
            let reason = self.sim.step();
            if let Some(detail) = self.sim.refusal() {
                return Err(FlowError::script(detail.to_owned()));
            }
            if reason != StopReason::Completed {
                return Err(FlowError::script(format!(
                    "simulation stopped at tick {} ({reason:?})",
                    self.sim.tick_count()
                )));
            }
            if has_watchers {
                self.sample_active_watchers();
            }
            watch.observe(&self.sim).map_err(FlowError::script)?;
        }
        guard.check()?;
        Ok(watch.reading())
    }

    /// Native fast-path clear waiter backed by `ApertureWatch`.
    /// When `stop_on_stable` is true, returns as soon as `required_ticks` consecutive
    /// collision-free ticks occur (after an obstruction, or immediately if already clear
    /// and `!require_transition`).
    pub fn wait_for_clear(
        &mut self,
        a: (i32, i32, i32),
        b: (i32, i32, i32),
        max_ticks: u64,
        required_ticks: u64,
        stop_on_stable: bool,
        require_transition: bool,
        guard: &RunGuard,
    ) -> Result<WaitApertureReport, FlowError> {
        if let Some(detail) = self.sim.refusal() {
            return Ok(WaitApertureReport {
                reached: false,
                ticks: None,
                first_clear_tick: None,
                stable_clear_tick: None,
                observed_ticks: 0,
                final_tick: self.sim.tick_count(),
                refusal: Some(detail.to_owned()),
            });
        }
        let bounds = normalized_bounds(&self.sim, a, b).map_err(FlowError::script)?;
        let req = required_ticks.max(1);
        if !require_transition && !self.sim.has_block_collision(bounds) {
            return Ok(WaitApertureReport {
                reached: true,
                ticks: Some(0),
                first_clear_tick: Some(0),
                stable_clear_tick: Some(0),
                observed_ticks: 0,
                final_tick: self.sim.tick_count(),
                refusal: None,
            });
        }
        let mut watch = ApertureWatch::new(&self.sim, bounds, req).map_err(FlowError::script)?;
        let has_watchers = self.has_active_watchers();
        for i in 0..max_ticks {
            if i & 63 == 0 {
                guard.check()?;
            }
            let reason = self.sim.step();
            if let Some(detail) = self.sim.refusal() {
                return Ok(WaitApertureReport {
                    reached: false,
                    ticks: None,
                    first_clear_tick: watch.reading().first_clear_tick,
                    stable_clear_tick: None,
                    observed_ticks: watch.reading().observed_ticks,
                    final_tick: self.sim.tick_count(),
                    refusal: Some(detail.to_owned()),
                });
            }
            if reason != StopReason::Completed {
                return Ok(WaitApertureReport {
                    reached: false,
                    ticks: None,
                    first_clear_tick: watch.reading().first_clear_tick,
                    stable_clear_tick: None,
                    observed_ticks: watch.reading().observed_ticks,
                    final_tick: self.sim.tick_count(),
                    refusal: Some(format!(
                        "simulation stopped at tick {} ({reason:?})",
                        self.sim.tick_count()
                    )),
                });
            }
            if has_watchers {
                self.sample_active_watchers();
            }
            watch.observe(&self.sim).map_err(FlowError::script)?;
            let reading = watch.reading();
            if stop_on_stable && reading.stable_clear_tick.is_some() {
                return Ok(WaitApertureReport {
                    reached: true,
                    ticks: reading.stable_clear_tick,
                    first_clear_tick: reading.first_clear_tick,
                    stable_clear_tick: reading.stable_clear_tick,
                    observed_ticks: reading.observed_ticks,
                    final_tick: self.sim.tick_count(),
                    refusal: None,
                });
            }
        }
        guard.check()?;
        let reading = watch.reading();
        Ok(WaitApertureReport {
            reached: reading.stable_clear_tick.is_some(),
            ticks: reading.stable_clear_tick,
            first_clear_tick: reading.first_clear_tick,
            stable_clear_tick: reading.stable_clear_tick,
            observed_ticks: reading.observed_ticks,
            final_tick: self.sim.tick_count(),
            refusal: None,
        })
    }

    /// Native fast-path solid waiter: counts ticks from +1 until every cell in `a..=b`
    /// holds a stationary solid block (no air, no passable block, no `moving_piston`)
    /// for `required_ticks` consecutive ticks.
    pub fn wait_for_solid(
        &mut self,
        a: (i32, i32, i32),
        b: (i32, i32, i32),
        max_ticks: u64,
        required_ticks: u64,
        stop_on_stable: bool,
        guard: &RunGuard,
    ) -> Result<WaitApertureReport, FlowError> {
        if let Some(detail) = self.sim.refusal() {
            return Ok(WaitApertureReport {
                reached: false,
                ticks: None,
                first_clear_tick: None,
                stable_clear_tick: None,
                observed_ticks: 0,
                final_tick: self.sim.tick_count(),
                refusal: Some(detail.to_owned()),
            });
        }
        let min = (a.0.min(b.0), a.1.min(b.1), a.2.min(b.2));
        let max = (a.0.max(b.0), a.1.max(b.1), a.2.max(b.2));
        let req = required_ticks.max(1);
        let initial_solid = region_all_stationary_solid(&self.sim, min, max);
        if initial_solid && req == 1 {
            return Ok(WaitApertureReport {
                reached: true,
                ticks: Some(0),
                first_clear_tick: Some(0),
                stable_clear_tick: Some(0),
                observed_ticks: 0,
                final_tick: self.sim.tick_count(),
                refusal: None,
            });
        }
        let has_watchers = self.has_active_watchers();
        let mut saw_non_solid = !initial_solid;
        let mut first_solid: Option<u64> = None;
        let mut stable_solid: Option<u64> = None;
        let mut streak: u64 = 0;
        let mut observed: u64 = 0;

        for step in 1..=max_ticks {
            if step & 63 == 0 {
                guard.check()?;
            }
            let reason = self.sim.step();
            if let Some(detail) = self.sim.refusal() {
                return Ok(WaitApertureReport {
                    reached: false,
                    ticks: None,
                    first_clear_tick: first_solid,
                    stable_clear_tick: None,
                    observed_ticks: observed,
                    final_tick: self.sim.tick_count(),
                    refusal: Some(detail.to_owned()),
                });
            }
            if reason != StopReason::Completed {
                return Ok(WaitApertureReport {
                    reached: false,
                    ticks: None,
                    first_clear_tick: first_solid,
                    stable_clear_tick: None,
                    observed_ticks: observed,
                    final_tick: self.sim.tick_count(),
                    refusal: Some(format!(
                        "simulation stopped at tick {} ({reason:?})",
                        self.sim.tick_count()
                    )),
                });
            }
            if has_watchers {
                self.sample_active_watchers();
            }
            observed = step;
            let solid_now = region_all_stationary_solid(&self.sim, min, max);
            if !solid_now {
                saw_non_solid = true;
                streak = 0;
                stable_solid = None;
            } else if saw_non_solid {
                first_solid.get_or_insert(step);
                streak += 1;
                if streak == req {
                    stable_solid = Some(step - streak + 1);
                }
                if stop_on_stable && stable_solid.is_some() {
                    return Ok(WaitApertureReport {
                        reached: true,
                        ticks: stable_solid,
                        first_clear_tick: first_solid,
                        stable_clear_tick: stable_solid,
                        observed_ticks: observed,
                        final_tick: self.sim.tick_count(),
                        refusal: None,
                    });
                }
            }
        }
        guard.check()?;
        Ok(WaitApertureReport {
            reached: stable_solid.is_some(),
            ticks: stable_solid,
            first_clear_tick: first_solid,
            stable_clear_tick: stable_solid,
            observed_ticks: observed,
            final_tick: self.sim.tick_count(),
            refusal: None,
        })
    }

    /// Advance until either `sim.is_quiescent()` or `quiet_window` consecutive ticks pass
    /// with no block state changes, no container inventory changes, and no moving pistons
    /// (capped at `max_ticks`). Works even when passive entities (minecarts, chickens) keep
    /// `is_quiescent() == false`, while still waiting out silent hopper/container transfers.
    pub fn wait_for_block_quiet(
        &mut self,
        max_ticks: u64,
        quiet_window: u64,
        guard: &RunGuard,
    ) -> Result<BlockQuietReport, FlowError> {
        let req = quiet_window.max(1);
        let has_watchers = self.has_active_watchers();
        let mut prev_states = self.sim.world().raw_states().to_vec();
        let snapshot_inventories = |sim: &Simulation| -> Vec<(Pos, mc_tick::Inventory)> {
            let mut out = Vec::new();
            for (pos, _) in sim.world().iter_non_air() {
                if let Some(inv) = sim.inventory(pos) {
                    out.push((pos, inv.clone()));
                }
            }
            out.sort_unstable_by_key(|(p, _)| (p.x, p.y, p.z));
            out
        };
        let mut prev_invs = snapshot_inventories(&self.sim);
        let mut streak: u64 = 0;
        let mut elapsed: u64 = 0;

        for step in 1..=max_ticks {
            if self.sim.is_quiescent() && self.sim.moving_blocks().is_empty() {
                return Ok(BlockQuietReport {
                    quiet: true,
                    ticks_elapsed: elapsed,
                    quiet_streak: req,
                    final_tick: self.sim.tick_count(),
                });
            }
            if step & 63 == 0 {
                guard.check()?;
            }
            let reason = self.sim.step();
            if let Some(detail) = self.sim.refusal() {
                return Err(FlowError::script(detail.to_owned()));
            }
            if reason != StopReason::Completed {
                return Err(FlowError::script(format!(
                    "simulation stopped at tick {} ({reason:?})",
                    self.sim.tick_count()
                )));
            }
            if has_watchers {
                self.sample_active_watchers();
            }
            elapsed = step;
            let cur_states = self.sim.world().raw_states();
            let blocks_unchanged =
                self.sim.moving_blocks().is_empty() && cur_states == prev_states.as_slice();
            let invs_unchanged = blocks_unchanged
                && prev_invs
                    .iter()
                    .all(|(p, inv)| self.sim.inventory(*p) == Some(inv));
            if blocks_unchanged && invs_unchanged {
                streak += 1;
                if streak >= req {
                    return Ok(BlockQuietReport {
                        quiet: true,
                        ticks_elapsed: elapsed,
                        quiet_streak: streak,
                        final_tick: self.sim.tick_count(),
                    });
                }
            } else {
                streak = 0;
                if !blocks_unchanged {
                    prev_states.clear();
                    prev_states.extend_from_slice(cur_states);
                    prev_invs = snapshot_inventories(&self.sim);
                } else {
                    for (p, inv) in &mut prev_invs {
                        if let Some(cur) = self.sim.inventory(*p) {
                            *inv = cur.clone();
                        }
                    }
                }
            }
        }
        guard.check()?;
        Ok(BlockQuietReport {
            quiet: false,
            ticks_elapsed: elapsed,
            quiet_streak: streak,
            final_tick: self.sim.tick_count(),
        })
    }

    pub fn settle_mode(&self) -> SimSettleMode {
        self.settle_mode
    }

    pub fn motion_semantics(&self) -> &'static str {
        match self.sim.motion_semantics() {
            mc_tick::MotionSemantics::ClampAbsTen => "clamp_abs_ten",
            mc_tick::MotionSemantics::DropNonFinite => "drop_non_finite",
        }
    }

    pub fn bounds(&self) -> ((i32, i32, i32), (i32, i32, i32)) {
        let b = self.sim.world().bounds();
        ((b.min.x, b.min.y, b.min.z), (b.max.x, b.max.y, b.max.z))
    }

    pub fn set_rng_seed(&mut self, seed: i64) {
        self.sim.set_rng_seed(seed);
    }

    pub fn is_quiescent(&self) -> bool {
        self.sim.is_quiescent()
    }

    pub fn use_block(&mut self, x: i32, y: i32, z: i32) {
        self.sim.use_block(mc_tick::Pos::new(x, y, z));
    }

    pub fn place_block(&mut self, x: i32, y: i32, z: i32, state: &str) -> Result<String, String> {
        let canonical = canonicalize_state_descriptor(state);
        if canonical.is_empty() {
            return Err("block state must not be empty".to_owned());
        }
        let id = ensure_state_interned(&mut self.sim, self.hash_origin, &canonical)?;
        self.sim.place_block(mc_tick::Pos::new(x, y, z), id);
        Ok(self.get_block(x, y, z))
    }

    fn has_active_watchers(&self) -> bool {
        self.watchers.iter().any(|w| w.active)
    }

    fn sample_active_watchers(&mut self) {
        let tick = self.sim.tick_count();
        for idx in 0..self.watchers.len() {
            if !self.watchers[idx].active {
                continue;
            }
            let min = self.watchers[idx].min;
            let max = self.watchers[idx].max;
            let sample = sample_region(&self.sim, tick, min, max);
            self.watchers[idx].samples.push(sample);
        }
    }

    pub fn step(&mut self, ticks: u64, guard: &RunGuard) -> Result<SimStepReport, FlowError> {
        let mut last_stop = StopReason::Completed;
        if let Some(detail) = self.sim.refusal() {
            return Ok(SimStepReport {
                tick: self.sim.tick_count(),
                changes: self.sim.recorded().len(),
                quiescent: self.sim.is_quiescent(),
                stopped: "unsupported",
                refusal: Some(detail.to_owned()),
            });
        }
        if self.has_active_watchers() {
            for i in 0..ticks {
                if i & 63 == 0 {
                    guard.check()?;
                }
                last_stop = self.sim.step();
                if last_stop != StopReason::Completed || self.sim.refusal().is_some() {
                    break;
                }
                self.sample_active_watchers();
            }
        } else {
            const SLICE: u64 = 64;
            let mut remaining = ticks;
            while remaining > 0 {
                guard.check()?;
                let chunk = remaining.min(SLICE);
                last_stop = self.sim.run(chunk);
                if last_stop != StopReason::Completed || self.sim.refusal().is_some() {
                    break;
                }
                remaining -= chunk;
            }
        }
        guard.check()?;
        let refusal = self.sim.refusal().map(str::to_owned);
        Ok(SimStepReport {
            tick: self.sim.tick_count(),
            changes: self.sim.recorded().len(),
            quiescent: self.sim.is_quiescent(),
            stopped: stop_reason_name(last_stop),
            refusal,
        })
    }

    pub fn run_checked(&mut self, ticks: u64, guard: &RunGuard) -> Result<SimStepReport, FlowError> {
        let report = self.step(ticks, guard)?;
        if let Some(ref detail) = report.refusal {
            return Err(FlowError::script(detail.clone()));
        }
        if report.stopped != "completed" {
            return Err(FlowError::script(format!(
                "simulation stopped at tick {} ({})",
                report.tick, report.stopped
            )));
        }
        Ok(report)
    }

    pub fn settle(&mut self, budget: u64, guard: &RunGuard) -> Result<SimStepReport, FlowError> {
        let mut last_stop = StopReason::Completed;
        if let Some(detail) = self.sim.refusal() {
            return Ok(SimStepReport {
                tick: self.sim.tick_count(),
                changes: self.sim.recorded().len(),
                quiescent: self.sim.is_quiescent(),
                stopped: "unsupported",
                refusal: Some(detail.to_owned()),
            });
        }
        if self.has_active_watchers() {
            for i in 0..budget {
                if self.sim.is_quiescent() {
                    break;
                }
                if i & 63 == 0 {
                    guard.check()?;
                }
                last_stop = self.sim.step();
                if last_stop != StopReason::Completed || self.sim.refusal().is_some() {
                    break;
                }
                self.sample_active_watchers();
            }
        } else {
            const SLICE: u64 = 64;
            let mut remaining = budget;
            while remaining > 0 && !self.sim.is_quiescent() {
                guard.check()?;
                let chunk = remaining.min(SLICE);
                last_stop = self.sim.run_until_quiescent(chunk);
                if last_stop != StopReason::Completed || self.sim.refusal().is_some() {
                    break;
                }
                remaining -= chunk;
            }
        }
        guard.check()?;
        let refusal = self.sim.refusal().map(str::to_owned);
        Ok(SimStepReport {
            tick: self.sim.tick_count(),
            changes: self.sim.recorded().len(),
            quiescent: self.sim.is_quiescent(),
            stopped: stop_reason_name(last_stop),
            refusal,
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

    pub fn read_probes_json(&self, positions: &[[i32; 3]]) -> String {
        let states: Vec<&str> = positions
            .iter()
            .map(|&[x, y, z]| {
                let id = self.sim.world().get(mc_tick::Pos::new(x, y, z));
                self.sim
                    .registry()
                    .descriptor(id)
                    .unwrap_or("minecraft:air")
            })
            .collect();
        serde_json::to_string(&states).unwrap_or_else(|_| "[]".to_owned())
    }

    pub fn tick_count(&self) -> u64 {
        self.sim.tick_count()
    }

    pub fn checkpoint(&mut self) -> u32 {
        self.checkpoints.push(self.sim.checkpoint());
        (self.checkpoints.len() - 1) as u32
    }

    pub fn restore(&mut self, id: u32) -> Result<(), String> {
        let cp = self
            .checkpoints
            .get(id as usize)
            .ok_or_else(|| format!("Unknown checkpoint id: {id}"))?;
        self.sim.restore(cp);
        Ok(())
    }

    pub fn changes_count(&self) -> usize {
        self.sim.recorded().len()
    }

    pub fn clear_changes(&mut self) -> bool {
        self.sim.clear_recorded()
    }

    pub fn changes_json_from(&self, start: usize) -> String {
        let recorded = self.sim.recorded();
        let start = start.min(recorded.len());
        let mut json = String::from("[");
        for (i, change) in recorded[start..].iter().enumerate() {
            if i > 0 {
                json.push(',');
            }
            let from = self.sim.registry().descriptor(change.from).unwrap_or("?");
            let to = self.sim.registry().descriptor(change.to).unwrap_or("?");
            let _ = write!(
                json,
                "{{\"tick\":{},\"pos\":[{},{},{}],\"from\":\"{}\",\"to\":\"{}\"}}",
                change.tick, change.pos.x, change.pos.y, change.pos.z, from, to
            );
        }
        json.push(']');
        json
    }

    pub fn events_summary_json(&self) -> String {
        #[derive(Default)]
        struct Row {
            changes: u32,
            piston: u32,
            redstone: u32,
        }
        let mut rows: BTreeMap<u64, Row> = BTreeMap::new();
        for change in self.sim.recorded() {
            let from = self.sim.registry().descriptor(change.from).unwrap_or("");
            let to = self.sim.registry().descriptor(change.to).unwrap_or("");
            let row = rows.entry(change.tick).or_default();
            row.changes += 1;
            if is_piston_descriptor(from) || is_piston_descriptor(to) {
                row.piston += 1;
            }
            if is_redstone_descriptor(from) || is_redstone_descriptor(to) {
                row.redstone += 1;
            }
        }
        let mut json = String::from("[");
        for (i, (tick, row)) in rows.iter().enumerate() {
            if i > 0 {
                json.push(',');
            }
            let _ = write!(
                json,
                "{{\"tick\":{},\"changes\":{},\"piston\":{},\"redstone\":{}}}",
                tick, row.changes, row.piston, row.redstone
            );
        }
        json.push(']');
        json
    }

    pub fn record_updates(&mut self, on: bool) {
        self.sim.record_updates(on);
    }

    pub fn clear_updates(&mut self) {
        self.sim.clear_updates();
    }

    pub fn updates_count(&self) -> usize {
        self.sim.recorded_updates().len()
    }

    pub fn updates_json_range(&self, from_tick: u64, to_tick: u64) -> String {
        let mut json = String::from("[");
        let mut first = true;
        for update in self.sim.recorded_updates() {
            if update.tick < from_tick || update.tick >= to_tick {
                continue;
            }
            if !first {
                json.push(',');
            }
            first = false;
            let state = self
                .sim
                .registry()
                .descriptor(update.state)
                .unwrap_or("minecraft:air");
            let kind = match update.kind {
                mc_tick::UpdateKind::Neighbor => "neighbor",
                mc_tick::UpdateKind::Shape => "shape",
            };
            let phase = update.phase.map_or("boundary", |p| p.name());
            let _ = write!(
                json,
                "{{\"tick\":{},\"seq\":{},\"pos\":[{},{},{}],\"from\":\"{:?}\",\"kind\":\"{}\",\"phase\":\"{}\",\"state\":\"{}\"}}",
                update.tick,
                update.seq,
                update.pos.x,
                update.pos.y,
                update.pos.z,
                update.from,
                kind,
                phase,
                state
            );
        }
        json.push(']');
        json
    }

    pub fn moving_blocks_json(&self) -> String {
        let mut json = String::from("[");
        for (i, m) in self.sim.moving_blocks().iter().enumerate() {
            if i > 0 {
                json.push(',');
            }
            let state = self.sim.registry().descriptor(m.state).unwrap_or("?");
            let carried = self.sim.registry().descriptor(m.carried).unwrap_or("?");
            let quoted = |s: Option<mc_tick::StateId>| match s
                .and_then(|s| self.sim.registry().descriptor(s))
            {
                Some(descriptor) => format!("\"{descriptor}\""),
                None => "null".to_owned(),
            };
            let carried_short = quoted(m.carried_short);
            let remains = quoted(m.remains);
            let _ = write!(
                json,
                "{{\"to\":[{},{},{}],\"from\":[{},{},{}],\"state\":\"{}\",\"carried\":\"{}\",\"carried_short\":{},\"remains\":{},\"dir\":\"{}\",\"extending\":{},\"started\":{},\"lands\":{},\"source_piston\":{}}}",
                m.to.x,
                m.to.y,
                m.to.z,
                m.from.x,
                m.from.y,
                m.from.z,
                state,
                carried,
                carried_short,
                remains,
                m.travel.name(),
                m.extending,
                m.started_on,
                m.lands_on,
                m.source_piston
            );
        }
        json.push(']');
        json
    }

    pub fn snapshot_json(&self) -> String {
        let mut entries: Vec<((i32, i32, i32), &str)> = self
            .sim
            .world()
            .iter_non_air()
            .map(|(pos, id)| {
                let state = self.sim.registry().descriptor(id).unwrap_or("?");
                ((pos.x, pos.y, pos.z), state)
            })
            .collect();
        entries.sort_unstable_by_key(|(p, _)| *p);
        let mut json = String::from("[");
        for (i, ((x, y, z), state)) in entries.iter().enumerate() {
            if i > 0 {
                json.push(',');
            }
            let _ = write!(json, "{{\"pos\":[{x},{y},{z}],\"state\":\"{state}\"}}");
        }
        json.push(']');
        json
    }

    pub fn entities_json(&self) -> String {
        let mut json = String::from("{\"items\":[");
        let mut first = true;
        for entity in self.sim.item_entities() {
            if entity.removed {
                continue;
            }
            if !first {
                json.push(',');
            }
            first = false;
            let _ = write!(
                json,
                "{{\"id\":{},\"item\":\"{}\",\"count\":{},\"pos\":[{},{},{}],\"vel\":[{},{},{}],\"on_ground\":{}",
                entity.id,
                entity.item.0,
                entity.item.1,
                entity.pos[0],
                entity.pos[1],
                entity.pos[2],
                entity.vel[0],
                entity.vel[1],
                entity.vel[2],
                entity.on_ground,
            );
            json.push_str(",\"contents\":[");
            let contents = self.sim.item_contents(entity.id).unwrap_or(&[]);
            for (i, stack) in contents.iter().enumerate() {
                if i > 0 {
                    json.push(',');
                }
                let _ = write!(
                    json,
                    "{{\"id\":\"{}\",\"count\":{}}}",
                    stack.id, stack.count
                );
            }
            json.push_str("]}");
        }
        json.push_str("],\"minecarts\":[");
        let mut first = true;
        for cart in self.sim.minecarts() {
            if cart.removed {
                continue;
            }
            if !first {
                json.push(',');
            }
            first = false;
            let _ = write!(
                json,
                "{{\"id\":{},\"kind\":\"{}\",\"pos\":[{},{},{}],\"vel\":[{},{},{}],\"yaw\":{}}}",
                cart.id,
                cart.kind,
                cart.pos[0],
                cart.pos[1],
                cart.pos[2],
                cart.vel[0],
                cart.vel[1],
                cart.vel[2],
                cart.yaw,
            );
        }
        json.push_str("],\"frozen\":[");
        let mut first = true;
        for body in self.sim.entity_bodies() {
            if body.is_minecart {
                continue;
            }
            if !first {
                json.push(',');
            }
            first = false;
            let _ = write!(
                json,
                "{{\"id\":{},\"kind\":\"{}\",\"pos\":[{},{},{}],\"size\":[{},{},{}],\"leashed\":{}}}",
                body.id,
                body.kind,
                (body.min[0] + body.max[0]) / 2.0,
                body.min[1],
                (body.min[2] + body.max[2]) / 2.0,
                body.max[0] - body.min[0],
                body.max[1] - body.min[1],
                body.max[2] - body.min[2],
                body.leashed,
            );
        }
        json.push_str("]}");
        json
    }

    pub fn add_watch(
        &mut self,
        a: (i32, i32, i32),
        b: (i32, i32, i32),
    ) -> Result<u32, String> {
        let min = (a.0.min(b.0), a.1.min(b.1), a.2.min(b.2));
        let max = (a.0.max(b.0), a.1.max(b.1), a.2.max(b.2));
        let vol = i64::from(max.0 - min.0 + 1)
            .saturating_mul(i64::from(max.1 - min.1 + 1))
            .saturating_mul(i64::from(max.2 - min.2 + 1));
        if vol <= 0 || vol > 65_536 {
            return Err(format!(
                "Watch region volume ({vol} cells) must be between 1 and 65536 cells"
            ));
        }
        let initial = sample_region(&self.sim, self.sim.tick_count(), min, max);
        self.watchers.push(RegionWatch {
            min,
            max,
            active: true,
            samples: vec![initial],
        });
        Ok((self.watchers.len() - 1) as u32)
    }

    pub fn region_summary_json(&self, a: (i32, i32, i32), b: (i32, i32, i32)) -> String {
        let min = (a.0.min(b.0), a.1.min(b.1), a.2.min(b.2));
        let max = (a.0.max(b.0), a.1.max(b.1), a.2.max(b.2));
        let sample = sample_region(&self.sim, self.sim.tick_count(), min, max);
        serde_json::to_string(&sample).unwrap_or_else(|_| "{}".to_owned())
    }

    pub fn watch_samples_json(&self, id: u32) -> Result<String, String> {
        let w = self
            .watchers
            .get(id as usize)
            .ok_or_else(|| format!("Unknown watcher id: {id}"))?;
        serde_json::to_string(&w.samples).map_err(|e| e.to_string())
    }

    pub fn watch_current_json(&self, id: u32) -> Result<String, String> {
        let w = self
            .watchers
            .get(id as usize)
            .ok_or_else(|| format!("Unknown watcher id: {id}"))?;
        let sample = sample_region(&self.sim, self.sim.tick_count(), w.min, w.max);
        serde_json::to_string(&sample).map_err(|e| e.to_string())
    }

    pub fn watch_bounds_json(&self, id: u32) -> Result<String, String> {
        let w = self
            .watchers
            .get(id as usize)
            .ok_or_else(|| format!("Unknown watcher id: {id}"))?;
        Ok(format!(
            "{{\"min\":[{},{},{}],\"max\":[{},{},{}]}}",
            w.min.0, w.min.1, w.min.2, w.max.0, w.max.1, w.max.2
        ))
    }

    pub fn watch_reset(&mut self, id: u32) -> Result<(), String> {
        let tick = self.sim.tick_count();
        let w = self
            .watchers
            .get_mut(id as usize)
            .ok_or_else(|| format!("Unknown watcher id: {id}"))?;
        w.samples.clear();
        let sample = sample_region(&self.sim, tick, w.min, w.max);
        w.samples.push(sample);
        Ok(())
    }

    pub fn watch_stop(&mut self, id: u32) -> Result<(), String> {
        let w = self
            .watchers
            .get_mut(id as usize)
            .ok_or_else(|| format!("Unknown watcher id: {id}"))?;
        w.active = false;
        Ok(())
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
        let rules = mc_tick::register_all_at(&mut scratch, &mut table, self.hash_origin);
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
        let (mx, my, mz) = self.schem_min;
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

// ── Region sampling ──────────────────────────────────────────────────────────

fn block_facts_for_descriptor(desc: &str) -> Option<&'static nucleation::blockpedia::BlockFacts> {
    let base = desc.split('[').next().unwrap_or(desc);
    nucleation::blockpedia::get_block(base)
}

fn is_air_descriptor(desc: &str) -> bool {
    block_facts_for_descriptor(desc).is_some_and(|f| f.kind == "minecraft:air")
}

fn is_piston_descriptor(desc: &str) -> bool {
    block_facts_for_descriptor(desc).is_some_and(|f| {
        matches!(
            f.kind,
            "minecraft:piston_base" | "minecraft:piston_head" | "minecraft:moving_piston"
        )
    })
}

fn is_redstone_descriptor(desc: &str) -> bool {
    block_facts_for_descriptor(desc).is_some_and(|f| {
        matches!(
            f.kind,
            "minecraft:redstone_wire"
                | "minecraft:repeater"
                | "minecraft:comparator"
                | "minecraft:observer"
                | "minecraft:lever"
                | "minecraft:button"
                | "minecraft:pressure_plate"
                | "minecraft:weighted_pressure_plate"
                | "minecraft:redstone_lamp"
                | "minecraft:redstone_torch"
                | "minecraft:redstone_wall_torch"
                | "minecraft:powered"
                | "minecraft:target"
                | "minecraft:daylight_detector"
                | "minecraft:tripwire"
                | "minecraft:tripwire_hook"
                | "minecraft:sculk_sensor"
                | "minecraft:calibrated_sculk_sensor"
                | "minecraft:copper_bulb"
        )
    })
}

fn stop_reason_name(reason: StopReason) -> &'static str {
    match reason {
        StopReason::Completed => "completed",
        StopReason::Quiescent => "quiescent",
        StopReason::Unsupported => "unsupported",
        _ => "stopped",
    }
}

fn normalized_bounds(
    sim: &Simulation,
    a: (i32, i32, i32),
    b: (i32, i32, i32),
) -> Result<Bounds, String> {
    let min = Pos::new(a.0.min(b.0), a.1.min(b.1), a.2.min(b.2));
    let max = Pos::new(a.0.max(b.0), a.1.max(b.1), a.2.max(b.2));
    let world = sim.world().bounds();
    if !world.contains(min) || !world.contains(max) {
        return Err("region extends outside the simulation bounds".to_owned());
    }
    Ok(Bounds::new(min, max))
}

fn cell_has_collision(sim: &Simulation, pos: Pos) -> bool {
    let world = sim.world().bounds();
    if world.contains(pos) {
        sim.has_block_collision(Bounds::new(pos, pos))
    } else {
        let id = sim.world().get(pos);
        let desc = sim.registry().descriptor(id).unwrap_or("minecraft:air");
        block_facts_for_descriptor(desc).is_some_and(|f| f.full_cube)
    }
}

fn region_all_stationary_solid(sim: &Simulation, min: (i32, i32, i32), max: (i32, i32, i32)) -> bool {
    let mut count = 0usize;
    for y in min.1..=max.1 {
        for z in min.2..=max.2 {
            for x in min.0..=max.0 {
                count += 1;
                let pos = Pos::new(x, y, z);
                let id = sim.world().get(pos);
                let desc = sim.registry().descriptor(id).unwrap_or("minecraft:air");
                let base = desc.split('[').next().unwrap_or(desc);
                if base == "minecraft:moving_piston"
                    || is_air_descriptor(desc)
                    || !cell_has_collision(sim, pos)
                {
                    return false;
                }
            }
        }
    }
    count > 0
}

fn sample_region(
    sim: &Simulation,
    tick: u64,
    min: (i32, i32, i32),
    max: (i32, i32, i32),
) -> RegionSample {
    let mut total = 0usize;
    let mut air = 0usize;
    let mut passable = 0usize;
    let mut solid = 0usize;
    let mut moving = 0usize;

    for y in min.1..=max.1 {
        for z in min.2..=max.2 {
            for x in min.0..=max.0 {
                total += 1;
                let pos = Pos::new(x, y, z);
                let id = sim.world().get(pos);
                let desc = sim.registry().descriptor(id).unwrap_or("minecraft:air");
                let base = desc.split('[').next().unwrap_or(desc);
                if base == "minecraft:moving_piston" {
                    moving += 1;
                } else if is_air_descriptor(desc) {
                    air += 1;
                    passable += 1;
                } else if !cell_has_collision(sim, pos) {
                    passable += 1;
                } else {
                    solid += 1;
                }
            }
        }
    }

    let has_collision = normalized_bounds(sim, min, max)
        .map(|bounds| sim.has_block_collision(bounds))
        .unwrap_or_else(|_| !(total > 0 && passable == total && moving == 0));

    RegionSample {
        tick,
        total,
        air,
        passable,
        solid,
        moving,
        has_collision,
        all_air: total > 0 && air == total,
        all_passable: total > 0 && !has_collision,
        all_solid: total > 0 && solid == total && moving == 0,
    }
}

fn canonicalize_state_descriptor(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let (name_raw, props_raw) = match trimmed.find('[') {
        Some(idx) if trimmed.ends_with(']') => (
            &trimmed[..idx],
            Some(&trimmed[idx + 1..trimmed.len() - 1]),
        ),
        _ => (trimmed, None),
    };
    let name = if name_raw.contains(':') {
        name_raw.to_owned()
    } else {
        format!("minecraft:{name_raw}")
    };
    let Some(props_str) = props_raw else {
        return name;
    };
    let mut pairs: Vec<&str> = props_str
        .split(',')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    if pairs.is_empty() {
        return name;
    }
    pairs.sort_unstable_by_key(|p| p.split('=').next().unwrap_or(*p));
    format!("{name}[{}]", pairs.join(","))
}

fn ensure_state_interned(
    sim: &mut mc_tick::Simulation,
    hash_origin: mc_tick::Pos,
    canonical: &str,
) -> Result<mc_tick::StateId, String> {
    if let Some(id) = sim.registry().get(canonical) {
        return Ok(id);
    }
    let mut probe_reg = mc_tick::StateRegistry::new();
    let probe_id = probe_reg
        .intern(canonical)
        .map_err(|e| format!("interning {canonical}: {e:?}"))?;
    mc_tick::intern_companions(&mut probe_reg);
    let mut probe_table = mc_tick::BehaviourTable::default();
    mc_tick::register_all_at(&mut probe_reg, &mut probe_table, hash_origin);
    if !probe_table.is_registered(probe_id) {
        return Err(format!("unsupported block state: {canonical}"));
    }

    let id = sim
        .registry_mut()
        .intern(canonical)
        .map_err(|e| format!("interning {canonical}: {e:?}"))?;
    mc_tick::intern_companions(sim.registry_mut());
    {
        let mut table = mc_tick::BehaviourTable::default();
        mc_tick::register_all_at(sim.registry_mut(), &mut table, hash_origin);
        *sim.behaviours_mut() = table;
    }
    {
        let (solidity, frictions, heights, webs) = mc_tick::vanilla::physics_tables(sim.registry());
        sim.set_physics_tables(solidity, frictions, heights, webs);
        let (water_kinds, bubble_kinds) = mc_tick::vanilla::fluid_tables(sim.registry());
        sim.set_fluid_tables(water_kinds, bubble_kinds);
        let (rails, conductors) = mc_tick::vanilla::rail_tables(sim.registry());
        sim.set_rail_tables(rails, conductors);
    }
    Ok(id)
}

fn needs_block_entity(name: &str) -> bool {
    let full = if name.contains(':') {
        std::borrow::Cow::Borrowed(name)
    } else {
        std::borrow::Cow::Owned(format!("minecraft:{name}"))
    };
    nucleation::blockpedia::get_block(&full).is_some_and(|f| {
        f.has_block_entity
            && matches!(
                f.kind,
                "minecraft:comparator"
                    | "minecraft:chest"
                    | "minecraft:trapped_chest"
                    | "minecraft:barrel"
                    | "minecraft:hopper"
                    | "minecraft:dropper"
                    | "minecraft:dispenser"
                    | "minecraft:furnace"
                    | "minecraft:blast_furnace"
                    | "minecraft:smoker"
                    | "minecraft:brewing_stand"
                    | "minecraft:crafter"
                    | "minecraft:chiseled_bookshelf"
                    | "minecraft:jukebox"
                    | "minecraft:lectern"
                    | "minecraft:decorated_pot"
                    | "minecraft:shulker_box"
            )
    })
}

fn block_entity_audit(schematic: &UniversalSchematic) -> String {
    let have: HashSet<(i32, i32, i32)> = schematic
        .get_block_entities_as_list()
        .into_iter()
        .map(|be| be.position)
        .collect();

    let mut missing: HashMap<String, u32> = HashMap::new();
    for (pos, state) in schematic.iter_blocks() {
        if !needs_block_entity(&state.name) {
            continue;
        }
        if !have.contains(&(pos.x, pos.y, pos.z)) {
            *missing.entry(state.name.to_string()).or_default() += 1;
        }
    }

    let mut rows: Vec<(String, u32)> = missing.into_iter().collect();
    rows.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let total: u32 = rows.iter().map(|(_, n)| *n).sum();

    let mut json = String::from("{\"present\":");
    let _ = write!(json, "{}", have.len());
    let _ = write!(json, ",\"missing_total\":{total},\"missing\":[");
    for (i, (name, count)) in rows.iter().enumerate() {
        if i > 0 {
            json.push(',');
        }
        let _ = write!(json, "{{\"name\":\"{name}\",\"count\":{count}}}");
    }
    json.push_str("],\"summary\":\"");
    if total > 0 {
        let named: Vec<String> = rows
            .iter()
            .take(3)
            .map(|(name, count)| {
                let short = name.strip_prefix("minecraft:").unwrap_or(name);
                let plural = if *count == 1 { "" } else { "s" };
                format!("{count} {short}{plural}")
            })
            .collect();
        let more = if rows.len() > 3 { ", and others" } else { "" };
        let _ = write!(
            json,
            "This schematic contains {}{} with no block-entity data. \
             Comparator outputs and container contents are simulated as empty, \
             so results may not reflect the original build.",
            named.join(", "),
            more
        );
    }
    json.push_str("\"}");
    json
}
