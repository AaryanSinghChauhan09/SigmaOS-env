# SigmaOS-env

`SigmaOS-env` is a byte-faithful Rust port of the `env(1)` command from
GNU coreutils 9.4: it runs a program in a modified environment, prints
the resulting environment, and supports the full shebang-line
(`-S`) and signal-handling option surface.

## What it does

`env [OPTION]... [-] [NAME=VALUE]... [COMMAND [ARG]...]`

Supported surface:

- **Environment mutation** — `-i`/`--ignore-environment`,
  `-u`/`--unset=NAME` (with `cannot unset` EINVAL diagnostics),
  `NAME=VALUE` operands applied via `setenv`/`putenv` in env.c order;
  a lone `-` implies `-i`; raw `environ` iteration for `--null`/plain
  printing preserves GNU ordering including `putenv("=x")` entries.
- **`-S`/`--split-string`** — faithful `build_argv` port: single/double
  quote toggling, backslash escapes (`\_`, `\c`, `\n`, `\t`, `\v`,
  `\f`, `\r`, `\\`, `\"`, `\#`, `\$`, `\'`), `${VARNAME}` expansion,
  `#` argument-start termination, empty-argument semantics, and argv
  splicing with getopt rescan (`optind=0`). `-v` prints the
  `split -S:` / `into:` / `&` trace.
- **Signal options** — `--default-signal[=SIG]`,
  `--ignore-signal[=SIG]`, `--block-signal[=SIG]`,
  `--list-signal-handling`: `operand2sig` names/aliases/numbers,
  comma lists, `RTMIN±n`/`RTMAX±n`, empty-arg no-ops, `DEFAULT_NOERR`/
  `IGNORE_NOERR` variants, SIGKILL/SIGSTOP sigaction-failure
  diagnostics, and the `-v` reset/mask traces.
- **CLI** — getopt_long(`+C:iS:u:v0` + whitespace pseudo-options)
  emulation: `+` no-permutation mode, short clusters, unique-prefix
  long matching, ambiguity/unrecognized/missing-arg/
  doesn't-allow-argument diagnostics, GNU 9.4 `--help`/`--version`
  text, argv[0]-verbatim diagnostics, exit statuses 125/126/127,
  execvp ENOENT + whitespace shebang hint.
- **Quoting** — gnulib `locale_quoting_style` and
  `shell_escape_always_quoting_style` ports: UTF-8 codeset detection
  (`setlocale`/`nl_langinfo`), named escapes, octal `\%03o`,
  `'…'`/`"…"`/`$'…'` shell forms.

## Known limitation

`#![forbid(unsafe_code)]` prevents real `sigaction`/`sigprocmask`
calls, so signal dispositions and the process mask are parsed,
validated, and reported (including `-v` traces and the
KILL/STOP failure diagnostics) but are not applied to the executed
command; `--list-signal-handling` reports only changes requested by
this invocation. Child processes are spawned and waited on rather
than `exec`'d (same trade-off as SigmaOS-nohup).

## Build & test

```sh
cargo build
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

## Fidelity

Differential contract: stdout/stderr bytes and exit codes are
byte-identical to GNU `env` 9.4. Verified across ~290 directed cases
(option matrix, `-S` torture strings, signal names/aliases/RT forms,
locales, debug traces) plus ~8500 randomized `-S` and option fuzz
cases.

## License

GPL-3.0-or-later — see [LICENSE](../LICENSE).
