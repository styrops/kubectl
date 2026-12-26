//! What is known about the cluster and how it does: `top`, `rollout`,
//! `version`, `cluster-info`, `api-resources`, `api-versions` and `config`.

use serde_json::{Value, json};

use crate::api::{Cluster, JSON, Query};
use crate::args::{Args, Option_};
use crate::config::Config;
use crate::kinds::{Kind, discover, groups, targets};
use crate::logs::selector;
use crate::print::{self, cell, table};
use crate::{Result, complain, say};

pub const TOP: &[Option_] = &[
    ("all-namespaces", 'A', false),
    ("selector", 'l', true),
    ("containers", ' ', false),
    ("no-headers", ' ', false),
    ("sort-by", ' ', true),
];

pub const ROLLOUT: &[Option_] = &[("watch", 'w', false), ("revision", ' ', true)];

pub const API_RESOURCES: &[Option_] = &[
    ("output", 'o', true),
    ("namespaced", ' ', false),
    ("api-group", ' ', true),
    ("no-headers", ' ', false),
];

pub const OUTPUT: &[Option_] = &[("output", 'o', true), ("client", ' ', false), ("minify", ' ', false)];

/// A quantity such as `250m`, `1536Ki` or `2`.
fn quantity(value: &Value) -> f64 {
    let text = cell(value);
    let end = text.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(text.len());
    let (number, unit) = text.split_at(end);
    let factor = match unit {
        "n" => 1e-9,
        "u" => 1e-6,
        "m" => 1e-3,
        "k" => 1e3,
        "M" => 1e6,
        "G" => 1e9,
        "T" => 1e12,
        "Ki" => 1024.0,
        "Mi" => 1024f64.powi(2),
        "Gi" => 1024f64.powi(3),
        "Ti" => 1024f64.powi(4),
        _ => 1.0,
    };
    number.parse::<f64>().unwrap_or(0.0) * factor
}

pub fn top(cluster: &Cluster, args: &Args) -> Result<i32> {
    let (what, names) = args.rest.split_first().ok_or("top is for `nodes` or `pods`")?;
    let of_nodes = match what.as_str() {
        "node" | "nodes" | "no" => true,
        "pod" | "pods" | "po" => false,
        _ => return Err("top is for `nodes` or `pods`".to_string()),
    };
    let metrics = Kind {
        name: if of_nodes { "nodes" } else { "pods" }.to_string(),
        singular: String::new(),
        short: Vec::new(),
        kind: String::new(),
        group: "metrics.k8s.io".to_string(),
        version: "v1beta1".to_string(),
        namespaced: !of_nodes,
    };
    let namespace = (!args.has("all-namespaces")).then_some(cluster.namespace.as_str());
    let selector: Query =
        args.value("selector").map(|value| ("labelSelector", value.to_string())).into_iter().collect();
    let found =
        cluster.list(&Cluster::path(&metrics, namespace, None), &selector, JSON).map_err(|refused| {
            if refused.missing { "Metrics API not available".to_string() } else { refused.why }
        })?;
    let mut items: Vec<&Value> = found["items"].as_array().into_iter().flatten().collect();
    let name_of = |item: &Value| cell(&item["metadata"]["name"]);
    items.retain(|item| names.is_empty() || names.contains(&name_of(item)));
    if let Some(name) = names.iter().find(|name| !items.iter().any(|item| name_of(item) == **name)) {
        return Err(format!("there are no metrics for {name}"));
    }
    let cpu = |usage: &Value| (quantity(&usage["cpu"]) * 1000.0).ceil();
    let memory = |usage: &Value| quantity(&usage["memory"]) / 1024f64.powi(2);
    let show = |cpu: f64, memory: f64| (format!("{cpu:.0}m"), format!("{:.0}Mi", memory.floor()));

    // The cells, and what to sort by.
    let mut rows: Vec<(Vec<String>, f64, f64)> = Vec::new();
    let header: Vec<&str>;
    if of_nodes {
        header = vec!["NAME", "CPU(cores)", "CPU(%)", "MEMORY(bytes)", "MEMORY(%)"];
        let nodes = cluster.list(&["api", "v1", "nodes"].map(String::from), &selector, JSON)?;
        for item in items {
            let node =
                nodes["items"].as_array().into_iter().flatten().find(|node| name_of(node) == name_of(item));
            let most = node.map(|node| &node["status"]["allocatable"]).unwrap_or(&Value::Null);
            let (used, held) = (cpu(&item["usage"]), memory(&item["usage"]));
            let share = |used: f64, most: f64| {
                if most > 0.0 {
                    format!("{:.0}%", (used * 100.0 / most).floor())
                } else {
                    "<unknown>".to_string()
                }
            };
            let (used_text, held_text) = show(used, held);
            let cells =
                vec![name_of(item), used_text, share(used, cpu(most)), held_text, share(held, memory(most))];
            rows.push((cells, used, held));
        }
    } else {
        let mut names = if args.has("all-namespaces") { vec!["NAMESPACE"] } else { Vec::new() };
        names.extend(if args.has("containers") { vec!["POD", "NAME"] } else { vec!["NAME"] });
        names.extend(["CPU(cores)", "MEMORY(bytes)"]);
        header = names;
        for item in items {
            let containers = item["containers"].as_array().map(Vec::as_slice).unwrap_or_default();
            let mut start = Vec::new();
            if args.has("all-namespaces") {
                start.push(cell(&item["metadata"]["namespace"]));
            }
            start.push(name_of(item));
            let mut add = |container: Option<&Value>, used: f64, held: f64| {
                let (used_text, held_text) = show(used, held);
                let mut cells = start.clone();
                cells.extend(container.map(cell));
                cells.extend([used_text, held_text]);
                rows.push((cells, used, held));
            };
            if args.has("containers") {
                for container in containers {
                    add(Some(&container["name"]), cpu(&container["usage"]), memory(&container["usage"]));
                }
            } else {
                let sum = |of: &dyn Fn(&Value) -> f64| containers.iter().map(|each| of(&each["usage"])).sum();
                add(None, sum(&cpu), sum(&memory));
            }
        }
    }
    match args.value("sort-by") {
        None => rows.sort_by(|a, b| a.0.cmp(&b.0)),
        Some("cpu") => rows.sort_by(|a, b| b.1.total_cmp(&a.1)),
        Some("memory") => rows.sort_by(|a, b| b.2.total_cmp(&a.2)),
        Some(_) => return Err("--sort-by accepts only cpu or memory".to_string()),
    }
    if rows.is_empty() {
        complain("No resources found");
        return Ok(0);
    }
    let mut cells: Vec<Vec<String>> = Vec::new();
    if !args.has("no-headers") {
        cells.push(header.into_iter().map(String::from).collect());
    }
    cells.extend(rows.into_iter().map(|(cells, ..)| cells));
    say(&table(&cells));
    Ok(0)
}

