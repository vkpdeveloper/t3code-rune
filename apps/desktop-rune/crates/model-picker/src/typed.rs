//! Reads a search such as "6.3 astra fast high". Every word is tried against every model, as part
//! of its name and as one of the settings it offers, and the cheapest reading wins. What a model
//! offers comes from its own options, so there is no list of models here.

use std::ops::Range;

use t3_prefs::server::{ModelOptionDescriptor as Control, SelectChoice};
use t3_prefs::types::{ModelOption, OptionValue};

use crate::options::{self, Groups, Speed, choices, groups, speed};
use crate::search::{Fields, Lowered, score};

/// What the words beside a model's name set.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Typed {
    pub set: Vec<ModelOption>,
    pub sets_effort: bool,
    /// Where the words that set something stand in the query.
    pub words: Vec<Range<usize>>,
}

pub struct Candidate<'a> {
    pub fields: Fields<'a>,
    pub options: &'a [Control],
    /// The other accounts of the same agent.
    pub siblings: &'a [&'a str],
    /// The model in use now, which settings alone are for.
    pub is_current: bool,
    pub is_account_in_use: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Means {
    /// From none to ultra, so a level a model lacks has a nearest one.
    Level(u8),
    Fast(bool),
    /// A context size in tokens.
    Size(u64),
    /// Joins other words: "astra with high effort".
    Nothing,
}

/// The first that starts with what was typed so far wins, so the usual levels come first.
const WORDS: [(&str, Means); 38] = [
    ("medium", Means::Level(3)),
    ("med", Means::Level(3)),
    ("mid", Means::Level(3)),
    ("high", Means::Level(4)),
    ("h", Means::Level(4)),
    ("low", Means::Level(2)),
    ("xhigh", Means::Level(5)),
    ("xh", Means::Level(5)),
    ("extra", Means::Level(5)),
    ("extrahigh", Means::Level(5)),
    ("max", Means::Level(6)),
    ("maximum", Means::Level(6)),
    ("ultra", Means::Level(7)),
    ("minimal", Means::Level(1)),
    ("min", Means::Level(1)),
    ("none", Means::Level(0)),
    ("off", Means::Level(0)),
    ("fast", Means::Fast(true)),
    ("fastmode", Means::Fast(true)),
    ("quick", Means::Fast(true)),
    ("standard", Means::Fast(false)),
    ("slow", Means::Fast(false)),
    ("nofast", Means::Fast(false)),
    ("notfast", Means::Fast(false)),
    ("fastoff", Means::Fast(false)),
    ("and", Means::Nothing),
    ("with", Means::Nothing),
    ("on", Means::Nothing),
    ("at", Means::Nothing),
    ("in", Means::Nothing),
    ("the", Means::Nothing),
    ("mode", Means::Nothing),
    ("effort", Means::Nothing),
    ("reasoning", Means::Nothing),
    ("level", Means::Nothing),
    ("account", Means::Nothing),
    ("context", Means::Nothing),
    ("or", Means::Nothing),
];

// Costs, on the scale of `search::score`: a word in a name costs under 10, and being a favorite
// takes 24 off. So a whole word of a name beats a setting, and a setting beats letters that only
// happen to be inside a name.
const SETTING: i32 = 40;
const INSIDE_A_NAME: i32 = 50;
const NOTHING: i32 = 60;
const UNFINISHED: i32 = 10;
const MISSPELT: i32 = 20;
const NOT_OFFERED: i32 = 40;
const PER_LEVEL_APART: i32 = 5;
/// Past this it is prose, not a search.
const MOST_WORDS: usize = 10;

