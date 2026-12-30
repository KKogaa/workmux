use std::path::Path;

use super::http::{Reply, Request};
use super::server::json;
use crate::bot_store::BotStore;
use crate::bot_webhook::{
    self, Delivery, HEADER_DELIVERY, HEADER_SIGNATURE, HEADER_TIMESTAMP, RecordOutcome,
};
use crate::events::{EventEnvelope, Topic, WebhookPayload, publish_best_effort};

pub fn receive(
    state_dir: &Path,
    event_instance: Option<&str>,
    allow_forwarded: bool,
    request: &Request,
    now: u64,
) -> Reply {
    if !allow_forwarded && !is_local_request(request) {
        return not_found();
    }
    if request.method != "POST" {
        return not_found();
    }
    let path = request
        .url
        .split_once('?')
        .map_or(request.url.as_str(), |(path, _)| path);
    let Some(trigger_id) = path
        .strip_prefix("/hooks/")
        .filter(|id| !id.contains('/') && bot_webhook::valid_trigger_id(id))
    else {
        return not_found();
    };
    let (Some(ts_str), Some(delivery_id), Some(signature)) = (
        request.header(HEADER_TIMESTAMP),
        request.header(HEADER_DELIVERY),
        request.header(HEADER_SIGNATURE),
    ) else {
        return not_found();
    };
    let Some(timestamp) = bot_webhook::parse_timestamp(ts_str) else {
        return not_found();
    };
    if !bot_webhook::valid_delivery_id(delivery_id) {
        return not_found();
    }
    let found = bot_webhook::find_trigger(state_dir, trigger_id);
    let secret = found.as_ref().and_then(|(bot, _)| {
        match bot_webhook::read_secret(&bot.dir, trigger_id) {
            Ok(secret) => secret,
            Err(error) => {
                tracing::warn!(%error, trigger = trigger_id, "web: failed to read webhook secret");
                None
            }
        }
    });
    let (verified, bot_id) = match (&found, &secret) {
        (Some((bot, _)), Some(secret)) => (
            secret.verify(ts_str, delivery_id, &request.body, signature),
            Some(bot.id.clone()),
        ),
        _ => {
            bot_webhook::verify_throwaway(ts_str, delivery_id, &request.body, signature);
            (false, None)
        }
    };
    if !verified || !bot_webhook::is_fresh(timestamp, now) {
        return not_found();
    }
    let Some(bot_id) = bot_id else {
        return not_found();
    };
    let store = BotStore::new(state_dir);
    let delivery = Delivery {
        id: delivery_id.to_string(),
        at: timestamp,
        seen_at: now,
        content: None,
    };
    match bot_webhook::record_delivery(&store, &bot_id, trigger_id, delivery, &request.body, now) {
        Ok(RecordOutcome::Saved) => {
            publish_webhook(state_dir, event_instance, &bot_id, trigger_id);
            json(202, &serde_json::json!({"ok": true}))
        }
        Ok(RecordOutcome::Duplicate) => {
            json(409, &serde_json::json!({"error": "duplicate delivery"}))
        }
        Ok(RecordOutcome::RateLimited) => {
            json(429, &serde_json::json!({"error": "too many requests"}))
        }
        Ok(RecordOutcome::Removed) => not_found(),
        Err(error) => {
            tracing::warn!(%error, trigger = trigger_id, "web: failed to save webhook delivery");
            json(500, &serde_json::json!({"error": "internal error"}))
        }
    }
}

fn not_found() -> Reply {
    json(404, &serde_json::json!({"error": "not found"}))
}

fn is_local_request(request: &Request) -> bool {
    if request.has_header_prefix("x-forwarded-") {
        return false;
    }
    let Some(host) = request.header("Host") else {
        return false;
    };
    let name = host_without_port(host);
    name.eq_ignore_ascii_case("127.0.0.1") || name.eq_ignore_ascii_case("localhost")
}

fn host_without_port(host: &str) -> &str {
    if let Some(rest) = host.strip_prefix('[') {
        return rest.split_once(']').map_or(host, |(addr, _)| addr);
    }
    match host.rsplit_once(':') {
        Some((name, port)) if !name.contains(':') && port.bytes().all(|b| b.is_ascii_digit()) => {
            name
        }
        _ => host,
    }
}

fn publish_webhook(state_dir: &Path, event_instance: Option<&str>, bot_id: &str, trigger_id: &str) {
    let Some(instance_id) = event_instance else {
        return;
    };
    let payload = serde_json::to_value(WebhookPayload {
        bot_id: bot_id.to_string(),
        trigger_id: trigger_id.to_string(),
    })
    .unwrap_or_default();
    let event = EventEnvelope::new(Topic::CostsRuns, "webhook", None, payload);
    publish_best_effort(instance_id, state_dir, event);
}

#[cfg(test)]
#[path = "hooks_tests.rs"]
mod tests;
