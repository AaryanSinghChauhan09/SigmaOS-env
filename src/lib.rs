// SPDX-License-Identifier: GPL-3.0-or-later
//! Faithful port of GNU coreutils `env` (src/env.c + gnulib
//! operand2sig.c/sig2str.c): -S/--split-string shebang parsing with
//! quote/escape/${VAR} expansion, environment mutation, signal-option
//! parsing, and GNU diagnostics.
//!
//! Limitation (shared with SigmaOS-nohup): `#![forbid(unsafe_code)]`
//! prevents sigaction/sigprocmask, so --default-signal/--ignore-signal/
//! --block-signal are fully parsed and validated (including -v debug
//! output) but the dispositions are not actually applied to the
//! executed command, and --list-signal-handling only reports
//! dispositions set by this invocation.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;

pub const EXIT_CANCELED: i32 = 125;
pub const EXIT_ENOENT: i32 = 127;
pub const EXIT_CANNOT_INVOKE: i32 = 126;

pub const C_ISSPACE: &[u8] = b" \t\n\x0b\x0c\r";

// ---------- quoting (gnulib quotearg styles used by env.c) ----------

/// Decode one UTF-8 sequence at s[0]; returns (char, len) for valid
/// scalar values (rejects overlongs, surrogates, >U+10FFFF, 5-6 byte
/// forms — matching glibc mbrtowc in a UTF-8 locale).
fn utf8_decode(s: &[u8]) -> Option<(char, usize)> {
    if s.is_empty() {
        return None;
    }
    let b0 = s[0];
    let (len, min, mut cp) = if b0 < 0x80 {
        return Some((b0 as char, 1));
    } else if (0xc2..=0xdf).contains(&b0) {
        (2, 0x80, (b0 & 0x1f) as u32)
    } else if (0xe0..=0xef).contains(&b0) {
        (3, 0x800, (b0 & 0x0f) as u32)
    } else if (0xf0..=0xf4).contains(&b0) {
        (4, 0x10000, (b0 & 0x07) as u32)
    } else {
        return None;
    };
    if s.len() < len {
        return None;
    }
    for &b in &s[1..len] {
        if b & 0xc0 != 0x80 {
            return None;
        }
        cp = (cp << 6) | (b & 0x3f) as u32;
    }
    if cp < min || (0xd800..=0xdfff).contains(&cp) || cp > 0x10ffff {
        return None;
    }
    char::from_u32(cp).map(|c| (c, len))
}

/// locale_quoting_style via quote(): ‘x’ in UTF-8 locales, 'x' otherwise.
/// Escapes: \a \b \t \n \v \f \r \\, printable ASCII and valid
/// printable UTF-8 literal, everything else octal \%03o per byte.
pub fn quote(s: &[u8]) -> String {
    let utf8 = utf8_locale();
    let (l, r) = if utf8 {
        ('\u{2018}', '\u{2019}')
    } else {
        ('\'', '\'')
    };
    let mut out = String::new();
    out.push(l);
    let mut i = 0usize;
    while i < s.len() {
        let b = s[i];
        match b {
            0x07 => out.push_str("\\a"),
            0x08 => out.push_str("\\b"),
            b'\t' => out.push_str("\\t"),
            b'\n' => out.push_str("\\n"),
            0x0b => out.push_str("\\v"),
            0x0c => out.push_str("\\f"),
            b'\r' => out.push_str("\\r"),
            b'\\' => out.push_str("\\\\"),
            0x20..=0x7e => out.push(b as char),
            _ => {
                if utf8 {
                    if let Some((ch, len)) = utf8_decode(&s[i..]) {
                        if len > 1 && !ch.is_control() {
                            out.push(ch);
                            i += len;
                            continue;
                        }
                    }
                }
                out.push_str(&format!("\\{:03o}", b));
            }
        }
        i += 1;
    }
    out.push(r);
    out
}

