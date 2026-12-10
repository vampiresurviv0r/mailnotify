//! Форматирование уведомления о новом письме для Telegram (HTML parse_mode).
//!
//! Демон форматирует событие письма и отправляет его в чат своего бота
//! (standalone-режим с bot_token).

use crate::{imap_mail::MailEvent, telegram};

/// Лимит длины сообщения Telegram (sendMessage).
pub const TELEGRAM_LIMIT: usize = 4096;
/// Наш предел с запасом на экранирование и «…».
pub const NOTIFICATION_LIMIT: usize = TELEGRAM_LIMIT - 6;

/// Собрать текст уведомления (Telegram HTML parse_mode), уложившись
/// в [`NOTIFICATION_LIMIT`].
///
/// Все пользовательские данные экранируются. При переполнении сначала
/// режется превью, затем тема (с «…»); финальная жёсткая обрезка не оставляет
/// «висящих» HTML-сущностей.
pub fn format_notification(event: &MailEvent) -> String {
    let mailbox = telegram::escape_html(&event.mailbox);
    let from = telegram::escape_html(&event.from);
    let mut subject = event.subject.clone();
    let mut preview = event.preview.clone();

    // Фиксированный каркас шаблона (в фиксированных частях нет символов для экранирования).
    let overhead: usize = "📬 Новое письмо — ".chars().count()
        + "\nОт: ".chars().count()
        + "\nТема: ".chars().count()
        + "\n\n".chars().count();

    let total_len = |subject: &str, preview: &str| {
        overhead
            + mailbox.chars().count()
            + from.chars().count()
            + telegram::escape_html(subject).chars().count()
            + telegram::escape_html(preview).chars().count()
    };
    let build = |subject: &str, preview: &str| {
        format!(
            "📬 Новое письмо — {}\nОт: {}\nТема: {}\n\n{}",
            mailbox,
            from,
            telegram::escape_html(subject),
            telegram::escape_html(preview),
        )
    };

    if total_len(&subject, &preview) <= NOTIFICATION_LIMIT {
        return build(&subject, &preview);
    }
    // Сначала режем превью (по неэкранированному тексту — не ломаем сущности).
    // Бюджет обрезки — с запасом +1 на «…», который дописывает truncate_chars:
    // без запаса чистое сокращение выходит на overflow - 1 символ, и итог
    // может превысить лимит на 1 символ.
    let overflow = total_len(&subject, &preview) - NOTIFICATION_LIMIT;
    let preview_cut = preview.chars().count().saturating_sub(overflow + 1);
    preview = truncate_chars(&preview, preview_cut);
    if total_len(&subject, &preview) <= NOTIFICATION_LIMIT {
        return build(&subject, &preview);
    }
    // Всё ещё переполнено (огромные отправитель/тема) — режем тему
    // (так же, с запасом +1 на «…»).
    let overflow = total_len(&subject, &preview) - NOTIFICATION_LIMIT;
    let subject_cut = subject.chars().count().saturating_sub(overflow + 1);
    subject = truncate_chars(&subject, subject_cut);
    if total_len(&subject, &preview) <= NOTIFICATION_LIMIT {
        return build(&subject, &preview);
    }
    // Крайний случай: жёсткая обрезка готового текста.
    hard_truncate(&build(&subject, &preview), NOTIFICATION_LIMIT)
}

/// Обрезать текст до max_chars символов; если обрезали — дописать «…».
fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut result: String = text.chars().take(max_chars).collect();
    result.push('…');
    result
}

