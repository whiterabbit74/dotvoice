//! Место колонки: один источник для модели, погоды и часового пояса.
//!
//! Сохраняется со страницы в `state.json` (см. `Runtime::set_location`);
//! без него — координаты `[weather]` из `dotvoice.toml`.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Location {
    /// Для людей и модели: «Москва, Россия».
    pub name: String,
    pub latitude: f64,
    pub longitude: f64,
    /// IANA-пояс места, если известен.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
}

impl Location {
    /// Место из `[weather]` toml: названия нет, только координаты.
    pub fn from_coords(latitude: f64, longitude: f64) -> Self {
        Self {
            name: format!("{latitude:.4}, {longitude:.4}"),
            latitude,
            longitude,
            timezone: None,
        }
    }

    pub fn validate(&self) -> Result<()> {
        let n = self.name.trim().chars().count();
        if n == 0 || n > 120 {
            bail!(crate::tr!("name: 1–120 символов", "name: 1–120 characters"));
        }
        if !(-90.0..=90.0).contains(&self.latitude) || !self.latitude.is_finite() {
            bail!(crate::tr!(
                "latitude: от -90 до 90",
                "latitude: from -90 to 90"
            ));
        }
        if !(-180.0..=180.0).contains(&self.longitude) || !self.longitude.is_finite() {
            bail!(crate::tr!(
                "longitude: от -180 до 180",
                "longitude: from -180 to 180"
            ));
        }
        if let Some(tz) = &self.timezone {
            jiff::tz::TimeZone::get(tz).map_err(|e| anyhow::anyhow!("timezone {tz}: {e}"))?;
        }
        Ok(())
    }
}

/// Блок «Место» в системном промпте.
pub fn prompt_note(loc: &Location) -> String {
    crate::tr!(
        "Колонка стоит здесь: {} (широта {:.4}, долгота {:.4}). Погода, «рядом», \
         «у нас», местное время и другие местные вопросы — про это место, если \
         пользователь не назвал другое; город не переспрашивай. Погоду узнавай \
         инструментом get_weather (для другого города — его параметр place), \
         а не поиском в интернете.",
        "The speaker is here: {} (latitude {:.4}, longitude {:.4}). Weather, \"nearby\", \
         \"around here\", local time and other local questions are about this place unless \
         the user names another one; do not ask for the city again. Get the weather with \
         the get_weather tool (for another city, its place parameter), \
         not with a web search.",
        loc.name.trim(),
        loc.latitude,
        loc.longitude,
    )
}

/// Название «город, регион, страна» из записи Open-Meteo Geocoding.
fn label(r: &Value) -> Option<String> {
    let name = r.get("name")?.as_str()?.trim();
    if name.is_empty() {
        return None;
    }
    let mut parts = vec![name.to_string()];
    for k in ["admin1", "country"] {
        if let Some(s) = r.get(k).and_then(|v| v.as_str()).map(str::trim)
            && !s.is_empty()
            && !parts.iter().any(|p| p == s)
        {
            parts.push(s.to_string());
        }
    }
    Some(parts.join(", "))
}

/// Варианты из ответа Open-Meteo Geocoding.
pub fn parse_search(v: &Value) -> Vec<Location> {
    let Some(arr) = v.get("results").and_then(|r| r.as_array()) else {
        return vec![];
    };
    arr.iter()
        .filter_map(|r| {
            let loc = Location {
                name: label(r)?,
                latitude: r.get("latitude")?.as_f64()?,
                longitude: r.get("longitude")?.as_f64()?,
                timezone: r
                    .get("timezone")
                    .and_then(|t| t.as_str())
                    .filter(|t| jiff::tz::TimeZone::get(t).is_ok())
                    .map(String::from),
            };
            loc.validate().ok().map(|_| loc)
        })
        .collect()
}

/// Найти город по названию (Open-Meteo Geocoding, без ключа).
pub async fn search(url: &str, query: &str, lang: &str, count: u8) -> Result<Vec<Location>> {
    let q = query.trim();
    if q.chars().count() < 2 {
        return Ok(vec![]);
    }
    let v: Value = reqwest::Client::new()
        .get(url)
        .timeout(Duration::from_secs(8))
        .query(&[
            ("name", q.to_string()),
            ("count", count.clamp(1, 20).to_string()),
            ("language", lang.to_string()),
            ("format", "json".into()),
        ])
        .send()
        .await
        .context(crate::trs!("поиск города", "city search"))?
        .error_for_status()
        .context(crate::trs!("поиск города", "city search"))?
        .json()
        .await
        .context(crate::trs!(
            "поиск города: не JSON",
            "city search: not JSON"
        ))?;
    Ok(parse_search(&v))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_geocoding() {
        let v = json!({"results": [
            {"name": "Москва", "latitude": 55.75222, "longitude": 37.61556,
             "timezone": "Europe/Moscow", "admin1": "Москва", "country": "Россия"},
            {"name": "Портленд", "latitude": 45.52, "longitude": -122.68,
             "timezone": "America/Los_Angeles", "admin1": "Орегон", "country": "США"},
            {"name": "Битый", "latitude": 200.0, "longitude": 0.0},
            {"name": "Без пояса", "latitude": 1.0, "longitude": 2.0, "timezone": "Nope/Zone"}
        ]});
        let r = parse_search(&v);
        assert_eq!(r.len(), 3);
        assert_eq!(r[0].name, "Москва, Россия");
        assert_eq!(r[0].timezone.as_deref(), Some("Europe/Moscow"));
        assert_eq!(r[1].name, "Портленд, Орегон, США");
        assert_eq!(r[2].timezone, None);
        assert!(parse_search(&json!({})).is_empty());
    }

    #[test]
    fn validates() {
        let mut l = Location::from_coords(55.75, 37.62);
        assert!(l.validate().is_ok());
        l.timezone = Some("Europe/Moscow".into());
        assert!(l.validate().is_ok());
        l.timezone = Some("Mars/Base".into());
        assert!(l.validate().is_err());
        l.timezone = None;
        l.longitude = 181.0;
        assert!(l.validate().is_err());
        l.longitude = f64::NAN;
        assert!(l.validate().is_err());
        l.longitude = 0.0;
        l.name = " ".into();
        assert!(l.validate().is_err());
    }

    #[test]
    fn prompt_names_place_and_tool() {
        let l = Location {
            name: "Москва, Россия".into(),
            latitude: 55.75222,
            longitude: 37.61556,
            timezone: Some("Europe/Moscow".into()),
        };
        let n = prompt_note(&l);
        assert!(n.contains("Москва, Россия") && n.contains("55.7522"), "{n}");
        assert!(n.contains("get_weather"), "{n}");
    }
}
