//! `logs`.

use std::io::{BufRead, BufReader};

use serde_json::Value;

use crate::api::{Cluster, JSON, Query};
use crate::args::{Args, Option_, duration};
use crate::kinds::{Kind, find, usual};
use crate::print::cell;
use crate::{Result, complain, say, say_bytes};

pub const OPTIONS: &[Option_] = &[
    ("container", 'c', true),
    ("follow", 'f', false),
    ("previous", 'p', false),
    ("tail", ' ', true),
    ("since", ' ', true),
    ("since-time", ' ', true),
    ("timestamps", ' ', false),
    ("limit-bytes", ' ', true),
    ("all-containers", ' ', false),
    ("selector", 'l', true),
    ("prefix", ' ', false),
    ("ignore-errors", ' ', false),
    ("max-log-requests", ' ', true),
];

pub fn logs(cluster: &Cluster, args: &Args) -> Result<i32> {
    let pods = usual().into_iter().find(|kind| kind.name == "pods").expect("every cluster has pods");
    let (found, container) = match (args.value("selector"), args.rest.as_slice()) {
        (Some(selector), []) => (selected(cluster, &pods, selector)?, None),
        (None, [pod]) => (pods_of(cluster, &pods, pod)?, None),
        (None, [pod, container]) => (pods_of(cluster, &pods, pod)?, Some(container.as_str())),
        (Some(_), _) => return Err("only a selector (-l) or a POD name is allowed".to_string()),
        (None, _) => return Err("expected 'logs [-f] [-p] (POD | TYPE/NAME) [-c CONTAINER]'".to_string()),
    };
    let container = args.value("container").or(container);
    if found.is_empty() {
        complain(&format!("No resources found in {} namespace.", cluster.namespace));
        return Ok(0);
    }
    let mut query = Query::new();
    for (option, name) in [("follow", "follow"), ("previous", "previous"), ("timestamps", "timestamps")] {
        query.extend(args.has(option).then(|| (name, "true".to_string())));
    }
    let tail = args.number("tail")?.unwrap_or(if args.value("selector").is_some() { 10 } else { -1 });
    query.extend((tail >= 0).then(|| ("tailLines", tail.to_string())));
    query.extend(
        args.number("limit-bytes")?.filter(|most| *most > 0).map(|most| ("limitBytes", most.to_string())),
    );
    match (args.value("since"), args.value("since-time")) {
        (Some(_), Some(_)) => return Err("at most one of --since and --since-time may be used".to_string()),
        (Some(since), None) => query.push(("sinceSeconds", duration(since)?.to_string())),
        (None, Some(time)) => query.push(("sinceTime", time.to_string())),
        (None, None) => {}
    }
    let mut streams = Vec::new();
    for pod in &found {
        let name = pod["metadata"]["name"].as_str().unwrap_or_default().to_string();
        for container in containers(pod, container, args)? {
            streams.push((name.clone(), container));
        }
    }
    if args.has("follow") && streams.len() > 1 {
        let names: Vec<String> =
            streams.iter().map(|(pod, container)| format!("{pod} -c {container}")).collect();
        return Err(format!(
            "only one log can be followed at a time here. There are:\n  {}",
            names.join("\n  ")
        ));
    }
    let mut code = 0;
    for (pod, container) in streams {
        let mut query = query.clone();
        query.push(("container", container.clone()));
        let mut path = Cluster::path(&pods, Some(&cluster.namespace), Some(&pod));
        path.push("log".to_string());
        let mut body = match cluster.open(&path, &query, "*/*") {
            Ok(answer) => BufReader::new(answer.body),
            Err(refused) => {
                complain(&refused.why);
                code = 1;
                if args.has("ignore-errors") {
                    continue;
                }
                return Ok(code);
            }
        };
        let prefix = if args.has("prefix") { format!("[pod/{pod}/{container}] ") } else { String::new() };
        let mut line = Vec::new();
        loop {
            line.clear();
            if body.read_until(b'\n', &mut line).map_err(|error| format!("the log ended: {error}"))? == 0 {
                break;
            }
            say(&prefix);
            say_bytes(&line);
        }
    }
    Ok(code)
}

