//! A single locale's diagnostic lookup, shared by the UI and the coverage report.

use craft_i18n::{I18n, Lang, MessageMatch, catalog};
use std::cell::Cell;

#[cfg(test)]
pub const TEXT_ONLY_CATALOG: &craft_i18n::Embedded =
    &[("hi", "", "@msgplural\tUndefined control sequence: {n}|Undefined control sequence: {n}\tUnknown {n}|Unknown {n}\n")];

// This tags the renderer's output, never the input or a captured value. A no-match result is
// distinguished before decoding it, so diagnostic text containing this character is harmless.
const TAG: char = '\u{e000}';
const QUOTES: [char; 5] = ['`', '\'', '"', '“', '”'];

pub(super) struct MessageCatalog {
    pub code: String,
    pub i18n: I18n,
    pub locale: Lang,
    marked: Option<(I18n, Lang)>,
    sources: Vec<SourceShape>,
}

impl MessageCatalog {
    pub fn new(code: &str, common: &str, app: &str) -> Result<Self, String> {
        let (i18n, locale) = checked_catalog(code, common.to_owned(), app.to_owned())?;
        let mut sources = Vec::new();
        let common = tagged_messages(code, common, &mut sources)?;
        let app = tagged_messages(code, app, &mut sources)?;
        let marked = if common.is_empty() && app.is_empty() { None } else { Some(checked_catalog(code, common, app)?) };
        Ok(Self { code: code.to_owned(), i18n, locale, marked, sources })
    }

    pub fn exact(&self, message: &str) -> Option<String> {
        self.i18n.get(self.locale, "", message).map(str::to_owned).or_else(|| self.i18n.message_exact(self.locale, message))
    }

    /// Parsed row metadata, also used to identify the source of the rendered match. Plain rows
    /// are exact keys; message forms distinguish literal text from actual placeholders.
    pub fn message_sources(&self) -> &[SourceShape] {
        &self.sources
    }

