//! Load balancing: a new thread nobody chose a machine for starts on the least busy one.

use std::collections::HashSet;
use std::time::Duration;

use rune::{El, Tx, el, row};
use serde::Deserialize;
use serde_json::json;
use t3_branch::{Balancing, Machine};
use t3_composer_layer::{Action, Item, Order};
use t3_core::{App, EnvironmentId, ThreadRef};
use t3_prefs::{client, server, t};
use t3_store::Id;
use t3_ui::{Button, ButtonKind, ButtonSize, Icon, Tone, after};

use crate::Composer;
use crate::send::{self, How, Stuck};

const ROW: &str = "machine";

/// A machine that does not answer by then is passed over.
const PATIENCE: Duration = Duration::from_secs(5);
/// How long a send waits for the base branch on the machine it moved to.
const TRIES: u32 = 25;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Resources {
    cpu_utilization: Option<f64>,
    cpu_count: f64,
    available_memory_bytes: f64,
    total_memory_bytes: f64,
}

struct Reading {
    environment: EnvironmentId,
    project: Id,
    weight: u32,
    /// Off for a laptop, say, which may leave in the middle of the work.
    always_on: bool,
    resources: Option<Resources>,
}

/// One question to all machines.
pub(crate) struct Check {
    id: Id,
    waiting: usize,
    readings: Vec<Reading>,
    then: Option<How>,
}

/// The least busy machine by free processors and memory, times the person's preference for it. One
/// that is always on goes before one that is not.
fn choose(readings: &[Reading]) -> Option<&Reading> {
    let score = |reading: &Reading| {
        let it = reading.resources.as_ref()?;
        let busy = it.cpu_utilization.filter(|busy| *busy < 0.95)?;
        let memory = it.available_memory_bytes / it.total_memory_bytes;
        let score = f64::from(reading.weight) * it.cpu_count * (1.0 - busy) * memory;
        (memory > 0.05 && score > 0.0).then_some(score)
    };
    let mut best: Option<(&Reading, f64)> = None;
    for reading in readings {
        let Some(score) = score(reading) else { continue };
        let wins = best.is_none_or(|(other, top)| {
            if reading.always_on == other.always_on { score > top } else { reading.always_on }
        });
        if wins {
            best = Some((reading, score));
        }
    }
    best.map(|(reading, _)| reading)
}

/// Finds a machine for the new thread while it is on screen and has none, or lost the one it had.
pub(crate) fn watch(app: &App, thread: &ThreadRef) -> Option<El> {
    let draft = t3_branch::draft(app, thread)?;
    let machine = draft.machine;
    if machine == Machine::Picked || app.get::<Composer>().finding.contains_key(thread) {
        return None;
    }
    let machines = eligible(app, thread);
    let has_one = machine == Machine::Balanced
        && machines.iter().any(|(environment, _)| *environment == thread.environment);
    if has_one || machines.is_empty() {
        return None;
    }
    let names: Vec<&str> = machines.iter().map(|(environment, _)| &**environment).collect();
    let key = format!("balance:{}:{}:{}", thread.thread, draft.generation, names.join("\n"));
    let of = thread.clone();
    Some(el().key(key).absolute(0.0, 0.0).on_mount(move |app: &mut App, tx: &mut Tx| {
        check(app, tx, &of, None);
        tx.live_only();
    }))
}

/// Connected machines that can run the chosen model and read what the message mentions.
fn eligible(app: &App, thread: &ThreadRef) -> Vec<(EnvironmentId, Id)> {
    let mut machines = t3_branch::balanced_machines(app, thread).unwrap_or_default();
    machines.retain(|(environment, project)| {
        app.environments.contains_key(environment)
            && weight(app, environment) > 0
            && t3_model_picker::runs_on(app, thread, environment, project)
    });
    let mentioned = mentioned_machines(app, thread);
    // Threads of several machines can only be read from the present one, through its links.
    let has_all = |environment: &EnvironmentId| mentioned.iter().all(|it| **it == **environment);
    let anywhere = machines.iter().any(|(environment, _)| has_all(environment));
    machines.retain(|(it, _)| if anywhere { has_all(it) } else { *it == thread.environment });
    machines
}

