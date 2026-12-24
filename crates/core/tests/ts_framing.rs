//! Ported from BinaryEntryFraming. `// ts:` names the original.
use mindoodb_core::framing::{Message, GET_FORMAT, PUT_FORMAT};
use serde_json::{json, Value};

fn frame(id: &str, payload: &[u8]) -> (Value, Vec<u8>) {
    (json!({ "id": id, "docId": format!("doc-{id}"), "entryType": "doc_change", "createdAt": 1234, "signature": "c2ln" }), payload.to_vec())
}
fn round_trip(header: Value, entries: Vec<(Value, Vec<u8>)>) {
    let m = Message { header, entries };
    assert_eq!(Message::decode(&m.encode().unwrap()).unwrap(), m);
}
fn truncated(body: &[u8]) {
    assert!(Message::decode(body).unwrap_err().to_string().contains("Truncated binary"));
}

// ts: BinaryEntryFraming › round-trips header and entries byte-exactly
#[test]
fn header_and_entries() {
    round_trip(
        json!({ "format": GET_FORMAT, "wrappedSessionKey": "a2V5" }),
        vec![frame("e1", &[1, 2, 3, 4, 5]), frame("e2", &[255, 0, 128])],
    );
}
// ts: BinaryEntryFraming › round-trips an empty entry list and empty payloads
#[test]
fn empty_list_and_payload() {
    round_trip(json!({ "format": PUT_FORMAT }), vec![]);
    round_trip(json!({ "format": PUT_FORMAT }), vec![frame("empty", &[])]);
}
// ts: BinaryEntryFraming › survives binary payloads that are not valid UTF-8
#[test]
fn every_byte_value() {
    round_trip(json!({ "format": GET_FORMAT }), vec![(json!({ "id": "bin" }), (0..=255).collect())]);
}
// ts: BinaryEntryFraming › decoding works on a subarray view with a non-zero byteOffset
#[test]
fn part_of_a_larger_buffer() {
    let m = Message { header: json!({ "format": GET_FORMAT }), entries: vec![frame("view", &[7, 8, 9])] };
    let body = m.encode().unwrap();
    let padded = [&[0; 5][..], &body, &[0; 5]].concat();
    assert_eq!(Message::decode(&padded[5..5 + body.len()]).unwrap(), m);
}
// ts: BinaryEntryFraming › rejects truncated bodies with a clear error
// ts: BinaryEntryFraming › rejects bodies whose length prefix overruns the buffer
#[test]
fn truncated_bodies() {
    let mut body =
        Message { header: json!({ "format": GET_FORMAT }), entries: vec![frame("t", &[1, 2, 3, 4, 5, 6, 7, 8])] }.encode().unwrap();
    truncated(&body[..body.len() - 3]);
    truncated(&body[..2]);
    body[..4].copy_from_slice(&0xffffu32.to_be_bytes());
    truncated(&body[..60]);
}
// ts: BinaryEntryFraming › measureBinaryEntryMessage matches the encoded size exactly
#[test]
fn measured_size() {
    let entries = vec![frame("e1", &[1, 2, 3]), frame("e2", &[]), frame("äöü-unicode", &[9, 9])];
    let m = Message { header: json!({ "format": GET_FORMAT, "wrappedSessionKey": "a2V5" }), entries };
    assert_eq!(m.encoded_len().unwrap(), m.encode().unwrap().len());
}
// ts: BinaryEntryFraming › decoded payloads are copies, not views into the body buffer
#[test]
fn payloads_are_copies() {
    let mut body = Message { header: json!({ "format": GET_FORMAT }), entries: vec![frame("copy", &[42])] }.encode().unwrap();
    let m = Message::decode(&body).unwrap();
    body.fill(0);
    assert_eq!(m.entries[0].1, [42]);
}
