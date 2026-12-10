//! mailnotify — демон-следилка за почтовым ящиком (IMAP) с уведомлениями
//! о новых письмах в Telegram-бота.
//!
//! Поддерживаются пресеты провайдеров (mail.ru, gmail, yandex, outlook,
//! custom) и произвольные серверы; фильтр отправителей — whitelist или
//! blacklist. Нюанс Outlook: личные аккаунты с сентября 2024 не принимают
//! basic auth (нужен XOAUTH2) — при запуске печатается предупреждение.

mod config;
mod filter;
mod imap_mail;
mod notify;
mod onboard;
mod render;
mod state;
mod telegram;

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::Result;

use crate::imap_mail::MailEvent;

/// Ёмкость bounded-канала событий (письмо → отправка в Telegram). При
/// переполнении уведомление дропается с логом (см. imap_mail.rs), чтобы
/// очередь не росла бесконечно.
const EVENT_QUEUE_CAPACITY: usize = 100;

/// Общий таймаут на отправку одного уведомления — страховка от зависшей
/// отправки, чтобы задача отправки не блокировалась навечно.
const NOTIFICATION_TIMEOUT: Duration = Duration::from_secs(100);

/// Сколько ждать финального дренажа очереди отправки при остановке.
const DRAIN_TIMEOUT: Duration = Duration::from_secs(30);

/// Сколько ждать прихода события во время дренажа очереди после остановки.
/// Зависший в idle.wait_while воркер закроет канал нескоро, поэтому задача
/// отправки знает о shutdown и докачивает очередь по таймауту вместо
/// ожидания закрытия канала (пункт 2 ревью). Окно дренажа заведомо меньше
/// [`DRAIN_TIMEOUT`], чтобы уложиться в общий лимит main.
const DRAIN_QUEUE_TIMEOUT: Duration = Duration::from_secs(10);

/// Начальная задержка первой попытки определить chat_id через getUpdates.
const CHAT_RESOLVE_INITIAL_DELAY: Duration = Duration::from_secs(10);
/// Максимальная задержка попыток определить chat_id (бэк-офф).
const CHAT_RESOLVE_MAX_DELAY: Duration = Duration::from_secs(300);

