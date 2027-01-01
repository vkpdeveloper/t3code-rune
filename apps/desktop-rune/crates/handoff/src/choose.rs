//! Which account and model a stopped thread should go on with. Nothing here knows the app, so every
//! rule can be tested as it is.

use t3_model_picker::{Offer, Place, is_model};

use crate::memory::{DAY, Switch, Why};

/// Less than this is left: it would likely stop there too before long.
const NEARLY_GONE: i64 = 10;
/// How much less a nearly used up account counts.
const SCARCE: f64 = 0.35;

const SAME_MODEL: f64 = 100.0;
const LEARNED: f64 = 40.0;
const FALLBACK: f64 = 30.0;
const OTHER: f64 = 20.0;

/// The turn that was cut off.
#[derive(Clone, Debug, PartialEq)]
pub struct Stopped {
    pub instance: String,
    pub driver: String,
    pub model: String,
    pub why: Why,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub instance: String,
    pub model: String,
    /// The same model on another account, which keeps its effort and speed.
    pub same_model: bool,
}

/// An account that a thread of this machine ran out on, and when it is back.
#[derive(Clone, Debug, PartialEq)]
pub struct Out {
    pub instance: String,
    pub model: String,
    pub until: i64,
}

/// The best place to go on, or none. After a stop by the person only what they usually do counts,
/// as nothing was wrong with the agent.
pub fn choose(
    stopped: &Stopped,
    places: &[Place],
    switches: &[Switch],
    out: &[Out],
    now: i64,
) -> Option<Target> {
    let others = places.iter().filter(|place| place.instance != stopped.instance);
    let mut best: Option<(f64, Target)> = None;
    let mut offer = |score: f64, place: &Place, model: &Offer, same_model: bool| {
        let scarce = model.left.is_some_and(|left| left <= NEARLY_GONE);
        let score = if scarce { score * SCARCE } else { score };
        if best.as_ref().is_none_or(|(most, _)| score > *most) {
            let (instance, model) = (place.instance.clone(), model.model.clone());
            best = Some((score, Target { instance, model, same_model }));
        }
    };

    let is_at_fault = stopped.why != Why::Choice;
    for place in others.clone().filter(|place| is_at_fault && place.driver == stopped.driver) {
        if let Some(model) = find(place, &stopped.model).filter(|it| has_room(place, it, out, now))
        {
            offer(SAME_MODEL, place, model, true);
        }
    }
    for place in places {
        for model in &place.models {
            let is_own = place.instance == stopped.instance;
            // After a limit another model of the same account helps only when the account says so.
            let helps = match stopped.why {
                Why::Limit if is_own => place.tells_limits && is_used_up(place, &stopped.model),
                _ => true,
            };
            let stays = is_own && is_model(&place.driver, &model.model, &stopped.model);
            if !helps || stays || !has_room(place, model, out, now) {
                continue;
            }
            let habit = habit(stopped, place, &model.model, switches, now);
            if habit > 0.0 {
                offer(LEARNED + 20.0 * habit / (habit + 1.0), place, model, false);
            }
        }
    }
    for (at, place) in others.filter(|_| is_at_fault).enumerate() {
        let theirs = place.theirs.iter().filter_map(|model| find(place, model));
        let mut models = theirs.chain(&place.models);
        if let Some(model) = models.find(|it| has_room(place, it, out, now)) {
            let score = match place.driver == stopped.driver {
                _ if place.is_fallback => FALLBACK,
                // An account without the same model: better than nothing.
                true => OTHER / 2.0,
                false => OTHER - at as f64 * 0.1,
            };
            offer(score, place, model, false);
        }
    }
    best.map(|(_, target)| target)
}

fn find<'p>(place: &'p Place, model: &str) -> Option<&'p Offer> {
    place.models.iter().find(|it| is_model(&place.driver, &it.model, model))
}

fn is_used_up(place: &Place, model: &str) -> bool {
    find(place, model).is_some_and(|it| it.used_up)
}

/// An account that stopped a thread is out until its reset, whatever its figures say of that
/// model. They may be minutes old, and two used up accounts would hand a thread back and forth.
fn has_room(place: &Place, model: &Offer, out: &[Out], now: i64) -> bool {
    let mut stops = out.iter().filter(|it| it.instance == place.instance && it.until > now);
    let stopped = stops.any(|it| {
        // A limit can be for one model only, which the account's own figures tell.
        !place.tells_limits || is_model(&place.driver, &it.model, &model.model)
    });
    !model.used_up && !stopped
}

