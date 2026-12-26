//! The inhibitors of the programs of a sandbox, on the host side. The
//! container (`sandbox __container`) starts
//! `sandbox __inhibit_host NAME SYSTEMD_INHIBIT` with a listening socket
//! on fd 0, and the plan mounts that socket in the sandbox. In the
//! sandbox, `sandbox __inhibit_bridge` is the backend of the Inhibit portal
//! of the private bus (inhibit_bridge.rs), and sends each request as one
//! line of JSON on the socket.
//!
//! A program that runs a task (Ghostty with a progress bar, a browser with
//! a video) asks the Inhibit portal of its bus that the system does not
//! sleep. This side holds one `systemd-inhibit` of logind on the host for
//! each request, in the slice of the sandbox, until the sandbox closes the
//! request, the bridge disconnects or the container stops. logind refuses
//! the automatic sleep (IdleAction) while the lock exists; the screen still
//! locks (swayidle does not read these locks), and the lid switch does what
//! logind is told. The eye of the bar and the status line of waylock show
//! the lock: `who` is `NAME: app`.
//!
//! This side does not trust the sandbox: the sandbox can write anything on
//! the socket.
//!
//! - The flags are those of the portal, with the mapping of kwm-portal:
//!   4 (suspend) is the logind operation `sleep`, 8 (idle) is `idle` (the
//!   idle action of logind, not the screen lock), 12 is both. 1 (logout)
//!   and 2 (user switch) have no logind operation and are refused; 0 and
//!   unknown bits are invalid. Mode `block`.
//! - `who` is `NAME: app` (`NAME` alone without an app ID), `why` is the
//!   reason of the program, one line each.
//! - A sandbox holds 16 inhibitors at most.
//! - A request handle is a key, nothing else: the host never uses it on a
//!   bus.
//!
//! - kwm shows the window of a request busy (its spinner, FEATURES.md AC6
//!   of kwm): this side calls InhibitStart(key, window) and InhibitEnd(key)
//!   of io.github.menduz.kwm on the session bus of the host, with the parent
//!   window of the request ("wayland:" and a handle of xdg-foreign: river
//!   gives kwm the window of that handle, and a handle of another sandbox is
//!   only a window of that sandbox). The key is NAME, the client and the
//!   handle, so two sandboxes never share a key. Without kwm, nothing
//!   changes.
//!
//! The protocol: requests {"call": "inhibit", "seq": N, "handle": H,
//! "app": A, "window": W, "flags": F, "reason": R} and {"call": "close",
//! "seq": N, "handle": H}; replies {"seq": N} or {"seq": N, "error": TEXT}.

use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value as Json, json};

use crate::dbus::{self, Conn, Message, Value};
use crate::process;
use crate::util::{self, Result};
use crate::{die, warn};

/// The longest line of the protocol.
pub const MAX_LINE: usize = 64 * 1024;
/// The number of connections of the bridge at the same time.
const MAX_CLIENTS: usize = 4;
/// The number of inhibitors of a sandbox at the same time.
pub const MAX_INHIBITORS: usize = 16;
/// The longest handle, app ID and reason that the host keeps.
const MAX_HANDLE: usize = 512;
const MAX_APP: usize = 128;
const MAX_REASON: usize = 256;

/// A request, as the bridge sends it.
#[derive(Debug, Deserialize)]
struct Request {
    call: String,
    seq: u64,
    #[serde(default)]
    handle: String,
    #[serde(default)]
    app: String,
    #[serde(default)]
    window: String,
    /// The pid of the caller in the sandbox, for a request without a
    /// window.
    #[serde(default)]
    pid: Option<u32>,
    #[serde(default)]
    flags: u32,
    #[serde(default)]
    reason: String,
}

/// The logind operations of the flags of the Inhibit portal, as kwm-portal
/// maps them. An error is the text for the program.
pub fn what_of(flags: u32) -> Result<&'static str> {
    if flags == 0 || flags & !15 != 0 {
        return Err("the flags are not valid".into());
    }
    if flags & 3 != 0 {
        return Err("logout and user switch inhibition are not supported".into());
    }
    Ok(match flags {
        4 => "sleep",
        8 => "idle",
        _ => "sleep:idle",
    })
}

