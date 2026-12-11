use pretty_assertions::assert_eq;
use sigmaos_env::apply_mods;
use std::collections::HashMap;

#[test]
fn apply_mods_sets_and_overwrites() {
    let mut m = HashMap::new();
    apply_mods(
        &mut m,
        &["A=1".to_string(), "A=2".to_string(), "B=x".to_string()],
    );
    assert_eq!(m.get("A").unwrap(), "2");
    assert_eq!(m.get("B").unwrap(), "x");
}
