//! A stand-in server in this process that lists made-up providers. The composer's scene has it too.

use std::net::{TcpListener, TcpStream};

use serde_json::{Value, json};
use tungstenite::{Message, WebSocket};

fn state() -> String {
    std::env::var("STATE").unwrap_or_default()
}

/// Answers on a free port and returns its address.
pub fn serve() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a free port");
    let url = format!("ws://{}/ws", listener.local_addr().expect("an address"));
    std::thread::spawn(move || {
        let stream = listener.accept().expect("the app connects").0;
        let mut socket = tungstenite::accept(stream).expect("a WebSocket");
        while let Ok(message) = socket.read() {
            if let Message::Text(frame) = message {
                let request: Value = serde_json::from_str(&frame).expect("JSON");
                if request["_tag"] == "Request" {
                    answer(&mut socket, &request);
                }
            }
        }
    });
    url
}

fn answer(socket: &mut WebSocket<TcpStream>, request: &Value) {
    let id = &request["id"];
    let mut send = |message: Value| {
        let _ = socket.send(Message::text(message.to_string()));
    };
    let ok = |value: Value| json!({ "_tag": "Exit", "requestId": id, "exit": { "_tag": "Success", "value": value } });
    match request["tag"].as_str().unwrap_or_default() {
        "subscribeServerConfig" => send(json!({ "_tag": "Chunk", "requestId": id,
            "values": [{ "version": 1, "type": "snapshot", "config": config() }] })),
        "server.getProviderRuntimeModeLimits" => {
            send(ok(json!({ "limits": [{ "mode": "auto", "reason": "user-settings" }] })))
        }
        // Only for the thread that has ended, which the fixtures list without its messages.
        "orchestration.subscribeThread" if request["payload"]["threadId"] == "issue" => {
            let run = json!({ "id": "issue-run", "ordinal": 1, "status": "completed",
                "startedAt": "2026-01-01T00:00:00.000Z" });
            let projection = json!({ "thread": { "id": "issue", "projectId": "field-notes",
                "title": "Dates are a day off in Lisbon", "latestRunId": "issue-run" }, "runs": [run] });
            send(json!({ "_tag": "Chunk", "requestId": id,
                "values": [{ "kind": "snapshot", "snapshotSequence": 1, "projection": projection }] }));
        }
        "orchestration.subscribePromptSuggestion" => {
            let words = "Add a test for the days around the clock change";
            send(json!({ "_tag": "Chunk", "requestId": id,
                "values": [{ "runId": "issue-run", "text": words }] }));
        }
        tag if tag.starts_with("subscribe") || tag.contains(".subscribe") => {}
        tag => {
            // A message can contain pasted text and private chip records.
            eprintln!("{tag}");
            send(ok(json!({})));
        }
    }
}