/// The models that answer a query, best first, by their place in `all`. `speeds` are the words on
/// screen for fast and standard, which stand beside the English ones.
pub fn find(query: &str, speeds: [&str; 2], all: &[Candidate]) -> Vec<(usize, Typed)> {
    let ready: Vec<Ready> = all.iter().map(Ready::new).collect();
    let mut found = Vec::new();
    // Each try forgives more than the one before: words run together, then unfinished words and
    // typing mistakes.
    for (is_loose, is_split) in [(false, false), (false, true), (true, false), (true, true)] {
        let words = words(query, speeds, is_loose, is_split);
        let is_same = is_split && words.len() == query.split_whitespace().count();
        if words.is_empty() || words.len() > MOST_WORDS || is_same {
            continue;
        }
        let mut ranked: Vec<_> = all
            .iter()
            .zip(&ready)
            .enumerate()
            .filter_map(|(at, (model, ready))| {
                let way = Reader::new(&words, model, ready, is_loose)?.best()?;
                let only_settings = way.names == 0;
                let favorite = if model.fields.is_favorite && !only_settings { 24 } else { 0 };
                let is_whole = way.used == 0 && ready.names.is_exactly(query);
                let cost = if is_whole { -1000 } else { way.cost } - favorite;
                let order = (
                    cost,
                    only_settings && !model.is_current,
                    way.used != 0 && !model.is_account_in_use,
                    !model.fields.is_favorite,
                );
                Some((order, at, way.typed))
            })
            .collect();
        if !ranked.is_empty() {
            ranked.sort_by_key(|(order, at, _)| (*order, *at));
            found.extend(ranked.into_iter().map(|(_, at, typed)| (at, typed)));
            break;
        }
    }
    // Whatever the plain search finds stays in the list.
    let mut rest: Vec<_> = (0..all.len())
        .filter(|at| !found.iter().any(|(known, _)| known == at))
        .filter_map(|at| Some((score(query, &ready[at].names)?, !all[at].fields.is_favorite, at)))
        .collect();
    rest.sort();
    found.extend(rest.into_iter().map(|(_, _, at)| (at, Typed::default())));
    found
}

struct Word {
    text: String,
    /// Only its letters and digits.
    plain: String,
    range: Range<usize>,
    means: Option<(Means, i32)>,
    /// Read with the word after it, as in "extra high".
    with_next: Option<(String, Option<(Means, i32)>)>,
}

/// A model prepared once for every word and every try.
struct Ready<'a> {
    names: Lowered,
    /// The accounts beside its own, in lower case.
    siblings: Vec<String>,
    options: &'a [Control],
    groups: Groups<'a>,
    levels: Vec<Level<'a>>,
}

struct Level<'a> {
    id: &'a str,
    /// Its id and its label as they compare to a word.
    names: [String; 2],
    rank: Option<u8>,
}

impl<'a> Ready<'a> {
    fn new(model: &Candidate<'a>) -> Self {
        let groups = groups(model.options);
        let level = |it: &'a SelectChoice| {
            let names = [plain(&it.id), plain(&it.label)];
            let rank = names.iter().find_map(|name| rank(name));
            Level { id: &it.id, names, rank }
        };
        Self {
            names: model.fields.lowered(),
            siblings: model.siblings.iter().map(|it| it.to_lowercase()).collect(),
            options: model.options,
            levels: groups.effort.map(|it| choices(it).map(level).collect()).unwrap_or_default(),
            groups,
        }
    }
}

fn rank(name: &str) -> Option<u8> {
    WORDS.iter().find_map(|(known, means)| match means {
        Means::Level(level) if *known == name => Some(*level),
        _ => None,
    })
}

impl Word {
    fn is_number(&self) -> bool {
        !self.plain.is_empty() && self.text.chars().all(|it| it.is_ascii_digit() || it == '.')
    }
}

