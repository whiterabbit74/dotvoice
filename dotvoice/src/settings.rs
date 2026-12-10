//! Настройки со страницы поверх `dotvoice.toml`.
//!
//! Страница меняет только поля из белого списка [`FIELDS`]. Изменения лежат в
//! `state_dir/settings.json` (`{"pipeline.silence_ms": 600, ...}`) и
//! накладываются на toml при запуске: правится дерево toml, затем конфиг
//! разбирается заново со всеми проверками. Не разобрался — колонка
//! запускается на чистом toml и пишет предупреждение.
//!
//! Применение — перезапуск dotvoice (сторож поднимает его за пару секунд):
//! конфиг везде держится как `Arc<Config>`.

use crate::config::Config;
use anyhow::{Result, bail};
use serde_json::{Map, Value, json};
use std::path::Path;
use std::sync::OnceLock;

pub const FILE: &str = "settings.json";

#[derive(Debug, Clone, Copy)]
pub enum Kind {
    Bool,
    Int { min: i64, max: i64 },
    Float { min: f64, max: f64 },
    /// Строка до `max` символов.
    Text { max: usize },
    /// ЧЧ:ММ.
    Time,
}

pub struct Field {
    /// Путь в toml: "pipeline.silence_ms".
    pub key: &'static str,
    pub kind: Kind,
    /// Значение из конфига (для «как в dotvoice.toml»).
    pub get: fn(&Config) -> Value,
}

macro_rules! f {
    ($key:literal, $kind:expr, |$c:ident| $get:expr) => {
        Field {
            key: $key,
            kind: $kind,
            get: |$c: &Config| json!($get),
        }
    };
}

pub const FIELDS: &[Field] = &[
    // Разговор
    f!("assistant.follow_up_s", Kind::Int { min: 0, max: 60 }, |c| c.assistant.follow_up_s),
    f!("assistant.follow_up_question_s", Kind::Int { min: 0, max: 60 }, |c| c.assistant.follow_up_question_s),
    f!("assistant.local_commands", Kind::Bool, |c| c.assistant.local_commands),
    f!("pipeline.barge_in", Kind::Bool, |c| c.pipeline.barge_in),
    f!("pipeline.silence_ms", Kind::Int { min: 300, max: 2500 }, |c| c.pipeline.silence_ms),
    f!("pipeline.vad_rms", Kind::Float { min: 0.003, max: 0.3 }, |c| c.pipeline.vad_rms),
    f!("pipeline.max_utterance_s", Kind::Int { min: 5, max: 60 }, |c| c.pipeline.max_utterance_s),
    // Распознавание
    f!("pipeline.stt.prompt", Kind::Text { max: 1000 }, |c| c.pipeline.stt.prompt),
    f!("pipeline.llm.asr_note", Kind::Bool, |c| c.pipeline.llm.asr_note),
    // Модель
    f!("pipeline.llm.system_prompt", Kind::Text { max: 6000 }, |c| c.pipeline.llm.system_prompt),
    f!("pipeline.llm.history_messages", Kind::Int { min: 0, max: 60 }, |c| c.pipeline.llm.history_messages),
    // Ночной режим
    f!("night.enabled", Kind::Bool, |c| c.night.enabled),
    f!("night.start", Kind::Time, |c| c.night.start),
    f!("night.end", Kind::Time, |c| c.night.end),
    f!("night.volume", Kind::Int { min: 0, max: 10 }, |c| c.night.volume),
    f!("night.day_volume", Kind::Int { min: 0, max: 10 }, |c| c.night.day_volume),
    f!("night.alarm_volume", Kind::Int { min: 0, max: 10 }, |c| c.night.alarm_volume),
    f!("night.follow_up_s", Kind::Int { min: 0, max: 60 }, |c| c.night.follow_up_s),
    f!("night.ignore_wake", Kind::Bool, |c| c.night.ignore_wake),
    f!("night.quiet_notify", Kind::Bool, |c| c.night.quiet_notify),
    // Траты
    f!("budget.enabled", Kind::Bool, |c| c.budget.enabled),
    f!("budget.daily_usd", Kind::Float { min: 0.0, max: 1000.0 }, |c| c.budget.daily_usd),
    f!("budget.monthly_usd", Kind::Float { min: 0.0, max: 10000.0 }, |c| c.budget.monthly_usd),
];

