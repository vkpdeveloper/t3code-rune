//! Searches over a made-up setup: Claude on two accounts, Codex, Gemini and 200 OpenCode names.

use serde_json::{Value, json};
use t3_prefs::server::ModelOptionDescriptor as Control;
use t3_prefs::types::OptionValue;

use crate::catalog::short_name;
use crate::search::Fields;
use crate::typed::{Candidate, Typed, find};

struct Known {
    account: &'static str,
    driver: &'static str,
    name: String,
    options: Vec<Control>,
}

fn select(id: &str, names: &[&str]) -> Value {
    let choice = |it: &&str| {
        let id = it.to_lowercase().replace("extra high", "xhigh");
        json!({ "id": id, "label": it })
    };
    let options: Vec<_> = names.iter().map(choice).collect();
    json!({ "type": "select", "id": id, "label": id, "options": options })
}

fn switch(id: &str) -> Value {
    json!({ "type": "boolean", "id": id, "label": id })
}

const TO_MAX: [&str; 5] = ["Low", "Medium", "High", "Extra High", "Max"];

fn setup() -> Vec<Known> {
    let mut all = Vec::new();
    let mut add = |account, driver, name: &str, options: Value| {
        let options = serde_json::from_value(options).unwrap();
        all.push(Known { account, driver, name: name.to_owned(), options });
    };
    for account in ["Claude", "Work"] {
        let size = select("contextWindow", &["200k", "1M"]);
        let effort = select("effort", &TO_MAX);
        let mut claude = |name: &str, options: Value| add(account, "claudeAgent", name, options);
        claude("Claude Opus 5.6", json!([effort, size, switch("fastMode")]));
        claude("Claude Opus 4.8", json!([effort, switch("fastMode")]));
        claude("Claude Sonnet 5.6", json!([effort, size]));
        claude("Claude Haiku 5.5", json!([switch("thinking")]));
    }
    let tiers = json!({ "type": "select", "id": "serviceTier", "label": "Speed", "options": [
        { "id": "default", "label": "Standard" }, { "id": "priority", "label": "Fast" }] });
    let mut codex = |name: &str, levels: &[&str], is_fast: bool| {
        let mut options = vec![select("reasoningEffort", levels)];
        options.extend(is_fast.then(|| tiers.clone()));
        add("Codex", "codex", name, options.into());
    };
    codex("GPT-6.3 Astra", &["Low", "Medium", "High", "Extra High", "Ultra"], true);
    codex("GPT-6.1 Terra", &TO_MAX[..4], true);
    codex("GPT-5.4", &["None", "Minimal", "Low", "Medium", "High"], true);
    codex("GPT-5.4 Mini", &TO_MAX[..3], false);
    codex("GPT-5.3 Codex", &TO_MAX, true);
    codex("GPT-5.1 Codex Max", &TO_MAX[..4], false);
    let thinking = select("thinking_level", &["Low", "High", "Dynamic"]);
    add("Gemini", "antigravity", "Gemini 3.5 Pro", json!([thinking]));
    add("Gemini", "antigravity", "Gemini 3.5 Flash", json!([thinking]));
    let mut open = |name: &str, options: Value| add("OpenCode", "opencode", name, options);
    open("Grok Code Fast 1", json!([]));
    open("Kimi K2.5", json!([select("variant", &["Low", "High"])]));
    open("DeepSeek V4.1 Flash Thinking", json!([]));
    open("MiniMax M3", json!([]));
    open("Qwen3 480B", json!([select("variant", &TO_MAX[..3])]));
    for at in 6..=200 {
        open(&format!("Model {at}"), json!([select("variant", &["Low", "High"])]));
    }
    all
}

