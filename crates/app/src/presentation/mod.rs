//! Presentation rules: state matrix decisions shared by every
//! renderer. Draw code consumes these; it does not invent its own rules.

pub(crate) mod state;
pub(crate) mod viewbar;

pub(crate) mod resolve;
