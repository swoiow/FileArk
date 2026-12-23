use super::*;
use crate::com::ComInit;
use crate::folder::list;

#[test]
fn recycle_bin_items_are_not_files_to_open() {
    assert!(in_recycle_bin(
        r"C:\$RECYCLE.BIN\S-1-5-21-1-2-3-1001\$RCEDAGN.txt"
    ));
    assert!(in_recycle_bin(
        r"D:\$Recycle.Bin\S-1-5-21-1-2-3-1001\$R1.zip"
    ));
    assert!(in_recycle_bin(
        r"\\?\C:\$Recycle.Bin\S-1-5-21-1-2-3-1001\$R1.txt"
    ));
    assert!(in_recycle_bin(
        r"\\?\Volume{0b1c2d3e-0000-0000-0000-100000000000}\$Recycle.Bin\S-1-5-21-1-2-3-1001\$R1.txt"
    ));
    assert!(
        in_recycle_bin(r"\\server\share\$RECYCLE.BIN\S-1-5-21-1-2-3-1001\$R1.txt"),
        "a share's bin"
    );
    assert!(
        in_recycle_bin(r"C:\mnt\data\$Recycle.Bin\S-1-5-21-1-2-3-1001\$R1.txt"),
        "a volume mounted in a folder"
    );
    assert!(!in_recycle_bin(r"C:\Users\u\$Recycle.Bin.txt"));
    assert!(!in_recycle_bin(r"C:\Users\u\a.txt"));
    assert!(!in_recycle_bin(r"\\server\share\a.txt"));
}

#[test]
fn the_bin_is_told_by_its_folder_not_a_folder_name() {
    // The decision: the bin's own items by their folder's class, an item inside a recycled folder (its parent an
    // ordinary folder under $Recycle.Bin) by its path.
    assert!(in_bin(true, r"::{645FF040-5081-101B-9F08-00AA002F954E}\x"));
    assert!(
        in_bin(
            false,
            r"C:\$Recycle.Bin\S-1-5-21-1-2-3-1001\$RAB12CD\inner.txt"
        ),
        "inside a recycled folder"
    );
    assert!(!in_bin(false, r"C:\Users\u\a.txt"));
    let _l = crate::com::SHELL_UI.lock();
    let _c = ComInit::sta();
    // Live: a folder of the user's named like the bin counts by its path (the safe side), and its parent does not
    // answer with the bin's class.
    let dir = std::env::temp_dir()
        .join(format!("rexplorer-menu-bin-{}", std::process::id()))
        .join("$Recycle.Bin");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), "x").unwrap();
    let (_, items) = list(&dir.to_string_lossy()).unwrap();
    let p = items[0].parsing_name();
    assert!(item_in_recycle_bin(&items[0], &p), "{p}");
    assert!(
        !unsafe { items[0].parent.cast::<IPersist>().and_then(|p| p.GetClassID()) }
            .is_ok_and(|c| c == RECYCLE_BIN)
    );
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    // The Recycle Bin folder itself answers with its class.
    let pidl = unsafe {
        Pidl::from_raw(
            windows::Win32::UI::Shell::SHGetKnownFolderIDList(
                &windows::Win32::UI::Shell::FOLDERID_RecycleBinFolder,
                0,
                None,
            )
            .unwrap(),
        )
    };
    let bin = ShellFolder::from_pidl(&pidl).unwrap();
    assert_eq!(
        unsafe { bin.folder.cast::<IPersist>().unwrap().GetClassID().unwrap() },
        RECYCLE_BIN
    );
}

#[test]
fn menus_build_for_items_and_background() {
    let _l = crate::com::SHELL_UI.lock();
    let _c = ComInit::sta();
    let (f, items) = list(r"C:\Windows").unwrap();
    let first: Vec<&ShellItem> = items.iter().take(1).collect();
    let m = ContextMenu::for_items(&f, &first, HWND::default()).unwrap();
    unsafe { m.menu.QueryContextMenu(m.hmenu, 0, ID_FIRST, ID_LAST, CMF_NORMAL).ok().unwrap() };
    assert!(ContextMenu::for_background(&f, HWND::default()).is_ok());
}

