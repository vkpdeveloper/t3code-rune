//! Which rows the list shows and in what order. Pure: [`crate::state`] gathers the input, and the
//! result is a flat list the virtual rows read by index.

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use t3_core::ThreadRef;
use t3_store::{Id, ProjectIcon, Thread, ThreadGroup, Timestamp};

use crate::drag::{Lift, Place};
use crate::order;

pub const SETTLED_FIRST: usize = 10;
pub const SETTLED_PAGE: usize = 25;
pub const FOLDER_PREVIEW: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Section {
    /// Threads where nothing moves until the person does something. They leave the section they
    /// are otherwise in, so none is ever behind a fold.
    NeedsYou,
    Pinned,
    Active,
    Working,
    Snoozed,
    Settled,
}

impl Section {
    pub const ALL: [Self; 6] =
        [Self::NeedsYou, Self::Pinned, Self::Active, Self::Working, Self::Snoozed, Self::Settled];

    /// Folded behind its own header until opened.
    pub fn is_shelf(self) -> bool {
        !matches!(self, Self::NeedsYou | Self::Pinned | Self::Active)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::NeedsYou => "Needs you",
            Self::Pinned => "Pinned",
            Self::Active => "Active",
            Self::Working => "Working",
            Self::Snoozed => "Snoozed",
            Self::Settled => "Settled",
        }
    }
}

/// A thread the list may show.
#[derive(Clone)]
pub struct Entry {
    pub thread: ThreadRef,
    pub shell: Arc<Thread>,
    pub needs_user: bool,
    pub working: bool,
    pub snoozed: bool,
    /// When this window saw it come back from work, newer than any move.
    pub returned: Option<Timestamp>,
    /// Its machine has Thread groups on. Off, it stands alone and its saved group waits.
    pub groups_on: bool,
}

impl Entry {
    fn group(&self) -> Option<&ThreadGroup> {
        self.shell.group.as_ref().filter(|_| self.groups_on)
    }
}

/// One heading over the active threads of a project, in the folder layout.
pub struct FolderInput {
    pub key: String,
    pub label: String,
    pub pinned: bool,
    pub projects: HashSet<(Id, Id)>,
    /// Shown even with nothing in it.
    pub keep_empty: bool,
}

pub struct Input<'a> {
    pub entries: Vec<Entry>,
    pub working_shelf: bool,
    /// The folder layout: threads fold into projects, and saved thread groups are not shown.
    pub folders: Option<Vec<FolderInput>>,
    /// Headings flipped from how they start: shelves, settled and snoozed groups start closed.
    pub toggled: &'a HashSet<String>,
    /// Folders showing all their threads.
    pub expanded: &'a HashSet<String>,
    pub settled_shown: usize,
    pub open_thread: Option<&'a ThreadRef>,
    pub drag: Option<(&'a Lift, Option<&'a Place>)>,
}

pub struct Group {
    pub id: Id,
    pub name: String,
    pub icon: Option<ProjectIcon>,
    pub section: Section,
    pub members: Vec<ThreadRef>,
    pub open: bool,
    /// Other members sit in another section.
    pub partial: bool,
}

pub struct Folder {
    pub key: String,
    pub label: String,
    pub pinned: bool,
    /// Used by the status dot and count while this folder is closed.
    pub hidden: Vec<ThreadRef>,
    pub open: bool,
}

pub enum Kind {
    Thread {
        thread: ThreadRef,
        section: Section,
        group: Option<Id>,
    },
    Group(Group),
    /// Names the threads that need the person. It does not fold.
    NeedsYou(usize),
    Shelf {
        section: Section,
        count: usize,
        open: bool,
    },
    Folder(Folder),
    MoreSettled(usize),
    /// Shows a folder's remaining threads, or folds them away again when None.
    MoreInFolder {
        folder: String,
        hidden: Option<usize>,
    },
    /// Names a section while a row is dragged, and takes the drop.
    Marker(Section),
}

pub struct Row {
    pub key: String,
    pub kind: Kind,
}

/// A thread or a whole group, which moves as one.
#[derive(Clone)]
struct Unit {
    group: Option<Id>,
    entries: Vec<Entry>,
}