    /// None means no safe match; Some(message) is a match even if it preserves the English.
    pub fn template(&self, message: &str, values: &dyn Fn(&MessageMatch<'_>, &str, &str) -> Option<String>) -> Option<String> {
        if message.len() > 2_000 {
            return None;
        }
        let (marked, locale) = self.marked.as_ref()?;
        let inspected = Cell::new(false);
        let rejected = Cell::new(false);
        // Validate and render ONE match. In particular there is no second resolution against a
        // different source string after validation. The pinned hook reveals all captures whenever
        // at least one of them is unquoted; quoted captures themselves bypass that hook.
        let shown = marked.message_with(*locale, message, &|matched, key, value| {
            inspected.set(true);
            let unsafe_match = external_ambiguous(message, matched.captures) || ambiguous(matched.english, matched.captures);
            rejected.set(rejected.get() || unsafe_match);
            // Never recurse through the tagged catalog: its tags are internal, and captured user
            // data stays literal unless the application's explicit capture policy replaces it.
            Some(if unsafe_match { value.to_owned() } else { values(matched, key, value).unwrap_or_else(|| value.to_owned()) })
        });
        if rejected.get() || (!inspected.get() && shown == message) {
            // No match, or the rare indistinguishable no-hook/output collision: fail closed.
            return None;
        }
        let (index, translation) = shown.strip_prefix(TAG)?.split_once(TAG)?;
        let shape = self.message_sources().get(index.parse::<usize>().ok()?)?;
        if !inspected.get() && !shape.safe_quoted_message(message) {
            return None;
        }
        Some(translation.to_owned())
    }
}

fn checked_catalog(code: &str, common: String, app: String) -> Result<(I18n, Lang), String> {
    let (i18n, mut problems) = I18n::from_owned([(code.to_owned(), common, app)], &[code]);
    problems.extend(i18n.check_all());
    if !problems.is_empty() {
        return Err(problems.join("\n"));
    }
    let locale = i18n.from_code(code).ok_or_else(|| format!("unsupported craft-i18n locale {code}"))?;
    Ok((i18n, locale))
}

fn tagged_messages(code: &str, text: &str, sources: &mut Vec<SourceShape>) -> Result<String, String> {
    use std::fmt::Write as _;

    let (entries, problems) = catalog::parse(text, craft_i18n::plural_forms(code));
    if !problems.is_empty() {
        return Err(problems.join("\n"));
    }
    let mut rows: Vec<(String, String, String)> = Vec::new();
    for entry in entries {
        let counted = entry.context == "@msgplural";
        if entry.context.is_empty() {
            sources.push(SourceShape { literal: entry.source, has_holes: false, all_quoted: true, quotes: [false; 5] });
            continue;
        }
        if entry.context != "@msg" && !counted {
            continue;
        }
        let forms: Vec<_> = if counted { entry.source.split('|').collect() } else { vec![entry.source.as_str()] };
        for source in forms {
            let shape = SourceShape::new(source);
            let index = sources.len();
            sources.push(shape);
            // Each English plural form keeps exactly its original grammar and translation forms.
            // Repeating it on both sides of `|` satisfies the catalog contract while the output
            // tag identifies the English form actually selected, independently of plural category.
            let key = if counted { format!("{source}|{source}") } else { source.to_owned() };
            let translation = if counted {
                entry.translation.split('|').map(|form| format!("{TAG}{index}{TAG}{form}")).collect::<Vec<_>>().join("|")
            } else {
                format!("{TAG}{index}{TAG}{}", entry.translation)
            };
            // The pinned matcher replaces an earlier template with the same English form/counting
            // kind. Splitting plural rows must preserve that order without creating duplicate TSV
            // keys (which the catalog parser keeps FIRST instead).
            rows.retain(|(context, earlier, _)| context != &entry.context || earlier != &key);
            rows.push((entry.context.clone(), key, translation));
        }
    }
    let mut out = String::new();
    for (context, source, translation) in rows {
        let _ = writeln!(out, "{}\t{}\t{}", catalog::escape(&context), catalog::escape(&source), catalog::escape(&translation));
    }
    Ok(out)
}

/// Template metadata only, not a matcher/resolver. Interpret literal braces as the pinned parser
/// does, excluding placeholder names from the literal quote counts and from exact-message probes.
pub(super) struct SourceShape {
    pub literal: String,
    pub has_holes: bool,
    all_quoted: bool,
    quotes: [bool; 5],
}

impl SourceShape {
    fn new(source: &str) -> Self {
        let mut shape = Self { literal: String::new(), has_holes: false, all_quoted: true, quotes: [false; 5] };
        let mut rest = source;
        while let Some(at) = rest.find(['{', '}']) {
            shape.literal.push_str(&rest[..at]);
            let brace = rest[at..].chars().next().unwrap_or('{');
            let after = &rest[at + 1..];
            if let Some(tail) = after.strip_prefix(brace) {
                shape.literal.push(brace);
                rest = tail;
            } else if brace == '{'
                && let Some(end) = after.find('}')
            {
                shape.has_holes = true;
                let tail = &after[end + 1..];
                let pair = (shape.literal.chars().last(), tail.chars().next());
                let quoted = matches!(pair, (Some('`'), Some('`')) | (Some('\''), Some('\'')) | (Some('"'), Some('"')) | (Some('“'), Some('”')));
                shape.all_quoted &= quoted;
                if quoted {
                    for (i, q) in QUOTES.iter().enumerate() {
                        shape.quotes[i] |= Some(*q) == pair.0 || Some(*q) == pair.1;
                    }
                }
                rest = tail;
            } else {
                shape.literal.push(brace);
                rest = after;
            }
        }
        shape.literal.push_str(rest);
        shape
    }

