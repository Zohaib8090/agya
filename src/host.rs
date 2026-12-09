//! Runs an interactive session in a pseudo-terminal that agya holds, so the same live
//! session can also be watched and typed into from `agya web`. The terminal it was
//! started in keeps working as before.
//!
//! Each live session has a socket `live/ID.sock` (owner only) and a description
//! `live/ID.json` in the data folder. Messages on the socket are frames: one type byte,
//! a four-byte big-endian length, then the data. A client first sends one byte, `W` to
//! watch (it gets `S` size, then `O` output) or `T` to type (it sends `K` key frames, or
//! `Z` with four bytes, columns then rows, to size the session to its screen). The size
//! follows whoever typed last: typing in the terminal gives it back the terminal's size.

use crate::core::{data_dir, Res};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{IsTerminal, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// How much recent output a new watcher gets, so it can draw the current screen.
const KEEP: usize = 1 << 20;
const MAX_FRAME: usize = 1 << 16;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Live {
    pub id: String,
    pub account: String,
    pub dir: String,
    pub started: u64,
    pub pid: u32,
}

pub fn live_dir() -> PathBuf {
    data_dir().join("live")
}

pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

pub fn frame(kind: u8, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 5);
    out.push(kind);
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(data);
    out
}

pub fn read_frame(stream: &mut impl Read) -> std::io::Result<(u8, Vec<u8>)> {
    let mut head = [0u8; 5];
    stream.read_exact(&mut head)?;
    let len = u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize;
    if len > MAX_FRAME * 16 {
        return Err(std::io::Error::other("frame too large"));
    }
    let mut data = vec![0; len];
    stream.read_exact(&mut data)?;
    Ok((head[0], data))
}

fn size_bytes(size: (u16, u16)) -> Vec<u8> {
    [size.0.to_be_bytes(), size.1.to_be_bytes()].concat()
}

/// Sessions running now. Leftovers of sessions that ended badly are removed.
pub fn list() -> Vec<Live> {
    let mut found: Vec<Live> = fs::read_dir(live_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension()? != "json" {
                return None;
            }
            let live: Live = serde_json::from_slice(&fs::read(&path).ok()?).ok()?;
            if !valid_id(&live.id) || !Path::new(&format!("/proc/{}", live.pid)).exists() {
                let _ = fs::remove_file(&path);
                let _ = fs::remove_file(path.with_extension("sock"));
                return None;
            }
            Some(live)
        })
        .collect();
    found.sort_by(|a, b| b.started.cmp(&a.started));
    found
}

pub fn connect(id: &str, kind: u8) -> Res<UnixStream> {
    if !valid_id(id) {
        return Err("bad session id".into());
    }
    let mut stream = UnixStream::connect(live_dir().join(format!("{id}.sock"))).map_err(|_| "that session has ended".to_string())?;
    stream.write_all(&[kind]).map_err(|e| e.to_string())?;
    Ok(stream)
}

struct Shared {
    kept: VecDeque<u8>,
    watchers: Vec<UnixStream>,
    size: (u16, u16),
}

fn window_size(fd: i32) -> Option<(u16, u16)> {
    let mut size: libc::winsize = unsafe { std::mem::zeroed() };
    let ok = unsafe { libc::ioctl(fd, libc::TIOCGWINSZ, &mut size) } == 0;
    (ok && size.ws_col > 0 && size.ws_row > 0).then_some((size.ws_col, size.ws_row))
}

fn set_size(fd: i32, size: (u16, u16)) {
    let wanted = libc::winsize { ws_col: size.0, ws_row: size.1, ws_xpixel: 0, ws_ypixel: 0 };
    unsafe { libc::ioctl(fd, libc::TIOCSWINSZ, &wanted) };
}

/// Puts the terminal back as it was when dropped.
struct Raw(Option<libc::termios>);

impl Raw {
    fn new() -> Raw {
        let fd = libc::STDIN_FILENO;
        if !std::io::stdin().is_terminal() {
            return Raw(None);
        }
        let mut old: libc::termios = unsafe { std::mem::zeroed() };
        if unsafe { libc::tcgetattr(fd, &mut old) } != 0 {
            return Raw(None);
        }
        let mut raw = old;
        unsafe {
            libc::cfmakeraw(&mut raw);
            libc::tcsetattr(fd, libc::TCSANOW, &raw);
        }
        Raw(Some(old))
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        if let Some(old) = self.0 {
            unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &old) };
        }
    }
}

