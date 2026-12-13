//! Typed execution errors (`FlowError`, `ErrorCode`) and shared whole-run safety guard (`RunGuard`).

use crate::validate::ValidationIssue;
use nucleation::formats::limits::DecodeLimits;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Machine-readable error category returned on every failed flow execution.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// Whole-run wall-clock deadline was exceeded.
    Timeout,
    /// Execution was cooperatively cancelled via `EngineOptions::cancel`.
    Cancelled,
    /// JS heap limit or Rust-side host allocation cap (blocks, grid cells, total host bytes) exceeded.
    MemoryLimit,
    /// Single exported artifact or output exceeded `max_artifact_bytes`.
    OutputTooLarge,
    /// Input validation failed before execution started.
    ValidationError,
    /// Runtime error thrown by a JavaScript/TypeScript code node or host API call.
    ScriptError,
    /// TypeScript parse or transform error in a code node.
    CompileError,
    /// Flow DAG contains a cycle.
    CycleDetected,
    /// Execution count limit (`max_node_executions` or subgraph nesting depth) exceeded.
    LimitExceeded,
    /// Embedded asset decoding failed or exceeded `max_asset_bytes`.
    AssetError,
    /// Artifact encoding / export failed.
    ExportError,
    /// Malformed Flow document or unsupported node type.
    InvalidGraph,
}

impl ErrorCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Timeout => "timeout",
            Self::Cancelled => "cancelled",
            Self::MemoryLimit => "memory_limit",
            Self::OutputTooLarge => "output_too_large",
            Self::ValidationError => "validation_error",
            Self::ScriptError => "script_error",
            Self::CompileError => "compile_error",
            Self::CycleDetected => "cycle_detected",
            Self::LimitExceeded => "limit_exceeded",
            Self::AssetError => "asset_error",
            Self::ExportError => "export_error",
            Self::InvalidGraph => "invalid_graph",
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Structured error returned by `FlowEngine` operations.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FlowError {
    pub code: ErrorCode,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub validation_issues: Vec<ValidationIssue>,
}

impl FlowError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            node_id: None,
            validation_issues: Vec::new(),
        }
    }

    pub fn timeout(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Timeout, message)
    }

    pub fn cancelled() -> Self {
        Self::new(ErrorCode::Cancelled, "Flow execution cancelled")
    }

    pub fn memory_limit(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::MemoryLimit, message)
    }

    pub fn output_too_large(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::OutputTooLarge, message)
    }

    pub fn validation(issues: Vec<ValidationIssue>) -> Self {
        let summary = issues
            .iter()
            .map(|i| format!("{}: {}", i.field, i.message))
            .collect::<Vec<_>>()
            .join("; ");
        Self {
            code: ErrorCode::ValidationError,
            message: format!("Input validation failed: {summary}"),
            node_id: None,
            validation_issues: issues,
        }
    }

    pub fn script(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::ScriptError, message)
    }

    pub fn compile(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::CompileError, message)
    }

    pub fn cycle(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::CycleDetected, message)
    }

    pub fn limit_exceeded(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::LimitExceeded, message)
    }

    pub fn asset(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::AssetError, message)
    }

    pub fn export(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::ExportError, message)
    }

    pub fn invalid_graph(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidGraph, message)
    }

    pub fn with_node(mut self, node_id: &str, label: &str) -> Self {
        if self.node_id.is_none() {
            self.node_id = Some(node_id.to_owned());
            if !self.message.starts_with("Node '") {
                self.message = format!("Node '{label}' ({node_id}): {}", self.message);
            }
        }
        self
    }
}

impl fmt::Display for FlowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}] {}", self.code, self.message)
    }
}

impl std::error::Error for FlowError {}

