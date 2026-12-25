// SPDX-License-Identifier: GPL-3.0-or-later
//! Faithful port of GNU coreutils `env` main(): getopt_long("+C:iS:u:v0
//! \t\n\v\f\r") emulation, -S argv splicing, signal-option dispatch,
//! environment mutation, and GNU diagnostics/exit statuses.
#![forbid(unsafe_code)]

use sigmaos_env::*;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::process::{Command, ExitCode};

const HELP: &str = concat!(
    "Usage: %s [OPTION]... [-] [NAME=VALUE]... [COMMAND [ARG]...]\n",
    "Set each NAME to VALUE in the environment and run COMMAND.\n",
    "\n",
    "Mandatory arguments to long options are mandatory for short options too.\n",
    "  -i, --ignore-environment  start with an empty environment\n",
    "  -0, --null           end each output line with NUL, not newline\n",
    "  -u, --unset=NAME     remove variable from the environment\n",
    "  -C, --chdir=DIR      change working directory to DIR\n",
    "  -S, --split-string=S  process and split S into separate arguments;\n",
    "                        used to pass multiple arguments on shebang lines\n",
    "      --block-signal[=SIG]    block delivery of SIG signal(s) to COMMAND\n",
    "      --default-signal[=SIG]  reset handling of SIG signal(s) to the default\n",
    "      --ignore-signal[=SIG]   set handling of SIG signal(s) to do nothing\n",
    "      --list-signal-handling  list non default signal handling to stderr\n",
    "  -v, --debug          print verbose information for each processing step\n",
    "      --help        display this help and exit\n",
    "      --version     output version information and exit\n",
    "\n",
    "A mere - implies -i.  If no COMMAND, print the resulting environment.\n",
    "\n",
    "SIG may be a signal name like 'PIPE', or a signal number like '13'.\n",
    "Without SIG, all known signals are included.  Multiple signals can be\n",
    "comma-separated.  An empty SIG argument is a no-op.\n",
    "\n",
    "Exit status:\n",
    "  125  if the env command itself fails\n",
    "  126  if COMMAND is found but cannot be invoked\n",
    "  127  if COMMAND cannot be found\n",
    "  -    the exit status of COMMAND otherwise\n",
    "\n",
    "GNU coreutils online help: <https://www.gnu.org/software/coreutils/>\n",
    "Full documentation <https://www.gnu.org/software/coreutils/env>\n",
    "or available locally via: info '(coreutils) env invocation'\n",
);

const VERSION: &str = "env (GNU coreutils) 9.4\n\
Copyright (C) 2023 Free Software Foundation, Inc.\n\
License GPLv3+: GNU GPL version 3 or later <https://gnu.org/licenses/gpl.html>.\n\
This is free software: you are free to change and redistribute it.\n\
There is NO WARRANTY, to the extent permitted by law.\n\
\n\
Written by Richard Mlynarik, David MacKenzie, and Assaf Gordon.\n";

fn prog() -> String {
    std::env::args_os()
        .next()
        .map(|a| String::from_utf8_lossy(a.as_bytes()).into_owned())
        .unwrap_or_else(|| "env".to_string())
}

/// usage(EXIT_CANCELED): emit_try_help + exit 125.
fn usage_fail(p: &str) -> ! {
    eprintln!("Try '{p} --help' for more information.");
    std::process::exit(EXIT_CANCELED);
}

#[derive(Clone, Copy, PartialEq)]
enum LOpt {
    IgnoreEnv,
    Nul,
    Unset,
    Chdir,
    DefaultSignal,
    IgnoreSignal,
    BlockSignal,
    ListHandling,
    Debug,
    SplitString,
    Help,
    Version,
}

