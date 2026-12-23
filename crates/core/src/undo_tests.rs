use windows::Win32::Foundation::{ERROR_FILENAME_EXCED_RANGE, ERROR_INVALID_NAME};

use super::*;
use crate::com::ComInit;

fn s(p: &str) -> String {
    p.to_string()
}

// Held by every test that runs the shell's file operations or the bin's undelete: one at a time, so the copy
// engine's windows a test waits for, answers or closes (tests/common/dialogs.rs) are its own.
use crate::com::SHELL_UI as SHELL;

/// Takes `pairs` (original, bin item) back out of the user's Recycle Bin when the test ends, however it ends.
struct OutOfBin(Vec<(String, String)>);
impl Drop for OutOfBin {
    fn drop(&mut self) {
        restore(HWND::default(), &self.0);
    }
}

/// Declare it after the fixture: it runs first, while the folders to restore into still exist.
fn out_of_bin(ops: &[Op]) -> OutOfBin {
    OutOfBin(
        ops.iter()
            .flat_map(|op| {
                if let Op::Recycled(v) = op {
                    v.clone()
                } else {
                    Vec::new()
                }
            })
            .collect(),
    )
}

struct Fixture(std::path::PathBuf);
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn fixture(tag: &str) -> Fixture {
    let dir = std::env::temp_dir().join(format!("rexplorer-undo-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // The long spelling, as the engine reports paths back: a hosted runner's temp folder is `C:\Users\RUNNER~1\...`.
    Fixture(long_path(&dir.to_string_lossy()).into())
}

fn p(dir: &Path, n: &str) -> String {
    dir.join(n).to_string_lossy().into_owned()
}

/// A fixture with `src\x.txt` ("hello") and an empty `dst`: (fixture, source, dst folder).
fn transfer_fixture(tag: &str) -> (Fixture, String, String) {
    let fx = fixture(tag);
    std::fs::create_dir_all(fx.0.join("src")).unwrap();
    std::fs::create_dir_all(fx.0.join("dst")).unwrap();
    let src = p(&fx.0, "src\\x.txt");
    std::fs::write(&src, "hello").unwrap();
    let dst = p(&fx.0, "dst");
    (fx, src, dst)
}

#[test]
fn could_be_takes_the_shells_names_for_a_copy() {
    for n in ["x.txt", "X.TXT", "x (2).txt", "x - Copy.txt", "x - copia (3).txt"] {
        assert!(could_be(&n.to_lowercase(), "x.txt", false), "{n}");
    }
    for n in ["xy.txt", "x (2).doc", "x.txt.bak", "y.txt", "x final.txt"] {
        assert!(!could_be(&n.to_lowercase(), "x.txt", false), "{n}");
    }
    // A folder's dot is part of its name.
    assert!(could_be("a.b (2)", "a.b", true));
    assert!(!could_be("a (2).b", "a.b", true));
    assert!(!could_be("a.b backup", "a.b", true));
    assert!(could_be("makefile (2)", "makefile", false));
    assert!(could_be(".gitignore (2)", ".gitignore", false));
}

/// `landed` against its destination as it is now.
fn landed_now(s: &Sent, claimed: &[String]) -> Option<String> {
    landed(s, &names_lower(&s.dest), claimed)
}

#[test]
fn plan_transfer_reads_sources_and_taken_names() {
    let (fx, src, dst) = transfer_fixture("plan");
    std::fs::write(p(&fx.0, "dst\\x.txt"), "theirs").unwrap();
    std::fs::write(p(&fx.0, "dst\\y.txt"), "other").unwrap();
    let got = plan_transfer(&[src.clone(), p(&fx.0, "src\\gone.txt"), s("C:\\")], &dst);
    assert_eq!(got.len(), 1, "a gone source and a drive root give nothing");
    assert_eq!(
        (
            got[0].from.as_str(),
            got[0].dest.as_str(),
            got[0].taken.clone()
        ),
        (src.as_str(), dst.as_str(), vec![s("x.txt")])
    );
    assert!(matches!(got[0].was, Was::File(5, _, Some(_))));
    assert!(plan_transfer(&[src], &p(&fx.0, "missing")).is_empty());
}

#[test]
fn plan_transfer_of_nothing_is_empty() {
    let (_fx, _, dst) = transfer_fixture("plan-none");
    assert!(plan_transfer(&[], &dst).is_empty());
    // Unreachable (TEST-NET-1): with no sources the folder is never read, so this returns at once.
    let at = std::time::Instant::now();
    assert!(plan_transfer(&[], r"\\192.0.2.1\share").is_empty());
    assert!(at.elapsed() < std::time::Duration::from_millis(500));
}

#[test]
fn landed_finds_a_plain_copy_and_a_keep_both_copy() {
    let (fx, src, dst) = transfer_fixture("landed");
    let plan = plan_transfer(std::slice::from_ref(&src), &dst);
    std::fs::copy(&src, p(&fx.0, "dst\\x.txt")).unwrap();
    assert_eq!(landed_now(&plan[0], &[]), Some(p(&fx.0, "dst\\x.txt")));
    // "Keep both" (a Spanish Windows names a copy into its own folder "x - copia.txt"): the shell's name, not the planned one.
    let plan = plan_transfer(std::slice::from_ref(&src), &dst);
    std::fs::copy(&src, p(&fx.0, "dst\\x - copia.txt")).unwrap();
    assert_eq!(
        landed_now(&plan[0], &[]),
        Some(p(&fx.0, "dst\\x - copia.txt"))
    );
}

#[test]
fn landed_refuses_what_it_cannot_prove() {
    let (fx, src, dst) = transfer_fixture("refuse");
    std::fs::write(p(&fx.0, "dst\\x.txt"), "theirs").unwrap();
    let plan = plan_transfer(std::slice::from_ref(&src), &dst);
    // Skip at the conflict: nothing new, and the file that was there is not ours.
    assert_eq!(landed_now(&plan[0], &[]), None);
    // Replace, which may leave the name in another case: still the file that was there.
    std::fs::remove_file(p(&fx.0, "dst\\x.txt")).unwrap();
    std::fs::copy(&src, p(&fx.0, "dst\\X.TXT")).unwrap();
    assert_eq!(landed_now(&plan[0], &[]), None);
    std::fs::remove_file(p(&fx.0, "dst\\X.TXT")).unwrap();
    std::fs::write(p(&fx.0, "dst\\x.txt"), "theirs").unwrap();
    // A new file of a fitting name with other content is somebody else's.
    std::fs::write(p(&fx.0, "dst\\x (2).txt"), "not hello").unwrap();
    assert_eq!(landed_now(&plan[0], &[]), None);
    // Two new copies: which one is ours cannot be told.
    std::fs::copy(&src, p(&fx.0, "dst\\x (3).txt")).unwrap();
    std::fs::copy(&src, p(&fx.0, "dst\\x (4).txt")).unwrap();
    assert_eq!(landed_now(&plan[0], &[]), None);
    // One of them claimed by another source of the same transfer leaves the other.
    assert_eq!(
        landed_now(&plan[0], &[p(&fx.0, "dst\\x (3).txt")]),
        Some(p(&fx.0, "dst\\x (4).txt"))
    );
}

#[test]
fn landed_finds_a_moved_source_by_what_it_held() {
    let (fx, src, dst) = transfer_fixture("landedmove");
    std::fs::write(p(&fx.0, "dst\\x.txt"), "theirs").unwrap();
    let plan = plan_transfer(std::slice::from_ref(&src), &dst);
    std::fs::rename(&src, p(&fx.0, "dst\\x (2).txt")).unwrap();
    assert_eq!(landed_now(&plan[0], &[]), Some(p(&fx.0, "dst\\x (2).txt")));
    // A folder lands under its own name.
    std::fs::create_dir_all(fx.0.join("src\\sub")).unwrap();
    let plan = plan_transfer(&[p(&fx.0, "src\\sub")], &dst);
    std::fs::rename(fx.0.join("src\\sub"), fx.0.join("dst\\sub")).unwrap();
    assert_eq!(landed_now(&plan[0], &[]), Some(p(&fx.0, "dst\\sub")));
}

#[test]
fn a_folder_counts_only_when_it_is_the_source_or_a_copy_of_it() {
    let (fx, _, dst) = transfer_fixture("folders");
    std::fs::create_dir_all(fx.0.join("src\\Photos")).unwrap();
    std::fs::write(fx.0.join("src\\Photos\\a.jpg"), "a").unwrap();
    let photos = p(&fx.0, "src\\Photos");
    // Copy shape: the source stays. Another program later makes a folder of a fitting name: not ours.
    let plan = plan_transfer(std::slice::from_ref(&photos), &dst);
    std::fs::create_dir_all(fx.0.join("dst\\Photos - Old")).unwrap();
    std::fs::write(fx.0.join("dst\\Photos - Old\\mine.doc"), "x").unwrap();
    assert_eq!(landed_now(&plan[0], &[]), None);
    // A copy made since the plan holds the same names: ours.
    std::fs::create_dir_all(fx.0.join("dst\\Photos")).unwrap();
    std::fs::write(fx.0.join("dst\\Photos\\A.JPG"), "a").unwrap();
    assert_eq!(landed_now(&plan[0], &[]), Some(p(&fx.0, "dst\\Photos")));
    std::fs::remove_dir_all(fx.0.join("dst\\Photos")).unwrap();
    // Move shape: the source went elsewhere, and the fitting folder is still someone else's.
    let plan = plan_transfer(std::slice::from_ref(&photos), &dst);
    std::fs::rename(&photos, fx.0.join("elsewhere")).unwrap();
    std::fs::create_dir_all(fx.0.join("dst\\Photos (2)")).unwrap();
    assert_eq!(landed_now(&plan[0], &[]), None);
    // Moved in within the volume: the item itself, whatever it holds now.
    std::fs::rename(fx.0.join("elsewhere"), fx.0.join("dst\\Photos")).unwrap();
    std::fs::write(fx.0.join("dst\\Photos\\new.txt"), "n").unwrap();
    assert_eq!(landed_now(&plan[0], &[]), Some(p(&fx.0, "dst\\Photos")));
}

#[test]
fn id_of_tells_a_re_made_file_apart() {
    let fx = fixture("id");
    let f = p(&fx.0, "a.txt");
    std::fs::write(&f, "a").unwrap();
    let id = id_of(&f).unwrap();
    std::fs::write(&f, "edited").unwrap();
    std::fs::rename(&f, p(&fx.0, "b.txt")).unwrap();
    assert_eq!(
        id_of(&p(&fx.0, "b.txt")),
        Some(id),
        "an edit and a rename keep the item"
    );
    std::fs::write(&f, "a").unwrap();
    assert_ne!(id_of(&f), Some(id));
    assert_eq!(id_of(&p(&fx.0, "missing.txt")), None);
    assert!(id_of(&fx.0.to_string_lossy()).is_some(), "folders too");
}

#[test]
fn undo_refuses_an_item_it_did_not_make_or_move() {
    // Each refusal happens before any shell call.
    let fx = fixture("proof");
    let (a, b) = (p(&fx.0, "a.txt"), p(&fx.0, "b.txt"));
    std::fs::write(&a, "made").unwrap();
    let made = Op::created(vec![a.clone()]);
    std::fs::write(&b, "moved").unwrap();
    let moved = Op::moved(vec![(p(&fx.0, "c.txt"), b.clone())]);
    let renamed = Op::rename(p(&fx.0, "d.txt"), b.clone()).unwrap();
    // Both replaced by other items under the same names.
    std::fs::remove_file(&a).unwrap();
    std::fs::remove_file(&b).unwrap();
    std::fs::write(&a, "theirs").unwrap();
    std::fs::write(&b, "theirs").unwrap();
    for op in [made, moved, renamed] {
        assert_eq!(
            reverse_both(HWND::default(), vec![op.clone()], true),
            Reversed::default(),
            "{op:?}: nothing done, nothing left"
        );
    }
    assert_eq!(std::fs::read_to_string(&a).unwrap(), "theirs");
    assert_eq!(std::fs::read_to_string(&b).unwrap(), "theirs");
    assert!(!Path::new(&p(&fx.0, "c.txt")).exists() && !Path::new(&p(&fx.0, "d.txt")).exists());
}

#[test]
fn undo_of_a_skipped_transfer_does_nothing() {
    let (fx, src, dst) = transfer_fixture("skipped");
    std::fs::write(p(&fx.0, "dst\\x.txt"), "theirs").unwrap();
    let plan = plan_transfer(std::slice::from_ref(&src), &dst);
    assert!(reverse_with(HWND::default(), vec![Op::Transfer(plan)], true).is_empty());
    assert_eq!(
        std::fs::read_to_string(p(&fx.0, "dst\\x.txt")).unwrap(),
        "theirs"
    );
    assert!(Path::new(&src).exists());
}

/// A Created entry for the log tests, which never touch the disk.
fn made(p: &str) -> Op {
    Op::Created(vec![(s(p), (1, [1; 16]))])
}

#[test]
fn log_ignores_a_record_while_busy() {
    let mut l = Log::default();
    l.record(made("C:\\a"));
    assert!(l.take(false).is_some());
    l.record(made("C:\\b"));
    l.put(false, vec![Op::Recycled(vec![(s("C:\\a"), s("bin"))])]);
    assert!(l.take(false).is_none());
    assert!(l.take(true).is_some());
}

#[test]
fn log_moves_entries_between_stacks() {
    let mut l = Log::default();
    let r1 = Op::Rename {
        from: s("C:\\a\\1"),
        to: s("C:\\a\\2"),
        id: (1, [2; 16]),
    };
    let c = made("C:\\a\\n");
    let rec = Op::Recycled(vec![(s("C:\\a\\n"), s("bin"))]);
    l.record(r1);
    l.record(c.clone());
    assert_eq!(l.take(false), Some(vec![c]));
    l.put(false, vec![rec.clone()]);
    assert_eq!(l.take(true), Some(vec![rec]));
    let back = vec![made("C:\\a\\n")];
    l.put(true, back.clone());
    assert_eq!(l.take(false), Some(back));
    l.put(false, vec![]);
    assert_eq!(l.take(true), None);
    l.record(made("C:\\a\\m"));
    assert_eq!(l.take(true), None);
}

#[test]
fn home_hide_reverses_by_flipping_and_redoes() {
    let mut l = Log::default();
    l.record(Op::Home {
        keys: vec![],
        hid: true,
    });
    assert_eq!(l.take(false), None, "nothing hidden is no entry");
    let hid = Op::Home {
        keys: vec![s("C7827.mp4")],
        hid: true,
    };
    l.record(hid.clone());
    let r = reverse_all(HWND::default(), l.take(false).unwrap());
    assert_eq!(
        r,
        Reversed {
            done: vec![Op::Home {
                keys: vec![s("C7827.mp4")],
                hid: false
            }],
            left: vec![]
        }
    );
    l.finish(false, r);
    let again = reverse_all(HWND::default(), l.take(true).unwrap());
    assert_eq!(again.done, [hid], "redo hides it again");
}

#[test]
fn log_ignores_virtual_empty_and_trims_oldest() {
    let mut l = Log::default();
    l.record(Op::Created(vec![]));
    l.record(Op::Transfer(vec![]));
    l.record(Op::Rename {
        from: s("::{x}\\a"),
        to: s("::{x}\\b"),
        id: (1, [1; 16]),
    });
    l.record(Op::Rename {
        from: s("C:\\a"),
        to: s("C:\\a"),
        id: (1, [1; 16]),
    });
    assert_eq!(l.take(false), None);
    for i in 0..40 {
        l.record(made(&format!("C:\\a\\{i}")));
    }
    assert_eq!(l.take(false), Some(vec![made("C:\\a\\39")]));
    l.put(false, vec![]);
    assert_eq!(l.undo.len(), 31);
}

#[test]
fn log_take_refuses_while_busy() {
    let mut l = Log::default();
    l.record(made("C:\\a"));
    l.record(made("C:\\b"));
    assert!(l.take(false).is_some());
    assert!(l.take(false).is_none());
    l.put(false, vec![]);
    assert!(l.take(false).is_some());
}

#[test]
fn long_paths_are_too_long_to_recycle() {
    assert!(!too_long_to_recycle(r"C:\a\b.txt"));
    assert!(
        !too_long_to_recycle(&format!(r"C:\{}", "a".repeat(256))),
        "259 units"
    );
    assert!(too_long_to_recycle(&format!(r"C:\{}", "a".repeat(257))));
}

#[test]
fn recycle_flags_follow_the_confirmation_setting() {
    let has = |f: FILEOPERATION_FLAGS, x: FILEOPERATION_FLAGS| f.0 & x.0 == x.0;
    let (on, off) = (recycle_flags(true), recycle_flags(false));
    assert!(
        !has(on, FOF_NOCONFIRMATION)
            && has(on, FOF_WANTNUKEWARNING)
            && has(on, FOF_ALLOWUNDO)
            && has(on, FOFX_SHOWELEVATIONPROMPT)
    );
    assert!(has(off, FOF_NOCONFIRMATION) && has(off, FOF_WANTNUKEWARNING));
}

#[test]
fn copy_into_reports_where_each_file_landed() {
    let _l = SHELL.lock();
    let _c = ComInit::sta();
    let fx = fixture("copy-into");
    for d in ["src\\sub", "dst"] {
        std::fs::create_dir_all(fx.0.join(d)).unwrap();
    }
    for (n, t) in [("src\\x.txt", "x"), ("src\\sub\\a.txt", "a")] {
        std::fs::write(fx.0.join(n), t).unwrap();
    }
    let (x, sub, src, dst) = (
        p(&fx.0, "src\\x.txt"),
        p(&fx.0, "src\\sub"),
        p(&fx.0, "src"),
        p(&fx.0, "dst"),
    );
    // A folder's files are reported one by one, each under its real path.
    let got = copy_into(HWND::default(), &[x.clone(), sub.clone()], &dst, true);
    let want = [
        (x.clone(), p(&fx.0, "dst\\x.txt")),
        (sub.clone(), p(&fx.0, "dst\\sub")),
        (p(&fx.0, "src\\sub\\a.txt"), p(&fx.0, "dst\\sub\\a.txt")),
    ];
    assert_eq!(
        got.iter()
            .map(|(f, t, hr)| (f.clone(), t.clone().unwrap_or_default(), hr.is_ok()))
            .collect::<Vec<_>>(),
        want.map(|(f, t)| (f, t, true))
    );
    // Into its own folder: a copy under another name (the shell's localized "x - Copy.txt"), reported as such.
    let same = copy_into(HWND::default(), std::slice::from_ref(&x), &src, true);
    let [(from, Some(to), hr)] = &same[..] else {
        panic!("{same:?}")
    };
    assert!(
        from == &x && to != &x && hr.is_ok() && Path::new(to).parent() == Path::new(&x).parent(),
        "{same:?}"
    );
    assert_eq!(std::fs::read_to_string(to).unwrap(), "x");
    // Nothing to copy: nothing reported.
    assert!(copy_into(HWND::default(), &[p(&fx.0, "gone.txt")], &dst, true).is_empty());
}

#[test]
fn rename_reverses_and_returns_its_inverse() {
    let _l = SHELL.lock();
    let _c = ComInit::sta();
    let fx = fixture("rename");
    std::fs::write(fx.0.join("b.txt"), b"x").unwrap();
    let (a, b) = (p(&fx.0, "a.txt"), p(&fx.0, "b.txt"));
    let r = reverse_with(
        HWND::default(),
        vec![Op::rename(a.clone(), b.clone()).unwrap()],
        true,
    );
    assert!(Path::new(&a).exists() && !Path::new(&b).exists());
    assert_eq!(r, vec![Op::rename(b.clone(), a.clone()).unwrap()]);
    reverse_with(HWND::default(), r, true);
    assert!(Path::new(&b).exists() && !Path::new(&a).exists());
}

fn item_at(path: &str, folder: bool) -> (String, bool) {
    (s(path), folder)
}

#[test]
fn rename_names_number_and_keep_extensions() {
    let items = [
        item_at("C:\\d\\c.jpg", false),
        item_at("C:\\d\\a.txt", false),
        item_at("C:\\d\\e.tar.gz", false),
        item_at("C:\\d\\noext", false),
        item_at("C:\\d\\folder.v2", true),
    ];
    let names = rename_names(&items, "new", |_| HashSet::new());
    assert_eq!(
        names,
        ["new (1).jpg", "new (2).txt", "new (3).gz", "new (4)", "new (5)"]
    );
}

#[test]
fn rename_names_skip_taken() {
    let a = item_at("C:\\d\\a.txt", false);
    let b = item_at("C:\\d\\b.txt", false);
    // A name taken by a file that is not selected is skipped.
    assert_eq!(
        rename_names(&[a.clone(), b.clone()], "new", |_| HashSet::from([s(
            "new (2).txt"
        )])),
        ["new (1).txt", "new (3).txt"]
    );
    // An item already called that keeps its own name when its number comes up; a different case is no other name.
    let own = item_at("C:\\d\\NEW (1).TXT", false);
    assert_eq!(
        rename_names(&[own, b.clone()], "new", |_| HashSet::from([s(
            "new (1).txt"
        )])),
        ["new (1).TXT", "new (2).txt"]
    );
    // Another item's name is taken for this one.
    assert_eq!(
        rename_names(&[a, b], "new", |_| HashSet::from([s("new (1).txt")])),
        ["new (2).txt", "new (3).txt"]
    );
    // Each folder is read once, and its names are its own.
    let items = [item_at("C:\\d\\a.txt", false), item_at("C:\\e\\a.txt", false)];
    let reads = RefCell::new(Vec::new());
    let names = rename_names(&items, "n", |d| {
        reads.borrow_mut().push(s(d));
        if d == "C:\\d" {
            HashSet::from([s("n (1).txt")])
        } else {
            HashSet::new()
        }
    });
    assert_eq!(names, ["n (2).txt", "n (3).txt"]);
    assert_eq!(reads.into_inner(), ["C:\\d", "C:\\e"]);
}

#[test]
fn rename_all_never_replaces_and_undoes_as_one() {
    let _l = SHELL.lock();
    let _c = ComInit::sta();
    let (_fx, d) = long_fixture("renameall");
    let originals = ["a.txt", "b.txt", "c.txt", "d.txt"];
    for n in originals {
        std::fs::write(d.join(n), n).unwrap();
    }
    let paths: Vec<String> = originals.iter().map(|n| p(&d, n)).collect();
    let dir = d.to_string_lossy().into_owned();
    let items: Vec<(String, bool)> = paths.iter().map(|p| (p.clone(), false)).collect();
    let names = rename_names(&items, "new", |_| {
        names_lower(&dir).into_iter().map(|(_, l)| l).collect()
    });
    assert_eq!(
        names,
        ["new (1).txt", "new (2).txt", "new (3).txt", "new (4).txt"]
    );
    // Something takes the second name after the plan was made.
    let taken = p(&d, "new (2).txt");
    let t = taken.clone();
    BEFORE_PERFORM.with(|b| {
        *b.borrow_mut() = Some(Box::new(move || std::fs::write(&t, "colliding").unwrap()))
    });
    let plan: Vec<(String, String)> = paths.iter().cloned().zip(names).collect();
    let done = rename_all(HWND::default(), &plan, true);
    assert_eq!(done.len(), 4, "{done:?}");
    let contents = |dir: &Path| -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| std::fs::read_to_string(e.unwrap().path()).unwrap())
            .collect();
        v.sort();
        v
    };
    assert_eq!(
        contents(&d),
        ["a.txt", "b.txt", "c.txt", "colliding", "d.txt"]
    );
    assert_eq!(std::fs::read_to_string(&taken).unwrap(), "colliding");
    // One entry, one undo, one redo.
    let mut log = Log::default();
    log.record_all(done.iter().filter_map(|(f, t)| Op::rename(f.clone(), t.clone())).collect());
    assert_eq!(log.undo.len(), 1);
    let back = reverse_with(HWND::default(), log.take(false).unwrap(), true);
    log.put(false, back);
    for n in originals {
        assert_eq!(std::fs::read_to_string(d.join(n)).unwrap(), n);
    }
    assert_eq!(std::fs::read_to_string(&taken).unwrap(), "colliding");
    let again = reverse_with(HWND::default(), log.take(true).unwrap(), true);
    log.put(true, again);
    for (_, to) in &done {
        assert!(Path::new(to).exists(), "{to}");
    }
    assert!(!d.join("a.txt").exists());
}

