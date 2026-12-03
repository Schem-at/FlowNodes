//! Pluggable host I/O providers (`HostProviders`) keeping the core engine 100% confined.
//!
//! Frontends, backends, CLI runners, and Minecraft mods can each supply their own
//! `HostProviders` implementation for progress reporting, logging, Minecraft skin
//! fetching (`Blocks.skin`), and Schemati catalog access (`Schemati.*`), while the
//! QuickJS-NG sandbox itself has zero ambient I/O.

use crate::value::RgbaImage;
use nucleation::UniversalSchematic;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Mutex;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LogEntry {
    pub level: String,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProgressEvent {
    pub percent: f64,
    pub message: String,
}

/// Pluggable host capability interface injected into `FlowEngine`.
pub trait HostProviders: Send + Sync {
    fn on_progress(&self, _percent: f64, _message: &str) {}
    fn on_log(&self, _level: &str, _message: &str) {}

    fn fetch_skin(&self, username: &str) -> Result<RgbaImage, String> {
        Err(format!(
            "Blocks.skin({username:?}) requires a HostProviders implementation with network/skin access"
        ))
    }

    fn schemati_search(&self, _opts: &Value) -> Result<Value, String> {
        Err("Schemati.searchSchematics requires a HostProviders implementation".to_owned())
    }

    fn schemati_get_schematic(
        &self,
        id_or_slug: &str,
        _opts: &Value,
    ) -> Result<UniversalSchematic, String> {
        Err(format!(
            "Schemati.getSchematic({id_or_slug:?}) requires a HostProviders implementation"
        ))
    }

    fn schemati_get_schematic_data(&self, id_or_slug: &str, _opts: &Value) -> Result<Value, String> {
        Err(format!(
            "Schemati.getSchematicData({id_or_slug:?}) requires a HostProviders implementation"
        ))
    }

    fn schemati_get_tags(&self) -> Result<Value, String> {
        Err("Schemati.getTags requires a HostProviders implementation".to_owned())
    }

    fn schemati_upload_schematic(
        &self,
        _schem: &UniversalSchematic,
        _opts: &Value,
    ) -> Result<Value, String> {
        Err("Schemati.uploadSchematic requires a HostProviders implementation".to_owned())
    }

    fn schemati_load_schematic(
        &self,
        id_or_slug: &str,
    ) -> Result<(UniversalSchematic, String), String> {
        Err(format!(
            "Schemati.loadSchematic({id_or_slug:?}) requires a HostProviders implementation"
        ))
    }
}

/// Default offline provider that records logs and progress events in memory and rejects network calls.
#[derive(Default)]
pub struct DefaultHostProviders {
    pub logs: Mutex<Vec<LogEntry>>,
    pub progress: Mutex<Vec<ProgressEvent>>,
}

impl DefaultHostProviders {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn take_logs(&self) -> Vec<LogEntry> {
        self.logs
            .lock()
            .map(|mut g| std::mem::take(&mut *g))
            .unwrap_or_default()
    }

    pub fn take_progress(&self) -> Vec<ProgressEvent> {
        self.progress
            .lock()
            .map(|mut g| std::mem::take(&mut *g))
            .unwrap_or_default()
    }
}

impl HostProviders for DefaultHostProviders {
    fn on_progress(&self, percent: f64, message: &str) {
        if let Ok(mut g) = self.progress.lock() {
            g.push(ProgressEvent {
                percent,
                message: message.to_owned(),
            });
        }
    }

    fn on_log(&self, level: &str, message: &str) {
        if let Ok(mut g) = self.logs.lock() {
            g.push(LogEntry {
                level: level.to_owned(),
                message: message.to_owned(),
            });
        }
    }
}
