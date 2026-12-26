//! The kinds of objects, by the names that people use for them.

use serde_json::Value;

use crate::Result;
use crate::api::{Cluster, Query};

#[derive(Clone, Debug, PartialEq)]
pub struct Kind {
    /// As in an address, such as `pods`.
    pub name: String,
    pub singular: String,
    pub short: Vec<String>,
    pub kind: String,
    /// Empty for the oldest kinds.
    pub group: String,
    pub version: String,
    pub namespaced: bool,
}

/// Those that every cluster has, so that they need not be asked for: the name, the short names,
/// the kind, and N if they are in a namespace.
const USUAL: &[(&str, &str)] = &[
    (
        "/v1",
        "pods po Pod N;services svc Service N;endpoints ep Endpoints N;events ev Event N;\
         configmaps cm ConfigMap N;secrets - Secret N;persistentvolumeclaims pvc PersistentVolumeClaim N;\
         replicationcontrollers rc ReplicationController N;resourcequotas quota ResourceQuota N;\
         limitranges limits LimitRange N;serviceaccounts sa ServiceAccount N;nodes no Node -;\
         namespaces ns Namespace -;persistentvolumes pv PersistentVolume -",
    ),
    (
        "apps/v1",
        "deployments deploy Deployment N;replicasets rs ReplicaSet N;daemonsets ds DaemonSet N;\
         statefulsets sts StatefulSet N",
    ),
    ("batch/v1", "jobs - Job N;cronjobs cj CronJob N"),
    ("autoscaling/v2", "horizontalpodautoscalers hpa HorizontalPodAutoscaler N"),
    (
        "networking.k8s.io/v1",
        "ingresses ing Ingress N;networkpolicies netpol NetworkPolicy N;ingressclasses - IngressClass -",
    ),
    ("policy/v1", "poddisruptionbudgets pdb PodDisruptionBudget N"),
    ("storage.k8s.io/v1", "storageclasses sc StorageClass -"),
    (
        "rbac.authorization.k8s.io/v1",
        "roles - Role N;rolebindings - RoleBinding N;clusterroles - ClusterRole -;\
         clusterrolebindings - ClusterRoleBinding -",
    ),
    ("apiextensions.k8s.io/v1", "customresourcedefinitions crd,crds CustomResourceDefinition -"),
];

/// What `all` stands for.
const ALL: &[&str] = &[
    "pods",
    "replicationcontrollers",
    "services",
    "daemonsets",
    "deployments",
    "replicasets",
    "statefulsets",
    "horizontalpodautoscalers",
    "cronjobs",
    "jobs",
];

impl Kind {
    /// Whether a person can mean this one, with or without its group.
    fn is_called(&self, wanted: &str) -> bool {
        let (name, group) = wanted.split_once('.').unwrap_or((wanted, ""));
        let full = format!("{}.{}", self.version, self.group);
        (name == self.name || name == self.singular || self.short.iter().any(|short| short == name))
            && (group.is_empty() || group == self.group || group == full.trim_end_matches('.'))
    }

    /// Such as `pod` or `deployment.apps`.
    pub fn label(&self) -> String {
        if self.group.is_empty() {
            self.singular.clone()
        } else {
            format!("{}.{}", self.singular, self.group)
        }
    }

    pub fn api_version(&self) -> String {
        if self.group.is_empty() { self.version.clone() } else { format!("{}/{}", self.group, self.version) }
    }
}

pub fn usual() -> Vec<Kind> {
    let mut all = Vec::new();
    for (api, kinds) in USUAL {
        let (group, version) = api.split_once('/').expect("each has both");
        for kind in kinds.split(';') {
            let words: Vec<&str> = kind.split_whitespace().collect();
            all.push(Kind {
                name: words[0].to_string(),
                singular: words[2].to_lowercase(),
                short: words[1].split(',').filter(|short| *short != "-").map(String::from).collect(),
                kind: words[2].to_string(),
                group: group.to_string(),
                version: version.to_string(),
                namespaced: words[3] == "N",
            });
        }
    }
    all
}

/// All kinds that the cluster has, each in the version that it prefers.
pub fn discover(cluster: &Cluster) -> Result<Vec<Kind>> {
    let mut all = Vec::new();
    for api in ["api", "apis"] {
        collect(&groups(cluster, api)?, &mut all);
    }
    Ok(all)
}

