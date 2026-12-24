//! Store entry metadata and the canonical byte layouts that are signed
//! (reference: `crypto/EntrySignature.ts`, `crypto/WitnessReceipt.ts`).
use crate::crypto::{b64, sha256_hex, unb64, verify_ed25519};
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Metadata in its JSON form (binary fields are base64), as on the wire and in
/// the SQLite `metadata_json` column. Fields this code does not know are kept.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryMeta {
    pub entry_type: String,
    pub id: String,
    pub content_hash: String,
    pub doc_id: String,
    pub dependency_ids: Vec<String>,
    pub created_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receipt_order: Option<i64>,
    pub created_by_public_key: String,
    pub decryption_key_id: String,
    pub signature: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata_signature: Option<String>,
    pub original_size: i64,
    pub encrypted_size: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub received_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub received_by_public_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub received_date_signature: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attachment_refs: Option<Vec<AttachmentRef>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provenance: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recipients: Option<Value>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentRef {
    pub attachment_id: String,
    pub last_chunk_id: String,
    pub size: i64,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub meta: EntryMeta,
    pub data: Vec<u8>,
}

fn put_bytes(out: &mut Vec<u8>, b: &[u8]) {
    out.extend_from_slice(&(b.len() as u32).to_be_bytes());
    out.extend_from_slice(b);
}
fn put_str(out: &mut Vec<u8>, s: &str) {
    put_bytes(out, s.as_bytes());
}

/// Fields of the author layout, borrowed from an entry or a provenance record.
struct Fields<'a> {
    entry_type: &'a str,
    id: &'a str,
    doc_id: &'a str,
    key_id: &'a str,
    created_at: i64,
    deps: Vec<&'a str>,
    content_hash: &'a str,
    author: &'a str,
    refs: Vec<(&'a str, &'a str, i64)>,
    provenance: Option<&'a Value>,
    recipients: Option<&'a Value>,
}

fn build(f: &Fields) -> Result<Vec<u8>> {
    let mut o = Vec::with_capacity(512);
    o.push(1);
    for s in [f.entry_type, f.id, f.doc_id, f.key_id] {
        put_str(&mut o, s);
    }
    o.extend_from_slice(&f.created_at.to_be_bytes());
    o.extend_from_slice(&(f.deps.len() as u32).to_be_bytes());
    for d in &f.deps {
        put_str(&mut o, d);
    }
    put_str(&mut o, f.content_hash);
    put_str(&mut o, f.author);
    if !f.refs.is_empty() {
        o.extend_from_slice(&(f.refs.len() as u32).to_be_bytes());
        for (a, c, size) in &f.refs {
            put_str(&mut o, a);
            put_str(&mut o, c);
            o.extend_from_slice(&size.to_be_bytes());
        }
    }
    if let Some(p) = f.provenance {
        o.push(2);
        put_str(&mut o, str_of(p, "sourceTenantId")?);
        put_str(&mut o, str_of(p, "sourceDbId")?);
        put_bytes(&mut o, &build(&fields_from_json(&p["source"])?)?);
        let sig = match p.get("sourceMetadataSignature").and_then(Value::as_str) {
            Some(s) => unb64(s)?,
            None => vec![],
        };
        put_bytes(&mut o, &sig);
    }
    if let Some(r) = f.recipients {
        let has = |v: &Value| v["wraps"].as_array().is_some_and(|a| !a.is_empty());
        if has(r) || r["partial"].as_array().is_some_and(|t| t.iter().any(has)) {
            o.push(3);
            put_str(&mut o, &serde_json::to_string(r)?);
        }
    }
    Ok(o)
}

fn str_of<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    match v.get(key).and_then(Value::as_str) {
        Some(s) => Ok(s),
        None => bail!("provenance field {key} is missing"),
    }
}

fn fields_from_json(v: &Value) -> Result<Fields<'_>> {
    let mut refs = vec![];
    for r in v["attachmentRefs"].as_array().into_iter().flatten() {
        refs.push((str_of(r, "attachmentId")?, str_of(r, "lastChunkId")?, r["size"].as_i64().unwrap_or(0)));
    }
    Ok(Fields {
        entry_type: str_of(v, "entryType")?,
        id: str_of(v, "id")?,
        doc_id: str_of(v, "docId")?,
        key_id: str_of(v, "decryptionKeyId")?,
        created_at: v["createdAt"].as_i64().unwrap_or(0),
        deps: v["dependencyIds"].as_array().into_iter().flatten().filter_map(Value::as_str).collect(),
        content_hash: str_of(v, "contentHash")?,
        author: str_of(v, "createdByPublicKey")?,
        refs,
        provenance: v.get("provenance").filter(|p| !p.is_null()),
        recipients: v.get("recipients").filter(|p| !p.is_null()),
    })
}

impl EntryMeta {
    /// Bytes covered by `metadataSignature`.
    pub fn signing_bytes(&self) -> Result<Vec<u8>> {
        build(&Fields {
            entry_type: &self.entry_type,
            id: &self.id,
            doc_id: &self.doc_id,
            key_id: &self.decryption_key_id,
            created_at: self.created_at,
            deps: self.dependency_ids.iter().map(String::as_str).collect(),
            content_hash: &self.content_hash,
            author: &self.created_by_public_key,
            refs: self
                .attachment_refs
                .iter()
                .flatten()
                .map(|r| (r.attachment_id.as_str(), r.last_chunk_id.as_str(), r.size))
                .collect(),
            provenance: self.provenance.as_ref(),
            recipients: self.recipients.as_ref(),
        })
    }

    /// Bytes covered by a server's witness receipt.
    pub fn witness_bytes(&self, db_id: &str, received_at: i64, witness_pem: &str) -> Vec<u8> {
        let mut o = vec![1];
        for s in [&self.entry_type, db_id, &self.content_hash, &self.id, &self.doc_id, &self.decryption_key_id] {
            put_str(&mut o, s);
        }
        o.extend_from_slice(&self.created_at.to_be_bytes());
        put_str(&mut o, &self.created_by_public_key);
        o.extend_from_slice(&received_at.to_be_bytes());
        put_str(&mut o, witness_pem);
        o
    }

    /// Checks the receipt against the key it names (not whether that key is trusted).
    pub fn verify_witness(&self, db_id: &str) -> Result<bool> {
        let (Some(at), Some(by), Some(sig)) = (self.received_at, &self.received_by_public_key, &self.received_date_signature) else {
            return Ok(false);
        };
        verify_ed25519(by, &self.witness_bytes(db_id, at, by), &unb64(sig)?)
    }
}

impl Entry {
    /// Content hash and author signature. Does NOT decide whether the author is
    /// trusted; that is a directory question.
    pub fn verify(&self) -> Result<()> {
        if sha256_hex(&self.data) != self.meta.content_hash {
            bail!("content hash mismatch: {}", self.meta.id);
        }
        let ok = match &self.meta.metadata_signature {
            Some(sig) => verify_ed25519(&self.meta.created_by_public_key, &self.meta.signing_bytes()?, &unb64(sig)?)?,
            None => verify_ed25519(&self.meta.created_by_public_key, &self.data, &unb64(&self.meta.signature)?)?,
        };
        if !ok {
            bail!("invalid author signature: {}", self.meta.id);
        }
        Ok(())
    }

    pub fn sign(&mut self, id: &crate::Identity) -> Result<()> {
        self.meta.signature = b64(&id.sign(&self.data));
        self.meta.metadata_signature = Some(b64(&id.sign(&self.meta.signing_bytes()?)));
        Ok(())
    }
}