#[tokio::main(flavor = "multi_thread")]
async fn main() -> Result<()> {
    // Как можно раньше: переводим консоль в UTF-8, чтобы даже вывод --help
    // не превратился в кашу на консолях с не-UTF8 кодовой страницей.
    logging::enable_utf8_console();
    install_panic_hook();

    let (mode, config_path) = parse_args()?;
    match mode {
        // Мастер-опросник (TUI): сохранить конфиг, затем запустить демон.
        Mode::Onboard => onboard::run(&config_path)?,
        Mode::Daemon => {
            // Если config.toml отсутствует — автоматически запускаем онбординг.
            if !config_path.exists() {
                onboard::run(&config_path)?;
            }
        }
    }

    let config = config::Config::load(&config_path)?;

    logging::init(Some(Path::new(&config.settings.log_file)));
    logging::info(&format!(
        "mailnotify запущен; конфиг: {}",
        config_path.display()
    ));

    // Защита от второго экземпляра: лок-файл с PID (пункт 10 ревью).
    let instance_lock = acquire_instance_lock()?;

    let sender_filter = filter::SenderFilter::new(&config.filter.senders, config.filter.mode);
    match sender_filter.mode() {
        config::FilterMode::Whitelist if sender_filter.is_empty() => {
            logging::warn("filter.senders пуст (whitelist) — уведомления отправляться не будут");
        }
        config::FilterMode::Blacklist if sender_filter.is_empty() => {
            logging::info("filter.senders пуст (blacklist) — уведомления придут обо всех");
        }
        _ => {}
    }
    // Предупреждение о записях вида «Иван <addr@x.ru>»: из них берётся адрес
    // в угловых скобках (иначе такая запись никогда не сматчилась бы — пункт 17).
    for sender in &config.filter.senders {
        let trimmed = sender.trim();
        if trimmed.contains('<') || trimmed.contains('>') {
            logging::warn(&format!(
                "filter.senders: запись \"{trimmed}\" — будет взят адрес в <...> \
                 как точный; проверьте формат"
            ));
        }
    }

    // Персистентное состояние чтения (last_uid/uidvalidity) — переживает
    // перезапуски: письма, пришедшие пока демон был выключен, не теряются.
    let state = Arc::new(state::StateStore::load(state::resolve_path(
        &config.settings.state_file,
    )));

    // Раскрываем ящики по папкам: по воркера на каждую папку.
    let mut mailboxes = Vec::new();
    for mailbox in &config.mailboxes {
        for resolved in mailbox.resolve()? {
            if resolved.provider == config::Provider::Outlook {
                logging::warn(&format!(
                    "ящик \"{}\": провайдер Outlook — личные аккаунты с сентября 2024 \
                     не принимают basic auth (нужен XOAUTH2); вход может не удаться",
                    resolved.name
                ));
            }
            mailboxes.push(resolved);
        }
    }

    let shutdown = Arc::new(AtomicBool::new(false));

    // bounded-канал: IMAP-воркеры пишут события, асинхронная задача отправки
    // читает их и не блокирует воркеры на медленных запросах к Telegram.
    let (tx, rx) = tokio::sync::mpsc::channel::<MailEvent>(EVENT_QUEUE_CAPACITY);
    for mailbox in &mailboxes {
        imap_mail::spawn_worker(
            mailbox.clone(),
            sender_filter.clone(),
            config.settings.preview_chars,
            Duration::from_secs(config.settings.reconnect_delay_secs),
            Arc::clone(&state),
            tx.clone(),
            Arc::clone(&shutdown),
        );
    }
    // Своей копии у демона нет: канал закроется, когда воркеры завершатся.
    drop(tx);

    logging::info(&format!(
        "наблюдаем папок ящиков: {}; записей в фильтре: {}",
        mailboxes.len(),
        config.filter.senders.len()
    ));

    // Асинхронная задача отправки: прямая доставка в Telegram своего бота.
    // validate() гарантирует наличие [telegram] с bot_token; match — на
    // случай прямого вызова без validate().
    let telegram_cfg = match &config.telegram {
        Some(cfg) => cfg,
        None => anyhow::bail!("не задан [telegram]: укажите bot_token вашего бота"),
    };
    let telegram = telegram::TelegramClient::new(&telegram_cfg.bot_token)?;
    // chat_id: явное значение в конфиге имеет приоритет. Иначе — сохранённое
    // в state (security-аудит: чат, определённый на первом запуске, переиспользуется
    // как «дефолт», и после перезапуска демон НЕ перепривязывается через
    // getUpdates — иначе чат третьего лица, написавшего боту пока демон был
    // выключен, мог бы снова стать «последним private-чатом»). Если ничего нет —
    // автоопределяем через getUpdates (первый запуск); результат сохраняется
    // в state (см. resolve_chat_id_step).
    let chat_id = match telegram_cfg.chat_id {
        Some(id) => {
            logging::info(&format!("chat_id взят из конфига: {id}"));
            Some(id)
        }
        None => match state.get_chat_id() {
            Some(id) => {
                logging::info(&format!(
                    "chat_id взят из state (определён при предыдущем запуске): {id}"
                ));
                Some(id)
            }
            None => {
                logging::info("chat_id будет определён автоматически через getUpdates");
                None
            }
        },
    };
    let send_task = tokio::spawn(run_send_loop(
        rx,
        telegram,
        chat_id,
        Arc::clone(&state),
        Arc::clone(&shutdown),
    ));

    // Ждём Ctrl+C.
    let _ = tokio::signal::ctrl_c().await;
    logging::info("получен Ctrl+C — корректная остановка");
    shutdown.store(true, Ordering::Relaxed);

    // Финальный дренаж: даём задаче отправки дослать накопленное. Задача
    // отправки знает о shutdown и докачивает очередь по таймауту
    // (DRAIN_QUEUE_TIMEOUT), а не ждёт закрытия канала: зависший в
    // idle.wait_while воркер закроет его нескоро (пункт 2 ревью). Если кто-то
    // всё же завис — не ждём вечно (пункт 14 ревью: обычный return вместо
    // process::exit).
    match tokio::time::timeout(DRAIN_TIMEOUT, send_task).await {
        Ok(_) => {}
        Err(_) => logging::warn("не дождались завершения отправки за отведённое время — завершаюсь"),
    }

    logging::info("mailnotify остановлен");
    drop(instance_lock);
    Ok(())
}

/// Режим работы: демон или онбординг (мастер-опросник).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Демон: IMAP → Telegram (свой бот, bot_token).
    Daemon,
    /// Онбординг: TUI-мастер настройки, затем запуск демона.
    Onboard,
}

