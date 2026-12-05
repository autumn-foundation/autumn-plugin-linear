#![allow(clippy::expect_used)]

use std::time::{Duration, Instant};

use serde_json::json;

use super::*;
use crate::error::ErrorKind;
use crate::graphql::{CommentCreate, IssueCreate, IssueUpdate, WebhookCreate};
use crate::test_support::{Stub, StubResponse};

fn client(stub: &Stub, credential: Credential) -> LinearClient {
    LinearClient::new(credential)
        .expect("builds")
        .with_endpoint(stub.graphql_url())
        .with_retry(RetryPolicy::new(3, Duration::from_millis(50)))
}

fn limited(retry_after: &str) -> StubResponse {
    StubResponse::json(429, &json!({"errors": [{"message": "Rate limit exceeded", "extensions": {"code": "RATELIMITED"}}]}))
        .header("retry-after", retry_after)
}

#[tokio::test]
async fn an_api_key_goes_raw_and_an_oauth_token_as_bearer() {
    let stub = Stub::data(&[
        json!({"viewer": {"id": "u1"}}),
        json!({"viewer": {"id": "u2"}}),
    ])
    .await;
    let viewer = client(&stub, Credential::api_key("lin_api_1"))
        .viewer()
        .await
        .expect("viewer");
    assert_eq!(viewer.id, "u1");
    client(&stub, Credential::bearer("oauth-1"))
        .viewer()
        .await
        .expect("viewer");
    let seen = stub.requests();
    assert_eq!(seen[0].header("authorization"), Some("lin_api_1"));
    assert_eq!(seen[1].header("authorization"), Some("Bearer oauth-1"));
    assert_eq!(seen[0].path, "/graphql");
    assert_eq!(seen[0].header("content-type"), Some("application/json"));
    assert!(
        seen[0]
            .header("user-agent")
            .is_some_and(|ua| ua.starts_with("autumn-plugin-linear/"))
    );
    assert!(
        seen[0].json()["query"]
            .as_str()
            .is_some_and(|q| q.contains("viewer"))
    );
}

#[test]
fn the_default_endpoint_is_linear() {
    let client = LinearClient::new(Credential::api_key("k")).expect("builds");
    assert_eq!(client.endpoint(), "https://api.linear.app/graphql");
}

#[test]
fn a_blank_credential_is_refused() {
    let err = LinearClient::new(Credential::api_key("  ")).expect_err("blank");
    assert_eq!(err.kind(), ErrorKind::Config);
}

