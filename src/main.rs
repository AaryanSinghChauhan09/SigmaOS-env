#![forbid(unsafe_code)]
use sigmaos_env::print_env;
use std::env;
use std::process::{Command, ExitCode};

fn usage() {
    println!("Usage: env [OPTION]... [-] [NAME=VALUE]... [COMMAND [ARG]...]\n\nSet each NAME to VALUE in the environment and run COMMAND.\n\n  -i, --ignore-environment  start with an empty environment\n  -u, --unset=NAME        remove variable from the environment\n  -C, --chdir=DIR         change working directory\n      --help        display this help and exit\n      --version     output version information and exit");
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help") {
        usage();
        return ExitCode::SUCCESS;
    }
    if args.iter().any(|a| a == "--version") {
        println!("env (SigmaOS) 0.1.0");
        return ExitCode::SUCCESS;
    }
    let mut ignore_env = false;
    let mut unset: Vec<String> = Vec::new();
    let mut mods: Vec<String> = Vec::new();
    let mut chdir: Option<String> = None;
    let mut cmd: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].clone();
        match a.as_str() {
            "-i" | "--ignore-environment" => ignore_env = true,
            "-u" | "--unset" => {
                i += 1;
                if i < args.len() {
                    unset.push(args[i].clone());
                }
            }
            "-C" | "--chdir" => {
                i += 1;
                if i < args.len() {
                    chdir = Some(args[i].clone());
                }
            }
            "-" => ignore_env = true,
            _ if a.starts_with("--unset=") => unset.push(a[8..].to_string()),
            _ if a.starts_with("--chdir=") => chdir = Some(a[8..].to_string()),
            _ if a.starts_with('-') && a.len() > 1 => {
                eprintln!("env: invalid option -- '{}'", &a[1..2]);
                eprintln!("Try 'env --help' for more information.");
                return ExitCode::from(125);
            }
            _ => {
                if !cmd.is_empty() || !a.contains('=') || a.starts_with('-') {
                    cmd.push(a);
                    cmd.extend(args[i + 1..].iter().cloned());
                    break;
                }
                mods.push(a);
            }
        }
        i += 1;
    }
    if let Some(d) = &chdir {
        if let Err(e) = env::set_current_dir(d) {
            eprintln!("env: cannot change directory to {d}: {e}");
            return ExitCode::from(125);
        }
    }
    if cmd.is_empty() {
        print_env();
        return ExitCode::SUCCESS;
    }
    let mut c = Command::new(&cmd[0]);
    c.args(&cmd[1..]);
    if ignore_env {
        c.env_clear();
    }
    for u in &unset {
        c.env_remove(u);
    }
    for m in &mods {
        if let Some(eq) = m.find('=') {
            c.env(&m[..eq], &m[eq + 1..]);
        }
    }
    match c.status() {
        Ok(st) => st
            .code()
            .map(|c| ExitCode::from(c as u8))
            .unwrap_or(ExitCode::from(1)),
        Err(e) => {
            eprintln!("env: '{}': {e}", cmd[0]);
            ExitCode::from(127)
        }
    }
}
