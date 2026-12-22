use std::sync::Arc;

use windows::Win32::System::SystemServices::MK_LBUTTON;
use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};

use super::*;
use crate::com::ComInit;

/// A DROPFILES header with `start` and `wide`, then `list` as is.
fn dropfiles(start: u32, wide: bool, list: &[u8]) -> Vec<u8> {
    let mut b = vec![0u8; 20];
    b[..4].copy_from_slice(&start.to_le_bytes());
    b[16] = wide as u8;
    b.extend_from_slice(list);
    b
}

fn wide(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

#[test]
fn parse_dropfiles_reads_a_wide_list() {
    let block = dropfiles(20, true, &wide("C:\\a.txt\0D:\\b \u{e9}\0\0"));
    assert_eq!(parse_dropfiles(&block), ["C:\\a.txt", "D:\\b \u{e9}"]);
    assert_eq!(
        parse_dropfiles(&dropfiles(20, false, b"C:\\a\0C:\\b\0\0")),
        ["C:\\a", "C:\\b"]
    );
}

#[test]
fn parse_dropfiles_rejects_a_bad_offset() {
    let list = wide("C:\\a\0\0");
    let len = 20 + list.len() as u32;
    assert!(
        parse_dropfiles(&dropfiles(len, true, &list)).is_empty(),
        "offset at the end"
    );
    assert!(
        parse_dropfiles(&dropfiles(u32::MAX, true, &list)).is_empty(),
        "offset past the end"
    );
    assert!(
        parse_dropfiles(&dropfiles(19, true, &list)).is_empty(),
        "offset inside the header"
    );
    assert!(parse_dropfiles(&dropfiles(0, true, &list)).is_empty());
    assert!(
        parse_dropfiles(&[0u8; 19]).is_empty(),
        "shorter than the header"
    );
}

#[test]
fn parse_dropfiles_stops_at_the_block_end() {
    assert_eq!(
        parse_dropfiles(&dropfiles(20, true, &wide("C:\\a\0C:\\partial"))),
        ["C:\\a"]
    );
    assert!(parse_dropfiles(&dropfiles(20, true, &wide("C:\\nothing ends"))).is_empty());
    let mut odd = wide("C:\\a\0C:\\b\0");
    odd.push(b'x');
    assert_eq!(
        parse_dropfiles(&dropfiles(20, true, &odd)),
        ["C:\\a", "C:\\b"]
    );
}

#[test]
fn parse_dropfiles_caps_the_count() {
    let list = wide(&"a\0".repeat(70_000));
    let paths = parse_dropfiles(&dropfiles(20, true, &list));
    assert_eq!(paths.len(), MAX_DROP_FILES);
    assert_eq!(MAX_DROP_FILES, 65_536);
}

struct Fixture(std::path::PathBuf);
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The drag image helper every DropForwarder holds is one process-wide object (the app drives it from its UI
/// thread only); test threads using it at once corrupt the heap inside shell32. Held for a whole test.
static HELPER: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn one_helper_user() -> std::sync::MutexGuard<'static, ()> {
    HELPER.lock().unwrap_or_else(|e| e.into_inner())
}

fn fixture(tag: &str) -> Fixture {
    let dir = std::env::temp_dir().join(format!("rexplorer-dragdrop-{}-{tag}", std::process::id()));
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("a.txt"), b"x").unwrap();
    // The shell answers with long names; %TEMP% can be a short one (RUNNER~1 on CI).
    let long = std::fs::canonicalize(&dir).unwrap();
    Fixture(std::path::PathBuf::from(
        long.to_string_lossy().trim_start_matches(r"\\?\"),
    ))
}

/// A shell target whose Drop pumps messages (the right-drag menu, a copy's progress) while another drag
/// reaches the same window.
#[implement(IDropTarget)]
struct Pumping(Arc<Mutex<Option<AgileReference<IDropTarget>>>>);

impl IDropTarget_Impl for Pumping_Impl {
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
        data: Ref<IDataObject>,
        keys: MODIFIERKEYS_FLAGS,
        _: &POINTL,
        _: *mut DROPEFFECT,
    ) -> Result<()> {
        let fwd = lock(&self.0).clone().unwrap().resolve().unwrap();
        let mut effect = DROPEFFECT_COPY;
        unsafe {
            fwd.DragEnter(data.as_ref(), keys, POINTL { x: 300, y: 0 }, &mut effect)?;
            fwd.DragLeave()
        }
    }
}

