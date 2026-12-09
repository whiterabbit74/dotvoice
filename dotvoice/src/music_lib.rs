//! История прослушанной музыки (Spotify) и избранные радиостанции.
//! Хранится в state_dir: `music-history.json`, `radio-favorites.json`.

use crate::state::StateDir;
use serde::{Deserialize, Serialize};
use std::sync::Mutex;

pub const HISTORY_FILE: &str = "music-history.json";
pub const FAVS_FILE: &str = "radio-favorites.json";
/// Сколько последних треков помнить.
pub const HISTORY_MAX: usize = 100;
/// Сколько станций можно отметить.
pub const FAVS_MAX: usize = 64;

/// Трек, альбом, исполнитель или плейлист Spotify.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Item {
    pub uri: String,
    /// track | album | artist | playlist
    pub kind: String,
    pub title: String,
    #[serde(default)]
    pub subtitle: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistEntry {
    #[serde(flatten)]
    pub item: Item,
    /// Unix-время последнего запуска, с.
    pub at: i64,
    /// web | voice
    #[serde(default)]
    pub source: String,
    #[serde(default = "one")]
    pub plays: u32,
}

fn one() -> u32 {
    1
}

pub struct MusicLib {
    state: StateDir,
    history: Mutex<Vec<HistEntry>>,
    favs: Mutex<Vec<String>>,
}

impl MusicLib {
    pub fn new(state: StateDir) -> Self {
        let history: Vec<HistEntry> = state.load(HISTORY_FILE);
        let favs: Vec<String> = state.load(FAVS_FILE);
        Self {
            state,
            history: Mutex::new(history),
            favs: Mutex::new(favs),
        }
    }

    /// Записать запуск: тот же uri поднимается наверх, счётчик растёт.
    pub fn record(&self, item: Item, source: &str, at: i64) {
        if item.uri.is_empty() {
            return;
        }
        let mut h = self.history.lock().unwrap();
        let plays = match h.iter().position(|e| e.item.uri == item.uri) {
            Some(i) => h.remove(i).plays.saturating_add(1),
            None => 1,
        };
        h.insert(
            0,
            HistEntry {
                item,
                at,
                source: source.into(),
                plays,
            },
        );
        h.truncate(HISTORY_MAX);
        self.state.save(HISTORY_FILE, &*h);
    }

    pub fn history(&self) -> Vec<HistEntry> {
        self.history.lock().unwrap().clone()
    }

    /// Удалить одну запись (uri) или всё (None). Возвращает, сколько удалено.
    pub fn forget(&self, uri: Option<&str>) -> usize {
        let mut h = self.history.lock().unwrap();
        let before = h.len();
        match uri {
            Some(u) => h.retain(|e| e.item.uri != u),
            None => h.clear(),
        }
        let n = before - h.len();
        if n > 0 {
            self.state.save(HISTORY_FILE, &*h);
        }
        n
    }

    pub fn favorites(&self) -> Vec<String> {
        self.favs.lock().unwrap().clone()
    }

    pub fn is_favorite(&self, name: &str) -> bool {
        self.favs.lock().unwrap().iter().any(|n| n == name)
    }

    /// Отметить станцию или снять отметку. false — не изменилось (или лимит).
    pub fn set_favorite(&self, name: &str, on: bool) -> bool {
        let name = name.trim();
        if name.is_empty() {
            return false;
        }
        let mut f = self.favs.lock().unwrap();
        let has = f.iter().position(|n| n == name);
        let changed = match (on, has) {
            (true, None) if f.len() < FAVS_MAX => {
                f.push(name.to_string());
                true
            }
            (false, Some(i)) => {
                f.remove(i);
                true
            }
            _ => false,
        };
        if changed {
            self.state.save(FAVS_FILE, &*f);
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(uri: &str) -> Item {
        Item {
            uri: uri.into(),
            kind: "track".into(),
            title: uri.into(),
            ..Default::default()
        }
    }

    #[test]
    fn history_dedupes_and_caps() {
        let l = MusicLib::new(StateDir::memory());
        l.record(item("a"), "web", 1);
        l.record(item("b"), "voice", 2);
        l.record(item("a"), "web", 3);
        let h = l.history();
        assert_eq!(h.len(), 2);
        assert_eq!(h[0].item.uri, "a");
        assert_eq!(h[0].plays, 2);
        assert_eq!(h[0].at, 3);
        for i in 0..150 {
            l.record(item(&format!("x{i}")), "web", i);
        }
        assert_eq!(l.history().len(), HISTORY_MAX);
        assert_eq!(l.forget(Some("x149")), 1);
        assert_eq!(l.forget(None), HISTORY_MAX - 1);
    }

    #[test]
    fn favorites_toggle() {
        let l = MusicLib::new(StateDir::memory());
        assert!(l.set_favorite("Маяк", true));
        assert!(!l.set_favorite("Маяк", true));
        assert!(l.is_favorite("Маяк"));
        assert!(l.set_favorite("Рекорд", true));
        assert_eq!(l.favorites(), vec!["Маяк", "Рекорд"]);
        assert!(l.set_favorite("Маяк", false));
        assert!(!l.is_favorite("Маяк"));
    }

    #[test]
    fn history_roundtrip_on_disk() {
        let d = std::env::temp_dir().join(format!("dv-music-{}", std::process::id()));
        let st = StateDir::new(&d).unwrap();
        MusicLib::new(st.clone()).record(item("spotify:track:1"), "web", 5);
        let l = MusicLib::new(st);
        assert_eq!(l.history()[0].item.uri, "spotify:track:1");
        let _ = std::fs::remove_dir_all(d);
    }
}
