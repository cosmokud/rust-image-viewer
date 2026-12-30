//! Lightweight C2PA manifest probe over JUMBF (`jumbf`) + CBOR (`ciborium`).
//!
//! This only reads manifest structure and claim/action text; signatures are not
//! cryptographically verified.

use ciborium::value::Value;
use jumbf::parser::{ChildBox, SuperBox};

use super::types::C2paSummary;

// Walk caps against adversarial/deeply nested JUMBF; `walk_boxes` stops once either is hit.
const MAX_DEPTH: usize = 16;
const MAX_BOXES: usize = 2048;

/// Parses a C2PA JUMBF store. Labels are matched by prefix: manifests (`urn:uuid:`,
/// `urn:cid:`, `c2pa.manifest`, `c2ma`) bump `manifest_count`, first one becomes
/// `active_label`, and they are not treated as assertions; other `c2pa.*` labels feed
/// claim/actions/signature/hash or the assertion list. `assertions`/`actions`/`ai_flags` are
/// sorted+deduped, while `fields` keeps walk order and is capped at 128.
pub fn parse_c2pa(jumbf_bytes: &[u8]) -> Option<C2paSummary> {
    if jumbf_bytes.len() < 8 {
        return None;
    }
    let (root, _rest) = SuperBox::from_slice_with_depth_limit(jumbf_bytes, MAX_DEPTH).ok()?;

    let mut boxes: Vec<(String, &SuperBox<'_>)> = Vec::new();
    walk_boxes(&root, 0, &mut boxes);
    if boxes.is_empty() {
        return None;
    }

    let mut summary = C2paSummary::default();
    for (label, sbox) in &boxes {
        let is_manifest = label.starts_with("urn:uuid:")
            || label.starts_with("urn:cid:")
            || label.starts_with("c2pa.manifest")
            || label.starts_with("c2ma");
        if is_manifest {
            summary.manifest_count += 1;
            if summary.active_label.is_none() {
                summary.active_label = Some(label.clone());
            }
            summary.fields.push(("Manifest".to_string(), label.clone()));
            continue;
        }
        if label.starts_with("c2pa.claim") {
            if let Some(cbor) = first_cbor(sbox) {
                parse_claim(cbor, &mut summary, label);
            }
        } else if label.starts_with("c2pa.actions") {
            if let Some(cbor) = first_cbor(sbox) {
                parse_actions(cbor, &mut summary);
            }
        } else if label.starts_with("c2pa.signature") {
            summary.has_signature = true;
        } else if label.starts_with("c2pa.hash.data") {
            summary.has_hard_binding = true;
        }
        if label.starts_with("c2pa.") {
            summary.assertions.push(label.clone());
        }
    }

    summary.assertions.sort();
    summary.assertions.dedup();
    summary.actions.sort();
    summary.actions.dedup();
    summary.ai_flags.sort();
    summary.ai_flags.dedup();
    if summary.fields.len() > 128 {
        summary.fields.truncate(128);
    }
    Some(summary)
}

// Pre-order DFS collecting every labelled SuperBox (data boxes are leaves and never walked).
fn walk_boxes<'a>(sbox: &'a SuperBox<'a>, depth: usize, out: &mut Vec<(String, &'a SuperBox<'a>)>) {
    if depth > MAX_DEPTH || out.len() >= MAX_BOXES {
        return;
    }
    if let Some(label) = sbox.desc.label {
        out.push((label.to_string(), sbox));
    }
    for child in &sbox.child_boxes {
        if let ChildBox::SuperBox(child) = child {
            walk_boxes(child, depth + 1, out);
        }
    }
}

// Only direct children are checked; the first `cbor` DataBox wins and invalid CBOR -> None.
fn first_cbor(sbox: &SuperBox<'_>) -> Option<Value> {
    for child in &sbox.child_boxes {
        if let ChildBox::DataBox(data) = child {
            if data.tbox == jumbf::BoxType(*b"cbor") {
                return ciborium::de::from_reader(data.data).ok();
            }
        }
    }
    None
}

// First claim wins for `claim_generator` (string, else `claim_generator_info` name+version
// entries joined with ", ") and title (`dc:title`, else `title`); every claim still appends a
// `("Claim", label)` field.
fn parse_claim(cbor: Value, summary: &mut C2paSummary, label: &str) {
    if summary.claim_generator.is_none() {
        summary.claim_generator =
            map_get(&cbor, "claim_generator")
                .and_then(as_text)
                .or_else(|| {
                    map_get(&cbor, "claim_generator_info").and_then(|info| {
                        let entries = as_array(info)?;
                        let mut parts = Vec::new();
                        for entry in entries {
                            if let Some(name) = map_get(entry, "name").and_then(as_text) {
                                let version = map_get(entry, "version")
                                    .and_then(as_text)
                                    .map(|v| format!(" {v}"))
                                    .unwrap_or_default();
                                parts.push(format!("{name}{version}"));
                            }
                        }
                        (!parts.is_empty()).then(|| parts.join(", "))
                    })
                });
    }
    if summary.title.is_none() {
        summary.title = map_get(&cbor, "dc:title")
            .and_then(as_text)
            .or_else(|| map_get(&cbor, "title").and_then(as_text));
    }
    summary
        .fields
        .push(("Claim".to_string(), label.to_string()));
}

// Action names go into `actions`; action-level `digitalSourceType` is shortened to its last
// URI segment and added to `ai_flags` only when it contains algorithmic/composite/trained
// (case-insensitive), whereas `parameters.digitalSourceType` is always added in short form.
fn parse_actions(cbor: Value, summary: &mut C2paSummary) {
    let Some(actions) = map_get(&cbor, "actions").and_then(as_array) else {
        return;
    };
    for action in actions {
        if let Some(name) = map_get(action, "action").and_then(as_text) {
            summary.actions.push(name);
        }
        if let Some(flag) = map_get(action, "digitalSourceType").and_then(as_text) {
            let short = flag.rsplit('/').next().unwrap_or(&flag).to_string();
            if short.to_ascii_lowercase().contains("algorithmic")
                || short.to_ascii_lowercase().contains("composite")
                || short.to_ascii_lowercase().contains("trained")
            {
                summary.ai_flags.push(short);
            }
        }
        if let Some(params) = map_get(action, "parameters") {
            if let Some(flag) = map_get(params, "digitalSourceType").and_then(as_text) {
                summary
                    .ai_flags
                    .push(flag.rsplit('/').next().unwrap_or(&flag).to_string());
            }
        }
    }
}

// CBOR maps use Text keys; non-map values and non-text keys are ignored.
fn map_get<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    let Value::Map(entries) = value else {
        return None;
    };
    for (entry_key, entry_value) in entries {
        if let Value::Text(text) = entry_key {
            if text == key {
                return Some(entry_value);
            }
        }
    }
    None
}

fn as_array(value: &Value) -> Option<&[Value]> {
    match value {
        Value::Array(values) => Some(values),
        _ => None,
    }
}

// Text is trimmed and empty becomes None; integers/floats/bools stringify so numeric claim
// values still display; other CBOR shapes are dropped.
fn as_text(value: &Value) -> Option<String> {
    match value {
        Value::Text(text) => {
            let text = text.trim().to_string();
            (!text.is_empty()).then_some(text)
        }
        Value::Integer(integer) => Some(i128::from(*integer).to_string()),
        Value::Float(float) => Some(float.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }
}
