//! Read ordinary (non-tailable) cursors. MongoDB charges getMore against the
//! original maxTimeMS. getMore only takes its own maxTimeMS for awaitData cursors.

use super::bson::{Bson, Document, doc};
use super::wire::Connection;
use crate::backend::{Result, enterprise::Operation};
use crate::guard::mql::Output;

struct Sink<F> {
    visit: F,
    cap: usize,
    accepted: usize,
    truncated: bool,
}
impl<F: FnMut(Document) -> Result<bool>> Sink<F> {
    fn add(&mut self, doc: Document) -> Result<()> {
        if self.accepted == self.cap || !(self.visit)(doc)? {
            self.truncated = true;
        } else {
            self.accepted += 1;
        }
        Ok(())
    }
    fn batch_size(&self) -> i32 {
        (self.cap - self.accepted).saturating_add(1).min(1000) as i32
    }
}

fn preference() -> Document {
    doc!("mode" => "secondaryPreferred")
}

pub(super) fn read(
    conn: &mut Connection,
    db: &str,
    mut cmd: Document,
    output: Output,
    cap: usize,
    op: &Operation,
    visit: impl FnMut(Document) -> Result<bool>,
) -> Result<bool> {
    let mut sink = Sink {
        visit,
        cap,
        accepted: 0,
        truncated: false,
    };
    let name = cmd.name().to_string();
    match name.as_str() {
        "find" => cmd.push("batchSize", sink.batch_size()),
        "aggregate" | "listIndexes" | "listCollections" => {
            cmd.take("cursor");
            cmd.push("cursor", doc!("batchSize" => sink.batch_size()));
        }
        _ => {}
    }
    cmd.push("$readPreference", preference());
    cmd.push("readConcern", doc!("level" => "local"));
    let wait = op.remaining()?;
    cmd.push("maxTimeMS", wait.as_millis().clamp(1, i32::MAX as u128) as i32);
    let mut reply = conn.request(db, cmd, wait)?;
    if !matches!(name.as_str(), "find" | "aggregate" | "listIndexes" | "listCollections") {
        match name.as_str() {
            "listDatabases" | "distinct" => {
                let field = if name == "distinct" { "values" } else { "databases" };
                let Some(Bson::Array(items)) = reply.take(field) else {
                    return Err("MongoDB reply is missing its result array".into());
                };
                for item in items {
                    op.remaining()?;
                    let doc = if name == "distinct" {
                        doc!("value" => item)
                    } else {
                        into_doc(item)?
                    };
                    sink.add(doc)?;
                    if sink.truncated {
                        break;
                    }
                }
            }
            "count" => {
                let value = reply.take("n").ok_or("MongoDB count reply has no count")?;
                sink.add(doc!("n" => value))?;
            }
            "dbStats" | "collStats" => {
                reply
                    .0
                    .retain(|(k, _)| !matches!(k.as_str(), "ok" | "$clusterTime" | "operationTime"));
                sink.add(reply)?;
            }
            _ => return Err("unsupported MongoDB result".into()),
        }
        return Ok(sink.truncated);
    }
    let mut batch_key = "firstBatch";
    let mut namespace = None;
    loop {
        let mut cursor = into_doc(reply.take("cursor").ok_or("MongoDB reply has no cursor")?)?;
        let id = cursor.integer("id").ok_or("invalid MongoDB cursor id")?;
        let ns = cursor.text("ns").ok_or("missing MongoDB cursor namespace")?;
        let (database, collection) = ns.split_once('.').ok_or("invalid MongoDB cursor namespace")?;
        if database != db || collection.is_empty() || namespace.as_deref().is_some_and(|s| s != ns) {
            return Err("MongoDB cursor namespace changed".into());
        }
        namespace = Some(ns.to_owned());
        let collection = collection.to_owned();
        let Some(Bson::Array(batch)) = cursor.take(batch_key) else {
            return Err("MongoDB reply has no batch".into());
        };
        for item in batch {
            op.remaining()?;
            let mut row = into_doc(item)?;
            if output == Output::CollectionNames {
                let name = row.take("name").ok_or("MongoDB collection has no name")?;
                row = doc!("name" => name);
            }
            sink.add(row)?;
            if sink.truncated {
                break;
            }
        }
        if id == 0 {
            break;
        }
        if sink.truncated {
            let kill = doc!("killCursors" => collection,"cursors" => Bson::Array(vec![Bson::Long(id)]));
            conn.request(db, kill, op.remaining()?)?;
            break;
        }
        let more = doc!("getMore" => id,"collection" => collection,"batchSize" => sink.batch_size(),"$readPreference" => preference());
        reply = conn.request(db, more, op.remaining()?)?;
        batch_key = "nextBatch";
    }
    // $count returns no document for an empty input. The shell helper returns zero.
    if output == Output::CountDocuments && sink.accepted == 0 && !sink.truncated {
        sink.add(doc!("n" => 0))?;
    }
    Ok(sink.truncated)
}

fn into_doc(v: Bson) -> Result<Document> {
    if let Bson::Doc(doc) = v {
        Ok(doc)
    } else {
        Err("expected a MongoDB result document".into())
    }
}
