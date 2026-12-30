use std::fs;
use std::os::unix::fs::PermissionsExt;

use super::*;
use crate::bot_store::StartRules;
use crate::test_support::init_repo;

fn temp_bot() -> (tempfile::TempDir, BotStore, Bot) {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("app");
    fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    let store = BotStore::new(temp.path());
    let bot = store
        .create(
            "triage",
            "React to webhooks",
            &[repo.to_str().unwrap().to_string()],
            StartRules::default(),
        )
        .unwrap();
    (temp, store, bot)
}

#[test]
fn secret_is_32_random_bytes_and_debug_is_redacted() {
    let a = WebhookSecret::generate().unwrap();
    let b = WebhookSecret::generate().unwrap();
    assert_eq!(URL_SAFE_NO_PAD.decode(a.expose()).unwrap().len(), 32);
    assert_ne!(a.expose(), b.expose());
    assert!(!format!("{a:?}").contains(a.expose()));
    assert_eq!(format!("{a:?}"), "WebhookSecret([REDACTED])");
}

#[test]
fn signature_verification_checks_timestamp_delivery_and_body() {
    let secret = WebhookSecret::generate().unwrap();
    let body = br#"{"hello":"world"}"#;
    let sig = sign(secret.expose(), "1000", "del-1", body);

    assert!(secret.verify("1000", "del-1", body, &sig));
    assert!(!secret.verify("1001", "del-1", body, &sig));
    assert!(!secret.verify("1000", "del-2", body, &sig));
    assert!(!secret.verify("1000", "del-1", br#"{"hello":"other"}"#, &sig));
    assert!(!secret.verify("1000", "del-1", body, "bad-header"));
    assert!(!secret.verify("1000", "del-1", body, "sha256=deadbeef"));
}

#[test]
fn secret_file_and_dirs_are_owner_only_and_removed_with_trigger() {
    let (_temp, _store, bot) = temp_bot();
    let secret = write_secret(&bot.dir, "t1").unwrap();

    let dir_mode = fs::metadata(webhook_dir(&bot.dir, "t1"))
        .unwrap()
        .permissions()
        .mode();
    let file_mode = fs::metadata(secret_path(&bot.dir, "t1"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(dir_mode & 0o777, 0o700);
    assert_eq!(file_mode & 0o777, 0o600);
    assert_eq!(
        read_secret(&bot.dir, "t1").unwrap().unwrap().expose(),
        secret.expose()
    );

    remove(&bot.dir, "t1").unwrap();
    assert!(read_secret(&bot.dir, "t1").unwrap().is_none());
    assert!(!webhook_dir(&bot.dir, "t1").exists());
}

#[test]
fn deliveries_reject_duplicates_enforce_per_minute_limit_and_cap_history() {
    let (_temp, store, bot) = temp_bot();
    let add_hook = |id: &str| {
        let trigger = crate::bot_trigger::Trigger::new(
            id.to_string(),
            crate::bot_trigger::On::Webhook {
                every: std::num::NonZeroU32::MIN,
            },
            crate::bot_trigger::Projects::Bot,
            0,
            "Handle".to_string(),
            crate::bot_trigger::Start {
                since: 1_000,
                skip: Vec::new(),
            },
        );
        store.add_webhook_trigger(&bot.id, trigger).unwrap();
    };
    add_hook("t1");
    add_hook("t2");
    let d = |id: &str, seen_at: u64| Delivery {
        id: id.to_string(),
        at: seen_at,
        seen_at,
    };

    assert_eq!(
        record_delivery(&store, &bot.id, "t1", d("d0", 1_000), 1_000).unwrap(),
        RecordOutcome::Saved
    );
    assert_eq!(
        record_delivery(&store, &bot.id, "t1", d("d0", 1_001), 1_001).unwrap(),
        RecordOutcome::Duplicate
    );
    (1..MAX_PER_MINUTE).for_each(|i| {
        assert_eq!(
            record_delivery(&store, &bot.id, "t1", d(&format!("d{i}"), 1_000), 1_000).unwrap(),
            RecordOutcome::Saved
        );
    });
    assert_eq!(
        record_delivery(&store, &bot.id, "t1", d("over", 1_059), 1_059).unwrap(),
        RecordOutcome::RateLimited
    );
    assert_eq!(
        record_delivery(&store, &bot.id, "t2", d("other", 1_059), 1_059).unwrap(),
        RecordOutcome::Saved
    );
    assert_eq!(
        record_delivery(&store, &bot.id, "t1", d("after", 1_060), 1_060).unwrap(),
        RecordOutcome::Saved
    );

    store.remove_trigger(&bot.id, "t1").unwrap();
    assert_eq!(
        record_delivery(&store, &bot.id, "t1", d("ghost", 1_061), 1_061).unwrap(),
        RecordOutcome::Removed
    );
    assert!(!webhook_dir(&bot.dir, "t1").exists());
}

#[test]
fn timestamps_and_ids_validate_strictly() {
    assert_eq!(parse_timestamp("1700000000"), Some(1_700_000_000));
    assert_eq!(parse_timestamp(""), None);
    assert_eq!(parse_timestamp("-1"), None);
    assert_eq!(parse_timestamp("12a"), None);
    assert!(is_fresh(1_000, 1_000 + MAX_TIME_SKEW_SECS));
    assert!(!is_fresh(1_000, 1_000 + MAX_TIME_SKEW_SECS + 1));
    assert!(is_fresh(1_000 + MAX_TIME_SKEW_SECS, 1_000));
    assert!(!is_fresh(1_000 + MAX_TIME_SKEW_SECS + 1, 1_000));
    assert!(valid_delivery_id("abc_123-XYZ"));
    assert!(!valid_delivery_id(""));
    assert!(!valid_delivery_id("a/b"));
    assert!(!valid_delivery_id(&"a".repeat(MAX_DELIVERY_ID_LEN + 1)));
    assert!(valid_trigger_id("0123456789ab"));
    assert!(!valid_trigger_id("../escape"));
}
