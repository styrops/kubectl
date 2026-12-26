//! `describe`: all fields of an object in words, and its events. kubectl has
//! a form of its own for each usual kind. This is the one that it uses for
//! all others.

use serde_json::Value;

use crate::api::{Cluster, JSON, Query, TABLE};
use crate::args::{Args, Option_};
use crate::jsonpath::show;
use crate::kinds::{Target, targets};
use crate::print::{cell, table};
use crate::{Result, complain, say};

pub const OPTIONS: &[Option_] =
    &[("all-namespaces", 'A', false), ("selector", 'l', true), ("show-events", ' ', true)];

/// These say nothing to a person, or are shown at the top.
const LEFT_OUT: &[&str] = &["name", "namespace", "labels", "annotations", "managedFields"];

pub fn describe(cluster: &Cluster, args: &Args) -> Result<i32> {
    let namespace = (!args.has("all-namespaces")).then_some(cluster.namespace.as_str());
    let (mut texts, mut code) = (Vec::new(), 0);
    for Target { kind, name } in targets(cluster, &args.rest)? {
        if name.is_some() && namespace.is_none() {
            return Err("a resource cannot be retrieved by name across all namespaces".to_string());
        }
        let path = Cluster::path(&kind, namespace, name.as_deref());
        let query: Query =
            args.value("selector").map(|value| ("labelSelector", value.to_string())).into_iter().collect();
        let answer = match name {
            Some(_) => cluster.get(&path, &Query::new(), JSON),
            None => cluster.list(&path, &query, JSON),
        };
        let mut answer = match answer {
            Ok(answer) => answer,
            Err(refused) => {
                complain(&refused.why);
                code = 1;
                continue;
            }
        };
        let objects = match (&name, answer["items"].take()) {
            (None, Value::Array(items)) => items,
            _ => vec![answer],
        };
        for mut object in objects {
            object["apiVersion"] = kind.api_version().into();
            object["kind"] = kind.kind.as_str().into();
            let mut text = describe_one(&object);
            if args.value("show-events") != Some("false") {
                text.push_str(&events(cluster, &object));
            }
            texts.push(text);
        }
    }
    if texts.is_empty() && code == 0 {
        complain("No resources found");
    }
    say(&texts.join("\n\n"));
    Ok(code)
}

fn events(cluster: &Cluster, object: &Value) -> String {
    let Some(events) = crate::kinds::usual().into_iter().find(|kind| kind.name == "events") else {
        return String::new();
    };
    let metadata = &object["metadata"];
    // Events about what is in no namespace are in this one.
    let namespace = metadata["namespace"].as_str().unwrap_or("default");
    let fields = format!(
        "involvedObject.kind={},involvedObject.name={}",
        show(&object["kind"]),
        show(&metadata["name"])
    );
    let query = vec![("fieldSelector", fields)];
    match cluster.list(&Cluster::path(&events, Some(namespace), None), &query, TABLE) {
        Err(refused) => format!("Events:  not known, {}\n", refused.why),
        Ok(found) => {
            let columns = found["columnDefinitions"].as_array().cloned().unwrap_or_default();
            let shown: Vec<usize> =
                (0..columns.len()).filter(|at| columns[*at]["priority"].as_i64().unwrap_or(0) == 0).collect();
            let mut rows =
                vec![shown.iter().map(|at| format!("  {}", cell(&columns[*at]["name"]))).collect()];
            for row in found["rows"].as_array().into_iter().flatten() {
                rows.push(shown.iter().map(|at| format!("  {}", cell(&row["cells"][*at]))).collect());
            }
            if rows.len() == 1 {
                "Events:  <none>\n".to_string()
            } else {
                format!("Events:\n{}", table(&rows))
            }
        }
    }
}

fn describe_one(object: &Value) -> String {
    let mut text = String::new();
    let metadata = &object["metadata"];
    let mut top = vec![("Name", show(&metadata["name"]))];
    if let Some(namespace) = metadata["namespace"].as_str() {
        top.push(("Namespace", namespace.to_string()));
    }
    for (label, field, mark) in [("Labels", "labels", "="), ("Annotations", "annotations", ": ")] {
        let pairs = metadata[field].as_object().into_iter().flatten();
        let pairs = pairs.filter(|(name, _)| *name != "kubectl.kubernetes.io/last-applied-configuration");
        let pairs: Vec<String> = pairs.map(|(name, value)| format!("{name}{mark}{}", cell(value))).collect();
        let none = || "<none>".to_string();
        top.push((label, if pairs.is_empty() { none() } else { pairs.join(&format!("\n{:14}", "")) }));
    }
    top.push(("API Version", show(&object["apiVersion"])));
    top.push(("Kind", show(&object["kind"])));
    for (label, value) in top {
        text.push_str(&format!("{:14}{value}\n", format!("{label}:")));
    }
    let is_secret = object["kind"] == "Secret";
    for (name, value) in object.as_object().into_iter().flatten() {
        match name.as_str() {
            "apiVersion" | "kind" => {}
            "metadata" => {
                let mut rest = value.clone();
                if let Some(fields) = rest.as_object_mut() {
                    fields.retain(|name, _| !LEFT_OUT.contains(&name.as_str()));
                }
                field(name, &rest, 0, &mut text);
            }
            "data" | "stringData" if is_secret => {
                text.push_str(&format!("{}:\n", label(name)));
                for (name, value) in value.as_object().into_iter().flatten() {
                    text.push_str(&format!(
                        "  {name}:  {} bytes\n",
                        size(value.as_str().unwrap_or_default())
                    ));
                }
            }
            // The names in here are those of a person.
            "data" => {
                text.push_str("Data:\n");
                for (name, value) in value.as_object().into_iter().flatten() {
                    let lines: String = show(value).lines().map(|line| format!("    {line}\n")).collect();
                    text.push_str(&format!("  {name}:\n{lines}"));
                }
            }
            _ => field(name, value, 0, &mut text),
        }
    }
    text
}

