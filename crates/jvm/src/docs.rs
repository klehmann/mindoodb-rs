//! Documents as programs see them, and what they want to change in them.
use crate::failure::bad;
use anyhow::{Context, Result};
use mindoodb_core::db::{Db, NewDoc};
use mindoodb_core::doc::Document;
use mindoodb_core::edit::{DocumentUpdate, FieldType, JsonPatch, Path, Seg};
use mindoodb_core::files::Attachment;
use serde_json::{json, Map, Value};

/// One text, several, or none.
pub fn texts(v: &Value) -> Vec<&str> {
    match v {
        Value::Array(all) => all.iter().filter_map(Value::as_str).collect(),
        v => v.as_str().into_iter().collect(),
    }
}
pub fn file(a: &Attachment) -> Value {
    json!({ "attachmentId": a.attachment_id, "fileName": a.file_name, "mimeType": a.mime_type, "size": a.size })
}
pub fn files(d: &Document) -> Result<Vec<Value>> {
    Ok(d.attachments()?.iter().map(file).collect())
}
pub fn document(mut d: Document) -> Result<Value> {
    Ok(json!({ "id": d.id, "data": d.to_json()?, "heads": d.heads(), "attachments": files(&d)?, "isDeleted": d.deleted }))
}
/// Of the fields whose plain JSON does not tell: which string is no text, which number a counter. By
/// JSON pointer.
pub fn field_types(d: &Document) -> Result<Value> {
    fn go(d: &Document, v: &Value, at: &mut Vec<Seg>, name: &str, out: &mut Map<String, Value>) -> Result<()> {
        let kind = if at.is_empty() { Some(FieldType::Map) } else { d.field_type(Path(at.clone()))? };
        match (kind, v) {
            (Some(FieldType::Map), Value::Object(all)) => {
                let is_top = at.is_empty();
                for (k, v) in all.iter().filter(|(k, _)| !is_top || !k.starts_with('_')) {
                    at.push(Seg::Key(k.clone()));
                    go(d, v, at, &format!("{name}/{}", k.replace('~', "~0").replace('/', "~1")), out)?;
                    at.pop();
                }
            }
            (Some(FieldType::List), Value::Array(all)) => {
                for (i, v) in all.iter().enumerate() {
                    at.push(Seg::Index(i));
                    go(d, v, at, &format!("{name}/{i}"), out)?;
                    at.pop();
                }
            }
            (Some(k), _)
                if matches!(k, FieldType::Atomic | FieldType::RichText | FieldType::Counter | FieldType::Timestamp | FieldType::Bytes) =>
            {
                out.insert(name.into(), serde_json::to_value(k)?);
            }
            _ => {}
        }
        Ok(())
    }
    let mut out = Map::new();
    go(d, &d.to_json()?, &mut vec![], "", &mut out)?;
    Ok(out.into())
}

fn new(o: &Value) -> NewDoc<'_> {
    NewDoc {
        id: o["id"].as_str(),
        id_prefix: o["idPrefix"].as_str(),
        assume_unique_id: o["assumeUniqueId"] == true,
        key_id: o["decryptionKeyId"].as_str(),
        values: o["initialValues"].as_object().cloned().unwrap_or_default(),
        ..Default::default()
    }
}
/// With a chosen id the document may be there already, or come from elsewhere: the fields are a change
/// of their own then.
pub fn create(db: &Db, options: &Value) -> Result<Document> {
    let mut n = new(options);
    let later = if n.id.is_some() && !n.assume_unique_id { std::mem::take(&mut n.values) } else { Map::new() };
    let mut d = db.create_doc(n)?;
    if !later.is_empty() {
        db.update(&mut d, DocumentUpdate { set: later, ..Default::default() })?;
    }
    Ok(d)
}
pub fn create_all(db: &Db, inputs: &Value) -> Result<Vec<Document>> {
    let all: Vec<&Value> = inputs.as_array().into_iter().flatten().collect();
    if all.iter().any(|o| o["id"].is_string()) {
        return all.into_iter().map(|o| create(db, o)).collect();
    }
    db.create_docs(&all.into_iter().map(new).collect::<Vec<_>>())
}

/// All operations as one change, made to the version `base` if there is one.
pub fn update(ops: &Value, base: Option<Vec<String>>) -> Result<DocumentUpdate> {
    fn put<T: serde::de::DeserializeOwned>(list: &mut Vec<T>, op: &Value) -> Result<()> {
        list.push(serde_json::from_value(op.clone()).with_context(|| format!("the operation {} is not valid", op["op"]))?);
        Ok(())
    }
    let (mut json, mut out) = (JsonPatch::default(), DocumentUpdate::default());
    let ops: Vec<&Value> = ops.as_array().into_iter().flatten().collect();
    let mut is_plain = false;
    for op in ops {
        let name = op["op"].as_str().unwrap_or_default();
        is_plain |= !name.starts_with("richText");
        match name {
            "set" | "setText" => put(&mut json.set, op)?,
            "merge" => {
                for (k, v) in op["value"].as_object().into_iter().flatten() {
                    put(&mut json.set, &json!({ "path": [k], "value": v }))?;
                }
            }
            "unset" => put(&mut json.unset, op)?,
            "textSplice" => put(&mut json.text_splice, op)?,
            "increment" => put(&mut json.counter_increment, op)?,
            "listInsert" => put(&mut json.list_insert, op)?,
            "listDelete" => put(&mut json.list_delete, op)?,
            "textMark" => put(&mut json.text_mark, op)?,
            "textUnmark" => put(&mut json.text_unmark, op)?,
            "richText" | "richTextSteps" => {
                let mut op = op.clone();
                op["baseHeads"] = json!(base);
                if name == "richText" {
                    put(&mut out.rich_text, &op)?;
                } else {
                    put(&mut out.rich_text_steps, &op)?;
                }
            }
            _ => return Err(bad(format!("Unknown update op: {name}"))),
        }
    }
    if is_plain || out.rich_text.is_empty() && out.rich_text_steps.is_empty() {
        json.base_heads = base;
        out.json = Some(json);
    }
    Ok(out)
}