fn send_all(shared: &Mutex<Shared>, data: &[u8]) {
    let mut shared = shared.lock().unwrap();
    shared.kept.extend(data);
    let extra = shared.kept.len().saturating_sub(KEEP);
    shared.kept.drain(..extra);
    let bytes = frame(b'O', data);
    shared.watchers.retain_mut(|w| w.write_all(&bytes).is_ok());
}

fn resize_all(shared: &Mutex<Shared>, size: (u16, u16)) {
    let mut shared = shared.lock().unwrap();
    shared.size = size;
    let bytes = frame(b'S', &size_bytes(size));
    shared.watchers.retain_mut(|w| w.write_all(&bytes).is_ok());
}

/// Wait until `fd` can be read, the stop pipe fires, or the time runs out.
fn ready(fd: i32, stop: i32, millis: i32) -> (bool, bool) {
    let mut fds = [
        libc::pollfd { fd, events: libc::POLLIN, revents: 0 },
        libc::pollfd { fd: stop, events: libc::POLLIN, revents: 0 },
    ];
    let n = unsafe { libc::poll(fds.as_mut_ptr(), 2, millis) };
    if n <= 0 {
        return (false, false);
    }
    (fds[0].revents != 0, fds[1].revents != 0)
}

fn handle_client(mut stream: UnixStream, shared: Arc<Mutex<Shared>>, keys: Arc<Mutex<File>>, master_fd: i32) {
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
    let mut kind = [0u8; 1];
    if stream.read_exact(&mut kind).is_err() {
        return;
    }
    match kind[0] {
        b'W' => {
            let mut held = shared.lock().unwrap();
            let (front, back) = held.kept.as_slices();
            let start = [frame(b'S', &size_bytes(held.size)), frame(b'O', &[front, back].concat())].concat();
            if stream.write_all(&start).is_ok() {
                held.watchers.push(stream);
            }
        }
        b'T' => {
            while let Ok((kind, data)) = read_frame(&mut stream) {
                if kind == b'K' && keys.lock().unwrap().write_all(&data).is_err() {
                    break;
                }
                if kind == b'Z' && data.len() == 4 {
                    let size = (u16::from_be_bytes([data[0], data[1]]), u16::from_be_bytes([data[2], data[3]]));
                    if (20..=500).contains(&size.0) && (5..=200).contains(&size.1) && shared.lock().unwrap().size != size {
                        set_size(master_fd, size);
                        resize_all(&shared, size);
                    }
                }
            }
        }
        _ => {}
    }
}

