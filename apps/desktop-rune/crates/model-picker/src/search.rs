//! Finds models by any of their names, forgiving about gaps in what was typed.

/// The texts a model can be found by, the most telling first.
pub struct Fields<'a> {
    pub name: &'a str,
    pub short_name: &'a str,
    pub service: &'a str,
    pub driver: &'a str,
    pub provider: &'a str,
    pub slug: &'a str,
    pub is_favorite: bool,
}

impl Fields<'_> {
    pub fn lowered(&self) -> Lowered {
        let lower = |text: &str| text.to_lowercase();
        let (name, short, slug) = (lower(self.name), lower(self.short_name), lower(self.slug));
        let (service, driver, provider) =
            (lower(self.service), lower(self.driver), lower(self.provider));
        let together = [&provider, &service, &name].map(String::as_str).join(" ");
        let run_together = name.chars().filter(|it| it.is_alphanumeric()).collect();
        let slots = [name, short, service, driver, provider, together, slug];
        Lowered { slots, run_together, is_favorite: self.is_favorite }
    }
}

/// [`Fields`] ready to compare, so a search of several words prepares each model once.
pub struct Lowered {
    slots: [String; 7],
    /// The name without spaces, dots and dashes.
    run_together: String,
    is_favorite: bool,
}

impl Lowered {
    /// The place of the account's name in `slots`.
    pub const PROVIDER: usize = 4;
    /// What [`direct`] gives letters in the middle of a word.
    pub const INSIDE: i32 = 6;

    pub fn is_exactly(&self, query: &str) -> bool {
        let query = query.trim().to_lowercase();
        let [name, short, .., slug] = &self.slots;
        [name, short, slug].into_iter().any(|it| *it == query)
    }

    /// The first text that has the word as it is, and how well.
    pub fn direct(&self, word: &str) -> Option<(usize, i32)> {
        self.slots.iter().enumerate().find_map(|(slot, it)| Some((slot, direct(word, it)?)))
    }

    pub fn fuzzy(&self, word: &str) -> Option<i32> {
        let loose = self.slots.iter().enumerate();
        loose.filter_map(|(slot, it)| Some(100 + slot as i32 * 10 + fuzzy(word, it)?)).min()
    }

    /// The words of the model's and the account's name.
    pub fn words(&self) -> impl Iterator<Item = &str> {
        let split = |it: char| !it.is_alphanumeric() && it != '.';
        let texts = [&self.slots[0], &self.slots[Self::PROVIDER]];
        texts.into_iter().flat_map(move |it| it.split(split)).filter(|it| !it.is_empty())
    }

    /// Whether the name has this version number, with or without its dots: "56" is 5.6.
    pub fn has_version(&self, number: &str) -> bool {
        self.words().map(|it| it.strip_prefix('v').unwrap_or(it)).any(|known| {
            let is_number = known.chars().all(|it| it.is_ascii_digit() || it == '.');
            is_number
                && (known == number || known.chars().filter(|it| *it != '.').eq(number.chars()))
        })
    }

    /// Whether the name has these letters and digits once its gaps are closed: "opus56".
    pub fn has_run_together(&self, word: &str) -> bool {
        let starts_number = word.starts_with(|it: char| it.is_ascii_digit());
        self.run_together.match_indices(word).any(|(at, _)| {
            !starts_number || !self.run_together[..at].ends_with(|it: char| it.is_ascii_digit())
        })
    }
}

/// How well a model answers the query; lower is better, none is no answer.
pub fn score(query: &str, model: &Lowered) -> Option<i32> {
    let favorite = if model.is_favorite { 24 } else { 0 };
    if model.is_exactly(query) {
        return Some(-1000 - favorite);
    }
    let mut total = 0;
    for token in query.to_lowercase().split_whitespace() {
        let direct = model.direct(token).map(|(slot, cost)| slot as i32 * 10 + cost);
        total += direct.or_else(|| model.fuzzy(token))?;
    }
    Some(total - favorite)
}

fn direct(token: &str, field: &str) -> Option<i32> {
    if field == token {
        return Some(0);
    }
    if field.starts_with(token) {
        return Some(2);
    }
    let starts_word = |(at, _): (usize, &str)| field[..at].ends_with([' ', '-', '_', '/']);
    if field.match_indices(token).any(starts_word) {
        return Some(4);
    }
    field.contains(token).then_some(Lowered::INSIDE)
}

/// All letters in order, cheaper the closer together they stand.
fn fuzzy(token: &str, field: &str) -> Option<i32> {
    if token.chars().count() < 3 {
        return None;
    }
    let mut letters = field.chars().enumerate();
    let mut last: Option<usize> = None;
    let (mut first, mut gaps) = (0, 0);
    for wanted in token.chars() {
        let (at, _) = letters.find(|(_, letter)| *letter == wanted)?;
        match last {
            None => first = at,
            Some(last) => gaps += at - last - 1,
        }
        last = Some(at);
    }
    Some((gaps * 3 + last? + 1 - first) as i32)
}