/// shell_escape_always_quoting_style via quoteaf(): used for --chdir
/// diagnostics. '…' quoting normally, "…" when the string contains '
/// but no " $ ` \ !, and $'…' ANSI-C segments for control bytes.
pub fn quoteaf(s: &[u8]) -> String {
    let utf8 = utf8_locale();
    let printable = |b: u8| (0x20..=0x7e).contains(&b);
    // does the string need ANSI-C $'…' segments?
    let mut needs_ansi = false;
    let mut i = 0usize;
    while i < s.len() {
        let b = s[i];
        if printable(b) && b != b'\'' {
            i += 1;
            continue;
        }
        if utf8 && b >= 0x80 {
            if let Some((ch, len)) = utf8_decode(&s[i..]) {
                if len > 1 && !ch.is_control() {
                    i += len;
                    continue;
                }
            }
        }
        if b == b'\'' {
            i += 1;
            continue; // ' is handled by quote choice, not ANSI
        }
        needs_ansi = true;
        break;
    }
    if !needs_ansi {
        let has_squote = s.contains(&b'\'');
        let has_dq_special = s
            .iter()
            .any(|&b| matches!(b, b'"' | b'$' | b'`' | b'\\' | b'!'));
        if has_squote && !has_dq_special {
            // "…" form: only '"', '$', '`', '\\', '!' need escaping inside
            let mut out = String::from("\"");
            for &b in s {
                match b {
                    b'"' | b'$' | b'`' | b'\\' | b'!' => {
                        out.push('\\');
                        out.push(b as char);
                    }
                    _ => out.push(b as char),
                }
            }
            out.push('"');
            return out;
        }
        let mut out = String::from("'");
        for &b in s {
            if b == b'\'' {
                out.push_str("'\\''");
            } else {
                out.push(b as char);
            }
        }
        out.push('\'');
        return out;
    }
    // mixed '…' / $'…' segments
    let ansi_escape = |out: &mut String, b: u8| match b {
        0x07 => out.push_str("\\a"),
        0x08 => out.push_str("\\b"),
        b'\t' => out.push_str("\\t"),
        b'\n' => out.push_str("\\n"),
        0x0b => out.push_str("\\v"),
        0x0c => out.push_str("\\f"),
        b'\r' => out.push_str("\\r"),
        b'\\' => out.push_str("\\\\"),
        b'\'' => out.push_str("\\'"),
        _ => out.push_str(&format!("\\{:03o}", b)),
    };
    let mut out = String::new();
    let mut i = 0usize;
    while i < s.len() {
        let b = s[i];
        // simple printable run (incl. valid UTF-8, excluding ' " \ $ ` !
        // which are safe inside '…' except ')
        let simple = printable(b)
            || b == b'\''
            || (utf8 && {
                b >= 0x80
                    && utf8_decode(&s[i..])
                        .map(|(ch, _)| !ch.is_control())
                        .unwrap_or(false)
            });
        if simple {
            // find run end
            let start = i;
            while i < s.len() {
                let b2 = s[i];
                let ok = printable(b2)
                    || b2 == b'\''
                    || (utf8
                        && b2 >= 0x80
                        && utf8_decode(&s[i..])
                            .map(|(ch, _)| !ch.is_control())
                            .unwrap_or(false));
                if !ok {
                    break;
                }
                if utf8 && b2 >= 0x80 {
                    i += utf8_decode(&s[i..]).map(|(_, l)| l).unwrap_or(1);
                } else {
                    i += 1;
                }
            }
            let _ = start;
            out.push('\'');
            for &b2 in &s[start..i] {
                if b2 == b'\'' {
                    out.push_str("'\\''");
                } else {
                    out.push(b2 as char);
                }
            }
            out.push('\'');
        } else {
            // ANSI-C $'…' run: consecutive non-simple bytes
            out.push_str("$'");
            while i < s.len() {
                let b2 = s[i];
                let ok = printable(b2)
                    || b2 == b'\''
                    || (utf8
                        && b2 >= 0x80
                        && utf8_decode(&s[i..])
                            .map(|(ch, _)| !ch.is_control())
                            .unwrap_or(false));
                if ok {
                    break;
                }
                ansi_escape(&mut out, b2);
                i += 1;
            }
            out.push('\'');
        }
    }
    out
}

