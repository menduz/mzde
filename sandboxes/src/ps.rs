//! The process tree of a unit for `sandbox ps`: the processes of its cgroup
//! (and of the cgroups below it), from /sys/fs/cgroup and /proc. A process
//! whose parent is not in the cgroup is a root of the tree. The programs of a
//! gVisor sandbox run in the gVisor kernel: the host sees only the processes
//! of runsc.

use std::fs;
use std::path::Path;

#[derive(Debug, Clone, PartialEq)]
pub struct Proc {
    pub pid: i32,
    pub ppid: i32,
    pub cmd: String,
}

/// The processes of the cgroup `cgroup` (the property ControlGroup of a
/// unit, for example "/user.slice/.../sandbox@code.service") and of the
/// cgroups below it.
pub fn of_cgroup(cgroup: &str) -> Vec<Proc> {
    let mut pids = Vec::new();
    if !cgroup.is_empty() {
        cgroup_pids(&Path::new("/sys/fs/cgroup").join(cgroup.trim_start_matches('/')), &mut pids);
    }
    pids.into_iter().filter_map(read_proc).collect()
}

fn cgroup_pids(dir: &Path, out: &mut Vec<i32>) {
    if let Ok(text) = fs::read_to_string(dir.join("cgroup.procs")) {
        out.extend(text.lines().filter_map(|l| l.trim().parse::<i32>().ok()));
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            cgroup_pids(&entry.path(), out);
        }
    }
}

/// The process `pid`. None: the process stopped.
fn read_proc(pid: i32) -> Option<Proc> {
    let stat = fs::read(format!("/proc/{pid}/stat")).ok()?;
    let (comm, ppid) = parse_stat(&stat)?;
    let cmdline = fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    Some(Proc { pid, ppid, cmd: command(&cmdline, &comm) })
}

/// The name (field 2) and the parent PID (field 4) of /proc/PID/stat. The
/// name is in parentheses and can have spaces and parentheses.
fn parse_stat(stat: &[u8]) -> Option<(String, i32)> {
    let open = stat.iter().position(|&c| c == b'(')?;
    let close = stat.iter().rposition(|&c| c == b')')?;
    let comm = String::from_utf8_lossy(stat.get(open + 1..close)?).into_owned();
    let rest = String::from_utf8_lossy(&stat[close + 1..]);
    // After the name: the state, then the parent PID.
    let ppid = rest.split_whitespace().nth(1)?.parse().ok()?;
    Some((comm, ppid))
}

/// The command of a process on one line: the file name of the program and
/// its arguments. The program is the file name only, not the path in the
/// Nix store. A process without a command line (a zombie) shows its name
/// in brackets.
fn command(cmdline: &[u8], comm: &str) -> String {
    let mut args = cmdline.split(|&c| c == 0).map(String::from_utf8_lossy);
    let program = args.next().unwrap_or_default();
    if program.is_empty() {
        return format!("[{comm}]");
    }
    let program = program.rsplit('/').next().unwrap_or(&program).to_string();
    let mut line = std::iter::once(program).chain(args.filter(|a| !a.is_empty()).map(|a| a.into_owned())).collect::<Vec<_>>().join(" ");
    // One line for each process.
    line = line.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    line
}

/// The lines of the tree of `procs` below its unit: the PID and the command
/// after the lines of the tree. The children of a process follow it, in the
/// order of their PIDs.
pub fn tree_lines(procs: &[Proc]) -> Vec<(i32, String)> {
    let mut sorted: Vec<&Proc> = procs.iter().collect();
    sorted.sort_by_key(|p| p.pid);
    sorted.dedup_by_key(|p| p.pid);
    let has = |pid: i32| sorted.iter().any(|p| p.pid == pid);
    let roots: Vec<&Proc> = sorted.iter().copied().filter(|p| p.ppid == p.pid || !has(p.ppid)).collect();
    let mut out = Vec::new();
    for (i, root) in roots.iter().enumerate() {
        add(&sorted, root, "", i + 1 == roots.len(), &mut out);
    }
    out
}

fn add(procs: &[&Proc], p: &Proc, indent: &str, last: bool, out: &mut Vec<(i32, String)>) {
    out.push((p.pid, format!("{indent}{}{}", if last { "└─ " } else { "├─ " }, p.cmd)));
    let children: Vec<&Proc> = procs.iter().copied().filter(|c| c.ppid == p.pid && c.pid != p.pid).collect();
    let indent = format!("{indent}{}", if last { "   " } else { "│  " });
    for (i, child) in children.iter().enumerate() {
        add(procs, child, &indent, i + 1 == children.len(), out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(pid: i32, ppid: i32, cmd: &str) -> Proc {
        Proc { pid, ppid, cmd: cmd.into() }
    }

    #[test]
    fn a_tree_in_the_order_of_the_pids() {
        let procs = [
            p(30, 20, "zsh"),
            p(10, 1, "bwrap"),
            p(20, 10, "sandbox-init"),
            p(31, 30, "sleep 10"),
            p(25, 20, "xwayland-satellite"),
            p(40, 2, "sandbox run code -- ghostty"),
        ];
        let lines: Vec<String> = tree_lines(&procs).into_iter().map(|(pid, l)| format!("{pid} {l}")).collect();
        assert_eq!(
            lines,
            [
                "10 ├─ bwrap",
                "20 │  └─ sandbox-init",
                "25 │     ├─ xwayland-satellite",
                "30 │     └─ zsh",
                "31 │        └─ sleep 10",
                "40 └─ sandbox run code -- ghostty",
            ]
        );
    }

    #[test]
    fn no_processes_no_lines() {
        assert!(tree_lines(&[]).is_empty());
    }

    #[test]
    fn a_process_that_is_its_own_parent_stops_the_tree() {
        assert_eq!(tree_lines(&[p(5, 5, "x")]), [(5, "└─ x".to_string())]);
    }

    #[test]
    fn the_name_and_the_parent_of_stat() {
        assert_eq!(parse_stat(b"123 (a (b) c) S 45 123 123 0"), Some(("a (b) c".into(), 45)));
        assert_eq!(parse_stat(b"garbage"), None);
    }

    #[test]
    fn the_command_on_one_line() {
        assert_eq!(command(b"/nix/store/abc-bwrap/bin/bwrap\0--ro-bind\0/a b\0/c\0", "bwrap"), "bwrap --ro-bind /a b /c");
        assert_eq!(command(b"sh\0-c\0echo a\necho b\0", "sh"), "sh -c echo a echo b");
        assert_eq!(command(b"", "kworker"), "[kworker]");
    }
}
