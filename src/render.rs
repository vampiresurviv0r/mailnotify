//! Разбор письма (MIME) и подготовка полей уведомления:
//! отправитель, тема, текстовое превью.

use anyhow::{Context, Result};
use mailparse::{DispositionType, MailAddr, MailHeaderMap, ParsedMail, addrparse, parse_mail};

/// Подстановка для пустой темы письма.
pub const NO_SUBJECT: &str = "(без темы)";
/// Подстановка для неизвестного отправителя.
pub const UNKNOWN_SENDER: &str = "(неизвестный отправитель)";
/// Подстановка для письма без текстовой части.
pub const NO_TEXT: &str = "(без текста)";

/// Максимальная длина темы в логах/уведомлениях: защита от флуда огромной
/// темой враждебного письма (пункт 5 аудита). Темы редко длиннее ~200
/// символов, 500 — с большим запасом.
pub const MAX_SUBJECT_LEN: usize = 500;
/// Максимальная длина отображаемого имени отправителя (пункт 5 аудита).
pub const MAX_FROM_LEN: usize = 300;

/// Ширина переноса строк при конвертации HTML в текст.
const HTML_WIDTH: usize = 100;

/// Ограничитель глубины вложенности MIME: если строк, начинающихся с «--»
/// (кандидаты границ), больше этого числа — не парсим вовсе, сразу фолбэк
/// «всё содержимое — простой текст» (он рекурсии не имеет). 1024 — на
/// порядки больше реальных писем; при ~100 байт кадра рекурсии это ~100 КБ
/// стека — с запасом влезает в стек IMAP-воркера (IMAP_THREAD_STACK =
/// 512 КБ в imap_mail.rs). Без ограничителя бюджет MAX_FULL_FETCH = 5 МБ
/// допускал бы ~10⁴–10⁵ уровней, а стек-оверфлоу catch_unwind не ловит —
/// это abort всего демона.
const MAX_MIME_DEPTH: usize = 1024;

/// Готовые поля уведомления.
pub struct MailPreview {
    /// Сырое значение заголовка From (для фильтра отправителей).
    pub from_raw: String,
    /// Отправитель для отображения: «Имя <адрес>», адрес или UNKNOWN_SENDER.
    pub from_display: String,
    /// Тема (раскодированная; при пустой — NO_SUBJECT).
    pub subject: String,
    /// Превью: обычный текст, обрезанный до preview_chars символов с «…».
    pub preview: String,
    /// Удалось ли разобрать письмо как MIME. При false превью собрано
    /// из сырых байтов (запасной путь) — повод для повторного полного фетча.
    pub parsed: bool,
    /// Полностью ли MIME-структура уместилась в данных. Для превью NO_TEXT
    /// это значит: за точкой обрыва не могло остаться необнаруженных текстовых
    /// частей. Одночастное письмо всегда полное; для multipart проверяется
    /// наличие в данных закрывающего разделителя. При false данные могли
    /// оборваться на середине части — повод для полного фетча.
    pub structure_complete: bool,
}