#[test]
fn rename_all_refuses_anything_but_a_file_name() {
    let _l = SHELL.lock();
    let _c = ComInit::sta();
    let (_fx, d) = long_fixture("renamebad");
    let w = d.join("w");
    std::fs::create_dir_all(w.join("sub")).unwrap();
    let originals = ["a.txt", "b.txt", "c.txt", "d.txt"];
    for n in originals {
        std::fs::write(w.join(n), n).unwrap();
    }
    let names = |dir: &Path| -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    };
    let root_x = Path::new(r"C:\x").exists();
    for bad in [r"..\x (1).txt", r"sub\y (1).txt", "a/b", "a:b", r"C:\x", "", ".", ".."] {
        let plan: Vec<(String, String)> = originals
            .iter()
            .enumerate()
            .map(|(i, n)| {
                (
                    p(&w, n),
                    if i == 1 {
                        s(bad)
                    } else {
                        format!("new ({}).txt", i + 1)
                    },
                )
            })
            .collect();
        assert_eq!(rename_all(HWND::default(), &plan, true), [], "{bad:?}");
        for n in originals {
            assert_eq!(std::fs::read_to_string(w.join(n)).unwrap(), n, "{bad:?}");
        }
        assert_eq!(
            names(&w),
            ["a.txt", "b.txt", "c.txt", "d.txt", "sub"],
            "{bad:?}"
        );
        assert_eq!(names(&w.join("sub")), Vec::<String>::new(), "{bad:?}");
        assert_eq!(names(&d), ["w"], "{bad:?}");
        assert_eq!(Path::new(r"C:\x").exists(), root_x, "{bad:?}");
    }
}

