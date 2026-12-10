//! mailnotify — демон-следилка за почтовым ящиком Mail.ru (IMAP).
//!
//! Новые письма от whitelist-отправителей шлются уведомлением в Telegram-бота.
//! Outlook намеренно не поддерживается.

mod config;
mod filter;
mod imap_mail;
mod render;
mod telegram;

use std::{
    net::TcpListener,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::Result;

use crate::imap_mail::MailEvent;

/// Порт блокировки «второго экземпляра» (см. [`acquire_instance_lock`]).
///
/// Слушается только 127.0.0.1 и ни с чем не соединяется: сам факт занятости
/// порта означает, что другой экземпляр mailnotify уже работает.
const INSTANCE_LOCK_PORT: u16 = 47654;

/// Начальная задержка первой попытки определить chat_id через getUpdates.
const CHAT_RESOLVE_INITIAL_DELAY: Duration = Duration::from_secs(10);
/// Максимальная задержка попыток определить chat_id (бэк-офф).
const CHAT_RESOLVE_MAX_DELAY: Duration = Duration::from_secs(300);

/// Лимит длины сообщения Telegram (sendMessage).
const TELEGRAM_LIMIT: usize = 4096;
/// Наш предел с запасом на экранирование и «…».
const NOTIFICATION_LIMIT: usize = TELEGRAM_LIMIT - 6;

#[tokio::main(flavor = "multi_thread")]
async fn main() -> Result<()> {
    // Как можно раньше: переводим консоль в UTF-8, чтобы даже вывод --help
    // не превратился в кашу на консолях с не-UTF8 кодовой страницей.
    logging::enable_utf8_console();
    install_panic_hook();

    let config_path = parse_config_path()?;
    let config = config::Config::load(&config_path)?;

    logging::init(Some(Path::new(&config.settings.log_file)));
    logging::info(&format!(
        "mailnotify запущен; конфиг: {}",
        config_path.display()
    ));

    // Защита от второго экземпляра (например, ручной запуск параллельно
    // с задачей планировщика — дубли уведомлений и гонка за состоянием).
    let instance_lock = acquire_instance_lock();

    let sender_filter = filter::SenderFilter::new(&config.filter.senders);
    if sender_filter.is_empty() {
        logging::warn("filter.senders пуст — уведомления отправляться не будут");
    }

    let shutdown = Arc::new(AtomicBool::new(false));

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<MailEvent>();
    for mailbox in &config.mailboxes {
        imap_mail::spawn_worker(
            mailbox.clone(),
            sender_filter.clone(),
            config.settings.preview_chars,
            Duration::from_secs(config.settings.reconnect_delay_secs),
            tx.clone(),
            Arc::clone(&shutdown),
        );
    }

    let telegram = telegram::TelegramClient::new(&config.telegram.bot_token)?;
    let mut chat_id = config.telegram.chat_id;

    // Состояние автоопределения chat_id (бэк-офф попыток).
    // Первая попытка — через CHAT_RESOLVE_INITIAL_DELAY после старта.
    let mut chat_delay = CHAT_RESOLVE_INITIAL_DELAY;
    let mut next_chat_attempt = tokio::time::Instant::now() + CHAT_RESOLVE_INITIAL_DELAY;

    logging::info(&format!(
        "наблюдаем ящиков: {}; записей в whitelist: {}",
        config.mailboxes.len(),
        config.filter.senders.len()
    ));
    match chat_id {
        Some(id) => logging::info(&format!("chat_id взят из конфига: {id}")),
        None => logging::info("chat_id будет определён автоматически через getUpdates"),
    }

    let ctrl_c = tokio::signal::ctrl_c();
    tokio::pin!(ctrl_c);

    loop {
        tokio::select! {
            maybe_event = rx.recv() => {
                match maybe_event {
                    Some(event) => {
                        // Если chat_id ещё не определён и пришёл черёд попытки — пробуем.
                        if chat_id.is_none()
                            && tokio::time::Instant::now() >= next_chat_attempt
                        {
                            resolve_chat_id_step(&telegram, &mut chat_id, &mut chat_delay, &mut next_chat_attempt).await;
                        }
                        send_notification(&telegram, chat_id, event).await;
                    }
                    None => {
                        logging::info("канал событий закрыт — завершаю работу");
                        break;
                    }
                }
            }
            _ = &mut ctrl_c => {
                logging::info("получен Ctrl+C — корректная остановка");
                shutdown.store(true, Ordering::Relaxed);
                // Вычитываем оставшиеся события, чтобы уже полученные письма
                // не потерялись молча.
                let mut drained = 0usize;
                while let Ok(event) = rx.try_recv() {
                    drained += 1;
                    send_notification(&telegram, chat_id, event).await;
                }
                if drained > 0 {
                    logging::info(&format!(
                        "перед выходом обработано отложенных событий: {drained}"
                    ));
                }
                break;
            }
            // Периодические попытки определить chat_id, пока он не определён.
            _ = tokio::time::sleep_until(next_chat_attempt), if chat_id.is_none() => {
                resolve_chat_id_step(&telegram, &mut chat_id, &mut chat_delay, &mut next_chat_attempt).await;
            }
        }
    }

    logging::info("mailnotify остановлен");
    drop(instance_lock);
    std::process::exit(0);
}

/// Разобрать аргументы командной строки: `-c/--config <путь>`.
fn parse_config_path() -> Result<PathBuf> {
    let mut args = std::env::args().skip(1);
    let mut config_path = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-c" | "--config" => {
                let path = args
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("для опции {arg} нужно значение"))?;
                config_path = Some(PathBuf::from(path));
            }
            "-h" | "--help" => {
                println!(
                    "mailnotify — демон уведомлений о новых письмах Mail.ru в Telegram.\n\n\
                     Использование: mailnotify [-c <путь к config.toml>]\n\
                     По умолчанию берётся config.toml рядом с исполняемым файлом."
                );
                std::process::exit(0);
            }
            other => anyhow::bail!("неизвестный аргумент: {other} (см. --help)"),
        }
    }
    Ok(config_path.unwrap_or_else(default_config_path))
}

