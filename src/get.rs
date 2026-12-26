//! `get` and `events`.

use std::io::{BufRead, BufReader};

use serde_json::{Value, json};

use crate::api::{Cluster, JSON, Query, TABLE};
use crate::args::{Args, Option_};
use crate::jsonpath::{Template, compare};
use crate::kinds::{Kind, Target, targets};
use crate::print::{self, Table, cell, pairs};
use crate::{Result, complain, say};

pub const OPTIONS: &[Option_] = &[
    ("output", 'o', true),
    ("all-namespaces", 'A', false),
    ("selector", 'l', true),
    ("field-selector", ' ', true),
    ("watch", 'w', false),
    ("watch-only", ' ', false),
    ("no-headers", ' ', false),
    ("show-labels", ' ', false),
    ("label-columns", 'L', true),
    ("show-kind", ' ', false),
    ("show-managed-fields", ' ', false),
    ("sort-by", ' ', true),
    ("ignore-not-found", ' ', false),
    ("chunk-size", ' ', true),
];

pub const EVENTS: &[Option_] = &[
    ("output", 'o', true),
    ("all-namespaces", 'A', false),
    ("for", ' ', true),
    ("types", ' ', true),
    ("watch", 'w', false),
    ("no-headers", ' ', false),
];

enum Output {
    Table { wide: bool },
    Json,
    Yaml,
    Name,
    Template(Template),
    Columns(Vec<(String, Template)>),
}

impl Output {
    fn read(args: &Args) -> Result<Output> {
        let text = args.value("output").unwrap_or_default();
        let (form, rest) = text.split_once('=').unwrap_or((text, ""));
        Ok(match form {
            "" => Output::Table { wide: false },
            "wide" => Output::Table { wide: true },
            "json" => Output::Json,
            "yaml" => Output::Yaml,
            "name" => Output::Name,
            "jsonpath" if !rest.is_empty() => Output::Template(Template::parse(rest)?),
            "custom-columns" if !rest.is_empty() => {
                let column = |text: &str| {
                    let (name, path) = text
                        .split_once(':')
                        .ok_or_else(|| format!("custom-columns has the form NAME:PATH, not {text:?}"))?;
                    Ok((name.to_string(), Template::one(path)?))
                };
                Output::Columns(rest.split(',').map(column).collect::<Result<_>>()?)
            }
            "jsonpath" | "custom-columns" => {
                return Err(format!("{form} needs a template, as in {form}=..."));
            }
            _ => {
                return Err(format!(
                    "unable to match a printer suitable for the output format {form:?}. Here are json, yaml, name, \
                     wide, jsonpath and custom-columns"
                ));
            }
        })
    }

    fn accept(&self) -> &'static str {
        if matches!(self, Output::Table { .. }) { TABLE } else { JSON }
    }
}

struct Get<'a> {
    cluster: &'a Cluster,
    args: &'a Args,
    output: Output,
    /// Whether the name of the kind stands before each name.
    with_kind: bool,
}

pub fn get(cluster: &Cluster, args: &Args) -> Result<i32> {
    let targets = targets(cluster, &args.rest)?;
    let all = args.has("all-namespaces");
    let is_selected = args.value("selector").or(args.value("field-selector")).is_some();
    if targets.iter().any(|target| target.name.is_some()) {
        if all {
            return Err("a resource cannot be retrieved by name across all namespaces".to_string());
        }
        if is_selected {
            return Err("a name and a selector cannot be used together".to_string());
        }
    }
    let with_kind = args.has("show-kind")
        || args.rest.iter().any(|word| word.contains('/'))
        || targets.iter().any(|target| target.kind != targets[0].kind);
    let get = Get { cluster, args, output: Output::read(args)?, with_kind };
    if args.has("watch") || args.has("watch-only") {
        let [target] = targets.as_slice() else {
            return Err("you may only specify a single resource type to watch".to_string());
        };
        return get.watch(target);
    }
    match &get.output {
        Output::Table { wide } => get.tables(&targets, *wide),
        _ => get.objects(&targets),
    }
}