/// Разобрать аргументы командной строки: подкоманду (`onboard`) и `-c/--config <путь>`.
fn parse_args() -> Result<(Mode, PathBuf)> {
    let mut args = std::env::args().skip(1);
    let mut mode = Mode::Daemon;
    let mut config_path = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "onboard" => mode = Mode::Onboard,
            "-c" | "--config" => {
                let path = args
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("для опции {arg} нужно значение"))?;
                config_path = Some(PathBuf::from(path));
            }
            "-h" | "--help" => {
                println!(
                    "mailnotify — коннектор «любая почта → Telegram-бот».\n\n\
                     Использование:\n\
                     \x20 mailnotify [-c <путь к config.toml>]        демон (уведомления о письмах)\n\
                     \x20 mailnotify onboard [-c <путь к config.toml>] мастер настройки (TUI)\n\n\
                     По умолчанию берётся config.toml рядом с исполняемым файлом.\n\
                     Если config.toml отсутствует, демон запускает мастер настройки (onboard)."
                );
                std::process::exit(0);
            }
            other => anyhow::bail!("неизвестный аргумент: {other} (см. --help)"),
        }
    }
    Ok((mode, config_path.unwrap_or_else(default_config_path)))
}

/// Путь к конфигу демона по умолчанию: config.toml рядом с исполняемым файлом.
fn default_config_path() -> PathBuf {
    sibling_config_path("config.toml")
}

/// Файл `name` в каталоге исполняемого файла (или cwd — best effort).
fn sibling_config_path(name: &str) -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(name)))
        .unwrap_or_else(|| PathBuf::from(name))
}

/// Заблокировать запуск второго экземпляра демона: лок-файл с PID.
///
/// Файл создаётся атомарно (create_new). Если файл занят и процесс жив — это
/// второй экземпляр (понятная ошибка, код 2). Если процесс мёртв (устаревший
/// лок после сбоя) — захватываем файл.
pub(crate) fn acquire_instance_lock() -> Result<InstanceLock> {
    let path = instance_lock_path();
    loop {
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                use std::io::Write;
                let _ = writeln!(file, "{}", std::process::id());
                let _ = file.flush();
                return Ok(InstanceLock { path });
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                if let Some(pid) = read_lock_pid(&path) {
                    if process_alive(pid) {
                        logging::error(&format!(
                            "уже запущен другой экземпляр mailnotify (демон), PID {pid} — \
                             лок: {}. Если это ошибка, удалите лок-файл и повторите запуск.",
                            path.display()
                        ));
                        std::process::exit(2);
                    }
                }
                // Лок устарел (процесс мёртв или PID непрочитаем) — захватываем.
                let _ = std::fs::remove_file(&path);
            }
            Err(error) => {
                logging::error(&format!(
                    "не удалось создать лок-файл {}: {error}",
                    path.display()
                ));
                std::process::exit(2);
            }
        }
    }
}

/// Лок-файл экземпляра; при Drop удаляется (корректное освобождение).
pub(crate) struct InstanceLock {
    path: PathBuf,
}

impl Drop for InstanceLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Путь лок-файла демона в per-user рантайм-каталоге.
///
/// На Linux это XDG_RUNTIME_DIR (/run/user/UID, режим 0700 — чужие пользователи
/// не могут заранее создать там файл, пункт 8 аудита: world-writable /tmp
/// позволял любому локальному юзеру пре-создать лок с живым PID и устроить DoS
/// старта). На Windows/macOS `std::env::temp_dir()` уже per-user. Фолбэк —
/// системный temp.
fn instance_lock_path() -> PathBuf {
    runtime_base_dir().join("mailnotify-daemon.lock")
}

/// Per-user базовый каталог для лок-файлов (пункт 8 аудита).
fn runtime_base_dir() -> PathBuf {
    // На Linux XDG_RUNTIME_DIR per-user (0700) — чужие юзеры файл не пре-создадут.
    #[cfg(target_os = "linux")]
    {
        if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
            let path = PathBuf::from(dir);
            if path.is_dir() {
                return path;
            }
        }
    }
    // На Windows/macOS temp_dir() уже изолирован по пользователю.
    std::env::temp_dir()
}

/// Прочитать PID из лок-файла.
fn read_lock_pid(path: &Path) -> Option<u32> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