/// Searches with Opus 5.6 on the work account in use, and says what Enter would take.
fn search(all: &[Known], query: &str) -> Vec<(usize, Typed)> {
    let shorts: Vec<String> = all.iter().map(|it| short_name(&it.name, it.driver)).collect();
    let candidates: Vec<Candidate> = all
        .iter()
        .zip(&shorts)
        .map(|(it, short)| Candidate {
            fields: Fields {
                name: &it.name,
                short_name: short,
                service: "",
                driver: it.driver,
                provider: it.account,
                slug: &it.name,
                is_favorite: false,
            },
            options: &it.options,
            siblings: match it.account {
                "Claude" => &["Work"],
                "Work" => &["Claude"],
                _ => &[],
            },
            is_current: it.account == "Work" && it.name == "Claude Opus 5.6",
            is_account_in_use: it.account == "Work",
        })
        .collect();
    find(query, ["Schnell", "Normal"], &candidates)
}

fn best(all: &[Known], query: &str) -> String {
    let Some((at, typed)) = search(all, query).into_iter().next() else { return "nothing".into() };
    let mut words = vec![format!("{}: {}", all[at].account, all[at].name)];
    words.extend(typed.set.iter().map(|it| match &it.value {
        OptionValue::Text(text) if text == "priority" => "fast".to_owned(),
        OptionValue::Text(text) if text == "default" => "standard".to_owned(),
        OptionValue::Text(text) => text.clone(),
        OptionValue::Bool(on) => match (it.id.as_str(), on) {
            ("fastMode", true) => "fast".to_owned(),
            ("fastMode", false) => "standard".to_owned(),
            (id, on) => format!("{id} {on}"),
        },
    }));
    words[1..].sort();
    words.join(" ")
}

