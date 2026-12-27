//! Browser smoke test: the site's `engine.wasm`, loaded and verified through
//! the binding, decodes the codec fixtures exactly as the native library does.
//!
//! The engine is fetched from `ROOSTR_ENGINE_TEST_BASE` (build time; default
//! `http://127.0.0.1:8787/`), which must serve RoostrWebsite `static/`
//! (`engine.wasm`, `engine-core.json`) with CORS. Run with
//! `wasm-bindgen-test-runner` as the wasm32 test runner, in a browser.

#![cfg(target_family = "wasm")]

use roostr_engine::{Engine, EngineError, WebSource};
use serde_json::{Value, json};
use wasm_bindgen_test::*;

wasm_bindgen_test_configure!(run_in_browser);

const CODEC_FIXTURES: &str =
    include_str!(concat!(env!("GLON_ODIN_ROOT"), "/core/codec_fixtures.json"));

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("hex"))
        .collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

async fn engine() -> Engine {
    let base = option_env!("ROOSTR_ENGINE_TEST_BASE").unwrap_or("http://127.0.0.1:8787/");
    Engine::load(&WebSource::under(base))
        .await
        .expect("engine loads and verifies")
}

#[wasm_bindgen_test]
async fn codec_fixtures_in_the_browser() {
    let engine = engine().await;
    let fixtures: Vec<Value> = serde_json::from_str(CODEC_FIXTURES).unwrap();
    assert!(!fixtures.is_empty());
    for fixture in &fixtures {
        let name = fixture["name"].as_str().unwrap();
        let id = fixture["id"].as_str().unwrap();
        let bytes_hex = fixture["bytesHex"].as_str().unwrap();
        let decoded = engine.decode_change(&unhex(bytes_hex)).await.unwrap();
        assert_eq!(decoded.id, id, "{name}: decoded id");
        assert_eq!(
            hex(&engine.encode_change(&decoded).await.unwrap()),
            bytes_hex,
            "{name}: re-encode"
        );
        if let Some(malformed) = fixture["malformedBytesHex"].as_str() {
            assert!(
                matches!(
                    engine.decode_change(&unhex(malformed)).await,
                    Err(EngineError::Domain(_))
                ),
                "{name}"
            );
        }
    }
    assert_eq!(
        engine.call("nope", json!({})).await,
        Err(EngineError::Domain("unknown core method".into()))
    );
}
