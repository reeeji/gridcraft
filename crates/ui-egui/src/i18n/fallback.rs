//! Registered legacy diagnostic formatters, shared by runtime and coverage.
//! Lookup and capture presentation are supplied by the caller; matching, ordering, ambiguity
//! and single-pass substitution use the same production primitives in both paths.

use super::messages;

pub const IMPORT_TARGET_WARNINGS: &[&str] = &["missing picture {target}", "chart {target} has no supported plot and was skipped"];
pub const EMBEDDED_WARNING: &str = "an embedded object (diagram, OLE…) was skipped";
pub const IMPORT_SUFFIX_WARNINGS: &[&str] = &[
    "a histogram, waterfall, treemap… chart without its chart part was skipped",
    "grouped shapes are not supported and were skipped",
    EMBEDDED_WARNING,
];

/// Known import presentation channels. Names and drawing/object suffixes are literal data;
/// these channels deliberately do not use general diagnostic template matching.
pub struct ImportWarning<'a> {
    pub key: &'static str,
    pub suffix: &'a str,
    original: &'a str,
    target: Option<&'a str>,
}

impl<'a> ImportWarning<'a> {
    pub fn parse(warning: &'a str) -> Option<Self> {
        for &key in IMPORT_TARGET_WARNINGS {
            let (before, after) = key.split_once("{target}")?;
            if let Some(target) = warning.strip_prefix(before).and_then(|tail| tail.strip_suffix(after)) {
                return Some(Self { key, suffix: "", original: warning, target: Some(target) });
            }
        }
        for &key in IMPORT_SUFFIX_WARNINGS {
            let suffix = if key == EMBEDDED_WARNING {
                warning.strip_prefix("an embedded object (").and_then(|rest| rest.split_once(") was skipped").map(|(_, suffix)| suffix))
            } else {
                warning.strip_prefix(key)
            };
            if let Some(suffix) = suffix.filter(|tail| tail.starts_with(" (") && tail.ends_with(')')) {
                return Some(Self { key, suffix, original: warning.strip_suffix(suffix).unwrap_or(key), target: None });
            }
        }
        None
    }

    /// Full-message exact lookup happens before this channel is selected. A template-key
    /// exact match beats generic message matching; prefix warnings permit exact/label only.
    pub fn render(
        &self,
        mut exact: impl FnMut(&str) -> Option<String>,
        mut external: impl FnMut(&str) -> Option<String>,
        mut label: impl FnMut(&str) -> Option<String>,
    ) -> String {
        if let Some(target) = self.target {
            return exact(self.key)
                .or_else(|| external(self.key))
                .or_else(|| label(self.key))
                .unwrap_or_else(|| self.key.to_owned())
                .replace("{target}", target);
        }
        let translated = exact(self.key).or_else(|| label(self.key)).unwrap_or_else(|| self.original.to_owned());
        format!("{translated}{}", self.suffix)
    }
}

pub const TEMPLATES: &[&str] = &[
    "{function} has too few arguments. Use {signature}",
    "{function} has too many arguments. Use {signature}",
    "no sheet named `{sheet}`",
    "not a range: `{range}`",
    "missing `{parameter}`",
    "`{cell}` for `{key}` names a sheet other than the one this command works on",
    "unknown command `{command}`",
    "formula is longer than {limit} characters",
    "bad number `{number}`",
    "number too large `{number}`",
    "unexpected character `{character}`",
    "invalid cell reference `{cell}` for `{key}`",
    "expected `,` or `)`, found {token}",
    "expected a reference after the sheet name, found {token}",
    "expected a number in array, found {token}",
    "array constants may only contain constants, found {token}",
    "expected {expected}, found {actual}",
    "unexpected {token}",
];

/// The RaTeX parser messages that carry a piece of the source (a command, a token, a count).
/// RaTeX reports an error only as finished English text, so a message is matched against these
/// shapes (from `ratex-parser` 0.1.14) and the catalog's template is filled with the same pieces;
/// RaTeX's fixed messages are plain catalog keys. A shape comes before a shorter one that also
/// matches its messages, and a message of any other shape stays as RaTeX wrote it.
pub const RATEX_TEMPLATES: &[&str] = &[
    "Undefined control sequence: {name}",
    "Expected '{expected}', got '{got}'",
    "Expected group after '{symbol}'",
    "Expected delimiter as argument to '{function}'",
    "Expected group as argument to '{function}'",
    "Got function '{function}' with no arguments as superscript",
    "Got function '{function}' with no arguments as subscript",
    "Got function '{function}' with no arguments as argument to '{parent}'",
    "Got function '{function}' with no arguments as \\tag",
    "Can't use function '{function}' in text mode",
    "Can't use function '{function}' in math mode",
    "Invalid color: '{color}'",
    "Invalid size: '{size}'",
    "Invalid unit: '{unit}'",
    "Invalid delimiter '{delimiter}' after '{function}'",
    "Invalid delimiter type '{type}' after '{function}'",
    "Invalid delimiter type '{type}'",
    "No such environment: {name}",
    "Expected argument to \\begin{{name}}",
    "Mismatch: \\begin{{begin}} matched by \\end{{end}}",
    "{command} valid only within array environment",
    "Mismatched {command}",
    "Expected & or \\\\ or \\cr or \\end, got '{got}'",
    "Unknown column alignment: {alignment}",
    "Too many math in a row: expected {expected}, but got {got}",
    "Unknown CD directive: @{directive}",
    "Expected argument for {command}",
    "{command} needs {count} premise(s), but only {available} available",
    "{command} valid only as a supported bussproofs command within prooftree",
    "prooftree ended with {count} proof stack item(s), expected 1",
    "\\@char has non-numeric argument {argument}",
    "\\@char with invalid code point {code}",
    "Invalid environment name character: {character}",
];

pub fn format_error(
    message: &str,
    translate: impl Fn(&str) -> Option<String>,
    value: impl Fn(&str, &str, &[(&str, &str)]) -> Option<String>,
) -> Option<String> {
    if let Some(detail) = message.strip_prefix("There's a problem with this formula: ") {
        let shown = translate(detail).or_else(|| format_templates(detail, &translate, &value))?;
        let prefix = translate("There's a problem with this formula:").unwrap_or_else(|| "There's a problem with this formula:".to_owned());
        return Some(format!("{prefix} {shown}"));
    }
    format_templates(message, &translate, &value)
}

fn format_templates(
    message: &str,
    translate: &impl Fn(&str) -> Option<String>,
    value: &impl Fn(&str, &str, &[(&str, &str)]) -> Option<String>,
) -> Option<String> {
    TEMPLATES.iter().find_map(|source| fill(message, source, &translate(source)?, value))
}

pub fn fill(message: &str, source: &str, translated: &str, value: &impl Fn(&str, &str, &[(&str, &str)]) -> Option<String>) -> Option<String> {
    let captures = messages::unfill(source, message)?;
    if messages::ambiguous(source, &captures) {
        return None;
    }
    let rendered: Vec<(&str, String)> = captures.iter().map(|(name, raw)| Some((*name, value(name, raw, &captures)?))).collect::<Option<_>>()?;
    let args: Vec<(&str, &str)> = rendered.iter().map(|(name, value)| (*name, value.as_str())).collect();
    Some(messages::fill(translated, &args))
}

/// The first matching RaTeX shape wins even if its own template has no translation.
pub fn format_ratex(message: &str, render: impl Fn(&str, &[(&str, &str)]) -> String) -> Option<String> {
    RATEX_TEMPLATES.iter().find_map(|source| messages::unfill(source, message).map(|values| render(source, &values)))
}
