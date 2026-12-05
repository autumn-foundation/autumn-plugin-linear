#![allow(clippy::expect_used, clippy::panic)]

use proptest::prelude::*;

use super::*;

// ------------------------------------------------------------ drift check

/// Removes `/* ... */` comments.
fn strip_block_comments(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("/*") {
        out.push_str(&rest[..at]);
        rest = rest[at..]
            .find("*/")
            .map_or("", |end| &rest[at + end + 2..]);
    }
    out.push_str(rest);
    out
}

/// Each `pub const NAME: T = V;` line, with no spaces.
fn constants(text: &str) -> std::collections::BTreeMap<String, String> {
    text.lines()
        .filter_map(|l| l.trim().strip_prefix("pub const "))
        .filter(|l| !l.contains("fn "))
        .filter_map(|l| {
            let (name, rest) = l.split_once(':')?;
            Some((
                name.trim().to_owned(),
                rest.chars().filter(|c| !c.is_whitespace()).collect(),
            ))
        })
        .collect()
}

/// The body of `pub fn name` (or `pub const fn name`) with no comments and
/// no white space. In the spec, the body starts at a line with only `{`.
fn body(text: &str, name: &str, spec: bool) -> String {
    let at = text
        .find(&format!("pub fn {name}("))
        .or_else(|| text.find(&format!("pub const fn {name}(")))
        .unwrap_or_else(|| panic!("no fn {name}"));
    let open = if spec { "\n{\n" } else { " {\n" };
    let start = at
        + text[at..]
            .find(open)
            .unwrap_or_else(|| panic!("no body for {name}"))
        + open.len();
    let mut depth = 1_i32;
    let mut end = text.len();
    for (i, c) in text[start..].char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    end = start + i;
                    break;
                }
            }
            _ => {}
        }
    }
    let mut text = strip_block_comments(&text[start..end]);
    // Spec-only parts: proof blocks, loop invariants and asserts.
    while let Some(p) = text.find("proof {") {
        let open = p + "proof ".len();
        let close = open + balanced_len(&text[open..]);
        text.replace_range(p..close, "");
    }
    while let Some(p) = text.find("invariant") {
        let end = p + text[p..].find("decreases").unwrap_or(0);
        let end = end + text[end..].find('{').unwrap_or(0);
        text.replace_range(p..end, "");
    }
    while let Some(p) = text.find("assert(") {
        let end = p + text[p..].find(");").map_or(0, |e| e + 2);
        text.replace_range(p..end, "");
    }
    let flat: String = text
        .lines()
        .map(|l| l.split("//").next().unwrap_or(""))
        .collect::<String>()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    // Verus wants `i = i + 1` and typed `let` lines; match arms end in `},`.
    flat.replace("},", "}")
        .replace(",)", ")")
        .replace(":u64=", "=")
        .replace(":u32=", "=")
        .replace("i=i+1;", "i+=1;")
}

/// The length of the balanced `{ ... }` block at the start of `text`.
fn balanced_len(text: &str) -> usize {
    let mut depth = 0_i32;
    for (i, c) in text.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
    }
    text.len()
}

#[test]
fn verus_bodies_match() {
    let spec = include_str!("../../verus/policy.rs");
    let code = include_str!("../policy.rs");
    for name in [
        "timestamp_fresh",
        "needs_refresh",
        "backoff_ms",
        "decide",
        "outcome_unknown",
        "claim",
        "complete",
        "release",
    ] {
        assert_eq!(body(spec, name, true), body(code, name, false), "{name}");
    }
    let spec_consts = constants(spec);
    let code_consts = constants(code);
    assert_eq!(spec_consts.len(), 6, "{spec_consts:?}");
    assert_eq!(spec_consts, code_consts);
}

#[test]
fn the_drift_check_sees_changes() {
    let code =
        "pub const A: u64 = 1;\npub fn f(x: u64) -> u64 {\n    x /* note */ + 1 // tail\n}\n";
    assert_eq!(body(code, "f", false), "x+1");
    assert_eq!(constants(code).get("A").map(String::as_str), Some("u64=1;"));
    assert_eq!(strip_block_comments("a/*b*/c/*d"), "ac");
    // Spec-only parts do not count; a code change does.
    let spec = "pub fn g(x: u64) -> (r: u64)\n    ensures r == x,\n{\n    proof { lemma(); }\n    assert(x == x);\n    let mut i: u32 = 0;\n    i = i + 1;\n    x\n}\n";
    let same = "pub fn g(x: u64) -> u64 {\n    let mut i = 0;\n    i += 1;\n    x\n}\n";
    let changed = "pub fn g(x: u64) -> u64 {\n    let mut i = 0;\n    i += 2;\n    x\n}\n";
    assert_eq!(body(spec, "g", true), body(same, "g", false));
    assert_ne!(body(spec, "g", true), body(changed, "g", false));
    let code = include_str!("../policy.rs");
    let spec = include_str!("../../verus/policy.rs");
    let mutated = code.replace("=> !idempotent,", "=> idempotent,");
    assert_ne!(
        body(&mutated, "outcome_unknown", false),
        body(spec, "outcome_unknown", true)
    );
}