/// The first `max` bytes of `s`, cut at a character.
fn cut(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut n = max;
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    &s[..n]
}

/// One line: no control characters (a new line is a space).
fn line(s: &str, max: usize) -> String {
    let s: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    cut(s.trim(), max).trim_end().to_string()
}

/// The arguments of systemd-inhibit for a request of the sandbox `name`:
/// the lock, then `exe __pause`, which stops only with systemd-inhibit.
pub fn inhibit_args(name: &str, app: &str, flags: u32, reason: &str, exe: &str) -> Result<Vec<String>> {
    let what = what_of(flags)?;
    let app = line(app, MAX_APP);
    let who = if app.is_empty() { name.to_string() } else { format!("{name}: {app}") };
    let reason = line(reason, MAX_REASON);
    let why = if reason.is_empty() { "a program of the sandbox asked for it".to_string() } else { reason };
    Ok(vec![
        "--what".into(),
        what.into(),
        "--who".into(),
        who,
        "--why".into(),
        why,
        "--mode".into(),
        "block".into(),
        "--".into(),
        exe.into(),
        "__pause".into(),
    ])
}

/// A lock of logind: one systemd-inhibit.
struct Inhibitor {
    handle: String,
    child: Child,
    /// The key of the lock in kwm (`kwm_key`). None: kwm was not told.
    kwm: Option<String>,
}

/// The key of a lock in kwm: unique for the sandbox, the client and the
/// handle.
pub fn kwm_key(name: &str, client: u64, handle: &str) -> String {
    format!("sandbox:{name}:{client}:{handle}")
}

/// The window of a request for kwm: "wayland:" and a handle of letters,
/// digits and "-_"; else none.
pub fn kwm_window(window: &str) -> Option<&str> {
    let handle = window.strip_prefix("wayland:")?;
    (!handle.is_empty() && handle.len() <= 64 && handle.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))).then_some(window)
}

/// The pid at the namespace `level` of the NSpid line of /proc/PID/status
/// (0: the host, 1: the container of the sandbox).
pub fn nspid_at(status: &str, level: usize) -> Option<u32> {
    let line = status.lines().find(|l| l.starts_with("NSpid:"))?;
    line["NSpid:".len()..].split_whitespace().nth(level)?.parse().ok()
}

/// The pid on the host of the process of the sandbox `name` with the pid
/// `pid` in the container of the sandbox: a process in the slice of the
/// sandbox whose pid at the level 1 is `pid`. The sandbox does not choose
/// the process: only one of its own.
fn host_pid(name: &str, pid: u32) -> Option<u32> {
    let slice = format!("/sandbox-{name}.slice/");
    for entry in std::fs::read_dir("/proc").ok()?.flatten() {
        let Some(host) = entry.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else { continue };
        let Ok(cgroup) = std::fs::read_to_string(format!("/proc/{host}/cgroup")) else { continue };
        if !cgroup.contains(&slice) {
            continue;
        }
        let Ok(status) = std::fs::read_to_string(format!("/proc/{host}/status")) else { continue };
        if nspid_at(&status, 1) == Some(pid) {
            return Some(host);
        }
    }
    None
}

impl Inhibitor {
    /// Release the lock: systemd-inhibit stops, and logind drops the lock
    /// with its file descriptor. Its child gets SIGTERM from systemd-inhibit
    /// (the death signal of the fork).
    fn release(mut self) {
        process::kill(self.child.id() as libc::pid_t, libc::SIGTERM);
        let _ = self.child.wait();
    }
}

struct Client {
    id: u64,
    stream: UnixStream,
    buf: Vec<u8>,
    inhibitors: Vec<Inhibitor>,
}