/// Жёсткая обрезка готового текста: не оставлять в конце «висящий» «&»
/// (сущность без закрывающей «;») — Telegram может отвергнуть такой HTML.
fn hard_truncate(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut result: String = text.chars().take(max_chars).collect();
    if let Some(amp_pos) = result.rfind('&') {
        if !result[amp_pos..].contains(';') {
            // «&» — ASCII, значит amp_pos — граница символа.
            result.truncate(amp_pos);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(subject: &str, from: &str, preview: &str) -> MailEvent {
        MailEvent {
            mailbox: "тест".to_string(),
            from: from.to_string(),
            subject: subject.to_string(),
            preview: preview.to_string(),
        }
    }

    #[test]
    fn short_notification_is_not_truncated() {
        let text = format_notification(&event("Тест", "a@b.c", "тело письма"));
        assert!(text.chars().count() <= NOTIFICATION_LIMIT);
        assert!(text.contains("Тест"));
        assert!(text.contains("a@b.c"));
        assert!(text.contains("тело письма"));
        assert!(!text.contains('…'));
    }

    #[test]
    fn huge_subject_is_truncated_to_limit() {
        let subject = "x".repeat(6000);
        let text = format_notification(&event(&subject, "a@b.c", "тело"));
        assert!(text.chars().count() <= NOTIFICATION_LIMIT);
        assert!(text.contains('…'));
    }

    #[test]
    fn huge_preview_and_from_are_truncated() {
        let preview = "y".repeat(3500);
        let from = "f".repeat(3000);
        let text = format_notification(&event("Тест", &from, &preview));
        assert!(text.chars().count() <= NOTIFICATION_LIMIT);
        assert!(text.contains('…'));
    }

    #[test]
    fn slight_overflow_is_absorbed_by_preview_subject_untouched() {
        // Итог превышает лимит на 2 символа: обрезка превью с бюджетом
        // на «…» должна точно покрыть переполнение — тема не тронута.
        let subject = "S".repeat(3000);
        let preview = "P".repeat(1052);
        let text = format_notification(&event(&subject, "a@b.c", &preview));
        assert!(text.chars().count() <= NOTIFICATION_LIMIT);
        assert!(
            text.contains(&subject),
            "при небольшом переполнении тема не должна обрезаться"
        );
        // Превью сокращено на overflow: 1049 символов + «…».
        assert_eq!(text.chars().filter(|c| *c == 'P').count(), 1049);
        assert!(text.ends_with('…'));
    }

    #[test]
    fn subject_truncation_really_shortens_when_preview_cannot_absorb() {
        // Пустое превью + огромная тема: превью не может покрыть переполнение,
        // поэтому шаг обрезки темы должен быть реальным (не no-op: замена
        // последнего символа на «…» той же длины).
        let subject = "S".repeat(4095);
        let text = format_notification(&event(&subject, "a@b.c", ""));
        assert!(text.chars().count() <= NOTIFICATION_LIMIT);
        let subject_line = text
            .lines()
            .find(|line| line.starts_with("Тема:"))
            .expect("в уведомлении есть строка темы");
        let s_count = subject_line.chars().filter(|c| *c == 'S').count();
        assert!(s_count < 4095, "тема не обрезана: {s_count} символов");
        assert!(
            subject_line.ends_with('…'),
            "обрезанная тема должна заканчиваться на «…»"
        );
        // Без висящих сущностей.
        if let Some(pos) = text.rfind('&') {
            assert!(text[pos..].contains(';'), "висящая сущность: {text:?}");
        }
    }

    #[test]
    fn truncation_does_not_leave_dangling_entity() {
        // Отправитель весь из «&»: после жёсткой обрезки в конце не должно
        // остаться сущности без закрывающей «;».
        let from = "&".repeat(3000);
        let preview = "z".repeat(3500);
        let text = format_notification(&event("Тест", &from, &preview));
        assert!(text.chars().count() <= NOTIFICATION_LIMIT);
        if let Some(pos) = text.rfind('&') {
            assert!(
                text[pos..].contains(';'),
                "висящая сущность в конце: {text:?}"
            );
        }
    }

    #[test]
    fn hard_truncate_boundaries() {
        assert_eq!(hard_truncate("abc", 5), "abc");
        assert_eq!(hard_truncate("abcdef", 3), "abc");
        // обрезаем перед висящим «&»
        assert_eq!(hard_truncate("ab&cd", 4), "ab");
        // полная сущность сохраняется
        assert_eq!(hard_truncate("ab&amp;cd", 7), "ab&amp;");
    }

    #[test]
    fn truncate_chars_adds_ellipsis_only_when_needed() {
        assert_eq!(truncate_chars("abc", 3), "abc");
        assert_eq!(truncate_chars("abcd", 3), "abc…");
        assert_eq!(truncate_chars("", 5), "");
        assert_eq!(truncate_chars("привет", 2), "пр…");
    }
}