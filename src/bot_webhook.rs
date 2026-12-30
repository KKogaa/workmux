use std::fmt;
use std::fs::{self, DirBuilder};
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

use crate::bot_store::{Bot, BotStore};
use crate::bot_trigger::Trigger;
use crate::record_store::RecordStore;
use crate::util::write_atomic_durable;
use crate::web::WebServerState;

type HmacSha256 = Hmac<Sha256>;

const WEBHOOKS_DIR: &str = "webhooks";
const SECRET_FILE: &str = "secret";
const DELIVERIES_FILE: &str = "deliveries.json";
const SECRET_BYTES: usize = 32;
const SHA256_BYTES: usize = 32;
// lint-allow(hardcoded-limit): protocol cap on delivery header length
const MAX_DELIVERY_ID_LEN: usize = 128;
// lint-allow(hardcoded-limit): protocol cap on trigger id segment length
const MAX_TRIGGER_ID_LEN: usize = 64;
// lint-allow(hardcoded-limit): protocol cap on webhook body size (64 KiB)
pub const MAX_BODY_BYTES: u32 = 64 * 1024;
// lint-allow(hardcoded-limit): signed requests older or newer than 5 minutes are refused
pub const MAX_TIME_SKEW_SECS: u64 = 5 * 60;
// lint-allow(hardcoded-limit): per-webhook rate limit window
pub const RATE_WINDOW_SECS: u64 = 60;
// lint-allow(hardcoded-limit): at most 10 valid requests per minute per webhook
pub const MAX_PER_MINUTE: usize = 10;
// lint-allow(hardcoded-limit): bound stored deliveries per webhook against disk growth
pub const MAX_DELIVERIES: usize = 1000;

pub const HEADER_TIMESTAMP: &str = "X-Workmux-Timestamp";
pub const HEADER_DELIVERY: &str = "X-Workmux-Delivery";
pub const HEADER_SIGNATURE: &str = "X-Workmux-Signature";
pub const UNREACHABLE_REASON: &str = "can't be reached: the web panel isn't running in the background; start it with `workmux web --detach`";
pub const DYNAMIC_PORT_NOTICE: &str = "web.port is not set, so the port changes each time the web panel starts. Set `web.port` in your global config to keep the address fixed.";

pub struct WebhookSecret(String);

impl WebhookSecret {
    pub fn generate() -> Result<Self> {
        let mut bytes = [0u8; SECRET_BYTES];
        getrandom::fill(&mut bytes).context("Failed to generate a webhook secret")?;
        Ok(Self(URL_SAFE_NO_PAD.encode(bytes)))
    }

    pub fn expose(&self) -> &str {
        &self.0
    }

    pub fn verify(&self, timestamp: &str, delivery: &str, body: &[u8], header: &str) -> bool {
        let tag = parse_signature(header);
        let mac = compute_mac(self.0.as_bytes(), timestamp, delivery, body);
        tag.is_some_and(|expected| mac.verify_slice(&expected).is_ok())
    }
}

impl fmt::Debug for WebhookSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("WebhookSecret([REDACTED])")
    }
}

pub fn verify_throwaway(timestamp: &str, delivery: &str, body: &[u8], header: &str) {
    let mut key = [0u8; SECRET_BYTES];
    let _ = getrandom::fill(&mut key);
    let tag = parse_signature(header).unwrap_or([0u8; SHA256_BYTES]);
    let mac = compute_mac(&key, timestamp, delivery, body);
    let _ = mac.verify_slice(&tag);
}

fn compute_mac(key: &[u8], timestamp: &str, delivery: &str, body: &[u8]) -> HmacSha256 {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC accepts keys of any length");
    mac.update(timestamp.as_bytes());
    mac.update(b".");
    mac.update(delivery.as_bytes());
    mac.update(b".");
    mac.update(body);
    mac
}

fn parse_signature(header: &str) -> Option<[u8; SHA256_BYTES]> {
    let hex = header.strip_prefix("sha256=")?;
    if hex.len() != SHA256_BYTES * 2 || !hex.is_ascii() {
        return None;
    }
    let mut out = [0u8; SHA256_BYTES];
    out.iter_mut().enumerate().try_for_each(|(index, byte)| {
        let pair = &hex[index * 2..index * 2 + 2];
        *byte = u8::from_str_radix(pair, 16).ok()?;
        Some(())
    })?;
    Some(out)
}

#[cfg(test)]
pub fn sign(secret: &str, timestamp: &str, delivery: &str, body: &[u8]) -> String {
    let mac = compute_mac(secret.as_bytes(), timestamp, delivery, body);
    let bytes = mac.finalize().into_bytes();
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("sha256={hex}")
}

pub fn parse_timestamp(value: &str) -> Option<u64> {
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    value.parse::<u64>().ok()
}