pub fn field(key: &str) -> Option<&'static Field> {
    FIELDS.iter().find(|f| f.key == key)
}

/// Проверить и привести значение к типу поля.
pub fn check(f: &Field, v: &Value) -> Result<Value> {
    let k = f.key;
    Ok(match f.kind {
        Kind::Bool => json!(
            v.as_bool()
                .ok_or_else(|| anyhow::anyhow!(crate::tr!("{k}: да или нет", "{k}: yes or no")))?
        ),
        Kind::Int { min, max } => {
            let n = v.as_f64().filter(|n| n.fract() == 0.0).ok_or_else(|| {
                anyhow::anyhow!(crate::tr!(
                    "{k}: нужно целое число",
                    "{k}: needs a whole number"
                ))
            })? as i64;
            if !(min..=max).contains(&n) {
                bail!(crate::tr!(
                    "{k}: от {min} до {max}",
                    "{k}: from {min} to {max}"
                ));
            }
            json!(n)
        }
        Kind::Float { min, max } => {
            let n = v.as_f64().ok_or_else(|| {
                anyhow::anyhow!(crate::tr!("{k}: нужно число", "{k}: needs a number"))
            })?;
            if !(min..=max).contains(&n) {
                bail!(crate::tr!(
                    "{k}: от {min} до {max}",
                    "{k}: from {min} to {max}"
                ));
            }
            json!(n)
        }
        Kind::Text { max } => {
            let s = v.as_str().ok_or_else(|| {
                anyhow::anyhow!(crate::tr!("{k}: нужен текст", "{k}: needs text"))
            })?;
            if s.chars().count() > max {
                bail!(crate::tr!(
                    "{k}: длиннее {max} символов",
                    "{k}: longer than {max} characters"
                ));
            }
            json!(s)
        }
        Kind::Time => {
            let s = v.as_str().unwrap_or("");
            let ok = s.len() == 5
                && s.as_bytes()[2] == b':'
                && s[..2].parse::<u8>().is_ok_and(|h| h < 24)
                && s[3..].parse::<u8>().is_ok_and(|m| m < 60);
            if !ok {
                bail!(crate::tr!("{k}: время ЧЧ:ММ", "{k}: time HH:MM"));
            }
            json!(s)
        }
    })
}

/// Изменения со страницы: только известные поля с верными значениями.
pub fn read(state_dir: &Path) -> Map<String, Value> {
    let Ok(s) = std::fs::read_to_string(state_dir.join(FILE)) else {
        return Map::new();
    };
    let Ok(Value::Object(m)) = serde_json::from_str::<Value>(&s) else {
        tracing::warn!(
            "{}",
            crate::tr!(
                "{FILE}: не JSON-объект, пропускаю",
                "{FILE}: not a JSON object, skipping"
            )
        );
        return Map::new();
    };
    m.into_iter()
        .filter_map(|(k, v)| {
            let f = field(&k)?;
            check(f, &v).ok().map(|v| (k, v))
        })
        .collect()
}

pub fn write(state_dir: &Path, m: &Map<String, Value>) -> Result<()> {
    let p = state_dir.join(FILE);
    let tmp = state_dir.join(crate::state::tmp_name(FILE));
    std::fs::write(&tmp, serde_json::to_vec_pretty(m)?)?;
    std::fs::rename(&tmp, &p)?;
    Ok(())
}

fn to_toml(v: &Value) -> Option<toml::Value> {
    Some(match v {
        Value::Bool(b) => toml::Value::Boolean(*b),
        Value::Number(n) if n.is_i64() => toml::Value::Integer(n.as_i64()?),
        Value::Number(n) => toml::Value::Float(n.as_f64()?),
        Value::String(s) => toml::Value::String(s.clone()),
        _ => return None,
    })
}

