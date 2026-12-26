//! Templates such as `{range .items[*]}{.metadata.name}{"\n"}{end}`.

use std::cmp::Ordering;
use std::iter::Peekable;
use std::str::Chars;

use serde_json::Value;

use crate::Result;

#[derive(Debug, PartialEq)]
enum Node {
    Text(String),
    Path(Vec<Step>),
    Range(Vec<Step>, Vec<Node>),
}

#[derive(Debug, PartialEq)]
enum Step {
    Root,
    Field(String),
    Index(i64),
    Slice(Option<i64>, Option<i64>),
    All,
    /// This value and all that is in it.
    Deep,
    Filter(Vec<Step>, Option<(String, Operand)>),
}

#[derive(Debug, PartialEq)]
enum Operand {
    Is(Value),
    Path(Vec<Step>),
}

#[derive(Debug)]
pub struct Template(Vec<Node>);

type Input<'a> = Peekable<Chars<'a>>;

impl Template {
    pub fn parse(text: &str) -> Result<Template> {
        let mut input = text.chars().peekable();
        let nodes =
            nodes(&mut input, false).map_err(|error| format!("error parsing jsonpath {text}: {error}"))?;
        Ok(Template(nodes))
    }

    /// One path, that can also be written without the braces or the first dot.
    pub fn one(text: &str) -> Result<Template> {
        let bare = text.strip_prefix('{').and_then(|text| text.strip_suffix('}')).unwrap_or(text);
        let dot = if bare.starts_with(['.', '[', '$']) { "" } else { "." };
        Template::parse(&format!("{{{dot}{bare}}}"))
    }

    pub fn fill(&self, value: &Value) -> String {
        let mut text = String::new();
        fill(&self.0, value, value, &mut text);
        text
    }

    /// The values of a template with one path.
    pub fn values<'a>(&self, value: &'a Value) -> Vec<&'a Value> {
        match self.0.first() {
            Some(Node::Path(steps)) => walk(steps, value, value),
            _ => Vec::new(),
        }
    }
}

fn fill(nodes: &[Node], root: &Value, here: &Value, text: &mut String) {
    for node in nodes {
        match node {
            Node::Text(plain) => text.push_str(plain),
            Node::Path(steps) => {
                let found: Vec<String> = walk(steps, root, here).into_iter().map(show).collect();
                text.push_str(&found.join(" "));
            }
            Node::Range(steps, inner) => {
                walk(steps, root, here).into_iter().for_each(|each| fill(inner, root, each, text));
            }
        }
    }
}