fn plain(text: &str) -> String {
    text.chars().filter(|it| it.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

fn words(query: &str, speeds: [&str; 2], is_loose: bool, is_split: bool) -> Vec<Word> {
    let mut ranges: Vec<Range<usize>> = Vec::new();
    let mut last: Option<char> = None;
    for (at, letter) in query.char_indices() {
        let end = at + letter.len_utf8();
        let is_gap =
            letter.is_whitespace() || is_split && !letter.is_alphanumeric() && letter != '.';
        let turns = |last: char| {
            last.is_ascii_digit() && letter.is_alphabetic() && !is_size_end(&query[at..])
                || last.is_alphabetic() && letter.is_ascii_digit()
        };
        let starts = match last {
            None => true,
            Some(last) => is_split && turns(last),
        };
        if is_gap {
            last = None;
            continue;
        }
        match ranges.last_mut() {
            Some(range) if !starts => range.end = end,
            _ => ranges.push(at..end),
        }
        last = Some(letter);
    }
    let speeds = speeds.map(plain);
    let mut words: Vec<Word> = ranges
        .into_iter()
        .map(|range| {
            let text = query[range.clone()].to_lowercase();
            let plain = plain(&text);
            let means = means(&plain, &speeds, is_loose);
            Word { text, plain, range, means, with_next: None }
        })
        .filter(|word| !word.plain.is_empty())
        .collect();
    for at in 1..words.len() {
        let both = format!("{}{}", words[at - 1].plain, words[at].plain);
        let means = means(&both, &speeds, is_loose);
        words[at - 1].with_next = Some((both, means));
    }
    words
}

/// The "m" of "1m" belongs to the number before it.
fn is_size_end(rest: &str) -> bool {
    let mut letters = rest.chars();
    matches!(letters.next(), Some('k' | 'K' | 'm' | 'M'))
        && !letters.next().is_some_and(char::is_alphanumeric)
}

fn means(word: &str, speeds: &[String; 2], is_loose: bool) -> Option<(Means, i32)> {
    if word.is_empty() {
        return None;
    }
    if let Some(at) = speeds.iter().position(|it| it == word) {
        return Some((Means::Fast(at == 0), 0));
    }
    if let Some((_, means)) = WORDS.iter().find(|(known, _)| *known == word) {
        return Some((*means, 0));
    }
    if let Some(size) = size(word) {
        return Some((Means::Size(size), 0));
    }
    if !is_loose || word.contains(|it: char| it.is_ascii_digit()) {
        return None;
    }
    let mut known = WORDS.iter().filter(|(_, means)| *means != Means::Nothing);
    if let Some((_, means)) = known.clone().find(|(known, _)| known.starts_with(word)) {
        return Some((*means, UNFINISHED));
    }
    let is_near = |known: &str| {
        let is_long = word.len() >= 4 || word.len() == 3 && known.starts_with(&word[..1]);
        known.len() >= 4 && is_long && apart(word, known) <= 1
    };
    known.find(|(known, _)| word.is_ascii() && is_near(known)).map(|(_, it)| (*it, MISSPELT))
}

/// "200k" and "1M" in tokens.
fn size(text: &str) -> Option<u64> {
    let text = text.trim().to_ascii_lowercase();
    let (number, unit) = match text.strip_suffix('k') {
        Some(number) => (number, 1e3),
        None => (text.strip_suffix('m')?, 1e6),
    };
    let is_number = number.starts_with(|it: char| it.is_ascii_digit());
    let number: f64 = number.parse().ok().filter(|_| is_number)?;
    Some((number * unit) as u64)
}

/// How many letters to add, drop, change or swap to get from one word to the other.
fn apart(one: &str, other: &str) -> usize {
    let (one, other): (Vec<char>, Vec<char>) = (one.chars().collect(), other.chars().collect());
    if one.len().abs_diff(other.len()) > 2 {
        return usize::MAX;
    }
    let mut before: Vec<usize> = Vec::new();
    let mut above: Vec<usize> = (0..=other.len()).collect();
    for i in 1..=one.len() {
        let mut line = vec![i];
        for j in 1..=other.len() {
            let change = above[j - 1] + usize::from(one[i - 1] != other[j - 1]);
            let mut least = change.min(above[j] + 1).min(line[j - 1] + 1);
            if i > 1 && j > 1 && one[i - 1] == other[j - 2] && one[i - 2] == other[j - 1] {
                least = least.min(before[j - 2] + 1);
            }
            line.push(least);
        }
        before = std::mem::replace(&mut above, line);
    }
    above[other.len()]
}

/// One way to read the whole query for one model.
#[derive(Clone, Default)]
struct Way {
    cost: i32,
    names: usize,
    /// A bit for each kind of setting that has its word.
    used: u8,
    typed: Typed,
}

/// A word, or two, read as a setting of this model.
struct Setting {
    kind: u8,
    cost: i32,
    /// None when the model does not offer it, or it changes nothing.
    option: Option<ModelOption>,
}

const LEVEL: u8 = 1;
const SPEED: u8 = 2;
const SIZE: u8 = 4;
const ACCOUNT: u8 = 8;

struct Reader<'r> {
    words: &'r [Word],
    /// What each word costs as part of the name, and whether it tells the account.
    names: Vec<Option<(i32, bool)>>,
    settings: Vec<Option<Setting>>,
    pairs: Vec<Option<Setting>>,
}

impl<'r> Reader<'r> {
    /// None when a word means nothing for this model.
    fn new(words: &'r [Word], model: &Candidate, ready: &Ready, is_loose: bool) -> Option<Self> {
        let mut reader = Self { words, names: Vec::new(), settings: Vec::new(), pairs: Vec::new() };
        for (at, word) in words.iter().enumerate() {
            let name = name(word, model, ready, is_loose);
            let setting = ready.read(&word.plain, word.means);
            let next = word.with_next.as_ref();
            let pair = next.and_then(|(both, means)| ready.read(both, *means));
            let is_read = name.is_some()
                || setting.is_some()
                || pair.is_some()
                || at > 0 && reader.pairs[at - 1].is_some()
                || matches!(word.means, Some((Means::Nothing, _)));
            if !is_read {
                return None;
            }
            reader.names.push(name);
            reader.settings.push(setting);
            reader.pairs.push(pair);
        }
        Some(reader)
    }

    fn best(&self) -> Option<Way> {
        let mut best = None;
        self.read(0, Way::default(), &mut best);
        best
    }

    fn read(&self, at: usize, way: Way, best: &mut Option<Way>) {
        if best.as_ref().is_some_and(|best| best.cost <= way.cost) {
            return;
        }
        let Some(word) = self.words.get(at) else {
            if way.names > 0 || way.used != 0 {
                *best = Some(way);
            }
            return;
        };
        if let Some((cost, is_account)) = self.names[at] {
            let mut next = way.clone();
            next.cost += cost;
            next.names += usize::from(!is_account);
            if is_account {
                next.used |= ACCOUNT;
                next.typed.words.push(word.range.clone());
            }
            self.read(at + 1, next, best);
        }
        let mut take = |setting: &Option<Setting>, count: usize| {
            let Some(setting) = setting.as_ref().filter(|it| way.used & it.kind == 0) else {
                return;
            };
            let mut next = way.clone();
            next.cost += setting.cost;
            next.used |= setting.kind;
            if let Some(option) = &setting.option {
                next.typed.set.push(option.clone());
                next.typed.sets_effort |= setting.kind == LEVEL;
                let end = self.words[at + count - 1].range.end;
                next.typed.words.push(word.range.start..end);
            }
            self.read(at + count, next, best);
        };
        take(&self.pairs[at], 2);
        take(&self.settings[at], 1);
        if matches!(word.means, Some((Means::Nothing, _))) {
            let cost = way.cost + NOTHING;
            self.read(at + 1, Way { cost, ..way }, best);
        }
    }
}

/// What a word costs as part of a model's name or its account's, as the plain search counts it.
fn name(word: &Word, model: &Candidate, ready: &Ready, is_loose: bool) -> Option<(i32, bool)> {
    let lowered = &ready.names;
    if word.is_number() && lowered.has_version(&word.text) {
        return Some((1, false));
    }
    let letters = word.text.chars().count();
    if let Some((slot, cost)) = lowered.direct(&word.text) {
        let is_inside = cost == Lowered::INSIDE;
        // One or two letters are inside almost any name.
        if !is_inside || letters > 2 || is_loose || word.is_number() {
            let is_chance = is_inside || letters == 1;
            let could_set = word.means.is_some_and(|(means, _)| means != Means::Nothing);
            let chance = if is_chance && could_set { INSIDE_A_NAME } else { 0 };
            let is_account = slot == Lowered::PROVIDER
                && ready.siblings.iter().any(|it| !it.contains(&word.text));
            return Some((slot as i32 * 10 + cost + chance, is_account));
        }
    }
    if is_other_account(word, model, ready) {
        return Some((Lowered::PROVIDER as i32 * 10 + 4, true));
    }
    if word.is_number() {
        // "5.6" in a name that is written "opus-5-6".
        let dashed = word.text.replace('.', "-");
        return lowered.direct(&dashed).filter(|_| dashed.len() > 2).map(|_| (4, false));
    }
    if word.plain.len() > 2 && lowered.has_run_together(&word.plain) {
        return Some((3, false));
    }
    if !is_loose {
        return None;
    }
    let has_digit = word.plain.contains(|it: char| it.is_ascii_digit());
    let most = if letters < 7 { 1 } else { 2 };
    let misspelt = lowered
        .words()
        .filter(|known| letters >= 4 && !has_digit && known.len() >= 4)
        .filter(|known| known.len().abs_diff(word.text.len()) <= most)
        .map(|known| apart(&word.text, known))
        .min()
        .filter(|apart| *apart <= most);
    match misspelt {
        Some(apart) => Some((60 + 10 * apart as i32, false)),
        None => lowered.fuzzy(&word.text).map(|cost| (cost, false)),
    }
}

/// "personal" with accounts called "Claude" and "Work": the one that is not for work.
fn is_other_account(word: &Word, model: &Candidate, ready: &Ready) -> bool {
    let other = match word.text.as_str() {
        "personal" => "work",
        "work" => "personal",
        _ => return false,
    };
    let has = |wanted: &str| ready.siblings.iter().any(|it| it.contains(wanted));
    !model.fields.provider.to_lowercase().contains(other) && has(other) && !has(&word.text)
}

impl Ready<'_> {
    fn read(&self, word: &str, means: Option<(Means, i32)>) -> Option<Setting> {
        // A level goes by the name its agent gives it before the usual ones.
        if let Some(control) = self.groups.effort
            && let Some(level) = self.levels.iter().find(|it| it.names.iter().any(|it| it == word))
        {
            let value = OptionValue::Text(level.id.to_owned());
            let option = Some(ModelOption { id: options::id(control).to_owned(), value });
            return Some(Setting { kind: LEVEL, cost: SETTING, option });
        }
        let (means, doubt) = means?;
        let (kind, option, more) = match means {
            Means::Level(wanted) => {
                let nearest = self.nearest(wanted);
                let more = match nearest {
                    Some((_, 0)) => 0,
                    Some((_, apart)) => NOT_OFFERED + PER_LEVEL_APART * i32::from(apart),
                    None => 2 * NOT_OFFERED,
                };
                (LEVEL, nearest.map(|(option, _)| option), more)
            }
            Means::Fast(on) => {
                let option = self.speed(on);
                let more = if option.is_none() && on { NOT_OFFERED } else { 0 };
                (SPEED, option, more)
            }
            Means::Size(wanted) => (SIZE, Some(self.size(wanted)?), 0),
            Means::Nothing => return None,
        };
        Some(Setting { kind, cost: SETTING + doubt + more, option })
    }

    fn speed(&self, on: bool) -> Option<ModelOption> {
        if let Some(tiers) = self.groups.tiers {
            let of = |wanted| choices(tiers).find(|it| speed(it) == wanted);
            let fast = || of(Some(Speed::Fast)).or_else(|| of(Some(Speed::Ultrafast)));
            let tier = if on { fast() } else { of(None) }?;
            let value = OptionValue::Text(tier.id.clone());
            return Some(ModelOption { id: options::id(tiers).to_owned(), value });
        }
        let id = options::id(self.groups.fast?).to_owned();
        Some(ModelOption { id, value: OptionValue::Bool(on) })
    }

    fn size(&self, wanted: u64) -> Option<ModelOption> {
        let is_it =
            |it: &&SelectChoice| size(&it.id) == Some(wanted) || size(&it.label) == Some(wanted);
        self.options.iter().find_map(|control| {
            let value = OptionValue::Text(choices(control).find(is_it)?.id.clone());
            Some(ModelOption { id: options::id(control).to_owned(), value })
        })
    }
    /// The level closest to the one asked for, the lower of two, and how far off it is.
    fn nearest(&self, wanted: u8) -> Option<(ModelOption, u8)> {
        let control = self.groups.effort?;
        let id = options::id(control).to_owned();
        if let Control::Boolean { .. } = control {
            let apart = u8::from(wanted > 0);
            return Some((ModelOption { id, value: OptionValue::Bool(wanted > 0) }, apart));
        }
        let ranked = self.levels.iter().filter_map(|it| Some((it.rank?, it.id)));
        let (rank, level) = ranked.min_by_key(|(rank, _)| (rank.abs_diff(wanted), *rank))?;
        let value = OptionValue::Text(level.to_owned());
        Some((ModelOption { id, value }, rank.abs_diff(wanted)))
    }
}