#[tokio::test]
async fn a_rate_limit_retries_after_the_wait_then_succeeds() {
    let stub = Stub::start(vec![
        limited("0.01"),
        StubResponse::json(
            200,
            &json!({"errors": [{"message": "slow", "extensions": {"code": "RATELIMITED"}}]}),
        )
        .header("retry-after", "0.01"),
        StubResponse::json(200, &json!({"data": {"viewer": {"id": "u1"}}})),
    ])
    .await;
    let started = Instant::now();
    let viewer = client(&stub, Credential::api_key("k"))
        .viewer()
        .await
        .expect("viewer");
    assert_eq!(viewer.id, "u1");
    assert_eq!(stub.requests().len(), 3);
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn retries_run_out_and_keep_the_wait() {
    let stub = Stub::start(vec![
        limited("0"),
        limited("0"),
        limited("0"),
        limited("0.02"),
    ])
    .await;
    let err = client(&stub, Credential::api_key("k"))
        .viewer()
        .await
        .expect_err("limited");
    match err {
        Error::RateLimited {
            retries,
            retry_after,
        } => {
            assert_eq!(retries, 3);
            assert_eq!(retry_after, Some(Duration::from_millis(20)));
        }
        other => unreachable!("{other:?}"),
    }
    assert_eq!(stub.requests().len(), 4);
}

#[tokio::test]
async fn a_wait_longer_than_the_cap_stops_at_once() {
    let stub = Stub::start(vec![limited("3600")]).await;
    let started = Instant::now();
    let err = client(&stub, Credential::api_key("k"))
        .viewer()
        .await
        .expect_err("limited");
    assert!(
        matches!(err, Error::RateLimited { retries: 0, retry_after: Some(d) } if d == Duration::from_hours(1)),
        "{err:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(stub.requests().len(), 1);
}

#[tokio::test]
async fn zero_retries_fail_on_the_first_limit() {
    let stub = Stub::start(vec![limited("0")]).await;
    let err = client(&stub, Credential::api_key("k"))
        .with_retry(RetryPolicy::new(0, Duration::from_secs(1)))
        .viewer()
        .await
        .expect_err("limited");
    assert_eq!(err.kind(), ErrorKind::RateLimited);
}

#[tokio::test]
async fn server_errors_and_graphql_errors_do_not_retry() {
    let stub = Stub::start(vec![StubResponse::text(502, "bad gateway")]).await;
    let err = client(&stub, Credential::api_key("k"))
        .create_comment(&CommentCreate::new("i-1", "hi"))
        .await
        .expect_err("fails");
    assert!(
        matches!(
            err,
            Error::OutcomeUnknown {
                operation: "commentCreate"
            }
        ),
        "{err:?}"
    );
    assert!(
        !err.is_transient(),
        "an unknown outcome is not safe to retry"
    );
    assert_eq!(
        stub.requests().len(),
        1,
        "a mutation must not run two times"
    );

    let stub = Stub::start(vec![StubResponse::json(
        200,
        &json!({"errors": [{"message": "Entity not found"}]}),
    )])
    .await;
    let err = client(&stub, Credential::api_key("k"))
        .issue("ENG-9")
        .await
        .expect_err("fails");
    assert_eq!(err.kind(), ErrorKind::GraphQl);
    assert_eq!(stub.requests().len(), 1);
}

#[tokio::test]
async fn a_redirect_is_not_followed() {
    let stub = Stub::start(vec![
        StubResponse::text(302, "").header("location", "https://evil.example.com/steal"),
    ])
    .await;
    let err = client(&stub, Credential::api_key("secret-key"))
        .viewer()
        .await
        .expect_err("fails");
    assert!(
        matches!(err, Error::LinearApi { status: 302, .. }),
        "{err:?}"
    );
    assert!(!err.to_string().contains("secret-key"));
}

#[tokio::test]
async fn a_transport_failure_is_an_http_error_without_the_token() {
    let client = LinearClient::new(Credential::bearer("tok-secret"))
        .expect("builds")
        .with_endpoint("http://127.0.0.1:9/graphql");
    let err = client.viewer().await.expect_err("fails");
    assert_eq!(err.kind(), ErrorKind::Http);
    assert!(!err.to_string().contains("tok-secret"));
}

#[test]
fn debug_redacts_the_credential() {
    let text = format!(
        "{:?}",
        LinearClient::new(Credential::api_key("lin_api_secret")).expect("builds")
    );
    assert!(!text.contains("lin_api_secret"), "{text}");
    assert!(text.contains("<redacted>"));
    assert!(!format!("{:?}", Credential::bearer("tok")).contains("tok\""));
}

#[derive(serde::Deserialize)]
struct Thing {
    thing: Value,
}

#[tokio::test]
#[allow(clippy::too_many_lines, reason = "one walk over every helper")]
async fn typed_helpers_send_their_operations() {
    let issue = json!({"id": "i-1", "identifier": "ENG-1", "title": "T", "labels": {"nodes": [{"id": "l-1", "name": "Bug"}]}});
    let stub = Stub::data(&[
        json!({"organization": {"id": "org-1", "name": "Acme", "urlKey": "acme"}}),
        json!({"issue": issue}),
        json!({"issues": {"nodes": [issue], "pageInfo": {"hasNextPage": true, "endCursor": "c1"}}}),
        json!({"issueCreate": {"success": true, "issue": issue}}),
        json!({"issueUpdate": {"success": true, "issue": issue}}),
        json!({"commentCreate": {"success": true, "comment": {"id": "c-1", "body": "hi"}}}),
        json!({"comments": {"nodes": [{"id": "c-1"}]}}),
        json!({"comments": {"nodes": []}}),
        json!({"agentActivityCreate": {"success": true, "agentActivity": {"id": "a-1"}}}),
        json!({"agentSessionUpdate": {"success": true}}),
        json!({"webhookCreate": {"success": true, "webhook": {"id": "w-1", "enabled": true}}}),
        json!({"webhookDelete": {"success": true}}),
        json!({"thing": {"n": 3}}),
    ])
    .await;
    let c = client(&stub, Credential::bearer("t"));
    assert_eq!(
        c.organization().await.expect("org").url_key.as_deref(),
        Some("acme")
    );
    let one = c.issue("ENG-1").await.expect("issue");
    assert_eq!(one.labels.map(|l| l.nodes.len()), Some(1));
    let page = c.issues(&json!({}), 10, None).await.expect("page");
    assert_eq!(page.next_cursor(), Some("c1"));
    assert_eq!(
        c.create_issue(&IssueCreate::new("t-1", "T"))
            .await
            .expect("create")
            .id,
        "i-1"
    );
    assert_eq!(
        c.update_issue("i-1", &IssueUpdate::default())
            .await
            .expect("update")
            .id,
        "i-1"
    );
    assert_eq!(
        c.create_comment(&CommentCreate::new("i-1", "hi"))
            .await
            .expect("comment")
            .id,
        "c-1"
    );
    assert_eq!(
        c.find_comment("c-1").await.expect("find").map(|c| c.id),
        Some("c-1".to_owned())
    );
    assert_eq!(c.find_comment("c-2").await.expect("find"), None);
    let thought = crate::graphql::ActivityContent::Thought {
        body: "on it".into(),
    };
    assert_eq!(
        c.create_agent_activity("s-1", &thought)
            .await
            .expect("activity"),
        "a-1"
    );
    c.add_agent_session_url("s-1", "Run", "https://ci.example.com")
        .await
        .expect("url");
    let hook = WebhookCreate {
        url: "https://x.example.com/linear/webhooks".into(),
        resource_types: vec!["Issue".into()],
        ..WebhookCreate::default()
    };
    assert_eq!(c.create_webhook(&hook).await.expect("webhook").id, "w-1");
    c.delete_webhook("w-1").await.expect("delete");
    let data: Thing = c
        .query("query { thing { n } }", json!({}))
        .await
        .expect("query");
    assert_eq!(data.thing["n"], 3);
    let names: Vec<String> = stub
        .requests()
        .iter()
        .map(|r| {
            r.json()["query"]
                .as_str()
                .unwrap_or_default()
                .split_whitespace()
                .nth(1)
                .unwrap_or_default()
                .split('(')
                .next()
                .unwrap_or_default()
                .to_owned()
        })
        .collect();
    assert_eq!(
        &names[..4],
        [
            "AutumnOrganization",
            "AutumnIssue",
            "AutumnIssues",
            "AutumnIssueCreate"
        ]
    );
}

#[tokio::test]
async fn a_missing_retry_after_uses_the_default_wait_against_the_cap() {
    // The default wait is 1 s. A 50 ms cap stops at once and keeps no wait.
    let stub = Stub::start(vec![StubResponse::json(429, &json!({}))]).await;
    let err = client(&stub, Credential::api_key("k"))
        .viewer()
        .await
        .expect_err("limited");
    assert!(
        matches!(
            err,
            Error::RateLimited {
                retries: 0,
                retry_after: None
            }
        ),
        "{err:?}"
    );
}

#[tokio::test]
async fn the_reset_header_sets_the_wait_when_retry_after_is_missing() {
    let reset_ms = (std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("time")
        .as_millis()
        + 20)
        .to_string();
    let stub = Stub::start(vec![
        StubResponse::json(429, &json!({})).header("x-ratelimit-requests-reset", &reset_ms),
        StubResponse::json(200, &json!({"data": {"viewer": {"id": "u1"}}})),
    ])
    .await;
    // The default wait is 1 s, above the 50 ms cap. The reset header gives
    // a wait under the cap, so the call retries.
    client(&stub, Credential::api_key("k"))
        .viewer()
        .await
        .expect("viewer");
    assert_eq!(stub.requests().len(), 2);
}

#[tokio::test]
async fn create_comment_once_finds_an_earlier_comment() {
    let stub = Stub::data(&[
        json!({"comments": {"nodes": [{"id": "c-1"}]}}),
        json!({"comments": {"nodes": []}}),
        json!({"commentCreate": {"success": true, "comment": {"id": "c-2"}}}),
        json!({"agentActivityCreate": {"success": true, "agentActivity": {"id": "a-9"}}}),
    ])
    .await;
    let c = client(&stub, Credential::bearer("t"));
    let first = c
        .create_comment_once(&CommentCreate::new("i-1", "x").with_stable_id("k1"))
        .await
        .expect("found");
    assert_eq!((first.0.id.as_str(), first.1), ("c-1", false));
    let second = c
        .create_comment_once(&CommentCreate::new("i-1", "x").with_stable_id("k2"))
        .await
        .expect("made");
    assert_eq!((second.0.id.as_str(), second.1), ("c-2", true));
    let err = c
        .create_comment_once(&CommentCreate::new("i-1", "x"))
        .await
        .expect_err("needs an id");
    assert_eq!(err.kind(), ErrorKind::InvalidRequest);
    let thought = crate::graphql::ActivityContent::Thought { body: "b".into() };
    c.create_agent_activity_with_id("s-1", &thought, "a-9")
        .await
        .expect("activity");
    assert_eq!(stub.requests()[3].json()["variables"]["input"]["id"], "a-9");
}

// ── Retry policy and safe creates ────────────────────────────────────

fn fast(stub: &Stub) -> LinearClient {
    client(stub, Credential::api_key("k")).with_retry(
        RetryPolicy::new(2, Duration::from_secs(1)).with_initial_backoff(Duration::from_millis(1)),
    )
}

fn short_timeout(stub: &Stub) -> LinearClient {
    let http = reqwest::Client::builder()
        .timeout(Duration::from_millis(100))
        .build()
        .expect("http client builds");
    LinearClient::from_parts(http, Credential::api_key("k"))
        .with_endpoint(stub.graphql_url())
        .with_retry(
            RetryPolicy::new(2, Duration::from_secs(1))
                .with_initial_backoff(Duration::from_millis(1)),
        )
}

fn issue_json(id: &str) -> serde_json::Value {
    json!({"id": id, "identifier": "ENG-1", "title": "T", "labels": {"nodes": []}})
}

#[tokio::test]
async fn a_query_retries_a_server_error() {
    let stub = Stub::start(vec![
        StubResponse::text(503, "down"),
        StubResponse::json(200, &json!({"data": {"viewer": {"id": "u", "name": "N"}}})),
    ])
    .await;
    let viewer = fast(&stub).viewer().await.expect("retry works");
    assert_eq!(viewer.id, "u");
    assert_eq!(stub.requests().len(), 2);
}

#[tokio::test]
async fn a_query_retries_a_lost_reply() {
    let stub = Stub::start(vec![
        StubResponse::json(200, &json!({"data": {"viewer": {"id": "u", "name": "N"}}}))
            .delayed(Duration::from_millis(500)),
        StubResponse::json(200, &json!({"data": {"viewer": {"id": "u", "name": "N"}}})),
    ])
    .await;
    short_timeout(&stub).viewer().await.expect("retry works");
    assert_eq!(stub.requests().len(), 2);
}

#[tokio::test]
async fn a_query_server_error_stops_when_retries_run_out() {
    let stub = Stub::start(vec![
        StubResponse::text(500, "a"),
        StubResponse::text(500, "b"),
        StubResponse::text(500, "c"),
    ])
    .await;
    let err = fast(&stub).viewer().await.expect_err("fails");
    assert!(
        matches!(err, Error::LinearApi { status: 500, .. }),
        "{err:?}"
    );
    assert!(err.is_transient());
    assert_eq!(stub.requests().len(), 3);
}

#[tokio::test]
async fn a_plain_create_is_not_sent_again_after_a_lost_reply() {
    let stub = Stub::start(vec![
        StubResponse::json(
            200,
            &json!({"data": {"issueCreate": {"success": true, "issue": issue_json("i-1")}}}),
        )
        .delayed(Duration::from_millis(500)),
    ])
    .await;
    let err = short_timeout(&stub)
        .create_issue(&IssueCreate::new("team-1", "T"))
        .await
        .expect_err("lost reply");
    assert!(
        matches!(
            err,
            Error::OutcomeUnknown {
                operation: "issueCreate"
            }
        ),
        "{err:?}"
    );
    assert_eq!(
        stub.requests().len(),
        1,
        "a mutation must not run two times"
    );
}

#[tokio::test]
async fn a_create_with_a_client_id_retries_a_server_error() {
    let stub = Stub::start(vec![
        StubResponse::text(502, "bad gateway"),
        StubResponse::json(
            200,
            &json!({"data": {"issueCreate": {"success": true, "issue": issue_json("i-1")}}}),
        ),
    ])
    .await;
    let input = IssueCreate::new("team-1", "T").with_stable_id("alert-42");
    let issue = fast(&stub).create_issue(&input).await.expect("retry works");
    assert_eq!(issue.id, "i-1");
    let requests = stub.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[0].body, requests[1].body,
        "the retry sends the same id"
    );
}

#[tokio::test]
async fn a_rate_limited_mutation_retries_because_linear_did_not_run_it() {
    let stub = Stub::start(vec![
        limited("0"),
        StubResponse::json(
            200,
            &json!({"data": {"commentCreate": {"success": true, "comment": {"id": "c-1"}}}}),
        ),
    ])
    .await;
    fast(&stub)
        .create_comment(&CommentCreate::new("i-1", "hi"))
        .await
        .expect("retry works");
    assert_eq!(stub.requests().len(), 2);
}

#[tokio::test]
async fn a_connect_error_has_a_known_outcome() {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .expect("binds")
        .local_addr()
        .expect("addr")
        .port();
    let err = LinearClient::new(Credential::api_key("k"))
        .expect("builds")
        .with_endpoint(format!("http://127.0.0.1:{port}/graphql"))
        .with_retry(RetryPolicy::new(1, Duration::ZERO))
        .create_comment(&CommentCreate::new("i-1", "hi"))
        .await
        .expect_err("refused");
    assert_eq!(err.kind(), ErrorKind::Http);
}

#[tokio::test]
async fn create_issue_once_finds_an_earlier_issue() {
    let stub = Stub::data(&[json!({"issues": {"nodes": [issue_json("i-1")]}})]).await;
    let input = IssueCreate::new("team-1", "T").with_stable_id("alert-42");
    let (issue, created) = fast(&stub).create_issue_once(&input).await.expect("found");
    assert_eq!((issue.id.as_str(), created), ("i-1", false));
    let requests = stub.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].json()["variables"]["id"],
        input.id.clone().expect("has an id")
    );
}

