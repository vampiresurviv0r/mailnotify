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

/// Ширина переноса строк при конвертации HTML в текст.
const HTML_WIDTH: usize = 100;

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
    let Ok(msg) = parse_mail(raw) else {
        // Запасной путь: считаем всё содержимое простым текстом.
        let text = normalize_whitespace(&String::from_utf8_lossy(raw));
        let text = if text.is_empty() {
            NO_TEXT.to_string()
        } else {
            text
        };
        return MailPreview {
            from_raw: String::new(),
            from_display: UNKNOWN_SENDER.to_string(),
            subject: NO_SUBJECT.to_string(),
            preview: truncate_preview(&text, preview_chars),
            parsed: false,
            structure_complete: false,
        };
    };

    let from_raw = msg.headers.get_first_value("From").unwrap_or_default();
    let from_display = format_sender(&from_raw);
    let subject = msg
        .headers
        .get_first_value("Subject")
        .map(|subject| subject.trim().to_string())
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
fn normalize_whitespace(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut space_pending = false;
    for ch in text.chars() {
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
}