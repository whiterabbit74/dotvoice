# Другие устройства, которые можно перепрошить как Echo Dot 2

Зачем: найти колонки и дисплеи, где можно получить root или свою прошивку и заменить ассистента своим (микрофоны, динамик, LED, кнопки), и понять, сколько работы перенести туда `dotvoice`. Данные на 2026-12-02. Только поиск, ничего не куплено.

## NOT DONE / NEEDS ATTENTION

1. Ничего не проверено руками. Всё ниже взято из репозиториев, форумов и статей.
2. Цены б/у — снимок активных объявлений eBay (не проданных) на 2026-12-02. Цены на Яндекс Станции и Xiaomi в США не искал: эти колонки в США почти не продаются.
3. XDA не открылся напрямую (ошибка сайта). Ветки XDA читал через пересказ статей и через одну копию страницы (Echo Show 5 2nd gen). Детали по Show 5 1st gen, Show 8 1st gen, Spot и Input — из статей и таблицы `echo-dot-assist`, не из первоисточника XDA.
4. Расхождение: `echo-dot-assist` пишет, что Echo Show 8 2nd gen (`athena`) работает ("serial-port unlock", без пайки). Хакадей (январь 2026) со слов R0rt1z2 и блог Derek Seaman (ответ в июле 2026) пишут, что 2nd gen не поддерживается. Не подтверждено.
5. Порты EchoMuse на Echo Dot 3, Echo 2 и Echo Show 8 — «в работе» по README EchoMuse; в его `boards.md` Dot 3 назван «first working port», но описания платы нет. Порт на Echo Show 5 1st gen (пользователь chris1) известен только из сообщения на форуме HA от 11 сентября 2026.
6. ОЗУ у Echo Dot 3, Echo 2, Echo Show 5 1st gen, Nest Hub 2 в источниках не нашёл.
7. `dotvoice` сейчас говорит только протоколом EchoMuse. Для устройств с другими прошивками (`echo-dot-assist`, LibreEcho, ESPHome) нужен новый адаптер. Оценка трудозатрат ниже — моя, не проверена.
8. Не нашёл рабочих публичных взломов для: Echo Dot 3 `crumpet`/с часами, Echo Dot 4/5, Echo 3/4, Echo Studio, Echo Show 5 3rd gen, Echo Show 8 2nd/3rd gen (кроме пайки к eMMC), Google Nest Mini/Audio с родной платой, Nest Hub 1st gen, Facebook Portal, Baidu Xiaodu, HomePod mini, Sonos (для владельцев).

## Коротко

Сначала проверь, что это не `crumpet`: у Echo Dot 3 две версии, и взломана только `donut` (модель D9N29T).

Ближе всего к нашему Echo Dot 2 — **Echo 2nd gen** (тот же MT8163, лучше динамик, но нужно вскрыть и подпаять USB) и **Echo Dot 3 `donut`** (новый MT8516, нужно вскрыть и подпаять провода к тестовым площадкам). Без пайки, только по USB, кроме Dot 2 взламываются **Echo Show 5 1st/2nd gen, Echo Show 8 1st gen и Echo Input**. У Google на родной плате рабочего взлома для колонок нет: вместо этого есть готовые платы-замены на ESP32-S3 (Home Mini 1st gen, Nest Mini 2nd gen).

## Таблица по практичности

Практичность = доступность в США × сложность × что реально работает × насколько близко к нашему `dotvoice`.