/// Where the threads named in the message are.
fn mentioned_machines(app: &App, thread: &ThreadRef) -> HashSet<String> {
    let draft = app.get::<Composer>().drafts.get(thread);
    let context = draft.and_then(|draft| draft.context());
    let records = context.iter().filter_map(|it| it["records"].as_array()).flatten();
    records
        .filter(|record| record["kind"] == "thread")
        .filter_map(|record| record["environmentId"].as_str().map(str::to_owned))
        .collect()
}

fn weight(app: &App, environment: &str) -> u32 {
    client::settings(app).load_balancing_weights.get(environment).copied().unwrap_or(50)
}

fn is_always_on(app: &App, environment: &str) -> bool {
    let config = server::config(app, environment);
    config.is_none_or(|config| config["environment"]["alwaysOn"] != false)
}

/// A balanced thread looks again when it is sent, as its machine may be busy by now. Returns
/// whether the send has to wait for that.
pub(crate) fn before_send(app: &mut App, tx: &mut Tx, thread: &ThreadRef, how: How) -> bool {
    let machine = t3_branch::draft(app, thread).map(|draft| draft.machine);
    let balances = matches!(machine, Some(Machine::Unsettled | Machine::Balanced))
        && t3_branch::balanced_machines(app, thread).is_some();
    if balances {
        check(app, tx, thread, Some(how));
    }
    balances
}

fn check(app: &mut App, tx: &mut Tx, thread: &ThreadRef, then: Option<How>) {
    let machines = eligible(app, thread);
    let id = t3_store::new_id();
    let waiting = machines.len();
    let check = Check { id: id.clone(), waiting, readings: Vec::new(), then };
    app.get_mut::<Composer>().checks.insert(thread.clone(), check);
    tx.animated();
    if waiting == 0 {
        return finish(app, tx, thread, &id);
    }
    if then.is_some() {
        app.get_mut::<Composer>().finding.insert(thread.clone(), id.clone());
    } else {
        t3_branch::show_balancing(app, thread, Some(Balancing::Checking));
    }
    for (environment, project) in machines {
        let (of, id) = (thread.clone(), id.clone());
        let asked = environment.clone();
        app.call(&asked, "server.getHostResources", json!({}), move |app, tx, answer| {
            let resources = answer.ok().and_then(|it| serde_json::from_value(it).ok());
            let weight = weight(app, &environment);
            let always_on = is_always_on(app, &environment);
            let reading = Reading { environment, project, weight, always_on, resources };
            let checks = &mut app.get_mut::<Composer>().checks;
            let Some(check) = checks.get_mut(&of).filter(|check| check.id == id) else { return };
            check.readings.push(reading);
            check.waiting -= 1;
            if check.waiting == 0 {
                finish(app, tx, &of, &id);
            }
        });
    }
    let of = thread.clone();
    after(app, PATIENCE, move |app, tx| finish(app, tx, &of, &id));
}

fn finish(app: &mut App, tx: &mut Tx, thread: &ThreadRef, id: &Id) {
    let composer = app.get_mut::<Composer>();
    if composer.checks.get(thread).is_none_or(|check| check.id != *id) {
        return;
    }
    let Some(check) = composer.checks.remove(thread) else { return };
    // An edit or Escape has called a send off.
    let sends = check.then.filter(|_| composer.finding.remove(thread).is_some());
    let is_empty = check.readings.is_empty();
    tx.animated();
    // A machine may have been picked by hand meanwhile, or have left.
    let still = eligible(app, thread);
    let found = choose(&check.readings)
        .filter(|it| still.contains(&(it.environment.clone(), it.project.clone())));
    let Some(found) = found else {
        let is_open = t3_branch::balanced_machines(app, thread).is_some();
        let state = (is_open && !is_empty).then_some(Balancing::Failed);
        t3_branch::show_balancing(app, thread, state);
        if let Some(how) = sends.filter(|_| is_open) {
            ask(app, tx, thread, how, check.readings);
        }
        return;
    };
    if check.then.is_some() && sends.is_none() {
        return;
    }
    let sends = sends.map(|how| (id.clone(), how));
    go(app, tx, thread, &found.environment, &found.project, sends);
}