struct Host<'a> {
    name: &'a str,
    /// The systemd-inhibit of the systemd of the system.
    program: &'a str,
    clients: Vec<Client>,
    next_client: u64,
    /// The session bus of the host, for kwm. None: not connected yet, or
    /// it failed (then `bus_failed`).
    bus: Option<Conn>,
    bus_failed: bool,
    bus_address: String,
}

impl Host<'_> {
    fn send_to(&mut self, client: u64, msg: &Json) {
        let mut bytes = msg.to_string().into_bytes();
        bytes.push(b'\n');
        if let Some(c) = self.clients.iter_mut().find(|c| c.id == client) {
            // The socket has a send timeout: a sandbox that does not read
            // loses its connection.
            if c.stream.write_all(&bytes).is_err() {
                self.drop_client(client);
            }
        }
    }

    /// Send `member` of io.github.menduz.kwm.Windows to kwm, without
    /// waiting for the reply. The connection stays: kwm ends the locks of a
    /// connection that goes.
    fn tell_kwm(&mut self, member: &str, body: Vec<Value>) {
        if self.bus.is_none() && !self.bus_failed {
            match Conn::connect(&self.bus_address) {
                Ok(c) => self.bus = Some(c),
                Err(e) => {
                    warn!("the session bus for kwm: {e}");
                    self.bus_failed = true;
                }
            }
        }
        let Some(bus) = self.bus.as_mut() else { return };
        let mut m = Message::call("io.github.menduz.kwm", "/io/github/menduz/kwm", "io.github.menduz.kwm.Windows", member, body);
        m.flags |= dbus::NO_REPLY_EXPECTED;
        if bus.send(&m).is_err() {
            self.bus = None;
        }
    }

    /// Release `inhibitor`, and end its lock in kwm.
    fn release(&mut self, inhibitor: Inhibitor) {
        if let Some(key) = &inhibitor.kwm {
            self.tell_kwm("InhibitEnd", vec![Value::str(key)]);
        }
        inhibitor.release();
    }

    /// Forget a client and release its inhibitors.
    fn drop_client(&mut self, client: u64) {
        if let Some(i) = self.clients.iter().position(|c| c.id == client) {
            let c = self.clients.remove(i);
            for inhibitor in c.inhibitors {
                self.release(inhibitor);
            }
        }
    }

    fn count(&self) -> usize {
        self.clients.iter().map(|c| c.inhibitors.len()).sum()
    }

    /// Forget the inhibitors whose systemd-inhibit stopped (logind refused
    /// the lock, or the process died): the lock is gone.
    fn reap(&mut self) {
        let mut gone = Vec::new();
        for c in &mut self.clients {
            c.inhibitors.retain_mut(|i| match i.child.try_wait() {
                Ok(None) => true,
                _ => {
                    if let Some(key) = i.kwm.take() {
                        gone.push(key);
                    }
                    false
                }
            });
        }
        for key in gone {
            self.tell_kwm("InhibitEnd", vec![Value::str(&key)]);
        }
    }

    fn on_line(&mut self, client: u64, line: &[u8]) {
        let req: Request = match serde_json::from_slice(line) {
            Ok(r) => r,
            Err(_) => {
                self.send_to(client, &json!({"seq": 0, "error": "a request that is not valid"}));
                return;
            }
        };
        let reply = match req.call.as_str() {
            "inhibit" => self.inhibit(client, &req),
            "close" => {
                self.close(client, &req.handle);
                Ok(())
            }
            _ => Err("a request that is not known".to_string()),
        };
        match reply {
            Ok(()) => self.send_to(client, &json!({"seq": req.seq})),
            Err(e) => self.send_to(client, &json!({"seq": req.seq, "error": e})),
        }
    }

    fn inhibit(&mut self, client: u64, req: &Request) -> Result<()> {
        if req.handle.is_empty() || req.handle.len() > MAX_HANDLE {
            return Err("the handle is not valid".into());
        }
        let args = inhibit_args(self.name, &req.app, req.flags, &req.reason, &process::self_exe())?;
        let Some(c) = self.clients.iter().find(|c| c.id == client) else {
            return Err("the connection is gone".into());
        };
        if c.inhibitors.iter().any(|i| i.handle == req.handle) {
            return Err("a request with this handle exists".into());
        }
        if self.count() >= MAX_INHIBITORS {
            return Err("too many inhibitors".into());
        }
        let child = Command::new(self.program)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| format!("cannot start systemd-inhibit: {e}"))?;
        let window = match kwm_window(&req.window) {
            Some(w) => Some(w.to_string()),
            None => req.pid.and_then(|p| host_pid(self.name, p)).map(|p| format!("pid:{p}")),
        };
        let kwm = window.map(|w| (kwm_key(self.name, client, &req.handle), w));
        if let Some((key, window)) = &kwm {
            self.tell_kwm("InhibitStart", vec![Value::str(key), Value::str(window)]);
        }
        if let Some(c) = self.clients.iter_mut().find(|c| c.id == client) {
            c.inhibitors.push(Inhibitor { handle: req.handle.clone(), child, kwm: kwm.map(|(k, _)| k) });
        }
        Ok(())
    }

    /// Release the inhibitor `handle` of the client. Not an inhibitor of
    /// the client: nothing to close.
    fn close(&mut self, client: u64, handle: &str) {
        let Some(c) = self.clients.iter_mut().find(|c| c.id == client) else { return };
        if let Some(i) = c.inhibitors.iter().position(|i| i.handle == handle) {
            let inhibitor = c.inhibitors.remove(i);
            self.release(inhibitor);
        }
    }

    /// Read from the client at `index`. False: the client is gone.
    fn on_client(&mut self, index: usize) -> bool {
        let mut chunk = vec![0u8; 64 * 1024];
        let c = &mut self.clients[index];
        // One read after poll: it does not block.
        let n = match c.stream.read(&mut chunk) {
            Ok(0) | Err(_) => return false,
            Ok(n) => n,
        };
        c.buf.extend_from_slice(&chunk[..n]);
        let id = c.id;
        let mut lines = Vec::new();
        while let Some(i) = c.buf.iter().position(|&b| b == b'\n') {
            lines.push(c.buf.drain(..=i).collect::<Vec<u8>>());
        }
        if c.buf.len() > MAX_LINE {
            return false;
        }
        for l in lines {
            self.on_line(id, &l[..l.len() - 1]);
        }
        true
    }
}