/// Shared whole-run deadline, cooperative cancellation, and Rust-side allocation guard.
///
/// Checked across every stage of execution: DAG wave dispatch, `repeat`/`map`/`branch`/`group`,
/// native preset loops, `mc-tick` simulation stepping, QuickJS interrupt handler, and all
/// Rust-side host allocations (`Build`, `Grid`, `Image`, `VoxelPipeline`, `asset`, `export`).
#[derive(Debug)]
pub struct RunGuard {
    deadline: Option<Instant>,
    cancel: Option<Arc<AtomicBool>>,
    pub max_blocks_per_build: usize,
    pub max_sdf_sample_volume: u64,
    pub max_grid_cells: usize,
    pub max_artifact_bytes: usize,
    pub max_total_host_bytes: usize,
    pub max_asset_bytes: usize,
    pub max_node_executions: usize,
    /// Optional target Minecraft Java data version for schematic exports (None = default canonical).
    pub target_data_version: Option<i32>,
    host_bytes_used: AtomicUsize,
    node_executions: AtomicUsize,
    tripped: Mutex<Option<FlowError>>,
}

impl RunGuard {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        timeout_ms: u64,
        cancel: Option<Arc<AtomicBool>>,
        max_blocks_per_build: usize,
        max_grid_cells: usize,
        max_artifact_bytes: usize,
        max_total_host_bytes: usize,
        max_asset_bytes: usize,
        max_node_executions: usize,
    ) -> Self {
        let deadline = if timeout_ms > 0 {
            Some(Instant::now() + Duration::from_millis(timeout_ms))
        } else {
            None
        };
        Self {
            deadline,
            cancel,
            max_blocks_per_build,
            max_sdf_sample_volume: nucleation::sdf::MAX_SDF_SAMPLE_VOLUME,
            max_grid_cells: max_grid_cells.min(nucleation::grid::MAX_GRID_CELLS),
            max_artifact_bytes,
            max_total_host_bytes,
            max_asset_bytes,
            max_node_executions,
            target_data_version: None,
            host_bytes_used: AtomicUsize::new(0),
            node_executions: AtomicUsize::new(0),
            tripped: Mutex::new(None),
        }
    }

    pub fn unlimited() -> Self {
        Self::new(
            0,
            None,
            usize::MAX,
            usize::MAX,
            usize::MAX,
            usize::MAX,
            usize::MAX,
            usize::MAX,
        )
    }

    /// Record a fatal typed error so callers unwinding through JS exceptions recover the exact `ErrorCode`.
    pub fn trip(&self, err: FlowError) -> FlowError {
        if let Ok(mut g) = self.tripped.lock()
            && g.is_none()
        {
            *g = Some(err.clone());
        }
        err
    }

    pub fn take_tripped(&self) -> Option<FlowError> {
        self.tripped.lock().ok().and_then(|mut g| g.take())
    }

    pub fn clear_tripped(&self) {
        if let Ok(mut g) = self.tripped.lock() {
            *g = None;
        }
    }

    /// Check cooperative cancellation and whole-run deadline.
    #[inline]
    pub fn check(&self) -> Result<(), FlowError> {
        if let Some(ref flag) = self.cancel
            && flag.load(Ordering::Relaxed)
        {
            return Err(self.trip(FlowError::cancelled()));
        }
        if let Some(end) = self.deadline
            && Instant::now() >= end
        {
            return Err(self.trip(FlowError::timeout("Flow execution exceeded whole-run deadline")));
        }
        Ok(())
    }

    /// Fast predicate for the QuickJS interrupt handler.
    #[inline]
    pub fn should_interrupt(&self) -> bool {
        if let Some(ref flag) = self.cancel
            && flag.load(Ordering::Relaxed)
        {
            let _ = self.trip(FlowError::cancelled());
            return true;
        }
        if let Some(end) = self.deadline
            && Instant::now() >= end
        {
            let _ = self.trip(FlowError::timeout("Flow execution exceeded whole-run deadline"));
            return true;
        }
        false
    }

    /// Return remaining wall-clock budget, or `Err(Timeout)` / `Err(Cancelled)` if already expired.
    pub fn remaining_timeout(&self) -> Result<Option<Duration>, FlowError> {
        self.check()?;
        Ok(self
            .deadline
            .map(|end| end.saturating_duration_since(Instant::now())))
    }

    /// True if either a wall-clock deadline or cooperative cancellation flag is configured.
    #[inline]
    pub fn has_time_or_cancel_limit(&self) -> bool {
        self.deadline.is_some() || self.cancel.is_some()
    }

    /// Increment and enforce `max_node_executions` (covers DAG nodes and `repeat`/`map` subgraph iterations).
    pub fn record_node_execution(&self) -> Result<(), FlowError> {
        self.check()?;
        let next = self.node_executions.fetch_add(1, Ordering::Relaxed) + 1;
        if next > self.max_node_executions {
            return Err(self.trip(FlowError::limit_exceeded(format!(
                "Node execution limit ({}) exceeded",
                self.max_node_executions
            ))));
        }
        Ok(())
    }

    /// Account for a Rust-side host allocation against `max_total_host_bytes`.
    pub fn reserve_host_bytes(&self, bytes: usize) -> Result<(), FlowError> {
        self.check()?;
        if bytes > self.max_total_host_bytes {
            return Err(self.trip(FlowError::memory_limit(format!(
                "Host allocation ({bytes} bytes) exceeds max_total_host_bytes ({})",
                self.max_total_host_bytes
            ))));
        }
        let prev = self.host_bytes_used.fetch_add(bytes, Ordering::Relaxed);
        if prev.saturating_add(bytes) > self.max_total_host_bytes {
            return Err(self.trip(FlowError::memory_limit(format!(
                "Total host allocations exceeded max_total_host_bytes ({} bytes)",
                self.max_total_host_bytes
            ))));
        }
        Ok(())
    }

    /// Remaining Rust-side host byte budget for this run.
    pub fn remaining_host_bytes(&self) -> usize {
        self.max_total_host_bytes
            .saturating_sub(self.host_bytes_used.load(Ordering::Relaxed))
    }

    /// Estimate the Rust-side heap footprint of a `UniversalSchematic` region spanning
    /// `min..=max` with `non_air_blocks` solid blocks.
    ///
    /// Matches Nucleation's `Storage` layout: boxes up to `DENSE_MAX_CELLS` (`1 << 24`)
    /// allocate a dense `Vec<u32>` (`volume * 4` bytes); larger boxes switch to `16³`
    /// chunked storage whose chunk directory costs ~16 bytes per chunk plus occupied cells.
    pub fn estimate_region_storage_bytes(
        min: (i32, i32, i32),
        max: (i32, i32, i32),
        non_air_blocks: usize,
    ) -> Option<usize> {
        const DENSE_MAX_CELLS: u128 = 1 << 24;
        const CHUNK_DIR_ENTRY_BYTES: u128 = 16;

        let dx = (max.0 as i128 - min.0 as i128).abs().checked_add(1)? as u128;
        let dy = (max.1 as i128 - min.1 as i128).abs().checked_add(1)? as u128;
        let dz = (max.2 as i128 - min.2 as i128).abs().checked_add(1)? as u128;
        let vol = dx.checked_mul(dy)?.checked_mul(dz)?;
        let bytes_u128 = if vol <= DENSE_MAX_CELLS {
            vol.checked_mul(4)?
        } else {
            let cx = dx.div_ceil(16);
            let cy = dy.div_ceil(16);
            let cz = dz.div_ceil(16);
            let dir_bytes = cx
                .checked_mul(cy)?
                .checked_mul(cz)?
                .checked_mul(CHUNK_DIR_ENTRY_BYTES)?;
            dir_bytes.checked_add((non_air_blocks as u128).checked_mul(4)?)?
        };
        usize::try_from(bytes_u128).ok()
    }

    /// Estimate Rust heap footprint of a single [`nucleation::nbt::NbtValue`].
    pub fn estimate_nbt_value_bytes(v: &nucleation::nbt::NbtValue) -> usize {
        use nucleation::nbt::NbtValue;
        let base = std::mem::size_of::<NbtValue>();
        let payload = match v {
            NbtValue::String(s) => s.len().saturating_add(24),
            NbtValue::ByteArray(a) => a.len(),
            NbtValue::IntArray(a) => a.len().saturating_mul(4),
            NbtValue::LongArray(a) => a.len().saturating_mul(8),
            NbtValue::List(items) => items
                .iter()
                .fold(24usize, |acc, item| acc.saturating_add(Self::estimate_nbt_value_bytes(item))),
            NbtValue::Compound(map) => Self::estimate_nbt_map_bytes(map),
            _ => 0,
        };
        base.saturating_add(payload)
    }

    /// Estimate Rust heap footprint of a [`nucleation::nbt::NbtMap`] including hash/index buckets.
    pub fn estimate_nbt_map_bytes(map: &nucleation::nbt::NbtMap) -> usize {
        let mut total = 64usize;
        for (k, v) in map.iter() {
            // Key String header + bytes + map entry/bucket overhead + value footprint.
            total = total
                .saturating_add(64)
                .saturating_add(k.len())
                .saturating_add(Self::estimate_nbt_value_bytes(v));
        }
        total
    }

    /// Estimate Rust heap footprint of a single [`nucleation::block_entity::BlockEntity`] stored in a region.
    pub fn estimate_block_entity_bytes(be: &nucleation::block_entity::BlockEntity) -> usize {
        160usize
            .saturating_add(be.id.len())
            .saturating_add(Self::estimate_nbt_map_bytes(&be.nbt))
    }

    /// Estimate Rust heap footprint of a single entity NBT value.
    pub fn estimate_entity_nbt_value_bytes(v: &nucleation::NbtValue) -> usize {
        use nucleation::NbtValue as EntityNbtValue;
        let base = std::mem::size_of::<EntityNbtValue>();
        let payload = match v {
            EntityNbtValue::String(s) => s.len().saturating_add(24),
            EntityNbtValue::ByteArray(a) => a.len(),
            EntityNbtValue::IntArray(a) => a.len().saturating_mul(4),
            EntityNbtValue::LongArray(a) => a.len().saturating_mul(8),
            EntityNbtValue::List(items) => items.iter().fold(24usize, |acc, item| {
                acc.saturating_add(Self::estimate_entity_nbt_value_bytes(item))
            }),
            EntityNbtValue::Compound(map) => {
                let mut total = 64usize;
                for (k, val) in map {
                    total = total
                        .saturating_add(64)
                        .saturating_add(k.len())
                        .saturating_add(Self::estimate_entity_nbt_value_bytes(val));
                }
                total
            }
            _ => 0,
        };
        base.saturating_add(payload)
    }

    /// Estimate Rust heap footprint of a single [`nucleation::Entity`] stored in a region.
    pub fn estimate_entity_bytes(e: &nucleation::Entity) -> usize {
        let mut total = 160usize.saturating_add(e.id.len());
        for (k, v) in &e.nbt {
            total = total
                .saturating_add(64)
                .saturating_add(k.len())
                .saturating_add(Self::estimate_entity_nbt_value_bytes(v));
        }
        total
    }

    /// Estimate Rust heap footprint of all block entities and entities inside a region.
    fn estimate_region_aux_bytes(region: &nucleation::Region) -> usize {
        let mut total = 0usize;
        for be in region.block_entities.values() {
            total = total.saturating_add(Self::estimate_block_entity_bytes(be));
        }
        for e in &region.entities {
            total = total.saturating_add(Self::estimate_entity_bytes(e));
        }
        total
    }

    /// Estimate Rust heap footprint of all block entities and entities across a schematic.
    pub fn estimate_schematic_aux_bytes(schem: &nucleation::UniversalSchematic) -> usize {
        let mut total = Self::estimate_region_aux_bytes(&schem.default_region);
        for region in schem.other_regions.values() {
            total = total.saturating_add(Self::estimate_region_aux_bytes(region));
        }
        total
    }

    /// Estimate total Rust heap bytes of an existing `UniversalSchematic` (voxel storage +
    /// block entities + entities).
    pub fn estimate_schematic_bytes(schem: &nucleation::UniversalSchematic) -> usize {
        let blocks = schem.total_blocks().max(0) as usize;
        let voxel_bytes = if let Some(bounds) = schem.get_content_bounds() {
            Self::estimate_region_storage_bytes(bounds.min, bounds.max, blocks)
                .unwrap_or(usize::MAX)
        } else {
            let (sx, sy, sz) = schem.default_region.size;
            if sx <= 1 && sy <= 1 && sz <= 1 && blocks == 0 {
                0
            } else {
                let pos = schem.default_region.position;
                let max = (
                    pos.0.saturating_add(sx.saturating_sub(1)),
                    pos.1.saturating_add(sy.saturating_sub(1)),
                    pos.2.saturating_add(sz.saturating_sub(1)),
                );
                Self::estimate_region_storage_bytes(pos, max, blocks).unwrap_or(usize::MAX)
            }
        };
        voxel_bytes.saturating_add(Self::estimate_schematic_aux_bytes(schem))
    }

    /// Enforce `max_blocks_per_build` and charge estimated schematic storage bytes to the guard.
    pub fn check_and_charge_schematic(
        &self,
        schem: &nucleation::UniversalSchematic,
    ) -> Result<usize, FlowError> {
        let blocks = schem.total_blocks().max(0) as usize;
        self.check_blocks(blocks)?;
        let est = Self::estimate_schematic_bytes(schem);
        if est > 0 {
            self.reserve_host_bytes(est)?;
        }
        Ok(est)
    }

    /// Convert a Nucleation cancellation/runtime error into a typed `FlowError`,
    /// preserving any already-tripped `Timeout` / `Cancelled` / `MemoryLimit` error
    /// without clearing `tripped` (so unwinding through QuickJS keeps the exact code).
    pub fn map_native_err(&self, err: impl fmt::Display) -> FlowError {
        if let Ok(g) = self.tripped.lock()
            && let Some(ref existing) = *g
        {
            return existing.clone();
        }
        if let Err(e) = self.check() {
            return e;
        }
        FlowError::script(err.to_string())
    }

    /// Sets the SDF sampling limit (see `EngineOptions::max_sdf_sample_volume`).
    pub fn with_sdf_sample_volume(mut self, max_sdf_sample_volume: u64) -> Self {
        self.max_sdf_sample_volume = max_sdf_sample_volume;
        self
    }

    /// Sets the target Minecraft Java data version for exported schematics.
    pub fn with_target_data_version(mut self, target_data_version: Option<i32>) -> Self {
        self.target_data_version = target_data_version;
        self
    }

    /// The limits to hand to every Nucleation SDF call that takes them.
    pub fn sdf_limits(&self) -> nucleation::sdf::SdfLimits {
        nucleation::sdf::SdfLimits::new(self.max_sdf_sample_volume)
    }

    /// Checks the bounding box an SDF voxelisation will sample.
    ///
    /// At the default sampling limit this is `check_box_volume`, as it always was: the box may
    /// not exceed `max_blocks_per_build`, and is charged to the host memory budget. A host that
    /// raises the sampling limit gets large, mostly empty or mostly uniform boxes: Nucleation
    /// checks the box against the limit itself and its memory follows the surface, not the box,
    /// so only the blocks that come out are counted, by `check_blocks`.
    pub fn check_sdf_volume(&self, min: [i32; 3], max: [i32; 3]) -> Result<(), FlowError> {
        if self.max_sdf_sample_volume <= nucleation::sdf::MAX_SDF_SAMPLE_VOLUME {
            self.check_box_volume((min[0], min[1], min[2]), (max[0], max[1], max[2]))?;
            return Ok(());
        }
        self.check()
    }

    /// Enforce `max_blocks_per_build` before or after creating/mutating a `UniversalSchematic`.
    pub fn check_blocks(&self, block_count: usize) -> Result<(), FlowError> {
        self.check()?;
        if block_count > self.max_blocks_per_build {
            return Err(self.trip(FlowError::memory_limit(format!(
                "Build block count ({block_count}) exceeds max_blocks_per_build ({})",
                self.max_blocks_per_build
            ))));
        }
        Ok(())
    }

    /// Check cuboid volume before filling blocks (`box`, `hollowBox`, `walls`, `fillExpr`, `sphere`).
    pub fn check_box_volume(
        &self,
        min: (i32, i32, i32),
        max: (i32, i32, i32),
    ) -> Result<usize, FlowError> {
        let dx = (max.0 as i64 - min.0 as i64).abs().saturating_add(1) as u128;
        let dy = (max.1 as i64 - min.1 as i64).abs().saturating_add(1) as u128;
        let dz = (max.2 as i64 - min.2 as i64).abs().saturating_add(1) as u128;
        let vol = dx.saturating_mul(dy).saturating_mul(dz);
        if vol > self.max_blocks_per_build as u128 {
            return Err(self.trip(FlowError::memory_limit(format!(
                "Requested build volume ({vol} blocks) exceeds max_blocks_per_build ({})",
                self.max_blocks_per_build
            ))));
        }
        let vol_usize = vol as usize;
        // Rough 4 bytes/voxel host memory accounting
        self.reserve_host_bytes(vol_usize.saturating_mul(4))?;
        Ok(vol_usize)
    }

    /// Enforce `max_grid_cells` and host bytes before allocating a `Grid2D`.
    pub fn check_grid_dims(&self, width: usize, height: usize) -> Result<usize, FlowError> {
        self.check()?;
        let cells = width.checked_mul(height).ok_or_else(|| {
            self.trip(FlowError::memory_limit("Grid dimensions overflow"))
        })?;
        if cells > self.max_grid_cells {
            return Err(self.trip(FlowError::memory_limit(format!(
                "Grid size {width}x{height} ({cells} cells) exceeds max_grid_cells ({})",
                self.max_grid_cells
            ))));
        }
        self.reserve_host_bytes(cells.saturating_mul(4))?;
        Ok(cells)
    }

    /// Enforce `max_artifact_bytes` on an exported file or encoded image/schematic.
    pub fn check_artifact_bytes(&self, bytes: usize) -> Result<(), FlowError> {
        self.check()?;
        if bytes > self.max_artifact_bytes {
            return Err(self.trip(FlowError::output_too_large(format!(
                "Artifact size ({bytes} bytes) exceeds max_artifact_bytes ({})",
                self.max_artifact_bytes
            ))));
        }
        Ok(())
    }

    /// Enforce `max_asset_bytes` on embedded or decoded input assets.
    pub fn check_asset_bytes(&self, bytes: usize) -> Result<(), FlowError> {
        self.check()?;
        if bytes > self.max_asset_bytes {
            return Err(self.trip(FlowError::asset(format!(
                "Asset size ({bytes} bytes) exceeds max_asset_bytes ({})",
                self.max_asset_bytes
            ))));
        }
        self.reserve_host_bytes(bytes)?;
        Ok(())
    }

    /// Construct Nucleation `DecodeLimits` derived from this guard's configured caps
    /// and bounded above by `DecodeLimits::default()`.
    ///
    /// Follows the same per-run volume rules as building (`check_sdf_volume`): when the
    /// host raises `max_sdf_sample_volume`, a schematic's bounding-box volume may be up to
    /// that cap (bounded by `DecodeLimits::default().max_volume`) while `check_blocks`
    /// still enforces `max_blocks_per_build` on non-air blocks.
    pub fn decode_limits(&self) -> DecodeLimits {
        let defaults = DecodeLimits::default();
        let mut limits = defaults.clone();
        let max_vol = if self.max_sdf_sample_volume > nucleation::sdf::MAX_SDF_SAMPLE_VOLUME {
            usize::try_from(self.max_sdf_sample_volume)
                .unwrap_or(usize::MAX)
                .max(self.max_blocks_per_build)
        } else {
            self.max_blocks_per_build
        };
        limits.max_input_bytes = defaults.max_input_bytes.min(self.max_asset_bytes.max(1));
        limits.max_decompressed_bytes = defaults
            .max_decompressed_bytes
            .min(self.max_total_host_bytes.max(1));
        limits.max_volume = defaults.max_volume.min(max_vol.max(1));
        limits.max_nbt_collection_items = defaults
            .max_nbt_collection_items
            .min(limits.max_decompressed_bytes.max(16_384));
        limits
    }

    pub fn host_bytes_used(&self) -> usize {
        self.host_bytes_used.load(Ordering::Relaxed)
    }
}

