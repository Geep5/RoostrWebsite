//! Fixture parity through the native binding: the corpora glonOdin's own
//! tests (`core/*_test.odin`) pin, so this host decodes, drops vanished
//! objects, serves and plans exactly as the daemon does.

#![cfg(not(target_family = "wasm"))]

use std::collections::BTreeMap;
use std::path::PathBuf;

use futures::executor::block_on;
use roostr_engine::{
    Change, Engine, EngineError, MutationRequest, MutationResponse, ServingInputs, VanishCandidate,
};
use serde_json::{Value, json};

fn engine() -> Engine {
    Engine::native().expect("native engine")
}

fn fixtures(name: &str) -> Value {
    let path = PathBuf::from(env!("GLON_ODIN_ROOT"))
        .join("core")
        .join(name);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    serde_json::from_str(&text).expect("fixture JSON")
}

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("hex"))
        .collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn str_of<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

fn array_of<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value[key].as_array().map_or(&[], Vec::as_slice)
}

fn domain(result: Result<impl std::fmt::Debug, EngineError>, context: &str) -> String {
    match result {
        Err(EngineError::Domain(message)) => message,
        other => panic!("{context}: expected a domain error, got {other:?}"),
    }
}

/// codec_fixtures.json: decode legacy bytes, re-encode byte-identically, survive JSON persistence.
#[test]
fn codec_fixtures() {
    let engine = engine();
    let fixtures = fixtures("codec_fixtures.json");
    let fixtures = fixtures.as_array().expect("array");
    assert!(!fixtures.is_empty());
    for fixture in fixtures {
        let name = str_of(fixture, "name");
        let id = str_of(fixture, "id");
        if let Some(malformed) = fixture["malformedBytesHex"].as_str() {
            domain(block_on(engine.decode_change(&unhex(malformed))), name);
        }
        let bytes = unhex(str_of(fixture, "bytesHex"));
        let decoded = block_on(engine.decode_change(&bytes))
            .unwrap_or_else(|e| panic!("{name}: decode: {e}"));
        assert_eq!(decoded.id, id, "{name}: embedded id");
        let encoded = block_on(engine.encode_change(&decoded)).unwrap();
        assert_eq!(
            hex(&encoded),
            str_of(fixture, "bytesHex"),
            "{name}: canonical encode"
        );
        assert_eq!(
            block_on(engine.decode_change(&encoded)).unwrap(),
            decoded,
            "{name}: payload round-trips"
        );
        let persisted: Change =
            serde_json::from_str(&serde_json::to_string(&decoded).unwrap()).unwrap();
        assert_eq!(persisted, decoded, "{name}: JSON persistence");
    }
}

/// Map insertion order is part of a change's encoding and survives the
/// binding's typed form; malformed wire and base64 are refused.
#[test]
fn codec_map_order_and_malformed_input() {
    let engine = engine();
    let pairs = json!([
        ["z", {"bytesValue": "AAH/"}],
        ["entries", {"stringValue": "opaque map key"}],
        ["__proto__", {"boolValue": false}],
        ["a", {"mapValue": {"entries": [["z", {"intValue": 1}], ["a", {"intValue": 2}]]}}],
    ]);
    let change_with = |entries: Value| -> Change {
        serde_json::from_value(json!({
            "id": "", "objectId": "maps", "parentIds": [], "timestamp": 1, "author": "a",
            "ops": [{"fieldSet": {"key": "map", "value": {"mapValue": {"entries": entries}}}}],
        }))
        .unwrap()
    };
    let change = change_with(pairs.clone());
    let mut reversed_pairs = pairs.as_array().unwrap().clone();
    reversed_pairs.reverse();
    let reversed = change_with(Value::Array(reversed_pairs));
    let roundtrip =
        block_on(engine.decode_change(&block_on(engine.encode_change(&change)).unwrap())).unwrap();
    assert_eq!(roundtrip.ops, change.ops, "ordered maps round-trip exactly");
    assert_ne!(
        block_on(engine.encode_change(&change)).unwrap(),
        block_on(engine.encode_change(&reversed)).unwrap(),
        "map insertion order is part of the encoding"
    );

    for malformed in [
        "00",
        "0a80",
        "22021a01",
        "22041a021201",
        "3a032a0100",
        "22091a0712051900000000",
        "22020a01",
        "3a023200",
        "2880808080808080808002",
        "0affffffffffffffffff01",
    ] {
        domain(block_on(engine.decode_change(&unhex(malformed))), malformed);
    }
    for bytes in ["=", "===", "a", "AA=A", "!!!!"] {
        domain(
            block_on(engine.call("codec", json!({"action": "decode", "bytes": bytes}))),
            bytes,
        );
    }
    assert_eq!(
        domain(
            block_on(engine.call("nope", json!({}))),
            "unknown method"
        ),
        "unknown core method"
    );
}

