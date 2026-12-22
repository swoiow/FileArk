//! Controlled runtime comparison: matched fixtures and concurrency; no production dependency changes.
//! Windows only; all paths are freshly generated under the supplied fixture root.
//! Measures complete batches (including runtime/pool startup and shutdown), with warm filesystem
//! cache, matching job counts, max in-flight requests, block sizes and sample validation.
//! Copy is completion, not durable sync. TCP server is a separate process. Hash calls FileArk's
//! existing BCrypt function; Compio directory listing is a blocking adapter, not native async.
//! Native raw IOCP is a read-only control. Sampled telemetry and STA queue are proxy metrics.
#[allow(dead_code)]
#[path = "../../../crates/core/src/hash.rs"]
mod fileark_hash;
mod native;
#[path = "../../../crates/core/examples/worker_async_bench/probe.rs"]
mod probe;
use futures::{StreamExt, stream};
use std::{
    fs::{self, File},
    io::{self, BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    thread,
    time::{Duration, Instant},
};
type Res<T> = io::Result<T>;
const BLOCK: usize = 256 * 1024;
const LARGE: usize = 8 * 1024 * 1024;
const SMALL: usize = 4096;
const REQ: usize = 256;
const RESPONSE: [u8; 256] = [77; 256];
const HEADER: &str = "scenario,backend,concurrency,repeat,jobs,bytes,wall_ms,p50_ms,p95_ms,p99_ms,checksum,base_private,peak_private,peak_working,base_threads,peak_threads,cpu_ms,sta_p99_ms,sta_max_ms";
type Job = (u64, Duration);
fn err(s: &str) -> io::Error {
    io::Error::other(s)
}
fn byte(i: usize) -> u8 {
    (i % 251 + 1) as u8
}
fn input(root: &Path, scenario: &str, i: usize) -> PathBuf {
    match scenario {
        "large" | "copy" | "hash" => root.join("large").join(format!("{i}.bin")),
        "small" => root.join("small").join(format!("{i}.bin")),
        "dir" => root.join("dirs").join(format!("d{}", i % 32)),
        _ => unreachable!(),
    }
}
fn fixture(root: &Path) -> Res<()> {
    fs::create_dir(root)?;
    for x in ["large", "small", "dirs", "out"] {
        fs::create_dir(root.join(x))?;
    }
    for i in 0..16 {
        let mut f = File::create(input(root, "large", i))?;
        let b = vec![byte(i); BLOCK];
        for _ in 0..LARGE / BLOCK {
            f.write_all(&b)?;
        }
        f.sync_all()?;
    }
    for i in 0..512 {
        fs::write(input(root, "small", i), vec![byte(i); SMALL])?;
    }
    for i in 0..32 {
        let d = input(root, "dir", i);
        fs::create_dir(&d)?;
        for j in 0..128 {
            fs::write(d.join(format!("{j:03}.txt")), b"FileArk")?;
        }
    }
    Ok(())
}
fn jobs(s: &str) -> usize {
    match s {
        "large" | "copy" | "hash" => 16,
        "small" => 512,
        "dir" => 128,
        "net" => REQ,
        _ => unreachable!(),
    }
}
fn bytes(s: &str) -> usize {
    match s {
        "large" | "copy" | "hash" => LARGE,
        "small" => SMALL,
        "net" => RESPONSE.len(),
        _ => 0,
    }
}
fn sample(b: &[u8], i: usize) -> Res<u64> {
    let e = byte(i);
    if b.is_empty() || b[0] != e || b[b.len() / 2] != e || b[b.len() - 1] != e {
        return Err(err("fixture mismatch"));
    }
    Ok(u64::from(e) * b.len() as u64)
}
const HASHES: [[u8; 32]; 16] = [
    [
        187, 146, 155, 189, 206, 133, 253, 188, 144, 58, 70, 62, 150, 99, 10, 37, 248, 182, 239,
        91, 118, 9, 14, 36, 205, 146, 234, 143, 180, 123, 47, 101,
    ],
    [
        133, 78, 221, 78, 130, 251, 47, 207, 13, 186, 165, 194, 31, 40, 205, 111, 30, 20, 182, 189,
        45, 145, 207, 165, 58, 135, 91, 159, 156, 155, 255, 226,
    ],
    [
        92, 47, 156, 100, 129, 112, 120, 127, 189, 39, 247, 246, 95, 87, 88, 68, 36, 28, 204, 225,
        72, 177, 203, 120, 118, 13, 96, 115, 109, 203, 51, 128,
    ],
    [
        8, 51, 128, 154, 149, 175, 181, 148, 25, 103, 124, 99, 136, 61, 78, 198, 50, 34, 172, 131,
        70, 17, 230, 157, 152, 189, 62, 4, 154, 145, 146, 18,
    ],
    [
        169, 28, 178, 48, 57, 65, 4, 222, 189, 8, 197, 232, 99, 163, 25, 198, 7, 156, 124, 167,
        175, 53, 131, 247, 165, 176, 156, 121, 20, 107, 8, 217,
    ],
    [
        209, 158, 200, 34, 243, 193, 188, 165, 102, 75, 77, 210, 247, 110, 185, 184, 40, 132, 179,
        51, 226, 137, 11, 96, 217, 130, 145, 6, 204, 225, 238, 236,
    ],
    [
        21, 211, 103, 2, 116, 238, 156, 195, 106, 245, 15, 238, 158, 109, 73, 22, 76, 158, 236, 34,
        40, 212, 143, 226, 158, 79, 49, 58, 163, 120, 74, 145,
    ],
    [
        195, 55, 175, 120, 160, 161, 108, 109, 166, 179, 92, 59, 70, 234, 34, 145, 207, 173, 199,
        165, 92, 187, 13, 63, 9, 253, 128, 19, 79, 38, 165, 164,
    ],
    [
        76, 23, 137, 140, 71, 230, 114, 6, 228, 18, 168, 9, 46, 74, 141, 51, 242, 154, 230, 191,
        119, 90, 88, 7, 44, 180, 131, 66, 128, 73, 207, 33,
    ],
    [
        222, 23, 201, 0, 56, 119, 239, 85, 126, 226, 16, 51, 215, 203, 131, 156, 78, 166, 76, 195,
        54, 95, 38, 247, 236, 66, 156, 66, 141, 38, 144, 80,
    ],
    [
        99, 209, 2, 82, 112, 6, 235, 157, 124, 234, 167, 73, 191, 102, 48, 37, 67, 213, 153, 220,
        114, 12, 38, 21, 240, 110, 136, 251, 168, 144, 222, 88,
    ],
    [
        249, 202, 13, 124, 217, 130, 255, 220, 124, 212, 221, 72, 229, 109, 163, 139, 189, 76, 57,
        29, 25, 245, 239, 147, 37, 216, 99, 6, 89, 74, 181, 3,
    ],
    [
        229, 87, 87, 165, 59, 24, 157, 145, 21, 212, 175, 224, 15, 58, 167, 224, 240, 217, 76, 58,
        143, 136, 225, 182, 10, 95, 250, 140, 218, 146, 114, 123,
    ],
    [
        24, 183, 215, 235, 136, 74, 56, 88, 65, 135, 33, 197, 191, 201, 219, 188, 144, 203, 255,
        106, 112, 225, 212, 148, 38, 187, 83, 125, 87, 136, 255, 29,
    ],
    [
        13, 158, 185, 64, 231, 160, 238, 72, 179, 237, 31, 218, 198, 197, 191, 184, 13, 134, 31,
        23, 154, 116, 234, 197, 34, 173, 165, 72, 19, 248, 167, 185,
    ],
    [
        6, 141, 33, 218, 177, 130, 50, 202, 140, 228, 111, 226, 82, 24, 136, 65, 36, 227, 17, 103,
        29, 243, 126, 185, 145, 205, 122, 214, 211, 232, 184, 88,
    ],
];
fn hash_job(root: &Path, i: usize) -> Res<u64> {
    let digest = fileark_hash::file(
        &input(root, "hash", i),
        u64::MAX,
        &std::sync::atomic::AtomicBool::new(false),
    )
    .map_err(io::Error::other)?;
    if digest != HASHES[i] {
        return Err(err("SHA256 mismatch"));
    }
    Ok(u64::from_le_bytes(digest[..8].try_into().unwrap()))
}
fn count_dir(path: PathBuf) -> Res<u64> {
    let mut n = 0;
    for item in fs::read_dir(path)? {
        item?;
        n += 1;
    }
    Ok(n)
}
fn expected(s: &str, i: usize) -> u64 {
    match s {
        "dir" => 128,
        "hash" => u64::from_le_bytes(HASHES[i][..8].try_into().unwrap()),
        "net" => RESPONSE.len() as u64,
        _ => u64::from(byte(i)) * bytes(s) as u64,
    }
}
fn std_job(root: &Path, s: &str, i: usize, addr: Option<SocketAddr>) -> Res<u64> {
    if s == "dir" {
        return count_dir(input(root, s, i));
    }
    if s == "hash" {
        return hash_job(root, i);
    }
    if s == "net" {
        let mut sock = TcpStream::connect(addr.unwrap())?;
        sock.set_nodelay(true)?;
        sock.write_all(&[1])?;
        let mut b = [0; RESPONSE.len()];
        sock.read_exact(&mut b)?;
        if b != RESPONSE {
            return Err(err("network response"));
        }
        return Ok(b.len() as u64);
    }
    let mut file = File::open(input(root, s, i))?;
    let mut dst = if s == "copy" {
        Some(File::create(root.join("out").join(format!("{i}.bin")))?)
    } else {
        None
    };
    let block = BLOCK.min(bytes(s));
    let mut b = vec![0; block];
    let mut sum = 0;
    for _ in 0..bytes(s) / block {
        file.read_exact(&mut b)?;
        sum += sample(&b, i)?;
        if let Some(d) = dst.as_mut() {
            d.write_all(&b)?;
        }
    }
    if let Some(d) = dst.as_mut() {
        d.flush()?;
    }
    Ok(sum)
}
async fn tokio_job(root: &Path, s: &str, i: usize, addr: Option<SocketAddr>) -> Res<u64> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    if s == "hash" {
        let root = root.to_owned();
        return tokio::task::spawn_blocking(move || hash_job(&root, i))
            .await
            .map_err(|e| io::Error::other(e.to_string()))?;
    }
    if s == "dir" {
        let mut d = tokio::fs::read_dir(input(root, s, i)).await?;
        let mut n = 0;
        while d.next_entry().await?.is_some() {
            n += 1;
        }
        return Ok(n);
    }
    if s == "net" {
        let mut sock = tokio::net::TcpStream::connect(addr.unwrap()).await?;
        sock.set_nodelay(true)?;
        sock.write_all(&[1]).await?;
        let mut b = [0; RESPONSE.len()];
        sock.read_exact(&mut b).await?;
        if b != RESPONSE {
            return Err(err("network response"));
        }
        return Ok(b.len() as u64);
    }
    let mut file = tokio::fs::File::open(input(root, s, i)).await?;
    let block = BLOCK.min(bytes(s));
    file.set_max_buf_size(block);
    let mut dst = if s == "copy" {
        let mut f = tokio::fs::File::create(root.join("out").join(format!("{i}.bin"))).await?;
        f.set_max_buf_size(block);
        Some(f)
    } else {
        None
    };
    let mut b = vec![0; block];
    let mut sum = 0;
    for _ in 0..bytes(s) / block {
        file.read_exact(&mut b).await?;
        sum += sample(&b, i)?;
        if let Some(d) = dst.as_mut() {
            d.write_all(&b).await?;
        }
    }
    if let Some(d) = dst.as_mut() {
        d.flush().await?;
    }
    Ok(sum)
}
async fn compio_job(root: &Path, s: &str, i: usize, addr: Option<SocketAddr>) -> Res<u64> {
    use compio::io::{AsyncReadAtExt, AsyncReadExt, AsyncWriteAtExt, AsyncWriteExt};
    if s == "hash" {
        let root = root.to_owned();
        return compio::runtime::spawn_blocking(move || hash_job(&root, i))
            .await
            .map_err(|e| io::Error::other(e.to_string()))?;
    }
    if s == "dir" {
        let path = input(root, s, i);
        return compio::runtime::spawn_blocking(move || count_dir(path))
            .await
            .map_err(|e| io::Error::other(e.to_string()))?;
    }
    if s == "net" {
        let mut sock = compio::net::TcpStream::connect(addr.unwrap()).await?;
        sock.set_nodelay(true)?;
        sock.write_all(vec![1u8]).await.0?;
        let compio::BufResult(r, b) = sock.read_exact(Vec::with_capacity(RESPONSE.len())).await;
        r?;
        if b.as_slice() != RESPONSE {
            return Err(err("network response"));
        }
        return Ok(b.len() as u64);
    }
    let file = compio::fs::File::open(input(root, s, i)).await?;
    let mut dst = if s == "copy" {
        Some(compio::fs::File::create(root.join("out").join(format!("{i}.bin"))).await?)
    } else {
        None
    };
    let block = BLOCK.min(bytes(s));
    let mut b = vec![0; block];
    let mut sum = 0;
    for offset in (0..bytes(s)).step_by(block) {
        b.clear();
        let compio::BufResult(r, returned) = file.read_exact_at(b, offset as u64).await;
        r?;
        b = returned;
        sum += sample(&b, i)?;
        if let Some(d) = dst.as_mut() {
            let compio::BufResult(r, returned) = d.write_all_at(b, offset as u64).await;
            r?;
            b = returned;
        }
    }
    Ok(sum) // completion-based writes are complete on return; no durable sync for any backend
}
fn lane(
    root: &Path,
    s: &str,
    addr: Option<SocketAddr>,
    next: &AtomicUsize,
    start: Instant,
) -> Res<Vec<(usize, Job)>> {
    let mut result = Vec::new();
    loop {
        let i = next.fetch_add(1, Ordering::Relaxed);
        if i >= jobs(s) {
            break;
        }
        let v = std_job(root, s, i, addr)?;
        result.push((i, (v, start.elapsed())));
    }
    Ok(result)
}
fn std_pool(
    root: &Path,
    s: &str,
    c: usize,
    addr: Option<SocketAddr>,
    start: Instant,
) -> Res<Vec<(usize, Job)>> {
    let next = AtomicUsize::new(0);
    thread::scope(|scope| {
        let handles = (0..c)
            .map(|_| scope.spawn(|| lane(root, s, addr, &next, start)))
            .collect::<Vec<_>>();
        let mut out = Vec::new();
        for h in handles {
            out.extend(h.join().map_err(|_| err("worker panic"))??);
        }
        Ok(out)
    })
}
fn tokio_runtime(c: usize, multi: bool) -> Res<tokio::runtime::Runtime> {
    let mut b = if multi {
        let mut b = tokio::runtime::Builder::new_multi_thread();
        b.worker_threads(4.min(c));
        b
    } else {
        tokio::runtime::Builder::new_current_thread()
    };
    b.max_blocking_threads(c).enable_all().build()
}
fn tokio_run(
    root: &Path,
    s: &str,
    c: usize,
    addr: Option<SocketAddr>,
    start: Instant,
    mode: &str,
) -> Res<Vec<(usize, Job)>> {
    let rt = tokio_runtime(c, mode == "tokio4")?;
    rt.block_on(async {
        if mode == "tokio-blocking" {
            let next = std::sync::Arc::new(AtomicUsize::new(0));
            let mut handles = Vec::new();
            for _ in 0..c {
                let next = next.clone();
                let root = root.to_owned();
                let s = s.to_owned();
                handles.push(tokio::task::spawn_blocking(move || {
                    lane(&root, &s, addr, &next, start)
                }));
            }
            let mut out = Vec::new();
            for h in handles {
                out.extend(h.await.map_err(|e| io::Error::other(e.to_string()))??);
            }
            return Ok(out);
        }
        let task = |i| async move {
            let v = tokio_job(root, s, i, addr).await?;
            Ok::<_, io::Error>((i, (v, start.elapsed())))
        };
        if mode == "tokio4" {
            let out = stream::iter(0..jobs(s))
                .map(|i| {
                    let root = root.to_owned();
                    let s = s.to_owned();
                    tokio::spawn(async move {
                        let v = tokio_job(&root, &s, i, addr).await?;
                        Ok::<_, io::Error>((i, (v, start.elapsed())))
                    })
                })
                .buffer_unordered(c)
                .collect::<Vec<_>>()
                .await;
            out.into_iter()
                .map(|e| e.map_err(|e| io::Error::other(e.to_string()))?)
                .collect()
        } else {
            stream::iter(0..jobs(s))
                .map(task)
                .buffer_unordered(c)
                .collect::<Vec<_>>()
                .await
                .into_iter()
                .collect()
        }
    })
}
fn compio_run(
    root: &Path,
    s: &str,
    c: usize,
    addr: Option<SocketAddr>,
    start: Instant,
    lanes: usize,
) -> Res<Vec<(usize, Job)>> {
    // Single event loop or four event loops, equally partitioned max outstanding jobs.
    let run = |lane: usize, budget: usize| -> Res<Vec<(usize, Job)>> {
        let rt = compio::runtime::Runtime::new()?;
        rt.block_on(async {
            stream::iter((lane..jobs(s)).step_by(lanes))
                .map(|i| async move {
                    let v = compio_job(root, s, i, addr).await?;
                    Ok::<_, io::Error>((i, (v, start.elapsed())))
                })
                .buffer_unordered(budget)
                .collect::<Vec<_>>()
                .await
                .into_iter()
                .collect()
        })
    };
    if lanes == 1 {
        return run(0, c);
    }
    thread::scope(|scope| {
        let mut handles = Vec::new();
        for i in 0..lanes {
            let run = &run;
            let budget = c / lanes + usize::from(i < c % lanes);
            handles.push(scope.spawn(move || run(i, budget)));
        }
        let mut out = Vec::new();
        for h in handles {
            out.extend(h.join().map_err(|_| err("compio worker panic"))??);
        }
        Ok(out)
    })
}
fn server() -> Res<()> {
    let l = TcpListener::bind(("127.0.0.1", 0))?;
    l.set_nonblocking(true)?;
    println!("{}", l.local_addr()?);
    io::stdout().flush()?;
    thread::scope(|scope| -> Res<()> {
        let mut handles = Vec::new();
        for _ in 0..REQ {
            let deadline = Instant::now() + Duration::from_secs(20);
            let (mut s, _) = loop {
                match l.accept() {
                    Ok(x) => break x,
                    Err(e)
                        if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline =>
                    {
                        thread::sleep(Duration::from_millis(1))
                    }
                    Err(e) => return Err(e),
                }
            };
            s.set_nonblocking(false)?;
            s.set_read_timeout(Some(Duration::from_secs(5)))?;
            s.set_write_timeout(Some(Duration::from_secs(5)))?;
            handles.push(scope.spawn(move || -> Res<()> {
                s.set_nodelay(true)?;
                let mut b = [0];
                s.read_exact(&mut b)?;
                if b[0] != 1 {
                    return Err(err("bad request"));
                }
                thread::sleep(Duration::from_millis(20));
                s.write_all(&RESPONSE)?;
                Ok(())
            }));
        }
        for h in handles {
            h.join().map_err(|_| err("server worker panic"))??;
        }
        Ok(())
    })
}
struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn start_server() -> Res<(Server, SocketAddr)> {
    let mut p = Command::new(std::env::current_exe()?)
        .arg("--server")
        .stdout(Stdio::piped())
        .spawn()?;
    let mut line = String::new();
    BufReader::new(p.stdout.take().unwrap()).read_line(&mut line)?;
    let addr = line.trim().parse().map_err(|_| err("server address"))?;
    Ok((Server(p), addr))
}
fn pct(a: &[Duration], p: usize) -> f64 {
    a[(a.len() * p).div_ceil(100).saturating_sub(1)].as_secs_f64() * 1000.
}
fn trial(root: &Path, s: &str, mode: &str, c: usize, repeat: usize) -> Res<()> {
    let mut server = if s == "net" {
        Some(start_server()?)
    } else {
        None
    };
    let addr = server.as_ref().map(|(_, addr)| *addr);
    let probe = probe::Probe::start();
    let start = Instant::now();
    let mut out = match mode {
        "std" => std_pool(root, s, c, addr, start)?,
        "tokio1" | "tokio4" | "tokio-blocking" => tokio_run(root, s, c, addr, start, mode)?,
        "compio1" => compio_run(root, s, c, addr, start, 1)?,
        "compio4" => compio_run(root, s, c, addr, start, 4.min(c))?,
        "iocp" => native::read(root, c, start)?,
        _ => return Err(err("backend")),
    };
    let elapsed = start.elapsed();
    let m = probe.finish();
    if let Some((srv, _)) = server.as_mut() {
        if !srv.0.wait()?.success() {
            return Err(err("fixture server"));
        }
    }
    // Validate equal work and result IDs outside measured interval; verify copies outside interval.
    out.sort_by_key(|x| x.0);
    if out.len() != jobs(s) {
        return Err(err("missing jobs"));
    }
    let mut check = 0_u64;
    let mut times = Vec::new();
    for (i, (id, (v, d))) in out.into_iter().enumerate() {
        if i != id || v != expected(s, i) {
            return Err(err("invalid work"));
        }
        check = check.wrapping_add(v.wrapping_mul((i + 1) as u64));
        times.push(d);
    }
    if s == "copy" {
        for i in 0..jobs(s) {
            let p = root.join("out").join(format!("{i}.bin"));
            let data = fs::read(&p)?;
            if data.len() != LARGE || !data.iter().all(|x| *x == byte(i)) {
                return Err(err("copy mismatch"));
            }
            fs::remove_file(p)?;
        }
    }
    times.sort();
    println!(
        "{s},{mode},{c},{repeat},{},{},{:.3},{:.3},{:.3},{:.3},{check:016x},{},{},{},{},{},{:.3},{:.3},{:.3}",
        jobs(s),
        jobs(s) * bytes(s),
        elapsed.as_secs_f64() * 1000.,
        pct(&times, 50),
        pct(&times, 95),
        pct(&times, 99),
        m.baseline_private,
        m.peak_private,
        m.peak_working,
        m.baseline_threads,
        m.peak_threads,
        m.cpu_ms,
        m.ui_p99_ms,
        m.ui_max_ms
    );
    Ok(())
}
fn run_child(root: &Path, s: &str, mode: &str, c: usize, repeat: usize) -> Res<String> {
    let log = root.join("trial.log");
    let error = root.join("trial.err");
    let mut p = Command::new(std::env::current_exe()?)
        .arg("--trial")
        .arg(root)
        .arg(s)
        .arg(mode)
        .arg(c.to_string())
        .arg(repeat.to_string())
        .stdout(File::create(&log)?)
        .stderr(File::create(&error)?)
        .spawn()?;
    let t = Instant::now();
    loop {
        if let Some(code) = p.try_wait()? {
            if !code.success() {
                return Err(io::Error::other(format!(
                    "exit {code}: {}",
                    fs::read_to_string(&error).unwrap_or_default()
                )));
            }
            return fs::read_to_string(log);
        }
        if t.elapsed() > Duration::from_secs(25) {
            let _ = p.kill();
            let _ = p.wait();
            return Err(err("trial timeout"));
        }
        thread::sleep(Duration::from_millis(20));
    }
}
fn driver(root: PathBuf, csv: PathBuf) -> Res<()> {
    fixture(&root)?;
    let mut csv = File::create(csv)?;
    println!("{HEADER}");
    writeln!(csv, "{HEADER}")?;
    let scenarios = ["dir", "small", "large", "copy", "hash", "net"];
    let methods = ["std", "tokio-blocking", "tokio1", "tokio4", "compio1", "compio4"];
    let mut good = 0;
    let mut failed = 0;
    for s in scenarios {
        // Prime same inputs before measurement. No cold-cache claims.
        if s != "net" {
            for i in 0..jobs(s) {
                let warm = if matches!(s, "copy" | "hash") {
                    "large"
                } else {
                    s
                };
                std_job(&root, warm, i, None)?;
            }
        }
        let levels = if s == "net" { [8, 32, 128] } else { [1, 4, 16] };
        let modes = if s == "large" {
            [methods.as_slice(), &["iocp"]].concat()
        } else {
            methods.to_vec()
        };
        for c in levels {
            let chosen = modes
                .iter()
                .copied()
                .filter(|m| c > 1 || !matches!(*m, "compio4" | "tokio4"))
                .collect::<Vec<_>>();
            for repeat in 1..=3 {
                for j in 0..chosen.len() {
                    let m = chosen[(j + repeat - 1) % chosen.len()];
                    match run_child(&root, s, m, c, repeat) {
                        Ok(line) => {
                            let line = line.trim();
                            if line.split(',').count() != HEADER.split(',').count() {
                                failed += 1;
                                eprintln!(
                                    "TRIAL_ERROR {s} {m} {c} {repeat}: malformed output {line}"
                                );
                                continue;
                            }
                            println!("{line}");
                            writeln!(csv, "{line}")?;
                            csv.flush()?;
                            good += 1;
                        }
                        Err(e) => {
                            eprintln!("TRIAL_ERROR {s} {m} {c} {repeat}: {e}");
                            failed += 1;
                        }
                    }
                }
            }
        }
    }
    eprintln!("RESULT_SUMMARY successful={good} failed={failed}");
    if failed > 0 || good == 0 {
        Err(err(
            "some benchmark measurements failed; consult CSV and TRIAL_ERROR",
        ))
    } else {
        Ok(())
    }
}
fn main() -> Res<()> {
    let a = std::env::args().collect::<Vec<_>>();
    match a.get(1).map(String::as_str) {
        Some("--server") => server(),
        Some("--trial") => trial(
            Path::new(&a[2]),
            &a[3],
            &a[4],
            a[5].parse().unwrap(),
            a[6].parse().unwrap(),
        ),
        Some("--run") => driver(a[2].clone().into(), a[3].clone().into()),
        _ => Err(err(
            "usage: fileark-runtime-bench --run NEW_FIXTURE RESULTS.csv",
        )),
    }
}
