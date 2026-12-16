# Changelog

## [Unreleased]

## [0.4.0] - 2026-12-16

### Changed

- **Breaking:** Support `autumn-web` 0.12. The plugin now needs `autumn-web`
  0.12. Apps on `autumn-web` 0.11 stay on 0.3.0.

### Added

- The client retries under a verified policy (`policy::decide`, proved in
  `verus/policy.rs`). A connect error retries with backoff. A 5xx or a
  lost reply retries a query, an update, and a create with a client id.
  A plain mutation never goes out two times.
- `LinearClient::create_issue_once` and `find_issue`, and
  `ops::find_issue`. `create_issue_once` and `create_comment_once` look up
  the client id again after a failed create.
- `Error::OutcomeUnknown`: a mutation without a client id got a 5xx or
  lost its reply. It is not transient.
- `Operation::idempotent`, `Operation::is_idempotent` and
  `graphql::is_query`.
- `RetryPolicy::initial_backoff` and `RetryPolicy::with_initial_backoff`.

### Changed

- **Breaking:** `policy::retry_wait_ms` is gone. `policy::decide` takes
  its place.
- A plain mutation that gets a 5xx or loses its reply gives
  `Error::OutcomeUnknown`, not `Error::LinearApi` or `Error::Http`.
- `max_rate_limit_retries` also counts retries after connect errors, and
  after a 5xx or a lost reply on an idempotent call.
- The `intake-desk` example moves to autumn-harvest 0.11 and harvest-camel
  0.5, and builds the plugin from this repository again.
- The `intake-desk` example moves to the San Mateo 2026-12 release
  (san-mateo 0.2, san-mateo-camel 0.2), harvest-camel 0.6 and camel 0.72.
  Its `san-mateo:` GraphQL route has no idempotency key, so San Mateo no
  longer sends it again after a 5xx or a network error.

## [0.3.0] - 2026-11-20

### Changed

- **Breaking:** Support `autumn-web` 0.11. The plugin now needs `autumn-web`
  0.11. Apps on `autumn-web` 0.10 stay on 0.2.0.

## [0.2.0] - 2026-11-06

### Changed

- **Breaking:** Support `autumn-web` 0.10. The plugin now needs `autumn-web`
  0.10 and Rust 1.97. Apps on `autumn-web` 0.9 stay on 0.1.0.
- The `intake-desk` example moves to autumn-harvest 0.10 and harvest-camel
  0.3.

## [0.1.0] - 2026-11-02

### Added

- `LinearPlugin`: signed webhooks at `POST /linear/webhooks`, routed by
  `(type, action)`, with a signed replay window, a duplicate guard on
  `Linear-Delivery`, and token cleanup on `OAuthApp` `revoked`.
- Typed views: `IssueData`, `CommentData`, `AgentSessionEvent`;
  `updatedFrom` and label helpers; `entity_key()`.
- OAuth install with PKCE S256, `actor`, and a stateless state cookie;
  refresh with rotation, one refresh per workspace.
- `LinearClient` with rate-limit retries; transport-free `graphql::ops`
  and `parse_response`; `stable_uuid` for idempotent writes.
- `Linear` extractor, health indicator, `testing::EventFixture`.
- A Verus spec of the policy core with a body-drift test.
- Examples: `triage_app` and the `intake-desk` ecosystem example.
