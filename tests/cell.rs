//! kubectl in a real cell with the rules that it comes with. The cluster is
//! made up, on this machine. No test can reach a real one: each has a folder
//! of its own, with rules for the made-up address only.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tempfile::TempDir;

const TOKEN: &str = "a-token-that-stays-outside";

struct Test {
    folder: TempDir,
    server: String,
    /// The first line of each request, without the version.
    asked: Arc<Mutex<Vec<String>>>,
}

fn pod(name: &str, containers: &[&str]) -> Value {
    let containers: Vec<Value> =
        containers.iter().map(|name| json!({"name": name, "image": "nginx"})).collect();
    json!({"apiVersion": "v1", "kind": "Pod",
        "metadata": {"name": name, "namespace": "shop", "uid": name, "labels": {"app": "web"},
            "managedFields": [{"manager": "x"}], "creationTimestamp": "2026-12-01T10:00:00Z"},
        "spec": {"containers": containers},
        "status": {"phase": "Running", "conditions": [{"type": "Ready", "status": "True"}]}})
}

fn table(rows: &[(&str, &str, i64)]) -> Value {
    let rows: Vec<Value> = rows
        .iter()
        .map(|(name, status, restarts)| {
            json!({"cells": [name, "1/1", status, restarts, "5d", "10.1.0.7"],
                "object": {"metadata": {"name": name, "namespace": "shop", "labels": {"app": "web"}},
                    "status": {"restarts": restarts}}})
        })
        .collect();
    json!({"kind": "Table", "apiVersion": "meta.k8s.io/v1", "metadata": {"resourceVersion": "100"},
        "columnDefinitions": [
            {"name": "Name", "format": "name", "priority": 0}, {"name": "Ready", "format": "", "priority": 0},
            {"name": "Status", "format": "", "priority": 0}, {"name": "Restarts", "format": "", "priority": 0},
            {"name": "Age", "format": "", "priority": 0}, {"name": "IP", "format": "", "priority": 1}],
        "rows": rows})
}