impl Get<'_> {
    fn namespace(&self) -> Option<&str> {
        (!self.args.has("all-namespaces")).then_some(self.cluster.namespace.as_str())
    }

    fn query(&self) -> Query {
        let mut query = Query::new();
        for (option, name) in [("selector", "labelSelector"), ("field-selector", "fieldSelector")] {
            query.extend(self.args.value(option).map(|value| (name, value.to_string())));
        }
        query
    }

    /// Asks for each target. What fails is told, and the others go on.
    fn each(
        &self,
        targets: &[Target],
        query: &Query,
        mut found: impl FnMut(&Kind, bool, Value) -> Result<()>,
    ) -> Result<i32> {
        let mut code = 0;
        for target in targets {
            let path = Cluster::path(&target.kind, self.namespace(), target.name.as_deref());
            let accept = self.output.accept();
            let answer = match target.name {
                Some(_) => self.cluster.get(&path, query, accept),
                None => self.cluster.list(&path, query, accept),
            };
            match answer {
                Ok(answer) => found(&target.kind, target.name.is_some(), answer)?,
                Err(refused) if refused.missing && self.args.has("ignore-not-found") => {}
                Err(refused) => {
                    complain(&refused.why);
                    code = 1;
                }
            }
        }
        Ok(code)
    }

    fn tables(&self, targets: &[Target], wide: bool) -> Result<i32> {
        let sort = self.args.value("sort-by").map(Template::one).transpose()?;
        let mut query = self.query();
        if sort.is_some() {
            query.push(("includeObject", "Object".to_string()));
        }
        // One table for each kind, also if there were several names.
        let mut tables: Vec<(Kind, Value)> = Vec::new();
        let code = self.each(targets, &query, |kind, _, answer| {
            let mut answer = as_table(answer);
            match tables.last_mut() {
                Some((known, table)) if known == kind => {
                    if let (Value::Array(rows), Value::Array(more)) =
                        (&mut table["rows"], answer["rows"].take())
                    {
                        rows.extend(more);
                    }
                }
                _ => tables.push((kind.clone(), answer)),
            }
            Ok(())
        })?;
        tables.retain(|(_, table)| table["rows"].as_array().is_some_and(|rows| !rows.is_empty()));
        if tables.is_empty() {
            if code == 0 && !self.args.has("ignore-not-found") {
                let is_inside = targets.iter().any(|target| target.kind.namespaced);
                match self.namespace().filter(|_| is_inside) {
                    Some(namespace) => complain(&format!("No resources found in {namespace} namespace.")),
                    None => complain("No resources found"),
                }
            }
            return Ok(code);
        }
        let mut text = Vec::new();
        for (kind, table) in &mut tables {
            if let (Some(sort), Some(rows)) = (&sort, table["rows"].as_array_mut()) {
                rows.sort_by(|a, b| {
                    let first = |row: &Value| {
                        sort.values(&row["object"]).first().copied().cloned().unwrap_or_default()
                    };
                    compare(&first(a), &first(b))
                });
            }
            let mut rows = Vec::new();
            if !self.args.has("no-headers") {
                rows.push(self.header(kind, table, wide));
            }
            rows.extend(self.rows(kind, table, &table["columnDefinitions"], wide));
            text.push(print::table(&rows));
        }
        say(&text.join("\n"));
        Ok(code)
    }

    fn header(&self, kind: &Kind, table: &Value, wide: bool) -> Vec<String> {
        let mut header = Vec::new();
        if self.args.has("all-namespaces") && kind.namespaced {
            header.push("NAMESPACE".to_string());
        }
        let columns = table["columnDefinitions"].as_array().into_iter().flatten();
        let columns = columns.filter(|column| wide || column["priority"].as_i64().unwrap_or(0) == 0);
        header.extend(columns.map(|column| cell(&column["name"]).to_uppercase()));
        header.extend(
            self.label_columns().map(|label| label.rsplit('/').next().unwrap_or(label).to_uppercase()),
        );
        if self.args.has("show-labels") {
            header.push("LABELS".to_string());
        }
        header
    }

    fn label_columns(&self) -> impl Iterator<Item = &str> {
        self.args.value("label-columns").into_iter().flat_map(|labels| labels.split(','))
    }

    fn rows(&self, kind: &Kind, table: &Value, columns: &Value, wide: bool) -> Vec<Vec<String>> {
        let columns = columns.as_array().map(Vec::as_slice).unwrap_or_default();
        let row = |row: &Value| {
            let metadata = &row["object"]["metadata"];
            let mut cells = Vec::new();
            if self.args.has("all-namespaces") && kind.namespaced {
                cells.push(cell(&metadata["namespace"]));
            }
            for (number, value) in row["cells"].as_array().into_iter().flatten().enumerate() {
                let is_wide =
                    columns.get(number).is_some_and(|column| column["priority"].as_i64().unwrap_or(0) != 0);
                if is_wide && !wide {
                    continue;
                }
                let is_name = columns.get(number).is_some_and(|column| column["format"] == "name");
                let label =
                    if is_name && self.with_kind { format!("{}/", kind.label()) } else { String::new() };
                cells.push(label + &cell(value));
            }
            cells.extend(self.label_columns().map(|label| match &metadata["labels"][label] {
                Value::Null => String::new(),
                value => cell(value),
            }));
            if self.args.has("show-labels") {
                cells.push(pairs(&metadata["labels"]));
            }
            cells
        };
        table["rows"].as_array().into_iter().flatten().map(row).collect()
    }

    fn objects(&self, targets: &[Target]) -> Result<i32> {
        let mut items = Vec::new();
        let mut is_one = targets.len() == 1;
        let code = self.each(targets, &self.query(), |kind, is_named, mut answer| {
            if is_named {
                items.push(answer);
                return Ok(());
            }
            is_one = false;
            if let Value::Array(found) = answer["items"].take() {
                // In a list the server leaves out what is the same for all.
                items.extend(found.into_iter().map(|mut item| {
                    item["apiVersion"] = kind.api_version().into();
                    item["kind"] = kind.kind.as_str().into();
                    item
                }));
            }
            Ok(())
        })?;
        if is_one && items.is_empty() {
            return Ok(code);
        }
        if let Some(sort) = self.args.value("sort-by").map(Template::one).transpose()? {
            items.sort_by(|a, b| {
                let first = |item: &Value| sort.values(item).first().copied().cloned().unwrap_or_default();
                compare(&first(a), &first(b))
            });
        }
        if !self.args.has("show-managed-fields") {
            for item in &mut items {
                if let Some(metadata) = item["metadata"].as_object_mut() {
                    metadata.remove("managedFields");
                }
            }
        }
        match &self.output {
            Output::Name => say(&items.iter().map(name).collect::<String>()),
            Output::Columns(columns) => {
                let mut rows: Vec<Vec<String>> = Vec::new();
                if !self.args.has("no-headers") {
                    rows.push(columns.iter().map(|(name, _)| name.clone()).collect());
                }
                rows.extend(items.iter().map(|item| self.columns(columns, item)));
                say(&print::table(&rows));
            }
            _ => {
                let whole = if is_one {
                    items.remove(0)
                } else {
                    json!({"apiVersion": "v1", "items": items, "kind": "List", "metadata": {"resourceVersion": ""}})
                };
                self.show(&whole);
            }
        }
        Ok(code)
    }

    fn columns(&self, columns: &[(String, Template)], item: &Value) -> Vec<String> {
        let show = |(_, path): &(String, Template)| {
            let found: Vec<String> = path.values(item).into_iter().map(cell).collect();
            if found.is_empty() { "<none>".to_string() } else { found.join(",") }
        };
        columns.iter().map(show).collect()
    }

    fn show(&self, object: &Value) {
        match &self.output {
            Output::Yaml => say(&print::yaml(object)),
            Output::Template(template) => say(&template.fill(object)),
            _ => say(&print::json(object)),
        }
    }

    /// First what there is, and then each change while it happens.
    fn watch(&self, target: &Target) -> Result<i32> {
        let kind = &target.kind;
        if self.args.value("sort-by").is_some() {
            return Err("--sort-by cannot be used with --watch".to_string());
        }
        let mut query = self.query();
        query.extend(target.name.as_ref().map(|name| ("fieldSelector", format!("metadata.name={name}"))));
        let path = Cluster::path(kind, self.namespace(), None);
        let accept = self.output.accept();
        let first = self.cluster.list(&path, &query, accept)?;
        let version = first["metadata"]["resourceVersion"].as_str().unwrap_or_default().to_string();
        let mut table = Table::default();
        let wide = matches!(self.output, Output::Table { wide: true });
        let is_table = matches!(self.output, Output::Table { .. });
        let columns = first["columnDefinitions"].clone();
        if is_table {
            let mut rows = Vec::new();
            if !self.args.has("no-headers") {
                rows.push(self.header(kind, &first, wide));
            }
            if !self.args.has("watch-only") {
                rows.extend(self.rows(kind, &first, &columns, wide));
            }
            say(&table.lines(&rows));
        } else if !self.args.has("watch-only") {
            for item in first["items"].as_array().into_iter().flatten() {
                let mut item = item.clone();
                item["apiVersion"] = kind.api_version().into();
                item["kind"] = kind.kind.as_str().into();
                self.changed(&item, &mut table);
            }
        }
        query.push(("watch", "true".to_string()));
        query.push(("resourceVersion", version));
        for line in BufReader::new(self.cluster.open(&path, &query, accept)?.body).lines() {
            let line = line.map_err(|error| format!("the watch ended: {error}"))?;
            let event: Value =
                serde_json::from_str(&line).map_err(|error| format!("the answer is not JSON: {error}"))?;
            let object = &event["object"];
            if event["type"] == "ERROR" {
                return Err(format!("the watch ended: {}", cell(&object["message"])));
            }
            if is_table {
                say(&table.lines(&self.rows(kind, object, &columns, wide)));
            } else {
                self.changed(object, &mut table);
            }
        }
        Ok(0)
    }

    fn changed(&self, item: &Value, table: &mut Table) {
        match &self.output {
            Output::Name => say(&name(item)),
            Output::Columns(columns) => say(&table.lines(&[self.columns(columns, item)])),
            _ => {
                let mut item = item.clone();
                if let Some(metadata) = item["metadata"].as_object_mut() {
                    metadata.remove("managedFields");
                }
                if matches!(self.output, Output::Yaml) {
                    say("---\n");
                }
                self.show(&item);
            }
        }
    }
}