fn containers(pod: &Value, wanted: Option<&str>, args: &Args) -> Result<Vec<String>> {
    let names = |field: &str| -> Vec<String> {
        let list = pod["spec"][field].as_array().into_iter().flatten();
        list.filter_map(|container| container["name"].as_str()).map(String::from).collect()
    };
    let (usual, first) = (names("containers"), names("initContainers"));
    if args.has("all-containers") {
        return Ok(first.into_iter().chain(usual).collect());
    }
    let pod_name = cell(&pod["metadata"]["name"]);
    if let Some(wanted) = wanted {
        let all: Vec<String> = usual.into_iter().chain(first).chain(names("ephemeralContainers")).collect();
        if !all.iter().any(|name| name == wanted) {
            return Err(format!(
                "container {wanted} is not valid for pod {pod_name}. It has {}",
                all.join(", ")
            ));
        }
        return Ok(vec![wanted.to_string()]);
    }
    if let Some(chosen) = pod["metadata"]["annotations"]["kubectl.kubernetes.io/default-container"].as_str() {
        return Ok(vec![chosen.to_string()]);
    }
    let Some(chosen) = usual.first().cloned() else {
        return Err(format!("pod {pod_name} has no containers"));
    };
    if usual.len() + first.len() > 1 {
        let all: Vec<String> =
            usual.into_iter().chain(first.into_iter().map(|name| format!("{name} (init)"))).collect();
        complain(&format!("Defaulted container {chosen:?} out of: {}", all.join(", ")));
    }
    Ok(vec![chosen])
}

fn selected(cluster: &Cluster, pods: &Kind, selector: &str) -> Result<Vec<Value>> {
    let query = vec![("labelSelector", selector.to_string())];
    let mut list = cluster.list(&Cluster::path(pods, Some(&cluster.namespace), None), &query, JSON)?;
    match list["items"].take() {
        Value::Array(pods) => Ok(pods),
        _ => Ok(Vec::new()),
    }
}

/// The pod itself, or one of those that belong to a deployment or the like.
fn pods_of(cluster: &Cluster, pods: &Kind, word: &str) -> Result<Vec<Value>> {
    let (kind, name) = match word.split_once('/') {
        None => (pods.clone(), word),
        Some((kind, name)) => match find(cluster, kind)?.as_slice() {
            [kind] => (kind.clone(), name),
            _ => return Err(format!("{word:?} has to be one TYPE/NAME")),
        },
    };
    let object =
        cluster.get(&Cluster::path(&kind, Some(&cluster.namespace), Some(name)), &Query::new(), JSON)?;
    if kind == *pods {
        return Ok(vec![object]);
    }
    let mut found = selected(cluster, pods, &selector(&kind, &object)?)?;
    if found.len() > 1 {
        let first = cell(&found[0]["metadata"]["name"]);
        complain(&format!("Found {} pods, using pod/{first}", found.len()));
        found.truncate(1);
    }
    Ok(found)
}

/// Which pods belong to an object, as a selector for labels.
pub fn selector(kind: &Kind, object: &Value) -> Result<String> {
    let selector = &object["spec"]["selector"];
    let is_plain = ["services", "replicationcontrollers"].contains(&kind.name.as_str());
    let labels = if is_plain { selector } else { &selector["matchLabels"] };
    let mut parts: Vec<String> = Vec::new();
    for (name, value) in labels.as_object().into_iter().flatten() {
        parts.push(format!("{name}={}", cell(value)));
    }
    for rule in selector["matchExpressions"].as_array().into_iter().flatten() {
        let name = cell(&rule["key"]);
        let values: Vec<String> = rule["values"].as_array().into_iter().flatten().map(cell).collect();
        parts.push(match rule["operator"].as_str() {
            Some("In") => format!("{name} in ({})", values.join(",")),
            Some("NotIn") => format!("{name} notin ({})", values.join(",")),
            Some("Exists") => name,
            Some("DoesNotExist") => format!("!{name}"),
            other => return Err(format!("the selector has {other:?}, which is not known here")),
        });
    }
    // Without a selector it would be about all pods.
    if parts.is_empty() {
        return Err(format!(
            "{} {} has no pods of its own",
            kind.singular,
            cell(&object["metadata"]["name"])
        ));
    }
    Ok(parts.join(","))
}