/// Жив ли процесс с данным PID.
#[cfg(windows)]
fn process_alive(pid: u32) -> bool {
    // tasklist есть в любой Windows; сообщение «нет подходящих задач» не
    // содержит цифр, поэтому поиск PID в выводе надёжен вне зависимости от локали.
    match std::process::Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/NH"])
        .output()
    {
        Ok(out) => String::from_utf8_lossy(&out.stdout).contains(&pid.to_string()),
        // Не смогли проверить — считаем живым (консервативно, не отберём лок).
        Err(_) => true,
    }
}

/// Жив ли процесс с данным PID.
#[cfg(not(windows))]
fn process_alive(pid: u32) -> bool {
    std::path::Path::new(&format!("/proc/{pid}")).exists()
}

/// Выставить права «только владелец» (0600) на unix. Файлы демона содержат
/// секреты (токен бота, пароли) или PII (логи: отправители/темы; state: email
/// владельца в ключах) — дефолтные 0644 читаемы всеми локальными
/// пользователями. На других ОС — no-op. Общая утилита (logging, state,
/// онбординг).
#[cfg(unix)]
pub(crate) fn set_owner_only(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(|err| {
        anyhow::anyhow!(
            "не удалось выставить права 0600 на {}: {err}",
            path.display()
        )
    })
}

/// См. #[cfg(unix)]-версию.
#[cfg(not(unix))]
pub(crate) fn set_owner_only(_path: &Path) -> Result<()> {
    Ok(())
}

/// Одна попытка определить chat_id через getUpdates.
///
/// При успехе chat_id сохраняется в state (security-аудит: при последующих
/// запусках он берётся как «дефолт», демон не перепривязывается через
/// getUpdates), и логируется крупное предупреждение с кандидатом-отправителем
/// (username/first_name) — чтобы владелец заметил, если боту написал чужой.
///
/// При неудаче логируется инструкция («напишите боту любое сообщение»)
/// и задержка увеличивается (бэк-офф); следующее время попытки
/// записывается в `next_chat_attempt`.
///
/// Особый случай — 409 Conflict (у бота webhook или getUpdates опрашивает
/// другой клиент): первый 409 объясняется один раз отдельным сообщением
/// (`conflict_warned`), дальнейшие попытки — обычное сообщение с бэк-оффом,
/// чтобы не заспамить лог на каждой попытке.
async fn resolve_chat_id_step(
    telegram: &telegram::TelegramClient,
    state: &state::StateStore,
    chat_id: &mut Option<i64>,
    chat_delay: &mut Duration,
    next_chat_attempt: &mut tokio::time::Instant,
    conflict_warned: &mut bool,
) {
    match telegram.resolve_chat_id().await {
        Ok((id, _chat_type, sender)) => {
            *chat_id = Some(id);
            // Сохраняем определённый chat_id в state: при следующих запусках
            // он берётся как «дефолт» (без перепривязки через getUpdates —
            // security-аудит: иначе чат третьего лица мог бы снова стать
            // «последним private-чатом» после перезапуска).
            state.set_chat_id(id);
            // Крупное предупреждение при привязке (пункт 2 аудита):
            // автоопределение берёт последний private-чат, но если боту раньше
            // написал третье лицо, привязка могла уйти в его чат. Логируем
            // кандидата-отправителя (username/first_name), чтобы владелец
            // заметил чужака (PII в логе — в рамках уже задокументированного).
            let sender_info = match sender.as_deref() {
                Some(label) if !label.is_empty() => format!(" Кандидат-отправитель: {label}."),
                _ => String::new(),
            };
            logging::warn(&format!(
                "chat_id определён автоматически через getUpdates: {id}.{sender_info}\n\
                 ВНИМАНИЕ: убедитесь, что это ВАШ чат — автоопределение берёт \
                 последний private-чат, и если боту раньше написал третье лицо, \
                 привязка могла уйти в его чат. Чтобы исключить это, задайте \
                 chat_id явно в [telegram] конфиге."
            ));
        }
        Err(error) => {
            *chat_delay = (*chat_delay * 2).min(CHAT_RESOLVE_MAX_DELAY);
            if telegram::is_conflict(&error) && !*conflict_warned {
                *conflict_warned = true;
                logging::warn(
                    "getUpdates вернул 409 Conflict: у бота установлен webhook \
                     или getUpdates опрашивает другой клиент (например, второй \
                     экземпляр демона с тем же токеном). Автоопределение chat_id \
                     работать не будет — задайте chat_id явно в [telegram] \
                     конфиге (см. README, «Траблшутинг»).",
                );
            } else {
                logging::warn(&format!(
                    "chat_id не определён: {}. Напишите боту любое сообщение — \
                     чат определится автоматически. Следующая попытка через {} сек.",
                    telegram.hide_secret(&format!("{error:#}")),
                    chat_delay.as_secs()
                ));
            }
        }
    }
    *next_chat_attempt = tokio::time::Instant::now() + *chat_delay;
}