/// How many bytes a text in base64 stands for.
fn size(text: &str) -> usize {
    text.trim_end_matches('=').len() * 3 / 4
}

fn field(name: &str, value: &Value, depth: usize, text: &mut String) {
    let space = "  ".repeat(depth);
    let label = label(name);
    match value {
        Value::Object(fields) => {
            text.push_str(&format!("{space}{label}:\n"));
            fields.iter().for_each(|(name, value)| field(name, value, depth + 1, text));
        }
        Value::Array(list) => {
            text.push_str(&format!("{space}{label}:\n"));
            for value in list {
                match value {
                    Value::Object(fields) => {
                        // A dash shows where the next one begins.
                        let mut inner = String::new();
                        fields.iter().for_each(|(name, value)| field(name, value, depth + 2, &mut inner));
                        text.push_str(&inner.replacen(&"  ".repeat(depth + 2), &format!("{space}  - "), 1));
                    }
                    value => text.push_str(&format!("{space}  {}\n", lines(value, depth + 1))),
                }
            }
        }
        value => text.push_str(&format!("{space}{label}:  {}\n", lines(value, depth + 1))),
    }
}

fn lines(value: &Value, depth: usize) -> String {
    show(value).trim_end().replace('\n', &format!("\n{}", "  ".repeat(depth)))
}

/// `containerPort` as `Container Port`. Names with other signs are not words.
fn label(name: &str) -> String {
    if !name.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        return name.to_string();
    }
    let letters: Vec<char> = name.chars().collect();
    let mut words = vec![String::new()];
    for (at, letter) in letters.iter().enumerate() {
        let after_small = at > 0 && !letters[at - 1].is_uppercase();
        let before_small = at > 0 && letters.get(at + 1).is_some_and(|next| next.is_lowercase());
        if letter.is_uppercase() && (after_small || before_small) {
            words.push(String::new());
        }
        words.last_mut().expect("there is always one").push(*letter);
    }
    let word = |word: String| match word.to_uppercase().as_str() {
        upper @ ("API" | "URL" | "UID" | "OSB" | "GUID" | "IP") => upper.to_string(),
        _ => word[..1].to_uppercase() + &word[1..],
    };
    words.into_iter().filter(|word| !word.is_empty()).map(word).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn names_of_fields_become_words() {
        for (name, words) in [
            ("containerPort", "Container Port"),
            ("podIP", "Pod IP"),
            ("uid", "UID"),
            ("a.b/c", "a.b/c"),
            ("hostIPs", "Host I Ps"),
        ] {
            // The last one is odd, and kubectl writes it the same way.
            assert_eq!(label(name), words);
        }
    }

    #[test]
    fn an_object_is_described() {
        let object = json!({
            "apiVersion": "v1", "kind": "Pod",
            "metadata": {"name": "web", "namespace": "shop", "uid": "7", "labels": {"app": "web", "b": "c"}},
            "spec": {"containers": [{"image": "nginx", "name": "a", "args": ["-x", "-y"]}, {"name": "b"}]},
        });
        assert_eq!(
            describe_one(&object),
            "Name:         web\nNamespace:    shop\nLabels:       app=web\n              b=c\n\
             Annotations:  <none>\nAPI Version:  v1\nKind:         Pod\nMetadata:\n  UID:  7\nSpec:\n  Containers:\n\
             \x20   - Args:\n        -x\n        -y\n      Image:  nginx\n      Name:  a\n    - Name:  b\n"
        );
    }

    #[test]
    fn a_secret_is_only_measured() {
        let text = describe_one(
            &json!({"kind": "Secret", "metadata": {"name": "a"}, "data": {"key": "aHVudGVyMg=="}}),
        );
        assert!(text.contains("key:  7 bytes") && !text.contains("aHV"), "{text}");
    }
}
