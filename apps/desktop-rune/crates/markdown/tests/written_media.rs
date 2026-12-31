use t3_core::App;
use t3_core::intent::PictureSource;
use t3_markdown::written_media;

#[test]
fn the_pictures_and_videos_of_a_message_are_read_in_order() {
    let mut app = App::default();
    t3_markdown::register(&mut app);
    t3_store::register(&mut app);
    let thread = t3_store::fixtures::fill(&mut app).long;
    let root = "/home/dev/.worktrees/atlas/search";
    let text = "\
![Shot](docs/one.png) then [a clip](/tmp/two.mp4) and `/tmp/three.webm`.

| Before | After |
| --- | --- |
| ![b](/tmp/four.png) | [run](https://a.dev/five.mp4) |

- ![Listed](https://a.dev/six.png)

<details><summary>More</summary>

[![Still](/tmp/still.png)](/tmp/seven.mov)

</details>

![](data:image/png;base64,AAAA)

```md
![Only code](/tmp/code.png)
```

All of `/tmp/*.mp4`, [a page](https://a.dev/) and [a picture file](/tmp/file.png).
";
    let host = |path: &str, relative| PictureSource::Host { path: path.into(), relative };
    let web = |url: &str| PictureSource::Direct(url.into());
    let found = written_media(&app, &thread, text);
    let found: Vec<_> = found.into_iter().map(|it| (it.from, it.name, it.video)).collect();
    let expected = [
        (host(&format!("{root}/docs/one.png"), true), "one.png", false),
        (host("/tmp/two.mp4", false), "two.mp4", true),
        (host("/tmp/three.webm", false), "three.webm", true),
        (host("/tmp/four.png", false), "four.png", false),
        (web("https://a.dev/five.mp4"), "five.mp4", true),
        (web("https://a.dev/six.png"), "six.png", false),
        (host("/tmp/seven.mov", false), "seven.mov", true),
        (web("data:image/png;base64,AAAA"), "", false),
    ];
    assert_eq!(found, expected.map(|(from, name, video)| (from, name.to_owned(), video)));
}