/// Run `command` (interactive AGY) in a pseudo-terminal held by agya. Returns its exit code.
pub fn run(mut command: Command, account: &str, dir: &Path) -> Res<i32> {
    let text = |e: std::io::Error| e.to_string();
    let size = window_size(libc::STDIN_FILENO).or_else(|| window_size(libc::STDOUT_FILENO)).unwrap_or((100, 30));
    let (mut master, mut slave) = (0, 0);
    let wanted = libc::winsize { ws_col: size.0, ws_row: size.1, ws_xpixel: 0, ws_ypixel: 0 };
    if unsafe { libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null(), &wanted) } != 0 {
        return Err("could not make a pseudo-terminal".into());
    }
    let master = unsafe { OwnedFd::from_raw_fd(master) };
    let slave = unsafe { OwnedFd::from_raw_fd(slave) };
    unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) };
    command
        .stdin(Stdio::from(slave.try_clone().map_err(text)?))
        .stdout(Stdio::from(slave.try_clone().map_err(text)?))
        .stderr(Stdio::from(slave.try_clone().map_err(text)?));
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn().map_err(text)?;
    drop(slave);

    let folder = live_dir();
    fs::create_dir_all(&folder).map_err(text)?;
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).map_err(text)?;
    let id = format!("{account}-{}", child.id());
    let socket = folder.join(format!("{id}.sock"));
    let about = folder.join(format!("{id}.json"));
    let _ = fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket).map_err(text)?;
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)).map_err(text)?;
    let started = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let live = Live { id: id.clone(), account: account.into(), dir: dir.display().to_string(), started, pid: std::process::id() };
    fs::write(&about, serde_json::to_vec(&live).map_err(|e| e.to_string())?).map_err(text)?;
    fs::set_permissions(&about, fs::Permissions::from_mode(0o600)).map_err(text)?;

    let shared = Arc::new(Mutex::new(Shared { kept: VecDeque::new(), watchers: Vec::new(), size }));
    let keys = Arc::new(Mutex::new(File::from(master.try_clone().map_err(text)?)));
    let mut pipe = [0; 2];
    if unsafe { libc::pipe2(pipe.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return Err("could not make a pipe".into());
    }
    let (stop_read, stop_write) = unsafe { (OwnedFd::from_raw_fd(pipe[0]), OwnedFd::from_raw_fd(pipe[1])) };
    let raw = Raw::new();
    let done = Arc::new(AtomicBool::new(false));

    // Screen output: to this terminal and to every watcher.
    let output = {
        let (shared, stop) = (shared.clone(), stop_read.as_raw_fd());
        let mut screen = File::from(master.try_clone().map_err(text)?);
        thread::spawn(move || {
            let mut buf = [0u8; MAX_FRAME];
            let mut out = std::io::stdout();
            loop {
                let (data, stopped) = ready(screen.as_raw_fd(), stop, 200);
                if data {
                    match screen.read(&mut buf) {
                        Ok(n) if n > 0 => {
                            let _ = out.write_all(&buf[..n]);
                            let _ = out.flush();
                            send_all(&shared, &buf[..n]);
                            continue;
                        }
                        _ => break,
                    }
                }
                if stopped {
                    break;
                }
            }
        })
    };

    // Keys typed here, and size changes of this terminal.
    let input = {
        let (shared, keys, stop, master_fd) = (shared.clone(), keys.clone(), stop_read.as_raw_fd(), master.as_raw_fd());
        let tty = raw.0.is_some();
        thread::spawn(move || {
            let mut buf = [0u8; 4096];
            let mut last = size;
            let mut stdin_open = tty;
            loop {
                let fd = if stdin_open { libc::STDIN_FILENO } else { -1 };
                let (data, stopped) = ready(fd, stop, 250);
                if stopped {
                    break;
                }
                if data {
                    let n = unsafe { libc::read(libc::STDIN_FILENO, buf.as_mut_ptr().cast(), buf.len()) };
                    if n <= 0 {
                        stdin_open = false;
                    } else {
                        // Typing here takes the session back to this terminal's size.
                        if tty && shared.lock().unwrap().size != last {
                            set_size(master_fd, last);
                            resize_all(&shared, last);
                        }
                        if keys.lock().unwrap().write_all(&buf[..n as usize]).is_err() {
                            break;
                        }
                    }
                }
                if tty {
                    if let Some(now) = window_size(libc::STDIN_FILENO) {
                        if now != last {
                            last = now;
                            set_size(master_fd, now);
                            resize_all(&shared, now);
                        }
                    }
                }
            }
        })
    };

    // Watchers and typists from `agya web`.
    {
        let (shared, keys, done, master_fd) = (shared.clone(), keys.clone(), done.clone(), master.as_raw_fd());
        thread::spawn(move || {
            for stream in listener.incoming() {
                if done.load(Ordering::SeqCst) {
                    break;
                }
                if let Ok(stream) = stream {
                    let (shared, keys) = (shared.clone(), keys.clone());
                    thread::spawn(move || handle_client(stream, shared, keys, master_fd));
                }
            }
        });
    }

    let status = child.wait().map_err(text)?;
    // Let the last screen output through, then stop the helpers.
    thread::sleep(Duration::from_millis(150));
    done.store(true, Ordering::SeqCst);
    let _ = File::from(stop_write).write_all(b"x");
    let _ = output.join();
    let _ = input.join();
    let _ = UnixStream::connect(&socket);
    let _ = fs::remove_file(&socket);
    let _ = fs::remove_file(&about);
    shared.lock().unwrap().watchers.clear();
    drop(raw);
    Ok(status.code().unwrap_or(1))
}
