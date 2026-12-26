//! Where the cluster is. The file is a usual kubeconfig, but without any login.

use std::path::PathBuf;

use serde_json::Value;

use crate::Result;
use crate::args::Args;

pub struct Config {
    pub file: Value,
    /// The name of the context that is used, if there is one.
    pub context: String,
    pub server: Option<String>,
    pub namespace: String,
}

fn path(args: &Args) -> PathBuf {
    let given = args.value("kubeconfig").map(String::from).or_else(|| std::env::var("KUBECONFIG").ok());
    given.filter(|path| !path.is_empty()).map_or_else(
        || PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".kube/config"),
        PathBuf::from,
    )
}

/// The named entry of a list such as `clusters`.
fn named<'a>(file: &'a Value, list: &str, name: &str) -> Option<&'a Value> {
    file[list].as_array()?.iter().find(|entry| entry["name"] == name)
}

impl Config {
    pub fn read(args: &Args) -> Result<Config> {
        let path = path(args);
        let file = match std::fs::read_to_string(&path) {
            Ok(text) => parse(&text).map_err(|error| format!("{}: {error}", path.display()))?,
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound && args.value("kubeconfig").is_none() =>
            {
                Value::Null
            }
            Err(error) => return Err(format!("{}: {error}", path.display())),
        };
        let wanted = args.value("context").or(file["current-context"].as_str()).unwrap_or_default();
        let context = named(&file, "contexts", wanted).map(|entry| &entry["context"]);
        if context.is_none() && args.value("context").is_some() {
            return Err(format!("context {wanted:?} does not exist"));
        }
        let of_context = |field: &str| context.and_then(|context| context[field].as_str());
        let cluster = args.value("cluster").or(of_context("cluster"));
        let cluster = cluster.and_then(|name| named(&file, "clusters", name));
        let server = cluster.and_then(|entry| entry["cluster"]["server"].as_str());
        let server = args.value("server").or(server).map(|server| server.trim_end_matches('/').to_string());
        let namespace = args.value("namespace").or(of_context("namespace"));
        let namespace = namespace.filter(|name| !name.is_empty()).unwrap_or("default").to_string();
        Ok(Config { context: wanted.to_string(), server, namespace, file })
    }
}

fn parse(text: &str) -> Result<Value> {
    // The message could repeat a secret.
    let file: Value = serde_yaml_ng::from_str(text).map_err(|_| "this is not a kubeconfig in YAML")?;
    match secret(&file) {
        Some(field) => Err(format!(
            "this file has a login ({field}), which must not be in a cell. Take it out, and give it to \
             cellsh outside with `cellsh login add`. The history of the cell still has it, so it should be \
             replaced in the cluster too"
        )),
        None => Ok(file),
    }
}

/// The name of a field that is, or leads to, a login.
fn secret(file: &Value) -> Option<String> {
    let users = file["users"].as_array().into_iter().flatten();
    let user = users.filter_map(|user| user["user"].as_object()).find_map(|user| user.keys().next());
    if let Some(field) = user {
        return Some(field.clone());
    }
    fn find(value: &Value) -> Option<String> {
        const FIELDS: &[&str] = &["token", "password", "client-key", "client-key-data", "tokenFile", "exec"];
        match value {
            Value::Object(fields) => fields.iter().find_map(|(name, value)| {
                if FIELDS.contains(&name.as_str()) { Some(name.clone()) } else { find(value) }
            }),
            Value::Array(list) => list.iter().find_map(find),
            _ => None,
        }
    }
    find(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_with_a_login_is_refused() {
        let good = "clusters:\n- name: a\n  cluster: {server: 'https://a'}\nusers:\n- name: b\n  user: {}\n";
        assert!(parse(good).is_ok());
        for field in ["token: s3cret", "client-key-data: s3cret", "exec: {command: s3cret}", "odd: s3cret"] {
            let error = parse(&good.replace("{}", &format!("{{{field}}}"))).unwrap_err();
            assert!(error.contains("must not be in a cell") && !error.contains("s3cret"), "{error}");
        }
        assert!(parse("clusters:\n- cluster: {token: s3cret}").is_err());
        assert!(!parse("a: [s3cret").unwrap_err().contains("s3cret"));
    }
}
