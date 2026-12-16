//! Translations. All UI text is written in English in the code and wrapped in `tr!`;
//! `it.rs` maps each English string to Italian. A test checks that nothing is missing.

use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

mod it;

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize, Default)]
pub enum LangPref {
    #[default]
    Auto,
    English,
    Italian,
}

static LANG: AtomicU8 = AtomicU8::new(0); // 0 = English, 1 = Italian

fn table() -> &'static HashMap<&'static str, &'static str> {
    static T: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    T.get_or_init(|| it::PAIRS.iter().copied().collect())
}

#[cfg(test)]
pub fn italian_table() -> &'static HashMap<&'static str, &'static str> {
    table()
}

/// Language of the Windows user interface (or of the LANG variable elsewhere).
pub fn system_is_italian() -> bool {
    #[cfg(windows)]
    {
        // LANGID: the primary language is in the low 10 bits; 0x10 = Italian
        let id = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
        id & 0x3ff == 0x10
    }
    #[cfg(not(windows))]
    {
        std::env::var("LANG")
            .map(|l| l.starts_with("it"))
            .unwrap_or(false)
    }
}

pub fn set(pref: LangPref) {
    let it = match pref {
        LangPref::Auto => system_is_italian(),
        LangPref::English => false,
        LangPref::Italian => true,
    };
    LANG.store(it as u8, Ordering::Relaxed);
}

pub fn is_italian() -> bool {
    LANG.load(Ordering::Relaxed) == 1
}

/// Translates an English string (returns it unchanged if there is no translation).
pub fn t(en: &'static str) -> &'static str {
    if is_italian() {
        table().get(en).copied().unwrap_or(en)
    } else {
        en
    }
}

/// `tr!("text")` or `tr!("{n} files", n = 3)`: placeholders are replaced after translating.
#[macro_export]
macro_rules! tr {
    ($s:literal) => {
        $crate::i18n::t($s)
    };
    ($s:literal, $($k:ident = $v:expr),+ $(,)?) => {{
        let mut s = $crate::i18n::t($s).to_string();
        $( s = s.replace(concat!("{", stringify!($k), "}"), &format!("{}", $v)); )+
        s
    }};
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every `tr!("...")` in the sources must have an Italian translation.
    #[test]
    fn all_strings_translated() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut missing = Vec::new();
        let mut stack = vec![root];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                    continue;
                }
                if p.extension().map(|x| x != "rs").unwrap_or(true)
                    || p.ends_with("it.rs")
                    || p.ends_with("i18n.rs")
                {
                    continue;
                }
                let src = std::fs::read_to_string(&p).unwrap();
                let mut rest = src.as_str();
                while let Some(i) = rest.find("tr!(") {
                    rest = rest[i + 4..].trim_start();
                    // also `tr!(\n    "…"` (rustfmt splits long calls)
                    let Some(r) = rest.strip_prefix('"') else { continue };
                    rest = r;
                    // literal up to the closing quote (handles \" escapes)
                    let mut end = 0;
                    let b = rest.as_bytes();
                    while end < b.len() && !(b[end] == b'"' && (end == 0 || b[end - 1] != b'\\')) {
                        end += 1;
                    }
                    let lit = rest[..end]
                        .replace("\\\\", "\u{0}")
                        .replace("\\\"", "\"")
                        .replace("\\n", "\n")
                        .replace('\u{0}', "\\");
                    if !table().contains_key(lit.as_str()) {
                        missing.push(format!(
                            "{}: {lit}",
                            p.file_name().unwrap().to_string_lossy()
                        ));
                    }
                    rest = &rest[end..];
                }
            }
        }
        missing.sort();
        missing.dedup();
        assert!(
            missing.is_empty(),
            "Missing Italian translations ({}):\n{}",
            missing.len(),
            missing.join("\n")
        );
    }
}