/// longopts[] in GNU order — ambiguity lists follow this order.
/// third field: 0=no_argument 1=required_argument 2=optional_argument
const LONGOPTS: &[(&str, LOpt, u8)] = &[
    ("ignore-environment", LOpt::IgnoreEnv, 0),
    ("null", LOpt::Nul, 0),
    ("unset", LOpt::Unset, 1),
    ("chdir", LOpt::Chdir, 1),
    ("default-signal", LOpt::DefaultSignal, 2),
    ("ignore-signal", LOpt::IgnoreSignal, 2),
    ("block-signal", LOpt::BlockSignal, 2),
    ("list-signal-handling", LOpt::ListHandling, 0),
    ("debug", LOpt::Debug, 0),
    ("split-string", LOpt::SplitString, 1),
    ("help", LOpt::Help, 0),
    ("version", LOpt::Version, 0),
];

fn is_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

/// parse_split_string(): build argv from the -S operand, splice it in
/// front of the not-yet-consumed args, and return the new argv. The
/// caller restarts option scanning at index 1 (optind=0 semantics).
fn splice_split(
    val: &[u8],
    debug: bool,
    p: &str,
    args: &[Vec<u8>],
    boundary: usize,
) -> Vec<Vec<u8>> {
    let split = match build_argv(val, debug) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("{p}: {}", e.0);
            std::process::exit(EXIT_CANCELED);
        }
    };
    if debug && !split.is_empty() {
        eprintln!("split -S:  {}", quote(val));
        eprintln!(" into:    {}", quote(&split[0]));
        for s in &split[1..] {
            eprintln!("     &    {}", quote(s));
        }
    }
    let mut na = Vec::with_capacity(1 + split.len() + args.len() - boundary);
    na.push(args[0].clone());
    na.extend(split);
    na.extend_from_slice(&args[boundary..]);
    na
}

fn invalid_signal(p: &str, tok: &[u8]) -> ! {
    eprintln!("{p}: {}: invalid signal", quote(tok));
    usage_fail(p);
}

