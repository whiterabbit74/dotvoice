//! Погода Open-Meteo: без ключа и регистрации. Место — `Runtime::location()`.

use crate::config::WeatherSection;
use crate::location::Location;
use anyhow::{Context, Result};
use serde_json::Value;
use std::time::Duration;

/// Короткое описание кода погоды WMO.
pub fn wmo(code: i64, en: bool) -> &'static str {
    match (code, en) {
        (0, false) => "ясно",
        (1 | 2, false) => "переменная облачность",
        (3, false) => "пасмурно",
        (45 | 48, false) => "туман",
        (51..=57, false) => "морось",
        (61..=67 | 80..=82, false) => "дождь",
        (71..=77 | 85 | 86, false) => "снег",
        (95..=99, false) => "гроза",
        (0, true) => "clear",
        (1 | 2, true) => "partly cloudy",
        (3, true) => "overcast",
        (45 | 48, true) => "fog",
        (51..=57, true) => "drizzle",
        (61..=67 | 80..=82, true) => "rain",
        (71..=77 | 85 | 86, true) => "snow",
        (95..=99, true) => "thunderstorm",
        (_, false) => "без данных",
        (_, true) => "unknown",
    }
}

/// Фраза о погоде из ответа Open-Meteo.
pub fn describe(v: &Value, en: bool) -> Option<String> {
    let t = v.pointer("/current/temperature_2m")?.as_f64()?;
    let code = v
        .pointer("/current/weather_code")
        .and_then(|c| c.as_i64())
        .unwrap_or(-1);
    let max = v
        .pointer("/daily/temperature_2m_max/0")
        .and_then(|x| x.as_f64());
    let min = v
        .pointer("/daily/temperature_2m_min/0")
        .and_then(|x| x.as_f64());
    let rain = v
        .pointer("/daily/precipitation_probability_max/0")
        .and_then(|x| x.as_f64());
    let mut s = if en {
        format!("Now {}°, {}.", deg(t), wmo(code, true))
    } else {
        format!("Сейчас {}°, {}.", deg(t), wmo(code, false))
    };
    if let (Some(a), Some(b)) = (min, max) {
        s += &if en {
            format!(" Today from {} to {}°.", deg(a), deg(b))
        } else {
            format!(" Днём от {} до {}°.", deg(a), deg(b))
        };
    }
    if let Some(p) = rain.filter(|p| *p >= 30.0) {
        s += &if en {
            format!(" Chance of rain {p:.0}%.")
        } else {
            format!(" Вероятность осадков {p:.0}%.")
        };
    }
    Some(s)
}

/// Прогноз по дням: «Завтра: от 3 до 8°, дождь, осадки 70%.»
pub fn describe_days(v: &Value, en: bool, from: usize) -> Vec<String> {
    let arr = |k: &str| {
        v.pointer(&format!("/daily/{k}"))
            .and_then(|a| a.as_array())
            .cloned()
            .unwrap_or_default()
    };
    let (time, max, min, code, rain) = (
        arr("time"),
        arr("temperature_2m_max"),
        arr("temperature_2m_min"),
        arr("weather_code"),
        arr("precipitation_probability_max"),
    );
    let mut out = vec![];
    for (i, t) in time.iter().enumerate().skip(from) {
        let (Some(a), Some(b)) = (
            min.get(i).and_then(|x| x.as_f64()),
            max.get(i).and_then(|x| x.as_f64()),
        ) else {
            continue;
        };
        let day = match i {
            0 if en => "Today".to_string(),
            0 => "Сегодня".to_string(),
            1 if en => "Tomorrow".to_string(),
            1 => "Завтра".to_string(),
            _ => {
                let d = t
                    .as_str()
                    .and_then(|t| t.parse::<jiff::civil::Date>().ok());
                match d {
                    Some(d) => weekday(d, en),
                    None => continue,
                }
            }
        };
        let c = code.get(i).and_then(|x| x.as_i64()).unwrap_or(-1);
        let mut s = if en {
            format!("{day}: {} to {}°, {}", deg(a), deg(b), wmo(c, true))
        } else {
            format!("{day}: от {} до {}°, {}", deg(a), deg(b), wmo(c, false))
        };
        if let Some(p) = rain.get(i).and_then(|x| x.as_f64()).filter(|p| *p >= 30.0) {
            s += &if en {
                format!(", rain {p:.0}%")
            } else {
                format!(", осадки {p:.0}%")
            };
        }
        s.push('.');
        out.push(s);
    }
    out
}

