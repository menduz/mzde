//! The backend of the Inhibit portal of a sandbox:
//! `sandbox __inhibit_bridge SOCKET`. The private bus of the sandbox starts
//! it (D-Bus activation) for the name org.freedesktop.impl.portal.desktop.kwm:
//! sandbox-init gives the bus a service file for that name before the
//! service files of the system, so the bus never starts kwm-portal of the
//! host in the sandbox (it needs the system bus, which the sandbox does not
//! have). xdg-desktop-portal of the sandbox then has an Inhibit backend,
//! shows org.freedesktop.portal.Inhibit to the programs, and GTK4 (a
//! Ghostty with a progress bar) and the other programs that use the portal
//! ask it.
//!
//! The bridge sends each Inhibit and each Close of a request on SOCKET to
//! `sandbox __inhibit_host` on the host (inhibit_host.rs), which holds the
//! lock of logind; the host checks all values, this side only changes the
//! types of D-Bus into JSON and keeps the rules of the portal: only the
//! owner of org.freedesktop.portal.Desktop can call the backend, only the
//! connection that made a request can close it, and when that owner goes,
//! its requests go. CreateMonitor gives the response 2 (not supported),
//! as kwm-portal: a lock of logind is not a session monitor. Without
//! SOCKET (the sandbox has `inhibit = false`, or a run without a
//! container), the bridge stops with an error, and the programs get an
//! error for each request.
//!
//! The bridge stops when the host closes the socket or the bus stops. The
//! bus starts it again for the next request.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;

use serde_json::{Value as Json, json};

use crate::dbus::{self, Conn, Message, Type, Value};
use crate::inhibit_host::{MAX_LINE, what_of};
use crate::util::{self, Result};
use crate::die;

const DBUS: &str = "org.freedesktop.DBus";
/// The name of this backend: the one of kwm-portal on the host, which the
/// portal configuration of the system (`org.freedesktop.impl.portal.Inhibit=kwm`)
/// names.
pub const BACKEND: &str = "org.freedesktop.impl.portal.desktop.kwm";
/// The frontend: xdg-desktop-portal of the sandbox.
const FRONTEND: &str = "org.freedesktop.portal.Desktop";
pub const PATH: &str = "/org/freedesktop/portal/desktop";
pub const IFACE: &str = "org.freedesktop.impl.portal.Inhibit";
pub const REQUEST_IFACE: &str = "org.freedesktop.impl.portal.Request";
/// The requests of the frontend live below this path.
pub const REQUEST_PREFIX: &str = "/org/freedesktop/portal/desktop/request/";

const FAILED: &str = "org.freedesktop.portal.Error.Failed";
const NOT_SUPPORTED: &str = "org.freedesktop.portal.Error.NotSupported";
const INVALID_ARGS: &str = "org.freedesktop.DBus.Error.InvalidArgs";
const ACCESS_DENIED: &str = "org.freedesktop.DBus.Error.AccessDenied";

const INTROSPECTION: &str = r#"<!DOCTYPE node PUBLIC "-//freedesktop//DTD D-BUS Object Introspection 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd">
<node>
  <interface name="org.freedesktop.impl.portal.Inhibit">
    <method name="Inhibit">
      <arg direction="in" type="o" name="handle"/>
      <arg direction="in" type="s" name="app_id"/>
      <arg direction="in" type="s" name="window"/>
      <arg direction="in" type="u" name="flags"/>
      <arg direction="in" type="a{sv}" name="options"/>
    </method>
    <method name="CreateMonitor">
      <arg direction="in" type="o" name="handle"/>
      <arg direction="in" type="o" name="session_handle"/>
      <arg direction="in" type="s" name="app_id"/>
      <arg direction="in" type="s" name="window"/>
      <arg direction="out" type="u" name="response"/>
    </method>
    <method name="QueryEndResponse">
      <arg direction="in" type="o" name="session_handle"/>
    </method>
    <signal name="StateChanged">
      <arg type="o" name="session_handle"/>
      <arg type="a{sv}" name="state"/>
    </signal>
  </interface>
  <interface name="org.freedesktop.DBus.Introspectable">
    <method name="Introspect"><arg direction="out" type="s"/></method>
  </interface>
  <interface name="org.freedesktop.DBus.Peer">
    <method name="Ping"/>
  </interface>
</node>
"#;

const REQUEST_INTROSPECTION: &str = r#"<!DOCTYPE node PUBLIC "-//freedesktop//DTD D-BUS Object Introspection 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd">
<node>
  <interface name="org.freedesktop.impl.portal.Request">
    <method name="Close"/>
  </interface>
  <interface name="org.freedesktop.DBus.Introspectable">
    <method name="Introspect"><arg direction="out" type="s"/></method>
  </interface>
