use super::*;
use crate::links::ThreadLink;
use crate::page::Page;

fn read(text: &str, math: bool) -> Doc {
    let mut doc = Doc::default();
    doc.update(text, false, &rules(math), 0);
    doc
}

fn rules(math: bool) -> Rules<'static> {
    Rules {
        math,
        files: true,
        root: Some("/work/app"),
        folder: None,
        threads: &|_: &ThreadLink| None,
        page: None,
        ahead: "",
    }
}

fn written(parts: &[Part]) -> String {
    let each = |part: &Part| match part {
        Part::Text(piece) => piece.text.clone(),
        Part::Details(details) => {
            format!("<{}:{}>\n{}</>\n", details.summary, details.open, written(&details.body))
        }
        Part::Alert(alert) => format!("<{:?}>\n{}</>\n", alert.kind, written(&alert.body)),
        Part::Attached(it) => format!("<{} {} {}>\n", it.is_video, it.label, it.url),
    };
    parts.iter().map(each).collect()
}

#[track_caller]
fn reads(text: &str, expected: &str) {
    assert_eq!(written(&read(text, false).parts).trim(), expected.trim());
}

#[test]
fn task_offsets_survive_rewritten_text_and_identical_markers() {
    let raw = "é <b>bold</b>\r\n<!-- - [ ] hidden -->\r\n\r\n- [ ] same\r\n  - [ ] same";
    let doc = read(raw, false);
    let Part::Text(piece) = &doc.parts[0] else { panic!() };
    let rendered = piece.text.rfind("[ ]").unwrap();
    assert_ne!(rendered, raw.rfind("[ ]").unwrap());
    assert_eq!(piece.tasks.len(), 2);
    assert_eq!(piece.tasks[1], (rendered, raw.rfind("[ ]").unwrap()));
}

#[test]
fn html_becomes_markdown() {
    reads("a<br>b", "a\\\nb");
    reads("<p align=\"center\">\n  <b>Hi</b> there\n</p>\nnext", "**Hi** there\n\nnext");
    reads("<h2>One <i>two</i></h2>", "## One *two*");
    reads("<ul>\n  <li>one</li>\n  <li>two</li>\n</ul>", "- one\n- two");
    reads("x <script>alert(1)</script> y", "x \ny");
    reads(
        "<a href=\"javascript:alert(1)\">go</a> <a href=\"https://a.dev\">there</a>",
        "go [there](<https://a.dev>)",
    );
    reads("Vec<T> and a <-- b", "Vec\\<T> and a \\<-- b");
    reads("a <!-- one\ntwo --> b", "a \n b");
    reads(
        "<table><tr><th>A</th><th>B</th></tr>\n<tr><td>1|2</td><td><b>x</b></td></tr></table>",
        "| A | B |\n| --- | --- |\n| 1\\|2 | **x** |",
    );
    reads("<pre><code class=\"language-rs\">a &lt; b\n</code></pre>", "```rs\na < b\n```");
}

#[test]
fn details_and_alerts_hold_their_own_blocks() {
    reads(
        "<details open><summary><b>More</b></summary>\n\ninside\n\n</details>\nafter",
        "<**More**:true>\n\ninside\n\n</>\nafter",
    );
    reads(
        "> [!WARNING]\n> careful\n> ```\n> x\n> ```\n\nafter",
        "<Warning>\ncareful\n```\nx\n```\n</>\n\nafter",
    );
}

#[test]
fn math_marks_are_words_when_math_is_off() {
    reads("costs $5 and `$x` or \\(a\\)", "costs \\$5 and `$x` or (a\\)");
    assert_eq!(written(&read("costs $5", true).parts).trim(), "costs $5");
}

#[test]
fn inline_code_with_digits_after_unicode_stays_code() {
    let message = "Changed `1→2` to `3→4` in `café2`.";
    reads(message, message);
}

#[test]
fn a_link_label_starting_with_bang_is_not_always_an_image() {
    reads("[!→[x]](https://a.dev)", "[!→[x]](<https://a.dev>)");
}

#[test]
fn files_with_the_same_name_show_their_folder() {
    let doc = read("`src/a/mod.rs:3` and `src/b/mod.rs`", false);
    let text = written(&doc.parts);
    assert!(text.contains("[mod.rs\u{a0}\u{b7}\u{a0}a\u{a0}\u{b7}\u{a0}L3]"), "{text}");
    assert!(text.contains("[mod.rs\u{a0}\u{b7}\u{a0}b]"), "{text}");
}