/// Everything the cluster offers below `/api` or `/apis`, in one answer.
pub fn groups(cluster: &Cluster, api: &str) -> Result<Value> {
    let form = |version: &str| {
        format!("application/json;g=apidiscovery.k8s.io;v={version};as=APIGroupDiscoveryList")
    };
    let accept = format!("{},{}", form("v2"), form("v2beta1"));
    let groups = cluster.get(&[api.to_string()], &Query::new(), &accept)?;
    if groups["kind"] != "APIGroupDiscoveryList" {
        return Err(
            "the cluster is too old to say which kinds of objects it has. Kubernetes 1.27 can".to_string()
        );
    }
    Ok(groups)
}

fn collect(groups: &Value, all: &mut Vec<Kind>) {
    let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    for group in list(&groups["items"]) {
        let name = text(&group["metadata"]["name"]);
        for version in list(&group["versions"]) {
            for found in list(&version["resources"]) {
                let kind = Kind {
                    name: text(&found["resource"]),
                    singular: text(&found["singularResource"]),
                    short: list(&found["shortNames"]).iter().map(text).collect(),
                    kind: text(&found["responseKind"]["kind"]),
                    group: name.clone(),
                    version: text(&version["version"]),
                    namespaced: found["scope"] == "Namespaced",
                };
                let readable = list(&found["verbs"]).iter().any(|verb| verb == "get" || verb == "list");
                if readable
                    && !all.iter().any(|known| (&known.name, &known.group) == (&kind.name, &kind.group))
                {
                    all.push(kind);
                }
            }
        }
    }
}

/// The kinds for a text such as `po,svc`.
pub fn find(cluster: &Cluster, names: &str) -> Result<Vec<Kind>> {
    let usual = usual();
    let mut discovered = None;
    let mut found: Vec<Kind> = Vec::new();
    for name in names.split(',').filter(|name| !name.is_empty()) {
        let name = name.to_lowercase();
        if name == "all" {
            found.extend(ALL.iter().filter_map(|all| usual.iter().find(|kind| kind.name == *all)).cloned());
            continue;
        }
        if let Some(kind) = usual.iter().find(|kind| kind.is_called(&name)) {
            found.push(kind.clone());
            continue;
        }
        if discovered.is_none() {
            discovered = Some(discover(cluster)?);
        }
        let kind = discovered.iter().flatten().find(|kind| kind.is_called(&name));
        found.push(kind.ok_or_else(|| format!("the server doesn't have a resource type {name:?}"))?.clone());
    }
    Ok(found)
}

pub struct Target {
    pub kind: Kind,
    pub name: Option<String>,
}

/// What `pods`, `pod a b`, `pod/a svc/b` and `pods,svc` are about.
pub fn targets(cluster: &Cluster, words: &[String]) -> Result<Vec<Target>> {
    let mut targets = Vec::new();
    if words.iter().any(|word| word.contains('/')) {
        for word in words {
            let parts: Vec<&str> = word.split('/').collect();
            let [kind, name] = parts[..] else {
                return Err("either all arguments have the form TYPE/NAME, or none has".to_string());
            };
            if name.is_empty() {
                return Err(format!("{word:?} has no name after the slash"));
            }
            for kind in find(cluster, kind)? {
                targets.push(Target { kind, name: Some(name.to_string()) });
            }
        }
        return Ok(targets);
    }
    let Some((kinds, names)) = words.split_first() else {
        return Err(
            "you must specify the type of resource, such as pods. `kubectl api-resources` shows them"
                .to_string(),
        );
    };
    for kind in find(cluster, kinds)? {
        if names.is_empty() {
            targets.push(Target { kind, name: None });
            continue;
        }
        targets.extend(names.iter().map(|name| Target { kind: kind.clone(), name: Some(name.clone()) }));
    }
    Ok(targets)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_have_many_names() {
        let usual = usual();
        for (wanted, label) in [
            ("po", "pod"),
            ("services", "service"),
            ("deploy", "deployment.apps"),
            ("deployments.apps", "deployment.apps"),
            ("deployment.v1.apps", "deployment.apps"),
            ("crds", "customresourcedefinition.apiextensions.k8s.io"),
        ] {
            let kind = usual.iter().find(|kind| kind.is_called(wanted)).unwrap();
            assert_eq!(kind.label(), label);
        }
        assert!(!usual.iter().any(|kind| kind.is_called("pods.other.io") || kind.is_called("-")));
        assert_eq!(ALL.iter().filter(|all| usual.iter().any(|kind| kind.name == **all)).count(), ALL.len());
    }
}
