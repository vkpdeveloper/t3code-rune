//! Profiles as they are kept on this computer. What cannot be read, from a broken or a newer file,
//! is left out of the sidebar and written back as it was.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use t3_store::Id;

pub const COLORS: [&str; 8] = ["blue", "purple", "pink", "red", "orange", "green", "teal", "gray"];

fn first_color() -> String {
    COLORS[0].into()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    pub id: Id,
    #[serde(default)]
    pub name: String,
    /// One of Rune's icons, by name. Letters stand in for it when None.
    #[serde(default)]
    pub icon: Option<String>,
    /// Up to two, or None for the first letters of the name.
    #[serde(default)]
    pub letters: Option<String>,
    #[serde(default = "first_color")]
    pub color: String,
    /// Checkouts, by [`t3_sidebar_chrome::Member::key`], which stays the same however projects
    /// are grouped.
    #[serde(default)]
    pub projects: Vec<String>,
    /// What a newer version keeps here.
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

#[derive(Default)]
pub struct Saved {
    pub list: Vec<Profile>,
    /// The one the sidebar was on. None is All projects.
    pub current: Option<Id>,
    pub unread: Vec<Value>,
}

impl Saved {
    pub fn read(value: Option<Value>) -> Self {
        let Some(Value::Object(mut value)) = value else { return Self::default() };
        let mut saved = Self::default();
        let Some(Value::Array(list)) = value.remove("list") else { return saved };
        for entry in list {
            match serde_json::from_value::<Profile>(entry.clone()) {
                Ok(profile) if saved.list.iter().all(|known| known.id != profile.id) => {
                    saved.list.push(profile);
                }
                Ok(_) => {}
                Err(_) => saved.unread.push(entry),
            }
        }
        let current = value.get("current").and_then(Value::as_str);
        let current = saved.list.iter().find(|profile| Some(&*profile.id) == current);
        saved.current = current.map(|profile| profile.id.clone());
        saved
    }

    pub fn write(list: &[&Profile], current: Option<&Id>, unread: &[Value]) -> Value {
        let list = list.iter().filter_map(|profile| serde_json::to_value(profile).ok());
        let list: Vec<Value> = list.chain(unread.iter().cloned()).collect();
        json!({ "list": list, "current": current })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_broken_or_newer_file_keeps_what_can_be_read_and_loses_nothing() {
        let broken = json!({ "id": 7, "name": "No id" });
        let value = json!({
            "current": "gone",
            "list": [{ "id": "work" }, broken, { "id": "side", "name": "Side", "sound": "ping" }],
        });
        let saved = Saved::read(Some(value));
        let ids: Vec<&str> = saved.list.iter().map(|profile| &*profile.id).collect();
        assert_eq!((ids, saved.current.clone()), (vec!["work", "side"], None));
        assert_eq!(saved.list[0].color, "blue");

        let list: Vec<&Profile> = saved.list.iter().collect();
        let written = Saved::write(&list, Some(&"side".into()), &saved.unread);
        assert_eq!(written["list"][1]["sound"], "ping");
        assert_eq!(written["list"][2], broken);
        assert_eq!(Saved::read(Some(written)).current.as_deref(), Some("side"));

        for broken in [json!("text"), json!({ "list": 3 }), json!([1]), Value::Null] {
            assert!(Saved::read(Some(broken)).list.is_empty());
        }
    }
}