/// Call once at startup, like `setlocale (LC_ALL, "")` in main().
pub fn init_locale() {
    // SAFETY: setlocale with "" reads the environment; always safe.
    unsafe {
        libc::setlocale(libc::LC_ALL, c"".as_ptr());
    }
}

/// locale_quoting_style quote chars: ‘’ in UTF-8 locales, '…' otherwise.
/// gnulib keys this off the locale codeset (nl_langinfo CODESET).
fn utf8_locale() -> bool {
    use std::sync::OnceLock;
    static UTF8: OnceLock<bool> = OnceLock::new();
    *UTF8.get_or_init(|| {
        // SAFETY: nl_langinfo returns a static string; CODESET is always
        // valid after setlocale.
        let cs = unsafe { std::ffi::CStr::from_ptr(libc::nl_langinfo(libc::CODESET)) };
        cs.to_bytes() == b"UTF-8" || cs.to_bytes() == b"UTF8"
    })
}

// ---------- devmsg (-v/--debug) ----------

pub fn devmsg(debug: bool, msg: &str) {
    if debug {
        eprint!("{msg}");
    }
}

// ---------- signal name tables (gnulib sig2str.c, Linux subset) ----------

/// (name, number) in numname_table order — first match wins for sig2str.
const NUMNAME: &[(&str, i32)] = &[
    ("HUP", 1),
    ("INT", 2),
    ("QUIT", 3),
    ("ILL", 4),
    ("TRAP", 5),
    ("ABRT", 6),
    ("FPE", 8),
    ("KILL", 9),
    ("SEGV", 11),
    ("BUS", 7),
    ("PIPE", 13),
    ("ALRM", 14),
    ("TERM", 15),
    ("USR1", 10),
    ("USR2", 12),
    ("CHLD", 17),
    ("URG", 23),
    ("STOP", 19),
    ("TSTP", 20),
    ("CONT", 18),
    ("TTIN", 21),
    ("TTOU", 22),
    // XSI
    ("SYS", 31),
    ("POLL", 29),
    ("VTALRM", 26),
    ("PROF", 27),
    ("XCPU", 24),
    ("XFSZ", 25),
    // Unix V7 / USG / SysV / GNU-Linux aliases defined on Linux
    ("IOT", 6),
    ("CLD", 17),
    ("PWR", 30),
    ("WINCH", 28),
    ("IO", 29),
    ("STKFLT", 16),
    ("EXIT", 0),
];

pub const SIGNUM_BOUND: i32 = 64; // NSIG - 1
pub const SIGRTMIN: i32 = 34;
pub const SIGRTMAX: i32 = 64;

/// sig2str(): signal number → name, or None.
pub fn sig2str(signum: i32) -> Option<String> {
    for &(name, num) in NUMNAME {
        if num == signum {
            return Some(name.to_string());
        }
    }
    if (SIGRTMIN..=SIGRTMAX).contains(&signum) {
        let base = if signum <= SIGRTMIN + (SIGRTMAX - SIGRTMIN) / 2 {
            SIGRTMIN
        } else {
            SIGRTMAX
        };
        let delta = signum - base;
        if delta == 0 {
            return Some(if base == SIGRTMIN { "RTMIN" } else { "RTMAX" }.to_string());
        }
        return Some(format!(
            "{}{}",
            if base == SIGRTMIN { "RTMIN" } else { "RTMAX" },
            if delta > 0 {
                format!("+{delta}")
            } else {
                format!("{delta}")
            }
        ));
    }
    None
}

