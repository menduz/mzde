//! `sandbox outdated`: in a sandbox, whether its container started with an
//! older configuration of the sandbox or an older program `sandbox`. The
//! shells of the sandboxes run it before the first prompt (module.nix).
//! Other changes of the system are not reported: the programs of
//! /run/current-system in a container are always those of its start.
//!
//! A switch of the system does not stop a container. The plan binds
//! /run/current-system: the bind follows the link, thus the container keeps
//! the system of its start. The plan binds /etc as a directory, and its
//! link /etc/static goes to the system of now. Thus, in the sandbox,
//!
//!   /run/current-system/etc/sandboxes/config.json  is the configuration
//!                                                  of the start,
//!   /etc/sandboxes/config.json                     is the configuration
//!                                                  of now,
//!
//! and the container needs no record of its start. Outside NixOS, or with
//! a file that is not there, the command finds no difference.

use serde_json::{Map, Value};
use std::fs;

use crate::cli;
use crate::config::DEFAULT_PATH;

/// What changed after the start of the container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// The part of the configuration that the sandbox reads.
    Config,
    /// The program `sandbox` (`init` and `backends` of the configuration).
    Program,
}

impl Reason {
    fn text(self, name: &str) -> String {
        match self {
            Reason::Config => format!("the configuration of {name}"),
            Reason::Program => "the program sandbox".into(),
        }
    }
}

/// The part of the configuration that the container of `name` reads, without
/// the program: its sandbox, its commands and the fields for all sandboxes.
/// Not the other sandboxes, and not the menu and the label of the host: they
/// are only for the host.
fn part(name: &str, c: &Value) -> Value {
    let mut out = Map::new();
    for (k, v) in c.as_object().into_iter().flatten() {
        let v = match k.as_str() {
            "menu" | "host" | "init" | "backends" => continue,
            "environments" => v.get(name).cloned().unwrap_or(Value::Null),
            "commands" => Value::Object(
                v.as_object()
                    .into_iter()
                    .flatten()
                    .filter_map(|(cmd, by_env)| by_env.get(name).map(|c| (cmd.clone(), c.clone())))
                    .collect(),
            ),
            _ => v.clone(),
        };
        out.insert(k.clone(), v);
    }
    Value::Object(out)
}

/// The program `sandbox` of a configuration.
fn program(c: &Value) -> (Option<&Value>, Option<&Value>) {
    (c.get("init"), c.get("backends"))
}

/// What changed for the sandbox `name`: the configuration at the start of
/// the container and now.
pub fn reasons(name: &str, start: &Value, now: &Value) -> Vec<Reason> {
    let mut out = Vec::new();
    if part(name, start) != part(name, now) {
        out.push(Reason::Config);
    }
    if program(start) != program(now) {
        out.push(Reason::Program);
    }
    out
}

/// The text for the shell, or None if nothing changed.
pub fn message(name: &str, reasons: &[Reason]) -> Option<String> {
    let texts: Vec<String> = reasons.iter().map(|r| r.text(name)).collect();
    let list = match texts.as_slice() {
        [] => return None,
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    };
    Some(format!(
        "sandbox {name}: its container is out of date: {list} changed after its start.\n\
         sandbox {name}: 'sandbox stop {name}' on the host stops it and its programs; the next run starts the new one.\n"
    ))
}

/// The reasons with the configuration file of the start (`start_root`
/// before its path) and of now. A file that is not there, or that is not
/// JSON: no reasons.
fn reasons_at(name: &str, start_root: &str, now_root: &str) -> Vec<Reason> {
    let json = |p: &str| fs::read(p).ok().and_then(|t| serde_json::from_slice::<Value>(&t).ok());
    match (json(&format!("{start_root}{DEFAULT_PATH}")), json(&format!("{now_root}{DEFAULT_PATH}"))) {
        (Some(start), Some(now)) => reasons(name, &start, &now),
        _ => Vec::new(),
    }
}