#[test]
fn rename_all_changes_only_the_case() {
    let _l = SHELL.lock();
    let _c = ComInit::sta();
    let (_fx, d) = long_fixture("renamecase");
    std::fs::write(d.join("NEW (1).TXT"), "x").unwrap();
    let from = p(&d, "NEW (1).TXT");
    let done = rename_all(HWND::default(), &[(from.clone(), s("new (1).TXT"))], true);
    let names: Vec<String> = std::fs::read_dir(&d)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["new (1).TXT"], "{done:?}");
}

/// What `d` holds, sorted: each folder as `path\`, each file as `path=content`, paths relative to `d`.
fn tree(d: &Path) -> Vec<String> {
    let (mut v, mut dirs) = (Vec::new(), vec![d.to_path_buf()]);
    while let Some(dir) = dirs.pop() {
        for e in std::fs::read_dir(&dir).unwrap() {
            let path = e.unwrap().path();
            let rel = path.strip_prefix(d).unwrap().to_string_lossy().into_owned();
            if path.is_dir() {
                v.push(format!("{rel}\\"));
                dirs.push(path);
            } else {
                v.push(format!("{rel}={}", std::fs::read_to_string(&path).unwrap()));
            }
        }
    }
    v.sort();
    v
}

/// The newest entry of `log` reversed and finished, as Ctrl+Z (or Ctrl+Y) does.
fn ctrl_z(log: &mut Log, redo: bool) -> Reversed {
    let r = reverse_both(HWND::default(), log.take(redo).unwrap(), true);
    let copy = Reversed {
        done: r.done.clone(),
        left: r.left.clone(),
    };
    log.finish(redo, r);
    copy
}

#[test]
fn a_folder_and_its_file_renamed_together_undo_and_redo_as_one() {
    let _l = SHELL.lock();
    let _c = ComInit::sta();
    for (k, folder_first) in [true, false].into_iter().enumerate() {
        let (_fx, d) = long_fixture(&format!("nested{k}"));
        std::fs::create_dir_all(d.join("n1")).unwrap();
        std::fs::write(d.join("n1\\n1x.txt"), "n1x.txt").unwrap();
        std::fs::write(d.join("n1y.txt"), "n1y.txt").unwrap();
        let base = tree(&d);
        let mut items = vec![
            item_at(&p(&d, "n1"), true),
            item_at(&p(&d, "n1y.txt"), false),
            item_at(&p(&d, "n1\\n1x.txt"), false),
        ];
        if !folder_first {
            items.reverse();
        }
        let names = rename_names(&items, "p", |dir| {
            names_lower(dir).into_iter().map(|(_, l)| l).collect()
        });
        let plan: Vec<(String, String)> = items.iter().map(|(p, _)| p.clone()).zip(names).collect();
        let r = rename_batch(HWND::default(), &test_plan(&plan), true);
        let renamed = tree(&d);
        let want = if folder_first {
            ["p (1)\\", "p (1)\\p (3).txt=n1x.txt", "p (2).txt=n1y.txt"]
        } else {
            ["p (2).txt=n1y.txt", "p (3)\\", "p (3)\\p (1).txt=n1x.txt"]
        };
        assert_eq!(renamed, want, "folder first: {folder_first}, {r:?}");
        assert!(r.why.is_none() && r.ops.len() == 3, "{r:?}");
        // Each row's new path is where its item is now, the child's under its folder's new name.
        assert!(r.done.iter().all(|(_, to)| Path::new(to).exists()), "{r:?}");
        let mut log = Log::default();
        log.record_all(r.ops);
        let undo = ctrl_z(&mut log, false);
        assert_eq!(
            tree(&d),
            base,
            "one undo, folder first: {folder_first}, {undo:?}"
        );
        assert!(undo.left.is_empty() && undo.done.len() == 3, "{undo:?}");
        let redo = ctrl_z(&mut log, true);
        assert_eq!(tree(&d), renamed, "redo: {redo:?}");
        let again = ctrl_z(&mut log, false);
        assert_eq!(tree(&d), base, "undo again: {again:?}");
    }
}

#[test]
fn undo_of_many_renames_leaves_a_taken_name_and_a_swapped_item() {
    let _l = SHELL.lock();
    let _c = ComInit::sta();
    let (_fx, d) = long_fixture("many");
    let names: Vec<String> = (0..40).map(|i| format!("f{i:02}.txt")).collect();
    for n in &names {
        std::fs::write(d.join(n), n).unwrap();
    }
    let items: Vec<(String, bool)> = names.iter().map(|n| item_at(&p(&d, n), false)).collect();
    let plan: Vec<(String, String)> = items
        .iter()
        .map(|(p, _)| p.clone())
        .zip(rename_names(&items, "r", |_| HashSet::new()))
        .collect();
    let r = rename_batch(HWND::default(), &test_plan(&plan), true);
    assert_eq!(r.ops.len(), 40, "{:?}", r.why);
    let renamed = tree(&d);
    // Meanwhile another file takes f05.txt's old name, and f12.txt (now "r (13).txt") is replaced by another file.
    std::fs::write(d.join("f05.txt"), "theirs").unwrap();
    let swapped = d.join("r (13).txt");
    std::fs::remove_file(&swapped).unwrap();
    std::fs::write(&swapped, "swapped").unwrap();
    let mut log = Log::default();
    log.record_all(r.ops);
    let undo = ctrl_z(&mut log, false);
    assert!(undo.done.len() == 38 && undo.left.is_empty(), "{undo:?}");
    let mut want: Vec<String> = names
        .iter()
        .filter(|n| !["f05.txt", "f12.txt"].contains(&n.as_str()))
        .map(|n| format!("{n}={n}"))
        .collect();
    want.extend([s("f05.txt=theirs"), s("r (6).txt=f05.txt"), s("r (13).txt=swapped")]);
    want.sort();
    assert_eq!(tree(&d), want);
    // Redo renames the 38 again; the two that stayed are not touched.
    let redo = ctrl_z(&mut log, true);
    assert_eq!(redo.done.len(), 38, "{redo:?}");
    let mut want: Vec<String> =
        renamed.iter().filter(|l| !l.starts_with("r (13).txt=")).cloned().collect();
    want.extend([s("f05.txt=theirs"), s("r (13).txt=swapped")]);
    want.sort();
    assert_eq!(tree(&d), want);
}

#[test]
fn a_batch_undo_never_renames_an_item_swapped_while_the_shell_runs() {
    let _l = SHELL.lock();
    let _c = ComInit::sta();
    let (_fx, d) = long_fixture("batchswap");
    let names: Vec<String> = (0..6).map(|i| format!("f{i}.txt")).collect();
    for n in &names {
        std::fs::write(d.join(n), n).unwrap();
    }
    let plan: Vec<(String, String)> = names
        .iter()
        .enumerate()
        .map(|(i, n)| (p(&d, n), format!("r ({}).txt", i + 1)))
        .collect();
    let mut log = Log::default();
    log.record_all(rename_batch(HWND::default(), &test_plan(&plan), true).ops);
    swap_before_perform(&p(&d, "r (4).txt"));
    let undo = ctrl_z(&mut log, false);
    // The shell cancels what follows a refused item in the same operation: that waits for the next Ctrl+Z.
    assert_eq!(undo.done.len() + undo.left.len(), 5, "{undo:?}");
    if !undo.left.is_empty() {
        let again = ctrl_z(&mut log, false);
        assert!(
            again.done.len() == undo.left.len() && again.left.is_empty(),
            "{again:?}"
        );
    }
    let mut want: Vec<String> =
        names.iter().filter(|n| *n != "f3.txt").map(|n| format!("{n}={n}")).collect();
    want.push(s("r (4).txt=theirs"));
    assert_eq!(tree(&d), want);
}

