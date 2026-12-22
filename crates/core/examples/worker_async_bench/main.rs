//! FileArk worker/async benchmark. Run on Windows in a disposable directory.
//! All workloads use generated fixtures. Never benchmark a user's files implicitly.
mod burst;
mod hash;
mod io;
mod net;
mod probe;
mod sched;
mod shell;

use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

pub struct Outcome {
    pub elapsed: Duration,
    pub latencies: Vec<Duration>,
    pub work: u64,
    pub checksum: u64,
}

const CSV: &str = "scenario,mode,concurrency,repeat,wall_ms,p50_ms,p95_ms,p99_ms,work,checksum,baseline_private,peak_private,peak_workingset,baseline_threads,peak_threads,cpu_ms,sta_queue_p99_ms,sta_queue_max_ms";
const FILE_BYTES: usize = 8 * 1024 * 1024;

fn fixture(root: &Path) {
    // Refuse existing trees. No recursive deletion; caller owns cleanup.
    fs::create_dir(root).expect("fixture path must be new");
    for i in 0..16 {
        let dir = root.join(format!("d{i}"));
        fs::create_dir(&dir).unwrap();
        for j in 0..128 {
            fs::write(
                dir.join(format!("file-{j:03}.txt")),
                format!("FileArk synthetic fixture {i}/{j}\n"),
            )
            .unwrap();
        }
    }
    let data = root.join("data");
    fs::create_dir(&data).unwrap();
    for i in 0..16_u8 {
        let mut f = File::create(data.join(format!("f{i}.bin"))).unwrap();
        let chunk = vec![i + 1; 256 * 1024];
        for _ in 0..(FILE_BYTES / chunk.len()) {
            f.write_all(&chunk).unwrap();
        }
        f.sync_all().unwrap();
    }
    let media = root.join("media");
    fs::create_dir(&media).unwrap();
    for i in 0..32_u8 {
        // 256x256 24-bit uncompressed BMP; rows naturally 4-byte aligned.
        let pixel_bytes = 256_u32 * 256 * 3;
        let mut bmp = Vec::with_capacity(54 + pixel_bytes as usize);
        bmp.extend_from_slice(b"BM");
        bmp.extend_from_slice(&(54 + pixel_bytes).to_le_bytes());
        bmp.extend_from_slice(&[0; 4]);
        bmp.extend_from_slice(&54_u32.to_le_bytes());
        bmp.extend_from_slice(&40_u32.to_le_bytes());
        bmp.extend_from_slice(&256_i32.to_le_bytes());
        bmp.extend_from_slice(&256_i32.to_le_bytes());
        bmp.extend_from_slice(&1_u16.to_le_bytes());
        bmp.extend_from_slice(&24_u16.to_le_bytes());
        bmp.extend_from_slice(&0_u32.to_le_bytes());
        bmp.extend_from_slice(&pixel_bytes.to_le_bytes());
        bmp.extend_from_slice(&[0; 16]);
        assert_eq!(bmp.len(), 54);
        for y in 0..256_u16 {
            for x in 0..256_u16 {
                bmp.extend_from_slice(&[x as u8, y as u8, i.wrapping_mul(8)]);
            }
        }
        fs::write(media.join(format!("i{i}.bmp")), bmp).unwrap();
    }
}

fn pct(sorted: &[Duration], p: usize) -> f64 {
    if sorted.is_empty() {
        return f64::NAN;
    }
    let n = sorted.len();
    let rank = (n * p).div_ceil(100).clamp(1, n);
    sorted[rank - 1].as_secs_f64() * 1000.0
}

fn mode(s: &str) -> sched::Mode {
    match s {
        "thread" => sched::Mode::Thread,
        "pool" => sched::Mode::Pool,
        _ => panic!("unexpected blocking mode"),
    }
}
fn trial(root: &Path, scenario: &str, method: &str, workers: usize, repeat: usize) {
    let monitor = probe::Probe::start();
    let mut out = match scenario {
        "shell" => shell::shell(root, mode(method), workers),
        "thumbnail" => shell::thumbnail(root, mode(method), workers),
        "hash" => hash::run(root, mode(method), workers),
        "read" if method == "iocp" => io::iocp(root, workers),
        "read" => io::blocking(root, mode(method), workers),
        "loopback" => net::run(method, workers),
        "burst" => burst::run(method, workers),
        _ => panic!("unknown trial"),
    };
    let m = monitor.finish();
    out.latencies.sort_unstable();
    assert!(!out.latencies.is_empty() && out.work > 0, "empty trial");
    println!(
        "{scenario},{method},{workers},{repeat},{:.3},{:.3},{:.3},{:.3},{},{:016x},{},{},{},{},{},{:.3},{:.3},{:.3}",
        out.elapsed.as_secs_f64() * 1000.,
        pct(&out.latencies, 50),
        pct(&out.latencies, 95),
        pct(&out.latencies, 99),
        out.work,
        out.checksum,
        m.baseline_private,
        m.peak_private,
        m.peak_working,
        m.baseline_threads,
        m.peak_threads,
        m.cpu_ms,
        m.ui_p99_ms,
        m.ui_max_ms
    );
}