#[derive(Default)]
pub struct List {
    pub rows: Vec<Row>,
    /// Changes with the row keys and their order.
    pub version: u64,
    /// How many rows Needs you takes, its heading included. They stand above everything else in
    /// the sidebar, so unsent threads and bots come between them and the other rows.
    pub first: usize,
    index: HashMap<String, usize>,
    /// Pinned and active threads, collapsed groups included, for planning a drop.
    order: HashMap<Section, Vec<ThreadRef>>,
    /// The key each thread sorts by now, saved or implied.
    pub pin_keys: HashMap<ThreadRef, String>,
    pub active_keys: HashMap<ThreadRef, String>,
    /// Active threads sit in project folders, which sort them by their last message.
    pub in_folders: bool,
    /// Of a profile that is only in sight beside the one the person is in. No row is the open one.
    pub beside: bool,
}

impl List {
    pub fn row(&self, key: &str) -> Option<&Row> {
        self.rows.get(*self.index.get(key)?)
    }

    pub fn position(&self, key: &str) -> Option<usize> {
        self.index.get(key).copied()
    }

    pub fn thread_position(&self, thread: &ThreadRef) -> Option<usize> {
        [false, true].into_iter().find_map(|settled| {
            let i = self.position(&thread_key(thread, settled))?;
            matches!(&self.rows[i].kind, Kind::Thread { thread: id, .. } if id == thread)
                .then_some(i)
        })
    }

    /// Threads with a visible row, top to bottom.
    pub fn threads(&self) -> impl DoubleEndedIterator<Item = &ThreadRef> {
        threads(&self.rows)
    }

    /// The threads that need the person, the one that has waited longest first.
    pub fn waiting(&self) -> impl DoubleEndedIterator<Item = &ThreadRef> {
        threads(&self.rows[..self.first])
    }

    /// The threads under those.
    pub fn others(&self) -> impl DoubleEndedIterator<Item = &ThreadRef> {
        threads(&self.rows[self.first..])
    }

    pub fn section(&self, section: Section) -> &[ThreadRef] {
        self.order.get(&section).map_or(&[], Vec::as_slice)
    }

    /// Every thread is behind the settled shelf.
    pub fn is_all_settled(&self) -> bool {
        !self.in_folders
            && matches!(
                self.rows.first().map(|row| &row.kind),
                Some(Kind::Shelf { section: Section::Settled, .. })
            )
    }

    pub fn is_empty(&self) -> bool {
        !self.rows.iter().any(|row| !matches!(row.kind, Kind::Marker(_)))
    }
}

fn threads(rows: &[Row]) -> impl DoubleEndedIterator<Item = &ThreadRef> {
    rows.iter().filter_map(|row| match &row.kind {
        Kind::Thread { thread, .. } => Some(thread),
        _ => None,
    })
}

// A thread crossing the Settled heading should leave one list and enter the other,
// not slide through the titles between them.
pub fn thread_key(thread: &ThreadRef, settled: bool) -> String {
    let shelf = if settled { "settled:" } else { "" };
    format!("{shelf}{}:{}", thread.environment, thread.thread)
}

/// Snoozed and settled groups fold on their own, so opening one leaves the active one alone.
pub fn group_key(section: Section, group: &str) -> String {
    match section {
        Section::Snoozed | Section::Settled => format!("{}:{group}", section.name()),
        _ => group.to_string(),
    }
}

pub fn shelf_key(section: Section) -> String {
    format!("shelf:{}", section.name())
}

pub fn folder_key(folder: &str) -> String {
    format!("folder:{folder}")
}

pub fn arrange(mut input: Input) -> List {
    let mut list = List { in_folders: input.folders.is_some(), ..List::default() };
    let entries = std::mem::take(&mut input.entries);
    let totals = if list.in_folders { HashMap::new() } else { group_totals(&entries) };
    let mut hidden = HashMap::new();
    for section in [Section::Working, Section::Snoozed, Section::Settled] {
        if !input.toggled.contains(&shelf_key(section)) {
            hidden.insert(section, 0);
        }
    }
    let mut sections = split(entries, &input, &mut list, &mut hidden);
    if let Some((lift, place)) = &input.drag {
        lift_and_place(&mut sections, lift, *place);
    }
    for section in [Section::Pinned, Section::Active] {
        if list.in_folders && section == Section::Active {
            continue;
        }
        let threads = sections[&section].iter().flat_map(|unit| &unit.entries);
        list.order.insert(section, threads.map(|entry| entry.thread.clone()).collect());
    }
    let mut writer = Writer { input: &input, totals, rows: Vec::new() };
    writer.write(&sections, &hidden);
    list.rows = writer.rows;
    let waiting = sections[&Section::NeedsYou].len();
    list.first = if waiting > 0 { waiting + 1 } else { 0 };
    let mut hasher = DefaultHasher::new();
    for (index, row) in list.rows.iter().enumerate() {
        row.key.hash(&mut hasher);
        list.index.insert(row.key.clone(), index);
    }
    list.version = hasher.finish();
    list
}

