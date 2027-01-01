//! The app in the listener's language.
//!
//! English is written in the code; `lang/<code>.po` has the rest, in the format translators'
//! tools know (Poedit, Weblate). The interface's texts are marked `@tr("…")` and come here
//! through Slint ([`for_slint`]). The Rust side says things in English as it always did, and
//! they're turned where they're shown ([`t`]): a text with names in it ("Added “X” to Y") is
//! recognised by what stands around them.
//!
//! A file in `~/.config/liquify/languages/` is used before the one that came with Liquify, so
//! a translation can be tried without building anything.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::OnceLock;

/// What comes with Liquify: code, its own name, the file.
const BUNDLED: [(&str, &str, &str); 1] = [("ar", "العربية", include_str!("../../lang/ar.po"))];
const RIGHT_TO_LEFT: [&str; 6] = ["ar", "fa", "he", "ur", "ckb", "ps"];

struct Table {
    code: String,
    /// Each text's forms (more than one where a number decides).
    exact: HashMap<String, Vec<String>>,
    /// Texts with names in them: what stands around those, and the translation.
    around: Vec<(Vec<String>, String)>,
}
static NOW: OnceLock<Option<Table>> = OnceLock::new();

/// Chooses the language for this run (`wanted`: a code, or empty for the system's).
pub fn init(wanted: &str) {
    let system;
    let code = if wanted.is_empty() {
        system = sys_locale::get_locale().unwrap_or_default();
        system.split(['-', '_', '.']).next().unwrap_or_default()
    } else {
        wanted
    };
    let _ = NOW.set(text_of(code).map(|po| table(code, &po)));
}

fn folder() -> PathBuf {
    super::config::config_dir().join("languages")
}

fn text_of(code: &str) -> Option<Cow<'static, str>> {
    let plain = !code.is_empty() && code.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if let Some(own) = plain.then(|| std::fs::read_to_string(folder().join(format!("{code}.po"))).ok()).flatten() {
        return Some(own.into());
    }
    BUNDLED.iter().find(|b| b.0 == code).map(|b| b.2.into())
}

/// The languages to choose from: (code, name), English first.
pub fn all() -> Vec<(String, String)> {
    let mut out = vec![("en".to_string(), "English".to_string())];
    out.extend(BUNDLED.iter().map(|b| (b.0.to_string(), b.1.to_string())));
    for f in std::fs::read_dir(folder()).into_iter().flatten().flatten() {
        let name = f.file_name().to_string_lossy().into_owned();
        if let Some(code) = name.strip_suffix(".po").filter(|c| !out.iter().any(|(o, _)| o == c)) {
            out.push((code.into(), code.into()));
        }
    }
    out
}

fn now() -> Option<&'static Table> {
    NOW.get()?.as_ref()
}

pub fn right_to_left() -> bool {
    now().is_some_and(|t| RIGHT_TO_LEFT.contains(&t.code.as_str()))
}

/// `s` in the listener's language, or as it is.
pub fn t(s: &str) -> String {
    now().map_or_else(|| s.to_string(), |table| table.say(s))
}

/// `n` of something: `one` and `many` are the English texts, with `{n}` where the number goes.
pub fn count(n: impl TryInto<u64>, one: &str, many: &str) -> String {
    let n = n.try_into().unwrap_or_default();
    let forms = now().and_then(|t| Some((t, t.exact.get(one)?)));
    let text = match forms {
        Some((t, f)) => f.get(form(&t.code, n.min(u32::MAX as u64) as u32)).or(f.last()).map_or(many, String::as_str),
        None if n == 1 => one,
        None => many,
    };
    text.replace("{n}", &super::model::thousands(n))
}

/// `text` with `names` in its `{}`, for texts too short for [`t`] to know them by
/// ("{} and {}").
pub fn with(text: &str, names: &[&str]) -> String {
    let around = pieces(text);
    match now() {
        Some(table) => table.fill(table.exact.get(text).map_or(text, |f| f[0].as_str()), &around, names),
        None => around.iter().enumerate().map(|(i, a)| format!("{a}{}", names.get(i).unwrap_or(&""))).collect(),
    }
}

/// For Slint's `@tr`: the text with its `{}` still in it.
pub fn for_slint(text: &str, n: i32, plural: &str) -> Option<String> {
    let table = now()?;
    let forms = table.exact.get(text)?;
    let i = if plural.is_empty() { 0 } else { form(&table.code, n.unsigned_abs()) };
    Some(forms.get(i).or(forms.last())?.clone())
}

impl Table {
    fn say(&self, s: &str) -> String {
        if let Some(f) = self.exact.get(s) {
            return f[0].clone();
        }
        for (around, to) in &self.around {
            if let Some(names) = between(s, around).filter(|names| tells(around) || names.iter().all(|n| number(n))) {
                return self.fill(to, around, &names);
            }
        }
        // ("Album · 2019 · 12 songs")
        if s.contains(" · ") {
            return s.split(" · ").map(|part| self.say(part)).collect::<Vec<_>>().join(" · ");
        }
        s.to_string()
    }

