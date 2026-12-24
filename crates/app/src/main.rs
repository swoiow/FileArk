//! The window: tabs, a header bar (buttons, breadcrumb path bar, search field), the places sidebar beside a virtual
//! ListView card, and a status bar.
//! All shell logic lives in fm-core; this crate is plumbing and drawing.
#![cfg_attr(not(test), windows_subsystem = "windows")]
#![allow(unsafe_op_in_unsafe_fn)]
// A shell, COM or window failure must degrade, not panic (#28); tests may still unwrap.
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

#[cfg(test)]
mod acc_test;
mod address_run;
mod archive_view;
mod auto_view;
mod breadcrumb;
mod choose_details;
mod column_browser;
mod column_layout;
mod commands;
mod compare_view;
mod connect;
mod context_menu;
mod desktop;
mod desktop_icons;
mod dual;
mod dups;
mod edit;
mod fit;
mod folder_options;
mod home;
mod instance;
mod jobs;
mod keys;
mod layout;
mod line_icons;
mod list;
mod mailbox;
mod nav;
mod own_cols;
mod owned_menu;
mod palette;
mod panes;
mod places;
mod presentation;
mod preview_pane;
mod rename_dialog;
mod row_icons;
mod rtl;
mod scrollbar;
mod session;
mod settings_font;
mod settings_shortcuts;
mod setup;
mod sftp_view;
mod shellwin;
mod sidebar;
mod source;
mod statusbar;
mod suggest_list;
mod sync_dialog;
mod tab_reuse;
mod tabs;
mod tags;
mod tags_dialog;
mod terminal;
mod theme;
mod thumbs;
mod toolbar;
mod ui;
mod usage;
mod verify;
mod views;
mod visits;
mod watchdog;

use std::ffi::c_void;
use std::mem::size_of;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use fm_core::com::{ComInit, Pidl};
use fm_core::fallback::open_in_explorer;
use fm_core::fuzzy::{Candidate, Recent};
use fm_core::menu::{ContextMenu, Picked};
use fm_core::notify::ChangeWatch;
use fm_core::settings::{self, Profile, Settings, Theme};
use fm_core::{Column, ShellFolder, ShellItem, cli, crash, register};
use nav::{Tab, cur, go};
use source::Source;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{DeleteObject, HDC, HFONT, InvalidateRect};
use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_FLAGS_AND_ATTRIBUTES};
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{
    DefSubclassProc,
    SHFILEINFOW,
    SHGFI_PIDL,
    SHGFI_SMALLICON,
    SHGFI_SYSICONINDEX,
    SHGFI_USEFILEATTRIBUTES,
    SHGetFileInfoW,
    SetWindowSubclass,
    ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Error, HSTRING, PCWSTR, PWSTR, Result, w};

const WM_ENUM_DONE: u32 = WM_APP + 1;
const WM_SHELL_CHANGE: u32 = WM_APP + 2;
/// The folder a tab shows was removed or renamed (`ChangeWatch::watch_gone`).
const WM_SHELL_GONE: u32 = WM_APP + 18;
/// The update check found a newer release: its version, and whether this is the installed copy, wait in UPDATE_FOUND.
const WM_UPDATE_FOUND: u32 = WM_APP + 11;
static UPDATE_FOUND: mailbox::Mailbox<(String, bool)> = mailbox::Mailbox::new();
/// "Update now" ended: its result waits in UPDATE_DONE.
const WM_UPDATE_DONE: u32 = WM_APP + 20;
static UPDATE_DONE: mailbox::Mailbox<std::result::Result<(), fm_core::update::Failure>> =
    mailbox::Mailbox::new();
/// What the update notice says and what a click on it does.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Notice {
    /// "Update now": this is the installed copy.
    Install,
    Installing,
    Installed,
    /// The release page: a copy run from elsewhere, or a release without a bare exe.
    Page,
    /// Update now failed for this reason (a text key); a click opens the release page.
    Failed(&'static str),
}
static NOTICE: std::sync::Mutex<Notice> = std::sync::Mutex::new(Notice::Page);
pub(crate) fn notice() -> Notice {
    *NOTICE.lock().unwrap_or_else(|e| e.into_inner())
}
fn set_notice(n: Notice) {
    *NOTICE.lock().unwrap_or_else(|e| e.into_inner()) = n;
}
/// A breadcrumb dropdown's folders are listed: they wait in ui::CRUMB_ITEMS.
const WM_CRUMB_ITEMS: u32 = WM_APP + 13;
/// That version, for the status bar and the More menu.
static UPDATE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
const TIMER_REFRESH: usize = 1;
const TIMER_STATUS: usize = 2;
const TIMER_SESSION: usize = 3;
const TIMER_PREVIEW: usize = 4;
/// The pointer has rested on one list item long enough to prefetch its preview.
const TIMER_HOVER: usize = 10;
const TIMER_TREE: usize = 5;
/// The folder tree follows the folder just shown, after the listing has painted: navigation never waits for it.
const TIMER_TREE_SYNC: usize = 13;
const TIMER_SIDEBAR: usize = 6;
/// A navigation has run long enough to show the skeleton.
const TIMER_SKELETON: usize = 7;
/// The skeleton's shade alternates.
const TIMER_PULSE: usize = 8;
/// Typing in the Search box has paused.
pub(crate) const TIMER_SEARCH: usize = 9;
/// A shell change notification, debounced and at most one reload per second.
const TIMER_CHANGE: usize = 11;
/// A column was resized or dragged: read the header a moment later and remember it.
const TIMER_COLUMNS: usize = 12;
/// After a text size change: the layout once more (see WM_SETTINGCHANGE).
const TIMER_RELAYOUT: usize = 15;
/// Armed only by a potentially indexed search, stops when its cache is empty.
pub(crate) const TIMER_USN_TRIM: usize = 20;
const ICON_UNKNOWN: i32 = i32::MIN;

const ID_ADDR: usize = 100;
const ID_LIST: usize = 101;
const ID_TABS: usize = 102;
const ID_NAV: usize = 103;
const ID_TOOLS: usize = 104;
const ID_CRUMBS: usize = 105;
const ID_STATUS: usize = 106;
const ID_PALETTE: usize = 107;
const ID_PREVIEW: usize = 108;
const ID_SEARCH: usize = 109;
const ID_SIDEBAR: usize = 110;
const ID_CMDBAR: usize = 111;
const ID_HOME: usize = 112;
const ID_USAGE: usize = 113;
/// The second pane's list (`dual.rs`). A control id far from the command numbers (1..119 and growing).
const ID_LIST2: usize = 1101;

const CMD_BACK: u16 = 1;
const CMD_FORWARD: u16 = 2;
const CMD_UP: u16 = 3;
const CMD_REFRESH: u16 = 4;
const CMD_ADDRESS: u16 = 5;
const CMD_EXPLORER: u16 = 6;
const CMD_ENTER: u16 = 7;
const CMD_ESCAPE: u16 = 8;
const CMD_PROPERTIES: u16 = 9;
const CMD_NEW_TAB: u16 = 10;
const CMD_CLOSE_TAB: u16 = 11;
const CMD_NEXT_TAB: u16 = 12;
const CMD_PREV_TAB: u16 = 13;
const CMD_PALETTE: u16 = 14;
const CMD_TERMINAL: u16 = 15;
const CMD_VIEW: u16 = 16;
const CMD_CONNECT: u16 = 17;
const CMD_MORE: u16 = 18;
const CMD_REGISTER: u16 = 19;
const CMD_UNREGISTER: u16 = 20;
const CMD_SETTINGS: u16 = 21;
const CMD_ABOUT: u16 = 22;
const CMD_TOGGLE_SIDEBAR: u16 = 23;
const CMD_TOGGLE_PREVIEW: u16 = 24;
const CMD_SEARCH: u16 = 28;
/// More > Folder tree: the tree instead of the sidebar.
const CMD_FOLDER_TREE: u16 = 30;
/// Details, Large icons, Thumbnails: CMD_VIEW1, +1, +2.
const CMD_VIEW1: u16 = 25;
/// Ctrl+1..Ctrl+9 send CMD_TAB1..CMD_TAB1 + 8.
const CMD_TAB1: u16 = 31;
/// Ctrl+D: pin the selected folders (or the current one) to Home.
const CMD_PIN: u16 = 40;
/// The command bar: New v, Cut, Copy, Paste, Rename, Share, Delete, Sort v, View v.
const CMD_NEW: u16 = 41;
const CMD_CUT: u16 = 42;
const CMD_COPY: u16 = 43;
const CMD_PASTE: u16 = 44;
const CMD_RENAME: u16 = 45;
const CMD_DELETE: u16 = 46;
const CMD_SORT: u16 = 47;
const CMD_VIEW_MENU: u16 = 48;
/// The command bar's Share: the Windows share sheet for the selected files.
const CMD_SHARE: u16 = 49;
/// More > Install as default file manager... / Uninstall...
const CMD_INSTALL: u16 = 50;
const CMD_UNINSTALL: u16 = 51;
/// Ctrl+Shift+N, Ctrl+Enter, F11, Ctrl+I.
const CMD_NEW_FOLDER: u16 = 53;
const CMD_OPEN_TAB: u16 = 54;
const CMD_FULLSCREEN: u16 = 55;
const CMD_INVERT: u16 = 56;
/// F6 / Shift+F6: keyboard focus to the next / previous pane.
const CMD_FOCUS_NEXT: u16 = 57;
const CMD_FOCUS_PREV: u16 = 58;
/// Ctrl+N: a separate window on the current folder.
const CMD_NEW_WINDOW: u16 = 59;
/// Extra large, medium and small icons: no default chord for the first two.
const CMD_VIEW_XL: u16 = 60;
const CMD_VIEW_MEDIUM: u16 = 61;
const CMD_VIEW_SMALL: u16 = 62;
/// List, Tiles and Content: Ctrl+Shift+5, 7, 8.
const CMD_VIEW_LIST: u16 = 65;
const CMD_VIEW_TILES: u16 = 66;
const CMD_VIEW_CONTENT: u16 = 67;
/// Ctrl+Z / Ctrl+Y: undo and redo filebox's own file operations.
const CMD_UNDO: u16 = 63;
const CMD_REDO: u16 = 64;
/// Alt+Shift+P: the details pane in the preview pane's place.
const CMD_TOGGLE_DETAILS: u16 = 68;
/// Ctrl+Shift+C: the selected paths as text. Ctrl+Num+: size all columns to fit.
const CMD_COPY_PATH: u16 = 69;
const CMD_FIT_COLUMNS: u16 = 70;
/// Opens the release page the update notice names.
const CMD_UPDATE: u16 = 71;
/// Paste shortcut: .lnk files to the clipboard's files, in the current folder.
const CMD_PASTE_SHORTCUT: u16 = 72;
/// Ctrl+Shift+Enter: the selected program through the shell's runas verb.
const CMD_RUN_AS: u16 = 73;
/// F4: the address bar with its history dropdown.
const CMD_ADDRESS_HISTORY: u16 = 74;
/// More > Select all / Select none; the View menu's Compact view, Item check boxes, File name extensions, Hidden items.
const CMD_SELECT_ALL: u16 = 75;
const CMD_SELECT_NONE: u16 = 76;
const CMD_COMPACT: u16 = 77;
const CMD_ITEM_CHECKS: u16 = 78;
const CMD_FILE_EXTS: u16 = 79;
const CMD_HIDDEN: u16 = 80;
/// The command bar's Search options (the results of a search only).
const CMD_SEARCH_OPTIONS: u16 = 81;
/// Restore all items: the Recycle Bin's whole contents (its background menu, More).
const CMD_RESTORE_ALL: u16 = 82;
/// The breadcrumb menu's Copy address.
const CMD_COPY_ADDRESS: u16 = 83;
/// The View menu's "Choose details...": the header menu's More... for keyboard users.
const CMD_CHOOSE_DETAILS: u16 = 84;
/// The nav bar's Stop, in Refresh's place while a load runs: gives the load up, as Esc does.
const CMD_STOP: u16 = 85;
/// The selection's "Rename several" dialog.
const CMD_RENAME_SEVERAL: u16 = 86;
/// More > Find duplicates (a file-system folder), and Select all but one in each set (its results).
const CMD_FIND_DUPS: u16 = 87;
const CMD_KEEP_ONE: u16 = 88;
/// More > Disk usage: the treemap of what takes the space below the folder.
const CMD_DISK_USAGE: u16 = 89;
/// The view toolbar (command bar): Auto view, and View settings (Folder
/// options on its View page). Details/Grid and Preview reuse CMD_VIEW1,
/// CMD_VIEW1 + 1 and CMD_TOGGLE_PREVIEW: one command path per action.
const CMD_AUTO_VIEW: u16 = 90;
const CMD_VIEW_SETTINGS: u16 = 91;
/// Column browsing workspace (not a native icon-size step).
const CMD_COLUMN_BROWSER: u16 = 92;
/// The selection's "Copy SHA-256" (its context menu, More, the palette).
const CMD_COPY_SHA256: u16 = 93;
/// Dual pane (`dual.rs`): on and off (F9), the panes trading places, the selection copied or moved into the other
/// pane's folder (Shift+F5, Shift+F7), the focus into the other pane. Shift+F9 and Ctrl+F9 are kept for compare and sync.
/// Clear of ID_ADDR (100), ID_STATUS (106) and ID_SEARCH (109), whose WM_COMMAND the window takes as its control's.
const CMD_DUAL_PANE: u16 = 101;
const CMD_SWAP_PANES: u16 = 102;
const CMD_COPY_TO_OTHER: u16 = 103;
const CMD_MOVE_TO_OTHER: u16 = 104;
const CMD_FOCUS_OTHER_PANE: u16 = 105;
/// The selection's "Tags and note..." dialog and "Remove tags and note" (its context menu, More, the palette).
/// Dual pane's compare and sync (the coordinator's allotment 120-124).
const CMD_COMPARE: u16 = 120;
const CMD_SYNC: u16 = 121;
const CMD_DIFFERENCES_ONLY: u16 = 122;
const CMD_COMPARE_CONTENT: u16 = 123;
/// The focused pane takes a tenth more of the width (the divider's keyboard way; F6 then widens the other).
const CMD_WIDEN_PANE: u16 = 124;
const CMD_TAGS: u16 = 115;
const CMD_REMOVE_TAGS: u16 = 116;
/// Two crashes this close together (seconds) send the folder to Windows Explorer instead of a third start.
const CRASH_GUARD_SECS: u64 = 60;

