//! Deletes threads that work in worktrees, on a throwaway server, without a window, and writes a
//! picture of the question to a folder:
//! `scripts/test-server.sh cargo run -p t3-sidebar --example worktree_live -- <folder>`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use rune::tooling::{HeadlessStepper, HeadlessStepperConfig};
use rune::{AppSpec, Cx, El, Key, KeyEvent, Mods, PhysicalInput, row};
use t3_core::intent::Connected;
use t3_core::session::Session;
use t3_core::{App, Environment, EnvironmentId, Route, Slot, ThreadRef};
use t3_store::*;

type Error = Box<dyn std::error::Error + Send + Sync>;

const SIZE: (f32, f32) = (1000.0, 700.0);
const QUESTION: &str = "Delete the worktree too?";

fn view(app: &App, cx: &mut Cx<App>) -> El {
    let sidebar = app.slot(&Slot::Sidebar, cx);
    app.compose(row().w_full().h_full().fill(app.colors.canvas).children(sidebar), cx)
}

struct Person {
    window: HeadlessStepper<App>,
    home: EnvironmentId,
    folder: PathBuf,
}

impl Person {
    fn pause(&mut self, seconds: f64) -> Result<(), Error> {
        for _ in 0..(seconds * 60.0) as usize {
            self.window.step_by(1.0 / 60.0)?;
            std::thread::sleep(Duration::from_millis(16));
        }
        Ok(())
    }

    fn wait(&mut self, what: &str, ready: impl Fn(&Self) -> bool) -> Result<(), Error> {
        let started = Instant::now();
        while !ready(self) {
            if started.elapsed() > Duration::from_secs(20) {
                return Err(format!("still waiting: {what}").into());
            }
            self.pause(0.02)?;
        }
        println!("ok  {what}");
        self.pause(0.4)
    }

    fn store(&self) -> &Store {
        self.window.state().get()
    }

    fn worktree(&self, name: &str) -> PathBuf {
        self.folder.join("trees").join(name)
    }

    /// A worktree with something uncommitted in it, and `threads` threads at work there.
    fn work(&mut self, name: &str, threads: usize) -> Result<Vec<ThreadRef>, Error> {
        let path = self.worktree(name);
        let path = path.to_str().ok_or("an odd folder")?.to_owned();
        git(&self.folder.join("demo"), &["worktree", "add", "-q", "-b", name, &path])?;
        std::fs::write(Path::new(&path).join("unsaved.txt"), "not committed")?;
        let project = self.store().projects().next().ok_or("no project")?.1.id.clone();
        let mut made = Vec::new();
        for number in 0..threads {
            let thread = ThreadRef { environment: self.home.clone(), thread: new_id() };
            let new = NewThread {
                project: project.clone(),
                title: format!("{name} {number}"),
                model_selection: ModelSelection {
                    instance_id: "codex".into(),
                    model: "gpt-5".into(),
                    ..ModelSelection::default()
                },
                workspace: Workspace::ExistingWorktree {
                    worktree_path: path.clone(),
                    branch: Some(name.into()),
                },
                id: Some(thread.thread.clone()),
                ..NewThread::default()
            };
            let home = self.home.clone();
            self.window.runtime_mut().update(move |app, tx| {
                create_thread(app, tx, &home, new, |_, _, result| result.expect("makes a thread"));
            });
            made.push(thread);
        }
        let all = made.clone();
        self.wait(&format!("{threads} in {name}"), move |me| {
            let known = |it: &ThreadRef| {
                me.store().thread(it).is_some_and(|thread| thread.worktree_path.is_some())
            };
            all.iter().all(known)
        })?;
        Ok(made)
    }

    fn says(&self, words: &str) -> bool {
        self.window.runtime().a11y_json().contains(words)
    }

    fn click(&mut self, role: &str, name: &str) -> Result<(), Error> {
        self.window.runtime_mut().click_by_role(role, name);
        self.pause(0.4)
    }

