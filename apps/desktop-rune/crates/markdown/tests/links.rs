use rune::{Env, Mods, PhysicalInput, PointerButton, Runtime, Tx};
use t3_core::{
    App, ThreadRef,
    intent::{OpenPanel, OpenVideo, Panel, PictureSource},
};

#[test]
fn links_in_a_table_open_the_panel_or_system_browser() {
    let url = "https://github.com/acme/atlas/pull/482";
    let site = "https://example.com/docs";
    let table = format!("| PR | Docs |\n| --- | --- |\n| [#482]({url}) | [Read]({site}) |");
    let mut app = App::default();
    t3_markdown::register(&mut app);
    app.insert(Vec::<Panel>::new());
    app.on::<OpenPanel>(|app, _, open| app.get_mut::<Vec<Panel>>().push(open.panel.clone()));
    let dir = std::env::temp_dir().join(format!("link-target-{}", std::process::id()));
    t3_prefs::register_in(&mut app, &dir);
    t3_prefs::client::update(&mut app, &mut Tx::default(), |settings| {
        settings.browser_link_target = t3_prefs::client::BrowserLinkTarget::App;
    });
    app.insert(table);
    let mut rt = Runtime::new(
        app,
        |app, cx| {
            let thread = ThreadRef { environment: "local".into(), thread: "chat".into() };
            t3_markdown::markdown(app, cx, "message", app.get::<String>(), false, Some(&thread))
        },
        (500.0, 200.0),
        Env::default(),
    );
    rt.frame(0.0);
    let number = rt.find(url).unwrap();
    let [x, y, w, h] = rt.elements().into_iter().find(|el| el.role == "icon").unwrap().rect;
    let icon = (x + w / 2.0, y + h / 2.0);
    let docs = rt.find(site).unwrap();
    let mut click = |(x, y), mods, button| {
        rt.physical_input(PhysicalInput::Modifiers(mods));
        rt.pointer_move(x, y);
        rt.button_down(x, y, button);
        rt.button_up(x, y, button);
        rt.frame(1.0); // Keep successive clicks outside the double-click interval.
        (std::mem::take(rt.state.get_mut::<Vec<Panel>>()), rt.take_url_requests())
    };
    let expected = Panel::PullRequest { environment: "local".into(), url: url.into() };
    let browser = Panel::Browser { url: Some(site.into()) };
    for (point, target, panel) in
        [(number, url, expected.clone()), (icon, url, expected), (docs, site, browser)]
    {
        assert_eq!(click(point, Mods::NONE, PointerButton::Primary), (vec![panel], vec![]));
        for mods in [Mods::CTRL, Mods::CMD, Mods::SHIFT, Mods::ALT] {
            assert_eq!(
                click(point, mods, PointerButton::Primary),
                (vec![], vec![target.to_owned()])
            );
        }
        assert_eq!(
            click(point, Mods::NONE, PointerButton::Middle),
            (vec![], vec![target.to_owned()])
        );
    }
    t3_prefs::flush(&rt.state);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn words_without_a_space_after_a_link_stay_out_of_it() {
    let mut app = App::default();
    t3_markdown::register(&mut app);
    app.insert("看**https://a.dev/b**这里有，表格 *https://a.dev/c*这里".to_owned());
    let mut rt = Runtime::new(
        app,
        |app, cx| t3_markdown::markdown(app, cx, "message", app.get::<String>(), false, None),
        (600.0, 100.0),
        Env::default(),
    );
    rt.frame(0.0);
    let elements = rt.elements();
    let texts = elements.iter().filter(|el| el.role == "text");
    let drawn: String = texts.filter_map(|el| el.text.as_deref()).collect();
    let drawn: String = drawn.chars().filter(|c| c.is_alphanumeric() || c.is_ascii()).collect();
    assert_eq!(drawn, "看https://a.dev/b这里有表格 https://a.dev/c这里");
    let links = elements.iter().filter(|el| el.role == "link");
    let links: Vec<_> = links.filter_map(|el| el.label.clone()).collect();
    assert_eq!(links, ["https://a.dev/b", "https://a.dev/c"]);
}

#[test]
fn a_video_plays_over_the_window_and_everything_else_opens_as_before() {
    let mut app = App::default();
    t3_markdown::register(&mut app);
    let dir = std::env::temp_dir().join(format!("video-link-{}", std::process::id()));
    t3_prefs::register_in(&mut app, &dir);
    t3_store::register(&mut app);
    let thread = t3_store::fixtures::fill(&mut app).long;
    let root = "/home/dev/.worktrees/atlas/search";
    app.insert(Vec::<OpenVideo>::new());
    app.on::<OpenVideo>(|app, _, video| app.get_mut::<Vec<OpenVideo>>().push(video.clone()));
    app.insert(Vec::<Panel>::new());
    app.on::<OpenPanel>(|app, _, open| app.get_mut::<Vec<Panel>>().push(open.panel.clone()));
    let clip = "https://a.dev/clip.mp4?v=2";
    let page = "https://github.com/acme/atlas/blob/main/clip.mp4";
    let body = format!(
        "[relative](docs/a%20clip.mp4)\n\n![outside](/tmp/clip.webm)\n\n[web]({clip})\n\n[page]({page})"
    );
    app.insert((body, thread.clone()));
    let mut rt = Runtime::new(
        app,
        |app, cx| {
            let (body, thread) = app.get::<(String, ThreadRef)>();
            t3_markdown::markdown(app, cx, "message", body, false, Some(thread))
        },
        (500.0, 300.0),
        Env::default(),
    );
    rt.frame(0.0);
    let mut click = |label: &str, mods| {
        let elements = rt.elements();
        let is_link =
            |el: &&rune::ElementInfo| el.role == "link" && el.label.as_deref() == Some(label);
        let [x, y, w, h] = elements.iter().find(is_link).expect("the link is drawn").rect;
        let (x, y) = (x + w / 2.0, y + h / 2.0);
        rt.physical_input(PhysicalInput::Modifiers(mods));
        rt.pointer_move(x, y);
        rt.button_down(x, y, PointerButton::Primary);
        rt.button_up(x, y, PointerButton::Primary);
        rt.frame(1.0);
        let videos = std::mem::take(rt.state.get_mut::<Vec<OpenVideo>>());
        let panels = std::mem::take(rt.state.get_mut::<Vec<Panel>>());
        (videos, panels.len(), rt.take_url_requests())
    };
    let plays = |from| {
        let message = Some("message".to_owned());
        (vec![OpenVideo { thread: Some(thread.clone()), message, from }], 0, vec![])
    };
    let relative = PictureSource::Host { path: format!("{root}/docs/a clip.mp4"), relative: true };
    let outside = PictureSource::Host { path: "/tmp/clip.webm".into(), relative: false };
    assert_eq!(click("relative", Mods::NONE), plays(relative));
    assert_eq!(click("outside", Mods::NONE), plays(outside));
    assert_eq!(click("web", Mods::NONE), plays(PictureSource::Direct(clip.into())));
    assert_eq!(click("web", Mods::CTRL), (vec![], 0, vec![clip.to_owned()]));
    let (videos, ..) = click("page", Mods::NONE);
    assert!(videos.is_empty(), "a code host's page about a video is a page");
    t3_prefs::flush(&rt.state);
    let _ = std::fs::remove_dir_all(dir);
}