/// Наложить изменения на текст toml.
pub fn patch(text: &str, m: &Map<String, Value>) -> Result<String> {
    let mut root: toml::Table = toml::from_str(text)?;
    for (k, v) in m {
        let Some(val) = to_toml(v) else { continue };
        let parts: Vec<&str> = k.split('.').collect();
        let (last, path) = parts.split_last().expect("непустой ключ");
        let mut t = &mut root;
        for p in path {
            t = t
                .entry(p.to_string())
                .or_insert_with(|| toml::Value::Table(Default::default()))
                .as_table_mut()
                .ok_or_else(|| {
                    anyhow::anyhow!(crate::tr!("{k}: {p} не таблица", "{k}: {p} is not a table"))
                })?;
        }
        t.insert(last.to_string(), val);
    }
    Ok(toml::to_string(&root)?)
}

/// Что было в toml до наложения: для «сбросить» и подписи «как в файле».
static BASE: OnceLock<Map<String, Value>> = OnceLock::new();
/// Текст dotvoice.toml, с которым запущены: проверка изменений до записи.
static TOML: OnceLock<String> = OnceLock::new();

pub fn toml_text() -> Option<&'static str> {
    TOML.get().map(|s| s.as_str())
}

/// Равенство с допуском для чисел (f32 из конфига против f64 со страницы).
fn same(a: &Value, b: &Value) -> bool {
    match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) => (x - y).abs() < 1e-6,
        _ => a == b,
    }
}

pub fn base_values() -> Map<String, Value> {
    BASE.get().cloned().unwrap_or_default()
}

fn snapshot(c: &Config) -> Map<String, Value> {
    FIELDS
        .iter()
        .map(|f| (f.key.to_string(), (f.get)(c)))
        .collect()
}

/// Разобрать toml и наложить изменения со страницы. Без `settings.json`
/// конфиг тот же, что от `Config::parse`.
pub fn load_with_overlay(text: &str) -> Result<Config> {
    let base = Config::parse(text)?;
    let _ = BASE.set(snapshot(&base));
    let _ = TOML.set(text.to_string());
    let m = read(&base.assistant.state_dir);
    if m.is_empty() {
        return Ok(base);
    }
    match patch(text, &m).and_then(|t| Config::parse(&t)) {
        Ok(c) => {
            tracing::info!(
                n = m.len(),
                "{}",
                crate::tr!(
                    "настройки со страницы применены",
                    "settings from the page applied"
                )
            );
            Ok(c)
        }
        Err(e) => {
            tracing::warn!(
                "{}",
                crate::tr!(
                    "{FILE} не подходит к dotvoice.toml ({e:#}), работаю на toml",
                    "{FILE} does not fit dotvoice.toml ({e:#}), running on the toml"
                )
            );
            Ok(base)
        }
    }
}

/// Итоговая настройка по слоям: dotvoice.toml, правки со страницы
/// (settings.json) и что получилось. Секретов здесь нет: в toml только имена
/// переменных окружения, для них — задана ли переменная.
pub fn effective(cfg: &Config) -> Value {
    let saved = read(&cfg.assistant.state_dir);
    let Some(text) = toml_text() else {
        return json!({"available": false});
    };
    let as_json = |t: &str| -> Value {
        toml::from_str::<toml::Table>(t)
            .ok()
            .and_then(|t| serde_json::to_value(t).ok())
            .unwrap_or(Value::Null)
    };
    let merged = patch(text, &saved)
        .map(|t| as_json(&t))
        .unwrap_or_else(|e| json!({"error": format!("{e:#}")}));
    let mut env = Map::new();
    collect_env(&merged, &mut env);
    json!({
        "available": true,
        "toml": as_json(text),
        "page": saved,
        "merged": merged,
        "env": env,
    })
}

/// Все значения ключей `*_env` (имена переменных): задана ли переменная.
fn collect_env(v: &Value, out: &mut Map<String, Value>) {
    match v {
        Value::Object(m) => {
            for (k, x) in m {
                if k.ends_with("_env")
                    && let Some(name) = x.as_str()
                {
                    let set = std::env::var_os(name).is_some_and(|s| !s.is_empty());
                    out.insert(name.to_string(), Value::Bool(set));
                } else {
                    collect_env(x, out);
                }
            }
        }
        Value::Array(a) => a.iter().for_each(|x| collect_env(x, out)),
        _ => {}
    }
}