fn answer(target: &str, wants_table: bool) -> (u16, String) {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let deployment = json!({"apiVersion": "apps/v1", "kind": "Deployment",
        "metadata": {"name": "web", "uid": "d1", "generation": 1, "namespace": "shop"},
        "spec": {"replicas": 2, "selector": {"matchLabels": {"app": "web"}}},
        "status": {"observedGeneration": 1, "updatedReplicas": 2, "replicas": 2, "availableReplicas": 1}});
    let pods = "/api/v1/namespaces/shop/pods";
    let found = match path {
        "/version" => json!({"gitVersion": "v1.33.1", "major": "1", "minor": "33"}),
        "/api" => json!({"kind": "APIGroupDiscoveryList", "items": [{"metadata": {}, "versions": [
            {"version": "v1", "resources": [{"resource": "pods", "responseKind": {"kind": "Pod"},
                "scope": "Namespaced", "singularResource": "pod", "shortNames": ["po"], "verbs": ["get", "list"]}]}]}]}),
        "/apis" => {
            json!({"kind": "APIGroupDiscoveryList", "items": [{"metadata": {"name": "pumps.io"}, "versions": [
            {"version": "v1", "resources": [{"resource": "pumps", "responseKind": {"kind": "Pump"},
                "scope": "Namespaced", "singularResource": "pump", "verbs": ["get", "list"]}]}]}]})
        }
        "/apis/pumps.io/v1/namespaces/shop/pumps/p1" => {
            json!({"apiVersion": "pumps.io/v1", "kind": "Pump", "metadata": {"name": "p1"}, "spec": {"rpm": 900}})
        }
        _ if path == pods && query.contains("watch=true") => {
            let events = [("ADDED", "web-3", "Pending"), ("MODIFIED", "web-3", "Running")];
            let lines = events.map(|(kind, name, status)| {
                json!({"type": kind, "object": table(&[(name, status, 0)])}).to_string() + "\n"
            });
            return (200, lines.concat());
        }
        _ if path == pods && query.contains("labelSelector=app%3Dnone") && wants_table => table(&[]),
        _ if path == pods && wants_table && query.contains("continue=more") => {
            table(&[("web-2", "Running", 14)])
        }
        _ if path == pods && wants_table => {
            let mut first = table(&[("web-10", "CrashLoopBackOff", 20)]);
            first["metadata"]["continue"] = "more".into();
            first
        }
        _ if path == pods => {
            json!({"kind": "PodList", "apiVersion": "v1", "metadata": {"resourceVersion": "100"},
            "items": [pod("web-1", &["app", "proxy"]), pod("web-2", &["app"])]})
        }
        "/api/v1/pods" => table(&[("web-2", "Running", 14)]),
        "/api/v1/namespaces/shop/pods/web-1" if wants_table => table(&[("web-1", "Running", 0)]),
        "/api/v1/namespaces/shop/pods/web-1" => pod("web-1", &["app", "proxy"]),
        "/api/v1/namespaces/shop/pods/web-1/log" | "/api/v1/namespaces/shop/pods/web-2/log" => {
            return (200, format!("one {query}\ntwo\n"));
        }
        "/api/v1/namespaces/shop/services" => json!({"kind": "Table", "metadata": {},
            "columnDefinitions": [{"name": "Name", "format": "name"}, {"name": "Type"}],
            "rows": [{"cells": ["web", "ClusterIP"], "object": {"metadata": {"name": "web", "namespace": "shop"}}}]}),
        "/api/v1/namespaces/shop/events" => json!({"kind": "Table", "metadata": {},
            "columnDefinitions": [{"name": "Last Seen"}, {"name": "Reason"}],
            "rows": [
                {"cells": ["1m", "BackOff"], "object": {"lastTimestamp": "2026-12-26T10:05:00Z"}},
                {"cells": ["9m", "Pulled"], "object": {"lastTimestamp": "2026-12-26T09:57:00Z"}}]}),
        "/apis/apps/v1/namespaces/shop/deployments/web" => deployment,
        "/apis/apps/v1/namespaces/shop/replicasets" => json!({"items": [
            {"metadata": {"name": "r2", "ownerReferences": [{"uid": "d1"}],
                "annotations": {"deployment.kubernetes.io/revision": "2", "kubernetes.io/change-cause": "newer"}}},
            {"metadata": {"name": "r1", "ownerReferences": [{"uid": "d1"}],
                "annotations": {"deployment.kubernetes.io/revision": "1"}}},
            {"metadata": {"name": "x", "ownerReferences": [{"uid": "other"}]}}]}),
        "/apis/metrics.k8s.io/v1beta1/nodes" => {
            json!({"items": [{"metadata": {"name": "n1"}, "usage": {"cpu": "500000000n", "memory": "1048576Ki"}}]})
        }
        "/api/v1/nodes" => json!({"items": [{"metadata": {"name": "n1"},
            "status": {"allocatable": {"cpu": "2", "memory": "4Gi"}}}]}),
        "/apis/metrics.k8s.io/v1beta1/namespaces/shop/pods" => {
            json!({"items": [{"metadata": {"name": "web-1"},
            "containers": [{"name": "app", "usage": {"cpu": "12m", "memory": "20Mi"}},
                {"name": "proxy", "usage": {"cpu": "1500u", "memory": "4Mi"}}]}]})
        }
        _ => {
            let name = path.rsplit('/').next().unwrap();
            let status = json!({"kind": "Status", "status": "Failure", "reason": "NotFound",
                "message": format!("pods {name:?} not found"), "code": 404});
            return (404, status.to_string());
        }
    };
    (200, found.to_string())
}

/// The made-up cluster. It writes down everything that arrives, and knows
/// nobody without the token.
fn cluster(asked: Arc<Mutex<Vec<String>>>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut lines = Vec::new();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                lines.push(line.trim().to_string());
            }
            let Some(first) = lines.first() else { continue };
            let words: Vec<&str> = first.split(' ').collect();
            asked.lock().unwrap().push(words[..2].join(" "));
            let has = |text: &str| lines.iter().any(|line| line.to_lowercase().contains(text));
            let (status, body) = if !has(&format!("authorization: bearer {TOKEN}")) {
                (401, json!({"reason": "Unauthorized", "message": "Unauthorized"}).to_string())
            } else if words[0] != "GET" {
                (500, "this would have changed something".to_string())
            } else {
                answer(words[1], has("as=table"))
            };
            let length = body.len();
            let _ = write!(
                stream,
                "HTTP/1.1 {status} x\r\ncontent-type: application/json\r\ncontent-length: {length}\r\nconnection: close\r\n\r\n{body}"
            );
        }
    });
    port
}