#[test]
fn forwarder_survives_a_drag_during_drop() {
    let _one = one_helper_user();
    let _c = ComInit::ole();
    let fx = fixture("reenter");
    let f = ShellFolder::parse(fx.0.to_str().unwrap()).unwrap();
    let items = f.enumerate().unwrap();
    let data = data_object(
        &f,
        &[items.iter().find(|i| !i.is_folder()).unwrap()],
        HWND::default(),
    )
    .unwrap();
    let slot = Arc::new(Mutex::new(None));
    let inner: IDropTarget = Pumping(slot.clone()).into();
    let inner = AgileReference::new(&inner).unwrap();
    let fwd: IDropTarget = DropForwarder::new(
        HWND::default(),
        Box::new(move |p| (p.x < 100).then(|| inner.resolve().ok()).flatten()),
    )
    .into();
    *lock(&slot) = Some(AgileReference::new(&fwd).unwrap());
    let keys = MODIFIERKEYS_FLAGS(MK_LBUTTON.0);
    let mut effect = DROPEFFECT_COPY;
    unsafe {
        fwd.DragEnter(&data, keys, POINTL { x: 0, y: 0 }, &mut effect).unwrap();
        fwd.Drop(&data, keys, POINTL { x: 0, y: 0 }, &mut effect).unwrap();
    }
    lock(&slot).take();
}

/// A shell target that only notes its Drop.
#[implement(IDropTarget)]
struct Recorder(Arc<Mutex<Vec<&'static str>>>);

impl IDropTarget_Impl for Recorder_Impl {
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
        _: *mut DROPEFFECT,
    ) -> Result<()> {
        lock(&self.0).push("target");
        Ok(())
    }
}

#[test]
fn forwarder_calls_the_drop_hook_before_the_target() {
    let _one = one_helper_user();
    let _c = ComInit::ole();
    let fx = fixture("onDrop");
    let f = ShellFolder::parse(fx.0.to_str().unwrap()).unwrap();
    let items = f.enumerate().unwrap();
    let data = data_object(
        &f,
        &[items.iter().find(|i| !i.is_folder()).unwrap()],
        HWND::default(),
    )
    .unwrap();
    let log = Arc::new(Mutex::new(Vec::new()));
    let inner: IDropTarget = Recorder(log.clone()).into();
    let log2 = log.clone();
    let inner = AgileReference::new(&inner).unwrap();
    let fwd: IDropTarget = DropForwarder {
        on_drop: Some(Box::new(move |_, _| {
            lock(&log2).push("hook");
            let log3 = log2.clone();
            // Runs after the target, with the effect it left.
            Some(Box::new(move |e: DROPEFFECT| {
                lock(&log3).push(if e == DROPEFFECT_LINK {
                    "after link"
                } else {
                    "after"
                })
            }) as AfterDrop)
        })),
        ..DropForwarder::new(
            HWND::default(),
            Box::new(move |p| (p.x < 100).then(|| inner.resolve().ok()).flatten()),
        )
    }
    .into();
    let keys = MODIFIERKEYS_FLAGS(MK_LBUTTON.0);
    let mut effect = DROPEFFECT_COPY;
    unsafe {
        fwd.DragEnter(&data, keys, POINTL { x: 0, y: 0 }, &mut effect).unwrap();
        effect = DROPEFFECT_LINK;
        fwd.Drop(&data, keys, POINTL { x: 0, y: 0 }, &mut effect).unwrap();
    }
    assert_eq!(*lock(&log), ["hook", "target", "after link"]);
    lock(&log).clear();
    unsafe {
        fwd.DragEnter(&data, keys, POINTL { x: 300, y: 0 }, &mut effect).unwrap();
        fwd.Drop(&data, keys, POINTL { x: 300, y: 0 }, &mut effect).unwrap();
    }
    assert!(lock(&log).is_empty());
}