/// Текущее состояние для страницы.
pub fn state(cfg: &Config) -> Value {
    let saved = read(&cfg.assistant.state_dir);
    let base = base_values();
    let fields: Vec<Value> = FIELDS
        .iter()
        .map(|f| {
            let (kind, min, max) = match f.kind {
                Kind::Bool => ("bool", None, None),
                Kind::Int { min, max } => ("int", Some(min as f64), Some(max as f64)),
                Kind::Float { min, max } => ("float", Some(min), Some(max)),
                Kind::Text { max } => ("text", None, Some(max as f64)),
                Kind::Time => ("time", None, None),
            };
            let running = (f.get)(cfg);
            let value = saved.get(f.key).cloned().unwrap_or_else(|| running.clone());
            json!({
                "key": f.key,
                "kind": kind,
                "min": min,
                "max": max,
                "value": value,
                "base": base.get(f.key).cloned().unwrap_or(Value::Null),
                "changed": saved.contains_key(f.key),
                // Сохранено, но ещё не действует: нужен перезапуск.
                "pending": !same(&value, &running),
            })
        })
        .collect();
    json!({ "fields": fields, "pending": fields.iter().any(|f| f["pending"] == true) })
}

/// Изменить поля: значение — задать, null — вернуть как в toml.
/// Проверяет, что итоговый конфиг разбирается.
pub fn update(cfg: &Config, toml_text: Option<&str>, changes: &Map<String, Value>) -> Result<()> {
    // Чтение-изменение-запись: два запроса подряд не должны потерять одно изменение.
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = &cfg.assistant.state_dir;
    let mut m = read(dir);
    for (k, v) in changes {
        let f = field(k).ok_or_else(|| {
            anyhow::anyhow!(crate::tr!(
                "{k}: эту настройку со страницы не поменять",
                "{k}: this setting cannot be changed from the page"
            ))
        })?;
        if v.is_null() {
            m.remove(k);
        } else {
            m.insert(k.clone(), check(f, v)?);
        }
    }
    if let Some(t) = toml_text {
        Config::parse(&patch(t, &m)?)?;
    }
    write(dir, &m)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_names_are_collected_without_values() {
        let v = json!({"a": {"api_key_env": "DV_TEST_NOT_SET_XYZ", "model": "m"},
            "servers": [{"token_env": "PATH"}]});
        let mut m = Map::new();
        collect_env(&v, &mut m);
        assert_eq!(m.get("DV_TEST_NOT_SET_XYZ"), Some(&Value::Bool(false)));
        assert_eq!(m.get("PATH"), Some(&Value::Bool(true)));
        assert_eq!(m.len(), 2);
    }

    #[test]
    fn overlay_patches_toml_and_validates() {
        let d = std::env::temp_dir().join(format!("dv-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let toml = format!(
            "engine = \"pipeline\"\n[assistant]\nstate_dir = \"{}\"\n[pipeline]\nsilence_ms = 700\n",
            d.display()
        );
        let c = Config::parse(&toml).unwrap();
        let mut ch = Map::new();
        ch.insert("pipeline.silence_ms".into(), json!(550));
        ch.insert("night.start".into(), json!("22:30"));
        ch.insert("pipeline.stt.prompt".into(), json!(""));
        update(&c, Some(&toml), &ch).unwrap();

        let c2 = load_with_overlay(&toml).unwrap();
        assert_eq!(c2.pipeline.silence_ms, 550);
        assert_eq!(c2.night.start, "22:30");
        assert_eq!(c2.pipeline.stt.prompt.as_deref(), Some(""));

        // Неверные значения и чужие поля не проходят.
        let bad = |k: &str, v: Value| {
            let mut m = Map::new();
            m.insert(k.into(), v);
            update(&c2, Some(&toml), &m).is_err()
        };
        assert!(bad("pipeline.silence_ms", json!(10)));
        assert!(bad("night.start", json!("25:00")));
        assert!(bad("control.token_env", json!("X")));
        assert!(bad("pipeline.barge_in", json!("да")));

        // null — вернуть как в toml.
        let mut m = Map::new();
        m.insert("pipeline.silence_ms".into(), Value::Null);
        update(&c2, Some(&toml), &m).unwrap();
        assert_eq!(load_with_overlay(&toml).unwrap().pipeline.silence_ms, 700);
        let _ = std::fs::remove_dir_all(&d);
    }
}
