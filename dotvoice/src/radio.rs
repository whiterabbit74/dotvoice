//! Радио: встроенный список станций и поиск в открытом каталоге
//! radio-browser.info.
//!
//! Встроенный список: прямые потоки AAC/MP3 (не HLS). Каждую ссылку
//! проверили живым запросом 2026-12-02 (поток играл в браузере).
//! Список на странице «Радио» хранится в state_dir/radio.json.

use crate::config::Station;
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::time::Duration;

const RECORD: &str = "https://radiorecord.hostingradio.ru/";

/// (имя, ссылка, синонимы, теги, логотип). Для Рекорда ссылка — префикс канала.
const BUILTIN: &[(&str, &str, &[&str], &[&str], &str)] = &[
    (
        "Радио Рекорд",
        "rr_main",
        &["рекорд", "радио рекорд", "record", "radio record"],
        &["электроника", "хиты"],
        "rr_main",
    ),
    (
        "Рекорд Дип",
        "deep",
        &["дип", "дип хаус", "deep", "deep house"],
        &["хаус", "электроника"],
        "deep",
    ),
    (
        "Рекорд Прогрессив",
        "progr",
        &["прогрессив", "progressive"],
        &["хаус", "электроника"],
        "progr",
    ),
    (
        "Рекорд Трансмиссия",
        "tm",
        &[
            "транс",
            "трансмиссия",
            "рекорд транс",
            "trance",
            "trancemission",
        ],
        &["транс", "электроника"],
        "tm",
    ),
    (
        "Рекорд Техно",
        "techno",
        &["техно", "techno"],
        &["техно", "электроника"],
        "techno",
    ),
    (
        "Рекорд Транс Хитс",
        "trancehits",
        &["транс хиты", "trance hits"],
        &["транс", "электроника"],
        "trancehits",
    ),
    (
        "A State of Trance",
        "asot",
        &["асот", "стейт оф транс", "asot"],
        &["транс", "электроника"],
        "asot",
    ),
    (
        "Рекорд Хардстайл",
        "teo",
        &["хардстайл", "hardstyle"],
        &["электроника"],
        "teo",
    ),
    (
        "Рекорд Чилаут",
        "chil",
        &["чилаут", "чил аут", "chillout", "chill out"],
        &["чилл"],
        "chil",
    ),
    (
        "Рекорд Минимал",
        "mini",
        &["минимал", "minimal"],
        &["техно", "электроника"],
        "mini",
    ),
    (
        "Рекорд Эмбиент",
        "ambient",
        &["эмбиент", "амбиент", "ambient"],
        &["чилл"],
        "ambient",
    ),
    (
        "Пиратская станция",
        "ps",
        &[
            "драм н бейс",
            "драм энд бейс",
            "драмнбейс",
            "днб",
            "drum and bass",
            "dnb",
            "pirate station",
        ],
        &["днб", "электроника"],
        "ps",
    ),
    (
        "Рекорд Нейрофанк",
        "neurofunk",
        &["нейрофанк", "neurofunk"],
        &["днб", "электроника"],
        "neurofunk",
    ),
    (
        "Рекорд Фьюче Хаус",
        "fut",
        &["фьюче хаус", "future house"],
        &["хаус", "электроника"],
        "fut",
    ),
    (
        "Рекорд Синтвейв",
        "synth",
        &["синтвейв", "synthwave"],
        &["чилл", "электроника"],
        "synth",
    ),
    (
        "Рекорд Лоу-фай",
        "lofi",
        &["лоу фай", "лофай", "lo fi", "lofi"],
        &["чилл"],
        "lofi",
    ),
    (
        "Рекорд Вип Хаус",
        "vip",
        &["хаус", "вип хаус", "house", "vip house"],
        &["хаус", "электроника"],
        "vip",
    ),
    (
        "Рекорд Русский микс",
        "rus",
        &["русский микс", "russian mix"],
        &["хиты", "русское"],
        "rus",
    ),
    (
        "Рекорд Фонк",
        "phonk",
        &["фонк", "phonk"],
        &["электроника"],
        "phonk",
    ),
    (
        "Супердискотека 90-х",
        "sd90",
        &[
            "дискотека 90",
            "дискотека девяностых",
            "супердискотека",
            "девяностые",
        ],
        &["хиты"],
        "sd90",
    ),
    (
        "Рекорд Ремикс",
        "rmx",
        &["ремикс", "ремиксы", "рекорд ремикс", "радио рекорд ремикс", "remix", "record remix", "radio record remix"],
        &["хиты", "электроника"],
        "rmx",
    ),
    (
        "Рекорд Мегамикс",
        "mix",
        &["мегамикс", "рекорд мегамикс", "megamix", "record megamix"],
        &["хиты", "электроника"],
        "mix",
    ),
    (
        "Рекорд Русские хиты",
        "russianhits",
        &["русские хиты", "рекорд русские хиты", "russian hits"],
        &["хиты", "русское"],
        "russianhits",
    ),
    (
        "Рекорд Голд",
        "gold",
        &["рекорд голд", "рекорд золото", "record gold"],
        &["хиты"],
        "gold",
    ),
    (
        "Рекорд Биг Хитс",
        "bighits",
        &["биг хитс", "большие хиты", "big hits"],
        &["хиты"],
        "bighits",
    ),
    (
        "Рекорд Рок",
        "rock",
        &["рок", "рекорд рок", "rock", "record rock"],
        &["рок"],
        "rock",
    ),
    (
        "Рекорд Рэп Хиты",
        "rap",
        &["рэп", "рэп хиты", "rap", "rap hits"],
        &["рэп"],
        "rap",
    ),
    (
        "Рекорд EDM",
        "club",
        &["эдм", "рекорд эдм", "edm", "record edm"],
        &["электроника"],
        "club",
    ),
    (
        "Рекорд Хаус Хитс",
        "househits",
        &["хаус хиты", "хаус хитс", "house hits"],
        &["хаус", "электроника"],
        "househits",
    ),
    (
        "Рекорд Хаус Классикс",
        "houseclss",
        &["хаус классика", "хаус классикс", "house classics"],
        &["хаус", "электроника"],
        "houseclss",
    ),
    (
        "Рекорд Тек Хаус",
        "techouse",
        &["тек хаус", "тех хаус", "tech house"],
        &["хаус", "электроника"],
        "techouse",
    ),
    (
        "Рекорд Басс Хаус",
        "jackin",
        &["басс хаус", "бас хаус", "bass house"],
        &["хаус", "электроника"],
        "jackin",
    ),
    (
        "Рекорд Афро Хаус",
        "afro",
        &["афро хаус", "afro house"],
        &["хаус", "электроника"],
        "afro",
    ),
    (
        "Рекорд Мелодик Техно",
        "melodic",
        &["мелодик техно", "мелодичное техно", "melodic techno"],
        &["техно", "электроника"],
        "melodic",
    ),
    (
        "Рекорд Дабстеп",
        "dub",
        &["дабстеп", "dubstep"],
        &["электроника"],
        "dub",
    ),
    (
        "Рекорд Ликвид Фанк",
        "liquidfunk",
        &["ликвид фанк", "ликвид", "liquid funk"],
        &["днб", "электроника"],
        "liquidfunk",
    ),
    (
        "Рекорд Драм н бейс классика",
        "drumhits",
        &["днб классика", "драм н бейс классика", "dnb classics"],
        &["днб", "электроника"],
        "drumhits",
    ),
    (
        "Рекорд Брейкс",
        "brks",
        &["брейкс", "брейки", "breaks"],
        &["электроника"],
        "brks",
    ),
    (
        "Рекорд Гоа Пси",
        "goa",
        &["гоа", "пси транс", "пситранс", "goa", "psy trance"],
        &["транс", "электроника"],
        "goa",
    ),
    (
        "Рекорд Аплифтинг",
        "uplift",
        &["аплифтинг", "uplifting"],
        &["транс", "электроника"],
        "uplift",
    ),
    (
        "Рекорд Хард Басс",
        "hbass",
        &["хард басс", "хардбасс", "hard bass"],
        &["электроника"],
        "hbass",
    ),
    (
        "Рекорд Трэп",
        "trap",
        &["трэп", "треп", "trap"],
        &["рэп", "электроника"],
        "trap",
    ),
    (
        "Рекорд Рейв FM",
        "rave",
        &["рейв", "рейв фм", "rave", "rave fm"],
        &["электроника"],
        "rave",
    ),
    (
        "Рекорд Евроданс",
        "eurodance",
        &["евроданс", "eurodance"],
        &["хиты"],
        "eurodance",
    ),
    (
        "Рекорд Диско Фанк",
        "discofunk",
        &["диско", "диско фанк", "disco funk"],
        &["хиты"],
        "discofunk",
    ),
    (
        "Рекорд Мэшап",
        "mashup",
        &["мэшап", "мешап", "mashup"],
        &["хиты", "электроника"],
        "mashup",
    ),
    (
        "Рекорд Пати 24/7",
        "party",
        &["пати", "вечеринка", "party"],
        &["хиты"],
        "party",
    ),
    (
        "Рекорд 80-х",
        "1980",
        &["80-х", "восьмидесятые", "дискотека 80", "рекорд 80"],
        &["хиты"],
        "1980",
    ),
    (
        "Рекорд 00-х",
        "2000",
        &["00-х", "нулевые", "двухтысячные", "рекорд 2000"],
        &["хиты"],
        "2000",
    ),
    (
        "Рекорд 10-х",
        "2010",
        &["10-х", "десятые", "рекорд 2010"],
        &["хиты"],
        "2010",
    ),
    (
        "Русское золото",
        "russiangold",
        &["русское золото", "russian gold"],
        &["хиты", "русское"],
        "russiangold",
    ),
    (
        "Нафталин FM",
        "naft",
        &["нафталин", "нафталин фм"],
        &["хиты", "русское"],
        "naft",
    ),
    (
        "Медляк FM",
        "mdl",
        &["медляк", "медляки", "медляк фм"],
        &["хиты"],
        "mdl",
    ),
    (
        "Гоп FM",
        "gop",
        &["гоп фм", "гоп"],
        &["русское"],
        "gop",
    ),
    (
        "Руки Вверх!",
        "rv",
        &["руки вверх"],
        &["хиты", "русское"],
        "rv",
    ),
    (
        "Колбасный цех",
        "pump",
        &["колбасный цех"],
        &["электроника"],
        "pump",
    ),
    (
        "Веснушка FM",
        "deti",
        &["веснушка", "детское радио", "детские песни"],
        &["детское"],
        "deti",
    ),
    (
        "Симфония FM",
        "symph",
        &["симфония", "симфония фм", "классика"],
        &["чилл"],
        "symph",
    ),
    (
        "Русское Радио",
        "https://rusradio.hostingradio.ru/rusradio96.aacp",
        &["русское", "russkoe radio"],
        &["хиты", "русское"],
        "rusradio",
    ),
    (
        "DFM",
        "https://dfm.hostingradio.ru/dfm96.aacp",
        &["дфм", "ди фм", "dfm"],
        &["хиты", "электроника"],
        "dfm",
    ),
    (
        "Маяк",
        "https://icecast-vgtrk.cdnvideo.ru/mayakfm_mp3_192kbps",
        &["маяк", "mayak"],
        &["новости"],
        "mayak",
    ),
    (
        "Вести ФМ",
        "https://icecast-vgtrk.cdnvideo.ru/vestifm_mp3_192kbps",
        &["вести", "вести фм", "новости"],
        &["новости"],
        "vestifm",
    ),
    (
        "SomaFM Groove Salad",
        "https://ice2.somafm.com/groovesalad-128-mp3",
        &["грув салат", "сома", "groove salad", "somafm"],
        &["чилл", "калифорния"],
        "somafm_groovesalad",
    ),
    (
        "Radio Paradise",
        "https://stream.radioparadise.com/aac-320",
        &["парадайз", "радио парадайз", "paradise"],
        &["инди", "калифорния"],
        "radioparadise",
    ),
    // --- Калифорния: Лос-Анджелес и SoCal ---
    (
        "KCRW 89.9 FM",
        "https://streams.kcrw.com/kcrw_mp3",
        &["kcrw", "кцрв", "санта моника"],
        &["инди", "новости", "калифорния"],
        "kcrw_live",
    ),
    (
        "KCRW Eclectic24",
        "https://streams.kcrw.com/e24_mp3",
        &["eclectic 24", "eclectic24", "эклектик", "эклектик 24"],
        &["инди", "электроника", "калифорния"],
        "kcrw_e24",
    ),
    (
        "102.7 KIIS FM",
        "https://stream.revma.ihrhls.com/zc185",
        &["kiis", "kiis fm", "кисс фм", "102.7"],
        &["хиты", "калифорния"],
        "kiis_fm",
    ),
    (
        "KOST 103.5",
        "https://stream.revma.ihrhls.com/zc193",
        &["kost", "kost 103.5", "кост"],
        &["хиты", "калифорния"],
        "kost_1035",
    ),
    (
        "106.7 KROQ",
        "https://live.amperwave.net/direct/audacy-kroqfmaac-imc",
        &["kroq", "к рок", "кей рок", "106.7"],
        &["рок", "калифорния"],
        "kroq_1067",
    ),
    (
        "K-EARTH 101",
        "https://live.amperwave.net/direct/audacy-krthfmaac-imc",
        &["k-earth", "kearth", "krth", "кей эрс"],
        &["хиты", "калифорния"],
        "kearth_101",
    ),
    (
        "93.1 JACK FM",
        "https://live.amperwave.net/direct/audacy-kcbsfmaac-imc",
        &["jack fm", "джек фм", "93.1"],
        &["хиты", "рок", "калифорния"],
        "jack_931",
    ),
    (
        "95.5 KLOS",
        "https://playerservices.streamtheworld.com/api/livestream-redirect/KLOSFM.mp3",
        &["klos", "клос", "95.5"],
        &["рок", "калифорния"],
        "klos_955",
    ),
    (
        "93.5 KDAY",
        "https://playerservices.streamtheworld.com/api/livestream-redirect/KDAYFM.mp3",
        &["kday", "кей дей", "93.5", "хип хоп лос анджелес"],
        &["хип-хоп", "калифорния"],
        "kday_935",
    ),
    (
        "Classical KUSC 91.5",
        "https://playerservices.streamtheworld.com/api/livestream-redirect/KUSCMP256.mp3",
        &["kusc", "классика калифорния", "classical california", "91.5"],
        &["классика", "калифорния"],
        "kusc_915",
    ),
    (
        "KJazz 88.1 FM",
        "https://streaming.live365.com/a49833",
        &["kjazz", "kkjz", "кей джаз", "джаз лос анджелес", "88.1"],
        &["джаз", "калифорния"],
        "kjazz_881",
    ),
    (
        "LAist 89.3 (KPCC)",
        "https://laist.streamguys1.com/kpcc-mp3",
        &["laist", "kpcc", "эл эй ист", "новости лос анджелес", "89.3"],
        &["новости", "калифорния"],
        "laist_893",
    ),
    (
        "KNX News 97.1",
        "https://live.amperwave.net/direct/audacy-knxamaac-imc",
        &["knx", "knx news", "кей эн икс", "97.1"],
        &["новости", "калифорния"],
        "knx_971",
    ),
    (
        "dublab",
        "https://dublab.out.airtime.pro/dublab_a",
        &["dublab", "даблаб", "даб лаб"],
        &["электроника", "инди", "калифорния"],
        "dublab",
    ),
    // --- Калифорния: Сан-Франциско и Bay Area ---
    (
        "KQED 88.5 FM",
        "https://streams.kqed.org/kqedradio",
        &["kqed", "новости сан франциско", "88.5"],
        &["новости", "калифорния"],
        "kqed_885",
    ),
    (
        "KCBS All News 106.9",
        "https://live.amperwave.net/direct/audacy-kcbsamaac-imc",
        &["kcbs", "kcbs news", "106.9"],
        &["новости", "калифорния"],
        "kcbs_1069",
    ),
    (
        "Live 105 (105.3 FM)",
        "https://live.amperwave.net/direct/audacy-kitsfmaac-imc",
        &["live 105", "лайв 105", "kits", "105.3"],
        &["рок", "калифорния"],
        "live_105",
    ),
    (
        "96.5 KOIT",
        "https://playerservices.streamtheworld.com/api/livestream-redirect/KOITFM.mp3",
        &["koit", "койт", "96.5"],
        &["хиты", "калифорния"],
        "koit_965",
    ),
    (
        "102.9 KBLX",
        "https://playerservices.streamtheworld.com/api/livestream-redirect/KBLXFM.mp3",
        &["kblx", "102.9"],
        &["хип-хоп", "калифорния"],
        "kblx_1029",
    ),
    (
        "KCSM Jazz 91.1",
        "https://ice7.securenetsystems.net/KCSM2",
        &["kcsm", "джаз 91", "джаз сан франциско", "91.1"],
        &["джаз", "калифорния"],
        "kcsm_911",
    ),
    (
        "KALW 91.7 FM",
        "https://kalw-live.streamguys1.com/kalw",
        &["kalw", "91.7"],
        &["инди", "новости", "калифорния"],
        "kalw_917",
    ),
    // --- Калифорния: Сан-Диего, Монтерей и Сакраменто ---
    (
        "91X (91.1 FM)",
        "https://playerservices.streamtheworld.com/api/livestream-redirect/XTRAFM.mp3",
        &["91x", "91 икс", "сан диего рок"],
        &["рок", "калифорния"],
        "91x_sd",
    ),
    (
        "Jazz 88.3 (KSDS)",
        "https://ksds-ice.streamguys1.com/ksds.mp3",
        &["jazz 88.3", "ksds", "джаз 88", "джаз сан диего"],
        &["джаз", "калифорния"],
        "ksds_883",
    ),
    (
        "KPBS 89.5 FM",
        "https://kpbs.streamguys1.com/kpbs-mp3",
        &["kpbs", "новости сан диего", "89.5"],
        &["новости", "калифорния"],
        "kpbs_895",
    ),
    (
        "SmoothJazz.com",
        "https://smoothjazz.cdnstream1.com/2585_128.mp3",
        &["smooth jazz", "смуз джаз", "монтерей"],
        &["джаз", "чилл", "калифорния"],
        "smoothjazz_monterey",
    ),
    (
        "CapRadio 90.9",
        "https://playerservices.streamtheworld.com/api/livestream-redirect/KXJZ.mp3",
        &["capradio", "капрадио", "сакраменто", "90.9"],
        &["новости", "калифорния"],
        "capradio_news",
    ),
];