</node>
"#;

/// An Inhibit request of the frontend.
#[derive(Debug, PartialEq)]
pub struct Inhibit {
    pub handle: String,
    pub app: String,
    /// The parent window of the request: "wayland:" and a handle of
    /// xdg-foreign, or empty. kwm shows that window busy.
    pub window: String,
    pub flags: u32,
    pub reason: String,
}

/// The request of the arguments of Inhibit (ossua{sv}). None: not those
/// types, or a handle outside the requests of the portal.
pub fn inhibit_of(body: &[Value]) -> Option<Inhibit> {
    let [Value::Path(handle), Value::Str(app), Value::Str(window), Value::U32(flags), Value::Dict(Type::Str, Type::Variant, options)] = body else {
        return None;
    };
    if !handle.starts_with(REQUEST_PREFIX) {
        return None;
    }
    let reason = options
        .iter()
        .find(|(k, _)| k.as_str() == Some("reason"))
        .and_then(|(_, v)| match v {
            Value::Variant(v) => v.as_str(),
            _ => None,
        })
        .unwrap_or_default();
    Some(Inhibit { handle: handle.clone(), app: app.clone(), window: window.clone(), flags: *flags, reason: reason.to_string() })
}

/// The unique name of the caller of a request: the handle
/// REQUEST_PREFIX/SENDER/TOKEN has SENDER with "_" for "." and without ":".
pub fn caller_name(handle: &str) -> Option<String> {
    let sender = handle.strip_prefix(REQUEST_PREFIX)?.split('/').next()?;
    (!sender.is_empty()).then(|| format!(":{}", sender.replace('_', ".")))
}

/// The pid of the caller of the request `handle` on the private bus (in
/// the pid namespace of the sandbox). None: not known.
fn caller_pid(bus: &mut Conn, handle: &str) -> Option<u32> {
    let name = caller_name(handle)?;
    let r = bus
        .call(Message::call(DBUS, "/org/freedesktop/DBus", DBUS, "GetConnectionUnixProcessID", vec![Value::str(&name)]))
        .ok()?;
    r.body.first()?.as_u32()
}

enum Kind {
    /// An Inhibit: the handle and the connection that made it.
    Inhibit(String, String),
    /// A Close of the handle. A close without a call on the bus (the
    /// frontend went) has no reply.
    Close(String),
}

struct Bridge {
    bus: Conn,
    host: UnixStream,
    buf: Vec<u8>,
    seq: u64,
    /// The unique name of the owner of org.freedesktop.portal.Desktop.
    frontend: Option<String>,
    /// The requests that the host holds: handle → the connection that made
    /// it.
    requests: HashMap<String, String>,
    /// The calls on the host: seq → the method call on the bus (None for a
    /// close without a call) and what it is.
    calls: HashMap<u64, (Option<Message>, Kind)>,
}

impl Bridge {
    fn reply(&mut self, call: &Message, m: Message) -> Result<()> {
        if call.flags & dbus::NO_REPLY_EXPECTED == 0 {
            self.bus.send(&m)?;
        }
        Ok(())
    }

    fn to_host(&mut self, call: Option<Message>, kind: Kind, mut msg: Json) -> Result<()> {
        self.seq += 1;
        msg["seq"] = json!(self.seq);
        let mut bytes = msg.to_string().into_bytes();
        bytes.push(b'\n');
        self.host.write_all(&bytes).map_err(|e| format!("the host: {e}"))?;
        self.calls.insert(self.seq, (call, kind));
        Ok(())
    }

    /// Close every request on the host: the frontend went.
    fn close_all(&mut self) -> Result<()> {
        for handle in self.requests.keys().cloned().collect::<Vec<_>>() {
            self.to_host(None, Kind::Close(handle.clone()), json!({"call": "close", "handle": handle}))?;
        }
        Ok(())
    }

