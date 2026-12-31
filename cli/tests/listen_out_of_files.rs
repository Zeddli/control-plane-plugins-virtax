//! A listener that may open no more files says so once, waits before it tries again, and carries the connections
//! still waiting once files are free again.
#![cfg(target_os = "linux")]

use std::net::{Ipv4Addr, SocketAddr};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_stream::wrappers::TcpListenerStream;
use tonic::codegen::BoxStream;
use tonic::{Request, Response, Status, Streaming, async_trait};
use virtax_control_api::inside as i;

/// The bytes each tunnel carried to the machine, as they came.
static CARRIED: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn carried() -> Vec<String> {
    CARRIED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

#[derive(Clone)]
struct Fake;

#[async_trait]
impl i::inside_server::Inside for Fake {
    async fn tunnel(
        &self,
        request: Request<Streaming<i::TunnelRequest>>,
    ) -> Result<Response<BoxStream<i::Chunk>>, Status> {
        // As init with halves: what is sent is noted, and the answers stay open until the caller's side is over.
        let mut sent = request.into_inner();
        let (keep, answers) = tokio::sync::mpsc::channel::<Result<i::Chunk, Status>>(1);
        tokio::spawn(async move {
            let _keep = keep;
            while let Ok(Some(message)) = sent.message().await {
                if let Some(i::tunnel_request::Request::Chunk(chunk)) = message.request
                    && !chunk.bytes.is_empty()
                {
                    CARRIED
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push(String::from_utf8_lossy(&chunk.bytes).into_owned());
                }
            }
        });
        Ok(Response::new(Box::pin(
            tokio_stream::wrappers::ReceiverStream::new(answers),
        )))
    }
}

const API: Ipv4Addr = Ipv4Addr::new(127, 95, 0, 1);
const LISTENED: SocketAddr =
    SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::new(127, 95, 0, 2)), 7621);
/// The most files vx may have open: fewer than the connections held.
const FILES: u64 = 64;
const HELD: usize = 80;

/// The processor time a process has had, user and system.
fn processor_time(pid: u32) -> Duration {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).expect("the process's stat");
    let after_name = &stat[stat.rfind(')').expect("the name's end") + 2..];
    let fields: Vec<&str> = after_name.split(' ').collect();
    // utime and stime are the 14th and 15th fields, the 12th and 13th after the name.
    let ticks: u64 =
        fields[11].parse::<u64>().expect("utime") + fields[12].parse::<u64>().expect("stime");
    // SAFETY: sysconf has no preconditions.
    let per_second = unsafe { nix::libc::sysconf(nix::libc::_SC_CLK_TCK) };
    Duration::from_secs_f64(ticks as f64 / per_second as f64)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_listener_out_of_files_warns_once_waits_and_carries_the_rest_later() {
    let listener = TcpListener::bind(SocketAddr::from((API, 7400)))
        .await
        .expect("a loopback address to listen on");
    tokio::spawn(
        tonic::transport::Server::builder()
            .add_service(i::inside_server::InsideServer::new(Fake))
            .serve_with_incoming(TcpListenerStream::new(listener)),
    );
    let home = std::env::temp_dir().join("vx-listen-out-of-files");
    std::fs::create_dir_all(&home).expect("a home");
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_vx"));
    command
        .args([
            "machine",
            "tunnel",
            "m-1",
            "80",
            "--listen",
            &LISTENED.to_string(),
        ])
        .env("VIRTAX_API", API.to_string())
        .env("VIRTAX_API_KEY", "secret")
        .env("HOME", &home)
        .env("LOCALAPPDATA", &home)
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // SAFETY: setrlimit is async-signal-safe; it lowers the limit of the child alone.
    unsafe {
        command.pre_exec(|| {
            let limit = nix::libc::rlimit {
                rlim_cur: FILES,
                rlim_max: FILES,
            };
            if nix::libc::setrlimit(nix::libc::RLIMIT_NOFILE, &raw const limit) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut vx = command.spawn().expect("vx runs");
    let pid = vx.id().expect("a pid");
    let mut errors = tokio::io::BufReader::new(vx.stderr.take().expect("its errors")).lines();
    let (said, mut warnings) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok(Some(line)) = errors.next_line().await {
            if line.contains("a connection could not be taken") {
                let _ = said.send(line);
            }
        }
    });
    let mut listening = false;
    for _ in 0..400 {
        if let Ok(probe) = TcpStream::connect(LISTENED).await {
            drop(probe);
            listening = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(listening, "vx never listened");

    // More connections than vx may have files open: those it cannot take wait in the listener's queue.
    let mut held = Vec::new();
    for _ in 0..HELD {
        held.push(TcpStream::connect(LISTENED).await.expect("a connection"));
    }
    let mut last = TcpStream::connect(LISTENED)
        .await
        .expect("the last connection");
    last.write_all(b"the last").await.expect("written");
    tokio::time::sleep(Duration::from_millis(500)).await;
    let (before, started) = (processor_time(pid), Instant::now());
    tokio::time::sleep(Duration::from_secs(3)).await;
    let spent = processor_time(pid) - before;
    let watched = started.elapsed();
    let mut warned = 0;
    while warnings.try_recv().is_ok() {
        warned += 1;
    }
    assert!(warned >= 1, "running out of files is said");
    assert!(
        warned <= 3,
        "running out of files is said once, not {warned} times"
    );
    assert!(
        spent < Duration::from_millis(300),
        "vx waits while it may open no more files: it took {spent:?} of the processor in {watched:?}"
    );

    // The others end: files are free again, and the connection still waiting is carried.
    drop(held);
    let mut reached = false;
    for _ in 0..400 {
        if carried().iter().any(|bytes| bytes == "the last") {
            reached = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        reached,
        "the connection that waited is carried once files are free: {:?}",
        carried().len()
    );

    // Out of files again, once one was taken: said again; and Ctrl-C is heard while the listener waits.
    let mut again = Vec::new();
    for _ in 0..HELD {
        again.push(TcpStream::connect(LISTENED).await.expect("a connection"));
    }
    let mut warned_again = false;
    for _ in 0..200 {
        if warnings.try_recv().is_ok() {
            warned_again = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        warned_again,
        "running out of files again, once one was taken, is said again"
    );
    let pid = nix::unistd::Pid::from_raw(i32::try_from(pid).expect("a pid"));
    nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGINT).expect("the signal is sent");
    let ended = tokio::time::timeout(Duration::from_secs(1), vx.wait())
        .await
        .expect("Ctrl-C is heard while the listener waits")
        .expect("vx's end");
    assert_eq!(ended.code(), Some(130));
    drop(again);
}