#[test]
fn constants_match_the_plan() {
    // docs/planning.md: AC-08 (60 s window, 1–600 s), AC-35 (5 min margin),
    // AC-05 (0–10 retries), Linear's 1 s default wait.
    assert_eq!(DEFAULT_TOLERANCE_MS, 60 * 1000);
    assert_eq!(MAX_TOLERANCE_MS, 600 * 1000);
    assert_eq!(REFRESH_MARGIN_MS, 5 * 60 * 1000);
    assert_eq!(DEFAULT_LEASE_MS, 5 * 60 * 1000);
    assert_eq!(MAX_RETRIES, 10);
    assert_eq!(DEFAULT_RETRY_WAIT_MS, 1000);
}

// ------------------------------------------------------------ replay window

/// 2026-10-26 in ms. Small test times miss overflow and operator mistakes.
const NOW: u64 = 1_793_000_000_000;

#[test]
fn replay_window_edges() {
    assert!(timestamp_fresh(NOW, NOW, 0));
    assert!(timestamp_fresh(NOW, NOW - 60_000, 60_000));
    assert!(!timestamp_fresh(NOW, NOW - 60_001, 60_000));
    assert!(timestamp_fresh(NOW, NOW + 60_000, 60_000));
    assert!(!timestamp_fresh(NOW, NOW + 60_001, 60_000));
    assert!(!timestamp_fresh(NOW, 0, 60_000));
    assert!(!timestamp_fresh(NOW, u64::MAX, 60_000));
    assert!(!timestamp_fresh(0, u64::MAX, u64::MAX - 1));
    assert!(timestamp_fresh(0, u64::MAX, u64::MAX));
}

proptest! {
    #[test]
    fn fresh_matches_the_spec(now: u64, sent: u64, tol: u64) {
        let gap = (i128::from(now) - i128::from(sent)).abs();
        prop_assert_eq!(timestamp_fresh(now, sent, tol), gap <= i128::from(tol));
    }

    #[test]
    fn fresh_is_symmetric(a: u64, b: u64, tol: u64) {
        prop_assert_eq!(timestamp_fresh(a, b, tol), timestamp_fresh(b, a, tol));
    }

    #[test]
    fn a_wider_window_accepts_more(now: u64, sent: u64, t1: u64, extra: u64) {
        let t2 = t1.saturating_add(extra);
        if timestamp_fresh(now, sent, t1) {
            prop_assert!(timestamp_fresh(now, sent, t2));
        }
    }
}

// ------------------------------------------------------------------ refresh

#[test]
fn refresh_edges() {
    assert!(needs_refresh(NOW, NOW, 0));
    assert!(needs_refresh(NOW, NOW - 1, 0));
    assert!(!needs_refresh(NOW, NOW + 1, 0));
    assert!(needs_refresh(NOW, NOW + 299_999, REFRESH_MARGIN_MS));
    assert!(!needs_refresh(NOW, NOW + 300_000, REFRESH_MARGIN_MS));
    assert!(!needs_refresh(NOW, NOW + 86_399_000, REFRESH_MARGIN_MS));
    assert!(!needs_refresh(0, u64::MAX, u64::MAX));
}

proptest! {
    #[test]
    fn refresh_matches_the_spec(now: u64, exp: u64, margin: u64) {
        let want = exp <= now || i128::from(exp) - i128::from(now) < i128::from(margin);
        prop_assert_eq!(needs_refresh(now, exp, margin), want);
    }

    #[test]
    fn time_only_moves_toward_a_refresh(n1: u64, step: u64, exp: u64, margin: u64) {
        let n2 = n1.saturating_add(step);
        if needs_refresh(n1, exp, margin) {
            prop_assert!(needs_refresh(n2, exp, margin));
        }
    }
}

// -------------------------------------------------------------------- retry

const RULE: RetryRule = RetryRule {
    max_attempts: 3,
    initial_backoff_ms: 100,
    max_wait_ms: 1_000,
};

