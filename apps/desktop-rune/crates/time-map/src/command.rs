//! What a shell command is called in a sentence, and whether it ran more tests than it had to.

#[derive(Clone, Debug, PartialEq)]
pub struct Called {
    /// Such as `cargo test`.
    pub name: String,
    /// It ran every test there is.
    pub all_tests: bool,
}

/// Programs whose next word says what they do.
const RUNNERS: [&str; 19] = [
    "cargo", "npm", "pnpm", "yarn", "bun", "go", "git", "make", "just", "deno", "uv", "gh",
    "docker", "kubectl", "swift", "dotnet", "mix", "gradle", "gradlew",
];
const TESTERS: [&str; 7] = ["pytest", "jest", "vitest", "rspec", "phpunit", "ctest", "tox"];
/// They run the program after them.
const WRAPPERS: [&str; 9] = ["sudo", "time", "env", "nice", "npx", "bunx", "pnpx", "uvx", "exec"];
/// They only prepare the command that matters.
const SETUP: [&str; 9] =
    ["cd", "export", "echo", "set", "source", "mkdir", "true", "sleep", "printf"];

pub fn called(command: &str) -> Option<Called> {
    let parts = || command.split(['\n', ';', '|', '&']).filter_map(part);
    parts().find(|(_, tests)| *tests).or_else(|| parts().next()).map(|(words, tests)| {
        let (name, rest) = words;
        Called { name, all_tests: tests && !narrows(&rest) }
    })
}

/// A command's name with the words after it, and whether it runs tests.
fn part(command: &str) -> Option<((String, Vec<&str>), bool)> {
    let is_setting = |word: &str| {
        word.split_once('=').is_some_and(|(name, _)| {
            !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
    };
    let mut words = command
        .split_whitespace()
        .skip_while(|word| is_setting(word) || WRAPPERS.contains(word))
        .filter(|word| !word.starts_with('+'))
        .peekable();
    let program = words.next()?.rsplit(['/', '\\']).next()?;
    if program.is_empty() || SETUP.contains(&program) || !program.starts_with(char::is_alphabetic) {
        return None;
    }
    if program.starts_with("python") && words.next_if_eq(&"-m").is_some() {
        let module = words.next()?;
        return Some(((module.to_owned(), words.collect()), TESTERS.contains(&module)));
    }
    let mut name = program.to_owned();
    let mut tests = TESTERS.contains(&program);
    if RUNNERS.contains(&program) {
        for _ in 0..2 {
            let Some(word) = words.next_if(|word| word.starts_with(char::is_alphabetic)) else {
                break;
            };
            name = format!("{name} {word}");
            tests = word == "nextest" || word.split(':').next() == Some("test");
            if word != "run" {
                break;
            }
        }
    }
    Some(((name, words.collect()), tests))
}

/// Whether the words after a test command pick some of the tests. When in doubt they do, so
/// nobody is told to do what they already did.
fn narrows(words: &[&str]) -> bool {
    let whole = |word: &str| {
        matches!(word, "run" | "." | "./..." | "--")
            || word.contains('>')
            || word.chars().all(|c| c.is_ascii_digit())
    };
    let picks = |word: &str| {
        let flag = word.split('=').next().unwrap_or(word);
        matches!(
            flag,
            "-p" | "--package" | "--filter" | "-k" | "-t" | "-run" | "--grep" | "--test" | "--lib"
        )
    };
    words.iter().any(|word| picks(word) || !(word.starts_with('-') || whole(word)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(command: &str) -> String {
        called(command).map(|called| called.name).unwrap_or_default()
    }

    #[test]
    fn a_command_goes_by_its_program_and_what_it_does() {
        assert_eq!(name("cargo test --workspace"), "cargo test");
        assert_eq!(name("cd /repo && RUST_LOG=debug cargo +nightly clippy -p x"), "cargo clippy");
        assert_eq!(name("/usr/bin/rg -n foo src | head"), "rg");
        assert_eq!(name("npm run test:unit"), "npm run test:unit");
        assert_eq!(name("python3 -m pytest -q"), "pytest");
        assert_eq!(name("ls"), "ls");
        assert_eq!(name("git status; cargo test"), "cargo test");
        assert_eq!(called("cd src"), None);
        assert_eq!(called(""), None);
    }

    #[test]
    fn only_runs_of_every_test_are_worth_a_note() {
        let all = |command: &str| called(command).unwrap().all_tests;
        for command in [
            "cargo test --workspace",
            "cargo test 2>&1 | tail -20",
            "npm test",
            "npx vitest run",
            "go test ./...",
            "pytest -q",
        ] {
            assert!(all(command), "{command}");
        }
        for command in [
            "cargo test -p t3-diff",
            "cargo test heights",
            "npx vitest run src/gap.test.ts",
            "go test -run TestGap ./gap",
            "pytest tests/test_gap.py",
            "cargo build",
        ] {
            assert!(!all(command), "{command}");
        }
    }
}