pub fn valid_delivery_id(value: &str) -> bool {
    (1..=MAX_DELIVERY_ID_LEN).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub fn valid_trigger_id(id: &str) -> bool {
    (1..=MAX_TRIGGER_ID_LEN).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub fn is_fresh(timestamp: u64, now: u64) -> bool {
    now.abs_diff(timestamp) <= MAX_TIME_SKEW_SECS
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delivery {
    pub id: String,
    pub at: u64,
    pub seen_at: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordOutcome {
    Saved,
    Duplicate,
    RateLimited,
    Removed,
}

pub fn webhook_dir(bot_dir: &Path, trigger_id: &str) -> PathBuf {
    bot_dir.join(WEBHOOKS_DIR).join(trigger_id)
}

pub fn secret_path(bot_dir: &Path, trigger_id: &str) -> PathBuf {
    webhook_dir(bot_dir, trigger_id).join(SECRET_FILE)
}

pub fn deliveries_path(bot_dir: &Path, trigger_id: &str) -> PathBuf {
    webhook_dir(bot_dir, trigger_id).join(DELIVERIES_FILE)
}

fn ensure_private_dir(path: &Path) -> Result<()> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .with_context(|| format!("Failed to create {}", path.display()))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
        .with_context(|| format!("Failed to protect {}", path.display()))
}

pub fn write_secret(bot_dir: &Path, trigger_id: &str) -> Result<WebhookSecret> {
    let parent = bot_dir.join(WEBHOOKS_DIR);
    ensure_private_dir(&parent)?;
    let dir = webhook_dir(bot_dir, trigger_id);
    ensure_private_dir(&dir)?;
    let secret = WebhookSecret::generate()?;
    let path = dir.join(SECRET_FILE);
    write_atomic_durable(&path, secret.expose().as_bytes())?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))
        .with_context(|| format!("Failed to protect {}", path.display()))?;
    Ok(secret)
}

pub fn read_secret(bot_dir: &Path, trigger_id: &str) -> Result<Option<WebhookSecret>> {
    let path = secret_path(bot_dir, trigger_id);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(error).with_context(|| format!("Failed to read {}", path.display()));
        }
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    Ok(Some(WebhookSecret(trimmed.to_string())))
}

pub fn remove(bot_dir: &Path, trigger_id: &str) -> Result<()> {
    let dir = webhook_dir(bot_dir, trigger_id);
    match fs::remove_dir_all(&dir) {
        Err(error) if error.kind() != ErrorKind::NotFound => {
            Err(error).with_context(|| format!("Failed to remove {}", dir.display()))
        }
        _ => Ok(()),
    }
}

fn deliveries_store(bot_dir: &Path, trigger_id: &str) -> RecordStore<Delivery> {
    RecordStore::new(deliveries_path(bot_dir, trigger_id), u64::MAX)
}

pub fn load_deliveries(bot_dir: &Path, trigger_id: &str) -> Result<Vec<Delivery>> {
    deliveries_store(bot_dir, trigger_id).load()
}

pub fn record_delivery(
    store: &BotStore,
    bot_id: &str,
    trigger_id: &str,
    delivery: Delivery,
    now: u64,
) -> Result<RecordOutcome> {
    let _bot_lock = store.lock()?;
    let still_exists = store.load(bot_id).is_ok_and(|bot| {
        bot.triggers
            .iter()
            .any(|trigger| trigger.id == trigger_id && trigger.is_webhook())
    });
    if !still_exists {
        return Ok(RecordOutcome::Removed);
    }
    let bot_dir = store.dir(bot_id);
    let dir = webhook_dir(&bot_dir, trigger_id);
    ensure_private_dir(&dir)?;
    deliveries_store(&bot_dir, trigger_id).update(|known| {
        if known.iter().any(|old| old.id == delivery.id) {
            return Ok((false, RecordOutcome::Duplicate));
        }
        let recent = known
            .iter()
            .filter(|old| now.saturating_sub(old.seen_at) < RATE_WINDOW_SECS)
            .count();
        if recent >= MAX_PER_MINUTE {
            return Ok((false, RecordOutcome::RateLimited));
        }
        known.push(delivery);
        let extra = known.len().saturating_sub(MAX_DELIVERIES);
        if extra > 0 {
            known.drain(..extra);
        }
        Ok((true, RecordOutcome::Saved))
    })
}

pub fn find_trigger(state_dir: &Path, trigger_id: &str) -> Option<(Bot, Trigger)> {
    if !valid_trigger_id(trigger_id) {
        return None;
    }
    let listing = BotStore::new(state_dir).list().ok()?;
    listing.bots.into_iter().find_map(|bot| {
        let trigger = bot
            .triggers
            .iter()
            .find(|trigger| trigger.id == trigger_id && trigger.is_webhook())?
            .clone();
        Some((bot, trigger))
    })
}

pub fn address(panel: &WebServerState, trigger_id: &str) -> String {
    format!("{}/hooks/{trigger_id}", panel.local_url)
}

#[cfg(test)]
#[path = "bot_webhook_tests.rs"]
mod tests;