    /// `to` with the names where its `{}`, `{0}`, `{1}`… are.
    fn fill(&self, to: &str, around: &[String], names: &[&str]) -> String {
        let (mut out, mut rest, mut i) = (String::new(), to, 0);
        while let Some((before, after)) = rest.split_once('{') {
            let Some((which, after)) = after.split_once('}') else { break };
            out.push_str(before);
            let n = which.parse().unwrap_or(i);
            i += 1;
            if let Some(name) = names.get(n) {
                // (Between “ and ” stands a title, which stays as it is.)
                let title = around[n].ends_with('“');
                out.push_str(&if title { (*name).to_string() } else { self.say(name) });
            }
            rest = after;
        }
        out + rest
    }
}

/// Whether there's enough text around the names to be sure it's this one: "{} and {}" fits
/// many a title. (With numbers in it, "12 MB" is no title.)
fn tells(around: &[String]) -> bool {
    around.iter().flat_map(|a| a.chars()).filter(|c| c.is_alphabetic()).count() >= 7
}

fn number(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit() || ".,:-".contains(c))
}

/// The names in `s`, when what's `around` them fits.
fn between<'a>(s: &'a str, around: &[String]) -> Option<Vec<&'a str>> {
    let (first, last) = (around.first()?, around.last()?);
    let mut rest = s.strip_prefix(first.as_str())?;
    let mut names = vec![];
    for a in &around[1..around.len() - 1] {
        let at = rest.find(a.as_str())?;
        names.push(&rest[..at]);
        rest = &rest[at + a.len()..];
    }
    names.push(rest.strip_suffix(last.as_str())?);
    Some(names)
}

/// Which form a number takes (as gettext counts them).
fn form(code: &str, n: u32) -> usize {
    let (ten, hundred) = (n % 10, n % 100);
    let slavic = |few: bool| if few { 1 } else { 2 };
    match code.split(['-', '_']).next().unwrap_or_default() {
        "ar" => match n {
            0..=2 => n as usize,
            _ if (3..=10).contains(&hundred) => 3,
            _ if hundred >= 11 => 4,
            _ => 5,
        },
        "ja" | "zh" | "ko" | "th" | "vi" | "id" | "ms" => 0,
        "fr" | "pt" | "fa" | "hy" => (n > 1) as usize,
        "ru" | "uk" | "be" | "sr" | "hr" | "bs" if ten == 1 && hundred != 11 => 0,
        "ru" | "uk" | "be" | "sr" | "hr" | "bs" => slavic((2..=4).contains(&ten) && !(12..=14).contains(&hundred)),
        "pl" if n == 1 => 0,
        "pl" => slavic((2..=4).contains(&ten) && !(12..=14).contains(&hundred)),
        "cs" | "sk" if n == 1 => 0,
        "cs" | "sk" => slavic((2..=4).contains(&n)),
        "he" if n == 2 => 1,
        "he" => 2 * (n != 1) as usize,
        _ => (n != 1) as usize,
    }
}

/// Reads a .po file: what has a translation that isn't marked as a guess.
fn table(code: &str, po: &str) -> Table {
    let rtl = RIGHT_TO_LEFT.contains(&code);
    let mut exact = HashMap::new();
    for entry in entries(po) {
        if !entry.id.is_empty() && !entry.fuzzy && entry.forms.iter().any(|f| !f.is_empty()) {
            // (A line that begins with a name or a number still reads from the right.)
            let forms: Vec<String> = entry.forms.into_iter().map(|f| if rtl && !begins_right(&f) { format!("\u{200F}{f}") } else { f }).collect();
            exact.insert(entry.id, forms);
        }
    }
    // The parts of a line ("{} · updates itself") may come in another one.
    let parts: Vec<(String, String)> = exact
        .iter()
        .flat_map(|(id, f)| {
            let (a, b): (Vec<&str>, Vec<&str>) = (id.split(" · ").collect(), f[0].split(" · ").collect());
            let same = a.len() == b.len() && a.len() > 1;
            a.into_iter().zip(b).filter(move |(a, b)| same && pieces(a).len() == pieces(b).len() && !b.contains("{1}")).map(|(a, b)| (a.to_string(), b.to_string())).collect::<Vec<_>>()
        })
        .filter(|(a, _)| pieces(a).concat().chars().any(char::is_alphabetic))
        .collect();
    for (a, b) in parts {
        exact.entry(a).or_insert_with(|| vec![b]);
    }
    let mut around: Vec<(Vec<String>, String)> = exact.iter().filter(|(id, _)| id.contains('{')).map(|(id, f)| (pieces(id), f[0].clone())).collect();
    // (What says the most first: “{}” alone fits nearly everything.)
    around.sort_by_key(|(a, _)| std::cmp::Reverse((a.iter().map(String::len).sum::<usize>(), a.join("\u{1}"))));
    Table { code: code.into(), exact, around }
}

/// Whether the first letter is one written from the right (nothing to mark without letters).
fn begins_right(s: &str) -> bool {
    !s.chars().any(|c| c as u32 >= 0x590) || s.chars().find(|c| c.is_alphabetic() || *c == '{').is_none_or(|c| c as u32 >= 0x590)
}

