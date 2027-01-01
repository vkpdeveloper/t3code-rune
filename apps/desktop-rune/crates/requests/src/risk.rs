//! Which approvals no number key may allow: what deletes, pushes or touches production. It errs on
//! the side of asking for the pointer, which costs a click.

use t3_store::{ApprovalRequest, RequestKind};

/// Longer than this, nobody has read all of it.
const MAX_READ: usize = 1_000;

const DELETES: &[&str] = &[
    "rm",
    "rmdir",
    "unlink",
    "shred",
    "del",
    "erase",
    "delete",
    "deletes",
    "deleting",
    "drop",
    "drops",
    "truncate",
    "destroy",
    "destroys",
    "purge",
    "wipe",
    "wipes",
    "prune",
    "remove",
    "removes",
    "uninstall",
    "mkfs",
    "dd",
];
const PUSHES: &[&str] = &["push", "pushes", "publish", "publishes", "deploy", "deploys"];
const PRODUCTION: &[&str] = &["prod", "production"];
/// Words that are harmless alone, in this order anywhere in the command.
const TOGETHER: &[[&str; 2]] = &[
    ["reset", "hard"],
    ["git", "clean"],
    ["git", "restore"],
    ["branch", "d"],
    ["terraform", "apply"],
    ["kubectl", "apply"],
    ["pr", "merge"],
];

pub fn is_risky(request: &ApprovalRequest) -> bool {
    if request.push_hooks.is_some() {
        return true;
    }
    let prompt = request.prompt.as_deref().unwrap_or_default();
    let reason = request.reason.as_deref().unwrap_or_default();
    match request.request_kind {
        RequestKind::FileRead => false,
        // A path is a name: only what it belongs to counts, not the words in it.
        RequestKind::FileChange => {
            has(prompt, &[PRODUCTION]) || has(reason, &[DELETES, PUSHES, PRODUCTION])
        }
        _ => {
            let unread = prompt.chars().count() > MAX_READ;
            let hides = crate::approval_text::spelled_out(prompt) != prompt;
            let risky = |words: &str| has(words, &[DELETES, PUSHES, PRODUCTION]);
            unread || hides || risky(prompt) || risky(reason) || together(prompt)
        }
    }
}

fn words(source: &str) -> Vec<String> {
    // `docker run --rm` tidies up after itself.
    let source = source.to_lowercase().replace("--rm", " ");
    let words = source.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty());
    words.map(str::to_owned).collect()
}

fn has(source: &str, lists: &[&[&str]]) -> bool {
    words(source).iter().any(|word| lists.iter().any(|list| list.contains(&word.as_str())))
}

fn together(source: &str) -> bool {
    let words = words(source);
    TOGETHER.iter().any(|[first, second]| {
        let at = words.iter().position(|word| word == first);
        at.is_some_and(|at| words[at + 1..].iter().any(|word| word == second))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asks(kind: RequestKind, prompt: &str) -> bool {
        let prompt = Some(prompt.to_owned());
        is_risky(&ApprovalRequest { request_kind: kind, prompt, ..ApprovalRequest::default() })
    }

    #[test]
    fn what_cannot_be_taken_back_is_risky() {
        for command in [
            "rm -rf target",
            "bash -lc \"cd a && /bin/rm x\"",
            "find . -name '*.log' -delete",
            "git push --force origin main",
            "git -C app reset --hard HEAD~1",
            "git clean -fd",
            "git branch -D old",
            "psql $PROD_URL -c 'select 1'",
            "bun run migrate --database production",
            "npm publish",
            "echo ok \u{202e}fr- mr",
        ] {
            assert!(asks(RequestKind::Command, command), "{command}");
        }
        assert!(asks(RequestKind::Command, &"a ".repeat(MAX_READ)), "too long to have been read");
        assert!(asks(RequestKind::FileChange, "config/production.toml"));
    }

    #[test]
    fn everyday_work_keeps_its_number() {
        for command in [
            "cargo test -p rpc reconnect",
            "cargo build --release",
            "docker run --rm node:24 node -v",
            "git status && git diff",
            "git commit -m 'fix: product names'",
            "printf 'a' > b.txt\ncat b.txt",
        ] {
            assert!(!asks(RequestKind::Command, command), "{command}");
        }
        assert!(!asks(RequestKind::FileChange, "src/delete_user.rs"));
        assert!(!asks(RequestKind::FileRead, "config/production.toml"));
    }
}
