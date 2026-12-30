//! Local rules. No regex, remote scripts or filesystem actions.
use crate::{
    library::Res,
    transfer::{Job, Phase},
    types,
};
use std::collections::HashSet;
pub struct Rule {
    field: String,
    values: Vec<String>,
    verb: String,
    arg: String,
}
pub fn parse(input: &str) -> Res<Vec<Rule>> {
    if input.len() > 32_768 {
        return Err("Use up to 32 KiB of rules.".into());
    }
    let mut result = vec![];
    for (i, line) in input.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let err = || {
            format!(
                "Check rule {}. Use a field, match and action, e.g. ext mp3,flac => package Albums",
                i + 1
            )
        };
        let (cond, action) = line.split_once("=>").ok_or_else(err)?;
        let (key, value) = cond
            .trim()
            .split_once(char::is_whitespace)
            .ok_or_else(err)?;
        let field = key.to_ascii_lowercase();
        let parts: Vec<String> = value.split(',').map(|s| s.trim().to_lowercase()).collect();
        if !matches!(field.as_str(), "host" | "ext" | "name" | "package" | "type")
            || parts.len() > 32
            || parts.iter().any(|s| {
                s.is_empty()
                    || s.len() > 180
                    || s.contains('*')
                    || (field == "type"
                        && !types::LABELS[1..].iter().any(|v| v.eq_ignore_ascii_case(s)))
            })
        {
            return Err(err());
        }
        let (verb, arg) = action
            .trim()
            .split_once(char::is_whitespace)
            .unwrap_or((action.trim(), ""));
        let verb = verb.to_ascii_lowercase();
        let arg = arg.trim();
        if !matches!(
            verb.as_str(),
            "package" | "exclude" | "high" | "normal" | "low" | "pause"
        ) || (verb == "package") == arg.is_empty()
            || arg.len() > 150
            || arg.contains("=>")
            || arg.chars().any(char::is_control)
        {
            return Err(err());
        }
        result.push(Rule {
            field,
            values: parts,
            verb,
            arg: arg.into(),
        });
    }
    if result.len() > 128 {
        return Err("Use at most 128 active rules.".into());
    }
    Ok(result)
}
pub fn accept(rules: &[Rule], j: &mut Job) -> bool {
    for r in rules {
        if !r.values.iter().any(|s| match r.field.as_str() {
            "host" => {
                j.host.eq_ignore_ascii_case(s)
                    || j.host
                        .strip_suffix(s.as_str())
                        .is_some_and(|p| p.ends_with('.'))
            }
            "ext" => types::ext(&j.name).eq_ignore_ascii_case(s.trim_start_matches('.')),
            "name" => j.name.to_lowercase().contains(s),
            "type" => types::LABELS[types::category(&j.name) as usize].eq_ignore_ascii_case(s),
            "package" => j.package.to_lowercase().contains(s),
            _ => false,
        }) {
            continue;
        }
        match r.verb.as_str() {
            "exclude" => return false,
            "package" => j.package = r.arg.clone(),
            "pause" => j.status = Phase::Paused,
            "high" => j.priority = 1,
            "normal" => j.priority = 0,
            "low" => j.priority = -1,
            _ => unreachable!(),
        }
    }
    true
}
// This operation is always explicit. It only returns editable text for review.
pub fn discover(input: &str) -> Res<String> {
    if input.len() > 1_000_000 {
        return Err("Choose text up to 1 MB.".into());
    }
    let mut seen = HashSet::new();
    let mut links = vec![];
    for part in input
        .split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | '|' | '\u{60}'))
    {
        let lower = part.to_ascii_lowercase();
        let Some(pos) = lower
            .find("https://")
            .into_iter()
            .chain(lower.find("http://"))
            .min()
        else {
            continue;
        };
        if pos > 0 && !matches!(part.as_bytes()[pos - 1], b'=' | b'(' | b'[' | b':' | b',') {
            continue;
        }
        let mut candidate = part[pos..].trim_end_matches([',', ';', '.']);
        if candidate.ends_with(')') && !candidate.contains('(') {
            candidate = candidate.trim_end_matches(')')
        }
        if candidate.ends_with(']') && !candidate.contains('[') {
            candidate = candidate.trim_end_matches(']')
        }
        let decoded = candidate.replace("&amp;", "&");
        let Some(u) = crate::hosts::from_saved(&decoded) else {
            continue;
        };
        if seen.insert(u.clone()) {
            links.push(u)
        }
        if links.len() > 500 {
            return Err("More than 500 links found. Split the input into smaller batches.".into());
        }
    }
    if links.is_empty() {
        return Err("No public HTTP or HTTPS links found.".into());
    }
    Ok(links.join("\n"))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn imported_text() {
        let text = r#"<a href="https://a.example/one?a=1&amp;b=2">One</a> (https://b.example/two). https://b.example/two http://localhost/private https://user:pw@example.org/"#;
        assert_eq!(
            discover(text).unwrap(),
            "https://a.example/one?a=1&b=2\nhttps://b.example/two"
        );
        assert!(discover("file:///c:/folder http://127.0.0.1/x").is_err());
    }
    #[test]
    fn ordered_rules() {
        let r=parse("# comment\next FLAC,mp3 => package New music\npackage music => high\nhost example.com => pause\nname sample => exclude\ntype video => low").unwrap();
        let mut j = Job::make(
            "https://cdn.example.com/one.mp3",
            std::env::temp_dir().to_str().unwrap(),
            "",
            "",
            "",
        )
        .unwrap();
        assert!(accept(&r, &mut j));
        assert_eq!(j.priority, 1);
        assert_eq!(j.package, "New music");
        assert_eq!(j.status, Phase::Paused);
        j.name = "Sample.mp4".into();
        assert!(!accept(&r, &mut j));
        j.status = Phase::Ready;
        j.host = "notexample.com".into();
        j.name = "Video.mp4".into();
        assert!(accept(&r, &mut j));
        assert_eq!(j.priority, -1);
        assert_eq!(j.status, Phase::Ready);
        for bad in [
            "type invalid => low",
            "host * => exclude",
            "name a => run cmd",
            "ext zip => package",
            "ext zip => pause now",
        ] {
            assert!(parse(bad).is_err())
        }
    }
}