/// How strongly the past says to go from the stopped model to this one. Recent switches count
/// more, and so do those after a limit. Passing a suggestion over counts against it.
fn habit(stopped: &Stopped, place: &Place, model: &str, switches: &[Switch], now: i64) -> f64 {
    let is_it =
        |instance: &str, to: &str| instance == place.instance && is_model(&place.driver, to, model);
    let weigh = |switch: &Switch| {
        let from = match switch.from.driver == stopped.driver {
            true if is_model(&stopped.driver, &switch.from.model, &stopped.model) => 1.0,
            true => 0.3,
            false => return 0.0,
        };
        let why = match switch.why {
            Why::Limit => 3.0,
            Why::Error => 1.5,
            Why::Choice => 1.0,
        };
        let age = (now - switch.at).max(0) as f64 / DAY as f64;
        let weight = from * why * 0.5_f64.powf(age / 30.0);
        let passed = switch.passed.as_ref().is_some_and(|it| is_it(&it.instance, &it.model));
        match (is_it(&switch.to.instance, &switch.to.model), passed) {
            (true, _) => weight,
            (false, true) => -weight,
            _ => 0.0,
        }
    };
    switches.iter().map(weigh).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::Spot;

    const NOW: i64 = 1_000 * DAY;

    fn offers(models: &[&str]) -> Vec<Offer> {
        let offer = |it: &&str| Offer { model: it.to_string(), ..Offer::default() };
        models.iter().map(offer).collect()
    }

    fn place(instance: &str, driver: &str, models: &[&str]) -> Place {
        Place {
            instance: instance.into(),
            driver: driver.into(),
            models: offers(models),
            theirs: vec![models[0].into()],
            ..Place::default()
        }
    }

    /// Two Claude accounts, Codex and Cursor.
    fn places() -> Vec<Place> {
        vec![
            place("claude", "claudeAgent", &["opus", "sonnet"]),
            place("work", "claudeAgent", &["opus", "sonnet"]),
            place("codex", "codex", &["astra", "sol"]),
            place("cursor", "cursor", &["auto"]),
        ]
    }

    fn stopped(why: Why) -> Stopped {
        Stopped {
            instance: "claude".into(),
            driver: "claudeAgent".into(),
            model: "opus".into(),
            why,
        }
    }

    fn spot(instance: &str, driver: &str, model: &str) -> Spot {
        Spot { instance: instance.into(), driver: driver.into(), model: model.into() }
    }

    fn switch(to: (&str, &str, &str), why: Why, days_ago: i64) -> Switch {
        Switch {
            at: NOW - days_ago * DAY,
            from: spot("claude", "claudeAgent", "opus"),
            to: spot(to.0, to.1, to.2),
            why,
            ..Switch::default()
        }
    }

    const SOL: (&str, &str, &str) = ("codex", "codex", "sol");
    const CURSOR: (&str, &str, &str) = ("cursor", "cursor", "auto");

    fn pick(why: Why, places: &[Place], switches: &[Switch], out: &[Out]) -> Option<String> {
        let target = choose(&stopped(why), places, switches, out, NOW)?;
        Some(format!("{}/{}", target.instance, target.model))
    }

    fn limit(places: &[Place], switches: &[Switch]) -> Option<String> {
        pick(Why::Limit, places, switches, &[])
    }

    #[test]
    fn another_account_comes_first_then_the_habit_then_the_best_elsewhere() {
        let mut all = places();
        let habit = [switch(SOL, Why::Limit, 2)];
        assert_eq!(limit(&all, &habit).as_deref(), Some("work/opus"));
        assert!(choose(&stopped(Why::Limit), &all, &habit, &[], NOW).unwrap().same_model);
        all.remove(1);
        assert_eq!(limit(&all, &habit).as_deref(), Some("codex/sol"));
        assert_eq!(limit(&all, &[]).as_deref(), Some("codex/astra"));
        // The fallback model from the settings goes before the order of the accounts.
        all[2].is_fallback = true;
        assert_eq!(limit(&all, &[]).as_deref(), Some("cursor/auto"));
        assert_eq!(limit(&all[..1], &habit), None);
    }

    #[test]
    fn what_is_used_up_is_never_offered_and_what_is_nearly_gone_counts_less() {
        let mut all = places();
        all[1].models[0].used_up = true;
        assert_eq!(limit(&all, &[]).as_deref(), Some("codex/astra"));
        all[2].models[0].used_up = true;
        assert_eq!(limit(&all, &[]).as_deref(), Some("codex/sol"));

        let mut all = places();
        all[1].models[0].left = Some(4);
        assert_eq!(limit(&all, &[switch(SOL, Why::Limit, 1)]).as_deref(), Some("codex/sol"));
        // Still better than an agent they never use.
        assert_eq!(limit(&all, &[]).as_deref(), Some("work/opus"));
    }

    #[test]
    fn recent_switches_and_those_after_a_limit_count_more() {
        let all = [places().remove(0), places().remove(2), places().remove(3)];
        let old = [switch(CURSOR, Why::Limit, 200), switch(SOL, Why::Limit, 3)];
        assert_eq!(limit(&all, &old).as_deref(), Some("codex/sol"));
        let by_choice = [
            switch(CURSOR, Why::Choice, 3),
            switch(CURSOR, Why::Choice, 3),
            switch(SOL, Why::Limit, 3),
        ];
        assert_eq!(limit(&all, &by_choice).as_deref(), Some("codex/sol"));
    }

    #[test]
    fn passing_a_suggestion_over_teaches_it() {
        let all = [places().remove(0), places().remove(2), places().remove(3)];
        let mut instead = switch(CURSOR, Why::Limit, 0);
        instead.passed = Some(spot("codex", "codex", "sol"));
        let before = [switch(SOL, Why::Limit, 5), switch(SOL, Why::Choice, 5)];
        assert_eq!(limit(&all, &before).as_deref(), Some("codex/sol"));
        let after = [before[0].clone(), before[1].clone(), instead];
        assert_eq!(limit(&all, &after).as_deref(), Some("cursor/auto"));
    }

    #[test]
    fn a_model_that_is_gone_never_comes_back() {
        let all = [places().remove(0), places().remove(2)];
        let gone = [switch(("codex", "codex", "retired"), Why::Limit, 1)];
        assert_eq!(limit(&all, &gone).as_deref(), Some("codex/astra"));
        let removed = [switch(("old-account", "codex", "astra"), Why::Limit, 1)];
        assert_eq!(limit(&all[..1], &removed), None);
    }

    #[test]
    fn two_used_up_accounts_do_not_hand_a_thread_back_and_forth() {
        let all = &places()[..2];
        let out =
            |instance: &str, until| Out { instance: instance.into(), model: "opus".into(), until };
        assert_eq!(pick(Why::Limit, all, &[], &[out("work", NOW + 1)]), None);
        assert_eq!(pick(Why::Limit, all, &[], &[out("work", NOW)]).as_deref(), Some("work/opus"));
    }

    #[test]
    fn another_model_of_the_used_up_account_needs_its_word_for_it() {
        let mut all = vec![places().remove(0)];
        let sonnet = [switch(("claude", "claudeAgent", "sonnet"), Why::Limit, 1)];
        assert_eq!(limit(&all, &sonnet), None);
        all[0].tells_limits = true;
        all[0].models[0].used_up = true;
        assert_eq!(limit(&all, &sonnet).as_deref(), Some("claude/sonnet"));
        // Its stop is about the other model, so it does not rule this one out.
        let own = Out { instance: "claude".into(), model: "opus".into(), until: NOW + 1 };
        assert_eq!(pick(Why::Limit, &all, &sonnet, &[own]).as_deref(), Some("claude/sonnet"));
    }

    #[test]
    fn a_stop_by_the_person_only_follows_their_habit() {
        assert_eq!(pick(Why::Choice, &places(), &[], &[]), None);
        let habit = [switch(SOL, Why::Choice, 1)];
        assert_eq!(pick(Why::Choice, &places(), &habit, &[]).as_deref(), Some("codex/sol"));
        assert_eq!(pick(Why::Error, &places(), &[], &[]).as_deref(), Some("work/opus"));
    }
}