#[tokio::test]
async fn create_issue_once_creates_a_new_issue() {
    let stub = Stub::data(&[
        json!({"issues": {"nodes": []}}),
        json!({"issueCreate": {"success": true, "issue": issue_json("i-2")}}),
    ])
    .await;
    let input = IssueCreate::new("team-1", "T").with_stable_id("alert-43");
    let (issue, created) = fast(&stub).create_issue_once(&input).await.expect("made");
    assert_eq!((issue.id.as_str(), created), ("i-2", true));
    assert_eq!(
        stub.requests()[1].json()["variables"]["input"]["id"],
        input.id.clone().expect("has an id")
    );
}

#[tokio::test]
async fn create_issue_once_confirms_a_create_that_ran() {
    // The create runs, but Linear refuses the retry as a duplicate. The
    // lookup finds the issue.
    let stub = Stub::start(vec![
        StubResponse::json(200, &json!({"data": {"issues": {"nodes": []}}})),
        StubResponse::text(502, "bad gateway"),
        StubResponse::json(
            200,
            &json!({"errors": [{"message": "Entity already exists"}]}),
        ),
        StubResponse::json(
            200,
            &json!({"data": {"issues": {"nodes": [issue_json("i-3")]}}}),
        ),
    ])
    .await;
    let input = IssueCreate::new("team-1", "T").with_stable_id("alert-44");
    let (issue, created) = fast(&stub)
        .create_issue_once(&input)
        .await
        .expect("confirmed");
    assert_eq!((issue.id.as_str(), created), ("i-3", true));
    assert_eq!(stub.requests().len(), 4);
}

