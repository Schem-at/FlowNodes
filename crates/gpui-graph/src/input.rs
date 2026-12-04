//! Facts about the input devices that the platform layer does not pass through events.
//!
//! In a browser, GPUI reports every pixel-mode `wheel` event as `ScrollDelta::Pixels`, whether it
//! came from a trackpad or from a mouse wheel, and it cannot know at compile time whether the
//! browser runs on macOS. The host fills both in here; a native build needs neither.

use gpui::{Modifiers, ScrollDelta};
use std::sync::atomic::{AtomicU8, Ordering};

/// What produced a scroll event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WheelDevice {
    /// A wheel that turns in notches: it zooms.
    Wheel,
    /// A trackpad or another continuous surface: it pans.
    Trackpad,
}

const UNKNOWN: u8 = 0;
static LAST_WHEEL: AtomicU8 = AtomicU8::new(UNKNOWN);
static PRIMARY: AtomicU8 = AtomicU8::new(UNKNOWN);

/// Tells the canvas what produced the scroll event that is about to be dispatched.
/// `None` goes back to judging by the event's delta alone.
pub fn note_wheel_device(device: Option<WheelDevice>) {
    let value = match device {
        None => UNKNOWN,
        Some(WheelDevice::Wheel) => 1,
        Some(WheelDevice::Trackpad) => 2,
    };
    LAST_WHEEL.store(value, Ordering::Relaxed);
}

/// What produced a scroll event with this delta.
pub fn wheel_device(delta: &ScrollDelta) -> WheelDevice {
    match LAST_WHEEL.load(Ordering::Relaxed) {
        1 => WheelDevice::Wheel,
        2 => WheelDevice::Trackpad,
        _ if delta.precise() => WheelDevice::Trackpad,
        _ => WheelDevice::Wheel,
    }
}

/// Says whether shortcuts use Cmd (`true`, macOS) or Ctrl (`false`). Needed in a browser, where
/// the build target says nothing about the machine.
pub fn set_primary_modifier_is_platform(platform: bool) {
    PRIMARY.store(if platform { 1 } else { 2 }, Ordering::Relaxed);
}

/// Whether the shortcut modifier is held: Cmd on macOS, Ctrl elsewhere.
pub fn primary(modifiers: &Modifiers) -> bool {
    let platform = match PRIMARY.load(Ordering::Relaxed) {
        1 => true,
        2 => false,
        _ => cfg!(target_os = "macos"),
    };
    if platform {
        modifiers.platform
    } else {
        modifiers.control
    }
}