/// Hold the inhibitors of the bridges that connect to `listener`, with
/// `program` (systemd-inhibit). Returns only with an error.
pub fn serve(listener: UnixListener, name: &str, program: &str) -> Result<()> {
    listener.local_addr().map_err(|e| format!("not a listening socket: {e}"))?;
    let runtime = util::env("XDG_RUNTIME_DIR").unwrap_or_default();
    let bus_address = util::env("DBUS_SESSION_BUS_ADDRESS").filter(|s| !s.is_empty()).unwrap_or_else(|| format!("unix:path={runtime}/bus"));
    let mut h = Host { name, program, clients: Vec::new(), next_client: 0, bus: None, bus_failed: false, bus_address };
    loop {
        let mut fds = vec![libc::pollfd { fd: listener.as_raw_fd(), events: libc::POLLIN, revents: 0 }];
        fds.extend(h.clients.iter().map(|c| libc::pollfd { fd: c.stream.as_raw_fd(), events: libc::POLLIN, revents: 0 }));
        // Each second without a request: look for a systemd-inhibit that
        // stopped.
        // SAFETY: fds is a valid array of fds.len() entries.
        if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, 1000) } < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(format!("poll: {}", std::io::Error::last_os_error()));
        }
        h.reap();
        // The clients from the last to the first: a removal does not move
        // the next ones.
        let ids: Vec<u64> = h.clients.iter().map(|c| c.id).collect();
        for (i, id) in ids.iter().enumerate().rev() {
            if fds[1 + i].revents == 0 {
                continue;
            }
            let Some(index) = h.clients.iter().position(|c| c.id == *id) else { continue };
            if !h.on_client(index) {
                h.drop_client(*id);
            }
        }
        if fds[0].revents != 0 {
            if let Ok((stream, _)) = listener.accept() {
                if h.clients.len() < MAX_CLIENTS {
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
                    h.next_client += 1;
                    h.clients.push(Client { id: h.next_client, stream, buf: Vec::new(), inhibitors: Vec::new() });
                }
            }
        }
    }
}

