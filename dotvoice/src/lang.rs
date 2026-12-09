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

/// Указание модели отвечать на языке пользователя.
pub fn reply_rule(languages: &[String]) -> String {
    format!(
        "Отвечай на том языке, на котором спросил пользователь ({}). \
         Answer in the language the user speaks.",
        languages.join(", ")
    )
}

/// Короткое название языка для подсказки модели.
pub fn name(code: &str) -> &'static str {
    match code {
        "ru" => "Russian",
        "en" => "English",
        _ => "the user's language",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
