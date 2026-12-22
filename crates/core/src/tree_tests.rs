use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW,
    IsWindow,
    WINDOW_EX_STYLE,
    WS_OVERLAPPEDWINDOW,
};
use windows::core::w;

use super::*;
use crate::com::ComInit;
use crate::folder::ShellFolder;

fn parent() -> HWND {
    unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            w!(""),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            400,
            400,
            None,
            None,
            None,
            None,
        )
        .unwrap()
    }
}

const RECT400: RECT = RECT {
    left: 0,
    top: 0,
    right: 400,
    bottom: 400,
};

/// Dispatches what the control posted to this thread before a test destroys it: its background work reports by
/// posting to its window, and these tests run no message loop (#94, a suspicion, not a traced cause).
fn settle() {
    use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, MSG, PM_REMOVE, PeekMessageW};
    let mut m = MSG::default();
    for _ in 0..3 {
        while unsafe { PeekMessageW(&mut m, None, 0, 0, PM_REMOVE) }.as_bool() {
            unsafe { DispatchMessageW(&m) };
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn tree_creates_under_hidden_window() {
    let _l = crate::com::SHELL_UI.lock();
    let _c = ComInit::sta();
    let p = parent();
    let pane = create(p, RECT400, false, false, Box::new(|_| {}), None).unwrap();
    let h = pane.hwnd();
    assert!(!h.is_invalid());
    assert!(unsafe { IsWindow(Some(h)) }.as_bool());
    settle();
    drop(pane);
    unsafe { DestroyWindow(p).unwrap() };
}

/// A stand-in for the control's own target: its Drop runs `during` (where the control calls OnDrop), then
/// reports `effect`.
#[implement(IDropTarget)]
struct Inner {
    during: Box<dyn Fn() + Send + Sync>,
    effect: DROPEFFECT,
}

#[allow(clippy::not_unsafe_ptr_arg_deref)]
impl IDropTarget_Impl for Inner_Impl {
    fn DragEnter(
        &self,
        _: Ref<IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        _: &POINTL,
        _: *mut DROPEFFECT,
    ) -> Result<()> {
        Ok(())
    }
    fn DragOver(&self, _: MODIFIERKEYS_FLAGS, _: &POINTL, _: *mut DROPEFFECT) -> Result<()> {
        Ok(())
    }
    fn DragLeave(&self) -> Result<()> {
        Ok(())
    }
    fn Drop(
        &self,
        _: Ref<IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        _: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        (self.during)();
        unsafe { *effect = self.effect };
        Ok(())
    }
}

/// Drops `data` on a TreeDrop over `Inner`; whether the plan ran and the effect its result got.
fn drop_through(
    planned: bool,
    effect: DROPEFFECT,
    data: &IDataObject,
) -> (bool, Option<DROPEFFECT>) {
    let got: Arc<Mutex<(bool, Option<DROPEFFECT>)>> = Arc::default();
    let g = got.clone();
    let plan: PlanDrop = Box::new(move |_, dest| {
        assert_eq!(dest, r"C:\dest");
        lock(&g).0 = true;
        let g = g.clone();
        Some(Box::new(move |e| lock(&g).1 = Some(e)))
    });
    let state = Arc::new(DropState {
        plan: Some(plan),
        ..Default::default()
    });
    // What the handler's OnDrop does with the folder the control drops on.
    let s = state.clone();
    let during: Box<dyn Fn() + Send + Sync> = Box::new(move || {
        if planned {
            let data = lock(&s.data)
                .clone()
                .and_then(|d| d.resolve().ok())
                .expect("the data is kept for OnDrop");
            let after = (s.plan.as_ref().unwrap())(&data, r"C:\dest".to_string());
            *lock(&s.after) = after;
        }
    });
    let inner: IDropTarget = Inner { during, effect }.into();
    let target: IDropTarget = TreeDrop {
        inner: AgileReference::new(&inner).unwrap(),
        state: state.clone(),
    }
    .into();
    let mut e = DROPEFFECT(7);
    unsafe { target.Drop(data, MODIFIERKEYS_FLAGS(0), POINTL::default(), &mut e) }.unwrap();
    assert!(
        lock(&state.data).is_none() && lock(&state.after).is_none(),
        "nothing is kept after the drop"
    );
    *lock(&got)
}

#[test]
fn a_tree_drop_reports_the_effect_the_control_had() {
    use windows::Win32::System::Ole::{DROPEFFECT_COPY, DROPEFFECT_MOVE, DROPEFFECT_NONE};
    let _l = crate::com::SHELL_UI.lock();
    let _c = ComInit::ole();
    let data = crate::dragdrop::data_object_of_paths(&[std::env::temp_dir()
        .to_string_lossy()
        .into_owned()])
    .unwrap();
    assert_eq!(
        drop_through(true, DROPEFFECT_MOVE, &data),
        (true, Some(DROPEFFECT_MOVE))
    );
    assert_eq!(
        drop_through(true, DROPEFFECT_COPY, &data),
        (true, Some(DROPEFFECT_COPY))
    );
    // A refused or cancelled drop reports NONE (the app records nothing for it).
    assert_eq!(
        drop_through(true, DROPEFFECT_NONE, &data),
        (true, Some(DROPEFFECT_NONE))
    );
    // No OnDrop (the control did not drop on a folder): no plan, nothing reported.
    assert_eq!(drop_through(false, DROPEFFECT_MOVE, &data), (false, None));
}

#[test]
fn the_tree_view_keeps_a_drop_target_with_or_without_a_plan() {
    let _l = crate::com::SHELL_UI.lock();
    let _c = ComInit::ole();
    let p = parent();
    let view = |pane: &TreePane| {
        unsafe { FindWindowExW(Some(pane.hwnd()), None, w!("SysTreeView32"), None) }.unwrap()
    };
    let pane = create(
        p,
        RECT400,
        false,
        false,
        Box::new(|_| {}),
        Some(Box::new(|_, _| None)),
    )
    .unwrap();
    // The control's own was revoked to make room for ours: a target is still there (revoking succeeds).
    assert!(unsafe { RevokeDragDrop(view(&pane)) }.is_ok());
    settle();
    drop(pane);
    let pane = create(p, RECT400, false, false, Box::new(|_| {}), None).unwrap();
    assert!(
        unsafe { RevokeDragDrop(view(&pane)) }.is_ok(),
        "the control's own target stays"
    );
    settle();
    drop(pane);
    unsafe { DestroyWindow(p).unwrap() };
}

#[test]
fn select_this_pc_does_not_fail() {
    let _l = crate::com::SHELL_UI.lock();
    let _c = ComInit::sta();
    let p = parent();
    let pane = create(p, RECT400, false, false, Box::new(|_| {}), None).unwrap();
    pane.select(
        &ShellFolder::parse("shell:MyComputerFolder").unwrap().pidl,
        true,
    )
    .unwrap();
    settle();
    drop(pane);
    unsafe { DestroyWindow(p).unwrap() };
}

/// The parsing name of the tree's selection.
fn selected(pane: &TreePane) -> String {
    unsafe {
        let a = pane.tree.GetSelectedItems().unwrap();
        take_cotaskmem_string(a.GetItemAt(0).unwrap().GetDisplayName(SIGDN_FILESYSPATH).unwrap())
    }
}

#[test]
fn select_opens_the_way_to_a_deep_folder() {
    let _l = crate::com::SHELL_UI.lock();
    let _c = ComInit::sta();
    let p = parent();
    // A folder no root shows until its parents are expanded; a hidden one only when the tree lists hidden folders.
    let windir = std::env::var("SystemRoot").unwrap();
    let deep = format!(r"{windir}\System32\drivers\etc");
    let pane = create(p, RECT400, false, false, Box::new(|_| {}), None).unwrap();
    pane.select(&ShellFolder::parse(&deep).unwrap().pidl, true).unwrap();
    assert!(
        selected(&pane).eq_ignore_ascii_case(&deep),
        "{}",
        selected(&pane)
    );
    settle();
    drop(pane);
    // The shell answers with long names; %TEMP% can be a short one (RUNNER~1 on CI).
    let temp = std::fs::canonicalize(std::env::temp_dir())
        .unwrap()
        .to_string_lossy()
        .trim_start_matches(r"\\?\")
        .to_string();
    let pane = create(p, RECT400, true, false, Box::new(|_| {}), None).unwrap();
    pane.select(&ShellFolder::parse(&temp).unwrap().pidl, true).unwrap();
    assert!(
        selected(&pane).eq_ignore_ascii_case(&temp),
        "{}",
        selected(&pane)
    );
    settle();
    drop(pane);
    unsafe { DestroyWindow(p).unwrap() };
}

#[test]
fn without_expand_only_a_shown_folder_is_selected() {
    let _l = crate::com::SHELL_UI.lock();
    let _c = ComInit::sta();
    let p = parent();
    let windir = std::env::var("SystemRoot").unwrap();
    let (sys, deep) = (
        format!(r"{windir}\System32"),
        format!(r"{windir}\System32\drivers\etc"),
    );
    let pidl = |s: &str| ShellFolder::parse(s).unwrap().pidl;
    let pane = create(p, RECT400, false, false, Box::new(|_| {}), None).unwrap();
    let sel = |pane: &TreePane| unsafe {
        pane.tree
            .GetSelectedItems()
            .ok()
            .and_then(|a| a.GetItemAt(0).ok())
            .and_then(|i| i.GetDisplayName(SIGDN_FILESYSPATH).ok())
            .map(|s| take_cotaskmem_string(s))
    };
    pane.select(&pidl(&deep), false).unwrap();
    let hidden = sel(&pane);
    // Opened once, then the way to it is collapsed again: it is in the tree but not shown.
    pane.select(&pidl(&deep), true).unwrap();
    let open = NSTCIS_EXPANDED.0 as u32;
    let sys_item = item_from_name(&format!(
        "::{{20D04FE0-3AEA-1069-A2D8-08002B30309D}}\\{sys}"
    ))
    .unwrap();
    unsafe { pane.tree.SetItemState(&sys_item, open, 0) }.unwrap();
    pane.select(&pidl(&windir), false).unwrap();
    let shown = sel(&pane);
    pane.select(&pidl(&deep), false).unwrap();
    let collapsed = sel(&pane);
    settle();
    drop(pane);
    unsafe { DestroyWindow(p).unwrap() };
    assert!(
        !hidden.as_deref().is_some_and(|s| s.eq_ignore_ascii_case(&deep)),
        "a folder no expanded parent shows: {hidden:?}"
    );
    assert!(
        shown.as_deref().is_some_and(|s| s.eq_ignore_ascii_case(&windir)),
        "a shown folder is selected: {shown:?}"
    );
    assert_eq!(
        collapsed, None,
        "under a collapsed folder: the folder left before is no longer selected"
    );
}

#[test]
fn without_expand_a_folder_the_tree_cannot_show_clears_the_selection() {
    let _l = crate::com::SHELL_UI.lock();
    let _c = ComInit::sta();
    let p = parent();
    let windir = std::env::var("SystemRoot").unwrap();
    let pane = create(p, RECT400, false, false, Box::new(|_| {}), None).unwrap();
    pane.select(&ShellFolder::parse(&windir).unwrap().pidl, true).unwrap();
    let count = |pane: &TreePane| unsafe {
        pane.tree.GetSelectedItems().and_then(|a| a.GetCount()).unwrap_or(0)
    };
    let before = count(&pane);
    // Control Panel: under the desktop, which is no root here, so under nothing the tree holds.
    pane.select(
        &ShellFolder::parse("::{26EE0668-A00A-44D7-9371-BEB064C98683}").unwrap().pidl,
        false,
    )
    .unwrap();
    let after = count(&pane);
    settle();
    drop(pane);
    unsafe { DestroyWindow(p).unwrap() };
    assert_eq!((before, after), (1, 0));
}

#[test]
fn only_quick_local_paths_expand_and_only_with_the_option() {
    let fixed = |_: &str| 3;
    let plain = |_: &str| false;
    assert!(may_expand(true, r"C:\a\b", fixed, plain));
    assert!(
        may_expand(true, r"C:\", fixed, |_| unreachable!()),
        "a drive root has no ancestor to ask about"
    );
    for root in [
        "",
        "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}",
        "::{679f85cb-0220-4080-b29b-5540cc05aab6}",
    ] {
        assert!(
            may_expand(true, root, |_| unreachable!(), plain),
            "a quick virtual root: {root:?}"
        );
    }
    for deep in [
        r"::{20D04FE0-3AEA-1069-A2D8-08002B30309D}\\?\usb#vid_04e8&pid_6860#phone",
        r"::{031E4825-7B94-4DC3-B131-E946B44C8DD5}\Documents.library-ms",
    ] {
        assert!(
            !may_expand(true, deep, |_| unreachable!(), plain),
            "a virtual folder below one: {deep}"
        );
    }
    assert!(may_expand(true, r"R:\x", |_| 6, plain), "a RAM disk");
    assert!(
        !may_expand(false, r"C:\a\b", fixed, plain),
        "Explorer's option off"
    );
    assert!(!may_expand(false, "", fixed, plain));
    for remote in [4, 2, 5, 0, 1] {
        assert!(
            !may_expand(true, r"Z:\share\deep", |_| remote, plain),
            "drive type {remote}"
        );
    }
    assert!(
        !may_expand(true, r"\\server\share\x", |_| unreachable!(), plain),
        "UNC: never asked"
    );
    // A junction, symbolic link or mount point on the way (or the folder itself): asked root first, and nothing
    // past the first one is asked (that would go through the link).
    let asked = std::cell::RefCell::new(Vec::new());
    let link_at_a = |p: &str| {
        asked.borrow_mut().push(p.to_string());
        p.eq_ignore_ascii_case(r"C:\a")
    };
    assert!(!may_expand(true, r"C:\a\b\c", fixed, link_at_a));
    assert_eq!(*asked.borrow(), [r"C:\a"]);
    assert!(
        !may_expand(true, r"C:\x\link", fixed, |p| p.ends_with("link")),
        "the folder itself"
    );
    assert_eq!(
        drive_type(&std::env::var("SystemDrive").unwrap_or("C:".into()).replace(':', ":\\")),
        3
    );
}

#[test]
fn a_junction_reads_as_a_reparse_point_and_a_plain_folder_does_not() {
    let dir = std::env::temp_dir().join(format!("rexplorer-reparse-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("real")).unwrap();
    let link = dir.join("link");
    let made = std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(&link)
        .arg(dir.join("real"))
        .output()
        .is_ok_and(|o| o.status.success());
    let (plain, junction) = (
        is_reparse_point(&dir.join("real").to_string_lossy()),
        is_reparse_point(&link.to_string_lossy()),
    );
    let missing = is_reparse_point(&dir.join("missing").to_string_lossy());
    let _ = std::fs::remove_dir(&link);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!plain);
    assert!(missing, "unreadable counts as one: never expanded");
    assert!(!made || junction, "a junction");
}