    fn safe_quoted_message(&self, message: &str) -> bool {
        (!self.has_holes || self.all_quoted)
            && QUOTES.iter().enumerate().all(|(i, quote)| !self.quotes[i] || self.literal.matches(*quote).count() == message.matches(*quote).count())
    }
}

fn external_ambiguous(message: &str, captures: &[(&str, &str)]) -> bool {
    captures.iter().any(|(_, value)| {
        if value.is_empty() {
            return false;
        }
        // A captured value comes from this message. Invalid spans cannot establish a safe match.
        let Some(at) = (value.as_ptr() as usize).checked_sub(message.as_ptr() as usize) else { return true };
        let Some(end) = at.checked_add(value.len()) else { return true };
        let (Some(before), Some(after)) = (message.get(..at), message.get(end..)) else { return true };
        [('`', '`'), ('\'', '\''), ('"', '"'), ('“', '”')]
            .into_iter()
            .any(|(open, close)| before.ends_with(open) && after.starts_with(close) && (value.contains(open) || value.contains(close)))
    })
}

pub(super) fn ambiguous(source: &str, values: &[(&str, &str)]) -> bool {
    values.iter().any(|(name, value)| {
        let slot = format!("{{{name}}}");
        value.contains('`') && (source.contains(&format!("`{slot}")) || source.contains(&format!("{slot}`")))
    })
}

/// Fills in the `{name}` placeholders of a translated template in one pass, so a value that itself
/// holds `{…}` (a macro or sheet name) is shown as it is and never filled again. A placeholder
/// without a value stays as written.
pub fn fill(template: &str, values: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some((before, after)) = rest.split_once('{') {
        out.push_str(before);
        let value = after.split_once('}').and_then(|(name, tail)| values.iter().find(|(key, _)| *key == name).map(|(_, value)| (*value, tail)));
        match value {
            Some((value, tail)) => {
                out.push_str(value);
                rest = tail;
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// The values that [`fill`] puts into `template` to give `text`, or `None` when `text` has
/// another shape. A `{name}` of lowercase letters and `_` is a placeholder; any other `{` is
/// text. Each placeholder takes the text up to the first copy of the literal after it (the last
/// one takes the rest), and a match counts only when filling the values back in gives `text`.
pub fn unfill<'a>(template: &'a str, text: &'a str) -> Option<Vec<(&'a str, &'a str)>> {
    enum Part<'a> {
        Text(String),
        Value(&'a str),
    }
    let mut parts = Vec::new();
    let mut literal = String::new();
    let mut rest = template;
    while let Some((before, after)) = rest.split_once('{') {
        literal.push_str(before);
        match after.split_once('}').filter(|(name, _)| !name.is_empty() && name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')) {
            Some((name, tail)) => {
                parts.push(Part::Text(std::mem::take(&mut literal)));
                parts.push(Part::Value(name));
                rest = tail;
            }
            None => {
                literal.push('{');
                rest = after;
            }
        }
    }
    literal.push_str(rest);
    parts.push(Part::Text(literal));

    // `parts` alternates text and placeholder, starting and ending with (maybe empty) text.
    let mut values = Vec::new();
    let mut rest = text;
    for (i, part) in parts.iter().enumerate() {
        match part {
            Part::Text(literal) => rest = rest.strip_prefix(literal.as_str())?,
            Part::Value(name) => {
                let Some(Part::Text(next)) = parts.get(i + 1) else { return None };
                let len = if i + 2 == parts.len() { rest.strip_suffix(next.as_str())?.len() } else { rest.find(next.as_str())? };
                values.push((*name, &rest[..len]));
                rest = &rest[len..];
            }
        }
    }
    (rest.is_empty() && fill(template, &values) == text).then_some(values)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tagged_catalogs_keep_valid_external_rows_registered() {
        let rows = "@msg\tinvalid `{cell_1}` for `{key_2}`\tClé `{key_2}`, cellule `{cell_1}`\n@msgplural\tseen `{x}`|saw `{x}`\tVu `{x}`|Repéré `{x}`\n@msg\tliteral {__gridcraft_probe} done\tLittéral {__gridcraft_probe} fini\n";
        let catalog = MessageCatalog::new("fr", "", rows).unwrap();
        assert!(catalog.i18n.check_all().is_empty(), "{:?}", catalog.i18n.check_all());
        let (marked, locale) = catalog.marked.as_ref().unwrap();
        assert!(marked.check_all().is_empty(), "{:?}", marked.check_all());
        assert!(marked.get(*locale, "@msg", "invalid `{cell_1}` for `{key_2}`").is_some());
        assert!(marked.get(*locale, "@msgplural", "seen `{x}`|seen `{x}`").is_some());
        assert_eq!(catalog.template("literal test done", &|_, _, value| Some(value.to_owned())).as_deref(), Some("Littéral test fini"));
    }
}

#[cfg(test)]
mod contract_tests {
    use super::*;

    fn catalog(rows: &str) -> MessageCatalog {
        let catalog = MessageCatalog::new("fr", "", rows).unwrap();
        assert!(catalog.i18n.check_all().is_empty(), "{:?}", catalog.i18n.check_all());
        catalog
    }

    #[test]
    fn captures_preserve_unicode_markers_braces_backslashes_and_repetition() {
        let catalog = catalog(
            "@msg\tvalue {data}\tTranslated {data}\n@msg\tpair {data} and {data}\tRepeated {data} and {data}\n@msg\tsize '{data}'\tSize translated '{data}'\n",
        );
        for value in ["abc", "Привет 日本語", "a|b||c", "{other}\\path", "`user`", "a and b", "\u{e000}0\u{e000}", "\u{e000}{__gridcraft_probe}"]
        {
            let message = format!("value {value}");
            assert_eq!(catalog.template(&message, &|_, _, v| Some(v.to_owned())), Some(format!("Translated {value}")));
        }
        assert_eq!(catalog.template("pair a and a", &|_, _, v| Some(v.to_owned())).as_deref(), Some("Repeated a and a"));
        assert_eq!(catalog.template("pair a and b", &|_, _, v| Some(v.to_owned())), None);
        assert_eq!(catalog.template("size ''", &|_, _, v| Some(v.to_owned())).as_deref(), Some("Size translated ''"));
        assert_eq!(catalog.template("size 'a'b'", &|_, _, v| Some(v.to_owned())), None);
    }

    #[test]
    fn pinned_message_byte_boundary_keeps_exact_channel_available() {
        let template = catalog("@msg\tvalue {data}\tTranslated {data}\n");
        for size in [1996, 1997, 1999, 2000, 2001] {
            let value = "x".repeat(size - "value ".len());
            let message = format!("value {value}");
            let shown = template.template(&message, &|_, _, v| Some(v.to_owned()));
            if size <= 2000 {
                assert_eq!(shown, Some(format!("Translated {value}")));
            } else {
                assert_eq!(shown, None);
            }
        }
        let exact = "x".repeat(2001);
        let catalog = catalog(&format!("@msg\t{exact}\tExact translation\n"));
        assert_eq!(catalog.exact(&exact).as_deref(), Some("Exact translation"));
    }
    #[test]
    fn quoted_boundary_and_placeholder_names_do_not_hide_capture_ambiguity() {
        let safe = catalog("@msg\tsize '{data}'\tSize translated '{data}'\n");
        for size in [1996, 1997, 1999, 2000, 2001] {
            let data = "x".repeat(size - "size ''".len());
            let message = format!("size '{data}'");
            assert_eq!(safe.template(&message, &|_, _, value| Some(value.to_owned())), (size <= 2000).then(|| format!("Size translated '{data}'")));
            let ambiguous = format!("size '{}\'x'", "x".repeat(size - "size ''x'".len()));
            assert_eq!(ambiguous.len(), size);
            assert_eq!(safe.template(&ambiguous, &|_, _, value| Some(value.to_owned())), None);
        }
        let tricky = catalog("@msg\tsize '{a'b}'\tSize translated '{a'b}'\n");
        assert_eq!(tricky.template("size 'value'", &|_, _, value| Some(value.to_owned())).as_deref(), Some("Size translated 'value'"));
        let boundary = format!("size '{}'", "x".repeat(2000 - "size ''".len()));
        assert_eq!(
            tricky.template(&boundary, &|_, _, value| Some(value.to_owned())),
            Some(format!("Size translated '{}'", "x".repeat(2000 - "size ''".len())))
        );
        let collision =
            catalog("@msg\tvalue {__gridcraft_probe} and {__gridcraft_probe_}\tTranslated {__gridcraft_probe} and {__gridcraft_probe_}\n");
        assert_eq!(
            collision.template("value \u{e000}0\u{e000} and {__gridcraft_probe}", &|_, _, value| Some(value.to_owned())).as_deref(),
            Some("Translated \u{e000}0\u{e000} and {__gridcraft_probe}")
        );
    }

    fn lookup(rows: &[(&str, &str, &str)], message: &str) -> Option<String> {
        let [(code, common, app)] = rows else { panic!("one locale expected") };
        let catalog = MessageCatalog::new(code, common, app).unwrap();
        assert!(catalog.i18n.check_all().is_empty());
        catalog.exact(message).or_else(|| catalog.template(message, &|_, _, value| Some(value.to_owned())))
    }

    #[test]
    fn external_capture_guard_follows_quoted_and_literal_brace_grammar() {
        for (row, source, safe, safe_translation, ambiguous) in [
            (
                "@msg\tinvalid '{cell_1}' for '{key_2}'\tClé '{key_2}', cellule '{cell_1}'\n",
                "invalid '{cell_1}' for '{key_2}'",
                "invalid 'x' for 'destination'",
                "Clé 'destination', cellule 'x'",
                "invalid 'x' for 'y' for 'destination'",
            ),
            (
                "@msg\tinvalid \"{cell_1}\" for \"{key_2}\"\tClé \"{key_2}\", cellule \"{cell_1}\"\n",
                "invalid \"{cell_1}\" for \"{key_2}\"",
                "invalid \"x\" for \"destination\"",
                "Clé \"destination\", cellule \"x\"",
                "invalid \"x\" for \"y\" for \"destination\"",
            ),
            (
                "@msg\t{{log}} invalid `{cell_1}` for `{key_2}`\t{{log}} clé `{key_2}`, cellule `{cell_1}`\n",
                "{{log}} invalid `{cell_1}` for `{key_2}`",
                "{log} invalid `x` for `destination`",
                "{log} clé `destination`, cellule `x`",
                "{log} invalid `x` for `y` for `destination`",
            ),
            (
                "@msg\tinvalid “{cell_1}” for “{key_2}”\tClé “{key_2}”, cellule “{cell_1}”\n",
                "invalid “{cell_1}” for “{key_2}”",
                "invalid “x” for “destination”",
                "Clé “destination”, cellule “x”",
                "invalid “x” for “y” for “destination”",
            ),
        ] {
            let rows = [("fr", "", row)];
            let (i18n, problems) = I18n::from_owned([("fr".to_owned(), String::new(), row.to_owned())], &["fr"]);
            assert!(problems.is_empty(), "{problems:?}");
            assert!(i18n.check_all().is_empty(), "{:?}", i18n.check_all());
            assert!(i18n.get(i18n.from_code("fr").unwrap(), "@msg", source).is_some());
            assert_eq!(lookup(&rows, safe).as_deref(), Some(safe_translation));
            assert_eq!(lookup(&rows, ambiguous), None);
        }
    }

    #[test]
    fn external_capture_probe_handles_repeated_names_and_empty_quotes() {
        let rows: &craft_i18n::Embedded =
            &[("fr", "", "@msg\tseen `{x_1}` then `{x_1}`\tVu `{x_1}` puis `{x_1}`\n@msg\tempty `{name_2}` allowed\tVide `{name_2}` admis\n")];
        let (i18n, problems) = I18n::new(rows, &["fr"]);
        assert!(problems.is_empty(), "{problems:?}");
        assert!(i18n.check_all().is_empty(), "{:?}", i18n.check_all());
        assert!(i18n.get(i18n.from_code("fr").unwrap(), "@msg", "seen `{x_1}` then `{x_1}`").is_some());
        assert_eq!(lookup(rows, "seen `x` then `x`").as_deref(), Some("Vu `x` puis `x`"));
        assert_eq!(lookup(rows, "seen `x` then `y`"), None);
        assert_eq!(i18n.message(i18n.from_code("fr").unwrap(), "empty `` allowed"), "Vide `` admis");
        assert_eq!(lookup(rows, "empty `` allowed").as_deref(), Some("Vide `` admis"));
    }

    #[test]
    fn plural_source_forms_reject_ambiguous_split() {
        static CATALOGS: &craft_i18n::Embedded = &[(
            "fr",
            "",
            "@msgplural\tinvalid cell reference `{cell}` for `{key}`|invalid cell references `{cell}` for `{key}`\tSingulier `{key}` puis `{cell}`|Pluriel `{key}` puis `{cell}`\n",
        )];
        let (i18n, problems) = I18n::new(CATALOGS, &["fr"]);
        assert!(problems.is_empty(), "{problems:?}");
        assert!(i18n.check_all().is_empty(), "{:?}", i18n.check_all());
        assert_eq!(lookup(CATALOGS, "invalid cell references `x` for `destination`").as_deref(), Some("Pluriel `destination` puis `x`"));
        assert_eq!(lookup(CATALOGS, "invalid cell reference `x` for `y` for `destination`"), None);
        assert_eq!(lookup(CATALOGS, "invalid cell references `x` for `y` for `destination`"), None);
    }

    #[test]
    fn quoted_digit_named_captures_reject_ambiguous_split() {
        static CATALOGS: &craft_i18n::Embedded =
            &[("fr", "", "@msg\tinvalid cell reference `{cell_1}` for `{key_2}`\tClé `{key_2}`, cellule `{cell_1}`\n")];
        let (i18n, problems) = I18n::new(CATALOGS, &["fr"]);
        assert!(problems.is_empty(), "{problems:?}");
        assert!(i18n.check_all().is_empty(), "{:?}", i18n.check_all());
        assert_eq!(
            i18n.get(i18n.from_code("fr").unwrap(), "@msg", "invalid cell reference `{cell_1}` for `{key_2}`"),
            Some("Clé `{key_2}`, cellule `{cell_1}`")
        );
        assert_eq!(lookup(CATALOGS, "invalid cell reference `x` for `destination`").as_deref(), Some("Clé `destination`, cellule `x`"));
        assert_eq!(lookup(CATALOGS, "invalid cell reference `x` for `y` for `destination`"), None);
    }

    #[test]
    fn generated_external_placeholder_names_follow_the_pinned_matcher() {
        let mut seed = 0x9e37_79b9_u32;
        let alphabet = ['a', 'z', '1', '9', '_', '-', 'é'];
        for _ in 0..48 {
            let name: String = (0..5)
                .map(|_| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    alphabet[(seed as usize) % alphabet.len()]
                })
                .collect();
            let source = format!("invalid `{{{name}}}` for `{{key_2}}`");
            let row = format!("@msg\t{source}\tClé `{{key_2}}`, cellule `{{{name}}}`\n");
            let (i18n, problems) = I18n::from_owned([("fr".to_owned(), String::new(), row.clone())], &["fr"]);
            assert!(problems.is_empty(), "{problems:?}");
            assert!(i18n.check_all().is_empty(), "{name:?}: {:?}", i18n.check_all());
            let locale = i18n.from_code("fr").unwrap();
            assert!(i18n.get(locale, "@msg", &source).is_some());
            let catalog = MessageCatalog::new("fr", "", &row).unwrap();
            assert_eq!(
                catalog.template("invalid `x` for `destination`", &|_, _, value| Some(value.to_owned())).as_deref(),
                Some("Clé `destination`, cellule `x`"),
                "{name:?}"
            );
            assert_eq!(catalog.template("invalid `x` for `y` for `destination`", &|_, _, value| Some(value.to_owned())), None, "{name:?}");
        }
    }
}

#[cfg(test)]
mod fredapps_regressions {
    use super::*;

    fn catalog(rows: &str) -> MessageCatalog {
        let c = MessageCatalog::new("fr", "", rows).unwrap();
        assert!(c.i18n.check_all().is_empty(), "{:?}", c.i18n.check_all());
        c
    }

    #[test]
    fn original_captures_are_validated_even_when_data_contains_the_probe_marker() {
        let c = catalog("@msg\tinvalid cell reference `{cell}` for `{key}`\tClé `{key}`, cellule `{cell}`\n");
        for value in ["destination", "destination\u{e000}safe", "{Q}\\file|x", "safe 'nested' name"] {
            assert_eq!(
                c.template(&format!("invalid cell reference `x` for `{value}`"), &|_, _, v| Some(v.to_owned())),
                Some(format!("Clé `{value}`, cellule `x`"))
            );
        }
        for message in ["invalid cell reference `x` for `y`\u{e000} for `z`", "invalid cell reference `x` for `y` for `z`"] {
            assert_eq!(c.template(message, &|_, _, v| Some(v.to_owned())), None, "{message:?}");
        }
    }

    #[test]
    fn unmatched_literal_braces_keep_their_original_catalog_meaning() {
        for (row, message, expected) in [
            ("@msg\tunexpected {token}\tInattendu {token} {\n", "unexpected end of formula", "Inattendu end of formula {"),
            ("@msg\tvalue {name} {\tNom {name} {\n", "value A {", "Nom A {"),
            ("@msg\tvalue {name} }}\tNom {name} }}\n", "value A }", "Nom A }"),
            ("@msg\tvalue {name}\tNom {name} {{\n", "value A", "Nom A {"),
        ] {
            let c = catalog(row);
            assert_eq!(c.template(message, &|_, _, v| Some(v.to_owned())).as_deref(), Some(expected), "{row:?}");
        }
    }

    #[test]
    fn only_the_selected_plural_source_controls_quote_validation_at_the_byte_limit() {
        let c = catalog("@msgplural\tno sheet named `{sheet}`|no sheets named '{sheet}'\tFeuille `{sheet}` absente|Feuille `{sheet}` absente\n");
        for (prefix, quote) in [("no sheet named ", '`'), ("no sheets named ", '\'')] {
            for size in [1995, 1996, 1997, 1999, 2000, 2001] {
                let value = "x".repeat(size - prefix.len() - 2);
                let message = format!("{prefix}{quote}{value}{quote}");
                assert_eq!(message.len(), size);
                assert_eq!(
                    c.template(&message, &|_, _, v| Some(v.to_owned())),
                    (size <= 2000).then(|| format!("Feuille `{value}` absente")),
                    "{prefix}, {size}"
                );
            }
        }
    }
}

#[cfg(test)]
mod single_match_invariants {
    use super::*;

    fn catalog(rows: &str) -> MessageCatalog {
        let c = MessageCatalog::new("fr", "", rows).unwrap();
        assert!(c.i18n.check_all().is_empty());
        c
    }

    #[test]
    fn capture_policy_is_applied_once_to_the_match_that_is_returned() {
        let c = catalog("@msg\tvalue {data}\tShown {data}\n@msg\tother {data}\tChanged {data}\n");
        let calls = Cell::new(0);
        assert_eq!(
            c.template("value x", &|_, _, value| {
                calls.set(calls.get() + 1);
                Some(format!("{value}:{}", calls.get()))
            })
            .as_deref(),
            Some("Shown x:1")
        );
        assert_eq!(calls.get(), 1);
        assert_eq!(c.template("value other x", &|_, _, _| None).as_deref(), Some("Shown other x"));
        let mixed = catalog("@msg\tinvalid `{cell}` for `{key}` because {why}\tClé `{key}`, cellule `{cell}` : {why}\n");
        assert_eq!(mixed.template("invalid `x` for `y` for `z` because failure", &|_, _, value| Some(value.to_owned())), None);
    }

    #[test]
    fn deterministic_capture_data_roundtrips_without_becoming_a_template() {
        let c = catalog(
            "@msg\tvalue {data}\tShown {data}\n@msg\tquoted `{data}`\tCité `{data}`\n@msg\trepeat `{data}` then `{data}`\tDeux `{data}` puis `{data}`\n",
        );
        let alphabet = ['a', '日', 'é', '\u{e000}', '{', '}', '\\', '|', '\'', '"', '`', '\t', '\n'];
        let mut seed = 0xd1b5_4a32_u32;
        for n in 0..96 {
            let value: String = (0..n % 23)
                .map(|_| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    alphabet[(seed as usize) % alphabet.len()]
                })
                .collect();
            assert_eq!(
                c.template(&format!("value {value}"), &|_, _, v| Some(v.to_owned())),
                (!value.is_empty()).then(|| format!("Shown {value}")),
                "seed step {n}"
            );
            let safe = !value.contains('`');
            assert_eq!(
                c.template(&format!("quoted `{value}`"), &|_, _, v| Some(v.to_owned())),
                safe.then(|| format!("Cité `{value}`")),
                "seed step {n}"
            );
            assert_eq!(
                c.template(&format!("repeat `{value}` then `{value}`"), &|_, _, v| Some(v.to_owned())),
                safe.then(|| format!("Deux `{value}` puis `{value}`")),
                "seed step {n}"
            );
        }
    }

    #[test]
    fn overlapping_plural_sources_keep_the_pinned_replacement_and_specificity_order() {
        let c =
            catalog("@msgplural\tseen `{x}`|saw `{x}`\tAncien `{x}`|Ancien `{x}`\n@msgplural\tseen `{x}`|found `{x}`\tNouveau `{x}`|Nouveau `{x}`\n");
        for (message, expected) in [("seen `a`", "Nouveau `a`"), ("saw `a`", "Ancien `a`"), ("found `a`", "Nouveau `a`")] {
            assert_eq!(c.template(message, &|_, _, v| Some(v.to_owned())).as_deref(), Some(expected));
        }
    }

    #[test]
    fn output_tags_are_not_matched_against_diagnostic_data() {
        let c = catalog("@msg\tquoted `{data}`\tCité `{data}`\n");
        assert_eq!(c.template("\u{e000}0\u{e000}not a diagnostic", &|_, _, v| Some(v.to_owned())), None);
        assert_eq!(c.template("quoted `\u{e000}0\u{e000}name`", &|_, _, v| Some(v.to_owned())).as_deref(), Some("Cité `\u{e000}0\u{e000}name`"));
        // If a no-hook rendered output is indistinguishable from no match, preserve the input.
        let collision = catalog("@msg\t\u{e000}0\u{e000}quoted `{data}`\tquoted `{data}`\n");
        assert_eq!(collision.template("\u{e000}0\u{e000}quoted `x`", &|_, _, v| Some(v.to_owned())), None);
        let identity = catalog("@msg\tquoted `{data}`\tquoted `{data}`\n");
        assert_eq!(identity.template("quoted `x`", &|_, _, v| Some(v.to_owned())).as_deref(), Some("quoted `x`"));
    }

    #[test]
    fn tagged_catalog_roundtrip_keeps_escaped_fields_and_rejects_bad_rows() {
        let c = catalog("@msg\tpath {data}\\\\end\tShown\\t{data}\\\\tail\\nend\n");
        assert_eq!(c.template("path 日本\\file{Q}\\end", &|_, _, v| Some(v.to_owned())).as_deref(), Some("Shown\t日本\\file{Q}\\tail\nend"));
        for bad in ["@msg\tvalue {x}\tShown {other}\n", "@msg\tvalue {x}\tShown {x}\n@msg\tvalue {x}\tAgain {x}\n"] {
            assert!(MessageCatalog::new("fr", "", bad).is_err());
            assert!(checked_catalog("fr", String::new(), bad.to_owned()).is_err());
        }
    }
}