#[test]
fn rename_steps_swaps_cycles_and_chains_and_one_undo_puts_all_back() {
    let _l = SHELL.lock();
    let _c = ComInit::sta();
    let (_fx, d) = long_fixture("steps");
    for n in ["a.txt", "b.txt", "c.txt", "x.txt", "y.txt", "m.txt", "n.txt"] {
        std::fs::write(d.join(n), n).unwrap();
    }
    let base = tree(&d);
    // A cycle of three, a swap, a chain to a free name, a change of case only.
    let plan: Vec<(String, String)> = [
        ("a.txt", "b.txt"),
        ("b.txt", "c.txt"),
        ("c.txt", "a.txt"),
        ("x.txt", "y.txt"),
        ("y.txt", "x.txt"),
        ("m.txt", "n.txt"),
        ("n.txt", "Z.txt"),
    ]
    .iter()
    .map(|(f, t)| (p(&d, f), s(t)))
    .collect();
    let r = rename_steps(HWND::default(), &test_plan(&plan), true);
    let renamed = tree(&d);
    assert_eq!(
        renamed,
        [
            "Z.txt=n.txt",
            "a.txt=c.txt",
            "b.txt=a.txt",
            "c.txt=b.txt",
            "n.txt=m.txt",
            "x.txt=y.txt",
            "y.txt=x.txt"
        ],
        "{r:?}"
    );
    assert!(r.why.is_none() && r.done.len() == 7, "{r:?}");
    // Each row names where its item is now, under its own new name.
    for ((from, name), (f, at)) in plan.iter().zip(&r.done) {
        assert!(
            from.eq_ignore_ascii_case(f) && at.ends_with(&format!("\\{name}")),
            "{f} -> {at}"
        );
    }
    let mut log = Log::default();
    log.record_all(r.ops);
    let undo = ctrl_z(&mut log, false);
    assert_eq!(tree(&d), base, "one undo: {undo:?}");
    assert!(undo.left.is_empty(), "{undo:?}");
    let redo = ctrl_z(&mut log, true);
    assert_eq!(tree(&d), renamed, "redo: {redo:?}");
    let again = ctrl_z(&mut log, false);
    assert_eq!(tree(&d), base, "undo again: {again:?}");
    // No temporary name is left behind.
    assert!(
        std::fs::read_dir(&d).unwrap().all(|e| !e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("~rexplorer"))
    );
}

#[test]
fn rename_steps_stopped_halfway_leaves_temporary_names_that_one_undo_puts_back() {
    use std::os::windows::fs::OpenOptionsExt;
    let _l = SHELL.lock();
    let _c = ComInit::sta();
    let (_fx, d) = long_fixture("stepsfail");
    for n in ["a.txt", "b.txt", "c.txt"] {
        std::fs::write(d.join(n), n).unwrap();
    }
    let base = tree(&d);
    // A cycle whose last file is held open without sharing: the shell cannot rename it.
    let plan: Vec<(String, String)> = [("a.txt", "b.txt"), ("b.txt", "c.txt"), ("c.txt", "a.txt")]
        .iter()
        .map(|(f, t)| (p(&d, f), s(t)))
        .collect();
    let plan = test_plan(&plan);
    let held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(d.join("c.txt"))
        .unwrap();
    let r = rename_steps(HWND::default(), &plan, true);
    drop(held);
    assert!(r.done.len() < 3, "{r:?}");
    assert!(
        r.done.iter().all(|(_, at)| at.contains(crate::rename::TEMP_PREFIX)),
        "the second step did not run: {r:?}"
    );
    let mut log = Log::default();
    log.record_all(r.ops);
    let undo = ctrl_z(&mut log, false);
    assert_eq!(tree(&d), base, "{undo:?}");
}

#[test]
fn rename_batch_says_why_a_name_is_too_long_and_renames_in_a_deep_folder() {
    use windows::Win32::Foundation::E_FAIL;
    let _l = SHELL.lock();
    let _c = ComInit::sta();
    let (_fx, d) = long_fixture("toolong");
    for n in ["a.txt", "b.txt"] {
        std::fs::write(d.join(n), n).unwrap();
    }
    let long = "n".repeat(250);
    let plan = [
        (p(&d, "a.txt"), format!("{long} (1).txt")),
        (p(&d, "b.txt"), format!("{long} (2).txt")),
    ];
    let r = rename_batch(HWND::default(), &test_plan(&plan), true);
    assert_eq!(
        r.why.as_ref().map(|e| e.code()),
        Some(ERROR_FILENAME_EXCED_RANGE.to_hresult()),
        "{r:?}"
    );
    assert!(r.done.is_empty() && r.ops.is_empty(), "{r:?}");
    let r = rename_batch(
        HWND::default(),
        &test_plan(&[(p(&d, "a.txt"), s("con.x (1).txt")), (p(&d, "b.txt"), s("con.x (2).txt"))]),
        true,
    );
    assert_eq!(
        r.why.as_ref().map(|e| e.code()),
        Some(ERROR_INVALID_NAME.to_hresult()),
        "a device name: {r:?}"
    );
    assert_eq!(tree(&d), ["a.txt=a.txt", "b.txt=b.txt"]);
    // A path over MAX_PATH: the shell renames it (reporting short and \\?\ forms), and undo puts back its real
    // name.
    let deep = d.join("x".repeat(100)).join("y".repeat(100));
    std::fs::create_dir_all(&deep).unwrap();
    let (old, new) = (
        deep.join("a long file name.txt"),
        deep.join("renamed (1).txt"),
    );
    std::fs::write(&old, "deep").unwrap();
    let old_s = old.to_string_lossy().into_owned();
    assert!(old_s.len() > 260);
    let r = rename_batch(
        HWND::default(),
        &test_plan(&[(old_s.clone(), s("renamed (1).txt"))]),
        true,
    );
    assert!(r.why.is_none(), "{r:?}");
    assert_eq!(r.done, [(old_s, new.to_string_lossy().into_owned())]);
    assert_eq!(std::fs::read_to_string(&new).unwrap(), "deep");
    let back = reverse_with(HWND::default(), r.ops, true);
    assert_eq!(std::fs::read_to_string(&old).unwrap(), "deep", "{back:?}");
    // There too, an item swapped while the shell runs is never renamed.
    let again = reverse_with(HWND::default(), back, true);
    assert!(new.exists(), "{again:?}");
    swap_before_perform(&new.to_string_lossy());
    assert!(reverse_with(HWND::default(), again, true).is_empty());
    assert_eq!(std::fs::read_to_string(&new).unwrap(), "theirs");
    assert!(!old.exists());
    // The user's cancel is no error, nor a failure the shell already showed in its own dialog.
    assert!(why_not(Ok(()), false).is_none());
    assert!(why_not(Err(COPYENGINE_E_USER_CANCELLED.into()), false).is_none());
    assert!(why_not(Err(ERROR_CANCELLED.to_hresult().into()), false).is_none());
    assert!(why_not(Err(E_FAIL.into()), true).is_none());
    assert_eq!(
        why_not(Err(E_FAIL.into()), false).map(|e| e.code()),
        Some(E_FAIL)
    );
}

#[test]
fn moved_back_never_overwrites() {
    let _l = SHELL.lock();
    let _c = ComInit::sta();
    let fx = fixture("moved");
    std::fs::create_dir_all(fx.0.join("src")).unwrap();
    std::fs::create_dir_all(fx.0.join("dst")).unwrap();
    let (sx, dx) = (p(&fx.0, "src\\x.txt"), p(&fx.0, "dst\\x.txt"));
    std::fs::write(&dx, "new").unwrap();
    let r = reverse_with(
        HWND::default(),
        vec![Op::moved(vec![(sx.clone(), dx.clone())])],
        true,
    );
    assert_eq!(std::fs::read_to_string(&sx).unwrap(), "new");
    assert_eq!(r, vec![Op::moved(vec![(dx.clone(), sx.clone())])]);
    std::fs::write(&dx, "other").unwrap();
    let r = reverse_with(HWND::default(), r, true);
    assert!(r.is_empty());
    assert_eq!(std::fs::read_to_string(&sx).unwrap(), "new");
    assert_eq!(std::fs::read_to_string(&dx).unwrap(), "other");
}

#[test]
fn transfer_whose_source_is_gone_moves_back() {
    // A cut and paste that kept both: undo moves the shell's "x (2).txt" back instead of sending it to the bin.
    let _l = SHELL.lock();
    let _c = ComInit::sta();
    let (fx, sx, dst) = transfer_fixture("cutpaste");
    std::fs::write(p(&fx.0, "dst\\x.txt"), "theirs").unwrap();
    let plan = plan_transfer(std::slice::from_ref(&sx), &dst);
    let dx = p(&fx.0, "dst\\x (2).txt");
    std::fs::rename(&sx, &dx).unwrap();
    let r = reverse_with(HWND::default(), vec![Op::Transfer(plan)], true);
    assert_eq!(r, vec![Op::moved(vec![(dx.clone(), sx.clone())])]);
    assert_eq!(std::fs::read_to_string(&sx).unwrap(), "hello");
    assert!(!Path::new(&dx).exists());
    assert_eq!(
        std::fs::read_to_string(p(&fx.0, "dst\\x.txt")).unwrap(),
        "theirs"
    );
}

#[test]
fn a_moved_folder_stays_when_its_old_path_is_made_again() {
    // The user moves logs into the archive (same volume); a program re-makes an empty logs. Undo must not take
    // the archived folder for a copy and recycle it.
    let _l = SHELL.lock();
    let _c = ComInit::sta();
    let (fx, _, dst) = transfer_fixture("remade");
    let logs = p(&fx.0, "src\\logs");
    std::fs::create_dir_all(&logs).unwrap();
    std::fs::write(fx.0.join("src\\logs\\a.log"), "a").unwrap();
    let plan = plan_transfer(std::slice::from_ref(&logs), &dst);
    std::fs::rename(&logs, fx.0.join("dst\\logs")).unwrap();
    std::fs::create_dir_all(&logs).unwrap();
    assert!(reverse_with(HWND::default(), vec![Op::Transfer(plan)], true).is_empty());
    assert_eq!(
        std::fs::read_to_string(fx.0.join("dst\\logs\\a.log")).unwrap(),
        "a"
    );
    // A moved file, its old name taken again by a look-alike.
    let x = p(&fx.0, "src\\x.txt");
    let plan = plan_transfer(std::slice::from_ref(&x), &dst);
    std::fs::rename(&x, fx.0.join("dst\\x.txt")).unwrap();
    std::fs::copy(fx.0.join("dst\\x.txt"), &x).unwrap();
    assert!(reverse_with(HWND::default(), vec![Op::Transfer(plan)], true).is_empty());
    assert_eq!(
        std::fs::read_to_string(fx.0.join("dst\\x.txt")).unwrap(),
        "hello"
    );
}