#[test]
fn footnotes_are_numbered_by_first_use() {
    let doc = read("b[^b] a[^a] c[^c]\n\n[^a]: first\n[^b]: second\n  more", false);
    assert_eq!(written(&doc.parts).trim(), "b[\u{b9}](<#fn-1>) a[\u{b2}](<#fn-2>) c\\[^c]");
    assert_eq!(doc.found.notes, ["b", "a"]);
    assert_eq!(doc.notes[1].1, "second\nmore");
}

#[test]
fn a_fence_names_its_file() {
    assert_eq!(fence_info("ts title=\"src/a b.ts\""), ("ts".into(), Some("src/a b.ts".into())));
    assert_eq!(fence_info("src/main.rs").1.as_deref(), Some("src/main.rs"));
    assert_eq!(fence_info("ts:src/a.ts"), ("ts".into(), Some("src/a.ts".into())));
    assert_eq!(fence_info("rust,ignore"), ("rust".into(), None));
    let doc = read("```ts a.ts\nlet a\n```\n```ts\nlet b\n```", false);
    let [Part::Text(piece)] = &doc.parts[..] else { panic!("one piece") };
    assert_eq!(title(&piece.fences, 0, Some("ts"), "let a"), Some("a.ts"));
    assert_eq!(title(&piece.fences, 1, Some("ts"), "let b"), None);
}

/// Growing one character at a time ends as reading it whole does, and what was drawn only grows.
#[test]
fn a_growing_message_only_grows() {
    let text = "# Title\n\nSee `src/main.rs:12`, [docs](https://a.dev/x_(y)) and /work/app/b.rs, **bold** $5.\n\
        \n- one\n- two `x y`\n  1. deep\n\n| a | b |\n|---|---|\n| 1 | `c.rs` |\n\n```rust src/lib.rs\nfn a() {}\n```\n\
        \n> quote\n> more\n\n<details><summary>S</summary>\n\nbody ![p](a.png) t\n\n</details>\n\nsee <b>x</b> 1 < 2\n\
        \n> [!NOTE]\n> hi there\n\nend https://github.com/a/b/pull/3 é\n";
    let mut doc = Doc::default();
    let mut last: Vec<(u64, String)> = Vec::new();
    fn pieces(parts: &[Part], out: &mut Vec<(u64, String)>) {
        for part in parts {
            match part {
                Part::Text(piece) => out.push((piece.epoch, piece.text.clone())),
                Part::Details(details) => pieces(&details.body, out),
                Part::Alert(alert) => pieces(&alert.body, out),
                Part::Attached(_) => {}
            }
        }
    }
    for (at, c) in text.char_indices() {
        doc.update(&text[..at + c.len_utf8()], true, &rules(false), 0);
        let mut now = Vec::new();
        pieces(&doc.parts, &mut now);
        for ((_, before), (_, after)) in last.iter().zip(&now) {
            assert!(
                after.starts_with(before.as_str()),
                "at {:?}\n{before:?}\n{after:?}",
                &text[..at]
            );
        }
        last = now;
    }
    doc.update(text, false, &rules(false), 0);
    assert_eq!(written(&doc.parts), written(&read(text, false).parts));
    assert!(last.iter().all(|(epoch, _)| *epoch == last[0].0));
}

#[test]
fn links_end_where_words_without_a_space_follow() {
    let thread = "https://app.t3.codes/threads/e/t";
    let shown = "[Thread](<t3-thread-at:e#t>)";
    reads(&format!("{thread}这里有，表格"), &format!("{shown}这里有，表格"));
    reads(&format!("看**{thread}**这里"), &format!("&#30475;**{shown}**&#36825;里"));
    reads(
        "看https://a.dev/b这里 https://a.dev/wiki/中文",
        "看<https://a.dev/b>这里 https://a.dev/wiki/中文",
    );

    let text = "看https://a.dev/b这里有";
    let mut doc = Doc::default();
    for (at, c) in text.char_indices() {
        doc.update(&text[..at + c.len_utf8()], true, &rules(false), 0);
    }
    doc.update(text, false, &rules(false), 0);
    assert_eq!(written(&doc.parts), written(&read(text, false).parts));
}