/// `sandbox __inhibit_host NAME SYSTEMD_INHIBIT`, with the listening socket
/// on fd 0.
pub fn main(args: &[String]) -> ! {
    let [name, program] = args else {
        die!("usage: sandbox __inhibit_host NAME SYSTEMD_INHIBIT (a listening socket on fd 0)");
    };
    // SAFETY: the container gives the listening socket on fd 0 (run.rs),
    // and nothing else in this process owns fd 0.
    let listener = unsafe { UnixListener::from_raw_fd(0) };
    let err = serve(listener, name, program).err().unwrap_or_default();
    warn!("the inhibitors of {name} stop: {err}");
    std::process::exit(1)
}

#[cfg(test)]
#[path = "inhibit_tests.rs"]
mod end_to_end;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pid_of_a_namespace() {
        let status = "Name:\tghostty\nPid:\t4120\nNSpid:\t4120\t7\t2\n";
        assert_eq!(nspid_at(status, 0), Some(4120));
        assert_eq!(nspid_at(status, 1), Some(7));
        assert_eq!(nspid_at(status, 3), None);
        assert_eq!(nspid_at("Name:\tx\n", 1), None);
    }

    #[test]
    fn the_window_and_the_key_for_kwm() {
        assert_eq!(kwm_window("wayland:7a36-4e_b7"), Some("wayland:7a36-4e_b7"));
        for w in ["", "wayland:", "x11:12", "wayland:a b", "wayland:../x"] {
            assert_eq!(kwm_window(w), None, "{w}");
        }
        assert_ne!(kwm_key("code", 1, "/h"), kwm_key("work", 1, "/h"));
        assert_ne!(kwm_key("code", 1, "/h"), kwm_key("code", 2, "/h"));
    }

    #[test]
    fn the_flags_of_the_portal() {
        assert_eq!(what_of(4), Ok("sleep"));
        assert_eq!(what_of(8), Ok("idle"));
        assert_eq!(what_of(12), Ok("sleep:idle"));
        // Logout and user switch: not with logind, and the whole mask is
        // refused.
        for flags in [1, 2, 3, 5, 6, 7, 9, 13, 15] {
            assert!(what_of(flags).unwrap_err().contains("not supported"), "{flags}");
        }
        for flags in [0, 16, 20, 1 << 31] {
            assert!(what_of(flags).unwrap_err().contains("not valid"), "{flags}");
        }
    }

    #[test]
    fn the_arguments_of_systemd_inhibit() {
        let a = inhibit_args("code", "com.mitchellh.ghostty", 4, "A task runs\nin the terminal", "/s/bin/sandbox").unwrap();
        assert_eq!(
            a,
            ["--what", "sleep", "--who", "code: com.mitchellh.ghostty", "--why", "A task runs in the terminal", "--mode", "block", "--", "/s/bin/sandbox", "__pause"]
        );
        // No app ID: the name of the sandbox alone. No reason: a text.
        let a = inhibit_args("code", "", 12, "", "/s/bin/sandbox").unwrap();
        assert_eq!(&a[1..6], ["sleep:idle", "--who", "code", "--why", "a program of the sandbox asked for it"]);
        // The texts are cut.
        let a = inhibit_args("code", &"x".repeat(1000), 8, &"y".repeat(1000), "/s/bin/sandbox").unwrap();
        assert_eq!(a[3].len(), "code: ".len() + MAX_APP);
        assert_eq!(a[5].len(), MAX_REASON);
        assert!(inhibit_args("code", "app", 1, "", "/s").is_err());
    }
}