#[test]
fn a_partial_move_across_volumes_is_not_a_copy() {
    // A move to another volume copies, then deletes the source; a locked file keeps the source folder with only
    // that file. The destination is the only whole copy: undo leaves it.
    let _l = SHELL.lock();
    let _c = ComInit::sta();
    let (fx, _, dst) = transfer_fixture("partial");
    let proj = p(&fx.0, "src\\proj");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::write(fx.0.join("src\\proj\\a.txt"), "a").unwrap();
    std::fs::write(fx.0.join("src\\proj\\locked.db"), "l").unwrap();
    let plan = plan_transfer(std::slice::from_ref(&proj), &dst);
    std::fs::create_dir_all(fx.0.join("dst\\proj")).unwrap();
    std::fs::write(fx.0.join("dst\\proj\\a.txt"), "a").unwrap();
    std::fs::write(fx.0.join("dst\\proj\\locked.db"), "l").unwrap();
    std::fs::remove_file(fx.0.join("src\\proj\\a.txt")).unwrap();
    assert!(reverse_with(HWND::default(), vec![Op::Transfer(plan)], true).is_empty());
    assert!(fx.0.join("dst\\proj\\a.txt").exists() && fx.0.join("dst\\proj\\locked.db").exists());
}

#[test]
fn an_empty_look_alike_folder_is_not_a_copy() {
    let (fx, _, dst) = transfer_fixture("emptyalike");
    let e = p(&fx.0, "src\\empty");
    std::fs::create_dir_all(&e).unwrap();
    let plan = plan_transfer(std::slice::from_ref(&e), &dst);
    std::fs::create_dir_all(fx.0.join("dst\\empty")).unwrap();
    assert_eq!(landed_now(&plan[0], &[]), None);
}

#[test]
fn run_sync_copy_then_undo_removes_copies() {
    let _l = SHELL.lock();
    let _c = ComInit::sta();
    let fx = fixture("sync");
    std::fs::create_dir_all(fx.0.join("src\\sub")).unwrap();
    std::fs::create_dir_all(fx.0.join("dst")).unwrap();
    for n in ["src\\a.txt", "src\\b.txt", "src\\sub\\inner.txt"] {
        std::fs::write(fx.0.join(n), n).unwrap();
    }
    let dst = p(&fx.0, "dst");
    let steps: Vec<Step> = ["a.txt", "b.txt", "sub"]
        .iter()
        .map(|n| Step::Copy {
            from: p(&fx.0, &format!("src\\{n}")),
            into: dst.clone(),
        })
        .collect();
    let (ops, mut report) = run_sync_with(HWND::default(), &steps, None, true, &|| {});
    // Verify copies gets each step's copy as `copy_into` reports it (and the folder's files, which it reads too).
    let copies = std::mem::take(&mut report.copies);
    for n in ["a.txt", "b.txt", "sub"] {
        let (from, to) = (
            p(&fx.0, &format!("src\\{n}")),
            p(&fx.0, &format!("dst\\{n}")),
        );
        assert!(
            copies.iter().any(|c| c.0.eq_ignore_ascii_case(&from)
                && c.1.as_deref().is_some_and(|t| t.eq_ignore_ascii_case(&to))),
            "{n}: {copies:?}"
        );
    }
    assert_eq!(
        report,
        SyncReport {
            copied: 3,
            ..Default::default()
        }
    );
    // One Created holding every copy, and only the steps' own items (not the file inside the copied folder).
    let [Op::Created(v)] = &ops[..] else {
        panic!("{ops:?}")
    };
    let mut made: Vec<&str> = v.iter().map(|(p, _)| p.as_str()).collect();
    made.sort();
    let want = [p(&fx.0, "dst\\a.txt"), p(&fx.0, "dst\\b.txt"), p(&fx.0, "dst\\sub")];
    assert_eq!(made, want.iter().map(String::as_str).collect::<Vec<_>>());
    let r = reverse_with(HWND::default(), ops, true);
    let _bin = out_of_bin(&r);
    if r.is_empty() && Path::new(&want[0]).exists() {
        println!("skipped: no Recycle Bin");
        return;
    }
    assert!(want.iter().all(|w| !Path::new(w).exists()), "{r:?}");
    assert!(fx.0.join("src\\a.txt").exists() && fx.0.join("src\\sub\\inner.txt").exists());
}

static TRIP: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The number of items a sync's sink lets through before it stops the run itself (0: never).
pub(super) fn trip_after() -> usize {
    TRIP.load(Ordering::Relaxed)
}