const SEARCHES: [(&str, &str); 105] = [
    // The searches this was made for.
    ("opus 5.6", "Claude: Claude Opus 5.6"),
    ("opus 5.6 xh", "Work: Claude Opus 5.6 xhigh"),
    ("opus 5.6 extra high", "Work: Claude Opus 5.6 xhigh"),
    ("6.3 astra fast high", "Codex: GPT-6.3 Astra fast high"),
    ("6.1 fast high", "Codex: GPT-6.1 Terra fast high"),
    ("6.3 astra and fast high", "Codex: GPT-6.3 Astra fast high"),
    // Any order.
    ("high fast astra 6.3", "Codex: GPT-6.3 Astra fast high"),
    ("fast 6.3 high", "Codex: GPT-6.3 Astra fast high"),
    ("xh opus 5.6", "Work: Claude Opus 5.6 xhigh"),
    ("extra high opus", "Work: Claude Opus 5.6 xhigh"),
    ("opus extra high 5.6 fast", "Work: Claude Opus 5.6 fast xhigh"),
    // Every name of a level.
    ("opus low", "Work: Claude Opus 5.6 low"),
    ("opus med", "Work: Claude Opus 5.6 medium"),
    ("opus medium", "Work: Claude Opus 5.6 medium"),
    ("opus high", "Work: Claude Opus 5.6 high"),
    ("opus h", "Work: Claude Opus 5.6 high"),
    ("opus xhigh", "Work: Claude Opus 5.6 xhigh"),
    ("opus x-high", "Work: Claude Opus 5.6 xhigh"),
    ("opus x high", "Work: Claude Opus 5.6 xhigh"),
    ("opus extra", "Work: Claude Opus 5.6 xhigh"),
    ("opus extra-high", "Work: Claude Opus 5.6 xhigh"),
    ("opus max", "Work: Claude Opus 5.6 max"),
    ("OPUS XH", "Work: Claude Opus 5.6 xhigh"),
    ("astra ultra", "Codex: GPT-6.3 Astra ultra"),
    ("5.4 minimal", "Codex: GPT-5.4 minimal"),
    ("5.4 none", "Codex: GPT-5.4 none"),
    ("3.5 pro dynamic", "Gemini: Gemini 3.5 Pro dynamic"),
    ("haiku high", "Work: Claude Haiku 5.5 thinking true"),
    ("haiku off", "Work: Claude Haiku 5.5 thinking false"),
    // Fast, and not.
    ("opus fast", "Work: Claude Opus 5.6 fast"),
    ("opus quick", "Work: Claude Opus 5.6 fast"),
    ("opus standard", "Work: Claude Opus 5.6 standard"),
    ("astra slow", "Codex: GPT-6.3 Astra standard"),
    ("astra not fast", "Codex: GPT-6.3 Astra standard"),
    ("astra fast mode high effort", "Codex: GPT-6.3 Astra fast high"),
    ("opus schnell", "Work: Claude Opus 5.6 fast"),
    // Context size.
    ("opus 1m", "Work: Claude Opus 5.6 1m"),
    ("opus 1M xh", "Work: Claude Opus 5.6 1m xhigh"),
    ("sonnet 200k", "Work: Claude Sonnet 5.6 200k"),
    ("1m sonnet high", "Work: Claude Sonnet 5.6 1m high"),
    // Accounts.
    ("opus work", "Work: Claude Opus 5.6"),
    ("opus personal", "Claude: Claude Opus 5.6"),
    ("personal opus xh", "Claude: Claude Opus 5.6 xhigh"),
    ("work sonnet max", "Work: Claude Sonnet 5.6 max"),
    ("opus 4.8 personal fast", "Claude: Claude Opus 4.8 fast"),
    // Version numbers alone, and words run together.
    ("6.1", "Codex: GPT-6.1 Terra"),
    ("6.3", "Codex: GPT-6.3 Astra"),
    ("5.6", "Claude: Claude Opus 5.6"),
    ("4.8", "Claude: Claude Opus 4.8"),
    ("5.3", "Codex: GPT-5.3 Codex"),
    ("48", "Claude: Claude Opus 4.8"),
    ("opus56", "Claude: Claude Opus 5.6"),
    ("opus48", "Claude: Claude Opus 4.8"),
    ("astra63", "Codex: GPT-6.3 Astra"),
    ("63astra", "Codex: GPT-6.3 Astra"),
    ("opus5.6", "Claude: Claude Opus 5.6"),
    ("opus56 xh", "Work: Claude Opus 5.6 xhigh"),
    ("opus56xh", "Work: Claude Opus 5.6 xhigh"),
    ("astra63 fast high", "Codex: GPT-6.3 Astra fast high"),
    ("gpt-6.3-astra-high", "Codex: GPT-6.3 Astra high"),
    ("opus 48 max", "Work: Claude Opus 4.8 max"),
    ("gpt5.4 low", "Codex: GPT-5.4 low"),
    // A setting's word that is part of a real name.
    ("codex max", "Codex: GPT-5.1 Codex Max"),
    ("max", "Codex: GPT-5.1 Codex Max"),
    ("codex max high", "Codex: GPT-5.1 Codex Max high"),
    ("5.3 codex max", "Codex: GPT-5.3 Codex max"),
    ("grok code fast", "OpenCode: Grok Code Fast 1"),
    ("grok fast", "OpenCode: Grok Code Fast 1"),
    ("fast", "OpenCode: Grok Code Fast 1"),
    ("gpt mini", "Codex: GPT-5.4 Mini"),
    ("5.4 mini high", "Codex: GPT-5.4 Mini high"),
    ("minimax", "OpenCode: MiniMax M3"),
    ("minimax m3", "OpenCode: MiniMax M3"),
    ("deepseek flash", "OpenCode: DeepSeek V4.1 Flash Thinking"),
    ("qwen high", "OpenCode: Qwen3 480B high"),
    ("kimi high", "OpenCode: Kimi K2.5 high"),
    ("model 77 high", "OpenCode: Model 77 high"),
    // Settings alone are for the model in use.
    ("xh", "Work: Claude Opus 5.6 xhigh"),
    ("high", "Work: Claude Opus 5.6 high"),
    ("h", "Work: Claude Opus 5.6 high"),
    ("extra high 1m", "Work: Claude Opus 5.6 1m xhigh"),
    // A level the model lacks.
    ("opus ultra", "Work: Claude Opus 5.6 max"),
    ("terra max", "Codex: GPT-6.1 Terra xhigh"),
    ("terra none", "Codex: GPT-6.1 Terra low"),
    ("kimi medium", "OpenCode: Kimi K2.5 low"),
    ("gpt ultra", "Codex: GPT-6.3 Astra ultra"),
    ("codex xh", "Codex: GPT-5.3 Codex xhigh"),
    ("sonnet fast", "Work: Claude Sonnet 5.6"),
    ("grok high", "OpenCode: Grok Code Fast 1"),
    // While typing.
    ("opus 5.6 x", "Work: Claude Opus 5.6 xhigh"),
    ("opus 5.6 ext", "Work: Claude Opus 5.6 xhigh"),
    ("opus 5.6 extra h", "Work: Claude Opus 5.6 xhigh"),
    ("6.3 astra f", "Codex: GPT-6.3 Astra fast"),
    ("6.3 astra fast hi", "Codex: GPT-6.3 Astra fast high"),
    // Mistakes.
    ("opsu hihg", "Work: Claude Opus 5.6 high"),
    ("sonet max", "Work: Claude Sonnet 5.6 max"),
    ("astar fsat", "Codex: GPT-6.3 Astra fast"),
    ("opus meduim", "Work: Claude Opus 5.6 medium"),
    ("snnt", "Claude: Claude Sonnet 5.6"),
    ("gemni 3.5 low", "Gemini: Gemini 3.5 Pro low"),
    // Nonsense.
    ("pizza", "nothing"),
    ("zzqwx", "nothing"),
    ("!!!", "nothing"),
    ("opus banana", "nothing"),
    ("opus gemini", "nothing"),
];

