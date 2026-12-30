use std::fs;
use std::num::NonZeroU32;

use super::*;
use crate::bot_store::{BotStore, StartRules};
use crate::bot_trigger::{On, Projects, Start, Trigger};
use crate::bot_webhook::sign;
use crate::test_support::init_repo;

const NOW: u64 = 10_000;

fn setup_webhook(trigger_id: &str) -> (tempfile::TempDir, String, String) {
    let temp = tempfile::tempdir().unwrap();
    let (bot_id, secret) = add_webhook_to(temp.path(), trigger_id).unwrap();
    (temp, bot_id, secret)
}

fn add_webhook_to(state_dir: &Path, trigger_id: &str) -> anyhow::Result<(String, String)> {
    add_webhook_with_options(state_dir, trigger_id, false)
}

fn add_webhook_with_options(
    state_dir: &Path,
    trigger_id: &str,
    keep_content: bool,
) -> anyhow::Result<(String, String)> {
    let repo = state_dir.join("app");
    if !repo.exists() {
        fs::create_dir_all(&repo)?;
        init_repo(&repo);
    }
    let store = BotStore::new(state_dir);
    let bot = match store.list()?.bots.into_iter().next() {
        Some(bot) => bot,
        None => store.create(
            "triage",
            "React",
            &[repo.to_str().unwrap().to_string()],
            StartRules::default(),
        )?,
    };
    let trigger = Trigger::new(
        trigger_id.to_string(),
        On::Webhook {
            every: NonZeroU32::MIN,
            keep_content,
        },
        Projects::Bot,
        0,
        "Handle hook".to_string(),
        Start {
            since: NOW,
            skip: Vec::new(),
        },
    );
    let secret = store.add_webhook_trigger(&bot.id, trigger)?;
    Ok((bot.id, secret.expose().to_string()))
}

fn setup_state() -> (tempfile::TempDir, String, String, String) {
    let (temp, bot_id, secret) = setup_webhook("hook1");
    (temp, bot_id, "hook1".to_string(), secret)
}

fn signed_request(
    host: &str,
    trigger_id: &str,
    secret: &str,
    ts: u64,
    delivery: &str,
    body: &[u8],
    extra: &[(&str, &str)],
) -> Request {
    let ts_str = ts.to_string();
    let sig = sign(secret, &ts_str, delivery, body);
    let mut headers = vec![
        ("Host".to_string(), host.to_string()),
        (HEADER_TIMESTAMP.to_string(), ts_str),
        (HEADER_DELIVERY.to_string(), delivery.to_string()),
        (HEADER_SIGNATURE.to_string(), sig),
    ];
    headers.extend(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())));
    let mut request = Request::new("POST", &format!("/hooks/{trigger_id}"), headers);
    request.body = body.to_vec();
    request
}

#[test]
fn valid_request_saves_before_answering_and_returns_202() {
    let (temp, bot_id, trigger_id, secret) = setup_state();
    let req = signed_request(
        "127.0.0.1:4000",
        &trigger_id,
        &secret,
        NOW,
        "d1",
        b"secret-body",
        &[],
    );

    let reply = receive(temp.path(), None, false, &req, NOW);

    assert_eq!(reply.status, 202);
    let bot_dir = BotStore::new(temp.path()).dir(&bot_id);
    let deliveries = bot_webhook::load_deliveries(&bot_dir, &trigger_id).unwrap();
    assert_eq!(deliveries.len(), 1);
    assert_eq!(deliveries[0].id, "d1");
    assert_eq!(deliveries[0].at, NOW);
    assert_eq!(deliveries[0].seen_at, NOW);
    assert!(deliveries[0].content.is_none());
    assert!(!bot_webhook::content_dir(&bot_dir, &trigger_id).exists());
}

#[test]
fn valid_request_keeps_content_only_when_enabled() {
    let temp = tempfile::tempdir().unwrap();
    let (bot_id, secret) = add_webhook_with_options(temp.path(), "hook-keep", true).unwrap();
    let req = signed_request(
        "127.0.0.1:4000",
        "hook-keep",
        &secret,
        NOW,
        "d1",
        b"hello\nworld",
        &[],
    );

    let reply = receive(temp.path(), None, false, &req, NOW);

    assert_eq!(reply.status, 202);
    let bot_dir = BotStore::new(temp.path()).dir(&bot_id);
    let deliveries = bot_webhook::load_deliveries(&bot_dir, "hook-keep").unwrap();
    let item = deliveries[0]
        .content
        .as_deref()
        .expect("saved delivery references content item");
    assert_eq!(
        bot_webhook::read_content(&bot_dir, "hook-keep", item)
            .unwrap()
            .as_deref(),
        Some(&b"hello\nworld"[..])
    );
}