/// A text as it is, and everything else as JSON.
pub fn show(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn walk<'a>(steps: &[Step], root: &'a Value, here: &'a Value) -> Vec<&'a Value> {
    let mut found = vec![here];
    for step in steps {
        found = found.into_iter().flat_map(|value| take(step, root, value)).collect();
    }
    found
}

fn take<'a>(step: &Step, root: &'a Value, value: &'a Value) -> Vec<&'a Value> {
    let place = |at: i64, length: usize| if at < 0 { at + length as i64 } else { at };
    match step {
        Step::Root => vec![root],
        Step::Field(name) => value.get(name).into_iter().collect(),
        Step::Index(at) => {
            let list = value.as_array().map(Vec::as_slice).unwrap_or_default();
            usize::try_from(place(*at, list.len())).ok().and_then(|at| list.get(at)).into_iter().collect()
        }
        Step::Slice(from, to) => {
            let list = value.as_array().map(Vec::as_slice).unwrap_or_default();
            let end = |at: Option<i64>, other: usize| {
                at.map_or(other, |at| place(at, list.len()).clamp(0, list.len() as i64) as usize)
            };
            list.get(end(*from, 0)..end(*to, list.len())).unwrap_or_default().iter().collect()
        }
        Step::All => match value {
            Value::Array(list) => list.iter().collect(),
            Value::Object(fields) => fields.values().collect(),
            _ => Vec::new(),
        },
        Step::Deep => {
            let mut all = vec![value];
            all.extend(take(&Step::All, root, value).into_iter().flat_map(|inner| take(step, root, inner)));
            all
        }
        Step::Filter(path, test) => {
            let list = value.as_array().map(Vec::as_slice).unwrap_or_default();
            list.iter().filter(|each| holds(path, test.as_ref(), root, each)).collect()
        }
    }
}

fn holds(path: &[Step], test: Option<&(String, Operand)>, root: &Value, each: &Value) -> bool {
    let left = walk(path, root, each);
    let Some((sign, right)) = test else { return !left.is_empty() };
    let right = match right {
        Operand::Is(value) => Some(value),
        Operand::Path(steps) => walk(steps, root, each).first().copied(),
    };
    let (Some(left), Some(right)) = (left.first(), right) else { return false };
    let order = compare(left, right);
    match sign.as_str() {
        "==" => *left == right,
        "!=" => *left != right,
        "<" => order == Ordering::Less,
        "<=" => order != Ordering::Greater,
        ">" => order == Ordering::Greater,
        _ => order != Ordering::Less,
    }
}

pub fn compare(a: &Value, b: &Value) -> Ordering {
    match (a.as_f64(), b.as_f64()) {
        (Some(a), Some(b)) => a.total_cmp(&b),
        _ => show(a).cmp(&show(b)),
    }
}

fn nodes(input: &mut Input, in_range: bool) -> Result<Vec<Node>> {
    let mut all = Vec::new();
    let mut text = String::new();
    while let Some(c) = input.next() {
        if c != '{' {
            text.push(c);
            continue;
        }
        if !text.is_empty() {
            all.push(Node::Text(std::mem::take(&mut text)));
        }
        loop {
            spaces(input);
            match input.peek() {
                None => return Err("a } is missing".to_string()),
                Some('}') => {
                    input.next();
                    break;
                }
                Some('"' | '\'') => all.push(Node::Text(quoted(input)?)),
                Some('.' | '[' | '$' | '@') => all.push(Node::Path(steps(input)?)),
                Some(_) => match word(input).as_str() {
                    "range" => {
                        spaces(input);
                        let steps = steps(input)?;
                        spaces(input);
                        if input.next() != Some('}') {
                            return Err("a } is missing after range".to_string());
                        }
                        all.push(Node::Range(steps, nodes(input, true)?));
                        break;
                    }
                    "end" if in_range => {
                        spaces(input);
                        return if input.next() == Some('}') {
                            Ok(all)
                        } else {
                            Err("a } is missing after end".into())
                        };
                    }
                    word => return Err(format!("{word:?} is not understood")),
                },
            }
        }
    }
    if in_range {
        return Err("a range has no end".to_string());
    }
    if !text.is_empty() {
        all.push(Node::Text(text));
    }
    Ok(all)
}

fn spaces(input: &mut Input) {
    while input.next_if(|c| *c == ' ').is_some() {}
}

/// The name of a field. A backslash lets a dot belong to it.
fn word(input: &mut Input) -> String {
    let mut word = String::new();
    while let Some(c) = input.next_if(|c| !" .[]{}()=!<>,'\"".contains(*c)) {
        word.push(if c == '\\' { input.next().unwrap_or(c) } else { c });
    }
    word
}

fn quoted(input: &mut Input) -> Result<String> {
    let mark = input.next();
    let mut text = String::new();
    while let Some(c) = input.next() {
        if Some(c) == mark {
            return Ok(text);
        }
        text.push(match c {
            '\\' => match input.next() {
                Some('n') => '\n',
                Some('t') => '\t',
                Some('r') => '\r',
                Some(other) => other,
                None => break,
            },
            c => c,
        });
    }
    Err("a quote does not end".to_string())
}

fn steps(input: &mut Input) -> Result<Vec<Step>> {
    let mut steps = Vec::new();
    match input.peek() {
        Some('$') => {
            input.next();
            steps.push(Step::Root);
        }
        Some('@') => {
            input.next();
        }
        _ => {}
    }
    loop {
        match input.peek() {
            Some('.') => {
                input.next();
                if input.next_if_eq(&'.').is_some() {
                    steps.push(Step::Deep);
                }
                if input.next_if_eq(&'*').is_some() {
                    steps.push(Step::All);
                    continue;
                }
                let name = word(input);
                if !name.is_empty() {
                    steps.push(Step::Field(name));
                }
            }
            Some('[') => {
                input.next();
                steps.push(bracket(input)?);
            }
            _ => return Ok(steps),
        }
    }
}

fn bracket(input: &mut Input) -> Result<Step> {
    let step = match input.peek() {
        Some('*') => {
            input.next();
            Step::All
        }
        Some('\'' | '"') => Step::Field(quoted(input)?),
        Some('?') => {
            input.next();
            if input.next() != Some('(') {
                return Err("a filter has the form [?(@.field==\"value\")]".to_string());
            }
            spaces(input);
            let path = steps(input)?;
            spaces(input);
            let mut sign = String::new();
            while let Some(c) = input.next_if(|c| "=!<>".contains(*c)) {
                sign.push(c);
            }
            let test = match sign.as_str() {
                "" => None,
                "==" | "!=" | "<" | "<=" | ">" | ">=" => {
                    spaces(input);
                    Some((sign, operand(input)?))
                }
                _ => return Err(format!("{sign} is not a comparison")),
            };
            spaces(input);
            if input.next() != Some(')') {
                return Err("a filter does not end with )".to_string());
            }
            Step::Filter(path, test)
        }
        _ => {
            let mut text = String::new();
            while let Some(c) = input.next_if(|c| c.is_ascii_digit() || "-:".contains(*c)) {
                text.push(c);
            }
            let number = |text: &str| match text {
                "" => Ok(None),
                text => text.parse().map(Some).map_err(|_| format!("[{text}] is not understood")),
            };
            match text.split_once(':') {
                Some((from, to)) => Step::Slice(number(from)?, number(to)?),
                None => Step::Index(number(&text)?.ok_or("what is in the brackets is not understood")?),
            }
        }
    };
    if input.next() == Some(']') { Ok(step) } else { Err("a ] is missing".to_string()) }
}

fn operand(input: &mut Input) -> Result<Operand> {
    match input.peek() {
        Some('"' | '\'') => Ok(Operand::Is(Value::String(quoted(input)?))),
        Some('@' | '$' | '.') => Ok(Operand::Path(steps(input)?)),
        _ => {
            let mut text = String::new();
            while let Some(c) = input.next_if(|c| c.is_ascii_alphanumeric() || "-.".contains(*c)) {
                text.push(c);
            }
            serde_json::from_str(&text).map(Operand::Is).map_err(|_| format!("{text:?} has to be in quotes"))
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn templates_are_filled() {
        let value = json!({
            "kind": "List",
            "items": [
                {"name": "a", "n": 1, "labels": {"x.io/y": "one"}, "c": [{"type": "Ready", "status": "True"}]},
                {"name": "b", "n": 20, "c": [{"type": "Other", "status": "False"}, {"type": "Ready", "status": "False"}]},
            ],
        });
        for (template, text) in [
            ("{.kind}", "List"),
            ("{.items[*].name}", "a b"),
            ("{$.items[0].name}-{.items[-1].name}", "a-b"),
            ("{.items[0:1].name}{'|'}{.items[1:].name}", "a|b"),
            ("{range .items[*]}{.name}{\"\\t\"}{.n}{\"\\n\"}{end}.", "a\t1\nb\t20\n."),
            ("{range .items[*]}{.name}:{range .c[*]}{.type},{end};{end}", "a:Ready,;b:Other,Ready,;"),
            (r"{.items[0].labels.x\.io/y}", "one"),
            ("{.items[0].labels['x.io/y']}", "one"),
            ("{.items[*].c[?(@.type==\"Ready\")].status}", "True False"),
            ("{.items[?(@.n > 5)].name}", "b"),
            ("{.items[?(@.labels)].name}", "a"),
            ("{..status}", "True False False"),
            ("{.items[0].labels}", r#"{"x.io/y":"one"}"#),
            ("{.nothing.here[3]}", ""),
        ] {
            assert_eq!(Template::parse(template).unwrap().fill(&value), text, "{template}");
        }
        for wrong in ["{.a", "{range .a[*]}x", "{end}", "{.a[}", "{.a[?(@.b=='c']}", "{foo}", "{\"a}"] {
            assert!(Template::parse(wrong).is_err(), "{wrong}");
        }
        for path in ["kind", ".kind", "{.kind}"] {
            assert_eq!(Template::one(path).unwrap().fill(&value), "List");
        }
    }
}
