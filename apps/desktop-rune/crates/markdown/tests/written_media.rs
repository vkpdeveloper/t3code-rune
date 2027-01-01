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

[![Small](/tmp/small.png)](docs/large.png)

</details>

![](data:image/png;base64,AAAA)

```md
![Only code](/tmp/code.png)
```

Saved as [the new icon](docs/icon.SVG) and `/tmp/eight.webp:3`.

All of `/tmp/*.mp4` and `/tmp/*.png`, [a page](https://a.dev/), [a web picture](https://a.dev/nine.png),
[a scan](/tmp/scan.tiff) and [a photo](/tmp/photo.heic).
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
        (host(&format!("{root}/docs/large.png"), true), "large.png", false),
        (web("data:image/png;base64,AAAA"), "", false),
        (host(&format!("{root}/docs/icon.SVG"), true), "icon.SVG", false),
        (host("/tmp/eight.webp", false), "eight.webp", false),
    ];
    assert_eq!(found, expected.map(|(from, name, video)| (from, name.to_owned(), video)));

    let only_a_link = written_media(&app, &thread, "Saved to [the shot](/tmp/Shot.PNG).");
    let names: Vec<_> = only_a_link.into_iter().map(|it| it.name).collect();
    assert_eq!(names, ["Shot.PNG"]);
}