fn config() -> Value {
    let key = |command: &str, key: &str, shift: bool| {
        json!({ "command": command, "shortcut": { "key": key, "modKey": true, "shiftKey": shift,
            "metaKey": false, "ctrlKey": false, "altKey": false } })
    };
    let mut providers = if state() == "none" { json!([]) } else { providers() };
    let limited = state() == "used-up";
    if limited {
        providers[0]["usageLimits"] = json!({ "windows": [{ "id": "primary", "usedPercent": 100,
            "resetsAt": "2099-01-01T07:48:00.000Z" }] });
    }
    let model = |instance: &str, model: &str| {
        limited.then(|| json!({ "instanceId": instance, "model": model }))
    };
    let instances: serde_json::Map<_, _> = providers
        .as_array()
        .into_iter()
        .flatten()
        .map(|it| {
            let id = it["instanceId"].as_str().expect("an id").to_owned();
            let long = "my-tuned-model-with-a-very-long-name-that-does-not-fit";
            let custom = if id == "claudeAgent" { vec![long] } else { Vec::new() };
            let config = json!({ "customModels": custom });
            (id, json!({ "driver": it["driver"], "enabled": true, "config": config }))
        })
        .collect();
    json!({
        "environment": { "capabilities": { "modelCatalogRefresh": true, "sideChats": true } },
        "providers": providers,
        "settings": {
            "providerInstances": instances,
            "promptSuggestionsEnabled": true,
            // The fixtures' project has a default of its own.
            "projectSettingsOverrides": { "atlas": { "defaultModelSelection": model("codex", "gpt-5.4") } },
            "defaultModelSelection": model("codex", "gpt-5.4"),
            "fallbackModelSelection": model("claudeAgent", "claude-opus-4-8"),
            "favorites": [
                { "provider": "claudeAgent", "model": "claude-opus-4-8" },
                { "provider": "codex", "model": "gpt-5.4" },
            ],
        },
        "keybindings": [
            key("modelPicker.toggle", "m", true),
            key("composer.effort", "e", true),
            key("composer.increaseEffort", ".", true),
            key("composer.decreaseEffort", ",", true),
            key("composer.mode", "a", true),
            key("modelPicker.jump.1", "1", false),
            key("modelPicker.jump.2", "2", false),
            key("modelPicker.jump.3", "3", false),
            key("modelPicker.nextProvider", "arrowdown", true),
            { "command": "workspace.focusNext", "shortcut": { "key": "f6", "modKey": false, "shiftKey": false, "metaKey": false, "ctrlKey": false, "altKey": false } },
            { "command": "workspace.focusPrevious", "shortcut": { "key": "f6", "modKey": false, "shiftKey": true, "metaKey": false, "ctrlKey": false, "altKey": false } },
            { "command": "workspace.focusPrevious", "shortcut": { "key": "f6", "modKey": true, "shiftKey": true, "metaKey": false, "ctrlKey": false, "altKey": false } },
        ],
    })
}