    fn on_bus(&mut self, m: Message) -> Result<()> {
        if m.is_signal(DBUS, "NameOwnerChanged") {
            if let [Value::Str(name), Value::Str(old), Value::Str(new)] = &m.body[..] {
                if name == FRONTEND && self.frontend.as_deref() == Some(old.as_str()) {
                    self.close_all()?;
                }
                if name == FRONTEND {
                    self.frontend = Some(new.clone()).filter(|n| !n.is_empty());
                }
            }
            return Ok(());
        }
        if m.kind != dbus::METHOD_CALL {
            return Ok(());
        }
        let iface = m.interface.as_deref().unwrap_or_default();
        let member = m.member.as_deref().unwrap_or_default();
        let path = m.path.as_deref().unwrap_or_default();
        let at_portal = path == PATH;
        let request = self.requests.get(path).cloned();
        match (iface, member) {
            ("org.freedesktop.DBus.Introspectable", "Introspect") => {
                let xml = if at_portal {
                    INTROSPECTION
                } else if request.is_some() {
                    REQUEST_INTROSPECTION
                } else {
                    "<node/>"
                };
                let r = m.reply(vec![Value::str(xml)]);
                self.reply(&m, r)
            }
            ("org.freedesktop.DBus.Peer", "Ping") => {
                let r = m.reply(vec![]);
                self.reply(&m, r)
            }
            ("org.freedesktop.DBus.Properties", "GetAll") => {
                let r = m.reply(vec![Value::Dict(Type::Str, Type::Variant, vec![])]);
                self.reply(&m, r)
            }
            _ if !at_portal && request.is_none() => {
                let r = m.error("org.freedesktop.DBus.Error.UnknownObject", "no object at this path");
                self.reply(&m, r)
            }
            _ if self.frontend.is_none() || m.sender != self.frontend => {
                let r = m.error(ACCESS_DENIED, "only xdg-desktop-portal may call this backend");
                self.reply(&m, r)
            }
            (REQUEST_IFACE, "Close") if request.is_some() => {
                let handle = path.to_string();
                self.to_host(Some(m), Kind::Close(handle.clone()), json!({"call": "close", "handle": handle}))
            }
            (IFACE, "Inhibit") if at_portal => match inhibit_of(&m.body) {
                None => {
                    let r = m.error(INVALID_ARGS, "Inhibit takes ossua{sv}, with a request handle");
                    self.reply(&m, r)
                }
                Some(i) => {
                    if let Err(e) = what_of(i.flags) {
                        let name = if e.contains("not supported") { NOT_SUPPORTED } else { INVALID_ARGS };
                        let r = m.error(name, &e);
                        return self.reply(&m, r);
                    }
                    if self.requests.contains_key(&i.handle) || self.calls.values().any(|(_, k)| matches!(k, Kind::Inhibit(h, _) if *h == i.handle)) {
                        let r = m.error(INVALID_ARGS, "a request with this handle exists");
                        return self.reply(&m, r);
                    }
                    let sender = m.sender.clone().unwrap_or_default();
                    // A request without a parent window: the pid of the
                    // caller in the sandbox, for the windows of its process
                    // in kwm. The host finds it on the host.
                    let pid = if i.window.starts_with("wayland:") { None } else { caller_pid(&mut self.bus, &i.handle) };
                    let msg = json!({"call": "inhibit", "handle": i.handle, "app": i.app, "window": i.window, "pid": pid, "flags": i.flags, "reason": i.reason});
                    self.to_host(Some(m), Kind::Inhibit(i.handle, sender), msg)
                }
            },
            (IFACE, "CreateMonitor") if at_portal => {
                // A lock of logind is not a monitor of the session: 2 is
                // "other" (not supported), as kwm-portal.
                let r = m.reply(vec![Value::U32(2)]);
                self.reply(&m, r)
            }
            (IFACE, "QueryEndResponse") if at_portal => {
                let r = m.error(NOT_SUPPORTED, "session monitoring is not implemented");
                self.reply(&m, r)
            }
            _ => {
                let r = m.error("org.freedesktop.DBus.Error.UnknownMethod", &format!("no method {iface}.{member}"));
                self.reply(&m, r)
            }
        }
    }

    fn on_host(&mut self, line: &[u8]) -> Result<()> {
        let Ok(msg) = serde_json::from_slice::<Json>(line) else {
            return Ok(());
        };
        let Some((call, kind)) = msg["seq"].as_u64().and_then(|s| self.calls.remove(&s)) else {
            return Ok(());
        };
        let error = msg["error"].as_str();
        match kind {
            Kind::Inhibit(handle, owner) => {
                if error.is_none() {
                    self.requests.insert(handle, owner);
                }
            }
            // A close is done also when the host did not know the handle.
            Kind::Close(handle) => {
                self.requests.remove(&handle);
            }
        }
        if let Some(call) = call {
            let r = match error {
                Some(e) => call.error(FAILED, e),
                None => call.reply(vec![]),
            };
            self.reply(&call, r)?;
        }
        Ok(())
    }
}

