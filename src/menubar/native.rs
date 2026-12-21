//! The one AppKit call tao has no wrapper for: an animated, top-anchored
//! change of the popover window's height.
//!
//! Borrowing tao's `NSWindow` pointer is unsafe by construction; the borrow
//! lives only for this call, on the main thread that owns the window.
#![allow(unsafe_code)]

use objc2_app_kit::{NSAnimatablePropertyContainer, NSAnimationContext, NSWindow};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use tao::platform::macos::WindowExtMacOS;
use tao::window::Window;

/// Sets the window's height in points, keeping its top edge where it is.
/// AppKit animates the frame over `duration` seconds; zero applies it at once
/// and still cancels an animation in flight.
pub fn set_height(window: &Window, height: f64, duration: f64) {
    let ptr = window.ns_window().cast::<NSWindow>();
    // SAFETY: tao owns a live NSWindow for as long as `window` exists, and
    // this runs on the main thread, where AppKit objects may be touched.
    let Some(ns) = (unsafe { ptr.as_ref() }) else {
        return;
    };
    let frame = ns.frame();
    if (frame.size.height - height).abs() < 0.5 {
        return;
    }
    let top = frame.origin.y + frame.size.height;
    let target = NSRect::new(
        NSPoint::new(frame.origin.x, top - height),
        NSSize::new(frame.size.width, height),
    );
    NSAnimationContext::beginGrouping();
    NSAnimationContext::currentContext().setDuration(duration);
    ns.animator().setFrame_display(target, true);
    NSAnimationContext::endGrouping();
}