/// Путь к конфигу по умолчанию: config.toml рядом с исполняемым файлом.
fn default_config_path() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("config.toml")))
        .unwrap_or_else(|| PathBuf::from("config.toml"))
}

/// Заблокировать запуск второго экземпляра: bind TcpListener на редком порту.
///
/// Сокет удерживается до конца работы демона; прослушивание не ведётся,
/// порт используется только как флаг занятости. При занятости — понятная
/// ошибка и выход (коды 2).
fn acquire_instance_lock() -> TcpListener {
    match TcpListener::bind(("127.0.0.1", INSTANCE_LOCK_PORT)) {
        Ok(listener) => listener,
        Err(error) => {
            // Порт мог занять не только второй экземпляр демона, но и
            // постороннее ПО — формулировка не утверждает наверняка.
            logging::error(&format!(
                "порт {INSTANCE_LOCK_PORT} на 127.0.0.1 занят ({error}) — возможно, уже \
                 запущен другой экземпляр mailnotify. Если это ошибка — убедитесь, что \
                 процесс mailnotify не работает и порт не держит другое ПО, и повторите \
                 запуск."
            ));
            std::process::exit(2);
        }
    }
}

/// Одна попытка определить chat_id через getUpdates.
///
/// При неудаче логируется инструкция («напишите боту любое сообщение»)
/// и задержка увеличивается (бэк-офф); следующее время попытки
/// записывается в `next_chat_attempt`.
async fn resolve_chat_id_step(
    telegram: &telegram::TelegramClient,
    chat_id: &mut Option<i64>,
    chat_delay: &mut Duration,
    next_chat_attempt: &mut tokio::time::Instant,
) {
    match telegram.resolve_chat_id().await {
        Ok((id, chat_type)) => {
            *chat_id = Some(id);
            logging::info(&format!(
                "chat_id определён автоматически через getUpdates: {id} (тип чата: {chat_type})"
            ));
        }
        Err(error) => {
            *chat_delay = (*chat_delay * 2).min(CHAT_RESOLVE_MAX_DELAY);
            logging::warn(&format!(
                "chat_id не определён: {}. Напишите боту любое сообщение — \
                 чат определится автоматически. Следующая попытка через {} сек.",
                telegram.hide_secret(&format!("{error:#}")),
                chat_delay.as_secs()
            ));
        }
    }
    *next_chat_attempt = tokio::time::Instant::now() + *chat_delay;
}