impl Test {
    fn new() -> Self {
        let asked = Arc::default();
        let port = cluster(Arc::clone(&asked));
        let test =
            Test { folder: tempfile::tempdir().unwrap(), server: format!("http://127.0.0.1:{port}"), asked };
        test.ok(&["new", "work"], "");
        test.ok(&["login", "add", "cluster", &test.server, "--token"], TOKEN);
        // The part of the README that a person writes.
        let common = format!(
            "site cluster {}\n  local\n  login cluster\n\nnever POST or PUT or PATCH or DELETE cluster /*\n",
            test.server
        );
        let rules = test.path("data/cellsh/cells/work/rules/common.rules");
        std::fs::write(rules, common).unwrap();
        test.ok(&["rules", "apply", "work"], "");
        let (key, package) = (test.path("key"), test.path("kubectl.bank"));
        let build = concat!(env!("CARGO_MANIFEST_DIR"), "/package/build.sh");
        let program = std::env::var("CELLSH").expect("CELLSH has to say where cellsh is");
        let output = test
            .command(build)
            .args([&program, key.to_str().unwrap(), "1.0.0", package.to_str().unwrap()])
            .output();
        let said = text(&output.unwrap().stdout);
        let publisher =
            said.split("--publisher ").nth(1).unwrap().split_whitespace().next().unwrap().to_string();
        let said = test
            .ok(&["install", "work", package.to_str().unwrap(), "--publisher", &publisher, "--rules"], "");
        assert!(said.contains("The rules are in"), "{said}");
        let config = format!(
            "clusters:\n- name: main\n  cluster: {{server: '{}'}}\ncontexts:\n- name: main\n  context: {{cluster: main, \
             namespace: shop}}\ncurrent-context: main\n",
            test.server
        );
        test.work(&format!("mkdir -p ~/.kube; echo {} > ~/.kube/config", quote(&config)));
        test
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    /// Nothing of the person's own is seen: no settings and no KUBECONFIG.
    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command.env_clear().env("PATH", std::env::var("PATH").unwrap()).env("HOME", self.folder.path());
        for (name, folder) in [("CONFIG", "config"), ("DATA", "data"), ("STATE", "state")] {
            command.env(format!("XDG_{name}_HOME"), self.path(folder));
        }
        command.env("XDG_RUNTIME_DIR", self.folder.path());
        command
    }

    fn ok(&self, args: &[&str], input: &str) -> String {
        let program = std::env::var("CELLSH").expect("CELLSH has to say where cellsh is");
        let mut command = self.command(&program);
        command.args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = command.spawn().unwrap();
        let _ = writeln!(child.stdin.take().unwrap(), "{input}");
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{args:?}: {}", text(&output.stderr));
        text(&output.stdout)
    }

    fn work(&self, command: &str) -> Output {
        let program = std::env::var("CELLSH").expect("CELLSH has to say where cellsh is");
        self.command(&program).args(["work", "-c", command]).stdin(Stdio::null()).output().unwrap()
    }

    /// What `kubectl` writes, and what it complains about.
    fn kubectl(&self, args: &str) -> (String, String, i32) {
        let output = self.work(&format!("kubectl {args}"));
        (text(&output.stdout), text(&output.stderr), output.status.code().unwrap())
    }

    fn says(&self, args: &str) -> String {
        let (out, errors, code) = self.kubectl(args);
        assert_eq!(code, 0, "{args}: {errors}");
        out
    }

    fn asked(&self) -> Vec<String> {
        std::mem::take(&mut self.asked.lock().unwrap())
    }
}

fn quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn objects_are_shown_as_kubectl_does() {
    let test = Test::new();
    // In two parts, which become one table.
    assert_eq!(
        test.says("get pods"),
        "NAME     READY   STATUS             RESTARTS   AGE\n\
         web-10   1/1     CrashLoopBackOff   20         5d\n\
         web-2    1/1     Running            14         5d\n"
    );
    assert_eq!(test.asked()[1], "GET /api/v1/namespaces/shop/pods?limit=500&continue=more");
    assert_eq!(
        test.says("get po -A -owide --no-headers --show-labels"),
        "shop   web-2   1/1   Running   14    5d    10.1.0.7   app=web\n"
    );
    assert_eq!(test.asked(), ["GET /api/v1/pods?limit=500"]);
    let wide = test.says("get po -owide --show-labels -L app");
    assert!(
        wide.starts_with("NAME     READY   STATUS             RESTARTS   AGE   IP         APP   LABELS\n"),
        "{wide}"
    );
    assert!(wide.contains("5d    10.1.0.7   web   app=web\n"), "{wide}");
    assert!(test.says("get pods --sort-by=.status.restarts").contains("AGE\nweb-2 "));
    let both = test.says("get svc,po");
    assert!(
        both.starts_with(
            "NAME          TYPE
service/web   ClusterIP

NAME         READY"
        ),
        "{both}"
    );
    assert!(test.says("get pod/web-1").contains("pod/web-1   1/1"));
}