pub fn rollout(cluster: &Cluster, args: &Args) -> Result<i32> {
    let (what, words) = args.rest.split_first().ok_or("rollout needs `status` or `history`")?;
    if what != "status" && what != "history" {
        return Err(format!("rollout has `status` and `history` here, not {what:?}"));
    }
    let targets = targets(cluster, words)?;
    let [target] = targets.as_slice() else { return Err("rollout is for one TYPE/NAME".to_string()) };
    let name = target.name.as_deref().ok_or("rollout is for one TYPE/NAME")?;
    let path = Cluster::path(&target.kind, Some(&cluster.namespace), Some(name));
    let object = cluster.get(&path, &Query::new(), JSON)?;
    match what.as_str() {
        "history" => history(cluster, &target.kind, name, &object),
        _ => {
            let (text, is_done) = progress(&target.kind.name, name, &object)?;
            say(&format!("{text}\n"));
            // It does not wait. The exit code says whether it is done.
            Ok(if is_done { 0 } else { 1 })
        }
    }
}

fn progress(kind: &str, name: &str, object: &Value) -> Result<(String, bool)> {
    let (spec, status) = (&object["spec"], &object["status"]);
    let number = |field: &str| status[field].as_i64().unwrap_or(0);
    if object["metadata"]["generation"].as_i64().unwrap_or(0) > number("observedGeneration") {
        return Ok((format!("Waiting for {kind} spec update to be observed..."), false));
    }
    let wanted = spec["replicas"].as_i64().unwrap_or(1);
    Ok(match kind {
        "deployments" => {
            let conditions = status["conditions"].as_array().into_iter().flatten();
            if conditions.into_iter().any(|condition| condition["reason"] == "ProgressDeadlineExceeded") {
                return Err(format!("deployment {name:?} exceeded its progress deadline"));
            }
            let (updated, all, ready) =
                (number("updatedReplicas"), number("replicas"), number("availableReplicas"));
            let start = format!("Waiting for deployment {name:?} rollout to finish:");
            if updated < wanted {
                (format!("{start} {updated} out of {wanted} new replicas have been updated..."), false)
            } else if all > updated {
                (format!("{start} {} old replicas are pending termination...", all - updated), false)
            } else if ready < updated {
                (format!("{start} {ready} of {updated} updated replicas are available..."), false)
            } else {
                (format!("deployment {name:?} successfully rolled out"), true)
            }
        }
        "daemonsets" => {
            let (updated, wanted) = (number("updatedNumberScheduled"), number("desiredNumberScheduled"));
            let ready = number("numberAvailable");
            let start = format!("Waiting for daemon set {name:?} rollout to finish:");
            if updated < wanted {
                (format!("{start} {updated} out of {wanted} new pods have been updated..."), false)
            } else if ready < wanted {
                (format!("{start} {ready} of {wanted} updated pods are available..."), false)
            } else {
                (format!("daemon set {name:?} successfully rolled out"), true)
            }
        }
        "statefulsets" => {
            let (updated, ready) = (number("updatedReplicas"), number("readyReplicas"));
            if ready < wanted {
                (format!("Waiting for {} pods to be ready...", wanted - ready), false)
            } else if status["updateRevision"] != status["currentRevision"] {
                (
                    format!(
                        "waiting for statefulset rolling update to complete {updated} pods at revision {}...",
                        cell(&status["updateRevision"])
                    ),
                    false,
                )
            } else {
                (
                    format!(
                        "statefulset rolling update complete {ready} pods at revision {}...",
                        cell(&status["currentRevision"])
                    ),
                    true,
                )
            }
        }
        _ => {
            return Err(format!(
                "{kind} have no rollout. It is for deployments, daemonsets and statefulsets"
            ));
        }
    })
}