/// Вшитые логотипы встроенных станций (`dotvoice/web/logos/*.webp`, 96×96).
const LOGOS: &[(&str, &[u8])] = &[
    ("rr_main", include_bytes!("../web/logos/rr_main.webp")),
    ("deep", include_bytes!("../web/logos/deep.webp")),
    ("progr", include_bytes!("../web/logos/progr.webp")),
    ("tm", include_bytes!("../web/logos/tm.webp")),
    ("techno", include_bytes!("../web/logos/techno.webp")),
    ("trancehits", include_bytes!("../web/logos/trancehits.webp")),
    ("asot", include_bytes!("../web/logos/asot.webp")),
    ("teo", include_bytes!("../web/logos/teo.webp")),
    ("chil", include_bytes!("../web/logos/chil.webp")),
    ("mini", include_bytes!("../web/logos/mini.webp")),
    ("ambient", include_bytes!("../web/logos/ambient.webp")),
    ("ps", include_bytes!("../web/logos/ps.webp")),
    ("neurofunk", include_bytes!("../web/logos/neurofunk.webp")),
    ("fut", include_bytes!("../web/logos/fut.webp")),
    ("synth", include_bytes!("../web/logos/synth.webp")),
    ("lofi", include_bytes!("../web/logos/lofi.webp")),
    ("vip", include_bytes!("../web/logos/vip.webp")),
    ("rus", include_bytes!("../web/logos/rus.webp")),
    ("phonk", include_bytes!("../web/logos/phonk.webp")),
    ("sd90", include_bytes!("../web/logos/sd90.webp")),
    ("rmx", include_bytes!("../web/logos/rmx.webp")),
    ("mix", include_bytes!("../web/logos/mix.webp")),
    ("russianhits", include_bytes!("../web/logos/russianhits.webp")),
    ("gold", include_bytes!("../web/logos/gold.webp")),
    ("bighits", include_bytes!("../web/logos/bighits.webp")),
    ("rock", include_bytes!("../web/logos/rock.webp")),
    ("rap", include_bytes!("../web/logos/rap.webp")),
    ("club", include_bytes!("../web/logos/club.webp")),
    ("househits", include_bytes!("../web/logos/househits.webp")),
    ("houseclss", include_bytes!("../web/logos/houseclss.webp")),
    ("techouse", include_bytes!("../web/logos/techouse.webp")),
    ("jackin", include_bytes!("../web/logos/jackin.webp")),
    ("afro", include_bytes!("../web/logos/afro.webp")),
    ("melodic", include_bytes!("../web/logos/melodic.webp")),
    ("dub", include_bytes!("../web/logos/dub.webp")),
    ("liquidfunk", include_bytes!("../web/logos/liquidfunk.webp")),
    ("drumhits", include_bytes!("../web/logos/drumhits.webp")),
    ("brks", include_bytes!("../web/logos/brks.webp")),
    ("goa", include_bytes!("../web/logos/goa.webp")),
    ("uplift", include_bytes!("../web/logos/uplift.webp")),
    ("hbass", include_bytes!("../web/logos/hbass.webp")),
    ("trap", include_bytes!("../web/logos/trap.webp")),
    ("rave", include_bytes!("../web/logos/rave.webp")),
    ("eurodance", include_bytes!("../web/logos/eurodance.webp")),
    ("discofunk", include_bytes!("../web/logos/discofunk.webp")),
    ("mashup", include_bytes!("../web/logos/mashup.webp")),
    ("party", include_bytes!("../web/logos/party.webp")),
    ("1980", include_bytes!("../web/logos/1980.webp")),
    ("2000", include_bytes!("../web/logos/2000.webp")),
    ("2010", include_bytes!("../web/logos/2010.webp")),
    ("russiangold", include_bytes!("../web/logos/russiangold.webp")),
    ("naft", include_bytes!("../web/logos/naft.webp")),
    ("mdl", include_bytes!("../web/logos/mdl.webp")),
    ("gop", include_bytes!("../web/logos/gop.webp")),
    ("rv", include_bytes!("../web/logos/rv.webp")),
    ("pump", include_bytes!("../web/logos/pump.webp")),
    ("deti", include_bytes!("../web/logos/deti.webp")),
    ("symph", include_bytes!("../web/logos/symph.webp")),
    ("rusradio", include_bytes!("../web/logos/rusradio.webp")),
    ("dfm", include_bytes!("../web/logos/dfm.webp")),
    ("mayak", include_bytes!("../web/logos/mayak.webp")),
    ("vestifm", include_bytes!("../web/logos/vestifm.webp")),
    (
        "somafm_groovesalad",
        include_bytes!("../web/logos/somafm_groovesalad.webp"),
    ),
    (
        "radioparadise",
        include_bytes!("../web/logos/radioparadise.webp"),
    ),
    ("kcrw_live", include_bytes!("../web/logos/kcrw_live.webp")),
    ("kcrw_e24", include_bytes!("../web/logos/kcrw_e24.webp")),
    ("kiis_fm", include_bytes!("../web/logos/kiis_fm.webp")),
    ("kost_1035", include_bytes!("../web/logos/kost_1035.webp")),
    ("kroq_1067", include_bytes!("../web/logos/kroq_1067.webp")),
    ("kearth_101", include_bytes!("../web/logos/kearth_101.webp")),
    ("jack_931", include_bytes!("../web/logos/jack_931.webp")),
    ("klos_955", include_bytes!("../web/logos/klos_955.webp")),
    ("kday_935", include_bytes!("../web/logos/kday_935.webp")),
    ("kusc_915", include_bytes!("../web/logos/kusc_915.webp")),
    ("kjazz_881", include_bytes!("../web/logos/kjazz_881.webp")),
    ("laist_893", include_bytes!("../web/logos/laist_893.webp")),
    ("knx_971", include_bytes!("../web/logos/knx_971.webp")),
    ("dublab", include_bytes!("../web/logos/dublab.webp")),
    ("kqed_885", include_bytes!("../web/logos/kqed_885.webp")),
    ("kcbs_1069", include_bytes!("../web/logos/kcbs_1069.webp")),
    ("live_105", include_bytes!("../web/logos/live_105.webp")),
    ("koit_965", include_bytes!("../web/logos/koit_965.webp")),
    ("kblx_1029", include_bytes!("../web/logos/kblx_1029.webp")),
    ("kcsm_911", include_bytes!("../web/logos/kcsm_911.webp")),
    ("kalw_917", include_bytes!("../web/logos/kalw_917.webp")),
    ("91x_sd", include_bytes!("../web/logos/91x_sd.webp")),
    ("ksds_883", include_bytes!("../web/logos/ksds_883.webp")),
    ("kpbs_895", include_bytes!("../web/logos/kpbs_895.webp")),
    (
        "smoothjazz_monterey",
        include_bytes!("../web/logos/smoothjazz_monterey.webp"),
    ),
    (
        "capradio_news",
        include_bytes!("../web/logos/capradio_news.webp"),
    ),
];