/// Разобрать сырое письмо и извлечь поля уведомления.
///
/// Функция не падает: если письмо не удаётся разобрать,
/// его байсы трактуются как обычный текст.
pub fn extract(raw: &[u8], preview_chars: usize) -> MailPreview {
    // Ограничитель глубины ДО разбора (MAX_MIME_DEPTH): при >1024
    // строках-границах не парсим — сразу фолбэк «всё содержимое — простой
    // текст» (рекурсии не имеет). Семантика фолбэка (parsed=false) не
    // меняется.
    let msg = match count_boundary_lines(raw) {
        n if n > MAX_MIME_DEPTH => None,
        _ => parse_mail(raw).ok(),
    };
    let Some(msg) = msg else {
        // Запасной путь: считаем всё содержимое простым текстом.
        let text = normalize_whitespace(&String::from_utf8_lossy(raw));
        let text = if text.is_empty() {
            NO_TEXT.to_string()
        } else {
            text
        };
        // R9: вычленяем заголовок From из сырых байтов до разбора — иначе
        // from_raw пустел и точные правила whitelist не сматчивались бы.
        let from_raw = raw_from_header(raw).unwrap_or_default();
        let from_display = sanitize_field(&format_sender(&from_raw), MAX_FROM_LEN);
        return MailPreview {
            from_raw,
            from_display,
            subject: NO_SUBJECT.to_string(),
            preview: truncate_preview(&text, preview_chars),
            parsed: false,
            structure_complete: false,
        };
    };

    let from_raw = msg.headers.get_first_value("From").unwrap_or_default();
    // Санитизируем отображаемого отправителя и тему: вырезаем C0/C1 control-
    // символы (ANSI-инъекции) и режем по длине (флуд лога/Telegram) — пункт 5
    // аудита. from_raw (для фильтра) не трогаем: там точность матчинга.
    let from_display = sanitize_field(&format_sender(&from_raw), MAX_FROM_LEN);
    let subject = msg
        .headers
        .get_first_value("Subject")
        .map(|subject| sanitize_field(subject.trim(), MAX_SUBJECT_LEN))
        .filter(|subject| !subject.is_empty())
        .unwrap_or_else(|| NO_SUBJECT.to_string());

    let body = extract_body_text(&msg).unwrap_or_else(|| NO_TEXT.to_string());
    let preview = truncate_preview(&body, preview_chars);

    MailPreview {
        from_raw,
        from_display,
        subject,
        preview,
        parsed: true,
        structure_complete: mime_structure_complete(raw, &msg),
    }
}

/// Вычленить значение заголовка From из сырых байтов ДО разбора MIME
/// (запасной путь при непарсящемся письме, R9). Ищем строку, начинающуюся
/// с «From:» (имя заголовка нечувствительно к регистру, RFC 5322), в
/// заголовочной части — до первой пустой строки. Свёрнутые строки-продолжения
/// не разворачиваем: для фильтра достаточно первой строки значения.
///
/// Скан идёт по байтам напрямую: полная копия входа (до 5 МБ) не делается,
/// String::from_utf8_lossy применяется только к найденному значению.
fn raw_from_header(raw: &[u8]) -> Option<String> {
    let mut rest = raw;
    loop {
        // Граница строки — '\n' (та же разбивка, что у str::lines; хвостовый
        // '\r' у \r\n срезаем отдельно).
        let (line, tail) = match rest.iter().position(|&b| b == b'\n') {
            Some(pos) => (&rest[..pos], &rest[pos + 1..]),
            None => (rest, &[] as &[u8]),
        };
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        // Пустая (или состоящая из ASCII-пробелов: пробел/таб/\v/\f) строка —
        // конец заголовочной части, заголовков больше нет (прежняя логика
        // trim_end + is_empty; предикат is_header_blank_byte). Уникод-
        // пробельная строка (напр. из одного NBSP) тут не считается пустой —
        // принятое расхождение: экзотика.
        if line.iter().copied().all(is_header_blank_byte) {
            return None;
        }
        // «From:» — ASCII; сравниваем первые 5 байт без учёта регистра.
        // Короткие строки отсекает len-проверка: паника на срезе была бы
        // ошибкой сессии → переподключением.
        if line.len() >= 5 && line[..5].eq_ignore_ascii_case(b"From:") {
            // Значение может содержать не-UTF8 — lossy только на нём (малый
            // срез, не весь raw); трим — Unicode, как у прежнего str::trim.
            let value = String::from_utf8_lossy(&line[5..]);
            let value = value.trim();
            if !value.is_empty() {
                return Some(value.to_string());
            }
            // Пустое значение — не остановка: продолжаем поиск дальше.
        }
        if tail.is_empty() {
            return None;
        }
        rest = tail;
    }
}

/// Байт — «пробел» в смысле прежнего trim_end заголовочной строки: пробел,
/// табуляция, \n, \v, \f, \r (0x0A/0x0D после сплита по '\n' и среза
/// хвостового '\r' в строке не встретятся, но включены для полноты).
fn is_header_blank_byte(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\x0B' | b'\x0C' | b'\r')
}

