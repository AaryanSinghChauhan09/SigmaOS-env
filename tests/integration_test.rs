// SPDX-License-Identifier: GPL-3.0-or-later
use pretty_assertions::assert_eq;
use sigmaos_env::*;

#[test]
fn sig2str_covers_named_and_rt_signals() {
    assert_eq!(sig2str(1).as_deref(), Some("HUP"));
    assert_eq!(sig2str(13).as_deref(), Some("PIPE"));
    assert_eq!(sig2str(29).as_deref(), Some("POLL")); // first table match
    assert_eq!(sig2str(17).as_deref(), Some("CHLD"));
    assert_eq!(sig2str(6).as_deref(), Some("ABRT"));
    assert_eq!(sig2str(34).as_deref(), Some("RTMIN"));
    assert_eq!(sig2str(39).as_deref(), Some("RTMIN+5"));
    assert_eq!(sig2str(61).as_deref(), Some("RTMAX-3"));
    assert_eq!(sig2str(64).as_deref(), Some("RTMAX"));
    assert_eq!(sig2str(32), None);
    assert_eq!(sig2str(0).as_deref(), Some("EXIT"));
}

#[test]
fn operand2sig_names_numbers_and_aliases() {
    assert_eq!(operand2sig(b"PIPE"), Some(13));
    assert_eq!(operand2sig(b"sigterm"), Some(15));
    assert_eq!(operand2sig(b"SIGRTMIN"), Some(34));
    assert_eq!(operand2sig(b"RTMAX-3"), Some(61));
    assert_eq!(operand2sig(b"13"), Some(13));
    assert_eq!(operand2sig(b"IOT"), Some(6)); // alias of ABRT
    assert_eq!(operand2sig(b"EXIT"), None); // signal 0 rejected
    assert_eq!(operand2sig(b"0"), None);
    assert_eq!(operand2sig(b"BOGUS"), None);
    assert_eq!(operand2sig(b"65"), None);
}

#[test]
fn build_argv_splits_like_env_s() {
    // leading/trailing separators produce no empty args
    assert_eq!(
        build_argv(b"  a  b  ", false).unwrap(),
        vec![b"a".to_vec(), b"b".to_vec()]
    );
    // quotes are transparent, empty quotes still delimit an arg
    assert_eq!(
        build_argv(b"a '' b", false).unwrap(),
        vec![b"a".to_vec(), b"".to_vec(), b"b".to_vec()]
    );
    assert_eq!(build_argv(b"''a", false).unwrap(), vec![b"a".to_vec()]);
    assert_eq!(build_argv(b"''", false).unwrap(), vec![b"".to_vec()]);
    assert_eq!(build_argv(b"  ", false).unwrap(), Vec::<Vec<u8>>::new());
    // '#' terminates only at arg start
    assert_eq!(build_argv(b"a#b", false).unwrap(), vec![b"a#b".to_vec()]);
    assert_eq!(build_argv(b"#x", false).unwrap(), Vec::<Vec<u8>>::new());
    // escapes
    assert_eq!(build_argv(b"a\\tb", false).unwrap(), vec![b"a\tb".to_vec()]);
    assert_eq!(
        build_argv(b"a\\_b", false).unwrap(),
        vec![b"a".to_vec(), b"b".to_vec()]
    );
    assert_eq!(build_argv(b"a\\cb", false).unwrap(), vec![b"a".to_vec()]);
    assert_eq!(build_argv(b"\\c", false).unwrap(), Vec::<Vec<u8>>::new());
    assert!(build_argv(b"\\q", false).is_err());
    assert!(build_argv(b"abc\\", false).is_err());
    assert!(build_argv(b"'abc", false).is_err());
    assert!(build_argv(b"\"a\\c\"", false).is_err());
    // ${VAR} expansion
    std::env::set_var("SIGMAOS_ENV_TEST_VAR", "VAL");
    assert_eq!(
        build_argv(b"x${SIGMAOS_ENV_TEST_VAR}y", false).unwrap(),
        vec![b"xVALy".to_vec()]
    );
    assert!(build_argv(b"${1BAD}", false).is_err());
    assert!(build_argv(b"$X", false).is_err());
}

#[test]
fn signal_plan_parses_actions() {
    let mut plan = SignalPlan::new();
    plan.parse_action(Some(b"PIPE,INT"), false).unwrap();
    assert_eq!(plan.actions[13], SigMode::Ignore);
    assert_eq!(plan.actions[2], SigMode::Ignore);
    assert_eq!(plan.actions[15], SigMode::Unchanged);

    plan.parse_action(None, true).unwrap();
    assert_eq!(plan.actions[1], SigMode::DefaultNoErr);
    assert_eq!(plan.actions[34], SigMode::DefaultNoErr);
    assert!(plan.parse_action(Some(b"BOGUS"), false).is_err());
    assert!(plan.parse_action(Some(b"EXIT"), false).is_err());
}

#[test]
fn signal_plan_parses_block_mask() {
    let mut plan = SignalPlan::new();
    plan.parse_block(Some(b"PIPE"), true).unwrap();
    assert!(plan.block[13]);
    assert!(!plan.unblock[13]);
    assert!(plan.mask_changed);
    plan.parse_block(Some(b"INT"), false).unwrap();
    assert!(plan.unblock[2]);
    assert!(!plan.block[2]);
    // first optarg clears the sets
    let mut plan2 = SignalPlan::new();
    plan2.parse_block(None, true).unwrap();
    assert!(plan2.block[13]);
    plan2.parse_block(Some(b"INT"), true).unwrap();
    assert!(plan2.block[13]); // cleared only on FIRST optarg
    assert!(plan2.block[2]);
}
