//! Where a conversation could go on when its own agent cannot, for the handoff to choose from.

use rune::Tx;
use t3_core::{App, ThreadRef};
use t3_prefs::now_ms;
use t3_prefs::server::AuthStatus;
use t3_prefs::types::{ModelOption, ModelSelection};
use t3_store::Store;

use crate::catalog::{Catalog, Keep, is_same_model};
use crate::choice::{Situation, State, from_store, pick_for, shown_controls, to_store};
use crate::limits::{first, used_up, windows};
use crate::options::{self, Speed, groups};

/// An account that is on, signed in and allowed to take the conversation.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Place {
    pub instance: String,
    pub driver: String,
    /// The models offered now, in the person's order.
    pub models: Vec<Offer>,
    /// What the person set or marked for this account, best first.
    pub theirs: Vec<String>,
    /// Holds the fallback model from the settings.
    pub is_fallback: bool,
    /// It says how much of its allowance is left.
    pub tells_limits: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Offer {
    pub model: String,
    /// Percent of the allowance, when known.
    pub left: Option<i64>,
    pub used_up: bool,
}

/// A model in words.
#[derive(Clone, Debug, PartialEq)]
pub struct Named {
    pub model: String,
    pub account: String,
    /// More accounts of the provider are on, so the model alone does not say which one.
    pub is_one_of_several: bool,
    /// Effort and speed.
    pub how: Vec<String>,
}

/// Every account the thread may move to, its own among them, in the person's order.
pub fn places(app: &App, thread: &ThreadRef) -> Vec<Place> {
    let now = Situation::of(app, thread);
    let allowed = |entry: &&crate::provider::Entry| {
        entry.is_ready()
            && entry.it.enabled
            && entry.it.installed
            && entry.it.auth.status != AuthStatus::Unauthenticated
            && now.lock.as_ref().is_none_or(|lock| lock.allows(entry))
    };
    now.catalog.entries.iter().filter(allowed).map(|entry| place(&now.catalog, entry)).collect()
}

fn place(catalog: &Catalog, entry: &crate::provider::Entry) -> Place {
    let (id, time) = (entry.id(), now_ms());
    let windows = windows(entry.it);
    let selection = |model: &str| ModelSelection {
        instance_id: id.to_owned(),
        model: model.to_owned(),
        options: None,
    };
    let listed = catalog.models(entry, None, Keep::default());
    let models: Vec<Offer> = listed
        .iter()
        .map(|model| Offer {
            model: model.slug().to_owned(),
            left: first(entry.it, &windows, model.slug(), time).map(|limit| limit.left),
            used_up: used_up(catalog, &selection(model.slug()), time).is_some(),
        })
        .collect();
    let set = |it: &Option<ModelSelection>| {
        it.as_ref().filter(|it| it.instance_id == id).map(|it| it.model.clone())
    };
    let fallback = set(&catalog.settings.fallback_model_selection);
    let is_fallback = fallback.is_some();
    let favorites = listed.iter().map(|it| it.slug()).filter(|it| catalog.is_favorite(id, it));
    let ordered = catalog.preferences.get(id).is_some_and(|it| !it.model_order.is_empty());
    let usual = match listed.first() {
        Some(first) if ordered => first.slug().to_owned(),
        _ => catalog.default_model(entry),
    };
    let theirs = fallback
        .into_iter()
        .chain(set(&catalog.settings.default_model_selection))
        .chain(favorites.map(str::to_owned))
        .chain([usual])
        .collect();
    Place {
        instance: id.to_owned(),
        driver: entry.driver().to_owned(),
        tells_limits: models.iter().any(|it| it.left.is_some() || it.used_up),
        models,
        theirs,
        is_fallback,
    }
}

/// Whether two saved names mean the same model of a provider.
pub fn is_model(driver: &str, one: &str, other: &str) -> bool {
    is_same_model(driver, one, other)
}

/// A model with the effort and speed it was last used with: in the thread that used it last, else
/// as it was last set in the picker, else `known`.
pub fn as_last_used(
    app: &App,
    environment: &str,
    instance: &str,
    model: &str,
    known: Option<Vec<ModelOption>>,
) -> t3_store::ModelSelection {
    let threads = app.get::<Store>().threads().filter(|(of, it)| {
        ***of == *environment
            && *it.model_selection.instance_id == *instance
            && *it.model_selection.model == *model
    });
    let latest = threads.max_by_key(|(_, it)| it.latest_user_message_at.map(|at| at.0));
    let used = latest.and_then(|(_, it)| from_store(&it.model_selection).options);
    let set = || app.get::<State>().sticky.options(instance, model).cloned();
    let options = used.or_else(set).or(known);
    let selection =
        ModelSelection { instance_id: instance.to_owned(), model: model.to_owned(), options };
    sendable(app, environment, &to_store(&selection))
}

/// A selection with only the options its model has now.
pub fn sendable(
    app: &App,
    environment: &str,
    it: &t3_store::ModelSelection,
) -> t3_store::ModelSelection {
    to_store(&Catalog::of(app, environment, None).sendable(&from_store(it)))
}

/// Whether one account can open the other's conversations as they are, files and all.
pub fn shares_conversations(app: &App, environment: &str, one: &str, other: &str) -> bool {
    let catalog = Catalog::of(app, environment, None);
    let group = |instance: &str| catalog.entry(instance)?.group();
    one == other || group(one).is_some() && group(one) == group(other)
}

/// None for an account that is gone.
pub fn named(app: &App, environment: &str, it: &t3_store::ModelSelection) -> Option<Named> {
    let catalog = Catalog::of(app, environment, None);
    let entry = catalog.entry(&it.instance_id)?;
    let model = catalog.model(entry, &it.model);
    let model = model
        .map_or_else(|| t3_prefs::server::readable_slug(&it.model), |model| model.it.name.clone());
    let saved = from_store(it).options.unwrap_or_default();
    let controls = shown_controls(&catalog, entry.id(), &it.model, &saved).unwrap_or_default();
    let groups = groups(&controls);
    let level = groups.effort.and_then(options::chosen).map(|it| it.label.clone());
    let tier = groups.tiers.and_then(options::chosen).and_then(options::speed);
    let fast = groups.fast.filter(|it| options::is_on(it)).map(|_| Speed::Fast);
    let speed = tier.or(fast).map(|speed| match speed {
        Speed::Fast => t3_prefs::t_in(app, "response speed", "Fast", &[]),
        Speed::Ultrafast => "Ultrafast".to_owned(),
    });
    let of_driver = catalog.entries.iter().filter(|other| other.driver() == entry.driver());
    Some(Named {
        model,
        account: entry.name.clone(),
        is_one_of_several: of_driver.filter(|it| it.is_usable()).count() > 1,
        how: level.into_iter().chain(speed).collect(),
    })
}

/// Puts a model on a thread's next message as if it was picked there. New threads still start on
/// what the person picked last, since this was not their pick.
pub fn pick_for_next(
    app: &mut App,
    tx: &mut Tx,
    thread: &ThreadRef,
    model: &t3_store::ModelSelection,
) {
    let picked = from_store(model);
    pick_for(app, thread, picked);
    tx.animated();
}