fn group_of(entry: &Entry, input: &Input) -> Option<Id> {
    if input.folders.is_some() {
        return None;
    }
    entry.group().map(|group| group.id.clone())
}

fn group_totals(entries: &[Entry]) -> HashMap<Id, usize> {
    let mut totals = HashMap::new();
    for group in entries.iter().filter_map(Entry::group) {
        *totals.entry(group.id.clone()).or_default() += 1;
    }
    totals
}

fn own_section(entry: &Entry, input: &Input) -> Section {
    if entry.snoozed {
        Section::Snoozed
    } else if entry.shell.is_settled() {
        Section::Settled
    } else if entry.needs_user {
        Section::NeedsYou
    } else if entry.shell.is_pinned() {
        Section::Pinned
    } else if input.working_shelf && entry.working && group_of(entry, input).is_none() {
        Section::Working
    } else {
        Section::Active
    }
}

type Sections = HashMap<Section, Vec<Unit>>;

fn split(
    entries: Vec<Entry>,
    input: &Input,
    list: &mut List,
    hidden: &mut HashMap<Section, usize>,
) -> Sections {
    let mut sections: HashMap<Section, Vec<Entry>> = HashMap::new();
    let mut pinned_groups = HashSet::new();
    for entry in entries {
        let section = own_section(&entry, input);
        // A closed shelf only draws its count and the open thread. Keep dragged rows
        // available too, since they may move into a different section before the drop.
        if section.is_shelf()
            && let Some(count) = hidden.get_mut(&section)
            && input.open_thread != Some(&entry.thread)
            && !input.drag.is_some_and(|(lift, _)| lift.threads.contains(&entry.thread))
        {
            *count += 1;
            continue;
        }
        // A pinned member that needs the person must not take its group down with it.
        if section == Section::Pinned || section == Section::NeedsYou && entry.shell.is_pinned() {
            pinned_groups.extend(group_of(&entry, input));
        }
        sections.entry(section).or_default().push(entry);
    }
    let mut take = |section| sections.remove(&section).unwrap_or_default();
    let (joining, active): (Vec<_>, Vec<_>) = take(Section::Active)
        .into_iter()
        .partition(|entry| group_of(entry, input).is_some_and(|id| pinned_groups.contains(&id)));
    let mut waiting = take(Section::NeedsYou);
    let (mut pinned, mut working) = (take(Section::Pinned), take(Section::Working));
    let (mut snoozed, mut settled) = (take(Section::Snoozed), take(Section::Settled));

    waiting.sort_by_key(|entry| (entry.shell.waiting_since(), entry.thread.clone()));
    // Folder rows sort by the last user message, never by a manual order key.
    let mut active: Vec<Entry> = active;
    if !list.in_folders {
        list.active_keys = active_keys(&active, input);
        active.sort_by_cached_key(|entry| (&list.active_keys[&entry.thread], entry.thread.clone()));
    }
    let keys = pinned.iter().filter_map(|entry| {
        Some((entry.thread.clone(), entry.shell.pin_order_key.as_ref()?.to_string()))
    });
    list.pin_keys = keys.collect();
    // Threads pinned before keys existed come after the arranged ones, newest first.
    pinned.sort_by(|a, b| {
        let key = |entry: &Entry| {
            let key = entry.shell.pin_order_key.clone();
            (key.is_none(), key, std::cmp::Reverse(entry.shell.created_at), entry.thread.clone())
        };
        key(a).cmp(&key(b))
    });
    pinned.extend(joining);
    working.sort_by_key(|entry| {
        let shell = &entry.shell;
        let sent = shell.latest_user_authored_message_at.or(shell.latest_run_requested_at);
        let at = sent.map_or(shell.created_at, |sent| sent.max(shell.created_at));
        (std::cmp::Reverse(at), entry.thread.clone())
    });
    snoozed.sort_by_key(|entry| (entry.shell.snoozed_until, entry.thread.clone()));
    settled.sort_by(|a, b| {
        let at = |entry: &Entry| entry.shell.settled_at.unwrap_or_else(|| entry.shell.active_at());
        at(b).cmp(&at(a)).then_with(|| a.thread.cmp(&b.thread))
    });
    // A folder has no manual sort or thread groups, so it needs no unit per thread.
    let active = if list.in_folders {
        vec![Unit { group: None, entries: active }]
    } else {
        units(active, input, true)
    };
    let waiting = waiting.into_iter().map(|entry| Unit { group: None, entries: vec![entry] });
    HashMap::from([
        (Section::NeedsYou, waiting.collect()),
        (Section::Pinned, units(pinned, input, false)),
        (Section::Active, active),
        (Section::Working, units(working, input, true)),
        (Section::Snoozed, units(snoozed, input, true)),
        (Section::Settled, units(settled, input, false)),
    ])
}

