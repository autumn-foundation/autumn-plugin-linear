//! The verified core: pure decisions with no IO and no clock.
//!
//! `verus/policy.rs` holds the Verus spec and the proofs for these
//! functions. Keep both files in step. The test `verus_bodies_match`
//! compares the function bodies and the constants.
//!
//! | Function | Decides |
//! |---|---|
//! | [`timestamp_fresh`] | Is the signed webhook time inside the replay window? |
//! | [`needs_refresh`] | Must the token be refreshed now? |
//! | [`decide`] | Retry a call, and after which wait? A mutation without a client id never goes out two times. |
//! | [`outcome_unknown`] | Can Linear have run a call that the client gave up on? |
//! | [`claim`], [`complete`], [`release`] | The delivery-claim state machine |
//!
//! All times are Unix milliseconds.

/// Default replay window: 60 seconds. Linear asks for this value.
pub const DEFAULT_TOLERANCE_MS: u64 = 60_000;
/// Largest replay window: 10 minutes.
pub const MAX_TOLERANCE_MS: u64 = 600_000;
/// Refresh a token that expires within 5 minutes.
pub const REFRESH_MARGIN_MS: u64 = 300_000;
/// Default lease of an in-flight delivery claim: 5 minutes.
pub const DEFAULT_LEASE_MS: u64 = 300_000;
/// Largest number of retries for one call.
pub const MAX_RETRIES: u32 = 10;
/// Wait before a retry when Linear sends no `Retry-After`.
pub const DEFAULT_RETRY_WAIT_MS: u64 = 1_000;

/// Returns `true` when the signed send time is inside the replay window.
#[must_use]
pub const fn timestamp_fresh(now_ms: u64, sent_ms: u64, tolerance_ms: u64) -> bool {
    if sent_ms <= now_ms {
        now_ms - sent_ms <= tolerance_ms
    } else {
        sent_ms - now_ms <= tolerance_ms
    }
}

/// Returns `true` when the token must be refreshed now.
#[must_use]
pub const fn needs_refresh(now_ms: u64, expires_at_ms: u64, margin_ms: u64) -> bool {
    if expires_at_ms <= now_ms {
        true
    } else {
        expires_at_ms - now_ms < margin_ms
    }
}

/// Returns the wait in ms before retry number `attempt` (1-based):
/// `initial * 2^(attempt - 1)`, capped at `cap`.
#[must_use]
pub const fn backoff_ms(initial: u64, attempt: u32, cap: u64) -> u64 {
    let mut b = if initial <= cap { initial } else { cap };
    let mut i = 1;
    while i < attempt {
        // At the cap or at zero: stop early. A large `attempt` costs no time.
        if b == cap {
            return b;
        }
        if b == 0 {
            return b;
        }
        // Compare without overflow: `cap - b <= b` is `2b >= cap`.
        b = if cap - b <= b { cap } else { b * 2 };
        i += 1;
    }
    b
}

/// The class of one attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// HTTP 2xx.
    Success,
    /// HTTP 429, or a `RATELIMITED` error with no data. Linear did not run
    /// the request.
    RateLimited,
    /// HTTP 5xx. Linear can have run the request.
    ServerError,
    /// The connection failed. No request left the client.
    NotSent,
    /// The request left the client, but no full reply came back: a timeout,
    /// a reset, or a lost body. Linear can have run the request.
    MaybeSent,
    /// Other answers: a 4xx, or GraphQL errors on a 200.
    ClientError,
}

/// What the client does next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Return the result as it is.
    Done,
    /// Wait this many ms, then try again.
    Retry(u64),
    /// Stop. Return the last error.
    GiveUp,
}

/// Retry rules for one call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryRule {
    /// Attempts in total, 1 to [`MAX_RETRIES`] + 1.
    pub max_attempts: u32,
    /// First backoff for connect errors, 5xx and lost replies.
    pub initial_backoff_ms: u64,
    /// Largest wait before a retry.
    pub max_wait_ms: u64,
}

