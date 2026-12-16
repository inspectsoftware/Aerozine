use std::collections::HashMap;
use std::fmt::Display;
use std::sync::OnceLock;

pub const LANGS: [&str; 18] = ["en", "ar", "bs", "de", "es", "fil", "fr", "id", "ja", "ko", "pl", "pt", "ru", "sv", "th", "tr", "vi", "zh"];

fn source(lang: &str) -> &'static str {
    match lang {
        "ar" => include_str!("../locales/ar.json"),
        "bs" => include_str!("../locales/bs.json"),
        "de" => include_str!("../locales/de.json"),
        "es" => include_str!("../locales/es.json"),
        "fil" => include_str!("../locales/fil.json"),
        "fr" => include_str!("../locales/fr.json"),
        "id" => include_str!("../locales/id.json"),
        "ja" => include_str!("../locales/ja.json"),
        "ko" => include_str!("../locales/ko.json"),
        "pl" => include_str!("../locales/pl.json"),
        "pt" => include_str!("../locales/pt.json"),
        "ru" => include_str!("../locales/ru.json"),
        "sv" => include_str!("../locales/sv.json"),
        "th" => include_str!("../locales/th.json"),
        "tr" => include_str!("../locales/tr.json"),
        "vi" => include_str!("../locales/vi.json"),
        "zh" => include_str!("../locales/zh.json"),
        _ => "{}",
    }
}

pub fn base(language: &str) -> &'static str {
    let lower = language.to_ascii_lowercase();
    let primary = lower.split(['-', '_']).next().unwrap_or_default();
    LANGS.into_iter().find(|l| *l == primary).unwrap_or("en")
}

fn catalog(lang: &str) -> &'static HashMap<String, String> {
    static ALL: [OnceLock<HashMap<String, String>>; LANGS.len()] = [const { OnceLock::new() }; LANGS.len()];
    let i = LANGS.iter().position(|l| *l == lang).unwrap_or(0);
    ALL[i].get_or_init(|| {
        serde_json::from_str(source(LANGS[i])).unwrap_or_else(|e| {
            log::warn!("launch card: the {} strings are broken: {e}", LANGS[i]);
            HashMap::new()
        })
    })
}

pub fn t(language: &str, key: &'static str, args: &[(&str, &dyn Display)]) -> String {
    let text = catalog(base(language)).get(key).map_or(key, String::as_str);
    args.iter().fold(text.to_owned(), |out, (name, value)| out.replace(&format!("{{{name}}}"), &value.to_string()))
}

#[cfg(test)]
pub const KEYS: &[&str] = &[
    "Starting Roblox",
    "Roblox is up",
    "Finding a server",
    "Joining server",
    "Joined",
    "Launch",
    "Roblox up",
    "Server",
    "Joining",
    "Roblox is taking longer than usual",
    "Players",
    "Rating",
    "Region",
    "Public",
    "Specific",
    "Private",
    "Unknown",
    "Open {app}",
    "Close",
    "Install Roblox",
    "Roblox isn't installed",
    "Install Roblox, then open the game again.",
    "This QA build is locked",
    "Open {app} and sign in to the QA channel to play.",
    "Couldn't start Roblox",
    "Roblox didn't start",
    "Roblox closed before it opened. Open {app} to try again.",
    "Couldn't sign in",
    "Roblox couldn't sign in to this account. Open {app} to check it.",
    "Couldn't join",
    "Roblox lost the connection before the game loaded.",
    "Roblox isn't responding",
    "Roblox didn't start within a minute. Open {app} to try again.",
    "Roblox",
    "{game} launching: {status}",
    "Place {id}",
    "by {name}",
    "Ready in {seconds} s",
    "{seconds} s",
];

#[cfg(test)]
mod tests {
    use super::*;

    fn placeholders(s: &str) -> Vec<&str> {
        let mut out: Vec<&str> = s.split('{').skip(1).filter_map(|p| p.split_once('}').map(|(name, _)| name)).collect();
        out.sort_unstable();
        out
    }

    #[test]
    fn every_catalog_parses_and_keeps_the_placeholders() {
        for lang in LANGS.into_iter().skip(1) {
            let all: HashMap<String, String> = serde_json::from_str(source(lang)).unwrap_or_else(|e| panic!("{lang}: {e}"));
            for (key, text) in &all {
                assert!(KEYS.contains(&key.as_str()), "{lang}: {key:?} is no card string");
                assert_eq!(placeholders(key), placeholders(text), "{lang}: {key:?}");
            }
        }
    }

    #[test]
    fn every_language_has_every_card_string() {
        for lang in LANGS.into_iter().skip(1) {
            let missing: Vec<_> = KEYS.iter().filter(|k| !catalog(lang).contains_key(**k)).collect();
            assert!(missing.is_empty(), "{lang} lacks {missing:?}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn every_string_the_card_draws_is_listed() {
        let draw = include_str!("card/draw.rs");
        for used in draw.split("t(\"").skip(1).filter_map(|rest| rest.split_once('"').map(|(key, _)| key)) {
            assert!(KEYS.contains(&used), "{used:?} is drawn but has no translations");
        }
    }

    #[test]
    fn languages_fall_back_to_english() {
        assert_eq!(base("pt-BR"), "pt");
        assert_eq!(base("zh_CN"), "zh");
        assert_eq!(base("xx"), "en");
        assert_eq!(base(""), "en");
        assert_eq!(t("xx", "Open {app}", &[("app", &"Aerozine")]), "Open Aerozine");
        assert_eq!(t("en", "Ready in {seconds} s", &[("seconds", &"3.9")]), "Ready in 3.9 s");
    }
}