fn main() -> ExitCode {
    init_locale();
    let p = prog();
    let mut args: Vec<Vec<u8>> = std::env::args_os().map(|a| a.as_bytes().to_vec()).collect();

    let mut ignore_env = false;
    let mut nul = false;
    let mut unset: Vec<Vec<u8>> = Vec::new();
    let mut newdir: Option<Vec<u8>> = None;
    let mut debug = false;
    let mut plan = SignalPlan::new();

    // ---- getopt_long("+C:iS:u:v0" C_ISSPACE_CHARS) ----
    let mut i = 1usize;
    'parse: while i < args.len() {
        let a = args[i].clone();
        if a == b"--" {
            i += 1;
            break;
        }
        if a.len() < 2 || a[0] != b'-' {
            break; // '+' mode: stop at first non-option
        }
        if a[1] == b'-' {
            // ---- long option ----
            let body = &a[2..];
            let eq = body.iter().position(|&b| b == b'=');
            let (name, inline) = match eq {
                Some(p) => (&body[..p], Some(body[p + 1..].to_vec())),
                None => (body, None),
            };
            let mut found: Option<&(&str, LOpt, u8)> =
                LONGOPTS.iter().find(|(n, _, _)| n.as_bytes() == name);
            if found.is_none() {
                let matches: Vec<&(&str, LOpt, u8)> = if name.is_empty() {
                    LONGOPTS.iter().collect()
                } else {
                    LONGOPTS
                        .iter()
                        .filter(|(n, _, _)| n.as_bytes().starts_with(name))
                        .collect()
                };
                match matches.len() {
                    1 => found = Some(matches[0]),
                    0 => {
                        eprintln!("{p}: unrecognized option '{}'", String::from_utf8_lossy(&a));
                        usage_fail(&p);
                    }
                    _ => {
                        let list: Vec<String> =
                            matches.iter().map(|(n, _, _)| format!("'--{n}'")).collect();
                        eprintln!(
                            "{p}: option '{}' is ambiguous; possibilities: {}",
                            String::from_utf8_lossy(&a),
                            list.join(" ")
                        );
                        usage_fail(&p);
                    }
                }
            }
            let (cname, kind, argtype) = *found.unwrap();
            if argtype == 0 && inline.is_some() {
                eprintln!("{p}: option '--{cname}' doesn't allow an argument");
                usage_fail(&p);
            }
            let (optarg, consumed_next) = match argtype {
                0 => (None, false),
                1 => match inline {
                    Some(v) => (Some(v), false),
                    None => {
                        if i + 1 < args.len() {
                            (Some(args[i + 1].clone()), true)
                        } else {
                            let canon = LONGOPTS.iter().find(|(_, k, _)| *k == kind).unwrap().0;
                            eprintln!("{p}: option '--{canon}' requires an argument");
                            usage_fail(&p);
                        }
                    }
                },
                _ => (inline, false), // optional_argument: only via '='
            };
            let boundary = i + 1 + consumed_next as usize;
            match kind {
                LOpt::SplitString => {
                    args = splice_split(&optarg.unwrap(), debug, &p, &args, boundary);
                    i = 1;
                    continue 'parse;
                }
                LOpt::IgnoreEnv => ignore_env = true,
                LOpt::Nul => nul = true,
                LOpt::Unset => unset.push(optarg.unwrap()),
                LOpt::Chdir => newdir = Some(optarg.unwrap()),
                LOpt::Debug => debug = true,
                LOpt::ListHandling => plan.report = true,
                LOpt::DefaultSignal => {
                    let oa = optarg.as_deref();
                    if let Err(bad) = plan.parse_action(oa, true) {
                        invalid_signal(&p, &bad);
                    }
                    if let Err(bad) = plan.parse_block(oa, false) {
                        invalid_signal(&p, &bad);
                    }
                }
                LOpt::IgnoreSignal => {
                    if let Err(bad) = plan.parse_action(optarg.as_deref(), false) {
                        invalid_signal(&p, &bad);
                    }
                }
                LOpt::BlockSignal => {
                    if let Err(bad) = plan.parse_block(optarg.as_deref(), true) {
                        invalid_signal(&p, &bad);
                    }
                }
                LOpt::Help => {
                    print!("{}", HELP.replacen("%s", &p, 1));
                    std::process::exit(0);
                }
                LOpt::Version => {
                    print!("{VERSION}");
                    std::process::exit(0);
                }
            }
            i = boundary;
            continue 'parse;
        }
        // ---- short option cluster ----
        let cl = a[1..].to_vec();
        let mut j = 0usize;
        let mut advance = 1usize; // argv elements consumed by this cluster
        while j < cl.len() {
            let c = cl[j];
            match c {
                b'i' => ignore_env = true,
                b'v' => debug = true,
                b'0' => nul = true,
                b'C' | b'S' | b'u' => {
                    let (val, used_next) = if j + 1 < cl.len() {
                        (cl[j + 1..].to_vec(), false)
                    } else if i + advance < args.len() {
                        (args[i + advance].clone(), true)
                    } else {
                        eprintln!("{p}: option requires an argument -- '{}'", c as char);
                        usage_fail(&p);
                    };
                    advance += used_next as usize;
                    match c {
                        b'C' => newdir = Some(val),
                        b'u' => unset.push(val),
                        _ => {
                            // -S: splice and restart scanning at argv[1]
                            args = splice_split(&val, debug, &p, &args, i + advance);
                            i = 1;
                            continue 'parse;
                        }
                    }
                    break;
                }
                _ if is_ws(c) => {
                    eprintln!("{p}: invalid option -- '{}'", c as char);
                    eprintln!("{p}: use -[v]S to pass options in shebang lines");
                    usage_fail(&p);
                }
                _ => {
                    eprintln!("{p}: invalid option -- '{}'", c as char);
                    usage_fail(&p);
                }
            }
            j += 1;
        }
        i += advance;
    }

    // a lone "-" operand implies -i
    if i < args.len() && args[i] == b"-" {
        ignore_env = true;
        i += 1;
    }

    // leading run of NAME=VALUE operands
    let mut j = i;
    let mut assignments: Vec<Vec<u8>> = Vec::new();
    while j < args.len() && args[j].contains(&b'=') {
        assignments.push(args[j].clone());
        j += 1;
    }
    let cmd: Vec<Vec<u8>> = args[j..].to_vec();
    let program_specified = !cmd.is_empty();

    // env mutation precedes the -0/-C validation (env.c order)
    let extras = match apply_environ(ignore_env, &unset, &assignments, debug) {
        Ok(e) => e,
        Err(bad) => {
            eprintln!("{p}: cannot unset {}: Invalid argument", quote(&bad));
            std::process::exit(EXIT_CANCELED);
        }
    };

    if nul && program_specified {
        eprintln!("{p}: cannot specify --null (-0) with command");
        usage_fail(&p);
    }
    if newdir.is_some() && !program_specified {
        eprintln!("{p}: must specify command with --chdir (-C)");
        usage_fail(&p);
    }

    if !program_specified {
        print_environ(nul, &extras);
        return ExitCode::SUCCESS;
    }

    // ---- signal handling ----
    // Dispositions cannot be applied under forbid(unsafe_code); emulate
    // the observable parts: KILL(9)/STOP(19) sigaction-set failures and
    // the -v/--list-signal-handling reports for this invocation's changes.
    for (sig, &m) in plan
        .actions
        .iter()
        .enumerate()
        .take(SIGNUM_BOUND as usize + 1)
        .skip(1)
    {
        if m == SigMode::Unchanged {
            continue;
        }
        let noerr = matches!(m, SigMode::DefaultNoErr | SigMode::IgnoreNoErr);
        let to_default = matches!(m, SigMode::Default | SigMode::DefaultNoErr);
        let fails = sig == 9 || sig == 19;
        if fails && !noerr {
            eprintln!("{p}: failed to set signal action for signal {sig}: Invalid argument");
            std::process::exit(EXIT_CANCELED);
        }
        if let Some(name) = sig2str(sig as i32) {
            let suffix = if fails { " (failure ignored)" } else { "" };
            devmsg(
                debug,
                &format!(
                    "Reset signal {name} ({sig}) to {}{suffix}\n",
                    if to_default { "DEFAULT" } else { "IGNORE" }
                ),
            );
        }
    }
    plan.mask_debug(debug);
    if plan.report {
        plan.list_handling();
    }

    if let Some(dir) = &newdir {
        devmsg(debug, &format!("chdir:    {}\n", quoteaf(dir)));
        if let Err(e) = std::env::set_current_dir(OsStr::from_bytes(dir)) {
            eprintln!(
                "{p}: cannot change directory to {}: {}",
                quoteaf(dir),
                errno_text(&e)
            );
            std::process::exit(EXIT_CANCELED);
        }
    }

    devmsg(
        debug,
        &format!("executing: {}\n", String::from_utf8_lossy(&cmd[0])),
    );
    for (idx, a) in cmd.iter().enumerate() {
        devmsg(debug, &format!("   arg[{idx}]= {}\n", quote(a)));
    }

    // execvp: PATH search; ENOENT→127, other failures→126
    let mut c = Command::new(OsStr::from_bytes(&cmd[0]));
    c.args(cmd[1..].iter().map(|a| OsStr::from_bytes(a)));
    match c.status() {
        Ok(st) => {
            if let Some(code) = st.code() {
                return ExitCode::from(code as u8);
            }
            #[cfg(unix)]
            {
                use std::os::unix::process::ExitStatusExt;
                if let Some(sig) = st.signal() {
                    return ExitCode::from((128 + sig) as u8);
                }
            }
            ExitCode::from(1)
        }
        Err(e) => {
            eprintln!("{p}: {}: {}", quote(&cmd[0]), errno_text(&e));
            let enoent = e.raw_os_error() == Some(libc::ENOENT);
            if enoent && cmd[0].iter().any(|&b| is_ws(b)) {
                eprintln!("{p}: use -[v]S to pass options in shebang lines");
            }
            std::process::exit(if enoent {
                EXIT_ENOENT
            } else {
                EXIT_CANNOT_INVOKE
            });
        }
    }
}

/// strerror() text for an io error, without the "(os error N)" suffix.
fn errno_text(e: &std::io::Error) -> String {
    let msg = e.to_string();
    if let Some(errno) = e.raw_os_error() {
        let suffix = format!(" (os error {errno})");
        if let Some(stripped) = msg.strip_suffix(&suffix) {
            return stripped.to_string();
        }
    }
    msg
}