/// Асинхронная задача отправки уведомлений: читает события из bounded-канала
/// и шлёт их в Telegram, не блокируя IMAP-воркеры. Автоопределение chat_id
/// живёт здесь же.
async fn run_send_loop(
    mut rx: tokio::sync::mpsc::Receiver<MailEvent>,
    telegram: telegram::TelegramClient,
    mut chat_id: Option<i64>,
    state: Arc<state::StateStore>,
    shutdown: Arc<AtomicBool>,
) {
    // Состояние автоопределения chat_id (бэк-офф попыток).
    // Первая попытка — через CHAT_RESOLVE_INITIAL_DELAY после старта.
    let mut chat_delay = CHAT_RESOLVE_INITIAL_DELAY;
    let mut next_chat_attempt = tokio::time::Instant::now() + CHAT_RESOLVE_INITIAL_DELAY;
    // 409 Conflict объясняем в логе один раз (см. resolve_chat_id_step).
    let mut conflict_warned = false;

    loop {
        // Запрошена остановка: докачиваем остаток очереди по таймауту и
        // выходим. Зависший в idle.wait_while воркер закроет канал нескоро
        // (пункт 2 ревью), поэтому не ждём его закрытия, а дренажем в окно
        // DRAIN_QUEUE_TIMEOUT — накопленные уведомления не теряются.
        if shutdown.load(Ordering::Relaxed) {
            match tokio::time::timeout(DRAIN_QUEUE_TIMEOUT, rx.recv()).await {
                Ok(Some(event)) => {
                    send_notification(&telegram, chat_id, event).await;
                    continue;
                }
                Ok(None) => break, // канал закрыт — очередь пуста
                Err(_) => {
                    logging::warn(
                        "не дождались дренажа очереди событий за отведённое время — завершаю отправку",
                    );
                    break;
                }
            }
        }
        tokio::select! {
            maybe_event = rx.recv() => {
                match maybe_event {
                    Some(event) => {
                        // Если chat_id ещё не определён и пришёл черёд попытки — пробуем.
                        if chat_id.is_none()
                            && tokio::time::Instant::now() >= next_chat_attempt
                        {
                            resolve_chat_id_step(&telegram, &state, &mut chat_id, &mut chat_delay, &mut next_chat_attempt, &mut conflict_warned).await;
                        }
                        send_notification(&telegram, chat_id, event).await;
                    }
                    None => {
                        logging::info("канал событий закрыт — завершаю отправку");
                        break;
                    }
                }
            }
            // Периодические попытки определить chat_id, пока он не определён.
            _ = tokio::time::sleep_until(next_chat_attempt), if chat_id.is_none() => {
                resolve_chat_id_step(&telegram, &state, &mut chat_id, &mut chat_delay, &mut next_chat_attempt, &mut conflict_warned).await;
            }
        }
    }
}

/// Отправить уведомление о новом письме; чат может быть ещё не определён.
/// Отправка обёрнута в общий таймаут [`NOTIFICATION_TIMEOUT`].
async fn send_notification(telegram: &telegram::TelegramClient, chat_id: Option<i64>, event: MailEvent) {
    match chat_id {
        Some(id) => {
            let text = notify::format_notification(&event);
            let outcome =
                tokio::time::timeout(NOTIFICATION_TIMEOUT, telegram.send_message(id, &text)).await;
            match outcome {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    // Ошибка одного уведомления не роняет демон; send_message
                    // уже сделал отведённые попытки. Письмо остаётся непрочитанным
                    // на сервере IMAP — в почтовом клиенте оно будет видно.
                    logging::error(&format!(
                        "не удалось отправить уведомление (письмо останется непрочитанным \
                         на сервере): {}",
                        telegram.hide_secret(&format!("{error:#}"))
                    ));
                }
                Err(_) => {
                    logging::error(
                        "таймаут отправки уведомления (письмо останется непрочитанным на сервере)",
                    );
                }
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

pub(crate) mod logging {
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
                    // Лог содержит PII (отправители/темы писем) — закрываем
                    // права до «только владелец» (0600 на unix). Best effort:
                    // ошибку не логируем (логгер ещё не готов), не роняем демон.
                    let _ = crate::set_owner_only(path);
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

