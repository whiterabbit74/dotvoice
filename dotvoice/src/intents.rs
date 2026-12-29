//! Локальные команды без LLM: таймеры, будильники, громкость, память,
//! выбор движка, вкл/выкл. Русский и английский. Простые правила, а не NLU:
//! что не распознано, уходит модели (у неё есть те же инструменты).

use crate::config::EngineKind;
use crate::timers::Kind;

#[derive(Debug, Clone, PartialEq)]
pub enum Volume {
    /// 0..=10.
    Set(u8),
    Up,
    Down,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Intent {
    SetTimer {
        secs: u64,
        label: String,
    },
    SetAlarm {
        hour: u8,
        minute: u8,
        daily: bool,
    },
    /// «Отмени будильник»: `kind` None — и таймеры, и будильники;
    /// `all` — «все»/множественное число; `at` — будильник назван по времени.
    CancelTimers {
        kind: Option<Kind>,
        all: bool,
        at: Option<(u8, u8)>,
    },
    ListTimers,
    Volume(Volume),
    Remember(String),
    /// None = забыть всё.
    Forget(Option<String>),
    Recall,
    /// None = вернуть движок по умолчанию.
    SwitchEngine(Option<EngineKind>),
    /// «Позвони dots»: этот же разговор продолжает ChatGPT Dot, следующий
    /// снова ведёт обычный движок.
    CallDot,
    Assistant(bool),
    /// Запустить музыку по запросу (Spotify или Music Assistant).
    PlayMusic(String),
    /// «Включи лоуфай на полчаса»: музыка и таймер сна.
    PlayMusicFor {
        query: String,
        minutes: u32,
    },
    /// Таймер сна: Some(минуты) — выключить всё через столько; None — отменить.
    SleepTimer(Option<u32>),
    Music(MusicAction),
    /// «Что играет» / «what's playing».
    NowPlaying,
    /// «Поставь лайк»: трек, что играет в Spotify, — в «Любимые треки».
    LikeTrack,
    /// Радио: свой список, затем каталог radio-browser.info, затем Music Assistant.
    PlayRadio {
        query: String,
        minutes: Option<u32>,
    },
    /// Последний выпуск подкаста из [[media.podcasts]].
    PlayPodcast(String),
    /// Звук для сна с таймером выключения (минуты; пусто = по умолчанию).
    PlaySound {
        kind: crate::media::SoundKind,
        minutes: Option<u32>,
    },
    /// «Где мой телефон»: громкий пуш на телефон.
    FindPhone,
    Weather,
    /// Сценарий из [[scenes]] по имени.
    Scene(String),
    /// «Стоп», «хватит», «отмена» без уточнения: остановить то, что играет,
    /// а если ничего не играет — молча закончить разговор, без LLM.
    Dismiss,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MusicAction {
    Pause,
    Resume,
    Stop,
    Next,
    Previous,
}

impl Intent {
    pub fn is_music(&self) -> bool {
        matches!(
            self,
            Intent::PlayMusic(_)
                | Intent::PlayMusicFor { .. }
                | Intent::Music(_)
                | Intent::NowPlaying
                | Intent::LikeTrack
        )
    }

    /// Нужны локальные медиа ([media]).
    pub fn is_media(&self) -> bool {
        matches!(self, Intent::PlayPodcast(_) | Intent::PlaySound { .. })
    }
}

fn normalize(text: &str) -> String {
    let t = text.to_lowercase().replace('ё', "е");
    let mut out = String::with_capacity(t.len());
    let chars: Vec<char> = t.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        let between_digits = i > 0
            && i + 1 < chars.len()
            && chars[i - 1].is_ascii_digit()
            && chars[i + 1].is_ascii_digit();
        if c.is_alphanumeric() || c.is_whitespace() || ((c == ':' || c == '.') && between_digits) {
            out.push(c);
        } else {
            out.push(' ');
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn has(t: &str, words: &[&str]) -> bool {
    words.iter().any(|w| t.contains(w))
}

/// «Поставь лайк», «лайкни», «мне нравится эта песня», «добавь в любимые»,
/// «like this song», «add to liked songs».
fn is_like(t: &str) -> bool {
    let words: Vec<&str> = t.split_whitespace().collect();
    if words.iter().any(|w| matches!(*w, "не" | "not"))
        || has(
            t,
            &[
                "дизлайк", "убери", "сними", "удали", "включи", "unlike", "dislike", "don t",
                "remove",
            ],
        )
    {
        return false;
    }
    let song = has(t, &["песн", "трек", "композици", "это", "эта", "этот"]);
    let bare = words.join(" ");
    has(t, &["лайк"])
        || (has(t, &["нравится"]) && song)
        || (has(t, &["сохрани", "запомни"]) && has(t, &["песн", "трек", "композици"]))
        || (has(t, &["добавь", "добавить"])
            && has(
                t,
                &["любим", "избранн", "понравивш", "в мою музыку", "в медиатек"],
            ))
        || matches!(bare.as_str(), "like" | "like it" | "like this")
        || has(
            t,
            &[
                "like this song",
                "like this track",
                "love this song",
                "love this track",
                "save this song",
                "save this track",
                "liked songs",
                "add to favorites",
                "add this to favorites",
                "add it to favorites",
            ],
        )
}

fn starts(t: &str, words: &[&str]) -> Option<String> {
    words.iter().find_map(|w| {
        t.strip_prefix(w)
            .filter(|r| r.is_empty() || r.starts_with(' '))
            .map(|r| r.trim().to_string())
    })
}

/// Число словом или цифрами.
fn word_num(w: &str) -> Option<f64> {
    if let Ok(n) = w.parse::<f64>() {
        // "inf", "nan" тоже разбираются как f64.
        return (n.is_finite() && n >= 0.0).then_some(n);
    }
    let n = match w {
        "ноль" | "zero" => 0,
        "один" | "одна" | "одну" | "one" | "a" | "an" => 1,
        "два" | "две" | "two" => 2,
        "три" | "three" => 3,
        "четыре" | "four" => 4,
        "пять" | "five" => 5,
        "шесть" | "six" => 6,
        "семь" | "seven" => 7,
        "восемь" | "eight" => 8,
        "девять" | "nine" => 9,
        "десять" | "ten" => 10,
        "одиннадцать" | "eleven" => 11,
        "двенадцать" | "twelve" => 12,
        "тринадцать" | "thirteen" => 13,
        "четырнадцать" | "fourteen" => 14,
        "пятнадцать" | "fifteen" => 15,
        "шестнадцать" | "sixteen" => 16,
        "семнадцать" | "seventeen" => 17,
        "восемнадцать" | "eighteen" => 18,
        "девятнадцать" | "nineteen" => 19,
        "двадцать" | "twenty" => 20,
        "тридцать" | "thirty" => 30,
        "сорок" | "forty" => 40,
        "пятьдесят" | "fifty" => 50,
        "шестьдесят" | "sixty" => 60,
        "девяносто" | "ninety" => 90,
        "сто" | "hundred" => 100,
        _ => return None,
    };
    Some(n as f64)
}

/// Числа подряд: «двадцать пять» = 25, «sixty» = 60.
fn numbers(words: &[&str]) -> Vec<(usize, f64, usize)> {
    // (позиция, значение, сколько слов заняло)
    let mut out = vec![];
    let mut i = 0;
    while i < words.len() {
        if let Some(n) = word_num(words[i]) {
            let mut v = n;
            let mut len = 1;
            if n >= 20.0
                && n % 10.0 == 0.0
                && let Some(u) = words.get(i + 1).and_then(|w| word_num(w))
                && (1.0..10.0).contains(&u)
            {
                v += u;
                len = 2;
            }
            out.push((i, v, len));
            i += len;
        } else {
            i += 1;
        }
    }
    out
}

fn unit_secs(w: &str) -> Option<f64> {
    if w.starts_with("час") || w.starts_with("hour") || w == "hr" || w == "hrs" {
        Some(3600.0)
    } else if w.starts_with("минут") || w.starts_with("minute") || w == "min" || w == "mins" {
        Some(60.0)
    } else if w.starts_with("секунд") || w.starts_with("second") || w == "sec" || w == "secs"
    {
        Some(1.0)
    } else {
        None
    }
}

/// Длительность в секундах: «5 минут», «полтора часа», «a minute and a half».
/// Таймер сна из нормализованной фразы.
fn sleep_timer(t: &str) -> Option<Intent> {
    let named = has(t, &["таймер сна", "таймер на сон", "sleep timer"]);
    let cancel = has(
        t,
        &["отмени", "убери", "сбрось", "выключи таймер", "cancel", "remove", "turn off the"],
    );
    if (named && cancel)
        || has(
            t,
            &[
                "не выключай музыку",
                "не выключай радио",
                "не выключайся",
                "don t turn off",
                "dont turn off",
            ],
        )
    {
        return Some(Intent::SleepTimer(None));
    }
    let minutes = || duration(t).map(|s| (s / 60).max(1) as u32);
    if named {
        return minutes().map(|m| Intent::SleepTimer(Some(m)));
    }
    // «выключи(сь) / останови музыку через 30 минут», «stop playing in 20 minutes».
    let off = starts(
        t,
        &[
            "выключись",
            "выключи",
            "останови",
            "заглуши",
            "turn off",
            "stop",
        ],
    )?;
    let (what, when) = off
        .split_once("через ")
        .or_else(|| off.split_once("in "))?;
    let what = what.trim();
    let media = what.is_empty()
        || has(
            what,
            &[
                "музык", "радио", "звук", "песн", "всё", "все", "шум", "spotify", "спотифай",
                "music", "radio", "sound", "everything", "playing", "the music",
            ],
        );
    if !media {
        return None; // «выключи свет через 10 минут» — не наше
    }
    duration(when).map(|s| Intent::SleepTimer(Some((s / 60).max(1) as u32)))
}

pub fn duration(text: &str) -> Option<u64> {
    let t = normalize(text);
    let words: Vec<&str> = t.split(' ').collect();
    let mut total = 0.0;
    let mut pending: Option<f64> = None;
    let mut last_unit = 0.0;
    let mut i = 0;
    while i < words.len() {
        let w = words[i];
        match w {
            "полчаса" => total += 1800.0,
            "полминуты" => total += 30.0,
            "полтора" | "полторы" => pending = Some(1.5),
            "half" => {
                // "half an hour" или "and a half"
                if i >= 2 && words[i - 1] == "a" && words[i - 2] == "and" {
                    total += last_unit / 2.0;
                } else {
                    pending = Some(0.5);
                }
            }
            _ => {
                if let Some(u) = unit_secs(w) {
                    total += pending.take().unwrap_or(1.0) * u;
                    last_unit = u;
                } else if let Some((_, v, len)) =
                    numbers(&words[i..]).first().copied().filter(|n| n.0 == 0)
                {
                    // "a"/"an" считаем единицей только перед единицей времени.
                    if (w == "a" || w == "an")
                        && (pending.is_some()
                            || !words.get(i + 1).is_some_and(|n| unit_secs(n).is_some()))
                    {
                        i += 1;
                        continue;
                    }
                    pending = Some(v);
                    i += len;
                    continue;
                }
            }
        }
        i += 1;
    }
    (total >= 1.0).then_some(total.round() as u64)
}

/// Время будильника: «7:30», «в семь утра», «at 7 pm», «на девятнадцать ноль ноль».
pub fn clock(text: &str) -> Option<(u8, u8)> {
    let t = normalize(text);
    let words: Vec<&str> = t.split(' ').collect();
    let (mut h, mut m): (Option<u32>, u32) = (None, 0);
    for w in &words {
        if let Some((a, b)) = w.split_once([':', '.'])
            && let (Ok(a), Ok(b)) = (a.parse::<u32>(), b.parse::<u32>())
        {
            h = Some(a);
            m = b;
            break;
        }
    }
    if h.is_none() {
        let nums = numbers(&words);
        // Пропустить "a"/"an" — это не часы.
        let nums: Vec<_> = nums
            .into_iter()
            .filter(|(i, _, _)| words[*i] != "a" && words[*i] != "an")
            .collect();
        if let Some(&(i, v, len)) = nums.first() {
            h = Some(v as u32);
            if let Some(&(j, mv, _)) = nums.get(1)
                && j == i + len
            {
                m = mv as u32;
            } else if words.get(i + len) == Some(&"ноль")
                && let Some(&(_, mv, _)) = nums.get(2)
            {
                m = mv as u32;
            }
        }
    }
    let mut h = h?;
    let pm = has(&t, &["вечера", "дня", " pm", "p m"]) || t.ends_with("pm");
    let night = has(&t, &["ночи"]);
    let am = has(&t, &["утра", " am", "a m"]);
    if pm && h < 12 {
        h += 12;
    }
    if (night || am) && h == 12 {
        h = 0;
    }
    (h < 24 && m < 60).then_some((h as u8, m as u8))
}

fn engine_alias(t: &str) -> Option<Option<EngineKind>> {
    let pairs: &[(&[&str], Option<EngineKind>)] = &[
        (&["дот", " dot"], Some(EngineKind::ChatgptDot)),
        (
            &["реалтайм", "риалтайм", "realtime", "real time"],
            Some(EngineKind::OpenaiRealtime),
        ),
        (
            &["джемини", "гемини", "gemini"],
            Some(EngineKind::GeminiLive),
        ),
        (&["грок", "grok"], Some(EngineKind::GrokBot)),
        (
            &[
                "конвейер",
                "пайплайн",
                "pipeline",
                "эконом",
                "дешев",
                "cheap",
            ],
            Some(EngineKind::Pipeline),
        ),
        (
            &[
                "чатжпт",
                "чат джипити",
                "чат gpt",
                "чатгпт",
                "chatgpt",
                "chat gpt",
                "gpt",
            ],
            Some(EngineKind::Chatgpt),
        ),
        (&["по умолчанию", "обычн", "default", "usual"], None),
    ];
    let padded = format!(" {t}");
    pairs
        .iter()
        .find(|(keys, _)| has(&padded, keys))
        .map(|(_, k)| *k)
}

/// «Позвони dots», «соедини меня с дотсом», «call Dots», «включи режим dots».
/// Распознавание пишет название по-разному, поэтому список написаний точный:
/// «позвони доценту» сюда не попадает.
fn call_dot(t: &str) -> bool {
    // Так распознавание услышало «позвони dots» 21.12.2026.
    if t == "позвони тоже" {
        return true;
    }
    let Some(rest) = starts(
        t,
        &[
            "позвони", "набери", "соедини", "свяжи", "вызови", "включи", "call", "dial",
            "connect", "ring",
        ],
    ) else {
        return false;
    };
    let mut named = false;
    for w in rest.split_whitespace() {
        match w {
            "dot" | "dots" | "дот" | "доту" | "дота" | "дотом" | "доты" | "дотам" | "дотс"
            | "дотсу" | "дотса" | "дотсом" | "дотсам" | "дотз" | "доц" | "доцу" | "доцс"
            | "доттс" | "додс" => named = true,
            "в" | "на" | "с" | "со" | "s" | "мне" | "меня" | "нас" | "пожалуйста" | "режим"
            | "работы" | "через" | "чат" | "джипити" | "chatgpt" | "gpt" | "my" | "me" | "to"
            | "the" | "with" | "please" | "up" => {}
            _ => return false,
        }
    }
    named
}

pub fn parse(text: &str) -> Option<Intent> {
    let t = normalize(text);
    if t.is_empty() {
        return None;
    }
    let short = t.split(' ').count() <= 6;

    // Отбой одним словом. 08.12.2026 «Стоп!» ушло в LLM, та пыталась
    // остановить Spotify, который не играл, и долго извинялась.
    let bare = t.split_whitespace().collect::<Vec<_>>().join(" ");
    if matches!(
        bare.as_str(),
        "стоп"
            | "стоп стоп"
            | "стой"
            | "старт"
            | "стоп старт"
            | "стоп всё"
            | "стоп все"
            | "хватит"
            | "отмена"
            | "отбой"
            | "все"
            | "все спасибо"
            | "стоп спасибо"
            | "спасибо"
            | "спасибо все"
            | "ничего"
            | "ничего не надо"
            | "не надо"
            | "замолчи"
            | "помолчи"
            | "тихо"
            | "stop"
            | "cancel"
            | "never mind"
            | "nevermind"
            | "nothing"
            | "thanks"
            | "thank you"
            | "be quiet"
            | "shut up"
    ) {
        return Some(Intent::Dismiss);
    }

    // Память.
    if let Some(rest) = starts(&t, &["запомни", "remember"]) {
        let fact = rest
            .trim_start_matches("что ")
            .trim_start_matches("that ")
            .trim()
            .to_string();
        if !fact.is_empty() {
            // Взять исходный регистр из текста пользователя.
            let orig = text.trim();
            let tail = orig
                .char_indices()
                .map(|(i, _)| &orig[i..])
                .find(|s| normalize(s) == fact)
                .unwrap_or(&fact);
            return Some(Intent::Remember(
                tail.trim().trim_end_matches('.').to_string(),
            ));
        }
    }
    if let Some(rest) = starts(&t, &["забудь", "forget"]) {
        let rest = rest
            .trim_start_matches("про ")
            .trim_start_matches("about ")
            .trim();
        // Голое «забудь» (часто начало фразы или «забудь, неважно») память не стирает.
        if rest.is_empty() {
            return None;
        }
        if matches!(rest, "все" | "всё" | "everything" | "all") {
            return Some(Intent::Forget(None));
        }
        return Some(Intent::Forget(Some(rest.to_string())));
    }
    if has(
        &t,
        &[
            "что ты помнишь",
            "что ты обо мне знаешь",
            "что ты знаешь обо мне",
            "what do you remember",
            "what do you know about me",
        ],
    ) {
        return Some(Intent::Recall);
    }

    // Вкл/выкл ассистента.
    // Только сама команда: «Ассистент, выключи свет» — обращение, а не выключение ассистента.
    let assistant_only = t
        .split(' ')
        .filter(|w| {
            !matches!(
                *w,
                "ассистент"
                    | "ассистента"
                    | "assistant"
                    | "the"
                    | "пожалуйста"
                    | "please"
                    | "выключи"
                    | "отключи"
                    | "выключись"
                    | "отключись"
                    | "включи"
                    | "включись"
                    | "turn"
                    | "off"
                    | "on"
                    | "disable"
                    | "enable"
            )
        })
        .count()
        == 0;
    if assistant_only && has(&t, &["ассистент", "assistant"]) {
        if has(&t, &["выключи", "отключи", "turn off", "disable"]) {
            return Some(Intent::Assistant(false));
        }
        if has(&t, &["включи", "turn on", "enable"]) {
            return Some(Intent::Assistant(true));
        }
    }

    if call_dot(&t) {
        return Some(Intent::CallDot);
    }

    // Выбор движка.
    if let Some(rest) = starts(&t, &["переключись на", "переключи на", "switch to", "use"])
        .or_else(|| t.strip_prefix("включи режим").map(|r| r.trim().to_string()))
        && let Some(k) = engine_alias(&rest)
    {
        return Some(Intent::SwitchEngine(k));
    }

    // Таймер сна: «выключи через полчаса», «таймер сна на 20 минут»,
    // «отмени таймер сна». До обычных таймеров: там тоже слово «таймер».
    if let Some(i) = sleep_timer(&t) {
        return Some(i);
    }

    // Таймеры и будильники.
    let timer_word = has(&t, &["таймер", "timer", "засеки"]);
    let alarm_word = has(&t, &["будильник", "разбуди", "alarm", "wake me"]);
    if (timer_word || alarm_word)
        && has(
            &t,
            &[
                "отмени",
                "удали",
                "сбрось",
                "выключи",
                "убери",
                "cancel",
                "delete",
                "remove",
                "stop",
                "clear",
            ],
        )
    {
        let words: Vec<&str> = t.split(' ').collect();
        let word = |ws: &[&str]| words.iter().any(|w| ws.contains(w));
        let all = word(&[
            "все", "всё", "всех", "оба", "таймеры", "будильники", "all", "both", "timers",
            "alarms",
        ]);
        let kind = match (timer_word, alarm_word) {
            (true, false) => Some(Kind::Timer),
            (false, true) => Some(Kind::Alarm),
            _ => None,
        };
        let at = if alarm_word { clock(&t) } else { None };
        return Some(Intent::CancelTimers { kind, all: all || kind.is_none(), at });
    }
    if has(
        &t,
        &[
            "сколько осталось",
            "какие таймеры",
            "какие будильники",
            "time left",
            "how much time",
            "what timers",
            "list timers",
            "what alarms",
        ],
    ) {
        return Some(Intent::ListTimers);
    }
    if alarm_word && let Some((hour, minute)) = clock(&t) {
        let daily = has(
            &t,
            &[
                "каждый день",
                "ежедневно",
                "every day",
                "daily",
            ],
        );
        return Some(Intent::SetAlarm {
            hour,
            minute,
            daily,
        });
    }
    if timer_word && let Some(secs) = duration(&t) {
        let label = ["для ", "на ", "for ", "called "]
            .iter()
            .filter_map(|p| t.rsplit_once(p).map(|(_, l)| l.trim()))
            .find(|l| {
                !l.is_empty()
                    && duration(l).is_none()
                    && word_num(l.split(' ').next().unwrap_or("")).is_none()
            })
            .unwrap_or("")
            .to_string();
        return Some(Intent::SetTimer { secs, label });
    }

    // «Где мой телефон».
    if has(
        &t,
        &[
            "где мой телефон",
            "где телефон",
            "найди телефон",
            "найди мой телефон",
            "find my phone",
            "where is my phone",
            "where s my phone",
            "ring my phone",
        ],
    ) {
        return Some(Intent::FindPhone);
    }

    let play_verb = starts(
        &t,
        &[
            "включи",
            "поставь",
            "запусти",
            "сыграй",
            "play",
            "turn on",
            "start",
        ],
    );
    let stop_verb = has(
        &t,
        &["выключи", "останови", "хватит", "стоп", "stop", "turn off"],
    );

    // Звуки для сна: «включи дождь на 30 минут», «белый шум».
    if !timer_word
        && !alarm_word
        && let Some(kind) = crate::media::SoundKind::parse(&t)
        && (has(&t, &["шум", "звук", "noise", "sound"])
            // «Включи вентилятор» — это прибор в доме, звук только «шум вентилятора».
            || (play_verb.is_some() && kind != crate::media::SoundKind::Fan))
        && !has(&t, &["погод", "weather", "будет ли", "will it"])
    {
        if stop_verb {
            return Some(Intent::Music(MusicAction::Stop));
        }
        if play_verb.is_some() || short {
            let minutes = duration(&t).map(|s| (s / 60).max(1) as u32);
            return Some(Intent::PlaySound { kind, minutes });
        }
    }

    // Подкаст: «включи подкаст X», «последний выпуск X».
    if has(&t, &["подкаст", "podcast", "выпуск", "episode"]) && !stop_verb {
        let rest = play_verb.clone().unwrap_or_else(|| t.clone());
        let mut q = rest.as_str();
        for w in [
            "последний ",
            "новый ",
            "выпуск ",
            "подкаста ",
            "подкаст ",
            "the latest ",
            "latest ",
            "episode of ",
            "episode ",
            "podcast ",
            "of ",
        ] {
            q = q.strip_prefix(w).unwrap_or(q).trim();
        }
        if !q.is_empty() && q != "подкаст" && q != "podcast" {
            return Some(Intent::PlayPodcast(q.to_string()));
        }
    }

    // Радио: «включи радио джаз (на час)».
    if let Some(rest) = &play_verb
        && has(rest, &["радио", "radio"])
    {
        let mut q = rest.as_str();
        for w in ["радио ", "radio ", "станцию ", "station "] {
            q = q.strip_prefix(w).unwrap_or(q).trim();
        }
        let minutes = duration(q).map(|s| (s / 60).max(1) as u32);
        let q = q
            .split(" на ")
            .next()
            .unwrap_or(q)
            .split(" for ")
            .next()
            .unwrap_or(q)
            .trim();
        // «Включи радио» без станции: первая станция списка.
        let q = if q == "радио" || q == "radio" { "" } else { q };
        return Some(Intent::PlayRadio {
            query: q.to_string(),
            minutes,
        });
    }

    // «Включи какое-нибудь техно»: жанр без слова «радио» — тоже радио.
    if let Some(rest) = &play_verb
        && has(rest, &["нибудь", "волну"])
    {
        let minutes = duration(rest).map(|s| (s / 60).max(1) as u32);
        let q = rest.split(" на ").next().unwrap_or(rest).trim();
        if let (_, Some(_)) = crate::radio::catalog_query(q) {
            return Some(Intent::PlayRadio {
                query: q.to_string(),
                minutes,
            });
        }
    }

    // Погода.
    // «погода в Париже» — модели: локально только своё место.
    let elsewhere = [" в ", " во ", " in ", " на завтра", " tomorrow"]
        .iter()
        .any(|w| format!("{t} ").contains(w));
    if has(&t, &["погод", "weather"]) && t.split(' ').count() <= 8 && !elsewhere {
        return Some(Intent::Weather);
    }

    // «Что сейчас играет».
    if t.split(' ').count() <= 8
        && has(
            &t,
            &[
                "что играет",
                "что сейчас играет",
                "какая песня",
                "какую песню",
                "какой трек",
                "кто поет",
                "что за песня",
                "что за трек",
                "what is playing",
                "what s playing",
                "whats playing",
                "what song is",
                "what track is",
                "now playing",
            ],
        )
    {
        return Some(Intent::NowPlaying);
    }

    // Лайк тому, что играет. Снять лайк и «не нравится» колонка не умеет —
    // такие фразы уходят модели, а не превращаются в лайк.
    if t.split(' ').count() <= 8 && is_like(&t) {
        return Some(Intent::LikeTrack);
    }

    // Музыка. «включи свет» и команды умного дома сюда не попадают.
    let music_word = has(
        &t,
        &[
            "музык",
            "песн",
            "альбом",
            "плейлист",
            "трек",
            "радио",
            "спотифай",
            "spotify",
            "music",
            "song",
            "album",
            "playlist",
            "track",
            "radio",
        ],
    );
    if (music_word || short) && has(&t, &["пауза", "на паузу", "pause"]) {
        return Some(Intent::Music(MusicAction::Pause));
    }
    if matches!(
        t.as_str(),
        "продолжи" | "продолжай" | "продолжить" | "resume" | "continue" | "unpause"
    ) {
        return Some(Intent::Music(MusicAction::Resume));
    }
    let bare_next = matches!(
        t.as_str(),
        "дальше"
            | "следующая"
            | "следующую"
            | "следующий"
            | "skip"
            | "next"
            | "next song"
            | "next track"
    );
    if bare_next {
        return Some(Intent::Music(MusicAction::Next));
    }
    let bare_prev = matches!(
        t.as_str(),
        "назад"
            | "предыдущая"
            | "предыдущую"
            | "предыдущий"
            | "previous"
            | "prev"
            | "previous song"
            | "previous track"
            | "go back"
    );
    if bare_prev {
        return Some(Intent::Music(MusicAction::Previous));
    }
    if music_word {
        if has(&t, &["следующ", "дальше", "переключи", "next", "skip"])
            && !has(&t, &["включи ", "поставь"])
        {
            return Some(Intent::Music(MusicAction::Next));
        }
        if has(&t, &["предыдущ", "назад", "previous", "prev", "back"])
            && !has(&t, &["включи ", "поставь"])
        {
            return Some(Intent::Music(MusicAction::Previous));
        }
        if has(
            &t,
            &["стоп", "останови", "выключи", "хватит", "stop", "turn off"],
        ) {
            return Some(Intent::Music(MusicAction::Stop));
        }
        if has(&t, &["продолж", "resume", "continue", "unpause"]) {
            return Some(Intent::Music(MusicAction::Resume));
        }
    }
    let home_word = has(
        &t,
        &[
            "свет",
            "ламп",
            "люстр",
            "торшер",
            "подсветк",
            "ночник",
            "бра",
            "розетк",
            "чайник",
            "телевизор",
            "кондиционер",
            "обогревател",
            "обогрев",
            "гирлянд",
            "теплый пол",
            "тёплый пол",
            "очистител",
            "вентилятор",
            "пылесос",
            "увлажнител",
            "вытяжк",
            "утюг",
            "бойлер",
            "отоплени",
            "камер",
            "сигнализац",
            "ассистент",
            "режим",
            "штор",
            "жалюз",
            "полив",
            "гараж",
            "ворот",
            "замок",
            "кофеварк",
            "микроволновк",
            "духовк",
            "стиралк",
            "посудомойк",
            "на кухн",
            "в спальн",
            "в зал",
            "в комнат",
            "в коридор",
            "в ванн",
            "в туалет",
            "в гостин",
            "в детск",
            "в прихож",
            "на балкон",
            "light",
            "lamp",
            "tv",
            "fan",
            "heater",
            "plug",
            "switch",
            "vacuum",
            "kettle",
        ],
    );
    let play = if music_word {
        starts(&t, &["включи", "поставь", "запусти", "сыграй", "play"])
    } else if !home_word {
        starts(&t, &["включи", "поставь", "сыграй", "play"])
    } else {
        starts(&t, &["сыграй", "play"])
    };
    if let Some(rest) = play
        && !timer_word
        && !alarm_word
    {
        let mut q: &str = rest.trim();
        for w in [
            "мне ",
            "спотифай ",
            "spotify ",
            "музыку ",
            "песню ",
            "песни ",
            "альбом ",
            "плейлист ",
            "трек ",
            "радио ",
            "some ",
            "music by ",
            "music ",
            "the song ",
            "song ",
            "album ",
            "playlist ",
            "track ",
        ] {
            q = q.strip_prefix(w).unwrap_or(q);
        }
        for s in [" в спотифай", " на спотифай", " on spotify", " in spotify"] {
            q = q.strip_suffix(s).unwrap_or(q);
        }
        let q = q.trim();
        if q.is_empty()
            || matches!(
                q,
                "музыку" | "музыка" | "music" | "песню" | "спотифай" | "spotify"
            )
        {
            return Some(Intent::Music(MusicAction::Resume));
        }
        // «Включи лоуфай на полчаса» — с таймером сна.
        if let Some((head, tail)) = q.rsplit_once(" на ").or_else(|| q.rsplit_once(" for "))
            && let Some(secs) = duration(tail)
            && !head.trim().is_empty()
        {
            return Some(Intent::PlayMusicFor {
                query: head.trim().to_string(),
                minutes: (secs / 60).max(1) as u32,
            });
        }
        return Some(Intent::PlayMusic(q.to_string()));
    }

    // Громкость.
    if has(&t, &["громкост", "volume"]) {
        if has(&t, &["больше", "выше", "прибавь", "up", "louder"]) {
            return Some(Intent::Volume(Volume::Up));
        }
        if has(&t, &["меньше", "ниже", "убавь", "down", "quieter"]) {
            return Some(Intent::Volume(Volume::Down));
        }
        let words: Vec<&str> = t.split(' ').collect();
        if let Some(&(_, v, _)) = numbers(&words).iter().find(|(i, _, _)| words[*i] != "a") {
            let level = if v > 10.0 { (v / 10.0).round() } else { v };
            return Some(Intent::Volume(Volume::Set(level.clamp(0.0, 10.0) as u8)));
        }
    }
    if short && has(&t, &["громче", "louder", "прибавь звук"]) {
        return Some(Intent::Volume(Volume::Up));
    }
    if short && has(&t, &["тише", "quieter", "убавь звук"]) {
        return Some(Intent::Volume(Volume::Down));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sleep_timer_phrases() {
        let p = |s: &str| parse(s);
        assert_eq!(p("выключи через полчаса"), Some(Intent::SleepTimer(Some(30))));
        assert_eq!(p("выключи музыку через 20 минут"), Some(Intent::SleepTimer(Some(20))));
        assert_eq!(p("выключись через час"), Some(Intent::SleepTimer(Some(60))));
        assert_eq!(p("таймер сна на 15 минут"), Some(Intent::SleepTimer(Some(15))));
        assert_eq!(p("отмени таймер сна"), Some(Intent::SleepTimer(None)));
        assert_eq!(p("не выключай музыку"), Some(Intent::SleepTimer(None)));
        assert_eq!(p("stop the music in 10 minutes"), Some(Intent::SleepTimer(Some(10))));
        assert_eq!(p("set a sleep timer for 45 minutes"), Some(Intent::SleepTimer(Some(45))));
        assert_ne!(p("выключи свет через 10 минут"), Some(Intent::SleepTimer(Some(10))));
        assert_eq!(
            p("поставь таймер на 10 минут"),
            Some(Intent::SetTimer { secs: 600, label: String::new() })
        );
        assert_eq!(
            p("включи лоуфай на полчаса"),
            Some(Intent::PlayMusicFor { query: "лоуфай".into(), minutes: 30 })
        );
        assert_eq!(
            p("включи радио джаз на час"),
            Some(Intent::PlayRadio { query: "джаз".into(), minutes: Some(60) })
        );
    }

    #[test]
    fn durations() {
        assert_eq!(duration("на 5 минут"), Some(300));
        assert_eq!(duration("на пять минут"), Some(300));
        assert_eq!(duration("двадцать пять минут"), Some(1500));
        assert_eq!(duration("полчаса"), Some(1800));
        assert_eq!(duration("полтора часа"), Some(5400));
        assert_eq!(duration("на минуту"), Some(60));
        assert_eq!(duration("1 час 10 минут"), Some(4200));
        assert_eq!(duration("for 10 minutes"), Some(600));
        assert_eq!(duration("for half an hour"), Some(1800));
        assert_eq!(duration("a minute and a half"), Some(90));
        assert_eq!(duration("ninety seconds"), Some(90));
        assert_eq!(duration("какая погода"), None);
        // "inf"/"nan" не число: не бесконечный таймер.
        assert!(duration("на inf минут").is_none_or(|s| s <= 60));
        assert!(duration("на nan минут").is_none_or(|s| s <= 60));
    }

    #[test]
    fn clocks() {
        assert_eq!(clock("в 7:30"), Some((7, 30)));
        assert_eq!(clock("на семь утра"), Some((7, 0)));
        assert_eq!(clock("в семь тридцать вечера"), Some((19, 30)));
        assert_eq!(clock("на девятнадцать ноль ноль"), Some((19, 0)));
        assert_eq!(clock("at 6 pm"), Some((18, 0)));
        assert_eq!(clock("for 6.45 am"), Some((6, 45)));
        assert_eq!(clock("в 12 ночи"), Some((0, 0)));
        assert_eq!(clock("в 25:00"), None);
    }

    #[test]
    fn intents_ru() {
        assert_eq!(
            parse("Поставь таймер на 5 минут"),
            Some(Intent::SetTimer {
                secs: 300,
                label: String::new()
            })
        );
        assert_eq!(
            parse("Таймер на десять минут для пасты"),
            Some(Intent::SetTimer {
                secs: 600,
                label: "пасты".into()
            })
        );
        assert_eq!(
            parse("Разбуди меня в 7:30"),
            Some(Intent::SetAlarm {
                hour: 7,
                minute: 30,
                daily: false
            })
        );
        assert_eq!(
            parse("Будильник на семь утра каждый день"),
            Some(Intent::SetAlarm {
                hour: 7,
                minute: 0,
                daily: true
            })
        );
        assert_eq!(
            parse("Отмени таймер"),
            Some(Intent::CancelTimers {
                kind: Some(Kind::Timer),
                all: false,
                at: None
            })
        );
        assert_eq!(
            parse("отмени все будильники"),
            Some(Intent::CancelTimers {
                kind: Some(Kind::Alarm),
                all: true,
                at: None
            })
        );
        assert_eq!(
            parse("выключи будильник на семь утра"),
            Some(Intent::CancelTimers {
                kind: Some(Kind::Alarm),
                all: false,
                at: Some((7, 0))
            })
        );
        assert_eq!(parse("Сколько осталось?"), Some(Intent::ListTimers));
        assert_eq!(
            parse("Громкость пять"),
            Some(Intent::Volume(Volume::Set(5)))
        );
        assert_eq!(
            parse("Громкость 70 процентов"),
            Some(Intent::Volume(Volume::Set(7)))
        );
        assert_eq!(parse("Громче"), Some(Intent::Volume(Volume::Up)));
        assert_eq!(parse("Сделай потише"), Some(Intent::Volume(Volume::Down)));
        assert_eq!(
            parse("Запомни, что у Маши аллергия на орехи."),
            Some(Intent::Remember("у Маши аллергия на орехи".into()))
        );
        assert_eq!(parse("Забудь всё"), Some(Intent::Forget(None)));
        assert_eq!(
            parse("Забудь про Машу"),
            Some(Intent::Forget(Some("машу".into())))
        );
        assert_eq!(parse("Что ты обо мне знаешь?"), Some(Intent::Recall));
        assert_eq!(
            parse("Переключись на джемини"),
            Some(Intent::SwitchEngine(Some(EngineKind::GeminiLive)))
        );
        assert_eq!(
            parse("Переключись на чатжпт"),
            Some(Intent::SwitchEngine(Some(EngineKind::Chatgpt)))
        );
        assert_eq!(
            parse("Переключись на обычный"),
            Some(Intent::SwitchEngine(None))
        );
        assert_eq!(parse("Выключи ассистента"), Some(Intent::Assistant(false)));
        assert_ne!(parse("Ассистент, выключи свет"), Some(Intent::Assistant(false)));
        assert_ne!(
            parse("Включи Моргенштерна"),
            Some(Intent::PlaySound {
                kind: crate::media::SoundKind::Ocean,
                minutes: None
            })
        );
        assert!(!matches!(parse("Включи вентилятор"), Some(Intent::PlaySound { .. })));
        assert!(matches!(parse("Включи шум вентилятора"), Some(Intent::PlaySound { .. })));
        assert!(!matches!(parse("Включи гирлянду"), Some(Intent::PlayMusic(_))));
        assert_eq!(parse("Забудь"), None);
        assert_eq!(parse("Забудь всё"), Some(Intent::Forget(None)));
        assert!(matches!(
            parse("Поставь будильник на 7 утра по будням"),
            Some(Intent::SetAlarm { daily: false, .. })
        ));
        assert_eq!(parse("Расскажи анекдот про таймер"), None);
        assert_eq!(parse("Почему небо голубое"), None);
        assert_eq!(parse("Говори тише когда я сплю, пожалуйста, ладно"), None);
    }

    #[test]
    fn call_dot_phrases() {
        for p in [
            "Позвони dots",
            "Позвони тоже.",
            "Позвони в Dots.",
            "Позвони дотсу, пожалуйста",
            "Соедини меня с дотс",
            "Набери Dot's",
            "Включи режим работы через Dots",
            "Call Dots",
            "Connect me to dots",
        ] {
            assert_eq!(parse(p), Some(Intent::CallDot), "{p}");
        }
        for p in [
            "Позвони доценту",
            "Позвони маме",
            "Позвони",
            "Включи Dots and Loops",
            "Что такое dots",
        ] {
            assert_ne!(parse(p), Some(Intent::CallDot), "{p}");
        }
        assert_eq!(
            parse("Переключись на дот"),
            Some(Intent::SwitchEngine(Some(EngineKind::ChatgptDot)))
        );
    }

    #[test]
    fn intents_en() {
        assert_eq!(
            parse("Set a timer for 10 minutes"),
            Some(Intent::SetTimer {
                secs: 600,
                label: String::new()
            })
        );
        assert_eq!(
            parse("Wake me up at 6:45 am"),
            Some(Intent::SetAlarm {
                hour: 6,
                minute: 45,
                daily: false
            })
        );
        assert_eq!(
            parse("Cancel the alarm"),
            Some(Intent::CancelTimers {
                kind: Some(Kind::Alarm),
                all: false,
                at: None
            })
        );
        assert_eq!(parse("How much time is left?"), Some(Intent::ListTimers));
        assert_eq!(parse("Volume up"), Some(Intent::Volume(Volume::Up)));
        assert_eq!(
            parse("Set volume to 3"),
            Some(Intent::Volume(Volume::Set(3)))
        );
        assert_eq!(
            parse("Remember that my car is blue"),
            Some(Intent::Remember("my car is blue".into()))
        );
        assert_eq!(
            parse("Switch to the pipeline"),
            Some(Intent::SwitchEngine(Some(EngineKind::Pipeline)))
        );
        assert_eq!(parse("What is the capital of France"), None);
    }

    #[test]
    fn music() {
        assert_eq!(
            parse("Включи музыку Queen"),
            Some(Intent::PlayMusic("queen".into()))
        );
        assert_eq!(
            parse("поставь альбом Кино Группа крови"),
            Some(Intent::PlayMusic("кино группа крови".into()))
        );
        assert_eq!(
            parse("Play Bohemian Rhapsody"),
            Some(Intent::PlayMusic("bohemian rhapsody".into()))
        );
        assert_eq!(
            parse("включи музыку"),
            Some(Intent::Music(MusicAction::Resume))
        );
        assert_eq!(parse("пауза"), Some(Intent::Music(MusicAction::Pause)));
        assert_eq!(parse("Стоп!"), Some(Intent::Dismiss));
        assert_eq!(parse("Всё, спасибо."), Some(Intent::Dismiss));
        assert_eq!(parse("Stop"), Some(Intent::Dismiss));
        // Распознаватель слышит короткое «стоп» как «старт».
        assert_eq!(parse("Старт."), Some(Intent::Dismiss));
        assert_eq!(parse("стоп музыку"), Some(Intent::Music(MusicAction::Stop)));
        assert_eq!(
            parse("следующий трек"),
            Some(Intent::Music(MusicAction::Next))
        );
        assert_eq!(
            parse("выключи музыку"),
            Some(Intent::Music(MusicAction::Stop))
        );
        assert_eq!(parse("включи свет на кухне"), None);
        assert_eq!(parse("включи свет"), None);
        assert_eq!(
            parse("включи Queen"),
            Some(Intent::PlayMusic("queen".into()))
        );
        assert_eq!(
            parse("продолжи"),
            Some(Intent::Music(MusicAction::Resume))
        );
        assert_eq!(parse("назад"), Some(Intent::Music(MusicAction::Previous)));
        assert_eq!(
            parse("предыдущий трек"),
            Some(Intent::Music(MusicAction::Previous))
        );
        assert_eq!(
            parse("previous track"),
            Some(Intent::Music(MusicAction::Previous))
        );
        assert_eq!(parse("что играет"), Some(Intent::NowPlaying));
        assert_eq!(parse("что сейчас играет?"), Some(Intent::NowPlaying));
        assert_eq!(parse("what's playing"), Some(Intent::NowPlaying));
        for like in [
            "лайк",
            "Поставь лайк!",
            "поставь лайк этой песне",
            "лайкни",
            "лайкни этот трек",
            "мне нравится эта песня",
            "мне нравится этот трек",
            "сохрани эту песню",
            "добавь в любимые",
            "добавь эту песню в избранное",
            "добавь в понравившиеся",
            "like this song",
            "I like this song",
            "like it",
            "add this to my liked songs",
        ] {
            assert_eq!(parse(like), Some(Intent::LikeTrack), "{like}");
        }
        for not_like in [
            "убери лайк",
            "дизлайк",
            "мне не нравится эта песня",
            "мне нравится погода",
            "I'd like some music",
            "I don't like this song",
            "включи песню лайк",
        ] {
            assert_ne!(parse(not_like), Some(Intent::LikeTrack), "{not_like}");
        }
        assert_eq!(
            parse("поставь таймер на 5 минут").map(|i| i.is_music()),
            Some(false)
        );
    }
}