/// str2signum(): name (already uppercased) → number, or None.
fn str2signum(signame: &[u8]) -> Option<i32> {
    if !signame.is_empty() && signame[0].is_ascii_digit() {
        // strtol: whole string must be a valid long, <= SIGNUM_BOUND
        let s = std::str::from_utf8(signame).ok()?;
        let n: i64 = s.parse().ok()?;
        if n <= SIGNUM_BOUND as i64 {
            return Some(n as i32);
        }
        return None;
    }
    for &(name, num) in NUMNAME {
        if name.as_bytes() == signame {
            return Some(num);
        }
    }
    // RTMIN+n / RTMAX-n forms
    for (prefix, base, lo, hi) in [
        ("RTMIN", SIGRTMIN, 0, SIGRTMAX - SIGRTMIN),
        ("RTMAX", SIGRTMAX, SIGRTMIN - SIGRTMAX, 0),
    ] {
        if signame.starts_with(prefix.as_bytes()) {
            let rest = &signame[prefix.len()..];
            // bare "RTMIN"/"RTMAX" means delta 0; otherwise strtol parses
            // an optionally-signed decimal offset.
            let n: i64 = if rest.is_empty() {
                0
            } else if let Ok(s) = std::str::from_utf8(rest) {
                match s.parse() {
                    Ok(n) => n,
                    Err(_) => continue,
                }
            } else {
                continue;
            };
            if i64::from(lo) <= n && n <= i64::from(hi) {
                return Some(base + n as i32);
            }
        }
    }
    None
}

/// operand2sig(): operand → signal number; Err(operand) means the caller
/// must emit "‘operand’: invalid signal" and fail.
pub fn operand2sig(operand: &[u8]) -> Option<i32> {
    let signum = if !operand.is_empty() && operand[0].is_ascii_digit() {
        // strtol path: whole string, int-range, errno-free
        let s = match std::str::from_utf8(operand) {
            Ok(s) => s,
            Err(_) => return None,
        };
        match s.parse::<i64>() {
            Ok(l) if l == l as i32 as i64 => {
                let mut signum = l as i32;
                signum &= if signum >= 0xFF { 0xFF } else { 0x7F };
                signum
            }
            _ => -1,
        }
    } else {
        // uppercase ASCII a-z, optional SIG prefix
        let up: Vec<u8> = operand
            .iter()
            .map(|&c| {
                if c.is_ascii_lowercase() {
                    c - b'a' + b'A'
                } else {
                    c
                }
            })
            .collect();
        let mut n = str2signum(&up);
        if n.is_none() && up.len() > 3 && &up[..3] == b"SIG" {
            n = str2signum(&up[3..]);
        }
        n.unwrap_or(-1)
    };
    match sig2str(signum) {
        Some(_) if signum > 0 => Some(signum),
        _ => None,
    }
}

// ---------- -S/--split-string (build_argv in env.c) ----------

/// Errors from build_argv, already formatted for `env: MSG`.
#[derive(Debug)]
pub struct SplitError(pub String);

fn getenv_bytes(name: &[u8]) -> Option<Vec<u8>> {
    let os = OsStr::from_bytes(name);
    std::env::var_os(os).map(|v| v.as_bytes().to_vec())
}