fn expand_url(raw: &str) -> String {
    if raw.starts_with("http") {
        raw.to_string()
    } else {
        format!("{RECORD}{raw}96.aacp")
    }
}

/// Встроенный список станций.
pub fn builtin() -> Vec<Station> {
    BUILTIN
        .iter()
        .map(|(name, url, aliases, tags, _)| Station {
            name: name.to_string(),
            url: expand_url(url),
            aliases: aliases.iter().map(|a| a.to_string()).collect(),
            tags: tags.iter().map(|t| t.to_string()).collect(),
        })
        .collect()
}

/// Относительный путь к вшитому логотипу станции (если станция есть в `BUILTIN`).
pub fn logo_path(url: &str, name: &str) -> Option<String> {
    let u = url.trim();
    let n = name.trim().to_lowercase();
    BUILTIN
        .iter()
        .find(|(bn, bu, _, _, _)| expand_url(bu) == u || bn.to_lowercase() == n)
        .map(|(_, _, _, _, slug)| format!("logos/{slug}.webp"))
}

/// Байты вшитого логотипа по имени файла (`<slug>.webp`).
pub fn logo_bytes(file: &str) -> Option<&'static [u8]> {
    let slug = file.strip_suffix(".webp")?;
    LOGOS.iter().find(|(s, _)| *s == slug).map(|(_, b)| *b)
}