#[test]
fn forwarder_scrolls_before_it_looks_the_target_up_again() {
    let _one = one_helper_user();
    let _c = ComInit::ole();
    let fx = fixture("scroll");
    let f = ShellFolder::parse(fx.0.to_str().unwrap()).unwrap();
    let items = f.enumerate().unwrap();
    let data = data_object(
        &f,
        &[items.iter().find(|i| !i.is_folder()).unwrap()],
        HWND::default(),
    )
    .unwrap();
    let log = Arc::new(Mutex::new(Vec::new()));
    let inner: IDropTarget = Recorder(log.clone()).into();
    let (pick_log, ask_log) = (log.clone(), log.clone());
    let inner = AgileReference::new(&inner).unwrap();
    let fwd: IDropTarget = DropForwarder {
        scroll: Some(Box::new(move |p| {
            lock(&ask_log).push("asked");
            let run_log = ask_log.clone();
            (p.y > 100).then(|| {
                Box::new(move || lock(&run_log).push("scrolled")) as Box<dyn FnOnce() + Send + Sync>
            })
        })),
        ..DropForwarder::new(
            HWND::default(),
            Box::new(move |_| {
                lock(&pick_log).push("pick");
                inner.resolve().ok()
            }),
        )
    }
    .into();
    let keys = MODIFIERKEYS_FLAGS(MK_LBUTTON.0);
    let mut effect = DROPEFFECT_COPY;
    unsafe {
        fwd.DragEnter(&data, keys, POINTL { x: 0, y: 0 }, &mut effect).unwrap();
        lock(&log).clear();
        fwd.DragOver(keys, POINTL { x: 0, y: 200 }, &mut effect).unwrap();
        assert_eq!(*lock(&log), ["asked", "scrolled", "pick"]);
        lock(&log).clear();
        fwd.DragOver(keys, POINTL { x: 0, y: 5 }, &mut effect).unwrap();
        assert_eq!(*lock(&log), ["asked", "pick"]);
        fwd.DragLeave().unwrap();
    }
}

/// A shell target that answers `effect` everywhere; `refuse` fails its DragEnter.
#[implement(IDropTarget)]
struct Answers(DROPEFFECT, bool);

impl IDropTarget_Impl for Answers_Impl {
    fn DragEnter(
        &self,
        _: Ref<IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        _: &POINTL,
        e: *mut DROPEFFECT,
    ) -> Result<()> {
        unsafe { *e = self.0 };
        if self.1 {
            Err(windows::Win32::Foundation::E_FAIL.into())
        } else {
            Ok(())
        }
    }
    fn DragOver(&self, _: MODIFIERKEYS_FLAGS, _: &POINTL, e: *mut DROPEFFECT) -> Result<()> {
        unsafe { *e = self.0 };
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
        e: *mut DROPEFFECT,
    ) -> Result<()> {
        unsafe { *e = self.0 };
        Ok(())
    }
}

#[test]
fn forwarder_marks_only_a_target_that_takes_the_drop_and_clears_it_on_every_way_out() {
    let _one = one_helper_user();
    let _c = ComInit::ole();
    let fx = fixture("mark");
    let f = ShellFolder::parse(fx.0.to_str().unwrap()).unwrap();
    let items = f.enumerate().unwrap();
    let data = data_object(
        &f,
        &[items.iter().find(|i| !i.is_folder()).unwrap()],
        HWND::default(),
    )
    .unwrap();
    // x < 100 takes the drop, 100..200 refuses it (NONE), 200..300 fails its DragEnter, beyond: no target.
    let (takes, refuses, fails): (IDropTarget, IDropTarget, IDropTarget) = (
        Answers(DROPEFFECT_COPY, false).into(),
        Answers(DROPEFFECT_NONE, false).into(),
        Answers(DROPEFFECT_COPY, true).into(),
    );
    let log = Arc::new(Mutex::new(Vec::<Option<i32>>::new()));
    let seen = log.clone();
    let (takes, refuses, fails) = (
        AgileReference::new(&takes).unwrap(),
        AgileReference::new(&refuses).unwrap(),
        AgileReference::new(&fails).unwrap(),
    );
    let fwd: IDropTarget = DropForwarder {
        mark: Some(Box::new(move |p| lock(&seen).push(p.map(|p| p.x)))),
        ..DropForwarder::new(
            HWND::default(),
            Box::new(move |p| match p.x {
                0..100 => takes.resolve().ok(),
                100..200 => refuses.resolve().ok(),
                200..300 => fails.resolve().ok(),
                _ => None,
            }),
        )
    }
    .into();
    let keys = MODIFIERKEYS_FLAGS(MK_LBUTTON.0);
    let mut effect = DROPEFFECT_COPY;
    let last = || *lock(&log).last().unwrap();
    unsafe {
        fwd.DragEnter(&data, keys, POINTL { x: 10, y: 0 }, &mut effect).unwrap();
        assert_eq!(last(), Some(10), "a target that takes it is marked at once");
        fwd.DragOver(keys, POINTL { x: 20, y: 0 }, &mut effect).unwrap();
        assert_eq!(last(), Some(20));
        fwd.DragOver(keys, POINTL { x: 150, y: 0 }, &mut effect).unwrap();
        assert_eq!(last(), None, "a target that refuses it is not");
        fwd.DragOver(keys, POINTL { x: 10, y: 0 }, &mut effect).unwrap();
        assert!(fwd.DragOver(keys, POINTL { x: 250, y: 0 }, &mut effect).is_err());
        assert_eq!(last(), None, "a failing DragEnter leaves no mark");
        fwd.DragOver(keys, POINTL { x: 400, y: 0 }, &mut effect).unwrap();
        assert_eq!(last(), None, "no target");
        fwd.DragOver(keys, POINTL { x: 30, y: 0 }, &mut effect).unwrap();
        assert_eq!(last(), Some(30));
        fwd.DragLeave().unwrap();
        assert_eq!(last(), None, "leave (and Esc, which ends as a leave)");
        fwd.DragEnter(&data, keys, POINTL { x: 40, y: 0 }, &mut effect).unwrap();
        assert_eq!(last(), Some(40));
        fwd.Drop(&data, keys, POINTL { x: 40, y: 0 }, &mut effect).unwrap();
        assert_eq!(last(), None, "drop");
    }
}