/// Gathers each group at its highest member. `groups_first` puts every group above lone threads.
fn units(entries: Vec<Entry>, input: &Input, groups_first: bool) -> Vec<Unit> {
    let mut units: Vec<Unit> = Vec::new();
    let mut places: HashMap<Id, usize> = HashMap::new();
    for entry in entries {
        let group = group_of(&entry, input);
        match group.as_ref().and_then(|id| places.get(id)) {
            Some(&at) => units[at].entries.push(entry),
            None => {
                if let Some(id) = &group {
                    places.insert(id.clone(), units.len());
                }
                units.push(Unit { group, entries: vec![entry] });
            }
        }
    }
    if groups_first {
        units.sort_by_key(|unit| unit.group.is_none());
    }
    units
}

/// A drop above the first row can sort years ahead. A later return still has to beat it, with
/// room for two servers' clocks to disagree.
const CLOCK_SKEW: i64 = 60_000;

fn active_key(entry: &Entry, working_shelf: bool) -> String {
    let shell = &entry.shell;
    let began = shell.unsettled_at.map_or(shell.created_at, |at| at.max(shell.created_at));
    if !working_shelf {
        let saved = shell.active_order_key.as_ref().map(ToString::to_string);
        return saved.unwrap_or_else(|| order::active_at(began.0));
    }
    let last_run = shell.latest_run_requested_at.max(shell.latest_run_completed_at);
    let returned = last_run.map_or(began, |at| at.max(began));
    if let Some(observed) = entry.returned {
        return order::active_at(returned.max(observed).0);
    }
    match (&shell.active_order_key, shell.active_order_at) {
        (Some(key), Some(ordered)) if returned <= ordered => {
            order::active_at(ordered.0 + CLOCK_SKEW).max(key.to_string())
        }
        _ => order::active_at(returned.0),
    }
}

/// A group keeps the place of its oldest member, and members without a saved key follow it, so
/// one of them finishing does not move the group.
fn active_keys(active: &[Entry], input: &Input) -> HashMap<ThreadRef, String> {
    let mut keys = HashMap::with_capacity(active.len());
    let mut groups: HashMap<Id, Vec<&Entry>> = HashMap::new();
    for entry in active {
        match group_of(entry, input) {
            Some(group) => groups.entry(group).or_default().push(entry),
            None => {
                keys.insert(entry.thread.clone(), active_key(entry, input.working_shelf));
            }
        }
    }
    for mut members in groups.into_values() {
        members.sort_by_key(|entry| (entry.shell.created_at, entry.thread.clone()));
        let mut previous: Option<String> = None;
        for member in members {
            let saved = member.shell.active_order_key.as_ref().map(ToString::to_string);
            let key = saved.unwrap_or_else(|| match &previous {
                Some(previous) => format!("{previous}n"),
                None => order::active_at(member.shell.created_at.0),
            });
            previous = Some(key.clone());
            keys.insert(member.thread.clone(), key);
        }
    }
    keys
}