/// serving_fixtures.json (parity-serving.ts, ServingContractTests.swift).
#[test]
fn serving_fixtures() {
    let engine = engine();
    let fixtures = fixtures("serving_fixtures.json");
    for fixture in array_of(&fixtures, "resolve") {
        let name = str_of(fixture, "name");
        let inputs = ServingInputs {
            object: fixture.get("object").filter(|object| !object.is_null()),
            agents: array_of(fixture, "agents"),
            machines: array_of(fixture, "machines"),
            skills: array_of(fixture, "skills"),
            capabilities: array_of(fixture, "capabilities"),
        };
        let resolved = block_on(engine.resolve_serving(&inputs));
        if let Some(error) = fixture["error"].as_str() {
            assert_eq!(domain(resolved, name), error, "resolve {name}");
        } else {
            let resolved = resolved.unwrap_or_else(|e| panic!("{name}: {e}"));
            let expected = &fixture["expected"];
            assert_eq!(
                resolved.machine_id,
                str_of(expected, "machineId"),
                "resolve {name}: machine"
            );
            assert_eq!(
                resolved.reason,
                str_of(expected, "reason"),
                "resolve {name}: reason"
            );
            assert_eq!(
                json!(resolved.skills),
                expected["skills"],
                "resolve {name}: skills"
            );
            assert_eq!(
                json!(resolved.candidates),
                expected["candidates"],
                "resolve {name}: candidates"
            );
        }
    }
}

/// authority_fixtures.json.
#[test]
fn authority_fixtures() {
    let engine = engine();
    let fixtures = fixtures("authority_fixtures.json");
    for fixture in array_of(&fixtures, "vanished") {
        let name = str_of(fixture, "name");
        let objects: Vec<VanishCandidate> = array_of(fixture, "objects")
            .iter()
            .map(|object| VanishCandidate {
                id: str_of(object, "id").into(),
                channel: str_of(object, "channel").into(),
            })
            .collect();
        let actual =
            block_on(engine.vanished(fixture.get("ledger").filter(|v| !v.is_null()), &objects))
                .unwrap_or_else(|e| panic!("{name}: {e}"));
        let actual: BTreeMap<String, (i64, bool)> = actual
            .into_iter()
            .map(|entry| (entry.object_id, (entry.at, entry.left)))
            .collect();
        let expected: BTreeMap<String, (i64, bool)> = array_of(fixture, "expected")
            .iter()
            .map(|entry| {
                let left = entry["left"].as_bool().unwrap_or(false);
                (
                    str_of(entry, "objectId").to_string(),
                    (entry["at"].as_i64().unwrap(), left),
                )
            })
            .collect();
        assert_eq!(
            actual.len(),
            array_of(fixture, "expected").len(),
            "vanished {name}: entry count"
        );
        assert_eq!(actual, expected, "vanished {name}");
    }
}

/// mutation_fixtures.json: plans compared as canonical protobuf.
#[test]
fn mutation_fixtures() {
    let engine = engine();
    let fixtures = fixtures("mutation_fixtures.json");
    let fixtures = fixtures.as_array().expect("array");
    assert!(!fixtures.is_empty());
    for fixture in fixtures {
        let name = str_of(fixture, "name");
        let payload = &fixture["payload"];
        let request = MutationRequest {
            action: str_of(payload, "action"),
            params: &payload["params"],
            timestamp: payload["timestamp"].as_i64().unwrap_or_default(),
            author: str_of(payload, "author"),
            id_seed: str_of(payload, "id_seed"),
            key_id: payload["key_id"].as_i64().unwrap_or_default(),
            device: str_of(payload, "device"),
            objects: payload["objects"].as_array().map(Vec::as_slice),
            overlay: &[],
            absent: &[],
        };
        let response = block_on(engine.mutation(&request));
        if fixture["error"].as_bool() == Some(true) {
            let message = domain(response, name);
            if let Some(expected) = fixture["expected_error"].as_str() {
                assert_eq!(message, expected, "{name}: error");
            }
            continue;
        }
        let MutationResponse::Plan(plan) = response.unwrap_or_else(|e| panic!("{name}: {e}"))
        else {
            panic!("{name}: planned over explicit objects, nothing can be missing");
        };
        assert_eq!(plan.result, fixture["expected_result"], "{name}: result");
        assert_eq!(
            json!(plan.vanish_ids),
            fixture["expected_vanish_ids"],
            "{name}: vanish ids"
        );
        for (key, actual) in [
            ("changes", &plan.changes),
            ("vanish_changes", &plan.vanish_changes),
        ] {
            let expected: Vec<Change> =
                serde_json::from_value(fixture[format!("expected_{key}")].clone())
                    .expect("expected changes");
            assert_eq!(actual.len(), expected.len(), "{name}: {key} count");
            for (index, (actual, expected)) in actual.iter().zip(&expected).enumerate() {
                // Encoding compares the full operation model including ordered maps.
                let actual_bytes = block_on(engine.encode_change(actual)).unwrap();
                let expected_bytes = block_on(engine.encode_change(expected)).unwrap();
                assert_eq!(actual_bytes, expected_bytes, "{name}: {key}[{index}]");
                block_on(engine.decode_change(&actual_bytes))
                    .unwrap_or_else(|e| panic!("{name}: decodes: {e}"));
            }
        }
    }
}