#[test]
fn backoff_doubles_and_caps() {
    assert_eq!(backoff_ms(100, 0, 1_000), 100);
    assert_eq!(backoff_ms(100, 1, 1_000), 100);
    assert_eq!(backoff_ms(100, 2, 1_000), 200);
    assert_eq!(backoff_ms(100, 4, 1_000), 800);
    assert_eq!(backoff_ms(100, 5, 1_000), 1_000);
    assert_eq!(backoff_ms(5_000, 1, 1_000), 1_000);
    assert_eq!(backoff_ms(u64::MAX, 60, u64::MAX), u64::MAX);
    assert_eq!(backoff_ms(1, u32::MAX, 8), 8);
    assert_eq!(backoff_ms(0, u32::MAX, 8), 0);
}

#[test]
fn decide_table() {
    use Outcome::*;
    let d = |o, a, idem, ra| decide(o, a, idem, ra, &RULE);
    assert_eq!(d(Success, 1, false, None), Step::Done);
    assert_eq!(d(ClientError, 1, true, None), Step::Done);
    assert_eq!(d(RateLimited, 1, false, Some(500)), Step::Retry(500));
    assert_eq!(d(RateLimited, 1, false, None), Step::Retry(1_000));
    assert_eq!(d(RateLimited, 1, false, Some(1_001)), Step::GiveUp);
    assert_eq!(d(RateLimited, 3, false, Some(1)), Step::GiveUp);
    assert_eq!(d(NotSent, 1, false, None), Step::Retry(100));
    assert_eq!(d(NotSent, 2, false, None), Step::Retry(200));
    assert_eq!(d(NotSent, 3, false, None), Step::GiveUp);
    assert_eq!(d(ServerError, 1, false, None), Step::GiveUp);
    assert_eq!(d(MaybeSent, 1, false, None), Step::GiveUp);
    assert_eq!(d(ServerError, 2, true, None), Step::Retry(200));
    assert_eq!(d(MaybeSent, 1, true, None), Step::Retry(100));
    assert_eq!(d(MaybeSent, 3, true, None), Step::GiveUp);
}

#[test]
fn unknown_outcome_table() {
    use Outcome::*;
    assert!(outcome_unknown(ServerError, false));
    assert!(outcome_unknown(MaybeSent, false));
    assert!(!outcome_unknown(ServerError, true));
    assert!(!outcome_unknown(NotSent, false));
    assert!(!outcome_unknown(RateLimited, false));
    assert!(!outcome_unknown(ClientError, false));
    assert!(!outcome_unknown(Success, false));
}

fn outcome() -> impl Strategy<Value = Outcome> {
    prop_oneof![
        Just(Outcome::Success),
        Just(Outcome::RateLimited),
        Just(Outcome::ServerError),
        Just(Outcome::NotSent),
        Just(Outcome::MaybeSent),
        Just(Outcome::ClientError),
    ]
}

proptest! {
    // Same properties as the Verus `ensures` clauses.
    #[test]
    fn decide_invariants(
        o in outcome(),
        attempt in 0u32..20,
        idem: bool,
        ra in proptest::option::of(0u64..5_000),
        max_attempts in 1u32..=MAX_RETRIES + 1,
        init in 0u64..10_000,
        cap in 0u64..10_000,
    ) {
        let rule = RetryRule { max_attempts, initial_backoff_ms: init, max_wait_ms: cap };
        let step = decide(o, attempt, idem, ra, &rule);
        let wait = ra.unwrap_or(DEFAULT_RETRY_WAIT_MS);
        let maybe_ran = matches!(o, Outcome::ServerError | Outcome::MaybeSent);
        if o == Outcome::RateLimited && attempt < max_attempts && wait <= cap {
            prop_assert_eq!(step, Step::Retry(wait));
        }
        if (o == Outcome::NotSent || (maybe_ran && idem)) && attempt < max_attempts {
            prop_assert_eq!(step, Step::Retry(backoff_ms(init, attempt, cap)));
        }
        match step {
            Step::Retry(w) => {
                prop_assert!(attempt < max_attempts);
                prop_assert!(w <= cap);
                prop_assert!(idem || !maybe_ran, "a create went out two times");
            }
            Step::Done => prop_assert!(matches!(o, Outcome::Success | Outcome::ClientError)),
            Step::GiveUp => prop_assert!(!matches!(o, Outcome::Success | Outcome::ClientError)),
        }
    }

    /// A model of the client loop: a create that is not idempotent reaches
    /// Linear with a possible run at most one time, and then it reports
    /// an unknown outcome.
    #[test]
    fn loop_sends_a_create_at_most_once(
        replies in proptest::collection::vec(outcome(), 11),
        max_attempts in 1u32..=MAX_RETRIES + 1,
    ) {
        let rule = RetryRule { max_attempts, initial_backoff_ms: 1, max_wait_ms: 10_000 };
        let mut ran = 0;
        let mut attempt = 1;
        loop {
            let o = replies[(attempt - 1) as usize];
            if matches!(o, Outcome::ServerError | Outcome::MaybeSent) {
                ran += 1;
            }
            if let Step::Retry(_) = decide(o, attempt, false, None, &rule) {
                attempt += 1;
            } else {
                prop_assert!(ran <= 1);
                prop_assert_eq!(ran == 1, outcome_unknown(o, false));
                break;
            }
        }
        prop_assert!(attempt <= max_attempts);
    }

    /// Same value as the Verus `spec_backoff`, from an independent
    /// formula: `min(initial * 2^(attempt - 1), cap)`, in `u128`.
    #[test]
    fn backoff_matches_closed_form(init: u64, n in 0u32..200, cap: u64) {
        let exp = n.saturating_sub(1).min(64);
        let want = (u128::from(init) << exp).min(u128::from(cap));
        prop_assert_eq!(u128::from(backoff_ms(init, n, cap)), want);
    }
}