/// Shows the dragged rows where they would land.
fn lift_and_place(sections: &mut Sections, lift: &Lift, place: Option<&Place>) {
    let Some(place) = place.filter(|place| place.moves_rows()) else {
        return;
    };
    let mut lifted = Vec::new();
    for units in sections.values_mut() {
        for unit in units.iter_mut() {
            let is_lifted = |entry: &Entry| lift.threads.contains(&entry.thread);
            lifted.extend(unit.entries.iter().filter(|entry| is_lifted(entry)).cloned());
            unit.entries.retain(|entry| !is_lifted(entry));
        }
        units.retain(|unit| !unit.entries.is_empty());
    }
    if lifted.is_empty() {
        return;
    }
    let units = sections.get_mut(&place.section).expect("every section is listed");
    let holds = |unit: &Unit, thread: &ThreadRef| unit.entries.iter().any(|e| e.thread == *thread);
    if let (Some(group), None) = (&place.group, &lift.group)
        && let Some(unit) = units.iter_mut().find(|unit| unit.group.as_ref() == Some(group))
    {
        let beside = place.beside.as_ref();
        let at = beside.and_then(|(near, _)| unit.entries.iter().position(|e| e.thread == *near));
        let at = at.map_or(0, |at| at + usize::from(beside.is_some_and(|(_, after)| *after)));
        unit.entries.splice(at..at, lifted);
        return;
    }
    let beside = place.beside.as_ref();
    let at = beside.and_then(|(near, _)| units.iter().position(|unit| holds(unit, near)));
    let mut at = at.map_or(0, |at| at + usize::from(beside.is_some_and(|(_, after)| *after)));
    if place.section == Section::Active {
        let groups = units.iter().take_while(|unit| unit.group.is_some()).count();
        at = if lift.group.is_some() { at.min(groups) } else { at.max(groups) };
    }
    units.insert(at, Unit { group: lift.group.clone(), entries: lifted });
}

struct Writer<'a> {
    input: &'a Input<'a>,
    totals: HashMap<Id, usize>,
    rows: Vec<Row>,
}