#[test]
fn edge_zone_has_an_inner_and_an_outer_half() {
    // 96 DPI: zones of 24 px, outer half 12 px.
    assert_eq!(
        [
            edge_zone(0, 400, 96),
            edge_zone(11, 400, 96),
            edge_zone(12, 400, 96),
            edge_zone(23, 400, 96),
            edge_zone(24, 400, 96)
        ],
        [-2, -2, -1, -1, 0]
    );
    assert_eq!(
        [
            edge_zone(375, 400, 96),
            edge_zone(376, 400, 96),
            edge_zone(387, 400, 96),
            edge_zone(388, 400, 96),
            edge_zone(399, 400, 96)
        ],
        [0, 1, 1, 2, 2]
    );
    assert_eq!(edge_zone(-5, 400, 96), -2, "past the top edge");
    assert_eq!(edge_zone(405, 400, 96), 2, "past the bottom edge");
    assert_eq!(edge_zone(200, 400, 96), 0);
}

#[test]
fn edge_zone_scales_with_dpi_and_needs_room() {
    assert_eq!(edge_zone(40, 400, 192), -1, "48 px at 200%");
    assert_eq!(edge_zone(40, 400, 96), 0);
    assert_eq!(edge_zone(10, 71, 96), 0, "no middle left");
    assert_eq!(edge_zone(10, 72, 96), -2);
    assert_eq!(edge_zone(0, 0, 96), 0);
}

#[test]
fn edge_scroll_waits_300_ms_then_steps_every_60() {
    use std::time::{Duration, Instant};
    let t0 = Instant::now();
    let at = |ms| t0 + Duration::from_millis(ms);
    let mut s = EdgeScroll::default();
    let got: Vec<i32> = [0, 100, 299, 300, 330, 360, 420, 480]
        .iter()
        .map(|&ms| s.step(1, at(ms)))
        .collect();
    assert_eq!(got, [0, 0, 0, 1, 0, 1, 1, 1]);
    assert_eq!(
        s.step(2, at(540)),
        2,
        "the outer half keeps the dwell and doubles the rows"
    );
    assert_eq!(s.step(0, at(600)), 0, "leaving the zone resets");
    assert_eq!(s.step(1, at(610)), 0);
    assert_eq!(s.step(1, at(900)), 0);
    assert_eq!(s.step(1, at(911)), 1);
    assert_eq!(s.step(-1, at(980)), 0, "the other edge starts over");
    assert_eq!(s.step(-1, at(1290)), -1);
    assert_eq!(s.step(-1, at(2000)), 0, "a long silence is another drag");
}