#[test]
fn a_search_finds_the_model_and_its_settings() {
    let all = setup();
    let wrong: Vec<String> = SEARCHES
        .iter()
        .map(|(query, wanted)| (query, wanted, best(&all, query)))
        .filter(|(_, wanted, found)| found != *wanted)
        .map(|(query, wanted, found)| format!("{query:?}: wanted {wanted}, found {found}"))
        .collect();
    assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
}

#[test]
fn only_words_that_set_something_are_marked() {
    let all = setup();
    let marked = |query: &str| {
        let typed = search(&all, query).remove(0).1;
        typed.words.iter().map(|it| query[it.clone()].to_owned()).collect::<Vec<_>>()
    };
    assert_eq!(marked("6.3 astra fast high"), ["fast", "high"]);
    assert_eq!(marked("Extra  High opus work"), ["Extra  High", "work"]);
    assert_eq!(marked("opus56xh"), ["xh"]);
    // Part of the name, or nothing the model can do.
    for query in ["grok code fast", "codex max", "sonnet fast", "opus 5.6"] {
        assert!(marked(query).is_empty(), "{query}");
    }
}

#[test]
fn models_that_have_the_level_come_first() {
    let all = setup();
    let found = search(&all, "gpt max");
    let at = |name: &str| found.iter().position(|(at, _)| all[*at].name == name).unwrap();
    assert!(at("GPT-5.3 Codex") < at("GPT-6.3 Astra"));
    assert!(at("GPT-6.1 Terra") < at("GPT-5.4 Mini"));
}

/// How long a key takes, with optimization and `-- --ignored --nocapture`.
#[test]
#[ignore = "measures time"]
fn slowest_key() {
    let all = setup();
    let mut slowest = (std::time::Duration::ZERO, "");
    for (query, _) in SEARCHES {
        for end in query.char_indices().map(|(at, it)| at + it.len_utf8()) {
            let times = (0..5).map(|_| {
                let start = std::time::Instant::now();
                std::hint::black_box(search(&all, &query[..end]));
                start.elapsed()
            });
            slowest = slowest.max((times.min().unwrap(), &query[..end]));
        }
    }
    eprintln!("slowest key: {slowest:?} over {} models", all.len());
    assert!(slowest.0.as_millis() < 2, "{slowest:?}");
}
