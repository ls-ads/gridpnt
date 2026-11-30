//! The columns of an index, read from its mapping (`GET /<name>/_mapping`).
//!
//! Object fields become dotted names (`user.first`), as both query languages
//! name them; multi-fields such as `name.keyword` are listed too. A nested
//! field is one entry, since neither language reads into it as columns. An
//! alias or data stream answers with one mapping per index behind it; a field
//! that has different types there shows all of them.

use serde_json::{Map, Value as Json};

/// `(name, type)` pairs for every queryable field, sorted by name.
pub(super) fn columns(reply: &Json) -> Vec<(String, String)> {
    let mut fields: Vec<(String, String)> = Vec::new();
    for index in reply.as_object().into_iter().flat_map(|indices| indices.values()) {
        let mappings = &index["mappings"];
        let mut found = Vec::new();
        if let Some(properties) = mappings["properties"].as_object() {
            flatten("", properties, &mut found);
        }
        // Fields defined at query time are queryable like any other.
        for (name, field) in mappings["runtime"].as_object().into_iter().flatten() {
            found.push((name.clone(), field["type"].as_str().unwrap_or("runtime").to_string()));
        }
        for (name, ty) in found {
            match fields.iter_mut().find(|(n, _)| *n == name) {
                Some((_, known)) if !known.split(" | ").any(|t| t == ty) => {
                    known.push_str(" | ");
                    known.push_str(&ty);
                }
                Some(_) => {}
                None => fields.push((name, ty)),
            }
        }
    }
    fields.sort_by(|a, b| a.0.cmp(&b.0));
    fields
}

fn flatten(prefix: &str, properties: &Map<String, Json>, out: &mut Vec<(String, String)>) {
    for (name, field) in properties {
        let path = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}.{name}")
        };
        match field["type"].as_str() {
            Some("alias") => {
                let target = field["path"].as_str().unwrap_or("?");
                out.push((path, format!("alias -> {target}")));
            }
            Some("nested") => out.push((path, "nested".into())),
            Some("object") | None => {
                // An object holds fields; one with none (or `enabled: false`)
                // has nothing a query can read.
                if let Some(inner) = field["properties"].as_object() {
                    flatten(&path, inner, out);
                }
            }
            Some(ty) => {
                out.push((path.clone(), ty.to_string()));
                for (sub, subfield) in field["fields"].as_object().into_iter().flatten() {
                    if let Some(sub_ty) = subfield["type"].as_str() {
                        out.push((format!("{path}.{sub}"), sub_ty.to_string()));
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn mappings_flatten_to_dotted_columns() {
        let reply = json!({"people": {"mappings": {
            "properties": {
                "id": {"type": "long"},
                "name": {"type": "text", "fields": {"keyword": {"type": "keyword"}}},
                "user": {"properties": {"first": {"type": "keyword"}, "address": {"properties": {"zip": {"type": "keyword"}}}}},
                "items": {"type": "nested", "properties": {"sku": {"type": "keyword"}}},
                "off": {"type": "object", "enabled": false},
                "alias_id": {"type": "alias", "path": "id"}
            },
            "runtime": {"day": {"type": "keyword"}}
        }}});
        assert_eq!(
            columns(&reply),
            [
                ("alias_id", "alias -> id"),
                ("day", "keyword"),
                ("id", "long"),
                ("items", "nested"),
                ("name", "text"),
                ("name.keyword", "keyword"),
                ("user.address.zip", "keyword"),
                ("user.first", "keyword"),
            ]
            .map(|(n, t)| (n.to_string(), t.to_string()))
        );
    }

    #[test]
    fn indices_behind_an_alias_are_merged() {
        let reply = json!({
            "logs-1": {"mappings": {"properties": {"code": {"type": "long"}, "msg": {"type": "text"}}}},
            "logs-2": {"mappings": {"properties": {"code": {"type": "keyword"}, "host": {"type": "keyword"}}}}
        });
        assert_eq!(
            columns(&reply),
            [("code", "long | keyword"), ("host", "keyword"), ("msg", "text")]
                .map(|(n, t)| (n.to_string(), t.to_string()))
        );
    }
}
