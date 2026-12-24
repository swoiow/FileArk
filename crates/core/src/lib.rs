//! Headless shell-namespace layer. No window code lives here.
// A shell, COM or file failure must degrade, not panic (#28); tests may still unwrap.
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]
pub mod access;
pub mod archive;
pub mod browser;
pub mod cli;
pub mod com;
pub mod compare;
pub mod crash;
pub mod desktop;
pub mod diag;
pub mod dragdrop;
pub mod dups;
pub mod elevation;
pub mod fallback;
pub mod folder;
/// The parsers' invariant checks, for the seeded tests and the cargo-fuzz targets in fuzz/ (built with `--cfg fuzzing`).
#[cfg(any(test, fuzzing))]
#[doc(hidden)]
pub mod fuzz;
pub mod fuzzy;
pub mod hash;
pub mod i18n;
pub mod icons;
pub mod images;
pub mod import_explorer;
pub mod install;
pub mod item;
pub mod jumplist;
pub mod menu;
pub mod notify;
pub mod packaged;
pub mod preview;
pub mod process_ref;
pub mod query;
pub mod register;
pub mod rename;
pub mod search;
pub mod settings;
pub mod sftp;
pub mod shell_windows;
pub mod suggest;
pub mod tags;
pub mod tree;
pub mod undo;
pub mod update;
pub mod usage;
pub mod usn;
pub mod verify;
pub mod wsearch;

pub use folder::{Column, ShellFolder};
pub use item::ShellItem;

/// Product identity, independent of the fm-app / fm-core package names.
pub const PRODUCT_NAME: &str = "Filebox";
pub const PRODUCT_DIR: &str = "filebox";
pub const PRODUCT_EXE: &str = "filebox.exe";
pub const PRODUCT_NAME_W: windows::core::PCWSTR = windows::core::w!("Filebox");