/// Отправить уведомление о новом письме; чат может быть ещё не определён.
async fn send_notification(telegram: &telegram::TelegramClient, chat_id: Option<i64>, event: MailEvent) {
    match chat_id {
        Some(id) => {
            let text = format_notification(&event);
            if let Err(error) = telegram.send_message(id, &text).await {
                // Ошибка одного уведомления не роняет демон; send_message
                // уже сделал отведённые попытки. Письмо остаётся непрочитанным
                // на сервере IMAP — в почтовом клиенте оно будет видно.
                logging::error(&format!(
                    "не удалось отправить уведомление (письмо останется непрочитанным \
                     на сервере): {}",
                    telegram.hide_secret(&format!("{error:#}"))
                ));
            }
        }
        None => {
            logging::warn(&format!(
                "уведомление пропущено (chat_id не определён): \
                 ящик \"{}\", от: {}, тема: {}. \
                 Напишите боту любое сообщение.",
                event.mailbox, event.from, event.subject
            ));
        }
    }
}

/// Собрать текст уведомления (Telegram HTML parse_mode), уложившись
/// в [`NOTIFICATION_LIMIT`].
///
/// Все пользовательские данные экранируются. При переполнении сначала
/// режется превью, затем тема (с «…»); финальная жёсткая обрезка не оставляет
/// «висящих» HTML-сущностей.
fn format_notification(event: &MailEvent) -> String {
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

/// Panic hook: причину паники писать в лог (и stdout), а не только в stderr.
fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let payload = if let Some(text) = info.payload().downcast_ref::<&str>() {
            text.to_string()
        } else if let Some(text) = info.payload().downcast_ref::<String>() {
            text.clone()
        } else {
            "неизвестная паника".to_string()
        };
        let location = info
            .location()
            .map(|loc| format!("{}:{}", loc.file(), loc.line()))
            .unwrap_or_else(|| "<неизвестное место>".to_string());
        logging::error(&format!("паника: {payload} (в {location})"));
    }));
}

mod logging {
    //! Лёгкий хелпер логирования: вывод в stdout и одновременная дописка
    //! в файл с временными метками. Без внешних зависимостей.

    use std::{
        fs::{File, OpenOptions},
        io::Write,
        path::Path,
        sync::{Mutex, OnceLock},
    };

    static LOGGER: OnceLock<Mutex<Option<Inner>>> = OnceLock::new();

    struct Inner {
        file: Option<File>,
        tz_offset_secs: i64,
    }

    /// Инициализировать логирование.
    ///
    /// Если `log_file` указан и файл открывается, сообщения дополнительно
    /// дописываются в него. Если открыть файл не удалось, используется
    /// только stdout (предупреждение печатается в stderr).
    pub fn init(log_file: Option<&Path>) {
        enable_utf8_console();
        let tz_offset_secs = detect_tz_offset_secs();
        let file = log_file.and_then(|path| {
            match OpenOptions::new().create(true).append(true).open(path) {
                Ok(mut file) => {
                    // Для нового файла пишем UTF-8 BOM: так содержимое
                    // корректно читается, в том числе PowerShell 5.1 (Get-Content).
                    if let Ok(metadata) = file.metadata() {
                        if metadata.len() == 0 {
                            let _ = file.write_all(&[0xEF, 0xBB, 0xBF]);
                        }
                    }
                    Some(file)
                }
                Err(error) => {
                    eprintln!(
                        "предупреждение: не удалось открыть файл лога {}: {error}; \
                         логируются только в stdout",
                        path.display()
                    );
                    None
                }
            }
        });
        let _ = LOGGER.set(Mutex::new(Some(Inner {
            file,
            tz_offset_secs,
        })));
    }

    /// Переключить кодовую страницу консоли на UTF-8 (65001),
    /// чтобы кириллица в stdout не превращалась в кашу.
    /// Best effort: при неудаче ничего не меняем. Вызывается как можно
    /// раньше в main, чтобы UTF-8 был включён и для вывода до инициализации
    /// логера (например, для --help).
    #[cfg(windows)]
    pub fn enable_utf8_console() {
        extern "system" {
            fn SetConsoleOutputCP(code_page: u32) -> i32;
        }
        unsafe {
            SetConsoleOutputCP(65001);
        }
    }

    #[cfg(not(windows))]
    pub fn enable_utf8_console() {}