| # | Устройство (модель / кодовое имя) | Что взломано и кем | Метод, разборка | Что работает после | Железо | Цена б/у США | `dotvoice` |
|---|---|---|---|---|---|---|---|
| 1 | **Echo Dot 2nd gen** (RS03QR / `biscuit`) — у нас уже есть | Загрузчик: amonet-biscuit (R0rt1z2), утилита firebreak (bboe); прошивки EchoMuse, LibreEcho, echo-dot-assist [1][2][3][4] | micro-USB, без пайки; `--short` с вскрытием только для «кирпича» [2] | Микрофоны, AEC, LED, кнопки, динамик — через EchoMuse [1][4] | MT8163, 4×A53, 512 МБ (`HARDWARE.ru.md`) | ~$28 [20] | Работает (наш проект) |
| 2 | **Echo 2nd gen** (XC56PY / `radar`, `radar_puffin`) | LibreEcho: стабильный релиз `radar-puffin-v0.14.4`; echo-dot-assist: ✅; EchoMuse: порт в работе [3][4][1] | Вскрыть, подпаять USB к плате усилителя или pogo-адаптер, дальше fastboot + amonet [3][4] | LibreEcho: wake word, STT/TTS, AirPlay, мультирум, ESPHome-спутник [3]. echo-dot-assist: массив микрофонов Amazon, кольцо LED, кнопки, BT [5] | MT8163 [3]; плата микрофонов/LED общая с Dot 2 [6] | $15–38 (активные, без проданных) [21] | Тот же SoC и микрофонная плата. Если EchoMuse допишет порт — ноль работы. Сейчас — через адаптер к echo-dot-assist или LibreEcho |
| 3 | **Echo Dot 3rd gen 2018** (D9N29T / `donut`) | echo-dot-assist (JUL14N): ✅, только Fire OS 6574.1 [4][5]; EchoMuse: первый рабочий порт @shortgame11 [7]; LibreEcho: кандидат [3] | Вскрыть, провода на тестовые площадки (пайка или клипсы) [4][5]; на форуме — USB к TM3/TM4/TM5 [6] | Массив микрофонов и wake word Amazon, кольцо LED, кнопки, динамик, BT, мультирум [5] | MT8516, 4×A35, 8 ГБ eMMC, 4 микрофона, усилитель TAS2770 [8]; ОЗУ не нашёл | $13–24 без блока питания (активные) [22] | Другой SoC, но тоже ARMv8 с 32-битным режимом — бинарник armv7 должен запуститься (оценка). Ноль работы, если порт EchoMuse выйдет в репозиторий |
| 4 | **Echo Show 5 1st gen 2019** (H23K37 / `checkers`) | amonet fastbrick (R0rt1z2) + TWRP; LineageOS 18.1 (bengris32) [9][10][11]; echo-dot-assist: ✅ [4]; EchoMuse-порт chris1 (только форум) [6] | micro-USB, без разборки; Fire OS 6.5.7.1–6.5.7.4, не пускать в Wi-Fi до взлома [11] | LineageOS: экран, HA, View Assist; у читателей вылетал микрофон после перезагрузки [11] | MT8163 [9]; ОЗУ не нашёл | ~$40–50 [23] | Android-ядро. Наш статический бинарник с root запустится, но звук через Android (tinyalsa) — новый аудиослой. Или через echo-dot-assist |
| 5 | **Echo Show 5 2nd gen 2021** (C76N8S / `cronos`) | Тот же amonet (R0rt1z2), LineageOS 18.1 [12][11]; echo-dot-assist: ✅ [4] | USB, без разборки; Fire OS 6.5.5.0, 6.5.7.0 и новее [12] | TWRP, root, LineageOS; нет BROM USBDL — «кирпич» может быть навсегда [12] | MT8163 [12] | не искал | Как №4 |
| 6 | **Echo Show 8 1st gen 2019** (C7H6N3 / `crown`) | amonet (R0rt1z2), LineageOS 18.1 [10][11]; echo-dot-assist: ✅ [4]; EchoMuse: порт в работе [1] | USB, без разборки [11] | Как Show 5 | 1 ГБ ОЗУ, 8 ГБ [10] | б/у цены не нашёл; новые $139+ [24] | Как №4 |
| 7 | **Echo Input 2018** (C1125P / `cupcake`) | echo-dot-assist: ✅ [4]; рут на XDA [6] | micro-USB, без пайки [4] | Микрофоны, LED; **динамика нет**, только выход 3,5 мм [13] | MT8516, ~512 МБ (2×2 Гбит DDR3L), 4 ГБ eMMC, 4 микрофона [13] | новые $35–55 [25] | Как Dot 3, но звук на внешнюю колонку |
| 8 | **Echo Spot 2017** (`rook`) | amonet (R0rt1z2), LineageOS (bengris32) [9] | Не подтвердил (XDA не открылся) | LineageOS | не подтвердил | не искал | Как №4 |
| 9 | **Google Home Mini 1st gen** | Плата-замена MiciMike (ESP32-S3 + XMOS XU316), открытая (CERN-OHL-S) [14] | Разобрать, поставить плату; пайки нет, динамик по шлейфу [14] | 2 микрофона, 4 LED, кнопка mute, динамик Google [14] | ESP32-S3 240 МГц [14] | плата $85, отгрузка с ~1 октября 2026 [14] | Не Linux. `dotvoice` остаётся на сервере, нужен адаптер ESPHome API |
| 10 | **Google Nest Mini 2nd gen** | onju-v2: плата-замена «Onjuino» на ESP32-S3, MIT [15] | Разобрать, заказать плату в PCBWay [15] | Свои микрофон INMP441, усилитель MAX98357A, 6 LED, сенсор [15] | ESP32-S3, 2 МБ PSRAM [15] | плата — цену не нашёл | Не Linux. Адаптер под их UDP-протокол |
| 11 | **Яндекс Станции** (Мини 1/2/3, Лайт 1/2, Миди, Макс, Станция 1/2/3 и др.) | hackalice.me, YAM, BetterYAM, Alisa Voice; root через подмену DNS и слабые сертификаты eMudhra, Яндекс закрыл 21–23.10.2026, сброс возвращает старую прошивку [16][17] | В основном без разборки, на части моделей нужна заводская прошивка; Мини 1 — образ по USB [16] | Подсветка, кнопки, громкость; сторонние нейросети (Alisa Voice — ChatGPT Voice) [17] | Лайт 1: A113X, ~244 МБ (`HARDWARE.ru.md`) | в США почти не продаются | Станция Лайт уже работает с agent-bridge. Под Echo-протокол не подходит |
| 12 | **Xiaomi Xiaoai** LX06, L06A, LX01, L09A | xiaoai-patch (duhow): своя rootfs, Porcupine + Whisper, HA [18] | Без пайки: снять rootfs по сети, собрать в Docker, прошить; UART — на случай восстановления [18] | Голосовой ассистент HA, MPD, Snapcast, Shairport [18] | SoC не указан | в США редкость | Linux, можно, но рынок Китая |
| 13 | **Lenovo Smart Clock 2** | ThomasPrior: mtkclient + Magisk [19] | pogo-пины к площадкам, USB [19] | Android с root, HA-дисплей; про микрофоны не сказано [19] | MediaTek (по утилитам) | не искал | Android, как №4 |
| 14 | **Nest Hub 2nd gen** (`elaine`) | fredericb: переполнение стека в U-Boot через USB-накопитель (Pico), Ubuntu 22.04 [26] | Снять крышку снизу, USB; уязвимые сборки до декабря 2021, после — закрыто OTA [26][27] | Ubuntu с тачскрином; звук и микрофоны не описаны [26] | S905D3G [26] | не искал | Только на старой прошивке, звук не готов |
| 15 | **Fire TV Cube** 1st gen (2018) / 3rd gen (2022) | 1st: FireFU через HDMI (Exploitee.rs) [28]; 3rd: CVE-2022-38181, Magisk, TWRP (Pro-me3us) [29] | Без разборки | Root Android, CoreELEC; про микрофоны не сказано | Amlogic | не искал | Это ТВ-приставка, не колонка |
| 16 | **Echo Show 8 3rd gen** (`rhodes`) | Vowed (XDA): Debian на eMMC [30] | Разобрать, снять экран eMMC, подпаять программатор и UART [30] | Root, ADB, Debian; звук не описан [30] | не указан | не искал | Только для пайки по eMMC |
| 17 | **Sonos Era 100** | NCC Group: обход secure boot через U-Boot env, закрыто 15.11.2023 [31] | Программатор eMMC | Исследование, инструментов для владельцев нет | — | — | Нет |
| 18 | **HomePod 1st gen** | checkm8 (Elcomsoft, checkra1n) [32] | Разобрать, 3D-печатный адаптер с pogo-пинами, Mac | Извлечение данных; своей прошивки нет | A8 | — | Нет |
| 19 | **Pixel Tablet Dock** (`korlan`) | oddsolutions: инъекция сбоя + патч U-Boot [33] | Логический анализатор, плата-переходник; не сохраняется после перезагрузки [33] | Root CastOS; микрофонов нет | A113D [33] | — | Нет |

