//! One geometric authority (design v0.4): margin/padding, row width/height/gap, column
//! adaptive/min/max widths and sidebar minimum width are solved together here, never as
//! separate per-widget dimensions. Pure functions in logical pixels (DIP): no HWND, no
//! shell calls, so the invariants are testable off Windows. Renderers consume the
//! solution and add no padding or gap of their own; a user-dragged width is
//! authoritative and fixed, automatic widths are solved around it.
//!
//! Inputs are measured by the caller (font em and line bound, nav label width, column
//! content widths from bounded sampling); this module only does arithmetic.

mod color_footer;
mod color_marker;
mod columns;
mod density;
mod dpi;
mod menu;
mod regions;
mod scrollbar;
mod spacing;
mod tile;
mod window;

pub(crate) use color_footer::*;
pub(crate) use color_marker::*;
pub(crate) use columns::*;
pub(crate) use density::*;
pub(crate) use dpi::*;
pub(crate) use menu::*;
pub(crate) use regions::*;
pub(crate) use scrollbar::*;
pub(crate) use spacing::*;
pub(crate) use tile::*;
pub(crate) use window::*;

#[cfg(test)]
#[path = "../layout_tests.rs"]
mod tests;
