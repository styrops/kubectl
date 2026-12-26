//! kubectl for a cell: looks at a Kubernetes cluster and changes nothing.
//!
//! It can only send GET, and only through the membrane, which adds the login
//! after the program has let go of the request.

mod api;
mod args;
mod config;
mod describe;
mod get;
mod jsonpath;
mod kinds;
mod logs;
mod print;
mod status;

use std::io::{self, Write};
use std::process::ExitCode;

use api::Cluster;

pub type Result<T, E = String> = std::result::Result<T, E>;

const USAGE: &str =
    "kubectl looks at a Kubernetes cluster from a cell. It is read-only: nothing here can change
the cluster.

  get            objects, as in: get pods -A -o wide
  describe       all about an object, with its events
  logs           what a container wrote
  events         what happened, the latest at the end
  top            how much nodes or pods use
  rollout        `status` and `history` of a deployment
  api-resources  which kinds of objects there are
  api-versions   which versions of the API there are
  cluster-info   where the cluster is
  version        of kubectl and the cluster
  config         `view`, `current-context` and `get-contexts`

For all of them: -n NAMESPACE, --context NAME, -s ADDRESS, --kubeconfig FILE";

/// These change the cluster, or can.
const CHANGING: &[&str] = &[
    "annotate",
    "apply",
    "attach",
    "autoscale",
    "certificate",
    "cordon",
    "cp",
    "create",
    "debug",
    "delete",
    "drain",
    "edit",
    "exec",
    "expose",
    "label",
    "patch",
    "port-forward",
    "proxy",
    "replace",
    "run",
    "scale",
    "set",
    "taint",
    "uncordon",
];

/// These change nothing, but are not here.
const NOT_HERE: &[&str] = &["alpha", "auth", "completion", "diff", "explain", "kustomize", "plugin", "wait"];

fn main() -> ExitCode {
    enter_folder();
    match run(std::env::args().skip(1).collect()) {
        Ok(code) => ExitCode::from(code as u8),
        Err(error) => {
            let start = if error.starts_with("Error from server") { "" } else { "error: " };
            complain(&format!("{start}{error}"));
            ExitCode::FAILURE
        }
    }
}

/// A program begins in `/`, and `PWD` says where the shell is.
fn enter_folder() {
    if let Ok(folder) = std::env::var("PWD") {
        let _ = std::env::set_current_dir(folder);
    }
}

fn read_only(command: &str) -> String {
    format!("`kubectl {command}` can change the cluster, and kubectl is read-only here. Nothing was sent")
}

fn run(mut words: Vec<String>) -> Result<i32> {
    let Some(command) = args::command(&mut words) else {
        say(&format!("{USAGE}\n"));
        return Ok(0);
    };
    // Before anything else is looked at.
    if CHANGING.contains(&command.as_str()) {
        return Err(read_only(&command));
    }
    if NOT_HERE.contains(&command.as_str()) {
        return Err(format!("`kubectl {command}` is not built here. `kubectl help` shows what is"));
    }
    let options = match command.as_str() {
        "get" => get::OPTIONS,
        "events" => get::EVENTS,
        "describe" => describe::OPTIONS,
        "logs" => logs::OPTIONS,
        "top" => status::TOP,
        "rollout" => status::ROLLOUT,
        "api-resources" => status::API_RESOURCES,
        "version" | "config" => status::OUTPUT,
        "api-versions" | "cluster-info" => &[],
        "help" => {
            say(&format!("{USAGE}\n"));
            return Ok(0);
        }
        _ => return Err(format!("unknown command {command:?} for \"kubectl\"")),
    };
    let args = args::parse(words, options)?;
    if args.has("help") {
        let names = options.iter().chain(args::GLOBAL).map(|(name, letter, _)| match letter {
            ' ' => format!("  --{name}\n"),
            letter => format!("  -{letter}, --{name}\n"),
        });
        say(&format!("kubectl {command} takes:\n{}", names.collect::<String>()));
        return Ok(0);
    }
    let (command, first) = (command.as_str(), args.rest.first().map(String::as_str));
    if let ("rollout", Some(what @ ("restart" | "undo" | "pause" | "resume"))) = (command, first) {
        return Err(read_only(&format!("rollout {what}")));
    }
    match command {
        "version" => return status::version(&args),
        "config" => return status::config(&args),
        _ => {}
    }
    let cluster = Cluster::new(&args)?;
    match command {
        "get" => get::get(&cluster, &args),
        "events" => get::events(&cluster, &args),
        "describe" => describe::describe(&cluster, &args),
        "logs" => logs::logs(&cluster, &args),
        "top" => status::top(&cluster, &args),
        "rollout" => status::rollout(&cluster, &args),
        "api-resources" => status::api_resources(&cluster, &args),
        "api-versions" => status::api_versions(&cluster),
        _ => status::cluster_info(&cluster, &args),
    }
}

pub fn say(text: &str) {
    say_bytes(text.as_bytes());
}

/// Ends the program if nobody reads any more, as with `| head`.
pub fn say_bytes(bytes: &[u8]) {
    let mut out = io::stdout().lock();
    if out.write_all(bytes).and_then(|()| out.flush()).is_err() {
        std::process::exit(1);
    }
}

pub fn complain(text: &str) {
    let _ = writeln!(io::stderr(), "{text}");
}