/// Sends once the branch to start from is known on the machine.
fn send_when_ready(app: &mut App, tx: &mut Tx, thread: ThreadRef, id: Id, how: How, tries: u32) {
    if app.get::<Composer>().finding.get(&thread) != Some(&id) {
        return;
    }
    if tries > 0 && t3_branch::is_finding_base(app, &thread) {
        return after(app, Duration::from_millis(200), move |app, tx| {
            tx.live_only();
            send_when_ready(app, tx, thread, id, how, tries - 1);
        });
    }
    app.get_mut::<Composer>().finding.remove(&thread);
    send::send_from_here(app, tx, &thread, how);
    tx.animated();
}

/// A machine to pick when none is free, with how much of it is in use.
pub(crate) struct Busy {
    environment: EnvironmentId,
    project: Id,
    /// In percent: its processors or its memory, whichever is fuller. None when it did not say.
    used: Option<u8>,
}

/// What can be picked instead, the best one last, as the layer wants it.
fn to_pick(readings: Vec<Reading>) -> Vec<Busy> {
    let used = |it: &Resources| {
        let memory = 1.0 - it.available_memory_bytes / it.total_memory_bytes;
        let most = it.cpu_utilization.unwrap_or(0.0).max(memory);
        (most.clamp(0.0, 1.0) * 100.0).round() as u8
    };
    let mut machines: Vec<Busy> = readings
        .into_iter()
        .map(|it| Busy {
            used: it.resources.as_ref().map(used),
            environment: it.environment,
            project: it.project,
        })
        .collect();
    machines.sort_by_key(|it| std::cmp::Reverse(it.used.unwrap_or(u8::MAX)));
    machines
}

/// Nothing was found for a message: it stays, with the machines to pick from.
fn ask(app: &mut App, tx: &mut Tx, thread: &ThreadRef, how: How, readings: Vec<Reading>) {
    let mut machines = to_pick(readings);
    if machines.is_empty() {
        // None can read every thread the message names, which is no reason not to pick one.
        let all = t3_branch::balanced_machines(app, thread).unwrap_or_default().into_iter();
        let here = all.filter(|(environment, _)| app.environments.contains_key(environment));
        machines =
            here.map(|(environment, project)| Busy { environment, project, used: None }).collect();
    }
    send::hold_back(app, tx, thread, Stuck::NoMachine(how, machines), ROW);
}

pub(crate) fn item(app: &App, thread: &ThreadRef) -> Option<Item> {
    const BUTTONS: usize = 3;
    let Stuck::NoMachine(how, machines) = send::stuck(app, thread)? else { return None };
    let label = |it: &Busy| {
        let name = t3_branch::machine_label(app, &it.environment);
        match it.used {
            Some(used) => format!("{name}, {used}%"),
            None => name,
        }
    };
    let press = |it: &Busy| {
        let (of, how) = (thread.clone(), *how);
        let (environment, project) = (it.environment.clone(), it.project.clone());
        move |app: &mut App, tx: &mut Tx| pick(app, tx, &of, &environment, &project, how)
    };
    let words = if machines.is_empty() {
        "None of them is connected."
    } else if machines.iter().any(|it| it.used.is_some()) {
        "All of them are busy."
    } else if mentioned_machines(app, thread).is_empty() {
        "None of them said how busy it is."
    } else {
        "None of them can read every attached thread."
    };
    let title = t(app, "Choose a machine to continue", &[]);
    let mut item = Item::new(ROW, Order::Stops, Icon::Monitor, title)
        .tone(Tone::Warning)
        .detail(t(app, words, &[]));
    let (more, best) = machines.split_at(machines.len().saturating_sub(BUTTONS));
    if !more.is_empty() {
        let more = more.iter().rev().map(|it| {
            Button::new(label(it))
                .key(format!("machine-{}", it.environment))
                .kind(ButtonKind::Ghost)
                .size(ButtonSize::Sm)
                .on_press(press(it))
                .build(app)
        });
        item = item.body(row().w_full().gap(4.0).flex_wrap().children(more));
    }
    for (at, it) in best.iter().enumerate() {
        let action = Action::new(label(it), press(it));
        item = item.action(if at + 1 == best.len() { action.main() } else { action });
    }
    Some(item)
}

fn pick(
    app: &mut App,
    tx: &mut Tx,
    thread: &ThreadRef,
    environment: &EnvironmentId,
    project: &Id,
    how: How,
) {
    // It can have left since. The row goes on offering the others.
    if app.environments.contains_key(environment) {
        go(app, tx, thread, environment, project, Some((t3_store::new_id(), how)));
    }
}