/// Have the name org.freedesktop.impl.portal.desktop.kwm on the bus
/// `bus_address` and forward the requests to the host at `socket`. Returns
/// when the host or the bus closes the connection.
pub fn run(bus_address: &str, socket: &str) -> Result<()> {
    let host = UnixStream::connect(socket).map_err(|e| format!("the inhibitors of the host at {socket}: {e}"))?;
    let mut bus = Conn::connect(bus_address)?;
    // The owner of the frontend, and its changes.
    let rule = format!("type='signal',sender='{DBUS}',interface='{DBUS}',member='NameOwnerChanged',arg0='{FRONTEND}'");
    bus.call(Message::call(DBUS, "/org/freedesktop/DBus", DBUS, "AddMatch", vec![Value::str(&rule)]))?;
    let frontend = bus
        .call(Message::call(DBUS, "/org/freedesktop/DBus", DBUS, "GetNameOwner", vec![Value::str(FRONTEND)]))
        .ok()
        .and_then(|r| r.body.first().and_then(Value::as_str).map(String::from));
    // DO_NOT_QUEUE: if another program has the name, stop.
    let r = bus.call(Message::call(DBUS, "/org/freedesktop/DBus", DBUS, "RequestName", vec![Value::str(BACKEND), Value::U32(4)]))?;
    if !matches!(r.body.first().and_then(Value::as_u32), Some(1 | 4)) {
        return Err(format!("another program has the name {BACKEND}"));
    }
    let mut b = Bridge { bus, host, buf: Vec::new(), seq: 0, frontend, requests: HashMap::new(), calls: HashMap::new() };
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        while b.bus.has_pending() {
            if let Some(m) = b.bus.read()? {
                b.on_bus(m)?;
            }
        }
        let mut fds = [
            libc::pollfd { fd: b.bus.fd(), events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: b.host.as_raw_fd(), events: libc::POLLIN, revents: 0 },
        ];
        // SAFETY: fds is a valid array of 2 entries.
        if unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) } < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(format!("poll: {}", std::io::Error::last_os_error()));
        }
        if fds[0].revents != 0 {
            if let Some(m) = b.bus.read()? {
                b.on_bus(m)?;
            }
        }
        if fds[1].revents != 0 {
            let n = match b.host.read(&mut chunk) {
                Ok(0) | Err(_) => return Ok(()),
                Ok(n) => n,
            };
            b.buf.extend_from_slice(&chunk[..n]);
            while let Some(i) = b.buf.iter().position(|&c| c == b'\n') {
                let line: Vec<u8> = b.buf.drain(..=i).collect();
                b.on_host(&line[..line.len() - 1])?;
            }
            if b.buf.len() > MAX_LINE {
                return Err("the host sent a line that is too long".into());
            }
        }
    }
}

pub fn main(args: &[String]) -> ! {
    let Some(socket) = args.first() else {
        die!("the inhibitors of this sandbox do not go to the host (inhibit = false, or a run without a container)");
    };
    let Some(addr) = util::env("DBUS_STARTER_ADDRESS").or_else(|| util::env("DBUS_SESSION_BUS_ADDRESS")).filter(|s| !s.is_empty()) else {
        die!("no bus: DBUS_STARTER_ADDRESS and DBUS_SESSION_BUS_ADDRESS are not set");
    };
    if let Err(e) = run(&addr, socket) {
        die!("{e}");
    }
    std::process::exit(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(handle: &str, flags: u32, options: Vec<(Value, Value)>) -> Vec<Value> {
        vec![Value::Path(handle.into()), Value::str("com.mitchellh.ghostty"), Value::str("wayland:abc"), Value::U32(flags), Value::Dict(Type::Str, Type::Variant, options)]
    }

    #[test]
    fn the_arguments_of_inhibit() {
        let handle = "/org/freedesktop/portal/desktop/request/1_23/gtk1";
        let i = inhibit_of(&body(handle, 4, vec![(Value::str("reason"), Value::Variant(Box::new(Value::str("A task runs"))))])).unwrap();
        assert_eq!(i, Inhibit { handle: handle.into(), app: "com.mitchellh.ghostty".into(), window: "wayland:abc".into(), flags: 4, reason: "A task runs".into() });
        // No reason, and an option of another type.
        let i = inhibit_of(&body(handle, 8, vec![(Value::str("reason"), Value::Variant(Box::new(Value::U32(1))))])).unwrap();
        assert_eq!((i.flags, i.reason.as_str()), (8, ""));
        // A handle outside the requests of the portal, a string as handle,
        // or other arguments: not an Inhibit.
        assert!(inhibit_of(&body("/org/example", 4, vec![])).is_none());
        let mut b = body(handle, 4, vec![]);
        b[0] = Value::str(handle);
        assert!(inhibit_of(&b).is_none());
        assert!(inhibit_of(&body(handle, 4, vec![])[..4]).is_none());
    }

    #[test]
    fn the_caller_of_a_request() {
        assert_eq!(caller_name("/org/freedesktop/portal/desktop/request/1_23/gtk1").as_deref(), Some(":1.23"));
        assert_eq!(caller_name("/org/freedesktop/portal/desktop/request/"), None);
        assert_eq!(caller_name("/org/example/1_23/x"), None);
    }
}