/// What stands around the `{…}` of `id`.
fn pieces(id: &str) -> Vec<String> {
    let (mut out, mut rest) = (vec![], id);
    while let Some((before, after)) = rest.split_once('{') {
        let Some((_, after)) = after.split_once('}') else { break };
        out.push(before.to_string());
        rest = after;
    }
    out.push(rest.to_string());
    out
}

#[derive(Default)]
struct Entry {
    id: String,
    forms: Vec<String>,
    fuzzy: bool,
}

fn entries(po: &str) -> Vec<Entry> {
    let mut out: Vec<Entry> = vec![];
    let mut now = Entry::default();
    // Where a line that is only "…" goes on.
    let mut at = "";
    for line in po.lines().map(str::trim).chain([""]) {
        let text = |from: &str| line[from.len()..].find('"').map(|i| unquote(&line[from.len() + i..])).unwrap_or_default();
        if line.starts_with("#,") {
            now.fuzzy = line.contains("fuzzy");
        } else if line.starts_with("msgid_plural") {
            at = "plural";
        } else if line.starts_with("msgid") {
            now.id = text("msgid");
            at = "id";
        } else if line.starts_with("msgstr") {
            now.forms.push(text("msgstr"));
            at = "str";
        } else if line.starts_with('"') {
            match (at, now.forms.last_mut()) {
                ("id", _) => now.id.push_str(&unquote(line)),
                ("str", Some(f)) => f.push_str(&unquote(line)),
                _ => {}
            }
        } else if line.is_empty() && !now.forms.is_empty() {
            out.push(std::mem::take(&mut now));
        }
    }
    out
}

fn unquote(s: &str) -> String {
    let s = s.trim().trim_start_matches('"');
    let s = s.strip_suffix('"').unwrap_or(s);
    let (mut out, mut c) = (String::with_capacity(s.len()), s.chars());
    while let Some(x) = c.next() {
        match (x, if x == '\\' { c.next() } else { None }) {
            ('\\', Some('n')) => out.push('\n'),
            ('\\', Some('t')) => out.push('\t'),
            ('\\', Some(y)) => out.push(y),
            _ => out.push(x),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const PO: &str = r#"
msgid ""
msgstr "Language: ar\n"

#: ui/a.slint
msgid "Home"
msgstr "الرئيسية"

msgid "Added “{}” to {}"
msgstr "أُضيفت “{}” إلى {}"

msgid "{} of {}"
msgstr "{1} / {0}"

msgid "{} · updates itself"
msgstr "{} · تتحدّث وحدها"

msgid "{} left the Jam"
msgstr "{} غادر"

msgid "a long "
"text\n"
msgstr ""
"نص "
"طويل\n"

msgid "{n} song"
msgid_plural "{n} songs"
msgstr[0] "0"
msgstr[1] "1"
msgstr[2] "2"
msgstr[3] "few"
msgstr[4] "many"
msgstr[5] "other"

#, fuzzy
msgid "Guess"
msgstr "x"

msgid "Not yet"
msgstr ""
"#;

    #[test]
    fn a_po_file_is_read_and_names_stay_in_place() {
        let t = table("ar", PO);
        assert_eq!(t.say("Home"), "الرئيسية");
        assert_eq!(t.say("Added “Home” to Home"), "أُضيفت “Home” إلى الرئيسية", "a title stays as it is");
        assert_eq!(t.say("3 of 9"), "9 / 3", "another order");
        assert_eq!(t.say("Ana left the Jam"), "\u{200F}Ana غادر", "a name at the start doesn't turn the line around");
        assert_eq!(t.say("a long text\n"), "نص طويل\n");
        assert_eq!(t.say("Black of night"), "Black of night", "a title that only looks like a text");
        assert_eq!(t.say("Home · 3 of 9 · Queen"), "الرئيسية · 9 / 3 · Queen", "each part of a line");
        assert_eq!(t.say("72 · updates itself · Home"), "72 · تتحدّث وحدها · الرئيسية", "a part of another line");
        for same in ["Guess", "Not yet", "Nobody translated this", ""] {
            assert_eq!(t.say(same), same);
        }
        let forms = &t.exact["{n} song"];
        let said: Vec<&str> = [0, 1, 2, 7, 11, 99, 100, 102, 103].iter().map(|n| forms[form("ar", *n)].as_str()).collect();
        assert_eq!(said, ["0", "1", "2", "few", "many", "many", "other", "other", "few"]);
    }

    /// Every language that comes with Liquify: each text keeps the places for its names.
    #[test]
    fn translations_keep_their_places() {
        for (code, _, po) in BUNDLED {
            for e in entries(po).iter().filter(|e| !e.id.is_empty()) {
                let holes = |s: &str| pieces(s).len();
                for f in e.forms.iter().filter(|f| !f.is_empty()) {
                    // (A form for one or two may leave the number out.)
                    assert!(holes(f) == holes(&e.id) || (e.forms.len() > 1 && holes(f) < holes(&e.id)), "{code}: {:?} -> {f:?}", e.id);
                }
            }
        }
    }
}