fn providers() -> Value {
    let choice = |(id, label): &(&str, &str), default: &str| json!({ "id": id, "label": label, "isDefault": *id == default });
    let select = |id: &str, label: &str, default: &str, options: &[(&str, &str)]| {
        let options: Vec<_> = options.iter().map(|it| choice(it, default)).collect();
        json!({ "type": "select", "id": id, "label": label, "options": options })
    };
    let levels = [
        ("low", "Low"),
        ("medium", "Medium"),
        ("high", "High"),
        ("xhigh", "Extra High"),
        ("max", "Max"),
    ];
    let claude = json!([
        select("effort", "Reasoning", "high", &levels),
        select("contextWindow", "Context Window", "200k", &[("200k", "200k"), ("1m", "1M")]),
        { "type": "boolean", "id": "fastMode", "label": "Fast Mode" },
        { "type": "boolean", "id": "ultracode", "label": "Ultracode" },
    ]);
    let speeds = [("default", "Standard"), ("priority", "Fast")];
    let codex = json!([
        select("reasoningEffort", "Reasoning", "medium", &levels[..4]),
        select("serviceTier", "Service Tier", "default", &speeds),
    ]);
    let model = |slug: &str, name: &str, options: &Value, more: Value| {
        let mut model =
            json!({ "slug": slug, "name": name, "capabilities": { "optionDescriptors": options } });
        model.as_object_mut().expect("an object").extend(more.as_object().expect("one").clone());
        model
    };
    let plain = json!({});
    let sonnet = if state() == "gone" { "claude-sonnet-4-4" } else { "claude-sonnet-4-5" };
    let thinks =
        json!([{ "type": "boolean", "id": "thinking", "label": "Thinking", "currentValue": true }]);
    let ready = |id: &str, driver: &str, models: Value, more: Value| {
        let mut it = json!({ "instanceId": id, "driver": driver, "enabled": true, "installed": true,
            "status": "ready", "auth": { "status": "authenticated" }, "models": models });
        it.as_object_mut().expect("an object").extend(more.as_object().expect("one").clone());
        it
    };
    let signed_out = json!({ "status": "error", "auth": { "status": "unauthenticated" },
        "setup": { "canAuthenticate": true } });
    let window = |id: &str, kind: &str, label: &str, used: u8| json!({ "id": id, "kind": kind, "label": label, "usedPercent": used });
    let claude_limits = json!({ "usageLimits": { "windows": [
        window("five_hour", "session", "5h", 36), window("seven_day", "weekly", "Weekly", 71)] } });
    let claude_state = if state() == "signed-out" { signed_out.clone() } else { claude_limits };
    let many = (1..=60).map(|at| {
        let service = if at % 2 == 0 { "OpenRouter" } else { "OpenCode Zen" };
        let name = match at {
            1 => "DeepSeek V4.1 Flash 1214".to_owned(),
            2 => "DeepSeek V4.1 Flash 1214 Thinking".to_owned(),
            _ => format!("Model {at}"),
        };
        model(
            &format!("{service}/model-{at}"),
            &name,
            &json!([]),
            json!({ "subProvider": service }),
        )
    });
    if state() == "typed" {
        let tiers = select("serviceTier", "Service Tier", "default", &speeds);
        let ultra = [levels[0], levels[1], levels[2], levels[3], ("ultra", "Ultra")];
        let astra = json!([select("reasoningEffort", "Reasoning", "medium", &ultra), tiers]);
        let claudes = || {
            json!([
                model("claude-opus-5-6", "Claude Opus 5.6", &claude, json!({ "isDefault": true })),
                model("claude-sonnet-5-6", "Claude Sonnet 5.6", &claude, plain.clone()),
                model("claude-haiku-5-5", "Claude Haiku 5.5", &thinks, plain.clone()),
            ])
        };
        return json!([
            ready(
                "codex",
                "codex",
                json!([
                    model("gpt-6.3-astra", "GPT-6.3 Astra", &astra, json!({ "isDefault": true })),
                    model("gpt-6.1-terra", "GPT-6.1 Terra", &codex, plain.clone()),
                    model("gpt-5.1-codex-max", "GPT-5.1 Codex Max", &codex, plain.clone()),
                ]),
                plain.clone()
            ),
            ready("claudeAgent", "claudeAgent", claudes(), plain.clone()),
            ready("claude_work", "claudeAgent", claudes(), json!({ "displayName": "Work" })),
            ready("opencode", "opencode", Value::Array(many.collect()), plain.clone()),
        ]);
    }
    json!([
        ready(
            "codex",
            "codex",
            json!([
                model("gpt-5.4", "GPT-5.4", &codex, json!({ "isDefault": true, "badge": "new" })),
                model(
                    "gpt-5.3-codex",
                    "GPT-5.3 Codex",
                    &codex,
                    json!({
                        "notice": "This model is in preview. Your organization's data retention policy applies."
                    })
                ),
                model("gpt-5.2", "GPT-5.2", &codex, json!({ "isLegacy": true })),
            ]),
            json!({ "usageLimits": { "windows": [window("secondary", "weekly", "Weekly", 88)] } })
        ),
        ready(
            "codex_work",
            "codex",
            json!([model("gpt-5.4", "GPT-5.4", &codex, json!({ "isDefault": true })),]),
            json!({ "displayName": "Work account", "accentColor": "#e5484d" })
        ),
        ready(
            "claudeAgent",
            "claudeAgent",
            json!([
                model(
                    "claude-opus-4-8",
                    "Claude Opus 4.8",
                    &claude,
                    json!({ "isDefault": true, "badge": "new" })
                ),
                model(sonnet, "Claude Sonnet 4.5", &claude, plain.clone()),
                model("claude-haiku-4-5", "Claude Haiku 4.5", &thinks, plain.clone()),
            ]),
            claude_state
        ),
        ready(
            "opencode",
            "opencode",
            Value::Array(many.collect()),
            json!({
            "subProviders": [{ "name": "OpenCode Zen" }, { "name": "OpenRouter" }, { "name": "Local", "unavailableReason": "Ollama is not running." }] })
        ),
        ready("cursor", "cursor", json!([]), signed_out),
    ])
}