/// Decides the next step after attempt number `attempt` (1-based).
///
/// - Rate limit: retry after `retry_after_ms` if attempts remain and the wait is
///   not more than the cap.
/// - Connect error: retry with backoff if attempts remain.
/// - 5xx and lost replies: retry with backoff only when `idempotent`.
/// - Other outcomes: done.
#[must_use]
pub const fn decide(
    outcome: Outcome,
    attempt: u32,
    idempotent: bool,
    retry_after_ms: Option<u64>,
    rule: &RetryRule,
) -> Step {
    match outcome {
        Outcome::Success | Outcome::ClientError => Step::Done,
        Outcome::RateLimited => {
            let wait = match retry_after_ms {
                Some(w) => w,
                None => DEFAULT_RETRY_WAIT_MS,
            };
            if attempt < rule.max_attempts && wait <= rule.max_wait_ms {
                Step::Retry(wait)
            } else {
                Step::GiveUp
            }
        }
        Outcome::NotSent => {
            if attempt < rule.max_attempts {
                Step::Retry(backoff_ms(
                    rule.initial_backoff_ms,
                    attempt,
                    rule.max_wait_ms,
                ))
            } else {
                Step::GiveUp
            }
        }
        Outcome::ServerError | Outcome::MaybeSent => {
            if idempotent && attempt < rule.max_attempts {
                Step::Retry(backoff_ms(
                    rule.initial_backoff_ms,
                    attempt,
                    rule.max_wait_ms,
                ))
            } else {
                Step::GiveUp
            }
        }
    }
}

/// Returns `true` when the last outcome of a call leaves its effect
/// unknown: a call that is not idempotent got a 5xx or lost its reply.
#[must_use]
pub const fn outcome_unknown(outcome: Outcome, idempotent: bool) -> bool {
    match outcome {
        Outcome::ServerError | Outcome::MaybeSent => !idempotent,
        _ => false,
    }
}

/// The stored state of one delivery id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    /// No claim.
    Empty,
    /// A delivery claimed the id at `at` and still runs.
    Held {
        /// The claim time.
        at: u64,
    },
    /// A handler for the claim made at `at` succeeded.
    Done {
        /// The claim time.
        at: u64,
    },
}

/// The answer to a claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Claim {
    /// The caller owns the claim. It must complete or release it.
    Fresh,
    /// Another delivery of this id still runs.
    InFlight,
    /// A handler already succeeded for this id.
    Done,
}

/// Claim the id at `now`. Returns the new slot and the answer.
#[must_use]
pub const fn claim(slot: Slot, now_ms: u64, lease_ms: u64) -> (Slot, Claim) {
    match slot {
        Slot::Empty => (Slot::Held { at: now_ms }, Claim::Fresh),
        Slot::Done { at } => (Slot::Done { at }, Claim::Done),
        Slot::Held { at } => {
            if now_ms < at || now_ms - at < lease_ms {
                (Slot::Held { at }, Claim::InFlight)
            } else {
                (Slot::Held { at: now_ms }, Claim::Fresh)
            }
        }
    }
}

/// Mark the claim made at `claimed_at` as done. Another claim stays.
#[must_use]
pub const fn complete(slot: Slot, claimed_at: u64) -> Slot {
    match slot {
        Slot::Held { at } => {
            if at == claimed_at {
                Slot::Done { at }
            } else {
                Slot::Held { at }
            }
        }
        other => other,
    }
}

/// Release the claim made at `claimed_at`, so that a retry runs again.
/// Another claim stays.
#[must_use]
pub const fn release(slot: Slot, claimed_at: u64) -> Slot {
    match slot {
        Slot::Held { at } => {
            if at == claimed_at {
                Slot::Empty
            } else {
                Slot::Held { at }
            }
        }
        other => other,
    }
}

#[cfg(test)]
mod tests;