Не колонки, но с тем же назначением (готовое открытое железо): Home Assistant Voice PE — $59, ESP32-S3 + 8 МБ PSRAM, XMOS XU316 (AEC, шумоподавление), 2 микрофона, динамик, открытая прошивка [34]. M5Stack ATOM Echo — около $13 [15]. Для них `dotvoice` нужен адаптер ESPHome API.

## Как переносить `dotvoice`

- **Устройство, которое поддержит EchoMuse** (Echo 2, Dot 3, Show 8 — порты в работе [1]): ничего менять не надо, тот же протокол.
- **Устройства echo-dot-assist** (Echo 2, Dot 3 `donut`, Show 5/8 1st gen, Show 5 2nd gen, Input): у них свой демон на C, который говорит ESPHome или Wyoming [5]. Нужен адаптер Wyoming-сервера в `dotvoice` (моя оценка: небольшой модуль, протокол простой). Это открывает сразу 6 моделей.
- **ESP32-платы** (MiciMike, onju-v2, Voice PE, Echo-Voice): `dotvoice` остаётся на сервере, нужен адаптер ESPHome API или их UDP. Режим edge (на самом устройстве) невозможен.
- **Android-дисплеи после LineageOS** (Show 5/8, Spot, Smart Clock 2): бинарник запустится с root, но микрофон и динамик идут через Android. Нужен новый аудиослой или приложение.