#[test]
fn data_object_exposes_hdrop() {
    let _c = ComInit::ole();
    let fx = fixture("hdrop");
    let f = ShellFolder::parse(fx.0.to_str().unwrap()).unwrap();
    let items = f.enumerate().unwrap();
    let file = items.iter().find(|i| !i.is_folder()).unwrap();
    let data = data_object(&f, &[file], HWND::default()).unwrap();
    let fmt = FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    assert!(unsafe { data.QueryGetData(&fmt) }.is_ok());
    // What browsers and chat apps read: the DROPFILES block lists exactly the dragged path.
    let mut medium = unsafe { data.GetData(&fmt) }.unwrap();
    let hdrop = HDROP(unsafe { medium.u.hGlobal }.0);
    let n = unsafe { DragQueryFileW(hdrop, u32::MAX, None) };
    let mut buf = [0u16; 512];
    let len = unsafe { DragQueryFileW(hdrop, 0, Some(&mut buf)) } as usize;
    unsafe { ReleaseStgMedium(&mut medium) };
    assert_eq!(n, 1);
    assert_eq!(
        String::from_utf16_lossy(&buf[..len]),
        fx.0.join("a.txt").to_str().unwrap()
    );
}

#[test]
fn cut_effect_is_move_only() {
    assert!(is_move(2));
    assert!([5, 1, 3, 0].into_iter().all(|e| !is_move(e)));
}

#[test]
fn drag_note_skips_applied_drops() {
    assert_eq!(drag_note(&Ok(DROPEFFECT_COPY), 0, true, 5), None);
    assert_eq!(
        drag_note(&Ok(DROPEFFECT_NONE), 0, false, 3).as_deref(),
        Some("drag no effect; button down at start: false; 3 ms")
    );
    // An optimized move: the target moved the files and said so only in "Performed DropEffect".
    assert_eq!(
        drag_note(&Ok(DROPEFFECT_NONE), DROPEFFECT_MOVE.0, true, 3),
        None
    );
    let n = drag_note(
        &Err(windows::Win32::Foundation::E_UNEXPECTED.into()),
        DROPEFFECT_MOVE.0,
        true,
        9,
    )
    .unwrap();
    assert!(
        n.starts_with("drag failed: ")
            && n.contains("0x8000FFFF")
            && n.ends_with("; button down at start: true; 9 ms"),
        "{n}"
    );
}

#[test]
fn cut_paths_reads_a_move_data_object() {
    let _c = ComInit::ole();
    let fx = fixture("cut");
    let f = ShellFolder::parse(fx.0.to_str().unwrap()).unwrap();
    let items = f.enumerate().unwrap();
    let file = items.iter().find(|i| !i.is_folder()).unwrap();
    let data = data_object(&f, &[file], HWND::default()).unwrap();
    assert!(cut_paths(&data).is_empty(), "no effect means not a cut");
    // The effects to_clipboard writes for a cut and a copy.
    set_dword_format(&data, w!("Preferred DropEffect"), DROPEFFECT_MOVE.0).unwrap();
    assert_eq!(cut_paths(&data), [fx.0.join("a.txt").to_str().unwrap()]);
    set_dword_format(
        &data,
        w!("Preferred DropEffect"),
        DROPEFFECT_COPY.0 | DROPEFFECT_LINK.0,
    )
    .unwrap();
    assert!(cut_paths(&data).is_empty());
}

#[test]
fn performed_effect_reads_the_target_report() {
    let _c = ComInit::ole();
    let fx = fixture("performed");
    let f = ShellFolder::parse(fx.0.to_str().unwrap()).unwrap();
    let items = f.enumerate().unwrap();
    let data = data_object(
        &f,
        &[items.iter().find(|i| !i.is_folder()).unwrap()],
        HWND::default(),
    )
    .unwrap();
    assert_eq!(performed_effect(&data), 0, "nothing reported yet");
    set_dword_format(&data, w!("Performed DropEffect"), DROPEFFECT_MOVE.0).unwrap();
    assert_eq!(performed_effect(&data), DROPEFFECT_MOVE.0);
}

#[test]
fn data_object_of_paths_spans_folders() {
    let _c = ComInit::ole();
    let fx = fixture("multi");
    std::fs::write(fx.0.join("sub").join("b.txt"), b"y").unwrap();
    let paths = vec![
        fx.0.join("a.txt").to_str().unwrap().to_string(),
        fx.0.join("sub").join("b.txt").to_str().unwrap().to_string(),
    ];
    assert_eq!(hdrop_paths(&data_object_of_paths(&paths).unwrap()), paths);
}

