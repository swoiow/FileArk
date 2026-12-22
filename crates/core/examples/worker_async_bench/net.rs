//! Controlled loopback delayed request/reply. No public endpoint, DNS, TLS,
//! connect timing or disk I/O. A single polling fixture thread services
//! every mode identically; the client nonblocking mode is explicitly a
//! 1 ms polling baseline (not IOCP or an async-runtime benchmark).
use crate::{Outcome, sched};
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const N: usize = 64;
const REQUEST: u8 = 0x41;
const DELAY: Duration = Duration::from_millis(20);
const POLL: Duration = Duration::from_millis(1);
const TIMEOUT: Duration = Duration::from_secs(5);
const FIXTURE_TIMEOUT: Duration = Duration::from_secs(30);
const RESPONSE: [u8; 64] = [0x5a; 64];

fn check(bytes: &[u8]) -> u64 {
    assert_eq!(bytes, RESPONSE, "invalid loopback reply");
    bytes.iter().map(|&b| u64::from(b)).sum()
}

fn would_block(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
    )
}

struct Reply {
    stream: TcpStream,
    due: Option<Instant>,
    sent: usize,
}

fn serve(mut peers: Vec<Reply>) {
    let deadline = Instant::now() + FIXTURE_TIMEOUT;
    loop {
        let mut complete = true;
        for p in &mut peers {
            if p.sent == RESPONSE.len() {
                continue;
            }
            complete = false;
            if p.due.is_none() {
                let mut request = [0; 1];
                match p.stream.read(&mut request) {
                    Ok(1) => {
                        assert_eq!(request[0], REQUEST);
                        p.due = Some(Instant::now() + DELAY);
                    }
                    Ok(0) => panic!("loopback client closed before requesting"),
                    Ok(_) => unreachable!(),
                    Err(e) if would_block(&e) => {}
                    Err(e) => panic!("loopback fixture read: {e}"),
                }
            }
            if p.due.is_some_and(|due| Instant::now() >= due) {
                match p.stream.write(&RESPONSE[p.sent..]) {
                    Ok(0) => panic!("loopback fixture closed during reply"),
                    Ok(n) => p.sent += n,
                    Err(e) if would_block(&e) => {}
                    Err(e) => panic!("loopback fixture write: {e}"),
                }
            }
        }
        if complete {
            return;
        }
        assert!(Instant::now() < deadline, "loopback fixture timed out");
        thread::sleep(POLL);
    }
}

fn fixture() -> (Vec<TcpStream>, thread::JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback");
    let addr = listener.local_addr().unwrap();
    let mut clients = Vec::with_capacity(N);
    let mut peers = Vec::with_capacity(N);
    // Pair connect/accept so the listener backlog is never filled.
    for _ in 0..N {
        let client = TcpStream::connect_timeout(&addr, TIMEOUT).expect("connect loopback");
        let (server, _) = listener.accept().expect("accept loopback");
        client.set_nodelay(true).unwrap();
        server.set_nodelay(true).unwrap();
        client.set_read_timeout(Some(TIMEOUT)).unwrap();
        client.set_write_timeout(Some(TIMEOUT)).unwrap();
        server.set_nonblocking(true).unwrap();
        clients.push(client);
        peers.push(Reply {
            stream: server,
            due: None,
            sent: 0,
        });
    }
    let worker = thread::spawn(move || serve(peers));
    (clients, worker)
}

fn blocking(mode: sched::Mode, concurrency: usize, clients: Vec<TcpStream>) -> Outcome {
    let sockets: Arc<Vec<Mutex<TcpStream>>> =
        Arc::new(clients.into_iter().map(Mutex::new).collect());
    sched::run(
        mode,
        concurrency,
        N,
        || (),
        |i, _| {
            // Every job owns a different socket, so the lock has no contention.
            let mut stream = sockets[i].lock().unwrap();
            stream.write_all(&[REQUEST]).expect("loopback request");
            let mut reply = [0; RESPONSE.len()];
            stream.read_exact(&mut reply).expect("loopback reply");
            check(&reply)
        },
    )
}

struct Client {
    id: usize,
    stream: TcpStream,
    start: Instant,
    requested: bool,
    reply: [u8; RESPONSE.len()],
    received: usize,
}

fn nonblocking(concurrency: usize, clients: Vec<TcpStream>) -> Outcome {
    for client in &clients {
        client.set_nonblocking(true).unwrap();
    }
    let mut pending = clients.into_iter();
    let mut active = Vec::with_capacity(concurrency);
    let mut latencies = Vec::with_capacity(N);
    let mut completed = vec![None; N];
    let mut next = 0;
    let start = Instant::now();
    while latencies.len() < N {
        while active.len() < concurrency {
            let Some(stream) = pending.next() else {
                break;
            };
            active.push(Client {
                id: next,
                stream,
                start: Instant::now(),
                requested: false,
                reply: [0; RESPONSE.len()],
                received: 0,
            });
            next += 1;
        }
        let mut i = 0;
        while i < active.len() {
            let c = &mut active[i];
            assert!(
                c.start.elapsed() < TIMEOUT,
                "nonblocking loopback timed out"
            );
            if !c.requested {
                match c.stream.write(&[REQUEST]) {
                    Ok(1) => c.requested = true,
                    Ok(0) => panic!("loopback request closed"),
                    Ok(_) => unreachable!(),
                    Err(e) if would_block(&e) => {}
                    Err(e) => panic!("nonblocking loopback write: {e}"),
                }
            }
            if c.requested {
                match c.stream.read(&mut c.reply[c.received..]) {
                    Ok(0) => panic!("loopback reply closed"),
                    Ok(n) => c.received += n,
                    Err(e) if would_block(&e) => {}
                    Err(e) => panic!("nonblocking loopback read: {e}"),
                }
            }
            if c.received == RESPONSE.len() {
                let latency = start.elapsed();
                completed[c.id] = Some((check(&c.reply), latency));
                latencies.push(latency);
                active.swap_remove(i);
            } else {
                i += 1;
            }
        }
        // Refill a freshly freed lane immediately; otherwise wait one tick.
        if (active.len() == concurrency || active.len() + latencies.len() == N)
            && latencies.len() < N
        {
            thread::sleep(POLL);
        }
    }
    let elapsed = start.elapsed();
    let checksum = combined_checksum(completed.iter().map(|v| v.unwrap().0));
    // Match blocking scheduler submission-to-completion latency and job order.
    let latencies = completed.into_iter().map(|v| v.unwrap().1).collect();
    Outcome {
        elapsed,
        latencies,
        work: N as u64,
        checksum,
    }
}

fn combined_checksum(values: impl Iterator<Item = u64>) -> u64 {
    values.enumerate().fold(0_u64, |sum, (i, value)| {
        sum.wrapping_add(sched::combine(i, value))
    })
}

pub fn run(mode: &str, concurrency: usize) -> Outcome {
    let concurrency = concurrency.clamp(1, N);
    let (clients, worker) = fixture();
    let out = match mode {
        "thread" => blocking(sched::Mode::Thread, concurrency, clients),
        "pool" => blocking(sched::Mode::Pool, concurrency, clients),
        "nonblocking" => nonblocking(concurrency, clients),
        _ => panic!("unknown loopback mode {mode}"),
    };
    worker.join().expect("loopback fixture");
    assert_eq!(out.work, N as u64);
    assert_eq!(
        out.checksum,
        combined_checksum(std::iter::repeat_n(check(&RESPONSE), N))
    );
    assert_eq!(out.latencies.len(), N);
    out
}