    fn log(level: &str, message: &str) {
        let Some(lock) = LOGGER.get() else {
            // Логирование ещё не инициализировано — печатаем в stdout.
            println!("[{level}] {message}");
            return;
        };
        let Ok(mut guard) = lock.lock() else {
            // Мьютекс отравлен (например, паника под захватом) — фолбэк в stderr.
            eprintln!("[{level}] {message}");
            return;
        };
        match guard.as_mut() {
            Some(inner) => {
                let timestamp = format_timestamp(inner.tz_offset_secs);
                let line = format!("{timestamp} [{level}] {message}");
                let mut stdout = std::io::stdout().lock();
                let _ = writeln!(stdout, "{line}");
                let _ = stdout.flush();
                if let Some(file) = inner.file.as_mut() {
                    let _ = writeln!(file, "{line}");
                    let _ = file.flush();
                }
            }
            None => println!("[{level}] {message}"),
        }
    }

    pub fn info(message: &str) {
        log("INFO", message);
    }

    pub fn warn(message: &str) {
        log("WARN", message);
    }

    pub fn error(message: &str) {
        log("ERROR", message);
    }

    /// Текущая местная временная метка: "ГГГГ-ММ-ДД ЧЧ:ММ:СС".
    fn format_timestamp(offset_secs: i64) -> String {
        let epoch_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_secs() as i64)
            .unwrap_or(0);
        let local_secs = epoch_secs + offset_secs;
        let days = local_secs.div_euclid(86_400);
        let seconds_of_day = local_secs.rem_euclid(86_400);
        let (year, month, day) = civil_from_days(days);
        format!(
            "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}",
            seconds_of_day / 3600,
            (seconds_of_day % 3600) / 60,
            seconds_of_day % 60
        )
    }

    /// Дни от 1970-01-01 до гражданской даты (алгоритм Говарда Хиннанта).
    fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
        let z = days_since_epoch + 719_468;
        let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = doy - (153 * mp + 2) / 5 + 1;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = if month <= 2 { y + 1 } else { y };
        (year, month as u32, day as u32)
    }

    /// Смещение часового пояса в секундах (best effort через реестр;
    /// при неудаче 0 — время UTC).
    #[cfg(windows)]
    fn detect_tz_offset_secs() -> i64 {
        // ActiveTimeBias: число минут от UTC до местного времени
        // (соглашение Windows: для поясов восточнее UTC — отрицательное,
        // например -180 для MSK).
        let output = std::process::Command::new("reg")
            .args([
                "query",
                r"HKLM\SYSTEM\CurrentControlSet\Control\TimeZoneInformation",
                "/v",
                "ActiveTimeBias",
            ])
            .output();
        match output {
            Ok(output) if output.status.success() => {
                let text = String::from_utf8_lossy(&output.stdout);
                for line in text.lines() {
                    if let Some(bias_pos) = line.find("ActiveTimeBias") {
                        if let Some(hex_pos) = line[bias_pos..].find("0x") {
                            let hex = line[bias_pos + hex_pos + 2..].trim();
                            if let Ok(value) = i64::from_str_radix(hex, 16) {
                                // REG_DWORD трактуем как знаковое 32-битное число.
                                let value = if value > i32::MAX as i64 {
                                    value - (1_i64 << 32)
                                } else {
                                    value
                                };
                                return -(value as i64) * 60;
                            }
                        }
                    }
                }
                0
            }
            _ => 0,
        }
    }

    #[cfg(not(windows))]
    fn detect_tz_offset_secs() -> i64 {
        0
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn civil_from_days_known_dates() {
            assert_eq!(civil_from_days(0), (1970, 1, 1));
            assert_eq!(civil_from_days(-1), (1969, 12, 31));
            assert_eq!(civil_from_days(365), (1971, 1, 1)); // 1970 — не високосный
            assert_eq!(civil_from_days(19_723), (2024, 1, 1));
            assert_eq!(civil_from_days(20_454 + 343), (2026, 12, 10));
        }

        #[test]
        fn timestamp_has_expected_shape() {
            let timestamp = format_timestamp(0);
            assert_eq!(timestamp.len(), 19); // "ГГГГ-ММ-ДД ЧЧ:ММ:СС"
            assert_eq!(timestamp.chars().filter(|c| *c == '-').count(), 2);
            assert_eq!(timestamp.chars().filter(|c| *c == ':').count(), 2);
        }

        #[test]
        fn logging_before_init_does_not_panic() {
            // До init() сообщения должны просто печататься в stdout.
            super::info("до инициализации");
        }
    }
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