const fn accel(flags: u8, key: VIRTUAL_KEY, cmd: u16) -> ACCEL {
    ACCEL {
        fVirt: ACCEL_VIRT_FLAGS(FVIRTKEY.0 | flags),
        key: key.0,
        cmd,
    }
}

const ACCELS: [ACCEL; 56] = [
    accel(FALT.0, VK_LEFT, CMD_BACK),
    accel(FALT.0, VK_RIGHT, CMD_FORWARD),
    accel(FALT.0, VK_UP, CMD_UP),
    accel(0, VK_F5, CMD_REFRESH),
    accel(FCONTROL.0, VK_L, CMD_ADDRESS),
    accel(FALT.0, VK_D, CMD_ADDRESS),
    accel(FCONTROL.0 | FSHIFT.0, VK_E, CMD_EXPLORER),
    accel(0, VK_RETURN, CMD_ENTER),
    accel(0, VK_ESCAPE, CMD_ESCAPE),
    accel(FALT.0, VK_RETURN, CMD_PROPERTIES),
    accel(FCONTROL.0, VK_R, CMD_REFRESH),
    accel(FCONTROL.0, VK_T, CMD_NEW_TAB),
    accel(FCONTROL.0, VK_W, CMD_CLOSE_TAB),
    accel(FCONTROL.0, VK_TAB, CMD_NEXT_TAB),
    accel(FCONTROL.0 | FSHIFT.0, VK_TAB, CMD_PREV_TAB),
    accel(FCONTROL.0, VK_P, CMD_PALETTE),
    accel(FCONTROL.0, VK_OEM_3, CMD_TERMINAL),
    accel(FCONTROL.0, VK_B, CMD_TOGGLE_SIDEBAR),
    accel(FALT.0, VK_P, CMD_TOGGLE_PREVIEW),
    accel(FALT.0 | FSHIFT.0, VK_P, CMD_TOGGLE_DETAILS),
    accel(FCONTROL.0, VK_F, CMD_SEARCH),
    accel(FCONTROL.0, VK_D, CMD_PIN),
    accel(FCONTROL.0 | FSHIFT.0, VK_1, CMD_VIEW_XL),
    accel(FCONTROL.0 | FSHIFT.0, VK_2, CMD_VIEW1 + 1),
    accel(FCONTROL.0 | FSHIFT.0, VK_3, CMD_VIEW_MEDIUM),
    accel(FCONTROL.0 | FSHIFT.0, VK_4, CMD_VIEW_SMALL),
    accel(FCONTROL.0 | FSHIFT.0, VK_5, CMD_VIEW_LIST),
    accel(FCONTROL.0 | FSHIFT.0, VK_6, CMD_VIEW1),
    accel(FCONTROL.0 | FSHIFT.0, VK_7, CMD_VIEW_TILES),
    accel(FCONTROL.0 | FSHIFT.0, VK_8, CMD_VIEW_CONTENT),
    accel(FCONTROL.0 | FSHIFT.0, VK_N, CMD_NEW_FOLDER),
    accel(0, VK_F4, CMD_ADDRESS_HISTORY),
    accel(FCONTROL.0, VK_E, CMD_SEARCH),
    accel(0, VK_F3, CMD_SEARCH),
    accel(FCONTROL.0, VK_RETURN, CMD_OPEN_TAB),
    accel(FCONTROL.0 | FSHIFT.0, VK_RETURN, CMD_RUN_AS),
    accel(0, VK_F11, CMD_FULLSCREEN),
    accel(FCONTROL.0, VK_I, CMD_INVERT),
    accel(0, VK_F6, CMD_FOCUS_NEXT),
    accel(FSHIFT.0, VK_F6, CMD_FOCUS_PREV),
    accel(FCONTROL.0, VK_N, CMD_NEW_WINDOW),
    accel(FCONTROL.0, VK_Z, CMD_UNDO),
    accel(FCONTROL.0, VK_Y, CMD_REDO),
    accel(FCONTROL.0 | FSHIFT.0, VK_C, CMD_COPY_PATH),
    accel(FSHIFT.0, VK_F2, CMD_RENAME_SEVERAL),
    accel(FCONTROL.0 | FSHIFT.0, VK_T, CMD_TAGS),
    accel(FCONTROL.0, VK_ADD, CMD_FIT_COLUMNS),
    accel(0, VK_TAB, CMD_FOCUS_NEXT),
    accel(FSHIFT.0, VK_TAB, CMD_FOCUS_PREV),
    accel(0, VK_F9, CMD_DUAL_PANE),
    accel(FSHIFT.0, VK_F5, CMD_COPY_TO_OTHER),
    accel(FSHIFT.0, VK_F7, CMD_MOVE_TO_OTHER),
    accel(FSHIFT.0, VK_F9, CMD_COMPARE),
    accel(FCONTROL.0, VK_F9, CMD_SYNC),
    accel(FCONTROL.0 | FSHIFT.0, VK_F9, CMD_DIFFERENCES_ONLY),
    accel(FALT.0, VK_F9, CMD_WIDEN_PANE),
];

pub(crate) struct App {
    hwnd: HWND,
    list: HWND,
    addr: HWND,
    strip: HWND,
    nav: HWND,
    tools: HWND,
    crumbs: HWND,
    status: HWND,
    palette: HWND,
    search: HWND,
    sidebar: HWND,
    /// The command bar under the header.
    cmdbar: HWND,
    /// The Home page, shown in the list's place on Home and Quick Access.
    home: HWND,
    /// Disk usage (`usage.rs`), shown in the list's place while the active tab shows it.
    usage: HWND,
    /// After New > ...: start renaming the item that appears in this folder (parsing name, names before).
    new_item: Option<(String, std::collections::HashSet<String>)>,
    /// When Send to > Compressed folder armed `new_item`: only a zip made since then counts, and only for a few seconds.
    new_zip: Option<std::time::SystemTime>,
    /// The item the list's label edit was opened on; its commit renames that item (and `others`, when several were selected).
    renaming: Option<list::Renaming>,
    /// One-shot authority for an explicit edit open: F2/menu/New or Tab in an already-authorized edit.
    rename_intent: Option<list::RenameIntent>,
    /// F11: the window placement and style to return to, while full screen.
    fullscreen: Option<(WINDOWPLACEMENT, isize)>,
    /// The rounded field the window paints behind the search Edit.
    search_field: RECT,
    title_rect: RECT,
    /// The pointer is over the search box (its field's edge shows it).
    search_hot: bool,
    /// Owned copy of the current folder's icon shown in the breadcrumb.
    crumb_icon: HICON,
    font: HFONT,
    theme: Theme,
    brushes: theme::Brushes,
    profile: Profile,
    tabs: Vec<Tab>,
    active: usize,
    generation: u64,
    active_menu: Option<ContextMenu>,
    session: session::Session,
    debounce: session::Debounce,
    /// Spaces the reloads that shell change notifications cause.
    change_gate: session::Debounce,
    /// A change arrived while minimized: reload once when the window is restored.
    stale: bool,
    /// TIMER_CHANGE is armed: a notification does not restart it (SetTimer would), so a folder written every few
    /// milliseconds still reloads.
    change_armed: bool,
    recent: Recent,
    /// The searches the user kept, newest first (`source::keep_search`).
    searches: Recent,
    /// The drop-down of suggestions under the address bar and the search box.
    suggest: suggest_list::Suggest,
    panes: panes::Panes,
    column_browser: column_browser::State,
    views: views::Views,
    /// The embedded Explorer view of the active tab, when it is in browser mode.
    browser: Option<fm_core::browser::EmbeddedBrowser>,
    /// Where the embedded view is (or was last told to go).
    browser_at: Option<Pidl>,
    /// Volume indexes for elevated searches, built once per drive.
    usn: source::UsnCache,
    /// The focused list's paint state: its skeleton, drop mark and faded row (`dual::PaneView`).
    view: dual::PaneView,
    /// The other pane, once dual mode was first turned on (`dual.rs`).
    dual: Option<Box<dual::Dual>>,
    /// Tags and notes (tags.txt): one per window, so both panes of dual pane show and change the same.
    tags: tags::Store,
    /// Handlers running for the window and its lists (`dual::Enter`): over one, a handler is pumping messages.
    depth: u32,
    /// Which of the skeleton's two shades is showing.
    pulse: bool,
    /// A `--new-window` window: it saves no session, placement or recents, so the first window's stay.
    secondary: bool,
    /// Windows may start this window's process again after a restart for an update (`save_session` registers it).
    restartable: bool,
    /// The clipboard's cut files (lowercased parsing names): their rows draw faded until the clipboard changes.
    cut: std::collections::HashSet<String>,
    /// Undo and redo of the file operations made here (Ctrl+Z / Ctrl+Y).
    undo: fm_core::undo::Log,
    /// Total and free bytes of This PC's drives, read by workers.
    space: places::Spaces,
}

/// How long a process whose windows are all closed waits for a shell reference nothing lets go of (`process_ref`).
const LINGER_IDLE: Duration = Duration::from_secs(60);

/// The arguments after argv[0]. `std::env::args` panics on a file name that is no valid UTF-16 (NTFS allows one).
fn command_args() -> impl Iterator<Item = String> {
    std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned())
}