#[test]
fn objects_have_other_forms() {
    let test = Test::new();
    assert_eq!(test.says("get pods -o name"), "pod/web-1\npod/web-2\n");
    assert_eq!(test.says("get pods -o jsonpath='{.items[*].metadata.name}'"), "web-1 web-2");
    assert_eq!(
        test.says("get pods -o custom-columns=NAME:.metadata.name,READY:'.status.conditions[?(@.type==\"Ready\")].status',X:.x"),
        "NAME    READY   X\nweb-1   True    <none>\nweb-2   True    <none>\n"
    );
    let one: Value = serde_json::from_str(&test.says("get pod web-1 -o json")).unwrap();
    assert_eq!((&one["kind"], one["metadata"].get("managedFields")), (&json!("Pod"), None));
    let list: Value = serde_json::from_str(&test.says("get pods -o json")).unwrap();
    assert_eq!((&list["kind"], &list["items"][1]["kind"]), (&json!("List"), &json!("Pod")));
    let yaml = test.says("get deploy web -o yaml");
    assert!(
        yaml.starts_with("apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  generation: 1\n"),
        "{yaml}"
    );
    // A kind that was added to the cluster.
    test.asked();
    assert_eq!(test.says("get pump p1 -o jsonpath={.spec.rpm}"), "900");
    assert_eq!(test.asked(), ["GET /api", "GET /apis", "GET /apis/pumps.io/v1/namespaces/shop/pumps/p1"]);
    assert_eq!(test.says("get pods web-1 -o jsonpath={.metadata.name} --context main"), "web-1");
}

#[test]
fn what_goes_wrong_is_told() {
    let test = Test::new();
    let not_found = "Error from server (NotFound): pods \"nope\" not found\n";
    assert_eq!(test.kubectl("get pod nope"), (String::new(), not_found.to_string(), 1));
    assert_eq!(test.kubectl("get pod nope --ignore-not-found"), (String::new(), String::new(), 0));
    let (out, errors, code) = test.kubectl("get pod web-1 nope");
    assert!(out.contains("web-1") && errors == not_found && code == 1, "{out} {errors}");
    let none = "No resources found in shop namespace.\n";
    assert_eq!(test.kubectl("get pods -l app=none"), (String::new(), none.to_string(), 0));
    for (args, error) in [
        ("get", "must specify the type"),
        ("get things", "doesn't have a resource type"),
        ("get pods -o xml", "output format"),
        ("get pod/web-1/log", "TYPE/NAME"),
        ("get pod ..", "cannot be a name"),
        ("get pods --context other", "does not exist"),
        ("wait pod/x", "is not built here"),
        ("foo", "unknown command"),
        ("get pods -n x --server http://127.0.0.1:1", "not allowed from here"),
    ] {
        let (out, errors, code) = test.kubectl(args);
        assert!(out.is_empty() && errors.contains(error) && code == 1, "{args}: {out} {errors}");
    }
}

#[test]
fn a_change_is_an_error_and_nothing_is_sent() {
    let test = Test::new();
    for args in [
        "delete pod web-1",
        "-n shop delete pod web-1",
        "--unknown apply -f x.yaml",
        "create deployment x --image=y",
        "scale deploy/web --replicas=0",
        "rollout restart deploy/web",
        "rollout undo deploy/web",
        "exec web-1 -- rm -rf /",
        "drain n1 --force",
        "patch pod web-1 -p {}",
        "edit deploy/web",
        "run x --image=y",
        "cp a web-1:/b",
        "port-forward web-1 80",
        "proxy",
        "label pod web-1 a=b",
        "annotate pod web-1 a=b",
        "taint nodes n1 a=b:NoSchedule",
        "cordon n1",
        "uncordon n1",
        "replace -f x",
        "set image deploy/web a=b",
        "expose pod web-1",
        "autoscale deploy web",
        "attach web-1",
        "debug web-1",
        "certificate approve x",
    ] {
        let (out, errors, code) = test.kubectl(args);
        assert!(
            out.is_empty() && errors.contains("read-only here. Nothing was sent") && code == 1,
            "{args}: {errors}"
        );
    }
    assert_eq!(test.asked(), Vec::<String>::new());
}