#[tokio::test]
async fn create_issue_once_returns_the_error_when_no_issue_exists() {
    let stub = Stub::start(vec![
        StubResponse::json(200, &json!({"data": {"issues": {"nodes": []}}})),
        StubResponse::json(200, &json!({"errors": [{"message": "team not found"}]})),
        StubResponse::json(200, &json!({"data": {"issues": {"nodes": []}}})),
    ])
    .await;
    let input = IssueCreate::new("team-x", "T").with_stable_id("alert-45");
    let err = fast(&stub)
        .create_issue_once(&input)
        .await
        .expect_err("fails");
    assert_eq!(err.kind(), ErrorKind::GraphQl);
}

#[tokio::test]
async fn create_issue_once_needs_a_client_id() {
    let stub = Stub::start(vec![]).await;
    let err = fast(&stub)
        .create_issue_once(&IssueCreate::new("team-1", "T"))
        .await
        .expect_err("needs an id");
    assert_eq!(err.kind(), ErrorKind::InvalidRequest);
    assert!(stub.requests().is_empty());
}

#[tokio::test]
async fn create_comment_once_confirms_a_create_that_ran() {
    let stub = Stub::start(vec![
        StubResponse::json(200, &json!({"data": {"comments": {"nodes": []}}})),
        StubResponse::text(500, "a"),
        StubResponse::text(500, "b"),
        StubResponse::text(500, "c"),
        StubResponse::json(
            200,
            &json!({"data": {"comments": {"nodes": [{"id": "c-7"}]}}}),
        ),
    ])
    .await;
    let input = CommentCreate::new("i-1", "x").with_stable_id("k7");
    let (comment, created) = fast(&stub)
        .create_comment_once(&input)
        .await
        .expect("confirmed");
    assert_eq!((comment.id.as_str(), created), ("c-7", true));
}