fn main() -> Result<()> {
    // Before any window, so the taskbar groups them and finds the jump list (no install needed).
    let _ = fm_core::jumplist::set_process_app_id();
    theme::keep_menus_painted();
    // Before the usage and argument-error boxes, so they speak the user's language too. Reads settings.ini only (a
    // missing or unreadable file means `system`); nothing may call `tr` before this line: the first call freezes English.
    let migration = if settings::legacy_profile_pending() {
        // The legacy process has its own writer identity. Do not import while
        // its window is live, or traverse another user's data elevated.
        if fm_core::elevation::is_elevated()
            || unsafe {
                [w!("RexplorerMain"), w!("RexDesktop"), w!("RexDesktopIcons")]
                    .into_iter()
                    .any(|class| FindWindowW(class, None).is_ok())
            }
        {
            Err(settings::SettingsError::invalid_data(
                &settings::dir(),
                "close the old file manager and run Filebox once without elevation",
            ))
        } else {
            settings::migrate_legacy_profile()
        }
    } else {
        Ok(false)
    };
    fm_core::i18n::init(
        &settings::dir(),
        &Settings::load().language,
        &system_language(),
    );
    if let Err(error) = migration {
        info_box(
            &fm_core::i18n::trf("err.profile_migration", &[("error", &error)]),
            MB_ICONERROR,
        );
        return Err(windows::core::Error::from(
            windows::Win32::Foundation::E_FAIL,
        ));
    }
    // ssh.exe started this exe to ask for a password or about a host key (only its child's environment says so).
    if std::env::var_os(fm_core::sftp::ASKPASS_ENV).is_some_and(|v| v == "1") {
        std::process::exit(sftp_view::askpass());
    }
    let args = match cli::parse(command_args()) {
        Ok(a) if a.help => {
            return {
                info_box(&cli::usage(), MB_ICONINFORMATION);
                Ok(())
            };
        }
        Ok(a) => a,
        Err(e) => {
            return {
                info_box(&format!("{e}\n\n{}", cli::usage()), MB_ICONERROR);
                Ok(())
            };
        }
    };
    // Exit code of the install and register flows: 0 done, 1 failed, 2 cancelled.
    let code = |o: ui::InstallOutcome| match o {
        ui::InstallOutcome::Done => 0,
        ui::InstallOutcome::Cancelled => 2,
        ui::InstallOutcome::Failed => 1,
    };
    if args.register || args.unregister {
        std::process::exit(code(unsafe {
            ui::register_flow(None, args.unregister, true, args.quiet)
        }));
    }
    if args.install || args.uninstall {
        // Both ask first unless --quiet, which the Apps and Features entry's UninstallString passes.
        std::process::exit(code(unsafe {
            ui::install_flow(None, args.uninstall, true, args.quiet, args.check_updates)
        }));
    }
    if args.import_explorer {
        std::process::exit(
            if unsafe {
                ui::import_explorer_flow(args.profile.as_deref(), args.overwrite, args.quiet)
            } {
                0
            } else {
                1
            },
        );
    }
    // A folder window never runs elevated unless asked (see core::elevation); the registry flows above are HKCU-only.
    // The desktop icons view never stays elevated: its icons are files any program can replace.
    if (!args.elevated || args.desktop_icons)
        && fm_core::elevation::is_elevated()
        && (fm_core::elevation::relaunch_unelevated().is_ok() || args.desktop_icons)
    {
        return Ok(());
    }
    // The release's setup file is this exe under another name: a double-click opens the setup window. After the
    // step above, so "Run as administrator" neither installs nor opens anything elevated.
    if args.setup
        || (command_args().next().is_none()
            && std::env::current_exe().is_ok_and(|e| cli::is_setup_exe(&e)))
    {
        std::process::exit(code(unsafe { setup::run() }));
    }
    // A lone link or an `/idlist` line (cli::forward_of judges the raw line), after the step above so a link opens unelevated.
    let args = if args.forward {
        let _com = ComInit::sta();
        if fm_core::fallback::forward_command_line() {
            return Ok(());
        }
        // Nothing may be started from this line: each argument is a place to try, which the navigation refuses.
        cli::Args {
            paths: command_args().collect(),
            ..Default::default()
        }
    } else {
        args
    };
    // The processes below without crash recovery still leave a trace of a panic; crash::install replaces this hook.
    std::panic::set_hook(Box::new(|info| {
        crash::log(&format!("panic: {info}"));
        for line in fm_core::diag::tail(32) {
            crash::log(&format!("diag {line}"));
        }
        std::process::abort();
    }));
    if args.desktop {
        return desktop::run();
    }
    // Opt-in only: no instance claim, no crash relaunch and no session write for the icons view.
    if args.desktop_icons {
        return desktop_icons::run();
    }
    if args.recover && !crash::record_recovery(CRASH_GUARD_SECS) {
        // The second crash in a row: show the folder in Windows Explorer rather than crash again.
        let s = session::load();
        // Explorer runs a file or a link it is given: only a name the shell calls a folder goes to it, else Explorer
        // opens its own start place.
        let _com = ComInit::sta();
        let _ = match s.tabs.get(s.active).filter(|f| ShellFolder::parse(f).is_ok()) {
            Some(f) => open_in_explorer(f),
            None => fm_core::fallback::run_explorer(""),
        };
        return Ok(());
    }
    // A recovery launch must not hand off to the instance that is crashing.
    let _instance = if args.new_window {
        None
    } else {
        instance::claim()
    };
    // "Open Win+E in a new window": a launch that names no place, while a window is open, is a window of its own.
    let mut args = args;
    if _instance.is_none() && args.names_no_place() && win_e_window(args.profile.as_deref()) {
        args.new_window = true;
    }
    if _instance.is_none()
        && !args.recover
        && !args.new_window
        && let Some(h) = instance::find_main_window()
        && instance::send(h, &cli::payload(&args))
    {
        return Ok(());
    } // else UIPI dropped it: open our own window
    if !args.recover && !args.new_window {
        crash::reset_recoveries();
    }
    // The packaged context-menu commands are looked up now so the first menu has them.
    fm_core::packaged::warm();
    std::thread::spawn(|| {
        ui::background_priority();
        fm_core::install::cleanup_old();
    });
    // A crash in a separate window would otherwise reopen the first window's session.
    if !args.new_window {
        crash::install(&["--recover".to_string()]);
    }
    // Undocumented, for the smoke test: an access violation after this many ms exercises the recovery path. A
    // recovery launch inherits the variable and ignores it.
    if let Some(ms) = std::env::var("FILEBOX_CRASH_AFTER_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|_| !args.recover)
    {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(ms));
            unsafe {
                windows::Win32::System::Diagnostics::Debug::RaiseException(0xC000_0005, 0, None)
            };
        });
    }

    unsafe {
        crate::theme::enable_per_monitor_v2();
        let _com = ComInit::ole();
        // Before the first window: a copy the shell runs on a thread of its own for us holds the process (`linger`).
        let process_ref = fm_core::process_ref::hold();
        let icc = INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_LISTVIEW_CLASSES,
        };
        let _ = InitCommonControlsEx(&icc);
        // Creates the system image list here, before the workers ask it for folder icons: a worker's first
        // SHGFI_SYSICONINDEX call racing the UI thread's own first use comes back empty.
        let mut fi = SHFILEINFOW::default();
        SHGetFileInfoW(
            w!("folder"),
            FILE_ATTRIBUTE_DIRECTORY,
            Some(&mut fi),
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_USEFILEATTRIBUTES | SHGFI_SYSICONINDEX | SHGFI_SMALLICON,
        );

        let dir = settings::dir();
        // Before ensure_files, which would stamp a format line into a text it cannot read.
        let damaged = Settings::keep_damaged(&dir);
        Settings::ensure_files(&dir);
        let mut settings = Settings::load();
        if let Some(p) = &args.profile {
            settings.active = p.clone();
        }
        let profile = settings.active_profile().clone();
        folder_options::sync(&profile);
        home::load_hidden(dir.join("home_hidden.txt"));
        let base = settings
            .theme(settings::resolve_theme_name(
                &profile.theme,
                fm_core::import_explorer::apps_use_dark(),
            ))
            .clone();
        // The starter PNGs never take contrast colors.
        views::ensure_starter_theme(&base);
        let theme = theme::effective_theme(&base, theme::high_contrast_on(), theme::sys_color);
        let brushes = theme::Brushes::new(&theme);
        let session = startup_session(&profile, args.profile.is_some());
        let native_view = views::View::parse(&profile.view);

        let hinst: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = w!("FileboxMain");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hIcon: LoadIconW(Some(hinst), PCWSTR(std::ptr::without_provenance(1)))
                .unwrap_or_default(),
            hbrBackground: brushes.background,
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassW(&wc);

        // Own the App in the STA. HWNDs and their subclasses borrow its
        // stable allocation only until all windows have been destroyed.
        let accel_table = CreateAcceleratorTableW(&accels(&settings.keys))?;
        let mut app_owner = Box::new(App {
            hwnd: HWND::default(),
            list: HWND::default(),
            addr: HWND::default(),
            strip: HWND::default(),
            nav: HWND::default(),
            tools: HWND::default(),
            crumbs: HWND::default(),
            status: HWND::default(),
            palette: HWND::default(),
            search: HWND::default(),
            sidebar: HWND::default(),
            cmdbar: HWND::default(),
            home: HWND::default(),
            usage: HWND::default(),
            new_item: None,
            new_zip: None,
            renaming: None,
            rename_intent: None,
            fullscreen: None,
            search_field: RECT::default(),
            title_rect: RECT::default(),
            search_hot: false,
            crumb_icon: HICON::default(),
            font: HFONT::default(),
            theme,
            brushes,
            profile,
            tabs: Vec::new(),
            active: 0,
            generation: 0,
            active_menu: None,
            views: views::Views::new(native_view),
            session,
            debounce: session::Debounce::new(Duration::from_secs(2)),
            change_gate: session::Debounce::new(Duration::from_secs(1)),
            stale: false,
            change_armed: false,
            recent: Recent::load(dir.join("recent.txt")),
            searches: source::load_searches(dir.join("searches.txt")),
            suggest: Default::default(),
            panes: panes::Panes::default(),
            column_browser: Default::default(),
            browser: None,
            browser_at: None,
            usn: Default::default(),
            view: Default::default(),
            dual: None,
            tags: tags::Store::default(),
            depth: 0,
            pulse: false,
            secondary: args.new_window,
            // Never `--elevated`, nor a test run's scratch registry (the smoke script's, cargo test's): neither may come back.
            restartable: !args.elevated && std::env::var_os("FILEBOX_REG_BASE").is_none(),
            cut: Default::default(),
            undo: Default::default(),
            space: Default::default(),
        });
        let app = std::ptr::from_mut(app_owner.as_mut());
        let hwnd = CreateWindowExW(
            rtl::layout(),
            class,
            fm_core::PRODUCT_NAME_W,
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1000,
            700,
            None,
            None,
            Some(hinst),
            Some(app as *const c_void),
        )
        .inspect_err(|_| {
            jobs::begin_close();
            let _ = DestroyAcceleratorTable(accel_table);
        })?;
        let _ = fm_core::jumplist::set_window_app_id(hwnd, false);
        // Unmarked, later launches and Win+E still go to the first window; the system cascades this one.
        if !args.new_window {
            instance::mark(hwnd);
        }
        if args.new_window || !restore_placement(hwnd) {
            let _ = ShowWindow(hwnd, SW_SHOWDEFAULT);
        }

        // Before the first tab, which names the entry's first place.
        shellwin::start(hwnd);
        {
            let _enter = dual::Enter::new(app);
            open_startup_tabs(app, &args);
            let _quiet = visits::suppress();
            dual::start(app);
        }
        visits::start_tracking();
        if args.recover && crash::has_dumps() {
            let q = HSTRING::from(fm_core::i18n::tr("dlg.crash.saved"));
            if MessageBoxW(
                Some(hwnd),
                PCWSTR(q.as_ptr()),
                fm_core::PRODUCT_NAME_W,
                MB_YESNO | MB_ICONINFORMATION | rtl::message_box(),
            ) == IDYES
            {
                nav::new_tab(
                    app,
                    nav::Target::Name(crash::crash_dir().to_string_lossy().into_owned()),
                    true,
                    None,
                );
            }
        }
        if damaged {
            message(hwnd, fm_core::i18n::tr("err.settings_damaged"));
        }
        watchdog::spawn(hwnd);
        if (*app).profile.check_updates {
            check_updates(hwnd);
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            // Accelerators only for keys aimed at our own controls; the ListView's label editor, the palette and the
            // search box's Enter / Escape keep their keys. Key messages go to the focus window, so their target
            // is the focus (and a key posted to one control is not taken for another).
            let focus = msg.hwnd;
            // An open suggestion list takes the box's arrows, Tab and the first Esc; it sets the text Enter then reads.
            if suggest_list::pre_translate(app, &msg) {
                continue;
            }
            // Esc gives up a load that can be stopped from wherever the keyboard is in the window's own bars and panes,
            // before one of them takes it to move the focus. A menu, a list or an in-place edit open over them is
            // another window, and keeps its Esc.
            let bars = [
                (*app).list,
                (*app).sidebar,
                (*app).crumbs,
                (*app).strip,
                (*app).nav,
                (*app).search,
                (*app).addr,
            ];
            let in_tree = (*app)
                .panes
                .tree
                .as_ref()
                .is_some_and(|t| focus == t.hwnd() || IsChild(t.hwnd(), focus).as_bool());
            if msg.message == WM_KEYDOWN
                && msg.wParam.0 == VK_ESCAPE.0 as usize
                && (bars.contains(&focus) || in_tree)
                && nav::stop_loading(app)
            {
                continue;
            }
            let addr = focus == (*app).addr;
            // Enter on a Home filter pill picks the pill, not the entry selected before.
            let home = focus == (*app).home
                && !(msg.message == WM_KEYDOWN
                    && msg.wParam.0 == VK_RETURN.0 as usize
                    && home::on_pill(focus));
            let ours = focus == (*app).list
                || dual::other_list(app) == Some(focus)
                || home
                || addr
                || focus == (*app).usage
                || focus == hwnd
                || pane_accel(app, &msg, focus);
            // Timed too: an accelerator sends its WM_COMMAND from inside TranslateAcceleratorW, not through dispatch.
            if ours && watchdog::timed(&msg, || TranslateAcceleratorW(hwnd, accel_table, &msg)) != 0
            {
                continue;
            }
            let _ = TranslateMessage(&msg);
            // comctl32 chains label edits on Tab/Shift+Tab. Only a key in
            // the active, explicitly opened edit may authorize its successor.
            let chained = list::arm_rename_chain(app, &msg);
            watchdog::timed(&msg, || DispatchMessageW(&msg));
            if chained {
                (*app).rename_intent = None;
            }
        }
        // Keep COM initialized and pump its STA until accepted jobs reach a safe
        // terminal state and real shell copies finish. A leaked reference with
        // no window still has the existing finite idle allowance.
        // Normally WM_DESTROY posted WM_QUIT and DestroyWindow returned
        // through the outer dispatch. On an unexpected pump exit, close the
        // HWND before freeing its borrowed App pointer.
        if IsWindow(Some(hwnd)).as_bool()
            && let Err(error) = DestroyWindow(hwnd)
        {
            jobs::begin_close();
            let _ = DestroyAcceleratorTable(accel_table);
            // Do not free storage a live WndProc can still reference.
            std::mem::forget(app_owner);
            return Err(error);
        }
        jobs::begin_close();
        let _ = DestroyAcceleratorTable(accel_table);
        // Revoke/drop the test-hook COM target refs before their App owner.
        list::release_drop_targets();
        preview_pane::retire_cache();
        list::invalidate_derived_fonts();
        if !app_owner.font.is_invalid() {
            let _ = DeleteObject(app_owner.font.into());
        }
        if !app_owner.crumb_icon.is_invalid() {
            let _ = DestroyIcon(app_owner.crumb_icon);
        }
        // No child HWND remains. Jobs carry owned request data, and late
        // drag/drop callbacks reject a retired owner. Release the tabs, COM
        // interfaces, inactive metadata and cache Arc before shell drain;
        // the STA stays initialized for accepted shell/app operations.
        drop(app_owner);
        drop(_instance);
        let began = Instant::now();
        let mut last_report = began;
        let mut remote_aborted = false;
        let report = fm_core::process_ref::linger(process_ref, LINGER_IDLE, || {
            if !remote_aborted
                && (jobs::count(jobs::Kind::Sftp) == 0 || began.elapsed() >= Duration::from_secs(3))
            {
                sftp_view::abort_sessions();
                remote_aborted = true;
            }
            if last_report.elapsed() >= Duration::from_secs(5) {
                crash::log(&format!(
                    "exit: draining {} shell_refs={}",
                    jobs::summary(),
                    fm_core::process_ref::others()
                ));
                last_report = Instant::now();
            }
            jobs::active()
        });
        if !remote_aborted {
            sftp_view::abort_sessions();
        }
        // Clipboard/drag/drop copies can still need these files during
        // the drain. Cleanup before it would race real shell work.
        sftp_view::cleanup_fetched();
        archive_view::cleanup_dir(&archive_view::session_dir());
        fm_core::archive::forget_passwords();
        if report.elapsed >= Duration::from_secs(1) || report.shell_refs_remaining != 0 {
            crash::log(&format!(
                "exit: drain finished in {} ms; idle_shell_refs={}",
                report.elapsed.as_millis(),
                report.shell_refs_remaining
            ));
        }
    }
    // Last, after safe operation drain and COM teardown: until then a crash keeps its record.
    crash::finish();
    Ok(())
}