/// `sandbox outdated`: print the message and exit with 1 if the container of
/// this sandbox is older than the system. On the host, nothing (exit 0).
pub fn main(args: &[String]) -> ! {
    if !args.is_empty() {
        crate::die!("usage: sandbox outdated");
    }
    let name = cli::current();
    if name == "host" {
        std::process::exit(0);
    }
    match message(&name, &reasons_at(&name, "/run/current-system", "")) {
        Some(m) => {
            print!("{m}");
            std::process::exit(1)
        }
        None => std::process::exit(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::os::unix::fs::symlink;

    fn config(code: &str, other: &str, init: &str) -> Value {
        json!({
            "menu": {"command": "rofi", "markup": true},
            "host": {"color": "#808080"},
            "init": init,
            "backends": {"bwrap": "/nix/store/b/bin/sandbox-backend-bwrap"},
            "homeCacheDirs": [".cache/zig"],
            "commands": {"claude": {"code": {"program": code}, "other": {"program": other}}},
            "environments": {"code": {"color": code}, "other": {"color": other}},
        })
    }

    fn r(start: &Value, now: &Value) -> Vec<Reason> {
        reasons("code", start, now)
    }

    #[test]
    fn the_same_configuration_is_not_outdated() {
        let c = config("a", "a", "/nix/store/i");
        assert_eq!(r(&c, &c), vec![]);
        assert_eq!(message("code", &[]), None);
    }

    #[test]
    fn only_the_part_of_the_sandbox_counts() {
        let start = config("a", "a", "/nix/store/i");
        // Another sandbox, its commands, the menu and the host label.
        let mut now = config("a", "b", "/nix/store/i");
        now["menu"]["command"] = json!("fuzzel");
        now["host"]["color"] = json!("#000000");
        assert_eq!(r(&start, &now), vec![]);
        // The sandbox and its commands.
        assert_eq!(r(&start, &config("b", "a", "/nix/store/i")), vec![Reason::Config]);
        let mut now = start.clone();
        now["commands"]["claude"]["code"]["program"] = json!("b");
        assert_eq!(r(&start, &now), vec![Reason::Config]);
        // A field for all sandboxes.
        let mut now = start.clone();
        now["homeCacheDirs"] = json!([]);
        assert_eq!(r(&start, &now), vec![Reason::Config]);
        // A sandbox that is new or removed.
        let mut now = start.clone();
        now["environments"].as_object_mut().unwrap().remove("code");
        assert_eq!(r(&start, &now), vec![Reason::Config]);
    }

    #[test]
    fn the_program_is_not_the_configuration() {
        let start = config("a", "a", "/nix/store/i");
        assert_eq!(r(&start, &config("a", "a", "/nix/store/j")), vec![Reason::Program]);
        let mut now = start.clone();
        now["backends"]["bwrap"] = json!("/nix/store/c/bin/sandbox-backend-bwrap");
        assert_eq!(r(&start, &now), vec![Reason::Program]);
        assert_eq!(r(&start, &config("b", "a", "/nix/store/j")), vec![Reason::Config, Reason::Program]);
    }

    #[test]
    fn the_message_names_each_reason() {
        let m = message("code", &[Reason::Config, Reason::Program]).unwrap();
        assert!(m.starts_with(
            "sandbox code: its container is out of date: the configuration of code and the program sandbox changed after its start.\n"
        ));
        assert!(m.contains("'sandbox stop code' on the host"));
        let m = message("code", &[Reason::Program]).unwrap();
        assert!(m.contains(": the program sandbox changed"));
    }

    /// The files as in a sandbox: the system of the start in
    /// run/current-system, and /etc with the link static to the system of
    /// now.
    #[test]
    fn the_files_of_the_start_and_of_now() {
        let root = crate::run::mktemp_dir(&format!("{}/outdated", std::env::temp_dir().display())).unwrap();
        let system = |id: &str, c: &Value| {
            let etc = format!("{root}/{id}-etc/etc");
            fs::create_dir_all(format!("{etc}/sandboxes")).unwrap();
            fs::write(format!("{etc}/sandboxes/config.json"), c.to_string()).unwrap();
            let sys = format!("{root}/{id}-system");
            fs::create_dir_all(&sys).unwrap();
            symlink(&etc, format!("{sys}/etc")).unwrap();
            (sys, etc)
        };
        let c = config("a", "a", "/nix/store/i");
        let (start, start_etc) = system("a", &c);
        let (_, now_etc) = system("b", &config("b", "a", "/nix/store/i"));
        let now = format!("{root}/now");
        fs::create_dir_all(format!("{now}/etc/sandboxes")).unwrap();
        let link_now = |etc: &str| {
            let _ = fs::remove_file(format!("{now}/etc/static"));
            let _ = fs::remove_file(format!("{now}/etc/sandboxes/config.json"));
            symlink(etc, format!("{now}/etc/static")).unwrap();
            symlink(format!("{now}/etc/static/sandboxes/config.json"), format!("{now}/etc/sandboxes/config.json")).unwrap();
        };
        link_now(&start_etc);
        assert_eq!(reasons_at("code", &start, &now), vec![]);
        link_now(&now_etc);
        assert_eq!(reasons_at("code", &start, &now), vec![Reason::Config]);
        // A new system without a change of the sandbox or of the program.
        assert_eq!(reasons_at("other", &start, &now), vec![]);
        // No system of the start (not NixOS): nothing is known.
        assert_eq!(reasons_at("code", &format!("{root}/none"), &now), vec![]);
        fs::remove_dir_all(&root).unwrap();
    }
}