fn history(cluster: &Cluster, kind: &Kind, name: &str, object: &Value) -> Result<i32> {
    if kind.name != "deployments" {
        return Err("the history is only for deployments here".to_string());
    }
    let sets = ["apis", "apps", "v1", "namespaces", &cluster.namespace, "replicasets"].map(String::from);
    let sets = cluster.list(&sets, &vec![("labelSelector", selector(kind, object)?)], JSON)?;
    let owner = &object["metadata"]["uid"];
    let mut revisions: Vec<(i64, String)> = Vec::new();
    for set in sets["items"].as_array().into_iter().flatten() {
        let metadata = &set["metadata"];
        let owners = metadata["ownerReferences"].as_array().into_iter().flatten();
        if !owners.into_iter().any(|reference| reference["uid"] == *owner) {
            continue;
        }
        let revision =
            cell(&metadata["annotations"]["deployment.kubernetes.io/revision"]).parse().unwrap_or(0);
        revisions.push((revision, cell(&metadata["annotations"]["kubernetes.io/change-cause"])));
    }
    revisions.sort();
    let mut rows = vec![vec!["REVISION".to_string(), "CHANGE-CAUSE".to_string()]];
    rows.extend(revisions.into_iter().map(|(number, cause)| vec![number.to_string(), cause]));
    say(&format!("{}/{name} \n{}", kind.label(), table(&rows)));
    Ok(0)
}

pub fn version(args: &Args) -> Result<i32> {
    let mine = env!("CARGO_PKG_VERSION");
    let mut all = json!({"clientVersion": {"gitVersion": format!("cellsh-{mine}")}});
    if !args.has("client") {
        let server = Cluster::new(args)?.get(&["version".to_string()], &Query::new(), JSON)?;
        all["serverVersion"] = server;
    }
    match args.value("output") {
        Some("json") => say(&print::json(&all)),
        Some("yaml") => say(&print::yaml(&all)),
        Some(other) => return Err(format!("--output must be 'yaml' or 'json', not {other:?}")),
        None => {
            say(&format!(
                "Client Version: {} (read-only, for cellsh)\n",
                cell(&all["clientVersion"]["gitVersion"])
            ));
            if !args.has("client") {
                say(&format!("Server Version: {}\n", cell(&all["serverVersion"]["gitVersion"])));
            }
        }
    }
    Ok(0)
}

pub fn cluster_info(cluster: &Cluster, args: &Args) -> Result<i32> {
    if !args.rest.is_empty() {
        return Err("cluster-info takes no arguments here".to_string());
    }
    cluster.get(&["version".to_string()], &Query::new(), JSON)?;
    say(&format!("Kubernetes control plane is running at {}\n", cluster.server()));
    Ok(0)
}