/// The opt-in update check, on a worker: it posts WM_UPDATE_FOUND only when a newer release is out.
fn check_updates(hwnd: HWND) {
    if !fm_core::update::FILEBOX_UPDATES_ENABLED {
        return;
    }
    let hwnd = hwnd.0 as isize;
    std::thread::spawn(move || {
        ui::background_priority();
        if let Some(v) = fm_core::update::check(&settings::dir(), env!("CARGO_PKG_VERSION")) {
            let installed = fm_core::install::runs_installed(&fm_core::install::default_dir());
            let _ = UPDATE_FOUND.post(hwnd, WM_UPDATE_FOUND, (v, installed));
        }
    });
}

/// "Update now", on a worker: downloads, checks and installs the release found; WM_UPDATE_DONE brings the result.
unsafe fn update_now(app: *mut App) {
    if !fm_core::update::FILEBOX_UPDATES_ENABLED {
        return;
    }
    use fm_core::{install, update};
    let Some(v) = UPDATE.get().cloned() else {
        return;
    };
    // Installed another way since the check (a window open for days): never an older version over a newer one.
    if install::installed_version(&install::reg_base()).and_then(|have| update::is_newer(&v, &have))
        == Some(false)
    {
        set_notice(Notice::Installed);
        ui::update_status(app);
        return;
    }
    let q = HSTRING::from(fm_core::i18n::trf("dlg.update.confirm", &[("version", &v)]));
    let style = MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION | rtl::message_box();
    if MessageBoxW(
        Some((*app).hwnd),
        PCWSTR(q.as_ptr()),
        fm_core::PRODUCT_NAME_W,
        style,
    ) != IDYES
    {
        return;
    }
    set_notice(Notice::Installing);
    ui::update_status(app);
    let hwnd = (*app).hwnd.0 as isize;
    std::thread::spawn(move || {
        let r = fm_core::update::install_release(&v, fm_core::update::download);
        let _ = UPDATE_DONE.post(hwnd, WM_UPDATE_DONE, r);
    });
}

unsafe fn open_release_page(hwnd: HWND) {
    // Defense in depth: while Filebox updates are paused, no path opens the upstream release page,
    // whatever notice state or message brought the caller here.
    if !fm_core::update::FILEBOX_UPDATES_ENABLED {
        return;
    }
    let page = HSTRING::from(fm_core::update::RELEASE_PAGE);
    ShellExecuteW(
        Some(hwnd),
        w!("open"),
        &page,
        PCWSTR::null(),
        PCWSTR::null(),
        SW_SHOWNORMAL,
    );
}

/// Rebuilds the taskbar jump list on a worker: Quick Access's frequent folders and `recent`. A call made while one
/// runs leaves its list for that worker, so a burst of navigations rebuilds it once or twice, not once each.
fn refresh_jump_list(recent: Vec<String>) {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};
    static NEXT: Mutex<Option<Vec<String>>> = Mutex::new(None);
    static BUSY: AtomicBool = AtomicBool::new(false);
    let next = || NEXT.lock().unwrap_or_else(|e| e.into_inner()).take();
    *NEXT.lock().unwrap_or_else(|e| e.into_inner()) = Some(recent);
    if BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    std::thread::spawn(move || {
        ui::background_priority();
        let _com = ComInit::sta();
        let exe = std::env::current_exe().unwrap_or_default();
        let tr = |k: &'static str| fm_core::i18n::tr(k).to_string();
        let labels = fm_core::jumplist::Labels {
            frequent: tr("menu.jump.frequent"),
            recent: tr("menu.jump.recent"),
            new_window: tr("menu.jump.new_window"),
        };
        loop {
            while let Some(recent) = next() {
                if let Err(e) =
                    fm_core::jumplist::update(&exe, &panes::frequent_folders(), &recent, &labels)
                {
                    crash::log(&format!("jump list: {e}"));
                }
            }
            BUSY.store(false, Ordering::Release);
            // A call between the last take and the store saw BUSY and left its list: take the work back for it.
            if NEXT.lock().unwrap_or_else(|e| e.into_inner()).is_none()
                || BUSY.swap(true, Ordering::AcqRel)
            {
                break;
            }
        }
    });
}

/// Pane and view state: the saved session, or the profile on a first run or an explicit --profile.
fn startup_session(profile: &Profile, explicit_profile: bool) -> session::Session {
    let mut s = session::load();
    if explicit_profile || !session::path().exists() {
        s.view = profile.view.clone();
        s.show_tree = profile.show_tree;
        s.show_preview = profile.show_preview;
        s.tree_width = profile.tree_width;
        s.preview_width = profile.preview_width;
    }
    s.show_details &= !s.show_preview;
    // 0 is Auto (solver-decided); only an explicit drag width is clamped.
    if s.tree_width != 0 {
        s.tree_width = panes::clamp_width(s.tree_width);
    }
    if s.preview_width != 0 {
        s.preview_width = panes::clamp_width(s.preview_width);
    }
    s
}

/// The tree, the embedded browser and the search box keep Enter and Escape; every other shortcut works while
/// they have the focus.
unsafe fn pane_accel(app: *mut App, msg: &MSG, focus: HWND) -> bool {
    if !matches!(msg.message, WM_KEYDOWN | WM_SYSKEYDOWN)
        || matches!(VIRTUAL_KEY(msg.wParam.0 as u16), VK_RETURN | VK_ESCAPE)
    {
        return false;
    }
    let inside = |h: HWND| focus == h || IsChild(h, focus).as_bool();
    // The embedded Explorer view keeps Ctrl+Z / Ctrl+Y for its own undo.
    let undo_key = GetKeyState(VK_CONTROL.0 as i32) < 0
        && matches!(VIRTUAL_KEY(msg.wParam.0 as u16), VK_Z | VK_Y);
    let panes = (*app).panes.tree.as_ref().is_some_and(|t| inside(t.hwnd()))
        || (!undo_key && source::browser_hwnd(app).is_some_and(inside));
    let bars = [(*app).nav, (*app).tools, (*app).cmdbar].contains(&focus);
    // The preview's text, reached by a click, is no trap: Tab and F6 leave it. Its other keys stay its own.
    let leaves_preview =
        matches!(VIRTUAL_KEY(msg.wParam.0 as u16), VK_TAB | VK_F6) && inside((*app).panes.preview);
    bars || leaves_preview
        || focus == (*app).search
        || focus == (*app).sidebar
        || focus == (*app).strip
        || focus == (*app).crumbs
        || (panes && !edit_keeps_tab(msg))
}

/// Tab in an Edit (a rename in the tree or the embedded view) is the Edit's: it commits and edits the next item.
unsafe fn edit_keeps_tab(msg: &MSG) -> bool {
    let mut class = [0u16; 16];
    let n = GetClassNameW(msg.hwnd, &mut class).max(0) as usize;
    VIRTUAL_KEY(msg.wParam.0 as u16) == VK_TAB
        && String::from_utf16_lossy(&class[..n]).eq_ignore_ascii_case("Edit")
}

fn accels(overrides: &[(String, String)]) -> Vec<ACCEL> {
    let digits = [VK_1, VK_2, VK_3, VK_4, VK_5, VK_6, VK_7, VK_8, VK_9];
    keys::apply(&ACCELS, overrides)
        .into_iter()
        .chain(
            digits
                .iter()
                .enumerate()
                .map(|(i, &k)| accel(FCONTROL.0, k, CMD_TAB1 + i as u16)),
        )
        .collect()
}

/// The "Open Win+E in a new window" option of the profile the launch uses.
fn win_e_window(profile: Option<&str>) -> bool {
    let mut settings = Settings::load();
    if let Some(p) = profile {
        settings.active = p.to_string();
    }
    settings.active_profile().win_e_window
}