/// Число строк, начинающихся с «--» (кандидаты границ MIME): O(n)-скан по
/// байтам без аллокаций. Используется ограничителем глубины в extract.
fn count_boundary_lines(raw: &[u8]) -> usize {
    let mut count = 0;
    let mut rest = raw;
    loop {
        let (line, tail) = match rest.iter().position(|&b| b == b'\n') {
            Some(pos) => (&rest[..pos], &rest[pos + 1..]),
            None => (rest, &[] as &[u8]),
        };
        if line.starts_with(b"--") {
            count += 1;
        }
        if tail.is_empty() {
            return count;
        }
        rest = tail;
    }
}

/// Уместилась ли MIME-структура письма целиком в переданные данные.
///
/// Одночастное письмо (не multipart) скрытых частей не имеет — структура
/// всегда полная. Для multipart ищем закрывающий разделитель `--<boundary>--`
/// с начала строки: данные — префикс письма, и если разделитель в них есть,
/// все части тоже (после разделителя идёт не часть, а эпилог). Параметр
/// boundary отсутствует или разделителя нет — структура могла оборваться
/// на середине части; консервативно считаем неполной.
fn mime_structure_complete(raw: &[u8], msg: &ParsedMail) -> bool {
    if !msg.ctype.mimetype.as_str().starts_with("multipart/") {
        return true;
    }
    match msg.ctype.params.get("boundary") {
        Some(boundary) => line_contains(raw, &format!("--{boundary}--")),
        None => false,
    }
}

/// Есть ли в данных `needle` с начала строки (в самом начале или сразу
/// после «\n»/«\r»).
fn line_contains(raw: &[u8], needle: &str) -> bool {
    let needle = needle.as_bytes();
    if needle.is_empty() || raw.len() < needle.len() {
        return false;
    }
    raw.windows(needle.len()).enumerate().any(|(pos, window)| {
        window == needle && (pos == 0 || matches!(raw[pos - 1], b'\n' | b'\r'))
    })
}

/// Отформатировать отправителя для отображения.
fn format_sender(from_header: &str) -> String {
    let trimmed = from_header.trim();
    if trimmed.is_empty() {
        return UNKNOWN_SENDER.to_string();
    }
    if let Ok(addresses) = addrparse(trimmed) {
        for addr in addresses.iter() {
            if let MailAddr::Single(single) = addr {
                return match &single.display_name {
                    Some(name) if !name.trim().is_empty() => {
                        format!("{} <{}>", name.trim(), single.addr)
                    }
                    _ => single.addr.clone(),
                };
            }
        }
    }
    trimmed.to_string()
}

