//! Mailbox delivery and claims on the replica: concurrent deliveries record
//! one receiver copy, concurrent claims let exactly one worker process the
//! message, and a processed message is never claimed again. A claim is a
//! read/plan/commit transaction, so overlapping calls must not interleave.

#![cfg(not(target_family = "wasm"))]

#[path = "support/record_world.rs"]
mod record_world;
mod support;

use futures::future::join_all;
use record_world::{params, signed_in};
use roostr_core::Backend;
use serde_json::{Value, json};
use support::{ENGINE_TURN, block_on};

async fn create(backend: &roostr_replica::ReplicaBackend, name: &str) -> String {
    backend
        .mutate(
            "create",
            params(json!({ "name": name, "type_key": "note" })),
        )
        .await
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn concurrent_deliveries_and_claims_execute_a_mailbox_message_once() {
    let _turn = ENGINE_TURN.lock();
    block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let keys = roostr_nostr::Keys::generate();
        let (backend, _store) = signed_in(dir.path(), &[], &keys).await;
        let sender = create(&backend, "Sender").await;
        let receiver = create(&backend, "Receiver").await;
        let message = json!({
            "id": "concurrent-message", "exchangeId": "concurrent-exchange",
            "sender": { "objectId": sender, "agentId": "" },
            "recipients": [{ "objectId": receiver, "agentId": "" }],
            "text": "Record this once", "replyTo": "", "sentAt": 100, "title": "Concurrent delivery",
            "requestReply": false, "historical": false, "operation": "", "author": "",
        });
        backend
            .mutate(
                "message_send",
                params(json!({ "object_id": sender, "message": message })),
            )
            .await
            .unwrap();
        let deliveries = (0..8).map(|_| {
            backend.mutate(
                "message_deliver",
                params(json!({
                    "sender_object_id": sender,
                    "message_id": "concurrent-message",
                    "recipient_object_id": receiver,
                })),
            )
        });
        for delivered in join_all(deliveries).await {
            delivered.unwrap();
        }
        let received = backend.object(&receiver).await.unwrap();
        let copies = received.blocks.iter().filter(|b| b.id == "concurrent-message").count();
        assert_eq!((copies, received.blocks.len()), (1, 2), "the message in its thread");

        let claims = (0..12).map(|index| {
            backend.mutate(
                "message_processing",
                params(json!({
                    "object_id": receiver,
                    "message_id": "concurrent-message",
                    "status": "processing",
                    "owner": format!("worker-{index}"),
                })),
            )
        });
        let answers = join_all(claims).await.into_iter().map(Result::unwrap).enumerate();
        let claimed = answers.filter(|(_, answer)| answer.get("claimed") == Some(&Value::Bool(true)));
        let owners: Vec<String> = claimed.map(|(index, _)| format!("worker-{index}")).collect();
        let [owner] = &owners[..] else { panic!("one worker claims it: {owners:?}") };
        backend
            .mutate(
                "message_processing",
                params(json!({
                    "object_id": receiver, "message_id": "concurrent-message",
                    "status": "processed", "owner": owner,
                })),
            )
            .await
            .unwrap();
        let repeated = backend
            .mutate(
                "message_processing",
                params(json!({
                    "object_id": receiver, "message_id": "concurrent-message",
                    "status": "processing", "owner": "late-worker",
                })),
            )
            .await
            .unwrap();
        assert_eq!(repeated.get("claimed"), Some(&Value::Bool(false)));
        backend.stop();
    });
}