    /// Picks the threads, and deletes them from the menu.
    fn delete(&mut self, threads: &[ThreadRef], item: &str) -> Result<(), Error> {
        let at = |me: &Self, thread| {
            let place = me.window.runtime().find(&t3_sidebar_row::row_key(thread));
            place.ok_or("the row is not on screen")
        };
        if threads.len() > 1 {
            let held = Mods { cmd: true, ctrl: true, ..Mods::NONE };
            self.window.runtime_mut().physical_input(PhysicalInput::Modifiers(held));
            for thread in threads {
                let (x, y) = at(self, thread)?;
                self.window.runtime_mut().pointer_down(x, y);
                self.window.runtime_mut().pointer_up(x, y);
                self.pause(0.1)?;
            }
            self.window.runtime_mut().physical_input(PhysicalInput::Modifiers(Mods::NONE));
        }
        let (x, y) = at(self, &threads[0])?;
        self.window.runtime_mut().secondary_down(x, y);
        self.window.runtime_mut().secondary_up(x, y);
        self.pause(0.4)?;
        self.click("menuitem", item)?;
        self.click("button", "Delete")
    }

    /// The question is closed, and nothing was deleted.
    fn stays(&mut self, threads: &[ThreadRef], after: &str) -> Result<(), Error> {
        self.wait(&format!("{after} closes the question"), |me| !me.says(QUESTION))?;
        self.pause(1.5)?;
        for thread in threads {
            let row = self.store().thread(thread).ok_or(format!("{after} deleted the thread"))?;
            let folder = row.worktree_path.as_deref().ok_or("it lost its worktree")?;
            assert!(Path::new(folder).join("unsaved.txt").exists(), "{after} deleted the worktree");
        }
        println!("ok  {after} deletes nothing");
        Ok(())
    }

    fn gone(&mut self, threads: &[ThreadRef]) -> Result<(), Error> {
        let threads = threads.to_vec();
        self.wait("they are deleted", move |me| {
            threads.iter().all(|it| me.store().thread(it).is_none())
        })
    }
}

fn git(folder: &Path, words: &[&str]) -> Result<(), Error> {
    let who = ["-c", "user.name=Test", "-c", "user.email=test@example.com"];
    let done = Command::new("git").arg("-C").arg(folder).args(who).args(words).status()?;
    done.success().then_some(()).ok_or_else(|| format!("git {words:?} failed").into())
}