#[test]
fn the_rules_hold_also_without_kubectl() {
    let test = Test::new();
    // Another program with the same bytes has no rules, and neither has wget.
    test.work("cat /usr/bin/kubectl > /mine; /mine get pods");
    test.work(&format!("wget -q --method DELETE {}/api/v1/namespaces/shop/pods/web-1", test.server));
    // kubectl itself may not see secrets.
    for args in ["get secrets", "get secrets -A", "get secret x -o yaml", "describe secret x"] {
        assert!(test.kubectl(args).1.contains("not allowed from here"), "{args}");
    }
    assert_eq!(test.asked(), Vec::<String>::new());
    // Nobody can write a rule that would change the cluster.
    let rules = test.path("data/cellsh/cells/work/rules/kubectl.rules");
    let before = std::fs::read_to_string(&rules).unwrap();
    std::fs::write(&rules, before + "\nallow DELETE cluster /api/v1/namespaces/shop/pods/web-1\n").unwrap();
    let program = std::env::var("CELLSH").unwrap();
    let output = test.command(&program).args(["rules", "apply", "work"]).output().unwrap();
    assert!(!output.status.success() && text(&output.stderr).contains("breaks a promise"), "{output:?}");
}

#[test]
fn the_login_is_never_in_the_cell() {
    let test = Test::new();
    let output = test.work("kubectl get pods -o yaml; kubectl config view; declare -p; find / -name '*'; rg -uuu stays-outside /");
    let all = text(&output.stdout) + &text(&output.stderr);
    assert!(all.contains("web-1") && !all.contains(TOKEN), "{all}");
    assert!(!test.ok(&["log", "work"], "").contains(TOKEN));
    // It cannot be brought in either.
    for args in ["get pods --token abc", "get pods --client-key=x", "--insecure-skip-tls-verify get pods"] {
        assert!(test.kubectl(args).1.contains("keeps the login outside"), "{args}");
    }
    test.asked();
    test.work("echo 'users: [{name: a, user: {token: abc123}}]' > /bad");
    let (_, errors, code) = test.kubectl("get pods --kubeconfig /bad");
    assert!(errors.contains("must not be in a cell") && !errors.contains("abc123") && code == 1, "{errors}");
    assert_eq!(test.asked(), Vec::<String>::new());
}

#[test]
fn logs_are_read() {
    let test = Test::new();
    let (out, errors, _) = test.kubectl("logs web-1 --tail=5 --since 1h -p");
    assert_eq!(out, "one previous=true&tailLines=5&sinceSeconds=3600&container=app\ntwo\n");
    assert_eq!(errors, "Defaulted container \"app\" out of: app, proxy\n");
    assert_eq!(test.says("logs -f web-1 -c proxy"), "one follow=true&container=proxy\ntwo\n");
    assert!(test.kubectl("logs web-1 -c nope").1.contains("is not valid for pod web-1"));
    let (out, errors, _) = test.kubectl("logs deploy/web --prefix");
    assert!(
        out.starts_with("[pod/web-1/app] one ") && errors.contains("Found 2 pods, using pod/web-1"),
        "{errors}"
    );
    assert_eq!(test.says("logs -l app=web --all-containers").lines().count(), 6);
}

#[test]
fn the_state_of_things_is_shown() {
    let test = Test::new();
    assert_eq!(
        test.says("top nodes"),
        "NAME   CPU(cores)   CPU(%)   MEMORY(bytes)   MEMORY(%)\nn1     500m         25%      1024Mi          25%\n"
    );
    assert_eq!(test.says("top pods"), "NAME    CPU(cores)   MEMORY(bytes)\nweb-1   14m          24Mi\n");
    assert_eq!(test.says("events"), "LAST SEEN   REASON\n9m          Pulled\n1m          BackOff\n");
    let (out, _, code) = test.kubectl("rollout status deploy/web");
    assert_eq!(
        (out.as_str(), code),
        ("Waiting for deployment \"web\" rollout to finish: 1 of 2 updated replicas are available...\n", 1)
    );
    assert!(test.says("rollout history deploy/web").contains("1          <none>\n2          newer\n"));
    let described = test.says("describe pod web-1");
    assert!(described.contains("Name:         web-1\n") && described.contains("BackOff"), "{described}");
    assert_eq!(
        test.says("api-resources"),
        "NAME    SHORTNAMES   APIVERSION    NAMESPACED   KIND
\
         pods    po           v1            true         Pod
\
         pumps                pumps.io/v1   true         Pump
"
    );
    assert_eq!(test.says("api-versions"), "pumps.io/v1\nv1\n");
    assert!(test.says("version").contains("Server Version: v1.33.1"));
    assert_eq!(test.says("config current-context"), "main\n");
    assert_eq!(
        test.says("get pods -w").lines().skip(3).collect::<Vec<_>>(),
        [
            "web-3    1/1     Pending            0          5d",
            "web-3    1/1     Running            0          5d"
        ]
    );
    assert!(test.asked().iter().all(|line| line.starts_with("GET ")));
}