// ------------------------------------------------------------- claim state

#[test]
fn claim_state_machine_walk() {
    let lease = DEFAULT_LEASE_MS;
    let (slot, first) = claim(Slot::Empty, NOW, lease);
    assert_eq!((slot, first), (Slot::Held { at: NOW }, Claim::Fresh));
    let (slot, second) = claim(slot, NOW + 1, lease);
    assert_eq!((slot, second), (Slot::Held { at: NOW }, Claim::InFlight));
    // A clock that moves back keeps the claim.
    assert_eq!(claim(slot, NOW - 5, lease).1, Claim::InFlight);
    // After the lease, a new delivery takes over.
    let (taken, third) = claim(slot, NOW + lease, lease);
    assert_eq!(
        (taken, third),
        (Slot::Held { at: NOW + lease }, Claim::Fresh)
    );
    // The first owner is late: it cannot settle the new claim.
    assert_eq!(complete(taken, NOW), taken);
    assert_eq!(release(taken, NOW), taken);
    // The new owner completes. Done is final.
    let done = complete(taken, NOW + lease);
    assert_eq!(done, Slot::Done { at: NOW + lease });
    assert_eq!(claim(done, NOW + 10 * lease, lease).1, Claim::Done);
    assert_eq!(release(done, NOW + lease), done);
    // A release reopens the id.
    let open = release(Slot::Held { at: NOW }, NOW);
    assert_eq!(open, Slot::Empty);
    assert_eq!(claim(open, NOW, lease).1, Claim::Fresh);
}

#[derive(Debug, Clone)]
enum Op {
    Claim(u64),
    Complete(u64),
    Release(u64),
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        (0_u64..1_000).prop_map(Op::Claim),
        (0_u64..1_000).prop_map(Op::Complete),
        (0_u64..1_000).prop_map(Op::Release),
    ]
}

proptest! {
    /// Random operations keep the invariants of the spec: done is final, a
    /// fresh claim holds its own time, and only the owner settles a claim.
    #[test]
    fn claim_invariants_hold(ops in proptest::collection::vec(op(), 0..40), lease in 0_u64..200) {
        let mut slot = Slot::Empty;
        for op in ops {
            let before = slot;
            match op {
                Op::Claim(now) => {
                    let (next, answer) = claim(slot, now, lease);
                    if answer == Claim::Fresh {
                        prop_assert_eq!(next, Slot::Held { at: now });
                    }
                    if matches!(before, Slot::Done { .. }) {
                        prop_assert_eq!(answer, Claim::Done);
                    }
                    if let Slot::Held { at } = before
                        && (now < at || now - at < lease)
                    {
                        prop_assert_eq!(answer, Claim::InFlight);
                    }
                    slot = next;
                }
                Op::Complete(owner) => {
                    slot = complete(slot, owner);
                    match before {
                        Slot::Held { at } if at == owner => prop_assert_eq!(slot, Slot::Done { at }),
                        _ => prop_assert_eq!(slot, before),
                    }
                }
                Op::Release(owner) => {
                    slot = release(slot, owner);
                    match before {
                        Slot::Held { at } if at == owner => prop_assert_eq!(slot, Slot::Empty),
                        _ => prop_assert_eq!(slot, before),
                    }
                }
            }
        }
    }
}