#[test]
fn a_long_message_is_cut_where_nothing_carries_over() {
    let item = format!("- {}\n\n  more\n\n", "word ".repeat(300));
    let code = format!("```\n{}\n\nlet x\n```\n\n", "x".repeat(1500));
    let text =
        format!("See [docs].\n\n{item}{code}After [docs] and [docs][b]\n\n[docs]: https://a.dev\n");
    let whole = read(&text, false);
    let runs: Vec<&str> = whole
        .parts
        .iter()
        .map(|part| match part {
            Part::Text(piece) => &*piece.text,
            _ => panic!("only text was written"),
        })
        .collect();
    assert_eq!(runs.len(), 3);
    assert!(runs[1].starts_with("```\n") && runs[1].trim_end().ends_with("```"));
    assert!(runs[0].contains("[docs]: https://a.dev") && !runs[1].contains("[docs]"));

    let mut grown = Doc::default();
    for end in (0..=text.len()).step_by(7) {
        grown.update(&text[..end], true, &rules(false), 0);
    }
    grown.update(&text, false, &rules(false), 0);
    assert_eq!(written(&grown.parts), written(&whole.parts));
}

#[test]
fn a_table_waits_for_its_columns() {
    let text = "Hi\n\n| a | b |\n| --- | ---: |\n| 1 | 2 |\n| 3 | 4 |\n\nafter";
    let ruled = text.find("---: |\n").unwrap() + "---: |\n".len();
    for end in 0..=text.len() {
        let expected = if (4..ruled).contains(&end) { "Hi\n\n" } else { &text[..end] };
        assert_eq!(drawable(&text[..end]), expected, "at {end}");
    }
    assert_eq!(drawable("| a |\nwords"), "| a |\nwords");
}

#[test]
fn a_file_links_from_its_own_folder() {
    let mut doc = Doc::default();
    let folder = Some("/work/app/docs/guide");
    let text = "![Shot](../../assets/a%20b.png) and [setup.md](./setup.md), [site](https://t3.gg)";
    doc.update(text, false, &Rules { folder, ..rules(false) }, 0);
    assert_eq!(doc.found.images, ["/work/app/assets/a b.png"]);
    assert_eq!(doc.found.files["setup.md"], ["docs/guide/setup.md"]);
}

#[track_caller]
fn page_reads(provider: &str, url: &str, text: &str, expected: &str) {
    let page = Some(Page::new(provider, url, "local"));
    let mut doc = Doc::default();
    doc.update(text, false, &Rules { page, files: false, ..rules(true) }, 0);
    let shown = written(&doc.parts).replace(url.split_once("/web/").unwrap().0, "~");
    assert_eq!(shown.trim(), expected.trim());
}

#[test]
fn a_page_links_its_references_outside_code_and_links() {
    let github = |text, expected| {
        page_reads("github", "https://github.com/acme/web/pull/8", text, expected);
    };
    github(
        "Fixes #12 in **abcdef1** by @ada :tada:",
        "Fixes [\\#12](<~/web/issues/12>) in **[`abcdef1`](<~/web/commit/abcdef1>)** by \
         [@ada](<https://github.com/ada>) \u{1f389}",
    );
    github("`#12 :tada:` <code>@ada</code>\n```\n#12\n```", "`#12 :tada:` `@ada`\n```\n#12\n```");
    github("para\n\n    #12 @ada", "para\n\n    #12 @ada");
    github("- a\n\n      #12 :tada:\n      @ada", "- a\n\n      #12 :tada:\n      @ada");
    github("- a\n  - b\n\n    #3", "- a\n  - b\n\n    [\\#3](<~/web/issues/3>)");
    github("- a\n  - b\n\n  c\n\n      #12", "- a\n  - b\n\n  c\n\n      #12");
    github("run `npm i\n@acme/ui #12` #3", "run `npm i\n@acme/ui #12` [\\#3](<~/web/issues/3>)");
    github("a ` b #3", "a ` b [\\#3](<~/web/issues/3>)");
    github("a <code>@ada\n#12 :tada:</code> #3", "a `@ada\n#12 :tada:` [\\#3](<~/web/issues/3>)");
    github("a ``@ada\n#12 :tada:`` #3", "a ``@ada\n#12 :tada:`` [\\#3](<~/web/issues/3>)");
    github(
        "[#13 :tada:](https://a.dev) https://a.dev/?by=@ada#1,#12",
        "[#13 \u{1f389}](<https://a.dev>) https://a.dev/?by=@ada#1,#12",
    );
    github(
        "[#12] [see #13][up] [#14]\n\n[#12]: https://a.dev/12\n[UP]: https://a.dev/up",
        "[#12] [see #13][up] [[\\#14](<~/web/issues/14>)]\n\n[#12]: https://a.dev/12\n[UP]: https://a.dev/up",
    );
    github(
        "| a |\n|---|\n| #1 |\n\n<details><summary>#2</summary>\n\n#3\n\n</details>",
        "| a |\n|---|\n| [\\#1](<~/web/issues/1>) |\n\n<[\\#2](<~/web/issues/2>):false>\n\n\
         [\\#3](<~/web/issues/3>)\n\n</>",
    );
}