## Что брать (2–3 варианта)

1. **Echo 2nd gen (XC56PY), $15–38.** Тот же MT8163 и та же плата микрофонов и LED, что у Dot 2 [3][6], динамик больше. Уже работает с LibreEcho и echo-dot-assist, EchoMuse-порт в работе. Минус: вскрыть и подпаять USB [4].
2. **Echo Dot 3rd gen `donut` (D9N29T), $13–24.** Самый дешёвый, массив микрофонов и wake word Amazon сохраняются [5], первый рабочий порт EchoMuse [7]. Минусы: пайка или клипсы на тестовые площадки и строго Fire OS 6574.1 [4]. Покупать только D9N29T: похожий C78MP8 (`crumpet`) и версия с часами не взламываются [4].
3. **Echo Show 5 1st gen (H23K37), ~$40–50.** Единственный из списка с экраном, взлом только по USB, без пайки [11]. Минус: после взлома это Android, для `dotvoice` нужен новый аудиослой или echo-dot-assist.

Если не хочется паять и нужен ещё один такой же узел — второй Echo Dot 2 (~$28 [20]): ноль работы.

## Источники

1. EchoMuse README и credits: https://github.com/wilbowes/EchoMuse
2. firebreak: https://github.com/bboe/firebreak
3. LibreEcho: https://github.com/aslater3/LibreEcho
4. echo-dot-assist, таблица устройств: https://github.com/Gamer92000/echo-dot-assist
5. Форум HA, «Echo Dot 3rd gen (2018) as a fully local Assist satellite» (JUL14N, 21.09.2026) и стр. 2: https://community.home-assistant.io/t/echo-dot-3rd-gen-2018-as-a-fully-local-assist-satellite-keeping-amazons-mic-array-and-wake-word-engine/1025971
6. Форум HA, «Retasking a 2nd Gen Echo», стр. 4 (авг.–нояб. 2026): https://community.home-assistant.io/t/retasking-a-2nd-gen-echo/709084?page=4
7. EchoMuse `docs/boards.md`: https://github.com/wilbowes/EchoMuse/blob/main/docs/boards.md
8. Brian Dorey, разбор Echo Dot 3: https://briandorey.com/post/echo-dot-3rd-gen-smart-speaker-teardown
9. AFTVnews, 14.10.2025: https://www.aftvnews.com/amazons-older-echo-show-5-echo-spot-and-echo-dot-have-been-rooted-with-unlocked-bootloaders-and-custom-lineageos-roms/
10. Hackaday, «Jailbreaking The Amazon Echo Show», 02.01.2026: https://hackaday.com/2026/01/02/jailbreaking-the-amazon-echo-show
11. Derek Seaman, Echo Show 5 и 8 для HA: https://www.derekseaman.com/2025/11/home-assistant-hacking-your-echo-show-5-and-8.html
12. XDA, Echo Show 5 2nd gen `cronos` (копия): https://hn.jakechampion.name/reader/https://xdaforums.com/t/unlock-root-twrp-unbrick-amazon-echo-show-5-2nd-gen-2021-cronos.4772596
13. Brian Dorey, разбор Echo Input: https://www.briandorey.com/post/amazon-echo-input-teardown
14. It's FOSS, MiciMike: https://itsfoss.com/news/micimike-home-mini-pcb-replacement.md
15. onju-v2: https://github.com/justLV/onju-v2
16. hackalice.me (Yandex Station Extended): https://hackalice.me/
17. SecurityLab, сообщество взлома Станций: https://www.securitylab.ru/news/579412.php
18. xiaoai-patch: https://github.com/duhow/xiaoai-patch
19. LenovoSmartClock2: https://github.com/ThomasPrior/LenovoSmartClock2
20. eBay, Echo Dot 2: https://ebay.com/t/Amazon-Echo-Dot-2nd-Generation-Smart-Speakers/184435/bn_81043756/tr
21. eBay, Echo 2nd gen: https://www.ebay.com/p/12018333229
22. eBay, Echo Dot 3: https://www.ebay.com/itm/116610611036
23. eBay, Echo Show 5 1st gen: https://www.ebay.com/itm/197436692085
24. eBay, Echo Show 8 1st gen: https://www.ebay.com/itm/156746438742
25. eBay, Echo Input: https://www.ebay.com/shop/amazon-echo-input
26. fredericb, Nest Hub 2nd gen: https://fredericb.info/2022/06/breaking-secure-boot-on-google-nest-hub-2nd-gen-to-run-ubuntu.html
27. Вики HCW, Nest Hub USB: https://elvis.hcw.ac.at/wiki/index.php/(Legacy)_USB_Vulnerability_on_Google_Nest_Hub
28. AFTVnews, Fire TV Cube FireFU: https://www.aftvnews.com/?p=31090
29. Cybernews, Fire TV Cube 3: https://cybernews.com/security/amazon-fire-tv-cube-root-exploit-enables-full-unlock/
30. Hackaday, Echo Show 8 3rd gen: https://hackaday.com/2026/07/08/hacking-amazon-echo-show-8-3rd-gen-via-uart-and-emmc/
31. NCC Group, Sonos Era 100: https://www.nccgroup.com/research/technical-advisory-sonos-era-100-secure-boot-bypass-through-unchecked-setenv-call/
32. Elcomsoft, HomePod: https://blog.elcomsoft.com/2023/03/homepod-forensics-i-pwning-the-homepod/
33. oddsolutions, Pixel Tablet Dock: https://oddsolutions.github.io/Pixel-Tablet-Dock-Secure-Boot-Bypass
34. CNX Software, Voice PE: https://www.cnx-software.com/2024/12/20/59-voice-preview-edition-adds-an-offline-smart-speaker-to-your-home-assistant-server/
35. Хабр, Яндекс Станции Мини/Макс через UART (17.05.2025): https://habr.com/ru/post/910308