fn child_trial(
    exe: &Path,
    root: &Path,
    scenario: &str,
    method: &str,
    workers: usize,
    repeat: usize,
) -> Result<String, String> {
    let tag = format!("{scenario}-{method}-{workers}-{repeat}");
    let log = root.join(format!("{tag}.log"));
    let error_log = root.join(format!("{tag}.err"));
    let stdout = File::create(&log).map_err(|e| e.to_string())?;
    let stderr = File::create(&error_log).map_err(|e| e.to_string())?;
    let mut child = Command::new(exe)
        .arg("--trial")
        .arg(root)
        .arg(scenario)
        .arg(method)
        .arg(workers.to_string())
        .arg(repeat.to_string())
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr))
        .spawn()
        .map_err(|e| e.to_string())?;
    let start = Instant::now();
    loop {
        if let Some(exit) = child.try_wait().map_err(|e| e.to_string())? {
            if !exit.success() {
                return Err(format!(
                    "{tag}: {exit}; {}",
                    fs::read_to_string(&error_log)
                        .unwrap_or_default()
                        .chars()
                        .take(1200)
                        .collect::<String>()
                ));
            }
            let data = fs::read_to_string(&log).map_err(|e| e.to_string())?;
            let line = data
                .lines()
                .find(|l| l.starts_with(&format!("{scenario},{method},")))
                .ok_or_else(|| format!("missing result {tag}"))?;
            return Ok(line.to_owned());
        }
        if start.elapsed() > Duration::from_secs(45) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("{tag}: 45s timeout"));
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn driver(root: PathBuf, csv: PathBuf) {
    fixture(&root);
    let exe = std::env::current_exe().expect("runner executable");
    let mut f = File::create(&csv).expect("CSV output");
    writeln!(f, "{CSV}").unwrap();
    println!("{CSV}");
    let scenarios: [(&str, &[&str], &[usize]); 6] = [
        ("shell", &["thread", "pool"], &[1, 2, 4, 8]),
        ("thumbnail", &["thread", "pool"], &[1, 2, 4]),
        ("hash", &["thread", "pool"], &[1, 2, 4, 8]),
        ("read", &["thread", "pool", "iocp"], &[1, 2, 4, 8]),
        ("loopback", &["thread", "pool", "nonblocking"], &[4, 16, 32]),
        ("burst", &["unbounded", "coalesced"], &[2, 4]),
    ];
    let mut identities: BTreeMap<String, (String, String)> = BTreeMap::new();
    let mut failed = 0;
    let mut successes = 0;
    for (scenario, methods, levels) in scenarios {
        // Prime filesystem/Shell caches with one unrecorded trial on the same fixture.
        // Never claim this is a cold-cache experiment.
        match child_trial(
            &exe,
            &root,
            scenario,
            if scenario == "burst" {
                "coalesced"
            } else {
                "pool"
            },
            2,
            0,
        ) {
            Ok(_) => (),
            Err(e) => eprintln!("warmup {e}"),
        }
        for &workers in levels {
            // Counterbalance order over three independent child processes per variant.
            for repeat in 1..=3 {
                for j in 0..methods.len() {
                    let method = methods[(j + repeat - 1) % methods.len()];
                    match child_trial(&exe, &root, scenario, method, workers, repeat) {
                        Ok(line) => {
                            let parts: Vec<&str> = line.split(',').collect();
                            if parts.len() != CSV.split(',').count() {
                                eprintln!("TRIAL_ERROR invalid CSV row: {line}");
                                failed += 1;
                                continue;
                            }
                            let check = (parts[8].to_owned(), parts[9].to_owned());
                            if let Some(first) = identities.get(scenario) {
                                if first != &check {
                                    eprintln!(
                                        "MISMATCH {scenario}: expected {first:?}, got {check:?}; not comparable"
                                    );
                                    failed += 1;
                                    continue;
                                }
                            } else {
                                identities.insert(scenario.to_string(), check);
                            }
                            println!("{line}");
                            writeln!(f, "{line}").unwrap();
                            f.flush().unwrap();
                            successes += 1;
                        }
                        Err(e) => {
                            eprintln!("TRIAL_ERROR {e}");
                            failed += 1;
                        }
                    }
                }
            }
        }
    }
    eprintln!(
        "RESULT_SUMMARY successful={successes} failed={failed} fixture={}",
        root.display()
    );
    if successes == 0 {
        std::process::exit(1);
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    match a.get(1).map(String::as_str) {
        Some("--trial") if a.len() == 7 => trial(
            Path::new(&a[2]),
            &a[3],
            &a[4],
            a[5].parse().unwrap(),
            a[6].parse().unwrap(),
        ),
        Some("--run") if a.len() == 4 => driver(PathBuf::from(&a[2]), PathBuf::from(&a[3])),
        _ => {
            eprintln!("usage: worker_async_bench --run NEW_FIXTURE_DIR RESULTS.csv");
            std::process::exit(2);
        }
    }
}