/// Извлечь текст из письма: приоритет text/plain, иначе text/html → обычный текст.
fn extract_body_text(msg: &ParsedMail) -> Option<String> {
    let mut html_fallback: Option<String> = None;
    for part in msg.parts() {
        if is_attachment(part) {
            continue;
        }
        match part.ctype.mimetype.as_str() {
            "text/plain" => {
                if let Ok(text) = part.get_body() {
                    let text = normalize_whitespace(&text);
                    if !text.is_empty() {
                        return Some(text);
                    }
                }
            }
            "text/html" => {
                if html_fallback.is_none() {
                    if let Ok(html) = part.get_body() {
                        if let Ok(text) = html_to_text(&html) {
                            let text = normalize_whitespace(&text);
                            if !text.is_empty() {
                                html_fallback = Some(text);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    html_fallback
}

fn is_attachment(part: &ParsedMail) -> bool {
    part.get_content_disposition().disposition == DispositionType::Attachment
}

/// HTML → обычный текст (без markdown-оформления вроде `**жирный**`).
fn html_to_text(html: &str) -> Result<String> {
    html2text::config::plain_no_decorate()
        .string_from_read(html.as_bytes(), HTML_WIDTH)
        .context("не удалось сконвертировать HTML в текст")
}

/// Схлопнуть все последовательности пробелов в одиночные и убрать краевые пробелы.
///
/// Заодно вырезает C0/C1 control-символы (кроме \t\n\r) и «невидимые» Cf-символы
/// (ZWSP, LRM/RLM, bidi override, BOM): тело враждебного письма не должно
/// инъецировать ANSI-последовательности или невидимые символы, подменяющие
/// текст, в лог/Telegram (пункт 5 аудита + security-аудит).
fn normalize_whitespace(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut space_pending = false;
    for ch in text.chars() {
        if is_invisible_ch(ch)
            || (is_control_ch(ch) && ch != '\t' && ch != '\n' && ch != '\r')
        {
            continue;
        }
        if ch.is_whitespace() {
            space_pending = true;
        } else {
            if space_pending && !result.is_empty() {
                result.push(' ');
            }
            space_pending = false;
            result.push(ch);
        }
    }
    result
}

/// Санитизировать поля одной строки (тема, отправитель): вырезать C0/C1
/// control-символы (кроме \t\n\r) и «невидимые» Cf-символы (ZWSP,
/// LRM/RLM, bidi override, BOM) и обрезать по длине (пункт 5 аудита + security-аудит).
fn sanitize_field(text: &str, max_chars: usize) -> String {
    truncate_preview(&strip_control_chars(text), max_chars)
}

/// Вырезать C0/C1 control-символы и «невидимые» Cf-символы (ZWSP,
/// LRM/RLM, bidi override, BOM), кроме \t\n\r (безвредные пробелы).
fn strip_control_chars(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    for ch in text.chars() {
        if is_invisible_ch(ch)
            || (is_control_ch(ch) && ch != '\t' && ch != '\n' && ch != '\r')
        {
            continue;
        }
        result.push(ch);
    }
    result
}

/// Является ли символ C0/C1 control-символом (пункт 5 аудита). \t (0x09),
/// \n (0x0A), \r (0x0D) формально входят в C0, но безвредны.
fn is_control_ch(ch: char) -> bool {
    ch <= '\u{1F}' || ('\u{80}'..='\u{9F}').contains(&ch)
}

/// Является ли символ «невидимым» форматным символом категории Cf, позволяющим
/// визуально подменить текст: U+200B (ZWSP), U+200E/U+200F (LRM/RLM),
/// U+202A–U+202E (bidi-переопределения — главный вектор подмены видимости),
/// U+2060–U+2064 (word joiner/невидимые разделители), U+FEFF (BOM). Вырезаем
/// (security-аудит). U+200C (ZWNJ) и U+200D (ZWJ) НЕ вырезаем — это легитимные
/// символы (персидский/урду/индийские письмена, составные эмодзи), вектор
/// подмены в них минимален.
fn is_invisible_ch(ch: char) -> bool {
    matches!(
        ch,
        '\u{200B}'
            | '\u{200E}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{FEFF}'
    )
}

/// Обрезать текст до max_chars символов; если обрезали — дописать «…».
pub fn truncate_preview(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut result: String = text.chars().take(max_chars).collect();
    result.push('…');
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_message() {
        let raw = b"From: Ivan <ivan@example.com>\r\nSubject: Test\r\n\r\nHello, world!\r\n";
        let preview = extract(raw, 300);
        assert_eq!(preview.from_raw, "Ivan <ivan@example.com>");
        assert_eq!(preview.from_display, "Ivan <ivan@example.com>");
        assert_eq!(preview.subject, "Test");
        assert_eq!(preview.preview, "Hello, world!");
    }

    #[test]
    fn multipart_alternative_prefers_plain() {
        let raw = b"From: a@example.com\r\nSubject: MIME\r\nContent-Type: multipart/alternative; boundary=BB\r\n\r\n\
--BB\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nPlain version\r\n\
--BB\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<p>HTML version</p>\r\n\
--BB--\r\n";
        let preview = extract(raw, 300);
        assert_eq!(preview.preview, "Plain version");
    }

    #[test]
    fn html_only_message_becomes_text() {
        let raw = b"From: a@example.com\r\nSubject: HTML\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<p>Hello <b>world</b>!</p>\r\n";
        let preview = extract(raw, 300);
        assert_eq!(preview.preview, "Hello world!");
    }

    #[test]
    fn subject_encoded_word_is_decoded() {
        let raw = b"From: a@example.com\r\nSubject: =?utf-8?Q?=D0=A2=D0=B5=D1=81=D1=82?=\r\n\r\nBody\r\n";
        let preview = extract(raw, 300);
        assert_eq!(preview.subject, "Тест");
    }

    #[test]
    fn quoted_printable_body_is_decoded() {
        let raw = b"From: a@example.com\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\n=D0=9F=D1=80=D0=B8=D0=B2=D0=B5=D1=82\r\n";
        let preview = extract(raw, 300);
        assert_eq!(preview.preview, "Привет");
    }

    #[test]
    fn preview_is_truncated_with_ellipsis() {
        let long = "a".repeat(500);
        let raw = format!("From: a@example.com\r\nSubject: Long\r\n\r\n{long}\r\n").into_bytes();
        let preview = extract(&raw, 100);
        assert_eq!(preview.preview.chars().count(), 101); // 100 символов + «…»
        assert!(preview.preview.ends_with('…'));

        // короткий текст не обрезается
        let preview = extract(b"From: a@example.com\r\n\r\nshort\r\n", 300);
        assert_eq!(preview.preview, "short");
    }

    #[test]
    fn truncate_preview_boundaries() {
        assert_eq!(truncate_preview("abc", 3), "abc");
        assert_eq!(truncate_preview("abcd", 3), "abc…");
        assert_eq!(truncate_preview("", 10), "");
        // многобайтовые символы считаются как символы
        assert_eq!(truncate_preview("привет", 3), "при…");
    }

    #[test]
    fn attachment_only_message_has_no_text() {
        let raw = b"From: a@example.com\r\nSubject: File\r\nContent-Type: multipart/mixed; boundary=BB\r\n\r\n--BB\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; filename=x.pdf\r\n\r\n%PDF\r\n--BB--\r\n";
        let preview = extract(raw, 300);
        assert_eq!(preview.preview, NO_TEXT);
        assert_eq!(preview.subject, "File");
    }

    #[test]
    fn missing_subject_and_from_get_placeholders() {
        let preview = extract(b"\r\n\r\njust body\r\n", 300);
        assert_eq!(preview.subject, NO_SUBJECT);
        assert_eq!(preview.from_display, UNKNOWN_SENDER);
        assert_eq!(preview.preview, "just body");
    }

    #[test]
    fn broken_message_falls_back_to_raw_text() {
        // заголовок, начинающийся с пробела, — ошибка разбора
        let raw = b" Subject starts with a space\r\n\r\nBody text\r\n";
        let preview = extract(raw, 300);
        assert_eq!(preview.subject, NO_SUBJECT);
        assert_eq!(preview.from_display, UNKNOWN_SENDER);
        assert!(!preview.preview.is_empty());
        assert!(!preview.parsed);
    }

    #[test]
    fn parsed_flag_for_wellformed_mail() {
        let preview = extract(b"From: a@example.com\r\n\r\nbody\r\n", 300);
        assert!(preview.parsed);
    }

    #[test]
    fn structure_complete_for_single_part_messages() {
        // Одночастное письмо скрытых частей не имеет — структура полная
        // при любой длине (в т.ч. для обрезанного partial-фетчем большого
        // PDF: фолбэк на полный фетч ему не нужен).
        let raw = b"From: a@example.com\r\nContent-Type: application/pdf\r\n\r\n%PDF-1.4....";
        let preview = extract(raw, 300);
        assert!(preview.parsed);
        assert!(preview.structure_complete);
        // Обычный text/plain — тоже полная структура.
        let raw = b"From: a@example.com\r\n\r\nplain text\r\n";
        assert!(extract(raw, 300).structure_complete);
    }

    #[test]
    fn structure_complete_multipart_with_closing_boundary() {
        // Все части multipart (включая закрывающий разделитель) уместилась
        // в данных — за точкой обрыва ничего не скрыто.
        let raw = b"From: a@example.com\r\nContent-Type: multipart/mixed; boundary=BB\r\n\r\n--BB\r\nContent-Type: application/pdf\r\n\r\n%PDF\r\n--BB--\r\n";
        let preview = extract(raw, 300);
        assert!(preview.parsed);
        assert!(preview.structure_complete);
    }

    #[test]
    fn structure_incomplete_when_multipart_cut_before_closing() {
        // Данные обрываются до закрывающего разделителя: текстовая часть
        // могла остаться за точкой обрыва — сигнал для полного фетча.
        let raw = b"From: a@example.com\r\nContent-Type: multipart/mixed; boundary=BB\r\n\r\n--BB\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; filename=x.pdf\r\n\r\n%PDF-1.4 cut off mid-part....";
        let preview = extract(raw, 300);
        assert_eq!(preview.preview, NO_TEXT);
        assert!(!preview.structure_complete);
    }

    #[test]
    fn structure_incomplete_without_boundary_parameter() {
        // Битый multipart без параметра boundary: проверить нельзя —
        // консервативно считаем структуру неполной.
        let raw = b"From: a@example.com\r\nContent-Type: multipart/mixed\r\n\r\nbroken data\r\n";
        let preview = extract(raw, 300);
        assert!(!preview.structure_complete);
    }

    #[test]
    fn sanitize_field_strips_controls_keeps_unicode() {
        // C0 (кроме \t\n\r) и C1 — вырезаются (пункт 5 аудита).
        assert_eq!(sanitize_field("a\u{0000}b\u{0008}c", 100), "abc");
        assert_eq!(sanitize_field("a\u{001F}b\u{0080}\u{009F}c", 100), "abc");
        // \t\n\r — безвредны, сохраняются.
        assert_eq!(sanitize_field("a\tb\nc\rd", 100), "a\tb\nc\rd");
        // Кириллица/CJK/emoji не режутся.
        assert_eq!(sanitize_field("Письмо 你好 🚀", 100), "Письмо 你好 🚀");
        // Контролы не считаются в длине: 500 букв + контрол → без обрезки.
        let long_with_controls = format!("{}\u{0001}", "x".repeat(500));
        assert_eq!(
            sanitize_field(&long_with_controls, MAX_SUBJECT_LEN).chars().count(),
            MAX_SUBJECT_LEN
        );
    }

    #[test]
    fn sanitize_field_strips_invisible_cf_chars() {
        // Вырезаются (security-аудит): ZWSP, LRM/RLM, bidi-переопределения,
        // word joiner/невидимые разделители, BOM.
        assert_eq!(sanitize_field("a\u{200B}b", 100), "ab"); // ZWSP
        assert_eq!(sanitize_field("a\u{200E}b", 100), "ab"); // LRM
        assert_eq!(sanitize_field("a\u{200F}b", 100), "ab"); // RLM
        assert_eq!(sanitize_field("a\u{202A}b", 100), "ab"); // LRE
        assert_eq!(sanitize_field("a\u{202B}b", 100), "ab"); // RLE
        assert_eq!(sanitize_field("a\u{202C}b", 100), "ab"); // PDF
        assert_eq!(sanitize_field("a\u{202D}b", 100), "ab"); // LRO
        assert_eq!(sanitize_field("a\u{202E}b", 100), "ab"); // RLO
        assert_eq!(sanitize_field("a\u{2060}b", 100), "ab"); // word joiner
        assert_eq!(sanitize_field("a\u{2061}b", 100), "ab"); // function application
        assert_eq!(sanitize_field("a\u{2062}b", 100), "ab"); // invisible times
        assert_eq!(sanitize_field("a\u{2063}b", 100), "ab"); // invisible separator
        assert_eq!(sanitize_field("a\u{2064}b", 100), "ab"); // invisible plus
        assert_eq!(sanitize_field("a\u{FEFF}b", 100), "ab"); // BOM
        // Легитимные языки/эмодзи не затрагиваются.
        assert_eq!(sanitize_field("Письмо 你好 🚀", 100), "Письмо 你好 🚀");
    }

    #[test]
    fn sanitize_field_preserves_zwnj_zwj() {
        // НЕ вырезаются (легитимны): ZWNJ (200C — персидский/урду/индийские
        // письмена) и ZWJ (200D — составные эмодзи); вектор подмены минимален.
        assert_eq!(sanitize_field("a\u{200C}b", 100), "a\u{200C}b"); // ZWNJ сохранён
        assert_eq!(sanitize_field("a\u{200D}b", 100), "a\u{200D}b"); // ZWJ сохранён
        // Составное эмодзи (семья) не ломается: ZWJ между эмодзи сохранён.
        assert_eq!(
            sanitize_field("👨\u{200D}👩\u{200D}👧", 100),
            "👨\u{200D}👩\u{200D}👧"
        );
    }

    #[test]
    fn normalize_whitespace_strips_invisible_cf_chars() {
        // Cf-символы в теле письма (превью) — вырезаются (security-аудит):
        // ZWSP, LRM/RLM, bidi-переопределения, word joiner/разделители, BOM.
        assert_eq!(normalize_whitespace("a\u{200B}b"), "ab"); // ZWSP
        assert_eq!(normalize_whitespace("a\u{200E}b"), "ab"); // LRM
        assert_eq!(normalize_whitespace("a\u{200F}b"), "ab"); // RLM
        assert_eq!(normalize_whitespace("a\u{202A}b"), "ab"); // LRE
        assert_eq!(normalize_whitespace("a\u{202E}b"), "ab"); // RLO
        assert_eq!(normalize_whitespace("a\u{2060}b"), "ab"); // word joiner
        assert_eq!(normalize_whitespace("a\u{2064}b"), "ab"); // invisible plus
        assert_eq!(normalize_whitespace("a\u{FEFF}b"), "ab"); // BOM
        // НЕ вырезаются (легитимны): ZWNJ (200C) и ZWJ (200D).
        assert_eq!(normalize_whitespace("a\u{200C}b"), "a\u{200C}b");
        assert_eq!(normalize_whitespace("a\u{200D}b"), "a\u{200D}b");
        // Составное эмодзи (семья) не ломается.
        assert_eq!(
            normalize_whitespace("👨\u{200D}👩\u{200D}👧"),
            "👨\u{200D}👩\u{200D}👧"
        );
        // Схлопывание пробелов по-прежнему работает.
        assert_eq!(normalize_whitespace("a  \t b"), "a b");
    }

    #[test]
    fn sanitize_field_truncates_by_chars_not_bytes() {
        // Тема: > 500 символов → 500 + многоточие.
        let long = "с".repeat(600);
        let result = sanitize_field(&long, MAX_SUBJECT_LEN);
        assert_eq!(result.chars().count(), MAX_SUBJECT_LEN + 1);
        assert!(result.ends_with('…'));
        assert_eq!(
            result.chars().take(MAX_SUBJECT_LEN).collect::<String>(),
            long.chars().take(MAX_SUBJECT_LEN).collect::<String>()
        );
        // Ровно на границе — без изменений (без многоточия).
        let exact = "с".repeat(MAX_SUBJECT_LEN);
        assert_eq!(sanitize_field(&exact, MAX_SUBJECT_LEN), exact);
        // Отправитель: 300 символов; CJK (многобайтовые) — обрезка по chars,
        // граница UTF-8 не рвётся (String валиден by construction).
        let cjk: String = "字".repeat(400);
        let result = sanitize_field(&cjk, MAX_FROM_LEN);
        assert_eq!(result.chars().count(), MAX_FROM_LEN + 1);
        assert!(result.chars().all(|c| c == '字' || c == '…'));
        // Emoji (4 байта на символ) — так же.
        let emoji: String = "🚀".repeat(350);
        let result = sanitize_field(&emoji, MAX_FROM_LEN);
        assert_eq!(result.chars().count(), MAX_FROM_LEN + 1);
        assert!(result.ends_with('…'));
        // Короткий текст — без изменений; max_chars=0 → одно многоточие.
        assert_eq!(sanitize_field("short", MAX_FROM_LEN), "short");
        assert_eq!(sanitize_field("abc", 0), "…");
    }

    #[test]
    fn raw_from_header_case_insensitive() {
        // Имя заголовка нечувствительно к регистру (RFC 5322).
        assert_eq!(
            raw_from_header(b"fRoM: Ivan <i@example.com>\r\n\r\nbody"),
            Some("Ivan <i@example.com>".to_string())
        );
        assert_eq!(raw_from_header(b"FROM: a@b.c\r\n"), Some("a@b.c".to_string()));
    }

    #[test]
    fn raw_from_header_stops_at_blank_lines() {
        // Пустая CRLF-строка — конец заголовков: «From:» после неё не ищем.
        assert_eq!(raw_from_header(b"Subject: x\r\n\r\nFrom: a@b.c\r\n"), None);
        // Строка из ASCII-пробелов/табов — тоже конец заголовков.
        assert_eq!(raw_from_header(b"Subject: x\r\n   \t \r\nFrom: a@b.c\r\n"), None);
        // Одиночный «\r» в конце raw без «\n»: скан не падает, «From:» до
        // него нет — заголовочная часть завершена (None).
        assert_eq!(raw_from_header(b"Subject: x\r"), None);
    }

    #[test]
    fn raw_from_header_no_unfolding() {
        // Свёрнутая строка-продолжение не матчится: совпадение только с
        // начала линии (без trim_start).
        assert_eq!(
            raw_from_header(b"Subject: x\r\n  More\r\nFrom: a@b.c\r\n"),
            Some("a@b.c".to_string())
        );
    }

    #[test]
    fn raw_from_header_short_lines_no_panic() {
        // Строки короче 5 байт — без паники (паника = ошибка сессии).
        assert_eq!(raw_from_header(b"Fr\r\nom\r\n\r\n"), None);
        assert_eq!(raw_from_header(b"Fro\r\nFrom: x@y.z\r\n"), Some("x@y.z".to_string()));
    }

    #[test]
    fn raw_from_header_empty_value_continues() {
        // «From:» с пустым значением — не остановка: находим вторую строку.
        assert_eq!(
            raw_from_header(b"From:\r\nFrom: second@x.y\r\n\r\n"),
            Some("second@x.y".to_string())
        );
        // Только пустое значение на всём входе — None.
        assert_eq!(raw_from_header(b"From:   \r\n\r\n"), None);
    }

    #[test]
    fn raw_from_header_lf_only() {
        // Чистые «\n» без «\r» — разбивка та же.
        assert_eq!(
            raw_from_header(b"From: a@b.c\nSubject: x\n\nbody\n"),
            Some("a@b.c".to_string())
        );
        assert_eq!(raw_from_header(b"From: a@b.c\n\n"), Some("a@b.c".to_string()));
        // «From:» в последней строке БЕЗ хвостового перевода строки.
        assert_eq!(raw_from_header(b"From: x"), Some("x".to_string()));
    }

    #[test]
    fn raw_from_header_lossy_value() {
        // Не-UTF8 байт в значении заменяется на U+FFFD; lossy — только на
        // значении, не на всём входе.
        assert_eq!(raw_from_header(b"From: \xFF x\r\n"), Some("\u{FFFD} x".to_string()));
    }

    #[test]
    fn deeply_nested_multipart_does_not_panic() {
        // ~200 уровней вложенного multipart (границы генерируем циклом):
        // рекурсивный разбор mailparse не должен ни паниковать, ни
        // переполнить стек; структура определяется как полная.
        const DEPTH: usize = 200;
        // Заголовки верхнего уровня обязательны: без них первая строка raw —
        // граница без «:», ошибка разбора mailparse → фолбэк и ложные ассерты.
        let mut raw = String::from("From: a@b.c\r\n\r\n");
        for level in 0..DEPTH {
            raw.push_str(&format!(
                "--b{level}\r\nContent-Type: multipart/mixed; boundary=b{}\r\n\r\n",
                level + 1
            ));
        }
        // Самая внутренняя часть — текст.
        raw.push_str("--b200\r\nContent-Type: text/plain\r\n\r\nГлубокое тело\r\n");
        // Закрытие всех уровней в обратном порядке.
        for level in (0..DEPTH).rev() {
            raw.push_str(&format!("--b{level}--\r\n"));
        }
        let preview = extract(raw.as_bytes(), 300);
        assert!(preview.parsed);
        assert!(preview.structure_complete);
    }

    #[test]
    fn deep_boundary_count_goes_to_fallback() {
        // >1024 строк-границ «--x»: ограничитель глубины (MAX_MIME_DEPTH)
        // не даёт парсить — фолбэк «всё содержимое — простой текст»
        // (parsed=false), без рекурсии и паники.
        let mut raw = String::from("From: a@b.c\r\n\r\n");
        for _ in 0..1100 {
            raw.push_str("--x\r\n");
        }
        let preview = extract(raw.as_bytes(), 300);
        assert!(!preview.parsed);
    }
}