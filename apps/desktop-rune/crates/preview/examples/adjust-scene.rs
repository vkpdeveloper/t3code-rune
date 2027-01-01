//! Changing a page by hand, with a real page on Linux: a Chromium without a window stands behind the
//! panel, which is what Windows uses too. `T3_CHROMIUM=/path/to/chrome-headless-shell OPEN=http://..
//! cargo run -p t3-preview --example adjust-scene -- --realtime`.

#[cfg(any(target_os = "macos", windows))]
fn main() {
    println!("This is for Linux. Use the app here.");
}

#[cfg(not(any(target_os = "macos", windows)))]
fn main() {
    scene::run();
}

#[cfg(not(any(target_os = "macos", windows)))]
mod scene {
    use std::io::{BufRead, BufReader};
    use std::net::TcpStream;
    use std::process::{Command, Stdio};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use rune::{Cx, El, Pixels, SurfaceFit, el};
    use serde_json::{Value, json};
    use t3_core::{App, Route, demo, intent};
    use tungstenite::stream::MaybeTlsStream;
    use tungstenite::{Message, WebSocket};

    pub fn run() {
        demo::run("Adjust", (760.0, 640.0), setup, view);
    }

    fn view(app: &App, cx: &mut Cx<App>) -> El {
        match &app.route {
            Route::Thread(thread) => t3_preview::panel(app, cx, thread),
            _ => el(),
        }
    }

    fn setup(app: &mut App) {
        let folder = std::env::temp_dir().join(format!("adjust-scene-{}", std::process::id()));
        t3_store::register(app);
        t3_prefs::register_in(app, &folder.join("prefs"));
        t3_ui::register(app);
        t3_preview::register(app);
        if std::env::var("THEME").is_ok_and(|theme| theme == "light") {
            t3_settings_appearance::register(app);
            let light = t3_settings_appearance::library::Mode::Light;
            t3_settings_appearance::library::set_mode(app, &mut rune::Tx::default(), light);
        }
        app.on::<intent::AttachFiles>(|_, _, it| eprintln!("attach {:?}", it.paths));
        app.on::<intent::AddContext>(|_, _, it| eprintln!("context [{}]\n{}", it.label, it.body));
        let thread = t3_store::fixtures::fill(app).long;
        t3_web_view::pretend_with(Chromium::start());
        t3_preview::scene::own(app, thread.environment.clone());
        app.route = Route::Thread(thread.clone());
        let url = std::env::var("OPEN").expect("an address in OPEN");
        let handle = app.handle.clone().expect("a running app");
        handle.update(move |app: &mut App, tx| t3_preview::open_url(app, tx, &thread, &url));
    }

    struct Chromium {
        line: Arc<Mutex<Line>>,
        pixels: Pixels,
        size: Arc<Mutex<[f32; 2]>>,
    }

    struct Line {
        socket: WebSocket<MaybeTlsStream<TcpStream>>,
        last: u64,
    }

    impl Line {
        fn new(url: &str) -> Self {
            Self { socket: tungstenite::connect(url).expect("a page").0, last: 0 }
        }

        fn call(&mut self, method: &str, params: &Value) -> Value {
            self.last += 1;
            let call = json!({ "id": self.last, "method": method, "params": params });
            self.socket.send(Message::text(call.to_string())).expect("sends");
            loop {
                let Message::Text(said) = self.socket.read().expect("an answer") else { continue };
                let mut said: Value = serde_json::from_str(&said).expect("JSON");
                if said["id"] == self.last {
                    return said["result"].take();
                }
            }
        }

        fn picture(&mut self, kind: &str) -> Option<Vec<u8>> {
            let said = self.call("Page.captureScreenshot", &json!({ "format": kind }));
            decode_base64(said["data"].as_str()?)
        }
    }

