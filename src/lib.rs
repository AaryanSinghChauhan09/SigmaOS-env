//! env — print or modify the process environment, optionally run a command.
#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::env;

/// Print environment as NAME=VALUE lines in environ order (GNU-compatible).
pub fn print_env() {
    for (k, v) in env::vars() {
        println!("{k}={v}");
    }
}

/// Apply NAME=VALUE modifications to the environment map.
pub fn apply_mods(env_map: &mut HashMap<String, String>, mods: &[String]) -> bool {
    for m in mods {
        if let Some(eq) = m.find('=') {
            let k = &m[..eq];
            if k.is_empty() {
                continue;
            }
            env_map.insert(k.to_string(), m[eq + 1..].to_string());
        }
    }
    true
}
