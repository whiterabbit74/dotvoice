//! Язык фразы для language = "auto": русский или английский по буквам.

/// "ru" если слов на кириллице не меньше, чем на латинице, иначе "en".
/// Пусто -> `fallback`. Названия («включи Netflix») не перевешивают.
pub fn detect<'a>(text: &str, allowed: &'a [String], fallback: &'a str) -> &'a str {
    let (mut cyr, mut lat) = (0usize, 0usize);
    for w in text
        .split(|c: char| !c.is_alphabetic())
        .filter(|w| !w.is_empty())
    {
        if w.chars().any(|c| ('\u{0400}'..='\u{04FF}').contains(&c)) {
            cyr += 1;
        } else if w.chars().all(|c| c.is_ascii_alphabetic()) {
            lat += 1;
        }
    }
    let guess = if cyr == 0 && lat == 0 {
        fallback
    } else if cyr >= lat {
        "ru"
    } else {
        "en"
    };
    allowed
        .iter()
        .find(|l| l.as_str() == guess)
        .map(|s| s.as_str())
        .unwrap_or(fallback)
}

/// Указание модели отвечать на языке пользователя (language = "auto").
pub fn reply_rule(languages: &[String]) -> String {
    format!(
        "Answer in the language the user speaks ({}).",
        languages.join(", ")
    )
}

/// Указание отвечать на заданном языке (`language = "en-US"` и т.п.).
/// Промпты по умолчанию язык не называют: его задаёт только это правило.
pub fn answer_in(code: &str) -> String {
    let two = code.split(['-', '_']).next().unwrap_or(code).to_lowercase();
    match known(&two) {
        Some(n) => format!("Answer in {n}."),
        None => format!("Answer in the language with the code {code}."),
    }
}

/// Короткое название языка для подсказки модели.
pub fn name(code: &str) -> &'static str {
    known(code).unwrap_or("the user's language")
}

fn known(code: &str) -> Option<&'static str> {
    Some(match code {
        "ru" => "Russian",
        "en" => "English",
        "de" => "German",
        "fr" => "French",
        "es" => "Spanish",
        "it" => "Italian",
        "pt" => "Portuguese",
        "nl" => "Dutch",
        "pl" => "Polish",
        "uk" => "Ukrainian",
        "be" => "Belarusian",
        "kk" => "Kazakh",
        "cs" => "Czech",
        "sv" => "Swedish",
        "tr" => "Turkish",
        "ja" => "Japanese",
        "zh" => "Chinese",
        "ko" => "Korean",
        _ => return None,
    })
}

// ---------- язык сообщений программы ----------

/// Сообщения программы (лог, check-config, ошибки API) — по-русски или
/// по-английски. Ставит только main: по `LANG` до конфига, потом по языку
/// колонки. Библиотека и тесты без этого пишут по-русски.
static MESSAGES_RU: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Русские сообщения, если код языка русский (ru, ru-RU), иначе английские.
pub fn set_messages(code: &str) {
    MESSAGES_RU.store(is_ru(code), std::sync::atomic::Ordering::Relaxed);
}

pub fn messages_ru() -> bool {
    MESSAGES_RU.load(std::sync::atomic::Ordering::Relaxed)
}

/// `LANG`/`LC_ALL` окружения: ru_RU.UTF-8 → русский.
pub fn messages_from_env() {
    let v = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
        .unwrap_or_default();
    set_messages(&v);
}

/// Язык колонки из текста конфига (`language`, по умолчанию ru-RU; для auto —
/// первый из `[assistant] languages`), до полной проверки: её ошибки уже на этом языке.
pub fn messages_from_config_text(text: &str) {
    let Ok(v) = text.parse::<toml::Table>() else {
        return;
    };
    let lang = v
        .get("language")
        .and_then(|x| x.as_str())
        .unwrap_or("ru-RU"); // как d_language в config.rs
    let code = if lang == "auto" {
        v.get("assistant")
            .and_then(|a| a.get("languages"))
            .and_then(|l| l.as_array())
            .and_then(|l| l.first())
            .and_then(|x| x.as_str())
            .unwrap_or("ru")
    } else {
        lang
    };
    set_messages(code);
}

fn is_ru(code: &str) -> bool {
    code.trim().to_ascii_lowercase().starts_with("ru")
}

/// Сообщение на языке программы: `tr!("нет ключа {env}", "no {env} key")`.
/// Аргументы — как у format!, общие для обоих текстов.
#[macro_export]
macro_rules! tr {
    ($ru:literal, $en:literal $(,)?) => {
        if $crate::lang::messages_ru() { format!($ru) } else { format!($en) }
    };
    ($ru:literal, $en:literal, $($arg:tt)+) => {
        if $crate::lang::messages_ru() { format!($ru, $($arg)+) } else { format!($en, $($arg)+) }
    };
}

/// Как tr!, но без аргументов и без выделения памяти: `&'static str`.
/// Для частых мест (цикл отправки звука) и `.context(...)`.
#[macro_export]
macro_rules! trs {
    ($ru:literal, $en:literal $(,)?) => {
        if $crate::lang::messages_ru() {
            $ru
        } else {
            $en
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_language_codes() {
        assert!(is_ru("ru-RU") && is_ru("ru") && is_ru("ru_RU.UTF-8"));
        assert!(!is_ru("en-US") && !is_ru("") && !is_ru("C.UTF-8") && !is_ru("de"));
    }

    #[test]
    fn detects() {
        let l = vec!["ru".to_string(), "en".to_string()];
        assert_eq!(detect("Поставь таймер", &l, "ru"), "ru");
        assert_eq!(detect("Set a timer for five minutes", &l, "ru"), "en");
        assert_eq!(detect("", &l, "ru"), "ru");
        assert_eq!(detect("включи Netflix", &l, "ru"), "ru");
        let only_ru = vec!["ru".to_string()];
        assert_eq!(detect("hello", &only_ru, "ru"), "ru");
    }

    #[test]
    fn answer_in_names_the_language() {
        assert_eq!(answer_in("en-US"), "Answer in English.");
        assert_eq!(answer_in("ru"), "Answer in Russian.");
        assert_eq!(answer_in("de_DE"), "Answer in German.");
        assert_eq!(
            answer_in("xx-YY"),
            "Answer in the language with the code xx-YY."
        );
    }
}