/// Format a positive integer with ASCII comma grouping (e.g. `13296675` -> `"13,296,675"`).
fn format_commas(n: u64) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (bytes.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(b as char);
    }
    out
}

#[derive(Debug, Clone, Copy)]
struct PeekedSchematicSize {
    dims: (u64, u64, u64),
    total_volume: u64,
    region_count: usize,
}

fn nbt_as_u64_abs(v: &nucleation::nbt::NbtValue) -> Option<u64> {
    use nucleation::nbt::NbtValue;
    match v {
        NbtValue::Byte(n) => Some(i64::from(*n).unsigned_abs()),
        NbtValue::Short(n) => Some(i64::from(*n).unsigned_abs()),
        NbtValue::Int(n) => Some(i64::from(*n).unsigned_abs()),
        NbtValue::Long(n) => Some(n.unsigned_abs()),
        _ => None,
    }
}

/// Inspect an NBT schematic header in O(1) memory (skipping all block arrays and lists)
/// so volume/dimension limit errors can report the schematic's actual dimensions and volume.
fn peek_schematic_header_size(bytes: &[u8], limits: &DecodeLimits) -> Option<PeekedSchematicSize> {
    use flate2::read::GzDecoder;
    use nucleation::nbt::{io::read_nbt_header_with_limits, Endian, NbtValue};
    use std::io::{BufReader, Cursor, Read};

    let is_gzip = bytes.len() >= 2 && bytes[0] == 0x1f && bytes[1] == 0x8b;
    let max_read = limits.max_decompressed_bytes as u64;
    let root = if is_gzip {
        let mut reader = BufReader::with_capacity(16 * 1024, GzDecoder::new(bytes).take(max_read));
        read_nbt_header_with_limits(&mut reader, Endian::Big, limits.nbt(), 4).ok()?
    } else {
        let mut reader = Cursor::new(bytes).take(max_read);
        read_nbt_header_with_limits(&mut reader, Endian::Big, limits.nbt(), 4).ok()?
    };

    let NbtValue::Compound(root_map) = root else {
        return None;
    };

    // 1. Litematica (.litematic): Regions/<name>/Size/{x,y,z} + Metadata/EnclosingSize/{x,y,z}
    if let Some(NbtValue::Compound(regions)) = root_map.get("Regions") {
        let mut total_volume = 0u64;
        let mut region_count = 0usize;
        let mut first_dims: Option<(u64, u64, u64)> = None;
        for (_, region_val) in regions.iter() {
            let NbtValue::Compound(region) = region_val else {
                continue;
            };
            let Some(NbtValue::Compound(size)) = region.get("Size") else {
                continue;
            };
            let (Some(x), Some(y), Some(z)) = (
                size.get("x").and_then(nbt_as_u64_abs),
                size.get("y").and_then(nbt_as_u64_abs),
                size.get("z").and_then(nbt_as_u64_abs),
            ) else {
                continue;
            };
            region_count += 1;
            if first_dims.is_none() {
                first_dims = Some((x, y, z));
            }
            total_volume = total_volume.saturating_add(x.saturating_mul(y).saturating_mul(z));
        }
        let enclosing = root_map
            .get("Metadata")
            .and_then(|m| match m {
                NbtValue::Compound(meta) => meta.get("EnclosingSize"),
                _ => None,
            })
            .and_then(|es| match es {
                NbtValue::Compound(size) => Some((
                    size.get("x").and_then(nbt_as_u64_abs)?,
                    size.get("y").and_then(nbt_as_u64_abs)?,
                    size.get("z").and_then(nbt_as_u64_abs)?,
                )),
                _ => None,
            });
        let dims = if region_count == 1 {
            first_dims.or(enclosing)?
        } else {
            enclosing.or(first_dims)?
        };
        if total_volume == 0 {
            total_volume = dims.0.saturating_mul(dims.1).saturating_mul(dims.2);
        }
        return Some(PeekedSchematicSize {
            dims,
            total_volume,
            region_count: region_count.max(1),
        });
    }

    // 2. Sponge v3 (.schem under "Schematic") or Sponge v2 / MCEdit (.schem / .schematic at root)
    let target = match root_map.get("Schematic") {
        Some(NbtValue::Compound(inner)) => inner,
        _ => &root_map,
    };
    let (Some(w), Some(h), Some(l)) = (
        target.get("Width").and_then(nbt_as_u64_abs),
        target.get("Height").and_then(nbt_as_u64_abs),
        target.get("Length").and_then(nbt_as_u64_abs),
    ) else {
        return None;
    };
    Some(PeekedSchematicSize {
        dims: (w, h, l),
        total_volume: w.saturating_mul(h).saturating_mul(l),
        region_count: 1,
    })
}