impl Writer<'_> {
    fn write(&mut self, sections: &Sections, hidden: &HashMap<Section, usize>) {
        let dragging = self.input.drag.is_some();
        for section in Section::ALL {
            let units = &sections[&section];
            if section == Section::NeedsYou {
                if !units.is_empty() {
                    self.push("needs-you".into(), Kind::NeedsYou(units.len()));
                    self.units(section, units);
                }
                continue;
            }
            if section.is_shelf() {
                let shown = units.iter().map(|unit| unit.entries.len()).sum::<usize>();
                self.shelf(section, units, shown + hidden.get(&section).copied().unwrap_or(0));
                continue;
            }
            if dragging {
                self.push(format!("marker:{}", section.name()), Kind::Marker(section));
            }
            match &self.input.folders {
                Some(folders) if section == Section::Active => self.folders(folders, units),
                _ => self.units(section, units),
            }
        }
    }

    fn push(&mut self, key: String, kind: Kind) {
        self.rows.push(Row { key, kind });
    }

    fn thread(&mut self, entry: &Entry, section: Section, group: Option<Id>) {
        let thread = entry.thread.clone();
        let key = thread_key(&thread, entry.shell.is_settled());
        self.push(key, Kind::Thread { thread, section, group });
    }

    fn is_toggled(&self, key: &str) -> bool {
        self.input.toggled.contains(key)
    }

    fn is_open_thread(&self, entry: &Entry) -> bool {
        self.input.open_thread == Some(&entry.thread)
    }

    fn shelf(&mut self, section: Section, units: &[Unit], count: usize) {
        if count == 0 {
            if section == Section::Settled && self.input.drag.is_some() {
                self.push("marker:Settled".into(), Kind::Marker(section));
            }
            return;
        }
        let key = shelf_key(section);
        let open = self.is_toggled(&key);
        self.push(key, Kind::Shelf { section, count, open });
        let entries = || units.iter().flat_map(|unit| &unit.entries);
        if !open {
            if let Some(entry) = entries().find(|entry| self.is_open_thread(entry)) {
                self.thread(entry, section, None);
            }
            return;
        }
        if section != Section::Settled || count <= self.input.settled_shown {
            self.units(section, units);
            return;
        }
        // Page by thread, then gather groups among the ones shown.
        let mut left = self.input.settled_shown;
        let mut shown = Vec::new();
        for unit in units {
            if left == 0 {
                break;
            }
            let entries: Vec<Entry> = unit.entries.iter().take(left).cloned().collect();
            left -= entries.len();
            shown.push(Unit { group: unit.group.clone(), entries });
        }
        let is_shown = |entry: &Entry| {
            shown.iter().flat_map(|unit| &unit.entries).any(|e| e.thread == entry.thread)
        };
        let beyond =
            entries().find(|entry| self.is_open_thread(entry) && !is_shown(entry)).cloned();
        self.units(section, &shown);
        if let Some(entry) = beyond {
            self.thread(&entry, section, None);
        }
        self.push("more:Settled".into(), Kind::MoreSettled(count - self.input.settled_shown));
    }

    fn units(&mut self, section: Section, units: &[Unit]) {
        for unit in units {
            let Some(id) = &unit.group else {
                unit.entries.iter().for_each(|entry| self.thread(entry, section, None));
                continue;
            };
            let key = group_key(section, id);
            let starts_open = !matches!(section, Section::Snoozed | Section::Settled);
            let open = starts_open != self.is_toggled(&key);
            let infos = || unit.entries.iter().filter_map(Entry::group);
            // While a thread is dragged in, the group is still named by its own members.
            let own = || infos().filter(|group| group.id == *id);
            let group = Group {
                id: id.clone(),
                name: own().next().map(|group| group.name.clone()).unwrap_or_default(),
                icon: own().find_map(|group| group.icon.clone()),
                section,
                members: unit.entries.iter().map(|entry| entry.thread.clone()).collect(),
                open,
                partial: own().count() < self.totals.get(id).copied().unwrap_or(0),
            };
            self.push(format!("group:{}:{id}", section.name()), Kind::Group(group));
            if open {
                for entry in &unit.entries {
                    self.thread(entry, section, Some(id.clone()));
                }
            }
        }
    }

    fn folders(&mut self, folders: &[FolderInput], units: &[Unit]) {
        let entries = units.iter().flat_map(|unit| &unit.entries);
        let mut folder_of = HashMap::new();
        for (index, folder) in folders.iter().enumerate() {
            folder_of.extend(folder.projects.iter().map(|(env, id)| ((env, id), index)));
        }
        let mut members: Vec<Vec<&Entry>> = folders.iter().map(|_| Vec::new()).collect();
        for entry in entries {
            let project = (&entry.thread.environment, &entry.shell.project_id);
            if let Some(&folder) = folder_of.get(&project) {
                members[folder].push(entry);
            }
        }
        for (folder, mut members) in folders.iter().zip(members) {
            if members.is_empty() && !folder.keep_empty {
                continue;
            }
            let key = folder_key(&folder.key);
            let open = !self.is_toggled(&key);
            let hidden = if open {
                Vec::new()
            } else {
                members.iter().map(|entry| entry.thread.clone()).collect()
            };
            let kind = Kind::Folder(Folder {
                key: folder.key.clone(),
                label: folder.label.clone(),
                pinned: folder.pinned,
                hidden,
                open,
            });
            self.push(key, kind);
            let all = self.input.expanded.contains(&folder.key);
            let limit = if !open {
                0
            } else if all {
                members.len()
            } else {
                FOLDER_PREVIEW.min(members.len())
            };
            // Only the preview needs to be in order. A selected thread beyond it
            // always appears at the end, even in a collapsed folder.
            let latest = |a: &&Entry, b: &&Entry| {
                let at = |entry: &Entry| {
                    entry.shell.latest_user_message_at.unwrap_or(entry.shell.created_at)
                };
                at(b).cmp(&at(a)).then_with(|| a.thread.cmp(&b.thread))
            };
            if limit > 0 && limit < members.len() {
                members.select_nth_unstable_by(limit, latest);
            }
            members[..limit].sort_unstable_by(latest);
            for (index, entry) in members.iter().enumerate() {
                if index < limit || self.is_open_thread(entry) {
                    self.thread(entry, Section::Active, None);
                }
            }
            if open && members.len() > FOLDER_PREVIEW {
                let hidden = (!all).then(|| members.len() - FOLDER_PREVIEW);
                let kind = Kind::MoreInFolder { folder: folder.key.clone(), hidden };
                self.push(format!("more:{}", folder.key), kind);
            }
        }
    }
}

#[cfg(test)]
#[path = "list_tests.rs"]
mod tests;