/// The session's tabs on --recover, or on a plain launch with restore_tabs; otherwise the command-line
/// folders; else the profile's start.
unsafe fn open_startup_tabs(app: *mut App, args: &cli::Args) {
    let mut saved = std::mem::take(&mut (*app).session.tabs);
    if args.recover {
        saved = nav::skip_crashed(saved);
    }
    let names = !args.paths.is_empty() || args.select.is_some();
    if session::restores(
        args.recover || args.restart,
        (*app).profile.restore_tabs,
        args.new_window,
        names,
    ) && !saved.is_empty()
    {
        let active = (*app).session.active;
        let split = (*app).session.split;
        let (saved, routes) = crate::tab_reuse::restore_plan(saved);
        let actual = saved
            .into_iter()
            .map(|name| nav::open_tab(app, nav::Target::Name(name), false, None))
            .collect::<Vec<_>>();
        let resolve = |i: usize| routes.get(i).and_then(|&j| actual.get(j)).copied();
        let active = resolve(active).unwrap_or(0);
        (*app).session.split = split.and_then(resolve).filter(|&t| t != active);
        nav::switch_tab(app, active);
        return nav::apply_search(app, args);
    }
    // The saved tabs are not reopened: dual pane still comes back (`dual::start`) on the tabs opened now, except in a
    // window opened beside the main one.
    (*app).session.split = (*app).session.split.filter(|_| !args.new_window).map(|_| usize::MAX);
    // Explicit arguments represent a user opening a path; passive session
    // restore and default startup above/below are not visit events.
    if names {
        visits::start_tracking();
    }
    if !nav::open_args(app, args) {
        nav::new_tab(
            app,
            nav::Target::Name((*app).profile.start.clone()),
            true,
            None,
        );
    }
    nav::apply_search(app, args);
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // A window move or resize, a menu and a dialog box each run a message loop inside the message that began them.
    if matches!(msg, WM_ENTERSIZEMOVE | WM_ENTERMENULOOP | WM_ENTERIDLE) {
        watchdog::modal();
    }
    if msg == WM_GETMINMAXINFO {
        let mmi = &mut *(lparam.0 as *mut MINMAXINFO);
        let dpi = GetDpiForWindow(hwnd) as i32;
        mmi.ptMinTrackSize = POINT {
            x: 640 * dpi / 96,
            y: 400 * dpi / 96,
        };
        return LRESULT(0);
    }
    if msg == WM_CREATE {
        let cs = &*(lparam.0 as *const CREATESTRUCTW);
        let app = cs.lpCreateParams as *mut App;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, app as isize);
        (*app).hwnd = hwnd;
        if let Err(e) = ui::create_children(app) {
            message(hwnd, &fm_core::i18n::trf("err.controls", &[("error", &e)]));
            return LRESULT(-1);
        }
        return LRESULT(0);
    }
    let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
    if app.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let _enter = dual::Enter::new(app);
    // The funnel is lent to the other pane (`dual::lend`): nothing the user or a worker sends may act on it meanwhile.
    if dual::lent(app) {
        match msg {
            WM_TIMER => {
                SetTimer(Some(hwnd), wparam.0, 50, None);
                return LRESULT(0);
            }
            WM_SIZE => {
                SetTimer(Some(hwnd), TIMER_RELAYOUT, 50, None);
                return LRESULT(0);
            }
            WM_SETFOCUS | WM_APPCOMMAND | WM_COPYDATA | WM_LBUTTONDOWN | WM_LBUTTONDBLCLK
            | WM_CONTEXTMENU => {
                return LRESULT(0);
            }
            WM_NOTIFY if !fm_core::access::own_send(hwnd, WM_NOTIFY, lparam) => {}
            WM_NOTIFY => return LRESULT(0),
            m if (WM_APP..0xC000).contains(&m)
                && ![
                    WM_SHELL_CHANGE,
                    WM_SHELL_GONE,
                    views::WM_THUMB_DONE,
                    row_icons::WM_ROW_ICON,
                    watchdog::WM_HEARTBEAT,
                ]
                .contains(&m) =>
            {
                dual::defer(app, msg, wparam, lparam);
                return LRESULT(0);
            }
            _ => {}
        }
    }
    match msg {
        WM_MOVE => suggest_list::close(app),
        WM_SIZE => {
            suggest_list::close(app);
            ui::layout(app);
            if wparam.0 as u32 != SIZE_MINIMIZED && std::mem::take(&mut (*app).stale) {
                arm_change(app, 1);
            }
        }
        WM_PAINT => ui::paint(app),
        WM_ACTIVATE => {
            // Pins change in Explorer: activation re-reads the sidebar if it is over 5 s old, else it polls every 30 s
            // while the window is active (drives are announced by WM_DEVICECHANGE).
            if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE {
                suggest_list::close(app);
            } else {
                // Reactivation repaints the sidebar: an erase that landed
                // while the window was in the background must not leave
                // the band blank until the next hover or refresh.
                let _ = InvalidateRect(Some((*app).sidebar), None, false);
                SetTimer(
                    Some(hwnd),
                    TIMER_SIDEBAR,
                    if panes::sidebar_stale(app) { 1 } else { 30_000 },
                    None,
                );
                // Another window may have tagged something meanwhile.
                tags::fresh(app);
            }
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        WM_DEVICECHANGE => {
            // DBT_DEVICEARRIVAL / DBT_DEVICEREMOVECOMPLETE: drives come and go without polling.
            if matches!(wparam.0, 0x8000 | 0x8004) {
                panes::sidebar_changed(app);
            }
            // A drive removed: every tab reloads as on a change (now, or when shown), and one whose folder went with
            // it goes to This PC (nav::gone_to).
            if wparam.0 == 0x8004 && nav::mark_changed(app, &[]) && !(*app).change_armed {
                arm_change(app, 150);
            }
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        WM_SETFOCUS => {
            let _ = SetFocus(Some(
                source::browser_hwnd(app).unwrap_or_else(|| ui::view_hwnd(app)),
            ));
        }
        WM_CLIPBOARDUPDATE => {
            commands::update_paste(app);
            list::refresh_cut(app);
        }
        WM_NOTIFY => return on_notify(app, lparam),
        WM_COMMAND => {
            let (id, code) = (wparam.0 & 0xFFFF, (wparam.0 >> 16) & 0xFFFF);
            if id == ID_ADDR {
                if code == EN_KILLFOCUS as usize || code == EN_SETFOCUS as usize {
                    breadcrumb::set_edit_focus((*app).crumbs, code == EN_SETFOCUS as usize);
                }
                if code == EN_KILLFOCUS as usize {
                    ui::hide_edit(app);
                }
            } else if id == ID_SEARCH {
                // The field's focus edge and the prompt (shown only while the box is empty and unfocused).
                if code == EN_SETFOCUS as usize || code == EN_KILLFOCUS as usize {
                    let _ =
                        InvalidateRect(Some(hwnd), Some(&(*app).search_field as *const RECT), true);
                    let _ = InvalidateRect(Some((*app).search), None, true);
                }
                if code == EN_CHANGE as usize {
                    SetTimer(
                        Some(hwnd),
                        TIMER_SEARCH,
                        (*app).profile.search_delay_ms,
                        None,
                    );
                }
            } else if id == ID_STATUS {
                // A click on the status bar's right text, where the update notice is.
                if UPDATE.get().is_some() {
                    on_command(app, CMD_UPDATE);
                }
            } else if code == 0
                && lparam.0 != 0
                && lparam.0 == (*app).status.0 as isize
                && matches!(id as u16, CMD_SORT | CMD_VIEW_MENU)
            {
                if let Some(point) = statusbar::menu_anchor((*app).status, id as u16) {
                    on_command_at(app, id as u16, Some(point));
                }
            } else if is_command(
                code,
                (lparam.0 != 0).then(|| GetDlgCtrlID(HWND(lparam.0 as *mut c_void)) as usize),
            ) {
                on_command(app, id as u16);
            }
        }
        WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC => {
            return LRESULT(
                theme::ctl_color(HDC(wparam.0 as *mut c_void), &(*app).theme, &(*app).brushes).0
                    as isize,
            );
        }
        WM_COPYDATA => {
            // A sender on another protocol version gets 0 and opens its own window.
            if let Some(args) = instance::receive(lparam).and_then(|text| cli::parse_payload(&text))
            {
                // A launch without folders (Win+E, the taskbar icon once installed) opens a tab at the start place.
                if !nav::open_args(app, &args) && args.search.is_none() {
                    nav::new_tab(
                        app,
                        nav::Target::Name((*app).profile.start.clone()),
                        true,
                        None,
                    );
                }
                nav::apply_search(app, &args);
                if IsIconic(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                }
                let _ = SetForegroundWindow(hwnd);
                return LRESULT(1);
            }
            return LRESULT(0);
        }
        WM_APPCOMMAND => {
            // APPCOMMAND_BROWSER_BACKWARD = 1, APPCOMMAND_BROWSER_FORWARD = 2 (mouse side buttons).
            match (lparam.0 as u32 >> 16) & !0xF000 {
                1 => nav::go_back(app),
                2 => nav::go_forward(app),
                _ => return DefWindowProcW(hwnd, msg, wparam, lparam),
            }
            return LRESULT(1);
        }
        WM_SETTINGCHANGE | WM_SYSCOLORCHANGE | WM_THEMECHANGED => {
            let setting = (msg == WM_SETTINGCHANGE && lparam.0 != 0)
                .then(|| PCWSTR(lparam.0 as *const u16).to_string().ok())
                .flatten();
            // Update the shared value before any theme/font/layout work.
            // Compare with this window's own applied scale, not the last reader.
            if msg == WM_SETTINGCHANGE {
                theme::refresh_text_scale();
            }
            let scale = theme::window_scale(GetDpiForWindow(hwnd));
            let text_changed = (*app).panes.applied_metrics.needs(scale);
            if theme::is_color_change(msg, wparam.0, setting.as_deref()) {
                suggest_list::close(app);
                ui::refresh_theme(app);
            }
            if text_changed {
                if (*app).panes.applied_metrics.needs(scale) {
                    ui::rescale(app);
                }
                // Windows can subsequently apply an asynchronous frame resize.
                SetTimer(Some(hwnd), TIMER_RELAYOUT, 250, None);
            }
            if msg == WM_SYSCOLORCHANGE {
                // Common controls cache system colors; they only refresh on this message.
                unsafe extern "system" fn forward(child: HWND, _: LPARAM) -> windows::core::BOOL {
                    unsafe { SendMessageW(child, WM_SYSCOLORCHANGE, None, None) };
                    windows::core::BOOL(1)
                }
                let _ = EnumChildWindows(Some(hwnd), Some(forward), LPARAM(0));
            }
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        WM_SYSCOMMAND
            if ui::is_bare_menu_key(wparam.0, lparam.0, GetKeyState(VK_SHIFT.0 as i32) < 0) =>
        {
            ui::focus_command_bar(app)
        }
        WM_CONTEXTMENU if HWND(wparam.0 as *mut c_void) == (*app).nav => {
            nav::on_nav_context(app, lparam)
        }
        // Worker results: each message stands for one payload in a mailbox; the message itself carries none.
        WM_ENUM_DONE => {
            // A canonical collision can close a tab or switch panes.
            // Keep the mailbox payload until the outer dual handler returns.
            if (*app).depth > 1 && dual::on(app).is_some() {
                dual::defer(app, msg, wparam, lparam);
                return LRESULT(0);
            }
            if let Some(d) = nav::ENUM_DONE.take(hwnd)
                && !jobs::closing()
            {
                nav::on_enum_done(app, d);
            }
        }
        places::WM_PC_SPACE => {
            if let Some(r) = places::SPACE.take(hwnd) {
                places::on_space(app, r);
            }
        }
        places::WM_DEVICES => places::on_devices(app),
        WM_CRUMB_ITEMS => {
            if let Some(c) = ui::CRUMB_ITEMS.take(hwnd) {
                ui::on_crumb_items(app, c);
            }
        }
        nav::WM_TAB_RETURN => {
            // The other window did not take the tab: it opens here again.
            for name in nav::take_returned() {
                let _ = MessageBeep(MB_OK);
                nav::new_tab(app, nav::Target::Name(name), true, None);
            }
        }
        shellwin::WM_SHOW_ITEM => {
            if let Some(p) = shellwin::SHOW_ITEM.take(hwnd) {
                shellwin::on_show_item(app, p);
            }
        }
        WM_UPDATE_FOUND => {
            // Drained either way; while updates are paused a found notice is never acted on.
            if let Some((v, installed)) = UPDATE_FOUND.take(hwnd)
                && fm_core::update::FILEBOX_UPDATES_ENABLED
            {
                // Elevated (--elevated), the installer would run elevated from a folder this user can write unelevated.
                if UPDATE.set(v).is_ok() && installed && !fm_core::elevation::is_elevated() {
                    set_notice(Notice::Install);
                }
                ui::update_status(app);
            }
        }
        WM_UPDATE_DONE => {
            if let Some(r) = UPDATE_DONE.take(hwnd) {
                use fm_core::update::Failure;
                set_notice(match r {
                    Ok(()) => Notice::Installed,
                    // A release without a bare exe (up to 1.1.0): its page, as the notice did before Update now.
                    Err(Failure::NotPublished) => {
                        open_release_page(hwnd);
                        Notice::Page
                    }
                    Err(Failure::Download) => Notice::Failed("status.update.fail_download"),
                    Err(Failure::Verify) => Notice::Failed("status.update.fail_verify"),
                    Err(Failure::Install) => Notice::Failed("status.update.fail_install"),
                });
                ui::update_status(app);
            }
        }
        source::WM_SEARCH_BATCH => {
            if let Some(b) = source::SEARCH_BATCH.take(hwnd) {
                source::on_search_batch(app, b);
            }
        }
        dups::WM_DUPS => {
            if let Some(r) = dups::DUPS.take(hwnd) {
                dups::on_report(app, r);
            }
        }
        source::WM_BROWSER_NAV => {
            if let Some(p) = source::BROWSER_NAV.take(hwnd) {
                source::on_browser_nav(app, p);
            }
        }
        source::WM_WORKER_ERROR => {
            if let Some(e) = source::WORKER_ERROR.take(hwnd)
                && !jobs::closing()
            {
                message(hwnd, &e);
            }
        }
        dual::WM_SYNC_DONE => {
            if let Some(d) = dual::SYNC_DONE.take(hwnd)
                && !jobs::closing()
            {
                dual::on_sync_done(app, d);
            }
        }
        sftp_view::WM_SFTP_COPIED => {
            if let Some(paths) = sftp_view::COPIED.take(hwnd)
                && !jobs::closing()
            {
                sftp_view::on_copied(hwnd, paths);
            }
        }
        sftp_view::WM_SFTP_CHANGED => {
            if let Some(url) = sftp_view::CHANGED.take(hwnd)
                && !jobs::closing()
                && sftp_view::mark_changed(app, &url)
                && !(*app).change_armed
            {
                arm_change(app, 1);
            }
        }
        compare_view::WM_COMPARE_DONE => {
            if let Some(d) = compare_view::DONE.take(hwnd) {
                compare_view::on_done(app, d);
            }
        }
        compare_view::WM_COMPARE_CHECK => compare_view::on_check(app, wparam.0),
        source::WM_ARCHIVE_PASSWORD => {
            if let Some(a) = source::ARCHIVE_PASSWORD.take(hwnd)
                && !jobs::closing()
            {
                source::on_archive_password(app, a);
            }
        }
        panes::WM_SIDEBAR_ROWS => {
            if let Some(r) = panes::SIDEBAR_ROWS.take(hwnd) {
                panes::on_sidebar_rows(app, r);
            }
        }
        panes::WM_SIDEBAR_STALE => panes::refresh_sidebar(app),
        panes::WM_TREE_SELECT => {
            if let Some(p) = panes::TREE_SELECT.take(hwnd) {
                panes::on_tree_select(app, p);
            }
        }
        panes::WM_QUICK_ACCESS_DONE => {
            if wparam.0 == 1 {
                panes::sidebar_changed(app);
            } else {
                let _ = MessageBeep(MB_OK);
            }
        }
        views::WM_THUMB_DONE => views::on_thumb_done(app),
        row_icons::WM_ROW_ICON => source::on_row_icon(app),
        panes::WM_REMOTE_COPY => panes::on_remote_copy(app),
        own_cols::WM_OWN_VALUE => own_cols::on_value(app),
        verify::WM_VERIFY => verify::on_report(app),
        views::WM_ICONS_EXPORTED => views::on_icons_exported(app),
        watchdog::WM_HEARTBEAT => watchdog::beat(),
        WM_SETCURSOR => {
            if HWND(wparam.0 as *mut c_void) == hwnd
                && (lparam.0 & 0xFFFF) as u32 == HTCLIENT
                && panes::on_set_cursor(app)
            {
                return LRESULT(1);
            }
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        WM_LBUTTONDOWN => panes::on_button_down(app, lparam),
        WM_LBUTTONDBLCLK => panes::on_button_double_click(app, lparam),
        WM_MOUSEMOVE => panes::on_mouse_move(app, lparam),
        WM_LBUTTONUP | WM_CAPTURECHANGED => panes::end_drag(app),
        WM_SHELL_CHANGE => {
            // A change in a tab we are not showing only marks that tab; it reloads when shown.
            let (event, items) = ChangeWatch::acknowledge_event(wparam, lparam);
            tags::on_change(app, event, &items);
            views::forget_changed(app, &items);
            if nav::mark_changed(app, &items) {
                if IsIconic(hwnd).as_bool() {
                    (*app).stale = true;
                } else if !(*app).change_armed {
                    arm_change(app, 150);
                }
            }
        }
        WM_SHELL_GONE => {
            // Only the tabs on the removed folder: the rest of its parent's changes are not theirs.
            let (event, items) = ChangeWatch::acknowledge_event(wparam, lparam);
            tags::on_change(app, event, &items);
            if nav::mark_gone(app, &items) && !(*app).change_armed {
                arm_change(app, 150);
            }
        }
        column_browser::WM_ACTION => column_browser::on_action(app),
        column_browser::WM_SCAN_DONE => column_browser::on_scan_done(app),
        WM_TIMER => {
            let _ = KillTimer(Some(hwnd), wparam.0);
            if wparam.0 == TIMER_CHANGE {
                (*app).change_armed = false;
            }
            match wparam.0 {
                column_browser::TIMER => column_browser::on_timer(app),
                column_browser::SCAN_TIMER => column_browser::on_scan_timer(app),
                column_layout::TIMER => column_layout::on_timer(app),
                tags::TIMER_COLORS => tags::on_color_timer(app),
                TIMER_REFRESH => nav::refresh(app),
                TIMER_CHANGE => {
                    // The other pane's folder too: a change there (a copy into it) shows without a tab switch.
                    let tabs = &(*app).tabs;
                    let other =
                        dual::other_tab(app).filter(|&t| tabs.get(t).is_some_and(|t| t.dirty));
                    change_reload(app, true);
                    if other.is_some() {
                        dual::lend(app, |app| change_reload(app, false));
                    }
                }
                TIMER_STATUS => ui::update_status(app),
                TIMER_SESSION => nav::save_session(app),
                TIMER_COLUMNS => nav::remember_layout(app),
                TIMER_PREVIEW => panes::update_preview(app),
                TIMER_HOVER if GetForegroundWindow() == hwnd => panes::prefetch_hovered(app),
                TIMER_TREE => {
                    panes::ensure_tree(app);
                    ui::layout(app);
                }
                TIMER_TREE_SYNC => panes::sync_tree(app),
                TIMER_SKELETON => {
                    nav::on_skeleton_timer(app);
                    dual::lend(app, |app| nav::on_skeleton_timer(app));
                }
                TIMER_PULSE => {
                    nav::on_pulse_timer(app);
                    dual::lend(app, |app| nav::on_pulse_timer(app));
                }
                TIMER_SEARCH => source::on_search_timer(app),
                TIMER_USN_TRIM => {
                    if !jobs::closing() {
                        // Read the Arc count first: a queued/active search may
                        // publish an index between a prune and its completion.
                        let pending = std::sync::Arc::strong_count(&(*app).usn) > 1;
                        if (*app).usn.prune_expired() || pending {
                            SetTimer(
                                Some(hwnd),
                                TIMER_USN_TRIM,
                                fm_core::usn::CACHE_IDLE_MS,
                                None,
                            );
                        }
                    }
                }
                TIMER_RELAYOUT => ui::layout(app),
                TIMER_SIDEBAR if GetActiveWindow() == hwnd => {
                    if IsWindowVisible((*app).sidebar).as_bool() && !IsIconic(hwnd).as_bool() {
                        panes::refresh_sidebar(app);
                    }
                    SetTimer(Some(hwnd), TIMER_SIDEBAR, 30_000, None);
                }
                _ => {}
            }
        }
        WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR => {
            if let Some(result) = owned_menu::handle_message(hwnd, msg, wparam, lparam) {
                return result;
            }
            if let Some(menu) = &(*app).active_menu
                && let Some(result) = menu.handle_message(msg, wparam, lparam)
            {
                return result;
            }
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        WM_DPICHANGED => {
            suggest_list::close(app);
            let r = *(lparam.0 as *const RECT);
            // SetWindowPos synchronously sends WM_SIZE. Suppress the old-font
            // projection until the new monitor's metrics have been installed.
            let was_transitioning = (*app).panes.applied_metrics.transitioning;
            (*app).panes.applied_metrics.transitioning = true;
            let _ = SetWindowPos(
                hwnd,
                None,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            (*app).panes.applied_metrics.transitioning = was_transitioning;
            if !was_transitioning {
                ui::rescale(app);
            }
        }
        // A restart for an update (Restart Manager) closes the app after this: the session is saved first.
        WM_QUERYENDSESSION => {
            if lparam.0 as u32 & ENDSESSION_CLOSEAPP != 0 {
                nav::save_session(app);
            }
            return LRESULT(1);
        }
        // Sign-out and shutdown end the process after this, without a WM_DESTROY.
        WM_ENDSESSION if wparam.0 != 0 => {
            nav::flush_columns(app);
            if !(*app).secondary {
                save_placement(hwnd, (*app).fullscreen.map(|f| f.0));
            }
            nav::save_session(app);
        }
        WM_DESTROY => {
            let _op = watchdog::op("close the window (save placement and session)");
            // Retire owner-window work before any teardown pumps messages.
            jobs::begin_close();
            let _ = KillTimer(Some(hwnd), TIMER_USN_TRIM);
            verify::stop();
            watchdog::stop();
            // A pending navigation must not launch a credential dialog
            // for a window that is already being destroyed.
            for t in &(*app).tabs {
                t.latest.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            // A copy to the other pane stops before its next item; what it did stays.
            dual::SYNC_STOP.store(true, std::sync::atomic::Ordering::SeqCst);
            nav::flush_columns(app);
            // First: from here on no program may find the window at a folder.
            shellwin::stop();
            shellwin::SHOW_ITEM.forget(hwnd);
            if !(*app).secondary {
                save_placement(hwnd, (*app).fullscreen.map(|f| f.0));
            }
            nav::save_session(app);
            for t in &mut (*app).tabs {
                t.watch = None;
                if let Some(Source::Search(s)) = &mut t.source {
                    s.stop();
                }
            }
            (*app).browser = None;
            let _ = windows::Win32::System::DataExchange::RemoveClipboardFormatListener(hwnd);
            for w in [(*app).list, (*app).sidebar, (*app).crumbs, (*app).strip, (*app).home]
                .into_iter()
                .chain((*app).dual.as_ref().map(|d| d.list))
            {
                fm_core::dragdrop::unregister(w);
            }
            column_browser::destroy(app);
            views::destroy(app);
            panes::end_remote(app);
            (*app).panes.tree = None;
            // Workers that finish later fail to post and queue nothing.
            UPDATE_FOUND.forget(hwnd);
            nav::ENUM_DONE.forget(hwnd);
            places::SPACE.forget(hwnd);
            ui::CRUMB_ITEMS.forget(hwnd);
            source::SEARCH_BATCH.forget(hwnd);
            source::BROWSER_NAV.forget(hwnd);
            source::WORKER_ERROR.forget(hwnd);
            sftp_view::COPIED.forget(hwnd);
            sftp_view::CHANGED.forget(hwnd);
            source::ARCHIVE_PASSWORD.forget(hwnd);
            panes::SIDEBAR_ROWS.forget(hwnd);
            panes::TREE_SELECT.forget(hwnd);
            own_cols::cancel_copy(hwnd);
            own_cols::DONE.forget(hwnd);
            verify::VERIFY.forget(hwnd);
            compare_view::DONE.forget(hwnd);
            dual::SYNC_DONE.forget(hwnd);
            UPDATE_DONE.forget(hwnd);
            // The shell asks for a window's properties to be cleared before it goes.
            let _ = fm_core::jumplist::set_window_app_id(hwnd, true);
            PostQuitMessage(0);
        }
        _ => return DefWindowProcW(hwnd, msg, wparam, lparam),
    }
    LRESULT(0)
}

/// TIMER_CHANGE for the focused pane's tab (or, lent, the other's): reloads it when a change marked it.
unsafe fn change_reload(app: *mut App, focused: bool) {
    let hwnd = (*app).hwnd;
    let (now, tab) = (Instant::now(), nav::cur(app));
    // Armed for the tab and folder active then: a clean one shown since has nothing to catch up on.
    if !tab.dirty {
        return;
    }
    // One change reload at a time (F5 and the rest still restart one): a change during it reloads once more after.
    if tab.pending != 0 && tab.loading.is_none() {
        arm_change(app, 500);
    } else if !focused || (*app).change_gate.should_save(now) {
        // Covers an in-app rename or new item whose own follow-up reload is still pending.
        if focused {
            let _ = KillTimer(Some(hwnd), TIMER_REFRESH);
        }
        nav::refresh(app);
    } else {
        arm_change(app, (*app).change_gate.remaining(now).as_millis() as u32);
    }
}

/// Arms TIMER_CHANGE for `ms` and records it, so a notification can tell it is already pending.
unsafe fn arm_change(app: *mut App, ms: u32) {
    (*app).change_armed = true;
    SetTimer(Some((*app).hwnd), TIMER_CHANGE, ms, None);
}

#[allow(clippy::needless_borrow)] // the explicit borrow of a raw-pointer field silences rustc's dangerous_implicit_autorefs
unsafe fn on_notify(app: *mut App, lparam: LPARAM) -> LRESULT {
    // filebox's own controls notify through `access::send_own`, so their structures are read only from such a send;
    // anything else here is the list's (comctl32's own notifications).
    if !fm_core::access::own_send((*app).hwnd, WM_NOTIFY, lparam) {
        let hdr = &*(lparam.0 as *const NMHDR);
        return if hdr.hwndFrom == (*app).list || dual::other_list(app) == Some(hdr.hwndFrom) {
            list::on_notify(app, lparam)
        } else {
            LRESULT(0)
        };
    }
    let hdr = &*(lparam.0 as *const NMHDR);
    let from = hdr.hwndFrom;
    if from == (*app).home {
        nav::on_home_notify(app, &*(lparam.0 as *const home::NmHome));
        return LRESULT(0);
    }
    if from == (*app).strip {
        let nm = &*(lparam.0 as *const tabs::NmTab);
        match hdr.code {
            tabs::TN_SELECT => nav::switch_tab(app, nm.index),
            tabs::TN_CLOSE => nav::close_tab(app, nm.index),
            tabs::TN_NEW => nav::new_start_tab(app),
            tabs::TN_MOVE => nav::tab_moved(app, nm.index, nm.to),
            tabs::TN_CONTEXT => nav::tab_menu(app, nm.index, None),
            tabs::TN_CONTEXT_KEY => {
                nav::tab_menu(app, nm.index, Some(tabs::menu_point(from, nm.index)))
            }
            tabs::TN_TEAR => nav::tear_tab(app, nm.index),
            _ => {}
        }
    } else if from == (*app).crumbs {
        // While a navigation is in flight the bar shows its destination, not the tab's crumbs.
        if cur(app).loading.is_some() {
            return LRESULT(0);
        }
        let nm = &*(lparam.0 as *const breadcrumb::NmCrumb);
        match hdr.code {
            breadcrumb::CN_CRUMB => {
                let tab = cur(app);
                if nm.index + 1 >= tab.crumbs.len() {
                    nav::refresh(app);
                } else if let Some(c) = tab.crumbs.get(nm.index) {
                    let target = match &c.pidl {
                        Some(p) => nav::Target::Pidl(p.clone()),
                        None => nav::Target::Name(c.parsing.clone()),
                    };
                    go(app, target, nav::History::Push);
                }
            }
            breadcrumb::CN_EDIT => ui::show_edit(app),
            breadcrumb::CN_DROPDOWN => ui::crumb_dropdown(app, nm.index, None),
            breadcrumb::CN_DROPDOWN_KEY => {
                ui::crumb_dropdown(app, nm.index, Some(breadcrumb::menu_point(from, nm.index)))
            }
            breadcrumb::CN_CONTEXT => ui::crumbs_menu(app, None),
            breadcrumb::CN_CONTEXT_KEY => {
                ui::crumbs_menu(app, Some(breadcrumb::menu_point(from, nm.index)))
            }
            _ => {}
        }
    } else if from == (*app).sidebar && hdr.code == sidebar::SN_PICK {
        let nm = &*(lparam.0 as *const sidebar::NmSidebar);
        match sidebar::pick_color(from, nm.index) {
            sidebar::ColorPick::Color(color) => source::start_color(app, color, true),
            sidebar::ColorPick::Place => {
                let target = sidebar::target(from, nm.index);
                if !target.is_empty() {
                    panes::open_row(app, &target);
                }
            }
        }
    } else if from == (*app).sidebar && hdr.code == sidebar::SN_CONTEXT {
        panes::sidebar_menu(app, (*(lparam.0 as *const sidebar::NmSidebar)).index, None);
    } else if from == (*app).sidebar && hdr.code == sidebar::SN_CONTEXT_KEY {
        let index = (*(lparam.0 as *const sidebar::NmSidebar)).index;
        panes::sidebar_menu(app, index, Some(sidebar::menu_point(from, index)));
    } else if hdr.idFrom == ID_PALETTE
        && (hdr.code == palette::PN_PICK || hdr.code == palette::PN_CLOSE)
    {
        ui::on_palette(app, hdr);
    }
    LRESULT(0)
}

// ---- commands ----------------------------------------------------------------------------------

/// Enter in the address bar on `text`, typed there or taken from its suggestions. `exact`: a name the shell listed in
/// the typed folder (`suggest::Origin::Path`), which is that path as it is, `%` and all; typed text is expanded first.
pub(crate) unsafe fn enter_address(app: *mut App, text: &str, exact: bool) {
    let current = nav::source(app).map(|s| s.editing_name()).unwrap_or_default();
    let searching = matches!(nav::source(app), Some(source::Source::Search(_)));
    if address_refreshes(text, &current, searching) {
        nav::refresh(app);
    } else {
        let typed = if exact {
            text.to_string()
        } else {
            nav::expand_env(text.trim(), |n| std::env::var(n).ok())
        };
        // A program, a file or a link typed here starts; anything else is a place to go to.
        if !address_run::run_typed(app, &typed) {
            go(app, nav::Target::Name(typed), nav::History::Push);
        }
    }
    let _ = SetFocus(Some(ui::view_hwnd(app)));
}

unsafe fn on_command(app: *mut App, cmd: u16) {
    on_command_at(app, cmd, None);
}

unsafe fn on_command_at(app: *mut App, cmd: u16, point: Option<(i32, i32)>) {
    column_browser::cancel_pending_menu(app);
    // A passive column promotion first changes the destination chrome and
    // only later commits its selection. Never send a file action to the old
    // listing during that gap, even from a keyboard accelerator.
    if column_browser::loading(app)
        && !matches!(
            cmd,
            CMD_BACK
                | CMD_FORWARD
                | CMD_UP
                | CMD_REFRESH
                | CMD_STOP
                | CMD_ESCAPE
                | CMD_ADDRESS
                | CMD_ADDRESS_HISTORY
                | CMD_SEARCH
                | CMD_NEW_TAB
                | CMD_CLOSE_TAB
                | CMD_NEXT_TAB
                | CMD_PREV_TAB
                | CMD_TOGGLE_SIDEBAR
                | CMD_FOLDER_TREE
                | CMD_TOGGLE_PREVIEW
                | CMD_TOGGLE_DETAILS
                | CMD_FULLSCREEN
                | CMD_FOCUS_NEXT
                | CMD_FOCUS_PREV
        )
        && !(CMD_TAB1..CMD_TAB1 + 9).contains(&cmd)
        && !(cmd == CMD_ENTER && GetFocus() == (*app).addr)
    {
        let _ = MessageBeep(MB_OK);
        return;
    }
    // Gate 3: a command acts on the pane the keyboard is in; none while a focus change waits on a pump.
    if !dual::command_gate(
        app,
        matches!(
            cmd,
            CMD_PALETTE
                | CMD_DUAL_PANE
                | CMD_NEW_WINDOW
                | CMD_TOGGLE_SIDEBAR
                | CMD_FOLDER_TREE
                | CMD_TOGGLE_PREVIEW
                | CMD_TOGGLE_DETAILS
                | CMD_FULLSCREEN
                | CMD_ABOUT
        ),
    ) {
        let _ = MessageBeep(MB_OK);
        return;
    }
    let addr = (*app).addr;
    let list = (*app).list;
    if usage::command(app, cmd) {
        return;
    }
    match cmd {
        CMD_BACK => nav::go_back(app),
        CMD_FORWARD => nav::go_forward(app),
        CMD_UP => nav::go_up(app),
        CMD_REFRESH => {
            places::refresh_pressed(app);
            nav::refresh(app)
        }
        CMD_ADDRESS => ui::show_edit(app),
        CMD_ADDRESS_HISTORY => ui::address_history(app),
        CMD_EXPLORER => {
            if let Some(s) = nav::source(app) {
                // Without the password: a command line is readable by every process of the user. Explorer asks for it.
                let name = s.explorer_name();
                if !name.is_empty() {
                    let _ = open_in_explorer(&connect::redact(&name));
                }
            }
        }
        CMD_ENTER => {
            if GetFocus() == addr {
                enter_address(app, &window_text(addr), false);
            } else if GetFocus() == (*app).home
                && let Some(index) = home::focused_history((*app).home)
            {
                nav::open_history_shortcut(app, index, false);
            } else {
                let i = SendMessageW(
                    list,
                    LVM_GETNEXTITEM,
                    Some(WPARAM(usize::MAX)),
                    Some(LPARAM(LVNI_FOCUSED as isize)),
                )
                .0;
                if i >= 0 {
                    source::activate(app, i as usize);
                }
            }
        }
        CMD_ESCAPE => {
            if GetFocus() == addr {
                // Losing focus hides the Edit and restores its text. An Esc that closes the suggestions never gets here.
                let _ = SetFocus(Some(ui::view_hwnd(app)));
            } else if panes::close_overlay(app) {
            } else if !nav::stop_loading(app)
                && !source::cancel_search(app)
                && !verify::stop()
                && !compare_view::escape(app)
                && !own_cols::cancel_copy((*app).hwnd)
            {
                list::cancel_cut(app);
            } else {
                ui::update_status(app);
            }
        }
        CMD_STOP => {
            nav::stop_loading(app);
        }
        CMD_PROPERTIES => {
            if IsWindowVisible((*app).home).as_bool()
                && (home::focused_history((*app).home).is_some()
                    || !home::selected_history((*app).home).is_empty())
            {
                return; // a launch-only shortcut is not the Home folder itself
            }
            if list::selected_indices(list).is_empty() {
                list::verb_on_background(app, "properties");
            } else {
                list::verb_on_selection(app, "properties", false);
            }
        }
        CMD_NEW_TAB => nav::new_start_tab(app),
        CMD_CLOSE_TAB => nav::close_tab(app, (*app).active),
        CMD_NEXT_TAB => nav::cycle_tab(app, 1),
        CMD_PREV_TAB => nav::cycle_tab(app, -1),
        CMD_PALETTE => ui::open_palette(app),
        CMD_TERMINAL => ui::open_terminal(app),
        CMD_VIEW => views::set_view(app, (*app).views.view.next()),
        CMD_NEW => commands::new_menu(app),
        CMD_NEW_FOLDER => commands::new_folder(app),
        CMD_OPEN_TAB => {
            if GetFocus() == (*app).home
                && let Some(index) = home::focused_history((*app).home)
            {
                nav::open_history_shortcut(app, index, true);
                return;
            }
            let i = SendMessageW(
                list,
                LVM_GETNEXTITEM,
                Some(WPARAM(usize::MAX)),
                Some(LPARAM(LVNI_FOCUSED as isize)),
            )
            .0;
            // From the address bar Ctrl+Enter would open a list row the user is not looking at.
            if i >= 0 && GetFocus() != addr {
                nav::open_in_background(app, i as usize);
            }
        }
        CMD_FULLSCREEN => ui::toggle_fullscreen(app),
        CMD_INVERT => list::invert_selection(app),
        CMD_SELECT_ALL | CMD_SELECT_NONE => list::select_all(app, cmd == CMD_SELECT_ALL),
        CMD_COMPACT => folder_options::flip(app, |p| {
            let compact = crate::layout::Density::resolve(&p.density, p.compact_view)
                == crate::layout::Density::Compact;
            p.compact_view = !compact;
            p.density = if compact { "balanced" } else { "compact" }.into();
        }),
        CMD_ITEM_CHECKS => folder_options::flip(app, |p| p.item_checkboxes = !p.item_checkboxes),
        CMD_FILE_EXTS => folder_options::flip(app, |p| p.show_extensions = !p.show_extensions),
        CMD_HIDDEN => folder_options::flip(app, |p| p.show_hidden = !p.show_hidden),
        CMD_CHOOSE_DETAILS if !column_browser::enabled(app) => commands::more_columns(app),
        CMD_RENAME_SEVERAL => list::rename_several(app),
        CMD_FIND_DUPS => dups::start(app, (*app).active, true),
        CMD_KEEP_ONE => dups::select_all_but_one(app),
        CMD_DISK_USAGE => usage::start(app, true),
        CMD_COPY_SHA256 => own_cols::copy(app),
        CMD_DUAL_PANE => {
            if column_browser::requested(app) && dual::on(app).is_none() {
                message((*app).hwnd, fm_core::i18n::tr("column.unavailable"));
                return;
            }
            if !dual::set_on(app, dual::on(app).is_none()) {
                let _ = MessageBeep(MB_OK);
            }
        }
        CMD_SWAP_PANES | CMD_FOCUS_OTHER_PANE | CMD_COPY_TO_OTHER | CMD_MOVE_TO_OTHER
        | CMD_COMPARE | CMD_SYNC | CMD_DIFFERENCES_ONLY | CMD_COMPARE_CONTENT | CMD_WIDEN_PANE => {
            let done = match cmd {
                CMD_SWAP_PANES => dual::swap_panes(app),
                CMD_FOCUS_OTHER_PANE => dual::focus_other(app),
                CMD_COMPARE => compare_view::toggle(app),
                CMD_SYNC => sync_dialog::open(app),
                CMD_DIFFERENCES_ONLY => compare_view::toggle_differences(app),
                CMD_COMPARE_CONTENT => compare_view::toggle_content(app),
                CMD_WIDEN_PANE => dual::widen(app),
                _ => dual::to_other(app, cmd == CMD_MOVE_TO_OTHER),
            };
            if !done {
                let _ = MessageBeep(MB_OK);
            }
        }
        CMD_TAGS => tags::edit(app),
        CMD_REMOVE_TAGS => tags::remove(app),
        CMD_NEW_WINDOW => {
            if !instance::open_new_window(&cur(app).name) {
                let _ = MessageBeep(MB_OK);
            }
        }
        CMD_FOCUS_NEXT | CMD_FOCUS_PREV => ui::cycle_focus(app, cmd == CMD_FOCUS_PREV),
        CMD_CUT => list::verb_on_selection(app, "cut", false),
        CMD_COPY => list::verb_on_selection(app, "copy", false),
        CMD_COPY_PATH => list::copy_as_path(app),
        CMD_FIT_COLUMNS => list::fit_columns(app),
        CMD_PASTE => list::verb_on_background(app, "paste"),
        CMD_PASTE_SHORTCUT => list::paste_shortcut(app),
        CMD_RUN_AS => list::run_as_admin(app),
        CMD_UNDO | CMD_REDO => list::undo_step(app, cmd == CMD_REDO),
        CMD_RENAME => list::begin_rename(app),
        CMD_SHARE => commands::share(app),
        CMD_DELETE => {
            let shortcuts = if IsWindowVisible((*app).home).as_bool() {
                home::selected_history((*app).home)
            } else {
                Vec::new()
            };
            if shortcuts.is_empty() {
                list::verb_on_selection(app, "delete", GetKeyState(VK_SHIFT.0 as i32) < 0);
            } else {
                nav::hide_history_shortcuts(app, shortcuts);
            }
        }
        CMD_SORT => commands::sort_menu(app, point),
        CMD_VIEW_MENU => commands::view_menu(app, point),
        CMD_COLUMN_BROWSER => column_browser::toggle(app),
        CMD_AUTO_VIEW => {
            if !views::apply_auto(app) {
                let _ = MessageBeep(MB_OK);
            }
        }
        CMD_VIEW_SETTINGS => folder_options::run_view(app),
        CMD_SEARCH_OPTIONS => commands::search_options_menu(app),
        CMD_RESTORE_ALL => list::restore_all(app),
        CMD_COPY_ADDRESS => ui::copy_address(app),
        CMD_TOGGLE_SIDEBAR => panes::toggle_sidebar(app),
        CMD_FOLDER_TREE => panes::toggle_tree(app),
        CMD_TOGGLE_PREVIEW => panes::toggle_right(app, panes::RightPane::Preview),
        CMD_TOGGLE_DETAILS => panes::toggle_right(app, panes::RightPane::Details),
        CMD_CONNECT => {
            if let Some(url) = connect::dialog((*app).hwnd, &(*app).theme) {
                nav::new_tab(app, nav::Target::Name(url), true, None);
            }
        }
        CMD_SEARCH => {
            let _ = SetFocus(Some((*app).search));
            SendMessageW((*app).search, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
        }
        CMD_MORE => ui::more_menu(app),
        CMD_REGISTER | CMD_UNREGISTER => {
            ui::register_flow(Some((*app).hwnd), cmd == CMD_UNREGISTER, true, false);
        }
        CMD_INSTALL | CMD_UNINSTALL => {
            ui::install_flow(Some((*app).hwnd), cmd == CMD_UNINSTALL, true, false, None);
            // The install question may have saved check_updates: Filebox Settings shows what is saved.
            let saved = Settings::load();
            if let Some(p) = saved.profiles.iter().find(|p| p.name == (*app).profile.name) {
                (*app).profile.check_updates = p.check_updates;
            }
        }
        CMD_SETTINGS => folder_options::run(app),
        CMD_ABOUT => ui::about(app),
        CMD_UPDATE => match notice() {
            Notice::Install => update_now(app),
            Notice::Page | Notice::Failed(_) => open_release_page((*app).hwnd),
            Notice::Installing | Notice::Installed => {}
        },
        CMD_PIN => list::pin_to_home(app),
        c if (CMD_TAB1..CMD_TAB1 + 9).contains(&c) => {
            // Ctrl+9 is the last tab, as in browsers.
            let n = (*app).tabs.len();
            let i = if c == CMD_TAB1 + 8 {
                n - 1
            } else {
                (c - CMD_TAB1) as usize
            };
            nav::switch_tab(app, i);
        }
        _ => {
            if let Some(v) = views::View::of_command(cmd) {
                views::set_view(app, v)
            }
        }
    }
}

// ---- small helpers -----------------------------------------------------------------------------

unsafe fn set_text(hwnd: HWND, text: &str) {
    let h = HSTRING::from(text);
    let _ = SetWindowTextW(hwnd, PCWSTR(h.as_ptr()));
}

unsafe fn window_text(hwnd: HWND) -> String {
    let len = GetWindowTextLengthW(hwnd);
    let mut buf = vec![0u16; len as usize + 1];
    let n = GetWindowTextW(hwnd, &mut buf);
    String::from_utf16_lossy(&buf[..n as usize])
}

unsafe fn message(hwnd: HWND, text: &str) {
    let h = HSTRING::from(text);
    MessageBoxW(
        Some(hwnd),
        PCWSTR(h.as_ptr()),
        fm_core::PRODUCT_NAME_W,
        MB_OK | MB_ICONERROR | rtl::message_box(),
    );
}

/// The Windows UI language as a locale name (`es-ES`); `en` when the system gives none.
/// Registry PreferredUILanguages first entry, if set.
fn registry_language() -> Option<String> {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
    use windows::core::w;
    let mut buf = [0u16; 85];
    let mut size = (buf.len() * 2) as u32;
    let ok = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Control Panel\\International"),
            w!("LocaleName"),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut _),
            Some(&mut size),
        )
    };
    if ok.is_ok() && size > 2 {
        let n = (size / 2) as usize;
        let s = String::from_utf16_lossy(&buf[..n.saturating_sub(1)]);
        if !s.is_empty() {
            return Some(s);
        }
    }
    None
}

fn system_language() -> String {
    // Priority: config setting (resolve) > registry LocaleName > system UI > en.
    if let Some(l) = registry_language() {
        return l;
    }
    use windows::Win32::Globalization::{
        GetUserDefaultLocaleName,
        GetUserDefaultUILanguage,
        LCIDToLocaleName,
    };
    let mut buf = [0u16; 85];
    let n = unsafe { LCIDToLocaleName(GetUserDefaultUILanguage() as u32, Some(&mut buf), 0) };
    let n = if n > 0 {
        n
    } else {
        unsafe { GetUserDefaultLocaleName(&mut buf) }
    };
    if n > 1 {
        String::from_utf16_lossy(&buf[..n as usize - 1])
    } else {
        "en".into()
    }
}

/// A message box before any window exists (--help, bad arguments).
fn info_box(text: &str, icon: MESSAGEBOX_STYLE) {
    let h = HSTRING::from(text);
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(h.as_ptr()),
            fm_core::PRODUCT_NAME_W,
            MB_OK | icon | rtl::message_box(),
        )
    };
}

fn placement_path() -> Option<PathBuf> {
    std::env::var_os("APPDATA")
        .map(|a| PathBuf::from(a).join(fm_core::PRODUCT_DIR).join("window.txt"))
}

/// Saves `hwnd`'s placement, or `saved` (the one full screen returns to) when given.
unsafe fn save_placement(hwnd: HWND, saved: Option<WINDOWPLACEMENT>) {
    let Some(path) = placement_path() else { return };
    let mut wp = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    if let Some(p) = saved {
        wp = p;
    } else if GetWindowPlacement(hwnd, &mut wp).is_err() {
        return;
    }
    let r = wp.rcNormalPosition;
    let show = if wp.showCmd == SW_SHOWMINIMIZED.0 as u32 {
        SW_SHOWNORMAL.0 as u32
    } else {
        wp.showCmd
    };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = fm_core::settings::write_atomic(
        &path,
        format!("{show} {} {} {} {}", r.left, r.top, r.right, r.bottom),
    );
}

unsafe fn restore_placement(hwnd: HWND) -> bool {
    let Some(path) = placement_path() else {
        return false;
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let v: Vec<i32> = text.split_whitespace().filter_map(|s| s.parse().ok()).collect();
    if v.len() != 5 {
        return false;
    }
    let wp = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        showCmd: v[0] as u32,
        rcNormalPosition: RECT {
            left: v[1],
            top: v[2],
            right: v[3],
            bottom: v[4],
        },
        ..Default::default()
    };
    SetWindowPlacement(hwnd, &wp).is_ok()
}

/// Enter in the address box refreshes on an empty box or the place's own name; on search results the name is the
/// searched folder's, and entering it goes to that folder (as in Explorer) instead of searching again.
fn address_refreshes(text: &str, current: &str, searching: bool) -> bool {
    text.trim().is_empty() || (text == current && !searching)
}

/// Whether a WM_COMMAND carries a command: a menu item (code 0) or accelerator (code 1) with no control, or a click
/// on one of our toolbars. Other controls forward their notifications here too (the list's label edit is id 1 =
/// CMD_BACK and sends EN_CHANGE per key), and none of those may run a command.
fn is_command(code: usize, control: Option<usize>) -> bool {
    match control {
        None => code <= 1,
        Some(id) => code == 0 && matches!(id, ID_NAV | ID_TOOLS | ID_CMDBAR),
    }
}

#[cfg(test)]
mod test_temp;

#[cfg(test)]
#[path = "main_tests.rs"]
mod tests;