/// Enrich Nucleation's bounded schematic decode errors with the schematic's actual
/// dimensions/volume and the active limit whenever a volume or dimension cap trips.
pub fn format_schematic_decode_error(
    err: &impl std::fmt::Display,
    bytes: &[u8],
    limits: &DecodeLimits,
) -> String {
    let raw = err.to_string();
    let lower = raw.to_ascii_lowercase();
    if lower.contains("volume limit exceeded") {
        let limit_str = format_commas(limits.max_volume as u64);
        if let Some(info) = peek_schematic_header_size(bytes, limits) {
            let (x, y, z) = info.dims;
            let vol_str = format_commas(info.total_volume);
            if info.region_count > 1 {
                return format!(
                    "{raw}: schematic is {x}×{y}×{z} across {} regions ({vol_str} blocks total), limit is {limit_str} blocks",
                    info.region_count
                );
            }
            return format!(
                "{raw}: schematic is {x}×{y}×{z} ({vol_str} blocks), limit is {limit_str} blocks"
            );
        }
        return format!("{raw} (limit is {limit_str} blocks)");
    }
    if lower.contains("dimension limit exceeded") {
        let limit_str = format_commas(limits.max_dimension as u64);
        if let Some(info) = peek_schematic_header_size(bytes, limits) {
            let (x, y, z) = info.dims;
            return format!(
                "{raw}: schematic is {x}×{y}×{z}, max dimension is {limit_str} blocks"
            );
        }
        return format!("{raw} (max dimension is {limit_str} blocks)");
    }
    raw
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_limits_respect_both_guard_caps_and_nucleation_defaults() {
        let defaults = DecodeLimits::default();

        // Tight custom host budget must never be exceeded by decode_limits.
        let tight = RunGuard::new(
            10_000,
            None,
            5_000_000,
            1_000_000,
            8 * 1024 * 1024,
            4 * 1024 * 1024,
            2 * 1024 * 1024,
            100,
        );
        let lim = tight.decode_limits();
        assert_eq!(lim.max_input_bytes, 2 * 1024 * 1024);
        assert_eq!(lim.max_decompressed_bytes, 4 * 1024 * 1024);
        assert!(lim.max_decompressed_bytes <= tight.max_total_host_bytes);
        assert!(lim.max_nbt_collection_items <= lim.max_decompressed_bytes);
        assert!(lim.max_volume <= tight.max_blocks_per_build);

        // Raised SDF volume + huge guard must still stay within DecodeLimits::default().
        let huge = RunGuard::unlimited().with_sdf_sample_volume(u64::MAX);
        let lim_huge = huge.decode_limits();
        assert!(lim_huge.max_input_bytes <= defaults.max_input_bytes);
        assert!(lim_huge.max_decompressed_bytes <= defaults.max_decompressed_bytes);
        assert!(lim_huge.max_volume <= defaults.max_volume);
        assert!(lim_huge.max_nbt_collection_items <= defaults.max_nbt_collection_items);
    }
}
