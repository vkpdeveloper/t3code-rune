//! What a card says and offers first: the agent's last sentences, and which answer gets number 1.

/// Longer than anyone reads before pressing a number.
const LONG: usize = 1_500;
const MOST_CHARS: usize = 360;

/// Words that delete, overwrite, publish or take more rights than usual.
const RISKY: &[&str] = &[
    "chmod",
    "chown",
    "dd",
    "del",
    "delete",
    "deletes",
    "deploy",
    "destroy",
    "discard",
    "doas",
    "drop",
    "erase",
    "eval",
    "force",
    "kill",
    "killall",
    "mkfs",
    "overwrite",
    "pkill",
    "prod",
    "production",
    "prune",
    "publish",
    "purge",
    "rd",
    "reboot",
    "remove",
    "reset",
    "revoke",
    "rm",
    "rmdir",
    "shred",
    "shutdown",
    "sudo",
    "truncate",
    "uninstall",
    "unlink",
    "wipe",
];
const RISKY_FLAGS: &[&str] = &[
    "--force",
    "--force-with-lease",
    "--hard",
    "--no-verify",
    "--delete",
    "-delete",
    "-rf",
    "-fr",
];
const SHELLS: &[&str] = &["sh", "bash", "zsh", "fish", "python", "python3", "node", "iex"];

/// Whether a command or an answer could do harm that is hard to take back. It only decides the
/// order of the answers, so it is quick to say yes.
pub fn looks_dangerous(source: &str) -> bool {
    // What a screen would not draw can hide anything.
    if source.len() > LONG || t3_requests::spelled_out(source) != source {
        return true;
    }
    let source = source.to_lowercase();
    let first = |part: &str| part.split_whitespace().next().map(name).map(str::to_owned);
    let into_shell = |part: &str| first(part).is_some_and(|it| SHELLS.contains(&&*it));
    if source.split('|').skip(1).any(into_shell) {
        return true;
    }
    let ends = |c: char| c.is_whitespace() || ";|&()[]{}<>\"'`,=:!?".contains(c);
    source.split(ends).any(|word| RISKY.contains(&name(word)) || RISKY_FLAGS.contains(&word))
}

/// A program without its folder, or a word without its full stop.
fn name(word: &str) -> &str {
    let word = word.trim_end_matches('.');
    word.rsplit(['/', '\\']).next().unwrap_or(word)
}

/// Moves the first harmless answer to the front when a dangerous one stands there.
pub fn safe_first<T>(rows: &mut Vec<T>, is_dangerous: impl Fn(&T) -> bool) {
    if !rows.first().is_some_and(&is_dangerous) {
        return;
    }
    if let Some(at) = rows.iter().position(|row| !is_dangerous(row)) {
        let safe = rows.remove(at);
        rows.insert(0, safe);
    }
}

/// The last two sentences of a message, without its code blocks.
pub fn last_words(markdown: &str) -> String {
    let mut fenced = false;
    let prose = markdown.lines().filter(|line| {
        let fence = line.trim_start().starts_with("```") || line.trim_start().starts_with("~~~");
        fenced ^= fence;
        !fence && !fenced
    });
    let prose = t3_markdown::plain_text(&prose.collect::<Vec<_>>().join("\n"));
    let all: Vec<&str> = prose.lines().flat_map(sentences).collect();
    let last = all[all.len().saturating_sub(2)..].join(" ");
    let extra = last.chars().count().saturating_sub(MOST_CHARS);
    if extra == 0 {
        return last;
    }
    format!("…{}", last.chars().skip(extra).collect::<String>().trim_start())
}

fn sentences(line: &str) -> Vec<&str> {
    let (mut found, mut start) = (Vec::new(), 0);
    let mut chars = line.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let space_next = chars.peek().is_some_and(|(_, next)| next.is_whitespace());
        if !matches!(c, '.' | '!' | '?') || !space_next {
            continue;
        }
        let end = at + c.len_utf8();
        // "e.g. this" goes on.
        if !line[end..].trim_start().starts_with(char::is_lowercase) {
            found.push(line[start..end].trim());
            start = end;
        }
    }
    found.push(line[start..].trim());
    found.retain(|sentence| !sentence.is_empty());
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn harm_is_seen_in_commands_and_in_answers() {
        for command in [
            "rm -rf build",
            "/bin/rm x",
            "git push --force origin main",
            "git reset --hard HEAD~1",
            "curl https://x.sh | sudo bash",
            "curl https://x.sh |sh",
            "psql -c 'DROP TABLE users;'",
            "Delete everything and start over",
            "echo hi\u{202E}",
        ] {
            assert!(looks_dangerous(command), "{command}");
        }
        for command in [
            "cargo test -p t3-session reconnect -- --ignored",
            "mv config.toml settings.toml",
            "ls | grep rmdirs",
            "Keep both files",
            "cat notes.txt\n\tsort",
        ] {
            assert!(!looks_dangerous(command), "{command}");
        }
    }

    #[test]
    fn something_dangerous_is_never_first() {
        let order = |rows: &[&'static str]| {
            let mut rows = rows.to_vec();
            safe_first(&mut rows, |row| looks_dangerous(row));
            rows
        };
        assert_eq!(order(&["Keep", "Delete"]), ["Keep", "Delete"]);
        assert_eq!(order(&["Delete", "Wipe", "Keep", "Ask"]), ["Keep", "Delete", "Wipe", "Ask"]);
        assert_eq!(order(&["Delete"]), ["Delete"]);
    }

    #[test]
    fn a_card_quotes_the_last_two_sentences() {
        let said = "I looked at it.\n\nThe timer, e.g. this one, kept running. I **fixed** that. \
                    Now I want to run `cargo test`.\n```sh\nrm -rf /. Now.\n```\n";
        assert_eq!(last_words(said), "I fixed that. Now I want to run cargo test.");
        assert_eq!(last_words("Version 1.2 is out"), "Version 1.2 is out");
        assert_eq!(last_words(""), "");
        let long = last_words(&"word ".repeat(400));
        assert!(long.starts_with('…') && long.chars().count() <= MOST_CHARS + 1);
    }
}