/// Puts the draft on a machine, and sends it from there.
fn go(
    app: &mut App,
    tx: &mut Tx,
    thread: &ThreadRef,
    environment: &EnvironmentId,
    project: &Id,
    sends: Option<(Id, How)>,
) {
    if *environment != thread.environment {
        t3_model_picker::copy_draft(
            app,
            thread,
            &ThreadRef { environment: environment.clone(), thread: thread.thread.clone() },
        );
    }
    let to = t3_branch::balance_draft(app, tx, thread, environment, project);
    // Something in the draft can tie it to the machine it is on.
    if let Some((id, how)) = sends.filter(|_| to.environment == *environment) {
        let composer = app.get_mut::<Composer>();
        composer.draft_mut(&to).stuck = None;
        composer.finding.insert(to.clone(), id.clone());
        send_when_ready(app, tx, to, id, how, TRIES);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading(name: &str, weight: u32, busy: Option<f64>, free: f64, always_on: bool) -> Reading {
        let resources = Resources {
            cpu_utilization: busy,
            cpu_count: 8.0,
            available_memory_bytes: free,
            total_memory_bytes: 1.0,
        };
        let (environment, resources) = (name.into(), Some(resources));
        Reading { environment, project: "p".into(), weight, always_on, resources }
    }

    fn chosen(readings: &[Reading]) -> Option<&str> {
        choose(readings).map(|it| &*it.environment)
    }

    #[test]
    fn chooses_the_freest_machine_that_stays() {
        let busy = reading("busy", 50, Some(0.9), 0.5, true);
        let free = reading("free", 50, Some(0.1), 0.5, true);
        let laptop = reading("laptop", 100, Some(0.0), 1.0, false);
        assert_eq!(chosen(&[laptop, busy, free]), Some("free"));
        let preferred = reading("preferred", 100, Some(0.4), 0.5, true);
        let free = reading("free", 50, Some(0.1), 0.5, true);
        assert_eq!(chosen(&[free, preferred]), Some("preferred"));
    }

    #[test]
    fn offers_the_least_busy_machine_as_the_best_one() {
        let hot = reading("hot", 50, Some(0.98), 0.5, true);
        let full = reading("full", 50, Some(0.1), 0.04, true);
        let silent = Reading { resources: None, ..reading("silent", 50, None, 1.0, true) };
        let machines = to_pick(vec![full, silent, hot]);
        let shown: Vec<_> = machines.iter().map(|it| (&*it.environment, it.used)).collect();
        assert_eq!(shown, [("silent", None), ("hot", Some(98)), ("full", Some(96))]);
    }

    #[test]
    fn without_a_free_machine_the_message_stays_with_the_choice_until_it_changes() {
        let app = &mut App::default();
        let tx = &mut Tx::default();
        t3_store::register(app);
        t3_prefs::register_in(app, &std::env::temp_dir().join(&*t3_store::new_id()));
        t3_branch::register(app);
        t3_model_picker::register(app);
        t3_composer_menus::register(app);
        app.insert(Composer::default());
        t3_composer_layer::provide(app, |_, _, _| Vec::new());
        let thread = ThreadRef { environment: "busy".into(), thread: "new".into() };
        crate::set_text(app, tx, &thread, "Find out why");
        let readings = || vec![reading("busy", 50, Some(0.98), 0.5, true)];
        ask(app, tx, &thread, How::Default, readings());
        assert!(item(app, &thread).is_some());
        assert_eq!(t3_composer_layer::opened(app, &thread).as_deref(), Some(ROW));
        assert_eq!(crate::text(app, &thread), "Find out why");
        // A machine that left since takes nothing.
        pick(app, tx, &thread, &"busy".into(), &"p".into(), How::Default);
        assert!(item(app, &thread).is_some());
        crate::insert(app, tx, &thread, " it is slow");
        assert!(item(app, &thread).is_none());
    }

    #[test]
    fn passes_over_machines_with_nothing_to_give() {
        let full = reading("full", 50, Some(0.96), 0.9, true);
        let swapping = reading("swapping", 50, Some(0.1), 0.05, true);
        let unknown = reading("unknown", 50, None, 0.9, true);
        let manual = reading("manual", 0, Some(0.1), 0.9, true);
        assert_eq!(chosen(&[full, swapping, unknown, manual]), None);
    }
}