    fn decode_base64(text: &str) -> Option<Vec<u8>> {
        const LETTERS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut bytes = Vec::with_capacity(text.len() / 4 * 3);
        let (mut held, mut bits) = (0_u32, 0);
        for letter in text.trim_end_matches('=').bytes() {
            held = held << 6 | LETTERS.iter().position(|it| *it == letter)? as u32;
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                bytes.push((held >> bits) as u8);
            }
        }
        Some(bytes)
    }

    impl Chromium {
        fn start() -> Self {
            let program = std::env::var("T3_CHROMIUM").expect("a Chromium in T3_CHROMIUM");
            let mut child = Command::new(program)
                .args(["--remote-debugging-port=0", "--no-sandbox", "about:blank"])
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .expect("Chromium starts");
            let lines = BufReader::new(child.stderr.take().expect("its output")).lines();
            let port = lines.map_while(Result::ok).find_map(|line| {
                let (_, address) = line.split_once("ws://127.0.0.1:")?;
                address.split('/').next().map(str::to_owned)
            });
            let list = format!("http://127.0.0.1:{}/json/list", port.expect("a port"));
            let pages = ureq::get(&list).call().expect("answers").body_mut().read_json::<Value>();
            let page = pages.expect("JSON")[0]["webSocketDebuggerUrl"].take();
            let url = page.as_str().expect("a page").to_owned();
            let (pixels, size) = (Pixels::new(), Arc::new(Mutex::new([0.0_f32; 2])));
            // One connection for everything: with two, a picture can wait for good.
            let line = Arc::new(Mutex::new(Line::new(&url)));
            let (shared, to, wanted) = (Arc::clone(&line), pixels.clone(), Arc::clone(&size));
            std::thread::spawn(move || watch(&shared, &to, &wanted));
            // It ends with the scene, as its parent holds the pipe.
            std::mem::forget(child);
            Self { line, pixels, size }
        }

        fn call(&self, method: &str, params: &Value) -> Value {
            self.line.lock().expect("one call at a time").call(method, params)
        }
    }

    /// Keeps the picture of the page new, in the size the panel gives it.
    fn watch(line: &Mutex<Line>, pixels: &Pixels, wanted: &Mutex<[f32; 2]>) {
        let mut set = [0.0; 2];
        loop {
            let [width, height] = *wanted.lock().expect("a size");
            if [width, height] != set && width >= 1.0 && height >= 1.0 {
                set = [width, height];
                let size = json!({
                    "width": width as u32, "height": height as u32, "deviceScaleFactor": 1,
                    "mobile": false,
                });
                let mut line = line.lock().expect("one call at a time");
                line.call("Emulation.setDeviceMetricsOverride", &size);
            }
            let picture = line.lock().expect("one call at a time").picture("jpeg");
            if let Some(Ok((width, height, rgba))) =
                picture.map(|it| t3_preview::scene::decode(it.into()))
            {
                pixels.set(width, height, rgba);
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    impl t3_web_view::Behind for Chromium {
        fn open(&self, url: &str) {
            self.call("Page.navigate", &json!({ "url": url }));
            std::thread::sleep(Duration::from_millis(300));
        }

        fn reload(&self) {
            self.call("Page.reload", &json!({}));
            std::thread::sleep(Duration::from_millis(300));
        }

        fn evaluate(&self, script: &str) -> Option<String> {
            let started = std::time::Instant::now();
            let said = self.call("Runtime.evaluate", &json!({ "expression": script }));
            let asked = script.lines().last().unwrap_or_default();
            eprintln!("{} ms: {asked:.120}", started.elapsed().as_millis());
            if said["exceptionDetails"].is_object() {
                eprintln!("the page's script failed: {}", said["exceptionDetails"]);
            }
            said["result"]["value"].as_str().map(str::to_owned)
        }

        fn picture(&self) -> Option<Vec<u8>> {
            self.line.lock().expect("one call at a time").picture("png")
        }

        fn draw(&self, host: El) -> El {
            let size = Arc::clone(&self.size);
            host.on_layout_tx(move |_: &mut App, [_, _, width, height], _| {
                *size.lock().expect("a size") = [width, height];
            })
            .pixels_fit(&self.pixels, SurfaceFit::Fill)
        }
    }
}