fn main() -> Result<(), Error> {
    let (url, token) = (std::env::var("T3_URL")?, std::env::var("T3_TOKEN")?);
    let pictures = PathBuf::from(std::env::args().nth(1).ok_or("name a folder for the picture")?);
    let folder = std::env::temp_dir().join(format!("worktree-live-{}", std::process::id()));
    let demo = folder.join("demo");
    std::fs::create_dir_all(&demo)?;
    git(&demo, &["init", "-q"])?;
    git(&demo, &["commit", "-q", "--allow-empty", "-m", "Start"])?;
    let home = EnvironmentId::from("local");

    let app = rune::App::new(AppSpec::new("live", SIZE, App::default, view));
    let handle = app.handle();
    let session = Session::sign_in(&url, &token)?;
    let client = session.connect(|why| println!("closed: {why}"))?;
    let config = HeadlessStepperConfig { scale: 2.0, ..HeadlessStepperConfig::default() };
    let mut window = app.headless_stepper(config)?;
    let state = window.state_mut();
    state.handle = Some(handle);
    t3_store::register(state);
    t3_prefs::register_in(state, &folder.join("state"));
    t3_ui::register(state);
    t3_bots::register(state);
    t3_branch::register(state);
    t3_composer_menus::register(state);
    t3_model_picker::register(state);
    t3_attachments::register(state);
    t3_queue::register(state);
    t3_requests::register(state);
    t3_composer::register(state);
    t3_settings_connections::register(state);
    t3_machines::register(state);
    t3_thread_find::register(state);
    t3_sidebar_row::register(state);
    t3_sidebar_chrome::register(state);
    t3_sidebar::register(state);
    let access_token = session.access_token.clone();
    let server = Environment { label: "Test".into(), http_base: url, access_token, client };
    state.environments.insert(home.clone(), server);
    let mut me = Person { window, home: home.clone(), folder: folder.clone() };

    let id = home.clone();
    me.window.runtime_mut().update(move |app, tx| app.emit(tx, Connected(id)));
    me.wait("connected", |me| me.store().shell("local").is_some_and(|shell| shell.is_loaded()))?;
    me.wait("may change worktrees", |me| {
        t3_machines::live::grants(me.window.state(), "local").source_control
    })?;
    let (id, root) = (home, demo.display().to_string());
    me.window.runtime_mut().update(move |app, tx| {
        let new =
            NewProject { title: "Demo".into(), workspace_root: root, ..NewProject::default() };
        create_project(app, tx, &id, new, |_, _, result| result.expect("creates the project"));
    });
    me.wait("one project", |me| me.store().projects().count() == 1)?;

    let alone = me.work("alone", 1)?;
    me.delete(&alone, "Delete…")?;
    me.wait("the last thread asks about its worktree", |me| me.says(QUESTION))?;
    assert!(me.store().thread(&alone[0]).is_some(), "deleted before the answer");
    std::fs::create_dir_all(&pictures)?;
    let image = me.window.read_rgba_buffer()?;
    let path = pictures.join("delete-worktree.png");
    rune::render::write_png(&path, image.width, image.height, &image.bytes)?;
    me.click("button", "Delete")?;
    me.gone(&alone)?;
    me.wait("its worktree is gone", |me| !me.worktree("alone").exists())?;

    let kept = me.work("kept", 1)?;
    me.delete(&kept, "Delete…")?;
    me.wait("asked again", |me| me.says(QUESTION))?;
    me.click("button", "Cancel")?;
    me.stays(&kept, "Cancel")?;
    me.delete(&kept, "Delete…")?;
    me.wait("asked after a Cancel", |me| me.says(QUESTION))?;
    me.window.runtime_mut().key(KeyEvent { key: Key::Escape, mods: Mods::NONE });
    me.stays(&kept, "Escape")?;
    me.delete(&kept, "Delete…")?;
    me.wait("asked after Escape", |me| me.says(QUESTION))?;
    me.click("button", "Keep worktree")?;
    me.gone(&kept)?;
    me.pause(1.0)?;
    assert!(me.worktree("kept").join("unsaved.txt").exists(), "deleted after a no");

    let several = [me.work("one", 1)?, me.work("two", 1)?].concat();
    let open = Route::Thread(several[0].clone());
    me.window.state_mut().route = open.clone();
    me.delete(&several, "Delete (2)")?;
    me.wait("the first of several asks", |me| me.says(QUESTION))?;
    me.click("button", "Cancel")?;
    me.stays(&several, "Cancel for several")?;
    assert!(me.window.state().route == open, "Cancel left the open thread");
    me.window.state_mut().route = Route::Home;

    let locked = me.work("locked", 1)?;
    let path = me.worktree("locked").display().to_string();
    git(&demo, &["worktree", "lock", &path])?;
    me.delete(&locked, "Delete…")?;
    me.wait("asked about a locked one", |me| me.says(QUESTION))?;
    me.click("button", "Delete")?;
    me.gone(&locked)?;
    me.wait("Git refuses, and that is said", |me| me.says("Failed to delete worktree"))?;
    let image = me.window.read_rgba_buffer()?;
    let path = pictures.join("delete-worktree-failed.png");
    rune::render::write_png(&path, image.width, image.height, &image.bytes)?;

    let shared = me.work("shared", 3)?;
    me.delete(&shared[..1], "Delete…")?;
    me.gone(&shared[..1])?;
    assert!(!me.says(QUESTION), "asked while others work there");
    me.delete(&shared[1..], "Delete (2)")?;
    me.wait("the last of several asks", |me| me.says(QUESTION))?;
    assert!(me.store().thread(&shared[1]).is_none() || me.store().thread(&shared[2]).is_none());
    me.click("button", "Delete")?;
    me.gone(&shared)?;
    me.wait("their worktree is gone", |me| !me.worktree("shared").exists())?;
    assert!(demo.join(".git").exists(), "the project itself is gone");
    std::fs::remove_dir_all(folder)?;
    Ok(())
}
