//! Re-sign the MCP tool input schemas with the blob.locker SchemaPin key.
//!
//! `cargo run -p blob-mcp --example sign_schemas -- PRIVATE_KEY.pem`
//!
//! Writes `spec/schemapin-signatures.json`. The public key is published at
//! `https://blob.locker/.well-known/schemapin.json` (`site/.well-known`).
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use p256::ecdsa::{Signature, SigningKey, signature::Signer};
use p256::pkcs8::DecodePrivateKey;
use serde_json::{Map, Value};

fn main() {
    let key_path = std::env::args()
        .nth(1)
        .expect("usage: sign_schemas PRIVATE_KEY.pem");
    let pem = std::fs::read_to_string(key_path).expect("read private key");
    let key = SigningKey::from_pkcs8_pem(&pem).expect("PKCS#8 P-256 private key");
    let mut signatures = Map::new();
    for tool in blob_mcp::tools() {
        let mut schema = (*tool.input_schema).clone();
        schema.remove("signature");
        // Sorted compact JSON: SchemaPin canonical form for these schemas (see the
        // signature test in src/lib.rs for its limits).
        let canonical = serde_json::to_string(&Value::Object(schema)).expect("serialize schema");
        let signature: Signature = key.sign(canonical.as_bytes());
        signatures.insert(tool.name.to_string(), B64.encode(signature.to_der()).into());
    }
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../spec/schemapin-signatures.json"
    );
    let text = serde_json::to_string_pretty(&signatures).expect("serialize signatures");
    std::fs::write(path, text + "\n").expect("write signatures");
    println!("Signed {} tool schemas into {path}", signatures.len());
}