/// build_argv(): split `s` into arguments like env.c's shebang parser.
/// Returns the arg list WITHOUT argv[0].
///
/// Model note: env.c's splitbuf treats the first check_start_new_arg
/// boundary as orphaned padding (the leading NUL is never referenced by
/// any argv slot), so a `started` flag replaces it: the first boundary
/// only opens an argument; later boundaries close the previous one.
pub fn build_argv(s: &[u8], dev_debug: bool) -> Result<Vec<Vec<u8>>, SplitError> {
    let mut out: Vec<Vec<u8>> = Vec::new();
    let mut cur: Vec<u8> = Vec::new();
    let mut started = false; // an argument slot has been opened
    let mut dq = false;
    let mut sq = false;
    let mut sep = true; // most recent char was a separator
    let mut i = 0usize;
    let mut eos = false;

    macro_rules! check_start {
        () => {
            if sep {
                if started {
                    out.push(std::mem::take(&mut cur));
                } else {
                    started = true;
                }
                sep = false;
            }
        };
    }

    while i < s.len() && !eos {
        let c = s[i];
        match c {
            b'\'' => {
                if dq {
                    check_start!();
                    cur.push(c);
                } else {
                    sq = !sq;
                    check_start!();
                }
                i += 1;
            }
            b'"' => {
                if sq {
                    check_start!();
                    cur.push(c);
                } else {
                    dq = !dq;
                    check_start!();
                }
                i += 1;
            }
            b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r' => {
                if sq || dq {
                    check_start!();
                    cur.push(c);
                } else {
                    sep = true;
                    while i < s.len() && C_ISSPACE.contains(&s[i]) {
                        i += 1;
                    }
                    continue;
                }
                i += 1;
            }
            b'#' => {
                if sep {
                    eos = true; // '#' as first char of an arg terminates
                } else {
                    check_start!();
                    cur.push(c);
                    i += 1;
                }
            }
            b'\\' => {
                // Inside single quotes a backslash is literal unless the
                // next char is '\\' or '\'' (str[1] == '\0' at EOS counts
                // as "other", i.e. literal).
                if sq && (i + 1 >= s.len() || (s[i + 1] != b'\\' && s[i + 1] != b'\'')) {
                    check_start!();
                    cur.push(c);
                    i += 1;
                    continue;
                }
                if i + 1 >= s.len() {
                    return Err(SplitError(
                        "invalid backslash at end of string in -S".to_string(),
                    ));
                }
                let nc = s[i + 1];
                let mapped: Option<u8> = match nc {
                    b'"' | b'#' | b'$' | b'\'' | b'\\' => Some(nc),
                    b'_' => {
                        if !dq {
                            sep = true;
                            i += 2;
                            continue;
                        }
                        Some(b' ')
                    }
                    b'c' => {
                        if dq {
                            return Err(SplitError(
                                "'\\c' must not appear in double-quoted -S string".to_string(),
                            ));
                        }
                        break;
                    }
                    b'f' => Some(0x0c),
                    b'n' => Some(b'\n'),
                    b'r' => Some(b'\r'),
                    b't' => Some(b'\t'),
                    b'v' => Some(0x0b),
                    _ => {
                        return Err(SplitError(format!(
                            "invalid sequence '\\{}' in -S",
                            nc as char
                        )));
                    }
                };
                check_start!();
                cur.push(mapped.unwrap());
                i += 2;
            }
            b'$' => {
                if sq {
                    check_start!();
                    cur.push(c);
                    i += 1;
                    continue;
                }
                // ${VARNAME} expansion
                let rest = &s[i..];
                let err = |rest: &[u8]| {
                    SplitError(format!(
                        "only ${{VARNAME}} expansion is supported, error at: {}",
                        String::from_utf8_lossy(rest)
                    ))
                };
                if rest.len() < 3 || rest[1] != b'{' {
                    return Err(err(rest));
                }
                let mut j = i + 2;
                if !(s[j].is_ascii_alphabetic() || s[j] == b'_') {
                    return Err(err(rest));
                }
                j += 1;
                while j < s.len() && (s[j].is_ascii_alphanumeric() || s[j] == b'_') {
                    j += 1;
                }
                if j >= s.len() || s[j] != b'}' {
                    return Err(err(rest));
                }
                let name = &s[i + 2..j];
                match getenv_bytes(name) {
                    Some(v) => {
                        check_start!();
                        if dev_debug {
                            eprintln!(
                                "expanding ${{{}}} into {}",
                                String::from_utf8_lossy(name),
                                quote(&v)
                            );
                        }
                        cur.extend_from_slice(&v);
                    }
                    None => {
                        if dev_debug {
                            eprintln!(
                                "replacing ${{{}}} with null string",
                                String::from_utf8_lossy(name)
                            );
                        }
                    }
                }
                i = j + 1;
            }
            _ => {
                check_start!();
                cur.push(c);
                i += 1;
            }
        }
    }

    if dq || sq {
        return Err(SplitError("no terminating quote in -S string".to_string()));
    }
    if started {
        out.push(cur);
    }
    Ok(out)
}