/// Градусы целым числом без «-0» (−0,3° озвучивалось как «минус ноль»).
fn deg(x: f64) -> i64 {
    let r = x.round() as i64;
    if r == 0 { 0 } else { r }
}

fn weekday(d: jiff::civil::Date, en: bool) -> String {
    use jiff::civil::Weekday::*;
    let (ru, e) = match d.weekday() {
        Monday => ("понедельник", "Monday"),
        Tuesday => ("вторник", "Tuesday"),
        Wednesday => ("среда", "Wednesday"),
        Thursday => ("четверг", "Thursday"),
        Friday => ("пятница", "Friday"),
        Saturday => ("суббота", "Saturday"),
        Sunday => ("воскресенье", "Sunday"),
    };
    if en {
        format!("{e} {}", d.day())
    } else {
        let mut c = ru.chars();
        let first: String = c.next().map(|f| f.to_uppercase().collect()).unwrap_or_default();
        format!("{first}{}, {}", c.as_str(), d.day())
    }
}

async fn fetch(url: &str, lat: f64, lon: f64, days: u8) -> Result<Value> {
    reqwest::Client::new()
        .get(url)
        .timeout(Duration::from_secs(10))
        .query(&[
            ("latitude", lat.to_string()),
            ("longitude", lon.to_string()),
            ("current", "temperature_2m,weather_code".into()),
            (
                "daily",
                "weather_code,temperature_2m_max,temperature_2m_min,precipitation_probability_max"
                    .into(),
            ),
            ("timezone", "auto".into()),
            ("forecast_days", days.clamp(1, 7).to_string()),
        ])
        .send()
        .await
        .context(crate::trs!("погода", "weather"))?
        .error_for_status()
        .context(crate::trs!("погода", "weather"))?
        .json()
        .await
        .context(crate::trs!("погода: не JSON", "weather: not JSON"))
}

/// Погода сейчас и на сегодня; при `days` > 1 — ещё прогноз на следующие дни.
/// `place` — название места, если это не место колонки.
pub async fn report(
    cfg: &WeatherSection,
    loc: &Location,
    days: u8,
    place: Option<&str>,
    en: bool,
) -> Result<String> {
    let v = fetch(&cfg.url, loc.latitude, loc.longitude, days).await?;
    let mut s = describe(&v, en).context(crate::trs!("погода: нет данных", "weather: no data"))?;
    if days > 1 {
        for d in describe_days(&v, en, 1) {
            s.push(' ');
            s += &d;
        }
    }
    Ok(match place {
        Some(p) => format!("{p}. {s}"),
        None => s,
    })
}

/// Погода в месте колонки (локальная команда и сценарии).
pub async fn now(cfg: &WeatherSection, loc: Option<&Location>, en: bool) -> Result<String> {
    let Some(loc) = loc else {
        anyhow::bail!(crate::tr!(
            "место колонки не задано",
            "the speaker location is not set"
        ));
    };
    report(cfg, loc, 1, None, en).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_minus_zero_degrees() {
        let v = serde_json::json!({"current": {"temperature_2m": -0.3, "weather_code": 3},
            "daily": {"temperature_2m_min": [-0.4], "temperature_2m_max": [2.6]}});
        let s = describe(&v, false).unwrap();
        assert_eq!(s, "Сейчас 0°, пасмурно. Днём от 0 до 3°.");
    }
    use serde_json::json;

    #[test]
    fn phrase() {
        let v = json!({"current": {"temperature_2m": 12.4, "weather_code": 61},
            "daily": {"temperature_2m_max": [15.2], "temperature_2m_min": [8.0],
            "precipitation_probability_max": [70]}});
        assert_eq!(
            describe(&v, false).unwrap(),
            "Сейчас 12°, дождь. Днём от 8 до 15°. Вероятность осадков 70%."
        );
        assert!(describe(&v, true).unwrap().starts_with("Now 12°, rain."));
    }

    #[test]
    fn forecast_days() {
        let v = json!({"daily": {
            "time": ["2026-12-08", "2026-12-09", "2026-12-10"],
            "temperature_2m_max": [5.0, 8.4, -1.0], "temperature_2m_min": [1.0, 3.2, -6.0],
            "weather_code": [3, 61, 71], "precipitation_probability_max": [10, 70, 20]}});
        assert_eq!(
            describe_days(&v, false, 1),
            vec![
                "Завтра: от 3 до 8°, дождь, осадки 70%.",
                "Четверг, 10: от -6 до -1°, снег."
            ]
        );
        assert_eq!(describe_days(&v, true, 2), vec!["Thursday 10: -6 to -1°, snow."]);
    }
}
