//! Options as kubectl takes them: `-n x`, `-nx`, `-n=x`, `--namespace x` and
//! `--namespace=x`, before and after the command.

use crate::Result;

/// The long name, the letter or a space, and whether it has a value.
pub type Option_ = (&'static str, char, bool);

pub const GLOBAL: &[Option_] = &[
    ("namespace", 'n', true),
    ("context", ' ', true),
    ("cluster", ' ', true),
    ("kubeconfig", ' ', true),
    ("server", 's', true),
    ("help", 'h', false),
    ("user", ' ', true),
    ("token", ' ', true),
    ("username", ' ', true),
    ("password", ' ', true),
    ("client-certificate", ' ', true),
    ("client-key", ' ', true),
    ("certificate-authority", ' ', true),
    ("insecure-skip-tls-verify", ' ', false),
    ("tls-server-name", ' ', true),
    ("as", ' ', true),
    ("as-group", ' ', true),
    ("as-uid", ' ', true),
];

/// These say who somebody is, or whom to trust. cellsh does that.
const LOGIN: &[&str] = &[
    "user",
    "token",
    "username",
    "password",
    "client-certificate",
    "client-key",
    "certificate-authority",
    "insecure-skip-tls-verify",
    "tls-server-name",
    "as",
    "as-group",
    "as-uid",
];

#[derive(Debug, Default)]
pub struct Args {
    given: Vec<(&'static str, String)>,
    pub rest: Vec<String>,
}

impl Args {
    pub fn value(&self, name: &str) -> Option<&str> {
        self.given.iter().rev().find(|(known, _)| *known == name).map(|(_, value)| value.as_str())
    }

    pub fn has(&self, name: &str) -> bool {
        self.value(name).is_some_and(|value| value != "false")
    }

    pub fn number(&self, name: &str) -> Result<Option<i64>> {
        let read = |value: &str| value.parse().map_err(|_| format!("--{name} has to be a number"));
        self.value(name).map(read).transpose()
    }
}

/// Takes the command out of the words. Options may come before it.
pub fn command(words: &mut Vec<String>) -> Option<String> {
    let mut at = 0;
    while let Some(word) = words.get(at) {
        if !word.starts_with('-') || word == "-" {
            return Some(words.remove(at));
        }
        let has_value = GLOBAL.iter().any(|(name, letter, has_value)| {
            *has_value && (word.strip_prefix("--") == Some(*name) || *word == format!("-{letter}"))
        });
        at += if has_value { 2 } else { 1 };
    }
    None
}

pub fn parse(words: Vec<String>, options: &[Option_]) -> Result<Args> {
    let known = || GLOBAL.iter().chain(options);
    let mut args = Args::default();
    let mut words = words.into_iter();
    while let Some(word) = words.next() {
        if word == "--" {
            args.rest.extend(words);
            break;
        }
        if let Some(long) = word.strip_prefix("--") {
            let (name, value) =
                long.split_once('=').map_or((long, None), |(name, value)| (name, Some(value)));
            let Some((name, _, has_value)) = known().find(|(known, ..)| *known == name) else {
                return Err(format!("unknown flag: --{name}"));
            };
            let value = match value {
                Some(value) => value.to_string(),
                None if *has_value => {
                    words.next().ok_or_else(|| format!("flag needs an argument: --{name}"))?
                }
                None => "true".to_string(),
            };
            args.given.push((name, value));
            continue;
        }
        let Some(mut letters) = word.strip_prefix('-').filter(|letters| !letters.is_empty()) else {
            args.rest.push(word);
            continue;
        };
        while let Some(letter) = letters.chars().next() {
            let Some((name, _, has_value)) = known().find(|(_, known, _)| *known == letter && letter != ' ')
            else {
                return Err(format!("unknown shorthand flag: '{letter}' in {word}"));
            };
            letters = &letters[letter.len_utf8()..];
            let joined = letters.strip_prefix('=');
            if !*has_value && joined.is_none() {
                args.given.push((name, "true".to_string()));
                continue;
            }
            let value = match joined.unwrap_or(letters) {
                "" if joined.is_none() => {
                    words.next().ok_or_else(|| format!("flag needs an argument: '{letter}' in {word}"))?
                }
                value => value.to_string(),
            };
            args.given.push((name, value));
            break;
        }
    }
    if let Some(name) = LOGIN.iter().find(|name| args.value(name).is_some()) {
        return Err(format!(
            "--{name} is not for here. cellsh keeps the login outside of the cell and adds it to each request"
        ));
    }
    Ok(args)
}

/// Seconds from a text such as `1h30m`.
pub fn duration(text: &str) -> Result<u64> {
    let wrong = || format!("{text:?} is not a time, such as 30s, 5m or 2h");
    let (mut total, mut number) = (0u64, String::new());
    for c in text.chars() {
        if c.is_ascii_digit() {
            number.push(c);
            continue;
        }
        let unit = match c {
            's' => 1,
            'm' => 60,
            'h' => 3600,
            _ => return Err(wrong()),
        };
        let part = number.parse::<u64>().ok().and_then(|number| number.checked_mul(unit));
        total = part.and_then(|part| total.checked_add(part)).ok_or_else(wrong)?;
        number.clear();
    }
    if total == 0 || !number.is_empty() { Err(wrong()) } else { Ok(total) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GET: &[Option_] = &[("output", 'o', true), ("watch", 'w', false), ("all-namespaces", 'A', false)];

    fn words(text: &str) -> Vec<String> {
        text.split(' ').map(String::from).collect()
    }

    #[test]
    fn options_are_read_in_all_forms() {
        for text in ["-n x -o wide", "-nx -owide", "-n=x -o=wide", "--namespace x --output=wide"] {
            let args = parse(words(&format!("pods {text} a")), GET).unwrap();
            assert_eq!((args.value("namespace"), args.value("output")), (Some("x"), Some("wide")), "{text}");
            assert_eq!(args.rest, ["pods", "a"], "{text}");
        }
        let args = parse(words("-Aw --watch=false"), GET).unwrap();
        assert!(args.has("all-namespaces") && !args.has("watch"));
        for text in ["-x", "--nothing", "-n", "--output"] {
            assert!(parse(words(text), GET).is_err(), "{text}");
        }
        for text in ["--token x", "--token=x", "--insecure-skip-tls-verify", "--as=admin"] {
            assert!(parse(words(text), GET).unwrap_err().contains("is not for here"), "{text}");
        }
    }

    #[test]
    fn the_command_is_found_behind_options() {
        for text in
            ["delete pod x", "-n x delete", "--namespace x delete", "--namespace=x -nx delete", "-v delete"]
        {
            assert_eq!(command(&mut words(text)).as_deref(), Some("delete"), "{text}");
        }
        assert_eq!(command(&mut words("--help")), None);
    }

    #[test]
    fn durations() {
        assert_eq!(duration("1h30m5s"), Ok(5405));
        for text in ["", "5", "m", "0s", "1d", "-5m"] {
            assert!(duration(text).is_err(), "{text}");
        }
    }
}