#[test]
fn operations_know_if_a_resend_is_safe() {
    use crate::graphql::ops;
    assert!(ops::viewer().is_idempotent());
    assert!(ops::issue("ENG-1").is_idempotent());
    assert!(ops::find_issue("i").is_idempotent());
    assert!(ops::update_issue("i", &IssueUpdate::default()).is_idempotent());
    assert!(!ops::create_issue(&IssueCreate::new("t", "T")).is_idempotent());
    assert!(ops::create_issue(&IssueCreate::new("t", "T").with_stable_id("k")).is_idempotent());
    assert!(!ops::create_comment(&CommentCreate::new("i", "b")).is_idempotent());
    assert!(ops::create_comment(&CommentCreate::new("i", "b").with_stable_id("k")).is_idempotent());
    let thought = crate::graphql::ActivityContent::Thought { body: "b".into() };
    assert!(!ops::create_agent_activity("s", &thought, None).is_idempotent());
    assert!(ops::create_agent_activity("s", &thought, Some("a")).is_idempotent());
    assert!(!ops::delete_webhook("w").is_idempotent());
    assert!(!Operation::new("mutation { x }", json!({}), "x").is_idempotent());
    assert!(
        Operation::new("mutation { x }", json!({}), "x")
            .idempotent()
            .is_idempotent()
    );
    assert!(Operation::new("  # note\n{ x }", json!({}), "x").is_idempotent());
}

#[test]
fn documents_are_classified() {
    use crate::graphql::is_query;
    for query in [
        "{ a }",
        "query { a }",
        "query Q { a }",
        "\u{feff}query{a}",
        ",{a}",
        "# c\nquery{a}",
    ] {
        assert!(is_query(query), "{query:?}");
    }
    for other in [
        "mutation { a }",
        "queryX { a }",
        "# query\nmutation{a}",
        "subscription { a }",
        "",
        "x",
    ] {
        assert!(!is_query(other), "{other:?}");
    }
}

#[test]
fn retry_policy_is_clamped() {
    let rule = RetryPolicy::new(u32::MAX, Duration::MAX).rule();
    assert_eq!(rule.max_attempts, crate::policy::MAX_RETRIES + 1);
    assert_eq!(rule.max_wait_ms, u64::MAX);
    assert_eq!(RetryPolicy::new(0, Duration::ZERO).rule().max_attempts, 1);
}
