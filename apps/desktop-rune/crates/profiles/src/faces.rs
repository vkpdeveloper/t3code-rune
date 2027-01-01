//! What a profile looks like: one of Rune's icons, or two letters, in its color.

use rune::{Color, El, TextStyle, row, text};
use t3_core::App;
use t3_ui::{Icon, icon, lucide, palette_color};

use crate::saved::Profile;

/// Icons and the words that find them. A name with one of the words gets the icon by itself.
#[rustfmt::skip]
pub const FACES: &[(&str, &str)] = &[
    ("briefcase", "work job office"),
    ("building-2", "company agency business"),
    ("presentation", "meeting pitch slides"),
    ("calendar", "plan schedule date"),
    ("clipboard-list", "tasks todo list"),
    ("target", "goal focus"),
    ("rocket", "launch startup ship"),
    ("megaphone", "marketing ads news"),
    ("lightbulb", "ideas side projects"),
    ("flask-conical", "experiments lab tests research"),
    ("handshake", "clients customers partners deals"),
    ("users", "team people group"),
    ("user", "me personal private own"),
    ("heart", "health love charity"),
    ("baby", "kids family"),
    ("message-circle", "chat support talk"),
    ("mail", "email letters"),
    ("phone", "calls contact"),
    ("graduation-cap", "school study university learning course"),
    ("globe", "web sites world"),
    ("wallet", "money budget finance"),
    ("credit-card", "payments billing cards"),
    ("banknote", "cash salary income"),
    ("piggy-bank", "savings save"),
    ("receipt", "invoices taxes bills"),
    ("chart-line", "sales numbers growth stocks"),
    ("shopping-cart", "orders buy"),
    ("store", "shop retail"),
    ("landmark", "bank government law"),
    ("package", "products shipping delivery"),
    ("gamepad-2", "games gaming play"),
    ("dices", "board luck"),
    ("joystick", "arcade retro"),
    ("puzzle", "puzzles plugins"),
    ("trophy", "win contest jam hackathon"),
    ("swords", "battle fight rpg"),
    ("code", "coding dev programming"),
    ("terminal", "shell scripts dotfiles cli"),
    ("database", "data sql"),
    ("server", "servers backend hosting ops"),
    ("cloud", "infra deploy"),
    ("cpu", "hardware chips"),
    ("bug", "bugs fixes"),
    ("git-branch", "open source oss"),
    ("bot", "bots agents robots"),
    ("smartphone", "mobile apps phone"),
    ("house", "home family"),
    ("sofa", "living room"),
    ("coffee", "cafe break"),
    ("utensils", "food recipes cooking restaurant"),
    ("car", "cars drive"),
    ("plane", "travel trips holiday"),
    ("dumbbell", "sport gym fitness"),
    ("tree-pine", "nature outdoor garden"),
    ("paw-print", "pets animals dog cat"),
    ("wrench", "tools repair fix"),
    ("music", "songs audio"),
    ("camera", "photos pictures"),
    ("film", "video movies"),
    ("palette", "design art brand"),
    ("book", "books reading writing blog"),
    ("stethoscope", "doctor medical"),
];

/// The icon for a name: the first of its words that one knows.
pub fn guess(name: &str) -> Option<&'static str> {
    let name = name.to_lowercase();
    let words = name.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty());
    let same = |tag: &str, word: &str| {
        tag == word || tag.strip_suffix('s') == Some(word) || word.strip_suffix('s') == Some(tag)
    };
    words
        .filter_map(|word| {
            FACES.iter().find(|(_, tags)| tags.split(' ').any(|tag| same(tag, word)))
        })
        .map(|(icon, _)| *icon)
        .next()
}

/// The icons a search finds: by what they stand for first, then by name among all of Rune's.
pub fn found(typed: &str) -> Vec<&'static str> {
    let wanted = typed.trim().to_lowercase();
    if wanted.is_empty() {
        return FACES.iter().map(|(name, _)| *name).collect();
    }
    let dashed = wanted.split_whitespace().collect::<Vec<_>>().join("-");
    let tagged = FACES
        .iter()
        .filter(|(name, tags)| {
            name.contains(&dashed) || tags.split(' ').any(|tag| tag.starts_with(&wanted))
        })
        .map(|(name, _)| *name);
    let mut names: Vec<&str> = tagged.collect();
    for icon in t3_ui::lucide_icons() {
        if names.len() >= 96 {
            break;
        }
        if icon.name.contains(&dashed) && !names.contains(&icon.name) {
            names.push(icon.name);
        }
    }
    names
}

/// One or two letters or digits, as they are kept.
pub fn letters(typed: &str) -> Option<String> {
    let typed = typed.trim();
    let fits = (1..=2).contains(&typed.chars().count());
    (fits && typed.chars().all(char::is_alphanumeric)).then(|| typed.to_owned())
}

fn initials(name: &str) -> String {
    let mut words = name.split_whitespace();
    let Some(first) = words.next() else { return String::new() };
    let pair: String = match words.next() {
        Some(second) => first
            .chars()
            .take(1)
            .chain(second.chars().take(1))
            .flat_map(char::to_uppercase)
            .collect(),
        None => {
            let mut letters = first.chars();
            let first = letters.next().into_iter().flat_map(char::to_uppercase);
            first.chain(letters.next()).collect()
        }
    };
    pair
}

/// Darker on a light ground, where the palette's own would be too pale to see.
pub fn color(app: &App, name: &str) -> Color {
    let color = match name {
        "gray" => Some(app.colors.text_muted),
        _ if app.colors.is_dark() => palette_color(name),
        _ => t3_ui::palette().find(|(known, _)| *known == name).map(|(_, swatch)| swatch),
    };
    color.unwrap_or(app.colors.text_muted)
}

/// The mark of All projects.
pub fn every(size: f32, ink: Color) -> El {
    let glyph = lucide("folders").map(|glyph| rune::icon(glyph, size));
    glyph.unwrap_or_else(|| icon(Icon::Folder, size)).color(ink).a11y_hidden()
}

pub fn face(profile: &Profile, size: f32, ink: Color) -> El {
    if let Some(glyph) = profile.icon.as_deref().and_then(lucide) {
        return rune::icon(glyph, size).color(ink).a11y_hidden();
    }
    let letters = profile.letters.clone().unwrap_or_else(|| initials(&profile.name));
    if letters.is_empty() {
        return icon(Icon::CircleDashed, size).color(ink);
    }
    let style = TextStyle::new(size * 0.75, 700.0).lh(size);
    row().h(size).min_w(size).center().child(text(letters).font(style).color(ink).nowrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_offered_icon_can_be_drawn() {
        for (name, _) in FACES {
            assert!(lucide(name).is_some(), "{name}");
        }
    }

    #[test]
    fn a_name_finds_its_icon_and_a_search_finds_more() {
        assert_eq!(guess("My Games"), Some("gamepad-2"));
        assert_eq!(guess("Client work"), Some("handshake"));
        assert_eq!(guess("Zorp"), None);
        assert_eq!(found("money")[0], "wallet");
        assert!(found("anchor").contains(&"anchor"));
        assert!(found("zzzz").is_empty());
    }

    #[test]
    fn letters_are_short_and_initials_come_from_the_name() {
        assert_eq!(letters(" t3 ").as_deref(), Some("t3"));
        assert_eq!((letters("abc"), letters("-")), (None, None));
        assert_eq!(initials("side projects"), "SP");
        assert_eq!(initials("rune"), "Ru");
        assert_eq!(initials("  "), "");
    }
}