pub fn api_resources(cluster: &Cluster, args: &Args) -> Result<i32> {
    let mut kinds = discover(cluster)?;
    kinds.retain(|kind| {
        args.value("namespaced").is_none_or(|_| kind.namespaced == args.has("namespaced"))
            && args.value("api-group").is_none_or(|group| kind.group == group)
    });
    kinds.sort_by(|a, b| (&a.group, &a.name).cmp(&(&b.group, &b.name)));
    if args.value("output") == Some("name") {
        let full = |kind: &Kind| match kind.group.as_str() {
            "" => format!("{}\n", kind.name),
            group => format!("{}.{group}\n", kind.name),
        };
        say(&kinds.iter().map(full).collect::<String>());
        return Ok(0);
    }
    if let Some(other) = args.value("output").filter(|output| *output != "wide") {
        return Err(format!("--output {other} is not available"));
    }
    let mut rows = Vec::new();
    if !args.has("no-headers") {
        rows.push(["NAME", "SHORTNAMES", "APIVERSION", "NAMESPACED", "KIND"].map(String::from).to_vec());
    }
    rows.extend(kinds.iter().map(|kind| {
        let row = [
            &kind.name,
            &kind.short.join(","),
            &kind.api_version(),
            &kind.namespaced.to_string(),
            &kind.kind,
        ];
        row.map(String::from).to_vec()
    }));
    say(&table(&rows));
    Ok(0)
}

pub fn api_versions(cluster: &Cluster) -> Result<i32> {
    let mut all = Vec::new();
    for api in ["api", "apis"] {
        for group in groups(cluster, api)?["items"].as_array().into_iter().flatten() {
            for version in group["versions"].as_array().into_iter().flatten() {
                let version = cell(&version["version"]);
                all.push(match group["metadata"]["name"].as_str() {
                    Some(name) if !name.is_empty() => format!("{name}/{version}\n"),
                    _ => format!("{version}\n"),
                });
            }
        }
    }
    all.sort();
    say(&all.concat());
    Ok(0)
}

pub fn config(args: &Args) -> Result<i32> {
    let config = Config::read(args)?;
    match args.rest.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["view"] => match args.value("output") {
            Some("json") => say(&print::json(&config.file)),
            Some("yaml") | None => say(&print::yaml(&config.file)),
            Some(other) => return Err(format!("--output {other} is not available")),
        },
        ["current-context"] if config.context.is_empty() => {
            return Err("current-context is not set".to_string());
        }
        ["current-context"] => say(&format!("{}\n", config.context)),
        ["get-contexts"] => {
            let mut rows = vec![["CURRENT", "NAME", "CLUSTER", "NAMESPACE"].map(String::from).to_vec()];
            for entry in config.file["contexts"].as_array().into_iter().flatten() {
                let is_current = entry["name"] == config.context.as_str();
                let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
                rows.push(vec![
                    if is_current { "*" } else { "" }.to_string(),
                    text(&entry["name"]),
                    text(&entry["context"]["cluster"]),
                    text(&entry["context"]["namespace"]),
                ]);
            }
            say(&table(&rows));
        }
        _ => {
            return Err(
                "config has `view`, `current-context` and `get-contexts` here. To change something, edit \
                 ~/.kube/config"
                    .to_string(),
            );
        }
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantities() {
        for (text, number) in [
            ("250m", 0.25),
            ("2", 2.0),
            ("1536Ki", 1_572_864.0),
            ("12345678n", 0.012_345_678),
            ("1.5Gi", 1_610_612_736.0),
        ] {
            assert!((quantity(&json!(text)) - number).abs() < 1e-9 * number.max(1.0), "{text}");
        }
    }

    #[test]
    fn a_rollout_is_judged_by_its_numbers() {
        let mut object = json!({"metadata": {"generation": 2}, "spec": {"replicas": 3},
            "status": {"observedGeneration": 2, "updatedReplicas": 3, "replicas": 3, "availableReplicas": 3}});
        assert!(progress("deployments", "web", &object).unwrap().1);
        for (field, value, text) in [
            ("availableReplicas", 1, "1 of 3 updated replicas"),
            ("replicas", 4, "1 old replicas"),
            ("updatedReplicas", 2, "2 out of 3 new"),
            ("observedGeneration", 1, "to be observed"),
        ] {
            object["status"][field] = value.into();
            let (said, is_done) = progress("deployments", "web", &object).unwrap();
            assert!(said.contains(text) && !is_done, "{said}");
        }
        assert!(progress("services", "web", &json!({})).is_err());
    }
}