#[test]
fn hosts_that_link_nothing_keep_their_text() {
    let url = "https://codeberg.org/acme/web/pulls/8";
    page_reads("forgejo", url, "#12 by @ada :tada:", "#12 by @ada \u{1f389}");
    let url = "https://bitbucket.org/acme/web/pull-requests/8";
    page_reads("bitbucket", url, "#12 by @ada :tada:", "#12 by @ada :tada:");
}

#[test]
fn a_chat_message_has_no_references() {
    reads("#12 by @ada in abcdef1 :tada:", "#12 by @ada in abcdef1 :tada:");
}

#[test]
fn a_page_shows_uploads_between_its_paragraphs() {
    let github = |text: &str, expected: &str| {
        page_reads("github", "https://github.com/acme/web/pull/8", text, expected);
    };
    let upload = "https://github.com/user-attachments/assets/6f";
    let text =
        format!("Before\n{upload}\nafter `x\n{upload}` end\n\n```\n{upload}\n```\n- {upload}");
    let expected = text.replacen(&format!("\n{upload}"), &format!("\n\n<false  {upload}>"), 1);
    github(&text, &expected);
    github("https://a.dev/shot.png", "![](<https://a.dev/shot.png>)");
    github("<img alt=\"A\" src=\"../raw/main/a.png\">", "![A](<~/web/raw/main/a.png>)");
    github("![Local](docs/a.png)", "Local");
    github("<video src=\"file:///private/clip.mp4\"></video>\nrest", "rest");
    github("<code>open\nhttps://a.dev/a.mp4\n</code>", "`open\nhttps://a.dev/a.mp4\n`");
    github("    https://a.dev/a.mp4", "    https://a.dev/a.mp4");
    github(
        "<video controls\n src=\"https://a.dev/a\">\n</video>\n<video>\n<source src='https://a.dev/b'>\nNo video.\n</video>\nend",
        "<true  https://a.dev/a>\n<true  https://a.dev/b>\nend",
    );
    github("<video src=\"https://a.dev/a\" />\n\nrest", "<true  https://a.dev/a>\nrest");
    github(
        "<table><tr><td>Now</td><td><video src=\"https://a.dev/a.mp4\"></video></td></tr></table>",
        "|  |  |\n| --- | --- |\n| Now | [Video](<https://a.dev/a.mp4>) |",
    );
}

#[test]
fn a_task_inside_a_footnote_cannot_claim_the_next_visible_box() {
    let raw = "[^note]: details\n  - [ ] hidden\n1.  [ ] visible";
    let doc = read(raw, false);
    let Part::Text(piece) = &doc.parts[0] else { panic!() };
    let rendered = piece.text.find("[ ]").unwrap();
    assert_eq!(&*piece.tasks, &[(rendered, raw.rfind("[ ]").unwrap())]);
}

#[test]
fn task_offsets_allow_a_tab_or_a_line_break_after_the_bullet() {
    for raw in ["-\t[ ] first", "1.\t[ ] second", "-\n  [ ] third", "> -\n>   [ ] quoted"] {
        let doc = read(raw, false);
        let Part::Text(piece) = &doc.parts[0] else { panic!() };
        let at = piece.text.find("[ ]").unwrap();
        assert_eq!(piece.tasks.as_slice(), &[(at, raw.find("[ ]").unwrap())], "{raw}");
    }
}

#[test]
fn a_growing_line_shows_whole_words_only() {
    for (line, shown) in [
        ("Every line was mea", "Every line was "),
        ("Every line was measured.", "Every line was measured."),
        ("Every line was measured ", "Every line was measured "),
        ("Hel", ""),
        ("- **bo", "- **"),
        ("It costs $5", "It costs $"),
        ("変更しまし", "変更しまし"),
        ("変更 heig", "変更 "),
        ("変更heig", "変更"),
    ] {
        assert_eq!(whole_words(line), shown, "{line}");
    }
    let long = "x".repeat(LONGEST_WORD + 1);
    assert_eq!(whole_words(&long), long);
    // Nothing is left out once the message is whole.
    let mut doc = Doc::default();
    doc.update("It is do", true, &rules(false), 0);
    assert_eq!(written(&doc.parts), "It is ");
    doc.update("It is done", false, &rules(false), 0);
    assert_eq!(written(&doc.parts).trim_end(), "It is done");
}