#[test]
fn pidl_drop_target_accepts_a_file() {
    let _c = ComInit::ole();
    let fx = fixture("pidltarget");
    let f = ShellFolder::parse(fx.0.to_str().unwrap()).unwrap();
    let sub = ShellFolder::parse(fx.0.join("sub").to_str().unwrap()).unwrap();
    let items = f.enumerate().unwrap();
    let file = items.iter().find(|i| !i.is_folder()).unwrap();
    let data = data_object(&f, &[file], HWND::default()).unwrap();
    let t = pidl_drop_target(&sub.pidl, HWND::default()).unwrap();
    let mut effect = DROPEFFECT_COPY | DROPEFFECT_MOVE;
    unsafe {
        t.DragEnter(
            &data,
            MODIFIERKEYS_FLAGS(MK_LBUTTON.0),
            POINTL { x: 0, y: 0 },
            &mut effect,
        )
        .unwrap();
        assert!(effect.0 & (DROPEFFECT_COPY | DROPEFFECT_MOVE).0 != 0);
        t.DragLeave().unwrap();
    }
}

#[test]
fn drop_targets_build() {
    let _c = ComInit::ole();
    let fx = fixture("targets");
    let f = ShellFolder::parse(fx.0.to_str().unwrap()).unwrap();
    let items = f.enumerate().unwrap();
    let sub = items.iter().find(|i| i.is_folder()).unwrap();
    assert!(folder_drop_target(&f, HWND::default()).is_ok());
    assert!(item_drop_target(&f, sub, HWND::default()).is_ok());
}

#[test]
fn forwarder_switches_targets() {
    let _one = one_helper_user();
    let _c = ComInit::ole();
    let fx = fixture("fwd");
    let f = ShellFolder::parse(fx.0.to_str().unwrap()).unwrap();
    let items = f.enumerate().unwrap();
    let file = items.iter().find(|i| !i.is_folder()).unwrap();
    let data = data_object(&f, &[file], HWND::default()).unwrap();
    let target = folder_drop_target(&f, HWND::default()).unwrap();
    let target = AgileReference::new(&target).unwrap();
    let fwd: IDropTarget = DropForwarder::new(
        HWND::default(),
        Box::new(move |p| (p.x < 100).then(|| target.resolve().ok()).flatten()),
    )
    .into();
    let keys = MODIFIERKEYS_FLAGS(MK_LBUTTON.0);
    let mut effect = DROPEFFECT_COPY | DROPEFFECT_MOVE;
    unsafe {
        fwd.DragEnter(&data, keys, POINTL { x: 10, y: 0 }, &mut effect).unwrap();
        fwd.DragOver(keys, POINTL { x: 20, y: 0 }, &mut effect).unwrap();
        fwd.DragOver(keys, POINTL { x: 200, y: 0 }, &mut effect).unwrap();
        assert_eq!(effect, DROPEFFECT_NONE);
        fwd.DragOver(keys, POINTL { x: 30, y: 0 }, &mut effect).unwrap();
        fwd.DragLeave().unwrap();
        effect = DROPEFFECT_COPY;
        fwd.DragEnter(&data, keys, POINTL { x: 300, y: 0 }, &mut effect).unwrap();
        assert_eq!(effect, DROPEFFECT_NONE);
        fwd.DragLeave().unwrap();
        // No target there: runs the drag image helper path without any file operation.
        effect = DROPEFFECT_COPY;
        fwd.DragEnter(&data, keys, POINTL { x: 300, y: 0 }, &mut effect).unwrap();
        fwd.Drop(&data, keys, POINTL { x: 300, y: 0 }, &mut effect).unwrap();
        assert_eq!(effect, DROPEFFECT_NONE);
    }
}

#[test]
fn position_target_moves_nothing() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let t = position_target(Box::new(move |pt| lock(&log).push((pt.x, pt.y))));
    let keys = MODIFIERKEYS_FLAGS(0);
    let mut e = DROPEFFECT_COPY;
    unsafe {
        t.DragEnter(None, keys, POINTL { x: 5, y: 6 }, &mut e).unwrap();
        assert_eq!(e, DROPEFFECT_MOVE);
        e = DROPEFFECT_COPY;
        t.DragOver(keys, POINTL { x: 5, y: 6 }, &mut e).unwrap();
        assert_eq!(e, DROPEFFECT_MOVE);
        t.Drop(None, keys, POINTL { x: 7, y: 8 }, &mut e).unwrap();
        assert_eq!(e, DROPEFFECT_NONE);
    }
    assert_eq!(*lock(&seen), [(7, 8)]);
}
