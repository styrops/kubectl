//! Asks the cluster. This is the only place that sends anything, and it can
//! only send GET.

use std::io::Read;

use cellsh_cell::http::{self, Answer};
use serde_json::Value;

use crate::Result;
use crate::args::Args;
use crate::config::Config;
use crate::kinds::Kind;

pub const JSON: &str = "application/json";
/// The server makes the tables, so they have the columns that belong to its version.
pub const TABLE: &str = "application/json;as=Table;v=v1;g=meta.k8s.io,application/json";

/// How many objects to ask for at a time.
const PAGE: &str = "500";

pub type Query = Vec<(&'static str, String)>;

pub struct Cluster {
    server: String,
    pub namespace: String,
}

/// Why the cluster did not give what was asked for.
pub struct Refused {
    pub missing: bool,
    pub why: String,
}

impl From<Refused> for String {
    fn from(refused: Refused) -> String {
        refused.why
    }
}

impl From<String> for Refused {
    fn from(why: String) -> Refused {
        Refused { missing: false, why }
    }
}

/// One part of a path or a query. Nothing in it can begin another part.
fn encode(text: &str) -> String {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"-._~".contains(&byte);
    text.bytes()
        .map(|byte| if plain(byte) { (byte as char).to_string() } else { format!("%{byte:02X}") })
        .collect()
}

impl Cluster {
    pub fn new(args: &Args) -> Result<Cluster> {
        let config = Config::read(args)?;
        let Some(server) = config.server else {
            return Err("no cluster is known here. Write its address in ~/.kube/config:\n\n\
                 clusters:\n- name: main\n  cluster:\n    server: https://10.0.0.1:6443\n\
                 contexts:\n- name: main\n  context:\n    cluster: main\n    namespace: default\n\
                 current-context: main\n\n\
                 The login does not belong in a cell. A person gives it to cellsh, outside."
                .to_string());
        };
        if !server.starts_with("https://") && !server.starts_with("http://") {
            return Err(format!("the address of the cluster has to begin with https://, not {server}"));
        }
        Ok(Cluster { server, namespace: config.namespace })
    }

    pub fn server(&self) -> &str {
        &self.server
    }

    /// The path to all objects of a kind, or to one. Without a namespace
    /// those of all namespaces.
    pub fn path(kind: &Kind, namespace: Option<&str>, name: Option<&str>) -> Vec<String> {
        let mut path: Vec<&str> = match kind.group.as_str() {
            "" => vec!["api", &kind.version],
            group => vec!["apis", group, &kind.version],
        };
        if let Some(namespace) = namespace.filter(|_| kind.namespaced) {
            path.extend(["namespaces", namespace]);
        }
        path.push(&kind.name);
        path.extend(name);
        path.into_iter().map(String::from).collect()
    }

    pub fn open(&self, path: &[String], query: &Query, accept: &str) -> Result<Answer, Refused> {
        if let Some(part) =
            path.iter().find(|part| matches!(part.as_str(), "" | "." | "..") || part.contains('/'))
        {
            return Err(format!("{part:?} cannot be a name").into());
        }
        let path: Vec<String> = path.iter().map(|part| encode(part)).collect();
        let query: Vec<String> =
            query.iter().map(|(name, value)| format!("{name}={}", encode(value))).collect();
        let mark = if query.is_empty() { "" } else { "?" };
        let url = format!("{}/{}{mark}{}", self.server, path.join("/"), query.join("&"));
        let headers = [("accept".to_string(), accept.to_string())];
        let answer = http::send("GET", &url, &headers, &[]).and_then(|sent| sent.answer());
        let mut answer = answer.map_err(|failure| format!("{}: {failure}", self.server))?;
        if answer.status < 300 {
            return Ok(answer);
        }
        let mut text = String::new();
        let _ = (&mut answer.body).take(100_000).read_to_string(&mut text);
        let status: Value = serde_json::from_str(&text).unwrap_or_default();
        let missing = status["reason"] == "NotFound";
        let why = match (status["reason"].as_str(), status["message"].as_str()) {
            (Some(reason), Some(message)) if !reason.is_empty() => {
                format!("Error from server ({reason}): {message}")
            }
            (_, Some(message)) => format!("Error from server: {message}"),
            _ => format!("Error from server: status {} {}", answer.status, text.trim()),
        };
        Err(Refused { missing, why })
    }

    pub fn get(&self, path: &[String], query: &Query, accept: &str) -> Result<Value, Refused> {
        let mut text = Vec::new();
        let mut body = self.open(path, query, accept)?.body;
        body.read_to_end(&mut text).map_err(|error| format!("the answer was cut off: {error}"))?;
        Ok(serde_json::from_slice(&text).map_err(|error| format!("the answer is not JSON: {error}"))?)
    }

    /// A whole list or table, which the server gives in parts.
    pub fn list(&self, path: &[String], query: &Query, accept: &str) -> Result<Value, Refused> {
        let mut query = query.clone();
        query.push(("limit", PAGE.to_string()));
        let mut all = self.get(path, &query, accept)?;
        let mut next = all["metadata"]["continue"].as_str().unwrap_or_default().to_string();
        while !next.is_empty() {
            query.retain(|(name, _)| *name != "continue");
            query.push(("continue", next));
            let mut more = self.get(path, &query, accept)?;
            for field in ["items", "rows"] {
                if let (Value::Array(all), Value::Array(more)) = (&mut all[field], more[field].take()) {
                    all.extend(more);
                }
            }
            next = more["metadata"]["continue"].as_str().unwrap_or_default().to_string();
        }
        Ok(all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_stays_one_part() {
        assert_eq!(encode("a=b,c in (d)/e?f&g"), "a%3Db%2Cc%20in%20%28d%29%2Fe%3Ff%26g");
    }
}
