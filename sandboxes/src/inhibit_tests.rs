//! The Inhibit portal of a sandbox from end to end, with a real
//! dbus-daemon as the private bus of the "sandbox", the bridge on it, and
//! the host side with a fake systemd-inhibit that writes its arguments. A
//! connection that owns org.freedesktop.portal.Desktop plays the portal
//! frontend. Without dbus-daemon, the test does not run.

use std::os::unix::net::UnixListener;
use std::time::{Duration, Instant};

use crate::dbus::{Conn, Message, Type, Value};
use crate::inhibit_bridge::{BACKEND, IFACE, PATH, REQUEST_IFACE, REQUEST_PREFIX};
use crate::testutil::bus;

const DBUS: &str = "org.freedesktop.DBus";
const FRONTEND: &str = "org.freedesktop.portal.Desktop";

fn dbus_call(c: &mut Conn, member: &str, body: Vec<Value>) -> Message {
    c.call(Message::call(DBUS, "/org/freedesktop/DBus", DBUS, member, body)).unwrap()
}

/// Wait until a program has the name `name` on the bus of `c`.
fn wait_owner(c: &mut Conn, name: &str) {
    let start = Instant::now();
    while dbus_call(c, "NameHasOwner", vec![Value::str(name)]).body[0] != Value::Bool(true) {
        assert!(start.elapsed() < Duration::from_secs(10), "nobody has {name}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Wait until the log of the fake systemd-inhibit satisfies `done`, and
/// return it.
fn wait_log(path: &std::path::Path, done: impl Fn(&str) -> bool) -> String {
    let start = Instant::now();
    loop {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        if done(&text) {
            return text;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "the log of systemd-inhibit: {text:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn inhibit(c: &mut Conn, handle: &str, flags: u32, reason: &str) -> std::result::Result<Message, String> {
    let options = vec![(Value::str("reason"), Value::Variant(Box::new(Value::str(reason))))];
    c.call(Message::call(
        BACKEND,
        PATH,
        IFACE,
        "Inhibit",
        vec![Value::Path(handle.into()), Value::str("com.mitchellh.ghostty"), Value::str(""), Value::U32(flags), Value::Dict(Type::Str, Type::Variant, options)],
    ))
}

fn close(c: &mut Conn, handle: &str) -> std::result::Result<Message, String> {
    c.call(Message::call(BACKEND, handle, REQUEST_IFACE, "Close", vec![]))
}

#[test]
fn inhibitors_go_to_the_host_with_the_name_of_the_sandbox() {
    let dir = std::env::temp_dir().join(format!("sandbox-inhibit-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let Some(sandbox_bus) = bus(&dir, "sandbox-bus") else {
        eprintln!("no dbus-daemon: the test does not run");
        return;
    };

    // The fake systemd-inhibit: it writes its arguments, and "released"
    // when the host side stops it.
    let log = dir.join("inhibit.log");
    let fake = dir.join("systemd-inhibit");
    std::fs::write(&fake, format!("#!/bin/sh\necho \"$@\" >> {log}\ntrap 'echo released >> {log}; exit 0' TERM\nwhile :; do sleep 0.1; done\n", log = log.display())).unwrap();
    std::fs::set_permissions(&fake, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();

    let socket = dir.join("inhibit");
    let listener = UnixListener::bind(&socket).unwrap();
    let program = fake.to_str().unwrap().to_string();
    std::thread::spawn(move || crate::inhibit_host::serve(listener, "work", &program));

    // The frontend has its name before the bridge starts.
    let mut frontend = Conn::connect(&sandbox_bus.address).unwrap();
    dbus_call(&mut frontend, "RequestName", vec![Value::str(FRONTEND), Value::U32(4)]);
    // No socket: the bridge stops with an error.
    assert!(crate::inhibit_bridge::run(&sandbox_bus.address, dir.join("none").to_str().unwrap()).is_err());
    let (address, path) = (sandbox_bus.address.clone(), socket.to_str().unwrap().to_string());
    std::thread::spawn(move || crate::inhibit_bridge::run(&address, &path));
    wait_owner(&mut frontend, BACKEND);

    // An Inhibit of the frontend: a lock of logind on the host, with the
    // name of the sandbox and the app ID, the reason, and the program that
    // stops only with systemd-inhibit.
    let h1 = format!("{REQUEST_PREFIX}1_5/gtk1");
    inhibit(&mut frontend, &h1, 4, "A task runs").unwrap();
    let text = wait_log(&log, |t| t.contains("--what"));
    let args = text.lines().next().unwrap();
    assert!(args.starts_with("--what sleep --who work: com.mitchellh.ghostty --why A task runs --mode block -- "), "{args}");
    assert!(args.ends_with(" __pause"), "{args}");

    // The same handle again: refused. Logout: not supported. No flags:
    // not valid. Each is checked here, before the host.
    assert!(inhibit(&mut frontend, &h1, 4, "").unwrap_err().contains("InvalidArgs"));
    assert!(inhibit(&mut frontend, &format!("{REQUEST_PREFIX}1_5/l"), 1, "").unwrap_err().contains("NotSupported"));
    assert!(inhibit(&mut frontend, &format!("{REQUEST_PREFIX}1_5/n"), 0, "").unwrap_err().contains("InvalidArgs"));
    assert!(inhibit(&mut frontend, "/org/example/r", 4, "").unwrap_err().contains("InvalidArgs"));

    // Only the frontend calls the backend, and only it closes its
    // requests.
    let mut stranger = Conn::connect(&sandbox_bus.address).unwrap();
    assert!(inhibit(&mut stranger, &format!("{REQUEST_PREFIX}1_7/s"), 4, "").unwrap_err().contains("AccessDenied"));
    assert!(close(&mut stranger, &h1).unwrap_err().contains("AccessDenied"));
    assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 1);

    // Close releases the lock, and the request is no object after it.
    close(&mut frontend, &h1).unwrap();
    wait_log(&log, |t| t.contains("released"));
    assert!(close(&mut frontend, &h1).unwrap_err().contains("UnknownObject"));

    // CreateMonitor: the response "other" (2), as kwm-portal.
    let session = format!("/org/freedesktop/portal/desktop/session/1_5/s1");
    let r = frontend.call(Message::call(BACKEND, PATH, IFACE, "CreateMonitor", vec![Value::Path(format!("{REQUEST_PREFIX}1_5/c")), Value::Path(session), Value::str(""), Value::str("")])).unwrap();
    assert_eq!(r.body, [Value::U32(2)]);
    let xml = frontend.call(Message::call(BACKEND, PATH, "org.freedesktop.DBus.Introspectable", "Introspect", vec![])).unwrap();
    assert!(xml.body[0].as_str().unwrap().contains("<method name=\"Inhibit\">"));

    // The limit of a sandbox: 16 locks, then an error of the host.
    std::fs::write(&log, "").unwrap();
    let many: Vec<String> = (0..16).map(|i| format!("{REQUEST_PREFIX}1_5/m{i}")).collect();
    for h in &many {
        inhibit(&mut frontend, h, 8, "many").unwrap();
    }
    let e = inhibit(&mut frontend, &format!("{REQUEST_PREFIX}1_5/m16"), 8, "many").unwrap_err();
    assert!(e.contains("Failed") && e.contains("too many"), "{e}");
    let text = wait_log(&log, |t| t.matches("--what idle").count() == 16);
    assert!(!text.contains("released"));

    // When the frontend goes, its requests go: the host releases all.
    drop(frontend);
    wait_log(&log, |t| t.matches("released").count() == 16);

    // The bridge follows the owner of the frontend name: a new frontend
    // inhibits again.
    let mut frontend = Conn::connect(&sandbox_bus.address).unwrap();
    dbus_call(&mut frontend, "RequestName", vec![Value::str(FRONTEND), Value::U32(4)]);
    inhibit(&mut frontend, &format!("{REQUEST_PREFIX}1_9/a"), 12, "again").unwrap();
    wait_log(&log, |t| t.contains("--what sleep:idle --who work: com.mitchellh.ghostty --why again"));
    let _ = std::fs::remove_dir_all(&dir);
}