#[test]
fn every_refusal_returns_the_exact_same_404_reply() {
    let (temp, bot_id, trigger_id, secret) = setup_state();
    let expected = not_found();
    let body = b"{}";

    let cases = vec![
        signed_request(
            "127.0.0.1:4000",
            "unknown-id",
            &secret,
            NOW,
            "d1",
            body,
            &[],
        ),
        signed_request(
            "127.0.0.1:4000",
            &trigger_id,
            "wrong-secret",
            NOW,
            "d1",
            body,
            &[],
        ),
        signed_request(
            "127.0.0.1:4000",
            &trigger_id,
            &secret,
            NOW - 301,
            "d1",
            body,
            &[],
        ),
        signed_request(
            "127.0.0.1:4000",
            &trigger_id,
            &secret,
            NOW + 301,
            "d1",
            body,
            &[],
        ),
        signed_request(
            "127.0.0.1:4000",
            &trigger_id,
            &secret,
            NOW,
            "d1",
            body,
            &[("X-Forwarded-For", "100.64.0.1")],
        ),
        signed_request(
            "box.tail0.ts.net:8443",
            &trigger_id,
            &secret,
            NOW,
            "d1",
            body,
            &[],
        ),
        Request::new(
            "GET",
            &format!("/hooks/{trigger_id}"),
            vec![("Host".to_string(), "127.0.0.1:4000".to_string())],
        ),
        Request::new(
            "POST",
            &format!("/hooks/{trigger_id}"),
            vec![("Host".to_string(), "127.0.0.1:4000".to_string())],
        ),
    ];

    for req in cases {
        let reply = receive(temp.path(), None, false, &req, NOW);
        assert_eq!(reply.status, expected.status);
        assert_eq!(reply.body(), expected.body());
    }
    assert!(
        bot_webhook::load_deliveries(&BotStore::new(temp.path()).dir(&bot_id), &trigger_id)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn forwarded_requests_are_accepted_only_when_opted_in() {
    let (temp, _, trigger_id, secret) = setup_state();
    let req = signed_request(
        "box.tail0.ts.net:8443",
        &trigger_id,
        &secret,
        NOW,
        "d1",
        b"{}",
        &[("X-Forwarded-For", "100.64.0.1")],
    );

    assert_eq!(receive(temp.path(), None, false, &req, NOW).status, 404);
    assert_eq!(receive(temp.path(), None, true, &req, NOW).status, 202);
}

#[test]
fn duplicate_and_rate_limit_apply_only_after_signature_and_per_webhook() {
    let (temp, _, hook1, secret1) = setup_state();
    let (_, secret2) = add_webhook_to(temp.path(), "hook2").unwrap();

    let first = signed_request("localhost:4000", &hook1, &secret1, NOW, "d0", b"{}", &[]);
    assert_eq!(receive(temp.path(), None, false, &first, NOW).status, 202);
    assert_eq!(receive(temp.path(), None, false, &first, NOW).status, 409);

    let bad_dup = signed_request("localhost:4000", &hook1, "wrong", NOW, "d0", b"{}", &[]);
    assert_eq!(receive(temp.path(), None, false, &bad_dup, NOW).status, 404);

    for i in 1..bot_webhook::MAX_PER_MINUTE {
        let req = signed_request(
            "localhost:4000",
            &hook1,
            &secret1,
            NOW,
            &format!("d{i}"),
            b"{}",
            &[],
        );
        assert_eq!(receive(temp.path(), None, false, &req, NOW).status, 202);
    }
    let over = signed_request("localhost:4000", &hook1, &secret1, NOW, "over", b"{}", &[]);
    assert_eq!(receive(temp.path(), None, false, &over, NOW).status, 429);

    let other = signed_request(
        "localhost:4000",
        "hook2",
        &secret2,
        NOW,
        "other",
        b"{}",
        &[],
    );
    assert_eq!(receive(temp.path(), None, false, &other, NOW).status, 202);
}

#[test]
fn with_no_webhook_trigger_every_address_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let req = signed_request(
        "127.0.0.1:4000",
        "anything",
        "secret",
        NOW,
        "d1",
        b"{}",
        &[],
    );
    assert_eq!(receive(temp.path(), None, false, &req, NOW).status, 404);
}