// ---------- plan types ----------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SigMode {
    Unchanged,
    Default,
    DefaultNoErr,
    Ignore,
    IgnoreNoErr,
}

pub struct SignalPlan {
    /// signals[i] for i in 1..=64
    pub actions: [SigMode; 65],
    pub block: [bool; 65],
    pub unblock: [bool; 65],
    pub mask_changed: bool,
    pub report: bool,
}

impl Default for SignalPlan {
    fn default() -> Self {
        Self::new()
    }
}

impl SignalPlan {
    pub fn new() -> Self {
        SignalPlan {
            actions: [SigMode::Unchanged; 65],
            block: [false; 65],
            unblock: [false; 65],
            mask_changed: false,
            report: false,
        }
    }

    /// parse_signal_action_params(optarg, set_default)
    pub fn parse_action(
        &mut self,
        optarg: Option<&[u8]>,
        set_default: bool,
    ) -> Result<(), Vec<u8>> {
        match optarg {
            None => {
                for i in 1..=SIGNUM_BOUND {
                    if sig2str(i).is_some() {
                        self.actions[i as usize] = if set_default {
                            SigMode::DefaultNoErr
                        } else {
                            SigMode::IgnoreNoErr
                        };
                    }
                }
                Ok(())
            }
            Some(arg) => {
                for tok in arg.split(|&b| b == b',').filter(|t| !t.is_empty()) {
                    match operand2sig(tok) {
                        Some(n) => {
                            self.actions[n as usize] = if set_default {
                                SigMode::Default
                            } else {
                                SigMode::Ignore
                            };
                        }
                        None => return Err(tok.to_vec()),
                    }
                }
                Ok(())
            }
        }
    }

    /// parse_block_signal_params(optarg, block)
    pub fn parse_block(&mut self, optarg: Option<&[u8]>, block: bool) -> Result<(), Vec<u8>> {
        match optarg {
            None => {
                for i in 1..=SIGNUM_BOUND {
                    self.block[i as usize] = block;
                    self.unblock[i as usize] = !block;
                }
            }
            Some(arg) => {
                if !self.mask_changed {
                    self.block = [false; 65];
                    self.unblock = [false; 65];
                }
                for tok in arg.split(|&b| b == b',').filter(|t| !t.is_empty()) {
                    match operand2sig(tok) {
                        Some(n) => {
                            let n = n as usize;
                            if block {
                                self.block[n] = true;
                                self.unblock[n] = false;
                            } else {
                                self.unblock[n] = true;
                                self.block[n] = false;
                            }
                        }
                        None => return Err(tok.to_vec()),
                    }
                }
            }
        }
        self.mask_changed = true;
        Ok(())
    }

    /// reset_signal_handlers() devmsg output (dispositions not applied —
    /// see module docs).
    pub fn reset_debug(&self, debug: bool) {
        for (i, &m) in self
            .actions
            .iter()
            .enumerate()
            .take(SIGNUM_BOUND as usize + 1)
            .skip(1)
        {
            if m == SigMode::Unchanged {
                continue;
            }
            let to_default = matches!(m, SigMode::Default | SigMode::DefaultNoErr);
            if let Some(name) = sig2str(i as i32) {
                devmsg(
                    debug,
                    &format!(
                        "Reset signal {name} ({i}) to {}\n",
                        if to_default { "DEFAULT" } else { "IGNORE" }
                    ),
                );
            }
        }
    }

    /// set_signal_proc_mask() devmsg output.
    pub fn mask_debug(&self, debug: bool) {
        for (i, (&b, &u)) in self
            .block
            .iter()
            .zip(self.unblock.iter())
            .enumerate()
            .take(SIGNUM_BOUND as usize + 1)
            .skip(1)
        {
            let act = if b {
                Some("BLOCK")
            } else if u {
                Some("UNBLOCK")
            } else {
                None
            };
            if let (true, Some(act)) = (debug, act) {
                if let Some(name) = sig2str(i as i32) {
                    eprintln!("signal {name} ({i}) mask set to {act}");
                }
            }
        }
    }