/// Ссылка годится для колонки: http(s), не HLS.
pub fn check_url(url: &str) -> Result<()> {
    let u = url.trim();
    if !(u.starts_with("http://") || u.starts_with("https://")) {
        bail!("ссылка должна начинаться с http:// или https://");
    }
    let path = u.split(['?', '#']).next().unwrap_or(u).to_lowercase();
    if path.trim_end_matches('/').ends_with(".m3u8") {
        bail!("HLS (m3u8) колонка не играет, нужна прямая ссылка на поток");
    }
    Ok(())
}

/// Хост ссылки — не место для потока: loopback, link-local (169.254.x.x,
/// облачные метаданные), 0.0.0.0, multicast, localhost. С `lan` ещё и
/// адреса домашней сети: так проверяется то, что пришло из чужого каталога.
/// Имена не резолвятся: защита от ссылок, а не от DNS-подмены.
pub fn host_blocked(url: &str, lan: bool) -> bool {
    use std::net::IpAddr;
    let Ok(u) = reqwest::Url::parse(url.trim()) else {
        return true;
    };
    let Some(h) = u.host_str() else {
        return true;
    };
    let ip = match h.trim_start_matches('[').trim_end_matches(']').parse::<IpAddr>() {
        Ok(IpAddr::V6(a)) => match a.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(a),
        },
        Ok(ip) => ip,
        Err(_) => {
            let d = h.trim_end_matches('.').to_ascii_lowercase();
            return d == "localhost" || d.ends_with(".localhost") || (lan && d.ends_with(".local"));
        }
    };
    match ip {
        IpAddr::V4(a) => {
            a.is_loopback()
                || a.is_link_local()
                || a.is_unspecified()
                || a.is_multicast()
                || a.is_broadcast()
                || (lan && (a.is_private() || a.octets()[0] == 100 && (a.octets()[1] & 0xc0) == 64))
        }
        IpAddr::V6(a) => {
            let seg = a.segments()[0];
            a.is_loopback()
                || a.is_unspecified()
                || a.is_multicast()
                || (seg & 0xffc0) == 0xfe80
                || (lan && (seg & 0xfe00) == 0xfc00)
        }
    }
}