#[test]
fn background_new_submenu_and_new_folder() {
    let _l = crate::com::SHELL_UI.lock();
    let _c = ComInit::sta();
    let dir = std::env::temp_dir().join(format!("rexplorer-newmenu-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = ShellFolder::parse(dir.to_str().unwrap()).unwrap();
    let items = ContextMenu::for_background(&f, HWND::default()).unwrap().new_items().unwrap();
    // NewFolder, run without a view, still creates the folder.
    let made = ContextMenu::for_background(&f, HWND::default()).unwrap().invoke_verb(
        HWND::default(),
        "NewFolder",
        false,
    );
    let subdirs = std::fs::read_dir(&dir)
        .unwrap()
        .filter(|e| e.as_ref().is_ok_and(|e| e.path().is_dir()))
        .count();
    std::fs::remove_dir_all(&dir).unwrap();
    println!("new items: {items:?}");
    assert!(!items.is_empty(), "the New submenu lists file types");
    assert!(
        made.is_ok() && subdirs == 1,
        "NewFolder made {subdirs} folders: {made:?}"
    );
}

#[test]
fn new_entries_are_told_from_the_rest() {
    let _l = crate::com::SHELL_UI.lock();
    let _c = ComInit::sta();
    let f = ShellFolder::parse(std::env::temp_dir().to_str().unwrap()).unwrap();
    let m = ContextMenu::for_background(&f, HWND::default()).unwrap();
    let items = m.new_items().unwrap();
    unsafe {
        assert!(
            !items.is_empty() && items.iter().all(|(id, _)| m.in_new_menu(m.hmenu, *id)),
            "{items:?}"
        );
        // A top-level command (Paste, Properties...) is not a New entry.
        let top = (0..GetMenuItemCount(Some(m.hmenu)))
            .map(|i| GetMenuItemID(m.hmenu, i))
            .find(|id| (ID_FIRST..=ID_LAST).contains(id));
        assert!(top.is_some_and(|id| !m.in_new_menu(m.hmenu, id)));
    }
}

#[test]
fn several_items_get_one_menu_with_properties() {
    let _l = crate::com::SHELL_UI.lock();
    let _c = ComInit::sta();
    // One fixed folder, reused by every run: it cannot be removed here (see the end), so it must not pile up.
    let dir = std::env::temp_dir().join("rexplorer-multimenu");
    std::fs::create_dir_all(&dir).unwrap();
    for n in ["a.txt", "b.txt", "c.txt"] {
        std::fs::write(dir.join(n), n).unwrap();
    }
    let (f, items) = list(dir.to_str().unwrap()).unwrap();
    let all: Vec<&ShellItem> = items.iter().collect();
    let m = ContextMenu::for_items(&f, &all, HWND::default()).unwrap();
    let verbs: Vec<String> = unsafe {
        m.menu.QueryContextMenu(m.hmenu, 0, ID_FIRST, ID_LAST, CMF_NORMAL).ok().unwrap();
        (0..GetMenuItemCount(Some(m.hmenu)))
            .map(|i| GetMenuItemID(m.hmenu, i))
            .filter(|id| (ID_FIRST..=ID_LAST).contains(id))
            .map(|id| m.verb_of(id - ID_FIRST))
            .collect()
    };
    // As Alt+Enter runs it: a fresh menu over the whole selection (the shell opens one sheet for all of them).
    let ran = ContextMenu::for_items(&f, &all, HWND::default()).unwrap().invoke_verb(
        HWND::default(),
        "properties",
        false,
    );
    assert_eq!(all.len(), 3);
    assert!(
        verbs.iter().any(|v| v.eq_ignore_ascii_case("properties")),
        "{verbs:?}"
    );
    assert!(ran.is_ok(), "{ran:?}");
    // Not removed: the sheet reads the files on its own thread after the verb returns.
}

#[test]
fn compress_to_is_asked_for_drive_paths_and_the_menu_can_be_asked_for_a_verb() {
    let _l = crate::com::SHELL_UI.lock();
    let _c = ComInit::sta();
    let dir = std::env::temp_dir().join(format!("rexplorer-compress-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    // More than the 16 items the handler is asked about: zipping 50 photos is the common case.
    for n in 0..20 {
        std::fs::write(dir.join(format!("a{n}.txt")), "a").unwrap();
    }
    let (f, items) = list(dir.to_str().unwrap()).unwrap();
    let all: Vec<&ShellItem> = items.iter().collect();
    let on_items = ContextMenu::for_items(&f, &all, HWND::default()).unwrap();
    // Files and a folder together are fine; the folder's background is no selection.
    let paths = on_items.compress_paths();
    // What the command then runs on: every item, from the menu's PIDLs.
    let array_count = on_items.item_array().and_then(|a| unsafe { a.GetCount() }).ok();
    let on_background = ContextMenu::for_background(&f, HWND::default()).unwrap();
    let on_background_has_paths = on_background.compress_paths().is_some();
    let (properties, undelete) = (
        on_background.has_verb("properties"),
        on_background.has_verb("undelete"),
    );
    let asked = paths.as_ref().and_then(|p| packaged::compress_to(p));
    drop((on_items, on_background));
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!((paths.map(|p| p.len()), array_count), (Some(21), Some(21)));
    assert!(!on_background_has_paths, "the background is no selection");
    assert!(
        properties && !undelete,
        "a folder's background has Properties and no Restore"
    );
    // Windows 11 answers with its ZIP, 7z and TAR entries; older Windows with nothing.
    if let Some((title, subs)) = asked {
        assert!(
            !title.is_empty() && (1..=COMPRESS_MAX).contains(&subs.len()),
            "{title}: {subs:?}"
        );
    }
}

#[test]
fn hidden_verbs_leave_the_menu() {
    let _l = crate::com::SHELL_UI.lock();
    let _c = ComInit::sta();
    let dir = std::env::temp_dir().join(format!("rexplorer-hidden-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    let (f, items) = list(dir.to_str().unwrap()).unwrap();
    let mut m = ContextMenu::for_items(&f, &[&items[0]], HWND::default()).unwrap();
    m.hide_verb("copy");
    let verbs: Vec<String> = unsafe {
        m.menu.QueryContextMenu(m.hmenu, 0, ID_FIRST, ID_LAST, CMF_NORMAL).ok().unwrap();
        m.drop_hidden(m.hmenu, 0);
        (0..GetMenuItemCount(Some(m.hmenu)))
            .map(|i| GetMenuItemID(m.hmenu, i))
            .filter(|id| (ID_FIRST..=ID_LAST).contains(id))
            .map(|id| m.verb_of(id - ID_FIRST))
            .collect()
    };
    drop(m);
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(
        !verbs.iter().any(|v| v.eq_ignore_ascii_case("copy")),
        "{verbs:?}"
    );
    assert!(
        verbs.iter().any(|v| v.eq_ignore_ascii_case("cut")),
        "the rest stays: {verbs:?}"
    );
}

#[test]
fn items_of_two_folders_get_one_menu() {
    let _l = crate::com::SHELL_UI.lock();
    let _c = ComInit::sta();
    let dir = std::env::temp_dir().join(format!("rexplorer-scattered-{}", std::process::id()));
    for sub in ["x", "y"] {
        std::fs::create_dir_all(dir.join(sub)).unwrap();
        std::fs::write(dir.join(sub).join("a.txt"), sub).unwrap();
    }
    let (fx, ix) = list(dir.join("x").to_str().unwrap()).unwrap();
    let (fy, iy) = list(dir.join("y").to_str().unwrap()).unwrap();
    let m = ContextMenu::for_scattered(&[(&fx.pidl, &ix[0]), (&fy.pidl, &iy[0])], HWND::default())
        .unwrap();
    let verbs: Vec<String> = unsafe {
        m.menu.QueryContextMenu(m.hmenu, 0, ID_FIRST, ID_LAST, CMF_NORMAL).ok().unwrap();
        (0..GetMenuItemCount(Some(m.hmenu)))
            .map(|i| GetMenuItemID(m.hmenu, i))
            .filter(|id| (ID_FIRST..=ID_LAST).contains(id))
            .map(|id| m.verb_of(id - ID_FIRST))
            .collect()
    };
    // Properties goes to SHMultiFileProperties over both absolute PIDLs (the desktop menu's own does nothing).
    assert_eq!(m.scattered.len(), 2);
    assert!(
        !ContextMenu::for_items(&fx, &[&ix[0]], HWND::default())
            .unwrap()
            .scattered_properties()
            .unwrap()
    );
    drop(m);
    std::fs::remove_dir_all(&dir).unwrap();
    for v in ["copy", "cut", "delete", "properties"] {
        assert!(
            verbs.iter().any(|x| x.eq_ignore_ascii_case(v)),
            "{v} missing: {verbs:?}"
        );
    }
}

#[test]
fn mixed_popup_forwards_only_shell_subtree_and_menu_owner_draw() {
    // Exercise the native HMENU graph, including a descendant that appears
    // only when its Shell parent is opened.
    let _l = crate::com::SHELL_UI.lock();
    unsafe {
        let root = CreatePopupMenu().unwrap();
        let own = CreatePopupMenu().unwrap();
        let shell = CreatePopupMenu().unwrap();
        let late = CreatePopupMenu().unwrap();
        let packaged = CreatePopupMenu().unwrap();
        let external = CreatePopupMenu().unwrap();
        let add = |parent, pos, child: HMENU| {
            InsertMenuW(
                parent,
                pos,
                MF_BYPOSITION | MF_POPUP | MF_STRING,
                child.0 as usize,
                windows::core::w!("submenu"),
            )
            .unwrap()
        };
        add(root, 0, own);
        let before = popup_children(root);
        add(root, 1, shell);
        let mut route = MenuRouting::capture(root, &before);
        // Filebox appends its additional providers; these are not Shell-owned.
        add(root, 2, packaged);
        add(shell, 0, late);
        let before_init = popup_children(root);
        let dynamic_root = CreatePopupMenu().unwrap();
        add(root, 3, dynamic_root);
        route.observe_root_changes(&before_init);
        InsertMenuW(
            own,
            0,
            MF_BYPOSITION | MF_STRING | windows::Win32::UI::WindowsAndMessaging::MF_CHECKED,
            OWN_FIRST as usize + 7,
            windows::core::w!("checked"),
        )
        .unwrap();

        let init = |m: HMENU| route.forwards(WM_INITMENUPOPUP, WPARAM(m.0 as usize), LPARAM(0));
        let character = |m: HMENU| route.forwards(WM_MENUCHAR, WPARAM(0), LPARAM(m.0 as isize));
        assert!(init(root) && init(shell) && init(late) && init(dynamic_root));
        assert!(character(root) && character(shell) && character(late) && character(dynamic_root));
        for m in [own, packaged, external, HMENU::default()] {
            assert!(
                !init(m) && !character(m),
                "native defaults for non-Shell popup"
            );
        }
        assert!(!route.forwards(WM_INITMENUPOPUP, WPARAM(shell.0 as usize), LPARAM(1 << 16)));
        let measure = MEASUREITEMSTRUCT {
            CtlType: ODT_MENU,
            itemID: ID_FIRST,
            ..Default::default()
        };
        let control_measure = MEASUREITEMSTRUCT {
            CtlType: windows::Win32::UI::Controls::ODT_BUTTON,
            ..Default::default()
        };
        let draw = DRAWITEMSTRUCT {
            CtlType: ODT_MENU,
            itemID: ID_FIRST,
            hwndItem: HWND(shell.0),
            ..Default::default()
        };
        let own_draw = DRAWITEMSTRUCT {
            hwndItem: HWND(own.0),
            ..draw
        };
        let control_draw = DRAWITEMSTRUCT {
            CtlType: windows::Win32::UI::Controls::ODT_BUTTON,
            ..draw
        };
        let measure_param = |p: &MEASUREITEMSTRUCT| LPARAM(p as *const _ as isize);
        let draw_param = |p: &DRAWITEMSTRUCT| LPARAM(p as *const _ as isize);
        assert!(!route.forwards(WM_MEASUREITEM, WPARAM(17), measure_param(&control_measure)));
        assert!(!route.forwards(WM_MEASUREITEM, WPARAM(0), measure_param(&control_measure)));
        assert!(!route.forwards(WM_DRAWITEM, WPARAM(17), draw_param(&control_draw)));
        assert!(!route.forwards(WM_DRAWITEM, WPARAM(0), draw_param(&control_draw)));
        assert!(!route.forwards(WM_DRAWITEM, WPARAM(0), draw_param(&own_draw)));
        assert!(route.forwards(WM_MEASUREITEM, WPARAM(0), measure_param(&measure)));
        assert!(route.forwards(WM_DRAWITEM, WPARAM(0), draw_param(&draw)));
        assert!(!route.forwards(WM_DRAWITEM, WPARAM(0), LPARAM(0)));
        assert_eq!(GetMenuItemID(own, 0), OWN_FIRST + 7);
        let mut info = MENUITEMINFOW {
            cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
            fMask: windows::Win32::UI::WindowsAndMessaging::MIIM_STATE,
            ..Default::default()
        };
        GetMenuItemInfoW(own, 0, true, &mut info).unwrap();
        assert!(info.fState.contains(windows::Win32::UI::WindowsAndMessaging::MFS_CHECKED));

        // If the native provider removes a submenu, its old handle must not
        // be mistaken for a popup of the current tree.
        DeleteMenu(root, 1, MF_BYPOSITION).unwrap();
        assert!(!init(shell) && !init(late));
        let _ = DestroyMenu(root);
        let _ = DestroyMenu(external);
    }
}

#[test]
fn handled_owner_draw_returns_true_but_menu_char_preserves_native_result() {
    assert_eq!(handled_menu_result(WM_DRAWITEM, LRESULT(0)).0, 1);
    assert_eq!(handled_menu_result(WM_MEASUREITEM, LRESULT(0)).0, 1);
    assert_eq!(handled_menu_result(WM_INITMENUPOPUP, LRESULT(0)).0, 0);
    // MNC_EXECUTE (2) in the high word, the selected item (3) in the low.
    assert_eq!(
        handled_menu_result(WM_MENUCHAR, LRESULT((2 << 16) | 3)).0,
        (2 << 16) | 3
    );
}