    /// list_signal_handling(): dispositions changed by this invocation
    /// (IGNORE and BLOCK only, ascending signal number).
    pub fn list_handling(&self) {
        for (i, (&m, &blocked)) in self
            .actions
            .iter()
            .zip(self.block.iter())
            .enumerate()
            .take(SIGNUM_BOUND as usize + 1)
            .skip(1)
        {
            let ignored = matches!(m, SigMode::Ignore | SigMode::IgnoreNoErr);
            if !ignored && !blocked {
                continue;
            }
            if let Some(name) = sig2str(i as i32) {
                let blocked_s = if blocked { "BLOCK" } else { "" };
                let connect = if ignored && blocked { "," } else { "" };
                let ignored_s = if ignored { "IGNORE" } else { "" };
                eprintln!("{name:<10} ({i:2}): {blocked_s}{connect}{ignored_s}");
            }
        }
    }
}

// ---------- environment mutation ----------

/// Apply ignore-env/unset/NAME=VALUE to the real environ (like GNU's
/// unsetenv/putenv). Returns raw assignment operands that could not be
/// represented (e.g. "=x" with an empty name) for print-mode output.
pub fn apply_environ(
    ignore_env: bool,
    unset: &[Vec<u8>],
    assignments: &[Vec<u8>],
    debug: bool,
) -> Result<Vec<Vec<u8>>, Vec<u8>> {
    if ignore_env {
        devmsg(debug, "cleaning environ\n");
        let keys: Vec<OsString> = std::env::vars_os().map(|(k, _)| k).collect();
        for k in keys {
            std::env::remove_var(k);
        }
    } else {
        for u in unset {
            devmsg(
                debug,
                &format!("unset:    {}\n", String::from_utf8_lossy(u)),
            );
            // unsetenv fails with EINVAL on empty name or embedded '='
            if u.is_empty() || u.contains(&b'=') {
                return Err(u.clone());
            }
            std::env::remove_var(OsStr::from_bytes(u));
        }
    }
    let mut extras = Vec::new();
    for a in assignments {
        devmsg(
            debug,
            &format!("setenv:   {}\n", String::from_utf8_lossy(a)),
        );
        let eq = a.iter().position(|&b| b == b'=').unwrap();
        let (name, value) = (&a[..eq], &a[eq + 1..]);
        if name.is_empty() {
            // putenv("=x") appends a raw "=x" environ entry; setenv
            // rejects empty names, so call putenv directly. The string
            // must outlive the call — leak it (env exits soon anyway).
            let c = std::ffi::CString::new(a.clone()).unwrap();
            let ptr = c.into_raw();
            // SAFETY: ptr is a valid NUL-terminated string that is
            // intentionally leaked so putenv's reference stays valid.
            let rc = unsafe { libc::putenv(ptr) };
            if rc != 0 {
                extras.push(a.clone());
            }
        } else {
            std::env::set_var(OsStr::from_bytes(name), OsStr::from_bytes(value));
        }
    }
    Ok(extras)
}

// Iterate the process `environ` array directly — preserves exact GNU
// ordering (including raw putenv entries like "=x" that vars_os()
// would skip or reorder).
extern "C" {
    static environ: *const *const libc::c_char;
}

/// Print environ in GNU order: raw "K=V" entries (or NUL-separated).
pub fn print_environ(nul: bool, _extras: &[Vec<u8>]) {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    // SAFETY: environ is a valid NULL-terminated array of C strings for
    // the lifetime of the process.
    unsafe {
        let mut e = environ;
        while !e.is_null() && !(*e).is_null() {
            let bytes = std::ffi::CStr::from_ptr(*e).to_bytes();
            let _ = out.write_all(bytes);
            let _ = out.write_all(&[if nul { 0 } else { b'\n' }]);
            e = e.add(1);
        }
    }
    let _ = out.flush();
}