/// Проверить список станций со страницы.
pub fn check_list(list: &[Station]) -> Result<()> {
    if list.len() > 200 {
        bail!("не больше 200 станций");
    }
    let mut seen = std::collections::HashSet::new();
    for s in list {
        let name = s.name.trim();
        if name.is_empty() || name.chars().count() > 80 {
            bail!("имя станции: от 1 до 80 знаков");
        }
        if !seen.insert(name.to_lowercase()) {
            bail!("станция «{name}» дважды");
        }
        check_url(&s.url).map_err(|e| anyhow::anyhow!("{name}: {e}"))?;
        if s.aliases.len() > 20 || s.aliases.iter().any(|a| a.chars().count() > 60) {
            bail!("{name}: синонимов не больше 20, каждый до 60 знаков");
        }
        if s.tags.len() > 10 || s.tags.iter().any(|t| t.chars().count() > 30) {
            bail!("{name}: тегов не больше 10, каждый до 30 знаков");
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- каталог

/// Станция из каталога radio-browser.info.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Found {
    pub name: String,
    pub url: String,
    pub codec: String,
    pub bitrate: u32,
    pub country: String,
    pub tags: String,
    pub uuid: String,
    /// Сервер каталога, который ответил.
    #[serde(skip)]
    pub server: String,
}

#[derive(Deserialize)]
struct Raw {
    #[serde(default)]
    stationuuid: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    url_resolved: String,
    #[serde(default)]
    codec: String,
    #[serde(default)]
    bitrate: u32,
    #[serde(default)]
    hls: u8,
    #[serde(default)]
    country: String,
    #[serde(default)]
    tags: String,
}

/// Слова-связки, которые не входят в имя станции или жанр.
const FILLER: &[&str] = &[
    "радио",
    "радиостанцию",
    "радиостанция",
    "станцию",
    "станция",
    "волну",
    "волна",
    "какое",
    "какую",
    "какой",
    "нибудь",
    "что",
    "то",
    "мне",
    "пожалуйста",
    "музыку",
    "музыка",
    "radio",
    "station",
    "some",
    "music",
];

/// Русские названия жанров -> тег каталога.
const GENRES: &[(&str, &str)] = &[
    ("техно", "techno"),
    ("транс", "trance"),
    ("дип хаус", "deep house"),
    ("хаус", "house"),
    ("джаз", "jazz"),
    ("блюз", "blues"),
    ("рок", "rock"),
    ("метал", "metal"),
    ("поп", "pop"),
    ("классика", "classical"),
    ("классическую", "classical"),
    ("классическая", "classical"),
    ("эмбиент", "ambient"),
    ("амбиент", "ambient"),
    ("чилаут", "chillout"),
    ("лаунж", "lounge"),
    ("электроника", "electronic"),
    ("электронику", "electronic"),
    ("электронную", "electronic"),
    ("электронная", "electronic"),
    ("диско", "disco"),
    ("регги", "reggae"),
    ("рэп", "hip-hop"),
    ("хип хоп", "hip-hop"),
    ("драм н бейс", "drum and bass"),
    ("драмнбейс", "drum and bass"),
    ("дабстеп", "dubstep"),
    ("фонк", "phonk"),
    ("лоу фай", "lofi"),
    ("шансон", "chanson"),
    ("кантри", "country"),
    ("фолк", "folk"),
    ("соул", "soul"),
    ("фанк", "funk"),
    ("ретро", "retro"),
    ("релакс", "relax"),
    ("медитация", "meditation"),
    ("синтвейв", "synthwave"),
    ("хардстайл", "hardstyle"),
    ("минимал", "minimal"),
    ("прогрессив", "progressive"),
    ("новости", "news"),
    ("детское", "children"),
    ("восьмидесятые", "80s"),
    ("девяностые", "90s"),
];

/// Слова запроса без связок, после `media::norm`.
pub fn words(q: &str) -> Vec<String> {
    crate::media::norm(q)
        .split(' ')
        .filter(|w| !w.is_empty() && !FILLER.contains(w))
        .map(String::from)
        .collect()
}

/// Что искать в каталоге: имя (или None) и тег жанра (или None).
pub fn catalog_query(q: &str) -> (Option<String>, Option<String>) {
    let w = words(q);
    let text = w.join(" ");
    let mut tag = None;
    let mut rest = text.clone();
    // Длинные жанры первыми: «дип хаус» раньше «хаус».
    let mut g: Vec<&(&str, &str)> = GENRES.iter().collect();
    g.sort_by_key(|(ru, _)| std::cmp::Reverse(ru.len()));
    for (ru, en) in g {
        let hit = format!(" {text} ").find(&format!(" {ru} "));
        if hit.is_some() {
            tag = Some(en.to_string());
            rest = format!(" {text} ")
                .replacen(&format!(" {ru} "), " ", 1)
                .trim()
                .to_string();
            break;
        }
    }
    if tag.is_none() && w.len() == 1 && w[0].is_ascii() {
        // «play some jazz»: одно латинское слово — и имя, и жанр.
        return (Some(text.clone()), Some(text));
    }
    let name = (!rest.is_empty()).then(|| if tag.is_some() { text } else { rest });
    (name, tag)
}

/// Простая латиница для имён: «наше» -> «nashe».
pub fn translit(s: &str) -> String {
    let mut o = String::new();
    for c in s.chars() {
        let t = match c {
            'а' => "a",
            'б' => "b",
            'в' => "v",
            'г' => "g",
            'д' => "d",
            'е' | 'ё' | 'э' => "e",
            'ж' => "zh",
            'з' => "z",
            'и' => "i",
            'й' | 'ы' => "y",
            'к' => "k",
            'л' => "l",
            'м' => "m",
            'н' => "n",
            'о' => "o",
            'п' => "p",
            'р' => "r",
            'с' => "s",
            'т' => "t",
            'у' => "u",
            'ф' => "f",
            'х' => "h",
            'ц' => "ts",
            'ч' => "ch",
            'ш' => "sh",
            'щ' => "sch",
            'ъ' | 'ь' => "",
            'ю' => "yu",
            'я' => "ya",
            c => {
                o.push(c);
                continue;
            }
        };
        o.push_str(t);
    }
    o
}

fn playable(r: &Raw) -> bool {
    let codec = r.codec.to_uppercase();
    let url = if r.url_resolved.is_empty() {
        &r.url
    } else {
        &r.url_resolved
    };
    r.hls == 0
        && matches!(codec.as_str(), "MP3" | "AAC" | "AAC+" | "OGG")
        && check_url(url).is_ok()
        // Каталог правят посторонние: адрес в домашней сети оттуда не нужен.
        && !host_blocked(url, true)
}

/// Разобрать ответ /json/stations/search: только то, что играет колонка.
pub fn parse_search(body: &[u8], limit: usize) -> Result<Vec<Found>> {
    let raw: Vec<Raw> = serde_json::from_slice(body)?;
    let mut out: Vec<Found> = vec![];
    for r in raw.into_iter().filter(playable) {
        let url = if r.url_resolved.is_empty() {
            r.url
        } else {
            r.url_resolved
        };
        if out.iter().any(|f| f.url == url) {
            continue;
        }
        out.push(Found {
            name: r.name.trim().to_string(),
            url,
            codec: r.codec,
            bitrate: r.bitrate,
            country: r.country,
            tags: r.tags,
            uuid: r.stationuuid,
            server: String::new(),
        });
        if out.len() >= limit {
            break;
        }
    }
    Ok(out)
}

async fn search_one(
    http: &reqwest::Client,
    server: &str,
    param: &str,
    value: &str,
    limit: usize,
) -> Result<Vec<Found>> {
    let url = format!("{}/json/stations/search", server.trim_end_matches('/'));
    let req = http.get(&url).query(&[
        (param, value),
        ("hidebroken", "true"),
        ("order", "clickcount"),
        ("reverse", "true"),
        ("limit", "60"),
    ]);
    let r = tokio::time::timeout(Duration::from_secs(6), async {
        let r = req.send().await?.error_for_status()?;
        anyhow::Ok(r.bytes().await?)
    })
    .await
    .map_err(|_| anyhow::anyhow!("каталог {server}: нет ответа за 6 с"))??;
    let mut v = parse_search(&r, limit)?;
    for f in &mut v {
        f.server = server.to_string();
    }
    Ok(v)
}

/// Поиск по каталогу: первый сервер, который ответил. Порядок попыток:
/// имя, жанр, имя латиницей.
pub async fn search(
    http: &reqwest::Client,
    servers: &[String],
    query: &str,
    limit: usize,
) -> Result<Vec<Found>> {
    let (name, tag) = catalog_query(query);
    let mut tries: Vec<(&str, String)> = vec![];
    if let Some(n) = &name {
        tries.push(("name", n.clone()));
    }
    if let Some(t) = &tag {
        tries.push(("tag", t.clone()));
    }
    if let Some(n) = &name
        && !n.is_ascii()
    {
        tries.push(("name", translit(n)));
    }
    if tries.is_empty() {
        return Ok(vec![]);
    }
    let mut last = anyhow::anyhow!("нет серверов каталога");
    for server in servers {
        let mut answered = false;
        for (param, value) in &tries {
            match search_one(http, server, param, value, limit).await {
                Ok(v) if !v.is_empty() => return Ok(v),
                Ok(_) => answered = true,
                Err(e) => {
                    last = e;
                    break;
                }
            }
        }
        if answered {
            return Ok(vec![]);
        }
    }
    Err(last)
}

/// Отметка «станцию включили» в каталоге (так просит radio-browser.info).
pub fn click(http: &reqwest::Client, f: &Found) {
    if f.uuid.is_empty() || f.server.is_empty() {
        return;
    }
    let url = format!("{}/json/url/{}", f.server.trim_end_matches('/'), f.uuid);
    let http = http.clone();
    tokio::spawn(async move {
        let _ = tokio::time::timeout(Duration::from_secs(5), http.get(url).send()).await;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_list_is_valid() {
        let l = builtin();
        assert_eq!(l.len(), 90);
        check_list(&l).unwrap();
        assert!(l.iter().all(|s| !s.url.contains(".m3u8")));
        assert!(l.iter().all(|s| {
            logo_path(&s.url, &s.name)
                .and_then(|p| p.strip_prefix("logos/").and_then(logo_bytes))
                .is_some_and(|b| !b.is_empty())
        }));
        assert_eq!(
            l[0].url,
            "https://radiorecord.hostingradio.ru/rr_main96.aacp"
        );
    }

    #[test]
    fn query_split() {
        assert_eq!(
            catalog_query("какое-нибудь техно"),
            (None, Some("techno".into()))
        );
        assert_eq!(
            catalog_query("радио дип хаус"),
            (None, Some("deep house".into()))
        );
        assert_eq!(catalog_query("наше радио"), (Some("наше".into()), None));
        assert_eq!(
            catalog_query("рекорд транс"),
            (Some("рекорд транс".into()), Some("trance".into()))
        );
        assert_eq!(
            catalog_query("jazz"),
            (Some("jazz".into()), Some("jazz".into()))
        );
        assert_eq!(catalog_query("радио"), (None, None));
        assert_eq!(translit("наше"), "nashe");
    }

    #[test]
    fn search_filter() {
        let body = br#"[
            {"stationuuid":"a","name":" Techno One ","url":"http://x/p.pls","url_resolved":"http://x/one","codec":"MP3","bitrate":128,"hls":0,"country":"DE","tags":"techno"},
            {"stationuuid":"b","name":"HLS","url":"https://x/live.m3u8","url_resolved":"https://x/live.m3u8","codec":"AAC","bitrate":64,"hls":1},
            {"stationuuid":"c","name":"Dup","url":"http://x/one","url_resolved":"http://x/one","codec":"MP3","hls":0},
            {"stationuuid":"d","name":"Flac","url":"http://x/f","codec":"FLAC","hls":0},
            {"stationuuid":"e","name":"Two","url":"https://y/two","url_resolved":"","codec":"AAC+","hls":0}
        ]"#;
        let v = parse_search(body, 10).unwrap();
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].name, "Techno One");
        assert_eq!(v[0].url, "http://x/one");
        assert_eq!(v[1].url, "https://y/two");
        assert_eq!(parse_search(body, 1).unwrap().len(), 1);
    }

    #[test]
    fn url_rules() {
        assert!(check_url("https://a/b.aacp").is_ok());
        assert!(check_url("https://a/b.m3u8?x=1").is_err());
        assert!(check_url("ftp://a").is_err());
        assert!(check_url("https://a/b.m3u8/").is_err());
        assert!(host_blocked("http://127.0.0.1:7701/api", false));
        assert!(host_blocked("http://169.254.169.254/latest", false));
        assert!(host_blocked("http://[::ffff:127.0.0.1]/x", false));
        assert!(host_blocked("http://localhost/x", false));
        // Свой поток в домашней сети вписать можно, из каталога — нет.
        assert!(!host_blocked("http://192.168.1.10:8000/live", false));
        assert!(host_blocked("http://192.168.1.10:8000/live", true));
        assert!(!host_blocked("https://stream.example.com/live", true));
        let dup = vec![
            Station {
                name: "A".into(),
                url: "http://a".into(),
                aliases: vec![],
                tags: vec![],
            },
            Station {
                name: "a".into(),
                url: "http://b".into(),
                aliases: vec![],
                tags: vec![],
            },
        ];
        assert!(check_list(&dup).is_err());
        let too_many_tags = vec![Station {
            name: "B".into(),
            url: "http://b".into(),
            aliases: vec![],
            tags: (0..11).map(|i| format!("t{i}")).collect(),
        }];
        assert!(check_list(&too_many_tags).is_err());
    }
}