thread_local! {
    /// Makes `bin_takes` answer as on a drive without a Recycle Bin.
    static NO_BIN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(super) fn no_bin() -> bool {
    NO_BIN.get()
}

/// On a drive without a Recycle Bin the newer file replaces the old one in place, and Undo, which could only
/// delete it, does not own it.
#[test]
fn run_sync_replaces_in_place_where_the_bin_cannot_take_the_old_file() {
    let _l = SHELL.lock();
    let _c = ComInit::sta();
    let fx = fixture("syncinplace");
    let (src, dst) = replace_fixture(&fx);
    let steps = [
        Step::Replace {
            from: format!("{src}\\new.txt"),
            old: format!("{dst}\\new.txt"),
            into: dst.clone(),
        },
        Step::Copy {
            from: format!("{src}\\plain.txt"),
            into: dst.clone(),
        },
    ];
    NO_BIN.set(true);
    let (ops, report) = run_sync_with(HWND::default(), &steps, None, true, &|| {});
    NO_BIN.set(false);
    let _bin = out_of_bin(&ops);
    assert_eq!(
        (report.copied, report.replaced, report.failed.len()),
        (1, 1, 0),
        "{report:?}"
    );
    assert_eq!(read(&fx, "dst\\new.txt").as_deref(), Some("new"));
    let [Op::Created(c)] = &ops[..] else {
        panic!("{ops:?}")
    };
    assert_eq!(c.len(), 1, "only the plain copy is Undo's: {c:?}");
}

/// A Replace fixture: `src\new.txt` ("new", now) replaces `dst\new.txt` ("old", an hour older); `dst\keep.txt`
/// is only in dst and `src\plain.txt` only in src. Returns (src, dst).
fn replace_fixture(fx: &Fixture) -> (String, String) {
    std::fs::create_dir_all(fx.0.join("src")).unwrap();
    std::fs::create_dir_all(fx.0.join("dst")).unwrap();
    for (n, t) in [
        ("src\\new.txt", "new"),
        ("src\\plain.txt", "plain"),
        ("dst\\new.txt", "old"),
        ("dst\\keep.txt", "keep"),
    ] {
        std::fs::write(fx.0.join(n), t).unwrap();
    }
    let f = std::fs::File::options().write(true).open(fx.0.join("dst\\new.txt")).unwrap();
    f.set_modified(SystemTime::now() - std::time::Duration::from_secs(3600))
        .unwrap();
    (p(&fx.0, "src"), p(&fx.0, "dst"))
}

fn read(fx: &Fixture, n: &str) -> Option<String> {
    std::fs::read_to_string(fx.0.join(n)).ok()
}

/// A path may spell a folder by its short 8.3 name (a hosted runner's temp folder is `C:\Users\RUNNER~1\...`): the
/// engine reports the long spelling, and the sync must still know its copies, count them and leave them to Undo.
#[test]
fn run_sync_knows_its_copies_when_a_source_is_spelled_with_a_short_name() {
    use windows::Win32::Storage::FileSystem::GetShortPathNameW;
    let _l = SHELL.lock();
    let _c = ComInit::sta();
    let fx = fixture("sync with a short name");
    let (src, dst) = replace_fixture(&fx);
    let mut buf = vec![0u16; 1024];
    let n = unsafe { GetShortPathNameW(&HSTRING::from(src.as_str()), Some(&mut buf)) } as usize;
    let short = String::from_utf16_lossy(&buf[..n.min(buf.len())]);
    if n == 0 || short.eq_ignore_ascii_case(&src) {
        println!("skipped: this volume keeps no short names");
        return;
    }
    std::fs::write(fx.0.join("src\\gone.txt"), "moved").unwrap();
    let old = format!("{dst}\\new.txt");
    // A copy over a file the bin could not take is not Undo's.
    let undoable = 1 + usize::from(bin_takes(&old));
    let steps = [
        Step::Replace {
            from: format!("{short}\\new.txt"),
            old,
            into: dst.clone(),
        },
        Step::Copy {
            from: format!("{short}\\plain.txt"),
            into: dst.clone(),
        },
        Step::Move {
            from: format!("{short}\\gone.txt"),
            into: dst.clone(),
        },
    ];
    let (ops, report) = run_sync_with(HWND::default(), &steps, None, true, &|| {});
    let _old = out_of_bin(&ops);
    assert_eq!(
        (
            report.copied,
            report.replaced,
            report.moved,
            report.failed.len()
        ),
        (1, 1, 1, 0),
        "{report:?}"
    );
    assert!(
        report.copies.iter().all(|c| c.1.is_some()),
        "every copy is known as made: {report:?}"
    );
    let created: usize = ops.iter().map(|o| if let Op::Created(c) = o { c.len() } else { 0 }).sum();
    assert_eq!(created, undoable, "the copies are Undo's: {ops:?}");
}

#[test]
fn run_sync_undo_restores_replaced_file() {
    let _l = SHELL.lock();
    let _c = ComInit::sta();
    let fx = fixture("syncreplace");
    let (src, dst) = replace_fixture(&fx);
    let steps = [
        Step::Replace {
            from: format!("{src}\\new.txt"),
            old: format!("{dst}\\new.txt"),
            into: dst.clone(),
        },
        Step::Copy {
            from: format!("{src}\\plain.txt"),
            into: dst.clone(),
        },
    ];
    let (ops, report) = run_sync_with(HWND::default(), &steps, None, true, &|| {});
    let _old = out_of_bin(&ops);
    if !ops.iter().any(|o| matches!(o, Op::Recycled(_))) {
        println!("skipped: no Recycle Bin ({report:?})");
        return;
    }
    assert_eq!(
        (
            report.copied,
            report.replaced,
            report.failed.len(),
            report.cancelled
        ),
        (1, 1, 0, false),
        "{report:?}"
    );
    assert_eq!(
        (
            read(&fx, "dst\\new.txt").as_deref(),
            read(&fx, "dst\\plain.txt").as_deref()
        ),
        (Some("new"), Some("plain"))
    );
    // Recorded in the order it ran: the old file to the bin, then the copies; an undo walks it newest first.
    let [Op::Recycled(r), Op::Created(c)] = &ops[..] else {
        panic!("{ops:?}")
    };
    assert_eq!((r.len(), c.len()), (1, 2));
    let undone = reverse_with(HWND::default(), ops, true);
    let _copies = out_of_bin(&undone);
    assert_eq!(
        read(&fx, "dst\\new.txt").as_deref(),
        Some("old"),
        "the replaced file's own bytes are back: {undone:?}"
    );
    assert!(
        read(&fx, "dst\\plain.txt").is_none(),
        "the copy went: {undone:?}"
    );
    assert_eq!(
        (
            read(&fx, "dst\\keep.txt").as_deref(),
            read(&fx, "src\\new.txt").as_deref(),
            read(&fx, "src\\plain.txt").as_deref()
        ),
        (Some("keep"), Some("new"), Some("plain"))
    );
}

#[test]
fn run_sync_stop_keeps_partial_undo() {
    static STOP: AtomicBool = AtomicBool::new(false);
    let _l = SHELL.lock();
    let _c = ComInit::sta();
    let fx = fixture("syncstop");
    let (src, dst) = replace_fixture(&fx);
    std::fs::write(fx.0.join("src\\first.txt"), "first").unwrap();
    // Copies run in the order queued: first.txt, then plain.txt and the replacement, which the stop refuses.
    let steps = [
        Step::Copy {
            from: format!("{src}\\first.txt"),
            into: dst.clone(),
        },
        Step::Copy {
            from: format!("{src}\\plain.txt"),
            into: dst.clone(),
        },
        Step::Replace {
            from: format!("{src}\\new.txt"),
            old: format!("{dst}\\new.txt"),
            into: dst.clone(),
        },
    ];
    STOP.store(false, Ordering::Relaxed);
    TRIP.store(1, Ordering::Relaxed);
    let (ops, report) = run_sync_with(HWND::default(), &steps, Some(&STOP), true, &|| {});
    TRIP.store(0, Ordering::Relaxed);
    let _old = out_of_bin(&ops);
    assert!(report.cancelled, "{report:?}");
    assert_eq!(
        (
            read(&fx, "dst\\first.txt").as_deref(),
            read(&fx, "dst\\plain.txt")
        ),
        (Some("first"), None),
        "{report:?}"
    );
    // The old file whose replacement never came is back under its name, so nothing of dst is missing.
    assert_eq!(
        read(&fx, "dst\\new.txt").as_deref(),
        Some("old"),
        "{ops:?} {report:?}"
    );
    // What ran is the entry: the one copy.
    let [Op::Created(c)] = &ops[..] else {
        panic!("{ops:?}")
    };
    assert_eq!(c.len(), 1);
    let undone = reverse_with(HWND::default(), ops, true);
    let _copies = out_of_bin(&undone);
    if undone.is_empty() {
        println!("skipped: no Recycle Bin");
        return;
    }
    let mut left: Vec<String> = std::fs::read_dir(fx.0.join("dst"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    left.sort();
    assert_eq!(left, ["keep.txt", "new.txt"], "back to before");
    assert_eq!(read(&fx, "dst\\new.txt").as_deref(), Some("old"));
}

// A stopped sync and its undo with a stop set before it ran: nothing is touched.
#[test]
fn run_sync_stopped_before_it_starts_touches_nothing() {
    static STOP: AtomicBool = AtomicBool::new(true);
    let _l = SHELL.lock();
    let _c = ComInit::sta();
    let fx = fixture("syncstopfirst");
    let (src, dst) = replace_fixture(&fx);
    let steps = [Step::Replace {
        from: format!("{src}\\new.txt"),
        old: format!("{dst}\\new.txt"),
        into: dst.clone(),
    }];
    let (ops, report) = run_sync_with(HWND::default(), &steps, Some(&STOP), true, &|| {});
    assert!(
        ops.is_empty() && report.cancelled && report.replaced == 0,
        "{ops:?} {report:?}"
    );
    assert_eq!(read(&fx, "dst\\new.txt").as_deref(), Some("old"));
}

#[test]
fn run_sync_reports_a_copy_never_made_for_verify_copies() {
    let _l = SHELL.lock();
    let _c = ComInit::sta();
    let fx = fixture("syncgone");
    std::fs::create_dir_all(fx.0.join("dst")).unwrap();
    let gone = p(&fx.0, "gone.txt");
    let (_, report) = run_sync_with(
        HWND::default(),
        &[Step::Copy {
            from: gone.clone(),
            into: p(&fx.0, "dst"),
        }],
        None,
        true,
        &|| {},
    );
    assert_eq!(report.copies, [(gone, None, E_ABORT)], "{report:?}");
}

#[test]
fn run_sync_move_then_undo_moves_back() {
    let _l = SHELL.lock();
    let _c = ComInit::sta();
    let fx = fixture("syncmove");
    std::fs::create_dir_all(fx.0.join("src\\sub")).unwrap();
    std::fs::create_dir_all(fx.0.join("dst")).unwrap();
    std::fs::write(fx.0.join("src\\a.txt"), "a").unwrap();
    std::fs::write(fx.0.join("src\\sub\\inner.txt"), "i").unwrap();
    let dst = p(&fx.0, "dst");
    let steps: Vec<Step> = ["a.txt", "sub"]
        .iter()
        .map(|n| Step::Move {
            from: p(&fx.0, &format!("src\\{n}")),
            into: dst.clone(),
        })
        .collect();
    let (ops, report) = run_sync_with(HWND::default(), &steps, None, true, &|| {});
    assert_eq!(
        report,
        SyncReport {
            moved: 2,
            ..Default::default()
        }
    );
    // One Moved holding both, and nothing for the file inside the moved folder.
    let [Op::Moved(v)] = &ops[..] else {
        panic!("{ops:?}")
    };
    let mut to: Vec<&str> = v.iter().map(|(_, t, _)| t.as_str()).collect();
    to.sort();
    assert_eq!(to, [p(&fx.0, "dst\\a.txt"), p(&fx.0, "dst\\sub")]);
    assert!(!fx.0.join("src\\a.txt").exists() && fx.0.join("dst\\sub\\inner.txt").exists());
    let r = reverse_with(HWND::default(), ops, true);
    assert!(
        fx.0.join("src\\a.txt").exists() && fx.0.join("src\\sub\\inner.txt").exists(),
        "{r:?}"
    );
    assert!(!fx.0.join("dst\\a.txt").exists() && !fx.0.join("dst\\sub").exists());
}

#[test]
fn transfer_copy_goes_to_the_bin_and_comes_back() {
    let _l = SHELL.lock();
    let _c = ComInit::sta();
    let fx = fixture("transfer");
    std::fs::create_dir_all(fx.0.join("src")).unwrap();
    std::fs::create_dir_all(fx.0.join("dst")).unwrap();
    let n = format!("rexplorer-undo-test-{}.txt", std::process::id());
    let (sx, dx) = (
        p(&fx.0, &format!("src\\{n}")),
        p(&fx.0, &format!("dst\\{n}")),
    );
    std::fs::write(&sx, "x").unwrap();
    let plan = plan_transfer(std::slice::from_ref(&sx), &p(&fx.0, "dst"));
    std::fs::copy(&sx, &dx).unwrap();
    let r = reverse_with(HWND::default(), vec![Op::Transfer(plan)], true);
    let _bin = out_of_bin(&r);
    if r.is_empty() && !Path::new(&dx).exists() {
        println!("skipped: no Recycle Bin");
        return;
    }
    assert!(Path::new(&sx).exists() && !Path::new(&dx).exists());
    let Some(Op::Recycled(v)) = r.first() else {
        panic!("{r:?}")
    };
    assert_eq!(v[0].0, dx);
    // Back with the bin's verb, synchronously: the entry for redo names it at once.
    let record = record_of(&v[0].1).unwrap();
    assert!(record.exists(), "{record:?}");
    let r2 = reverse_with(HWND::default(), r, true);
    assert!(Path::new(&dx).exists());
    assert_eq!(r2, vec![Op::created(vec![dx.clone()])]);
    assert!(matches!(&r2[0], Op::Created(v) if v.len() == 1));
    assert!(!record.exists(), "no $I record is left in the bin");
}

#[test]
fn bin_records_give_their_original_path() {
    let mut v2 = vec![2, 0, 0, 0, 0, 0, 0, 0];
    v2.extend([0; 16]);
    let path: Vec<u16> = "C:\\a\\b.txt\0".encode_utf16().collect();
    v2.extend((path.len() as u32).to_le_bytes());
    v2.extend(path.iter().flat_map(|c| c.to_le_bytes()));
    assert_eq!(record_path(&v2).as_deref(), Some("C:\\a\\b.txt"));
    assert_eq!(record_path(&v2[..v2.len() - 4]), None, "cut short");
    let mut v1 = vec![1, 0, 0, 0, 0, 0, 0, 0];
    v1.extend([0; 16]);
    v1.extend(path.iter().flat_map(|c| c.to_le_bytes()));
    v1.resize(544, 0);
    assert_eq!(record_path(&v1).as_deref(), Some("C:\\a\\b.txt"));
    assert_eq!(record_path(&[3, 0, 0, 0, 0, 0, 0, 0]), None);
    assert_eq!(
        record_of("C:\\$RECYCLE.BIN\\S-1\\$RAB12.txt"),
        Some(std::path::PathBuf::from(
            "C:\\$RECYCLE.BIN\\S-1\\$IAB12.txt"
        ))
    );
    assert_eq!(record_of("C:\\x\\a.txt"), None);
}

/// A fixture whose path is the long form (CI's %TEMP% is a short name; the shell reports long ones).
fn long_fixture(tag: &str) -> (Fixture, std::path::PathBuf) {
    let fx = fixture(tag);
    let long = std::fs::canonicalize(&fx.0)
        .unwrap()
        .to_string_lossy()
        .trim_start_matches(r"\\?\")
        .into();
    (fx, long)
}

/// Replaces the file at `p` with another one holding "theirs" just before the shell runs.
fn swap_before_perform(p: &str) {
    let p = p.to_string();
    BEFORE_PERFORM.with(|b| {
        *b.borrow_mut() = Some(Box::new(move || {
            std::fs::remove_file(&p).unwrap();
            std::fs::write(&p, "theirs").unwrap();
        }))
    });
}

#[test]
fn undo_rename_skips_an_item_swapped_while_the_shell_runs() {
    let _l = SHELL.lock();
    let _c = ComInit::sta();
    let (_fx, d) = long_fixture("swaprename");
    let (a, b) = (p(&d, "a.txt"), p(&d, "b.txt"));
    std::fs::write(&b, "mine").unwrap();
    let op = Op::rename(a.clone(), b.clone()).unwrap();
    swap_before_perform(&b);
    assert!(reverse_with(HWND::default(), vec![op], true).is_empty());
    assert_eq!(std::fs::read_to_string(&b).unwrap(), "theirs");
    assert!(!Path::new(&a).exists());
}

#[test]
fn undo_move_skips_an_item_swapped_while_the_shell_runs() {
    let _l = SHELL.lock();
    let _c = ComInit::sta();
    let (_fx, d) = long_fixture("swapmove");
    std::fs::create_dir_all(d.join("dst")).unwrap();
    let (sx, dx) = (p(&d, "x.txt"), p(&d, "dst\\x.txt"));
    std::fs::write(&dx, "mine").unwrap();
    let op = Op::moved(vec![(sx.clone(), dx.clone())]);
    swap_before_perform(&dx);
    assert!(reverse_with(HWND::default(), vec![op], true).is_empty());
    assert_eq!(std::fs::read_to_string(&dx).unwrap(), "theirs");
    assert!(!Path::new(&sx).exists());
    // The same refusal while another program makes a file at the old path: nothing to redo, or Ctrl+Y would move
    // that file.
    std::fs::write(&dx, "mine").unwrap();
    let op = Op::moved(vec![(sx.clone(), dx.clone())]);
    let (s2, d2) = (sx.clone(), dx.clone());
    BEFORE_PERFORM.with(|b| {
        *b.borrow_mut() = Some(Box::new(move || {
            std::fs::remove_file(&d2).unwrap();
            std::fs::write(&d2, "theirs").unwrap();
            std::fs::write(&s2, "someone else's").unwrap();
        }))
    });
    assert!(reverse_with(HWND::default(), vec![op], true).is_empty());
    assert_eq!(std::fs::read_to_string(&sx).unwrap(), "someone else's");
}

#[test]
fn undo_delete_skips_an_item_swapped_while_the_shell_runs() {
    let _l = SHELL.lock();
    let _c = ComInit::sta();
    let (_fx, d) = long_fixture("swapdelete");
    let n = format!("rexplorer-undo-test-swap-{}.txt", std::process::id());
    let (made, later) = (p(&d, &n), p(&d, &format!("z-{n}")));
    std::fs::write(&made, "mine").unwrap();
    std::fs::write(&later, "mine too").unwrap();
    let op = Op::created(vec![made.clone(), later.clone()]);
    swap_before_perform(&made);
    let r = reverse_with(HWND::default(), vec![op], true);
    assert_eq!(
        std::fs::read_to_string(&made).unwrap(),
        "theirs",
        "the swapped-in file stays"
    );
    // The refusal cancels the items after it in the same operation (the documented behaviour): `later` stays too,
    // and nothing that did not go to the bin is recorded.
    assert!(Path::new(&later).exists());
    assert!(r.is_empty(), "{r:?}");
}

#[path = "../tests/common/dialogs.rs"]
mod dialogs;

/// #84: the re-check with the shell's dialog on screen. A file appears at the old path just before the shell runs,
/// so the move back would ask Replace or Skip. The engine calls PreMoveItem before that dialog, so a swap made while
/// it waited went unseen: pressing Replace moved the swapped-in file over the new one (this test, before the sink
/// also required a free target). Now the sink refuses the move at PreMoveItem, the dialog never shows, and a swap
/// armed for it never happens: both files stay as they are.
#[test]
fn undo_never_reaches_the_conflict_dialog_where_a_swap_would_go_unseen() {
    let _l = SHELL.lock();
    let _c = ComInit::sta();
    let (_fx, d) = long_fixture("swapdialog");
    std::fs::create_dir_all(d.join("dst")).unwrap();
    let (sx, dx) = (p(&d, "x.txt"), p(&d, "dst\\x.txt"));
    std::fs::write(&dx, "mine").unwrap();
    let op = Op::moved(vec![(sx.clone(), dx.clone())]);
    let s2 = sx.clone();
    BEFORE_PERFORM.with(|b| {
        *b.borrow_mut() = Some(Box::new(move || {
            std::fs::write(&s2, "placeholder").unwrap()
        }))
    });
    let d2 = dx.clone();
    let answer = dialogs::answer_conflict_within(40, dialogs::REPLACE, move || {
        std::fs::remove_file(&d2).unwrap();
        std::fs::write(&d2, "theirs").unwrap();
    });
    let r = reverse_both(HWND::default(), vec![op], false);
    let answered = answer.join().unwrap();
    assert!(
        answered.as_ref().is_err_and(|e| e.starts_with("no conflict panel")),
        "{answered:?}"
    );
    assert_eq!(
        std::fs::read_to_string(&dx).ok().as_deref(),
        Some("mine"),
        "not moved: {r:?}"
    );
    assert_eq!(std::fs::read_to_string(&sx).unwrap(), "placeholder");
    assert_eq!(r, Reversed::default());
}

#[test]
fn items_the_shell_cancelled_after_a_swapped_one_stay_undoable() {
    let _l = SHELL.lock();
    let _c = ComInit::sta();
    let (_fx, d) = long_fixture("swapleft");
    let n = format!("rexplorer-undo-test-left-{}.txt", std::process::id());
    let files = [p(&d, &n), p(&d, &format!("y-{n}")), p(&d, &format!("z-{n}"))];
    for f in &files {
        std::fs::write(f, "mine").unwrap();
    }
    let mut log = Log::default();
    log.record(Op::created(files.to_vec()));
    swap_before_perform(&files[0]);
    let entry = log.take(false).unwrap();
    let r = reverse_both(HWND::default(), entry, true);
    assert_eq!(
        std::fs::read_to_string(&files[0]).unwrap(),
        "theirs",
        "the swapped-in file stays"
    );
    assert!(
        Path::new(&files[1]).exists() && Path::new(&files[2]).exists(),
        "the shell cancelled the rest"
    );
    assert!(r.done.is_empty(), "{r:?}");
    assert!(
        matches!(&r.left[..], [Op::Created(v)] if v.iter().map(|(p, _)| p).eq(&files[1..])),
        "{r:?}"
    );
    log.finish(false, r);
    assert!(log.take(true).is_none(), "nothing to redo");
    // The second Ctrl+Z recycles the two that are still ours.
    let again = reverse_both(
        HWND::default(),
        log.take(false).expect("still undoable"),
        true,
    );
    let _bin = out_of_bin(&again.done);
    if again.done.is_empty() && Path::new(&files[1]).exists() {
        println!("skipped: no Recycle Bin");
        return;
    }
    assert!(!Path::new(&files[1]).exists() && !Path::new(&files[2]).exists());
    assert!(again.left.is_empty(), "{again:?}");
    assert!(
        matches!(&again.done[..], [Op::Recycled(v)] if v.len() == 2),
        "{again:?}"
    );
    // Out of the bin again, so the test leaves no bin items behind.
    let back = reverse_with(HWND::default(), again.done, true);
    assert!(
        Path::new(&files[1]).exists() && Path::new(&files[2]).exists(),
        "{back:?}"
    );
}

#[test]
fn recycle_skips_a_path_that_is_gone() {
    let _l = SHELL.lock();
    let _c = ComInit::sta();
    let fx = fixture("gone");
    let n = format!("rexplorer-undo-test-gone-{}.txt", std::process::id());
    let (gone, here) = (p(&fx.0, "gone.txt"), p(&fx.0, &n));
    std::fs::write(&here, "x").unwrap();
    let done = recycle(HWND::default(), &[gone, here.clone()], true);
    let _bin = OutOfBin(done.clone());
    if done.is_empty() && !Path::new(&here).exists() {
        println!("skipped: no Recycle Bin");
        return;
    }
    assert!(
        !Path::new(&here).exists(),
        "the file that exists still goes"
    );
    assert_eq!(
        done.iter().map(|d| d.0.clone()).collect::<Vec<_>>(),
        vec![here.clone()]
    );
    // Out of the user's bin again.
    restore(HWND::default(), &done);
    for _ in 0..50 {
        if Path::new(&here).exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(Path::new(&here).exists());
}

/// Where the Recycle Bin cannot take the old file (here a path past MAX_PATH; the same on a drive without a bin)
/// a Replace never deletes it first: a copy that then fails leaves the old file under its name.
#[test]
fn a_replace_whose_copy_fails_never_leaves_the_name_empty() {
    let _l = SHELL.lock();
    let _c = ComInit::sta();
    let (_fx, d) = long_fixture("review-s1");
    let mut dst = d.join("dst");
    while dst.to_string_lossy().encode_utf16().count() < 270 {
        dst = dst.join("d".repeat(40));
    }
    std::fs::create_dir_all(&dst).unwrap();
    std::fs::create_dir_all(d.join("src")).unwrap();
    let (from, old) = (p(&d, "src\\new.txt"), p(&dst, "new.txt"));
    std::fs::write(&from, "new").unwrap();
    std::fs::write(&old, "old").unwrap();
    std::fs::File::options()
        .write(true)
        .open(&old)
        .unwrap()
        .set_modified(SystemTime::now() - std::time::Duration::from_secs(3600))
        .unwrap();
    let steps = [Step::Replace {
        from: from.clone(),
        old: old.clone(),
        into: dst.to_string_lossy().into_owned(),
    }];
    // The source goes away after the old file went and before the copy (a share gone, a stick pulled).
    let (ops, report) = run_sync_with(HWND::default(), &steps, None, true, &|| {
        std::fs::remove_file(&from).unwrap()
    });
    let _bin = out_of_bin(&ops);
    println!("{ops:?} {report:?}");
    assert!(
        Path::new(&old).exists(),
        "the destination lost its file and got none: {ops:?} {report:?}"
    );
}

/// The bin's settings decide with the drive: turned off, or smaller than the file, it takes nothing.
#[test]
fn the_bin_takes_a_file_only_where_it_is_on_and_large_enough() {
    assert!(
        bin_holds(None, None, u64::MAX),
        "no settings yet: the defaults"
    );
    assert!(bin_holds(Some(0), Some(100), 100 << 20));
    assert!(
        !bin_holds(Some(0), Some(100), (100 << 20) + 1),
        "larger than the bin"
    );
    assert!(
        !bin_holds(Some(1), Some(100), 1),
        "turned off for the drive"
    );
    // This machine's own temp folder: a fixed drive whose bin is on (the sync tests rely on it).
    let fx = fixture("bintakes");
    let (_, dst) = replace_fixture(&fx);
    assert!(bin_takes(&format!("{dst}\\new.txt")));
    assert!(!bin_takes(r"\\server\share\a.txt") && !bin_takes(r"\\?\C:\a.txt"));
    assert!(
        !bin_takes("Q:\\nowhere\\a.txt") || std::path::Path::new("Q:\\").exists(),
        "a drive that is not there"
    );
    // The sync dialog asks for every file to replace, on the window's thread.
    let at = std::time::Instant::now();
    for _ in 0..10_000 {
        assert!(bin_takes(&format!("{dst}\\new.txt")));
    }
    println!(
        "bin_takes: {:?} for 10,000 files of one folder",
        at.elapsed()
    );
    assert!(at.elapsed().as_secs() < 5, "{:?}", at.elapsed());
}

/// Review of the fixes, S1: the compare pairs names by the file system's fold (any script), `run_sync_with`
/// finds its in-place file again by ASCII case only. A pair whose names differ in the case of a letter outside
/// ASCII must still be left out of what Undo owns, and counted as replaced.
#[test]
fn an_in_place_replace_is_not_undos_when_the_names_differ_in_non_ascii_case() {
    let _l = SHELL.lock();
    let _c = ComInit::sta();
    let fx = fixture("review2-case");
    std::fs::create_dir_all(fx.0.join("src")).unwrap();
    std::fs::create_dir_all(fx.0.join("dst")).unwrap();
    let (src, dst) = (p(&fx.0, "src"), p(&fx.0, "dst"));
    let (from, old) = (
        format!("{src}\\\u{c9}t\u{e9}.txt"),
        format!("{dst}\\\u{e9}t\u{e9}.txt"),
    );
    std::fs::write(&from, "new").unwrap();
    std::fs::write(&old, "old").unwrap();
    std::fs::File::options()
        .write(true)
        .open(&old)
        .unwrap()
        .set_modified(SystemTime::now() - std::time::Duration::from_secs(3600))
        .unwrap();
    let steps = [Step::Replace {
        from: from.clone(),
        old: old.clone(),
        into: dst.clone(),
    }];
    NO_BIN.set(true);
    let (ops, report) = run_sync_with(HWND::default(), &steps, None, true, &|| {});
    NO_BIN.set(false);
    let _bin = out_of_bin(&ops);
    println!("{ops:?} {report:?}");
    assert_eq!(
        std::fs::read_to_string(&old).ok().as_deref(),
        Some("new"),
        "replaced in place: {report:?}"
    );
    assert_eq!(
        std::fs::read_dir(&dst).unwrap().count(),
        1,
        "one file under one name"
    );
    assert!(
        ops.is_empty(),
        "Undo owns the newer file, which it could only delete: {ops:?}"
    );
    assert_eq!((report.copied, report.replaced), (0, 1), "{report:?}");
}

/// Review of the fixes, S1: the same for the other in-place case, an old file whose path is past MAX_PATH, when
/// the copy succeeds: Undo must not own the newer file.
#[test]
fn an_in_place_replace_past_max_path_is_not_undos() {
    let _l = SHELL.lock();
    let _c = ComInit::sta();
    let (_fx, d) = long_fixture("review2-long");
    let mut dst = d.join("dst");
    while dst.to_string_lossy().encode_utf16().count() < 270 {
        dst = dst.join("d".repeat(40));
    }
    std::fs::create_dir_all(&dst).unwrap();
    std::fs::create_dir_all(d.join("src")).unwrap();
    let (from, old) = (p(&d, "src\\new.txt"), p(&dst, "new.txt"));
    std::fs::write(&from, "new").unwrap();
    std::fs::write(&old, "old").unwrap();
    std::fs::File::options()
        .write(true)
        .open(&old)
        .unwrap()
        .set_modified(SystemTime::now() - std::time::Duration::from_secs(3600))
        .unwrap();
    let steps = [Step::Replace {
        from: from.clone(),
        old: old.clone(),
        into: dst.to_string_lossy().into_owned(),
    }];
    let (ops, report) = run_sync_with(HWND::default(), &steps, None, true, &|| {});
    let _bin = out_of_bin(&ops);
    println!("{ops:?} {report:?}");
    assert_eq!(
        std::fs::read_to_string(&old).ok().as_deref(),
        Some("new"),
        "replaced in place: {report:?}"
    );
    assert!(
        ops.is_empty(),
        "Undo owns the newer file, which it could only delete: {ops:?}"
    );
    assert_eq!((report.copied, report.replaced), (0, 1), "{report:?}");
}

#[test]
fn forward_rename_refuses_same_name_replacement_captured_before_edit() {
    let (_fx, d) = long_fixture("forward-swap");
    let a = p(&d, "a.txt");
    std::fs::write(&a, "original").unwrap();
    let proof = RenameTarget::capture(&a).unwrap();
    std::fs::rename(&a, d.join("moved-away.txt")).unwrap();
    std::fs::write(&a, "replacement").unwrap();
    assert!(rename_exact(&proof, "new.txt").is_err());
    assert_eq!(std::fs::read_to_string(&a).unwrap(), "replacement");
    assert_eq!(
        std::fs::read_to_string(d.join("moved-away.txt")).unwrap(),
        "original"
    );
    assert!(!d.join("new.txt").exists());
}

#[test]
fn forward_batch_revalidates_after_preview_and_never_overwrites() {
    let (_fx, d) = long_fixture("forward-batch");
    for n in ["a.txt", "b.txt", "occupied.txt"] {
        std::fs::write(d.join(n), n).unwrap();
    }
    let plan = test_plan(&[(p(&d, "a.txt"), s("occupied.txt")), (p(&d, "b.txt"), s("new.txt"))]);
    swap_before_perform(&p(&d, "b.txt"));
    let r = rename_batch(HWND::default(), &plan, true);
    assert!(r.why.is_some(), "{r:?}");
    assert_eq!(r.done, [(p(&d, "a.txt"), p(&d, "occupied (2).txt"))]);
    assert_eq!(
        std::fs::read_to_string(d.join("occupied.txt")).unwrap(),
        "occupied.txt"
    );
    assert_eq!(
        std::fs::read_to_string(d.join("occupied (2).txt")).unwrap(),
        "a.txt"
    );
    assert_eq!(std::fs::read_to_string(d.join("b.txt")).unwrap(), "theirs");
    assert!(!d.join("new.txt").exists());
    let back = reverse_with(HWND::default(), r.ops, true);
    assert_eq!(back.len(), 1);
    assert_eq!(std::fs::read_to_string(d.join("a.txt")).unwrap(), "a.txt");
}

#[test]
fn second_cycle_phase_keeps_original_proof_for_temporary_name() {
    let (_fx, d) = long_fixture("cycle-swap");
    for n in ["a.txt", "b.txt"] {
        std::fs::write(d.join(n), n).unwrap();
    }
    let plan = test_plan(&[(p(&d, "a.txt"), s("b.txt")), (p(&d, "b.txt"), s("a.txt"))]);
    let temp = p(&d, "~rexplorer-rename-1.tmp");
    let stolen = d.join("moved-away.txt");
    // Between the two phases, another process swaps the first temporary
    // path. The second phase must not recapture the replacement's identity.
    BEFORE_PERFORM.with(|b| {
        *b.borrow_mut() = Some(Box::new(move || {
            BEFORE_PERFORM.with(|b| {
                *b.borrow_mut() = Some(Box::new(move || {
                    std::fs::rename(&temp, &stolen).unwrap();
                    std::fs::write(&temp, "replacement").unwrap();
                }))
            })
        }))
    });
    let r = rename_steps(HWND::default(), &plan, true);
    assert!(r.why.is_some(), "{r:?}");
    assert_eq!(
        std::fs::read_to_string(d.join("~rexplorer-rename-1.tmp")).unwrap(),
        "replacement"
    );
    assert_eq!(
        std::fs::read_to_string(d.join("moved-away.txt")).unwrap(),
        "a.txt"
    );
    assert!(!d.join("a.txt").exists() && !d.join("b.txt").exists());
    reverse_with(HWND::default(), r.ops, true);
    assert_eq!(std::fs::read_to_string(d.join("b.txt")).unwrap(), "b.txt");
    assert_eq!(
        std::fs::read_to_string(d.join("~rexplorer-rename-1.tmp")).unwrap(),
        "replacement"
    );
}

#[test]
fn single_case_only_change_and_undo_preserve_the_same_identity() {
    let (_fx, d) = long_fixture("case-only");
    let a = p(&d, "name.txt");
    std::fs::write(&a, "original").unwrap();
    let id = id_of(&a).unwrap();
    let proof = RenameTarget::capture(&a).unwrap();
    let op = rename_exact(&proof, "NAME.txt").unwrap();
    assert_eq!(tree(&d), ["NAME.txt=original"]);
    assert_eq!(id_of(&p(&d, "NAME.txt")), Some(id));
    let back = reverse_with(HWND::default(), vec![op], true);
    assert_eq!(back.len(), 1);
    assert_eq!(tree(&d), ["name.txt=original"]);
    assert_eq!(id_of(&a), Some(id));
}

// env: requires a volume that supports per-directory case sensitivity and a
// user allowed to enable it on their own empty temporary test directory.
#[test]
fn case_sensitive_two_distinct_names_swap_and_undo_if_supported() {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;

    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        FILE_CASE_SENSITIVE_INFO,
        FILE_FLAG_BACKUP_SEMANTICS,
        FILE_WRITE_ATTRIBUTES,
        FileCaseSensitiveInfo,
        SetFileInformationByHandle,
    };
    let (_fx, d) = long_fixture("case-sensitive");
    let Ok(dir) = std::fs::OpenOptions::new()
        .access_mode(FILE_WRITE_ATTRIBUTES.0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
        .open(&d)
    else {
        return;
    };
    let info = FILE_CASE_SENSITIVE_INFO { Flags: 1 };
    let enabled = unsafe {
        SetFileInformationByHandle(
            HANDLE(dir.as_raw_handle()),
            FileCaseSensitiveInfo,
            (&info as *const FILE_CASE_SENSITIVE_INFO).cast(),
            size_of::<FILE_CASE_SENSITIVE_INFO>() as u32,
        )
    };
    drop(dir);
    if enabled.is_err() {
        return;
    }
    std::fs::write(d.join("A.txt"), "upper").unwrap();
    let b = d.join("a.txt");
    let Ok(file) = std::fs::OpenOptions::new().write(true).create_new(true).open(&b) else {
        return;
    };
    use std::io::Write;
    (&file).write_all(b"lower").unwrap();
    drop(file);
    let plan = test_plan(&[(p(&d, "A.txt"), s("a.txt")), (p(&d, "a.txt"), s("A.txt"))]);
    let r = rename_steps(HWND::default(), &plan, true);
    assert!(r.why.is_none(), "{r:?}");
    assert_eq!(std::fs::read_to_string(d.join("A.txt")).unwrap(), "lower");
    assert_eq!(std::fs::read_to_string(d.join("a.txt")).unwrap(), "upper");
    let back = reverse_with(HWND::default(), r.ops, true);
    assert_eq!(back.len(), 4);
    assert_eq!(std::fs::read_to_string(d.join("A.txt")).unwrap(), "upper");
    assert_eq!(std::fs::read_to_string(d.join("a.txt")).unwrap(), "lower");
}

/// env: run separately on a real Windows local volume in release mode.
/// This measures actual proof capture, commit and undo; no wall-clock budget
/// is a correctness assertion because disk and endpoint scanning dominate.
#[test]
#[ignore = "native 1k/10k rename commit and undo benchmark"]
fn verified_rename_commit_and_undo_benchmark() {
    for count in [1_000, 10_000] {
        let (_fx, d) = long_fixture(&format!("native-rename-{count}"));
        let plan: Vec<_> = (0..count)
            .map(|i| {
                let f = p(&d, &format!("f{i}.txt"));
                std::fs::write(&f, i.to_string()).unwrap();
                (f, format!("g{i}.txt"))
            })
            .collect();
        let t = std::time::Instant::now();
        let verified = test_plan(&plan);
        let capture = t.elapsed();
        let t = std::time::Instant::now();
        let r = rename_batch(HWND::default(), &verified, true);
        let commit = t.elapsed();
        assert!(r.why.is_none() && r.done.len() == count, "{:?}", r.why);
        let t = std::time::Instant::now();
        let restored = reverse_with(HWND::default(), r.ops, true);
        let undo = t.elapsed();
        assert_eq!(restored.len(), count);
        for (i, (path, _)) in plan.iter().enumerate() {
            assert_eq!(std::fs::read_to_string(path).unwrap(), i.to_string());
        }
        eprintln!("count={count} capture={capture:?} commit={commit:?} undo={undo:?}");
    }
}
