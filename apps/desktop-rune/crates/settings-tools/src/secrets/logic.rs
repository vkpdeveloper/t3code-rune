//! Secret providers as the settings keep them: ids, checks on what is typed, and who reads them.

use serde_json::{Value, json};
use t3_prefs::server::ServerSettings;

pub const ONE_PASSWORD: &str = "one_password";

/// The slug of the name, or a numbered fallback when it has no letters. `None` once taken.
pub fn new_id(label: &str, taken: impl Fn(&str) -> bool) -> Option<String> {
    let lower = label.to_lowercase();
    let parts = lower.split(|letter: char| !letter.is_ascii_alphanumeric());
    let mut slug = parts.filter(|part| !part.is_empty()).collect::<Vec<_>>().join("-");
    slug.truncate(64);
    let slug = slug.trim_end_matches('-');
    if !slug.is_empty() {
        return (!taken(slug)).then(|| slug.to_owned());
    }
    let numbered = (2..).map(|n| format!("one-password-{n}"));
    std::iter::once("one-password".to_owned()).chain(numbered).find(|id| !taken(id))
}

pub use t3_prefs::server::one_password::{account_problem, is_reference};

/// Reads a setting that points at a secret provider instead of holding a value.
pub fn reference(value: &Value) -> Option<(&str, &str)> {
    Some((value["provider"].as_str()?, value["reference"].as_str()?))
}

/// The field name of each reference to `provider` inside a setting.
fn readers<'a>(value: &'a Value, provider: &str, key: &'a str, into: &mut Vec<&'a str>) {
    if reference(value).is_some_and(|(from, _)| from == provider) {
        return into.push(key);
    }
    match value {
        Value::Object(fields) => {
            fields.iter().for_each(|(key, value)| readers(value, provider, key, into));
        }
        Value::Array(items) => items.iter().for_each(|item| readers(item, provider, key, into)),
        _ => {}
    }
}

/// `apiKey` as "API key".
fn field_label(key: &str) -> String {
    if key.contains('.') {
        return key.to_owned();
    }
    let mut out = String::new();
    for letter in key.chars() {
        if letter.is_ascii_uppercase() && !out.is_empty() {
            out.push(' ');
        }
        out.push(letter.to_ascii_lowercase());
    }
    let words = out.split(' ').enumerate().map(|(index, word)| match word {
        "api" | "url" | "id" => word.to_uppercase(),
        word if index == 0 => {
            let mut letters = word.chars();
            letters
                .next()
                .map(|first| first.to_uppercase().chain(letters).collect())
                .unwrap_or_default()
        }
        word => word.to_owned(),
    });
    words.collect::<Vec<_>>().join(" ")
}

/// What reads from a provider and would stop working without it, as "{owner} · {field}".
pub fn uses(settings: &ServerSettings, provider: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut add = |owner: &str, value: &Value| {
        let mut keys = Vec::new();
        readers(value, provider, "", &mut keys);
        found.extend(keys.iter().map(|key| format!("{owner} \u{b7} {}", field_label(key))));
    };
    for (id, instance) in &settings.provider_instances {
        let instance = json!(instance);
        let owner = instance["displayName"].as_str().unwrap_or(id).to_owned();
        add(&owner, &instance["config"]);
        for variable in crate::common::list(&instance, "environment") {
            let name = variable["name"].as_str().unwrap_or_default();
            if reference(&variable["value"]).is_some_and(|(from, _)| from == provider) {
                add(&owner, &json!({name: variable["value"]}));
            }
        }
    }
    for (kind, value) in &settings.source_control_hosts {
        add(crate::source_control::forge_label(kind), value);
    }
    let named = |id: &str, value: &Value, address: &str| {
        let label = value["label"].as_str().or_else(|| value[address].as_str());
        label.unwrap_or(id).to_owned()
    };
    for (id, value) in &settings.usage_limit_sources {
        add(&named(id, value, "url"), value);
    }
    for (id, value) in &settings.text_generators {
        add(&named(id, value, "baseUrl"), value);
    }
    for value in settings.eas_device_hosts.iter().chain(&settings.simlock_device_hosts) {
        add(&named("", value, "id"), value);
    }
    let speech = json!(settings.cloud_speech_credentials);
    let speakers = [
        ("openai", "OpenAI"),
        ("xai", "Grok Voice Transcribe"),
        ("openrouter", "OpenRouter"),
        ("elevenlabs", "ElevenLabs"),
        ("gemini", "Gemini"),
    ];
    for (key, label) in speakers {
        if reference(&speech[key]).is_some_and(|(from, _)| from == provider) {
            found.push(format!("Voice \u{b7} {label}"));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_come_from_names() {
        assert_eq!(new_id(" Team Vault! ", |_| false).as_deref(), Some("team-vault"));
        assert_eq!(new_id("Team", |id| id == "team"), None);
        assert_eq!(new_id("仕事", |id| id == "one-password").as_deref(), Some("one-password-2"));
    }

    #[test]
    fn references_name_a_field() {
        for good in ["op://Private/GitHub/token", "op://a b/c/d/e", "op://v/i/f?attribute=otp"] {
            assert!(is_reference(good), "{good}");
        }
        for bad in ["op://v/i", "op://v/i/f/g/h", "op:// v/i/f", "https://v/i/f", "op://v/i/f?x"] {
            assert!(!is_reference(bad), "{bad}");
        }
    }

    #[test]
    fn field_names_can_start_with_unicode() {
        assert_eq!(field_label("équipeToken"), "Équipe token");
        assert_eq!(field_label("鍵"), "鍵");
        assert_eq!(field_label(""), "");
    }

    #[test]
    fn uses_are_named_by_owner_and_field() {
        let from = json!({"provider": "team", "reference": "op://v/i/f"});
        let mut settings = ServerSettings::default();
        settings
            .source_control_hosts
            .insert("github".into(), json!({"tokens": {"github.com": from}, "hosts": {}}));
        settings.text_generators.insert("local".into(), json!({"label": "Local", "apiKey": from}));
        let uses = uses(&settings, "team");
        assert_eq!(uses, ["GitHub \u{b7} github.com", "Local \u{b7} API key"]);
        assert!(super::uses(&settings, "other").is_empty());
    }
}