/// Such as `deployment.apps/web`.
fn name(item: &Value) -> String {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    let (api, kind) = (text(&item["apiVersion"]), text(&item["kind"]).to_lowercase());
    let group = api.split_once('/').map_or(String::new(), |(group, _)| format!(".{group}"));
    format!("{kind}{group}/{}\n", text(&item["metadata"]["name"]))
}

/// Some servers that were added to a cluster cannot make tables.
fn as_table(answer: Value) -> Value {
    if answer["kind"] == "Table" {
        return answer;
    }
    let items = match answer["items"].as_array() {
        Some(items) => items.clone(),
        None => vec![answer],
    };
    let row = |item: Value| {
        let metadata = &item["metadata"];
        json!({"cells": [metadata["name"], metadata["creationTimestamp"]], "object": item})
    };
    json!({
        "columnDefinitions": [{"name": "Name", "format": "name"}, {"name": "Created At"}],
        "rows": items.into_iter().map(row).collect::<Vec<_>>(),
    })
}

/// The table of the events that fit, the latest at the end.
pub fn events(cluster: &Cluster, args: &Args) -> Result<i32> {
    if !args.rest.is_empty() {
        return Err("events takes no names. Use --for TYPE/NAME".to_string());
    }
    let mut words = vec!["events".to_string()];
    let mut fields = Vec::new();
    if let Some(about) = args.value("for") {
        let targets = targets(cluster, &[about.to_string()])?;
        let [Target { kind, name: Some(name) }] = targets.as_slice() else {
            return Err("--for has the form TYPE/NAME".to_string());
        };
        fields.push(format!("involvedObject.kind={}", kind.kind));
        fields.push(format!("involvedObject.name={name}"));
    }
    match args.value("types").map(|types| types.split(',').collect::<Vec<_>>()).as_deref() {
        None => {}
        Some([one]) => fields.push(format!("type={one}")),
        Some(_) => return Err("--types takes one type here".to_string()),
    }
    if !fields.is_empty() {
        words.push(format!("--field-selector={}", fields.join(",")));
    }
    for (name, _, has_value) in EVENTS.iter().filter(|(name, ..)| !["for", "types"].contains(name)) {
        if let Some(value) = args.value(name) {
            words.push(if *has_value { format!("--{name}={value}") } else { format!("--{name}") });
        }
    }
    if !args.has("watch") {
        words.push("--sort-by=.lastTimestamp".to_string());
    }
    get(cluster, &crate::args::parse(words, OPTIONS)?)
}
