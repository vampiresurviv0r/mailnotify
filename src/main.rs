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

/// Общий бюджет на отправку одного уведомления — передаётся в send_message
/// как дедлайн (R7): она сама выходит по нему, поэтому внутренний худший
/// случай ретраев не может превысить этот бюджет.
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
/// Окно свежести автоопределения chat_id (H3): апдейт getUpdates
/// привязывается, только если его дата в пределах этого окна от старта
/// демона; старый апдейт (чат третьего лица, написавшего боту, пока демон
/// был выключен) не привязываем — логируем warn и ждём следующего.
const CHAT_FRESHNESS_WINDOW: Duration = Duration::from_secs(600);

// Два воркера вместо дефолтных num_CPUs (на машине пользователя 8, у каждого
// стек 2 МБ): у демона ровно одна длительная асинхронная задача (run_send_loop)
// плюс ожидание сигнала; внутри — только reqwest-запросы, таймауты и короткие
// файловые записи (logging/state), дополнительных воркеров не нужно.
#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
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

    // Защита от второго экземпляра: лок-файл с PID и путём к конфигу
    // (пункт 10 ревью; путь к конфигу в локе — item 7 ревью 0.2.0).
    // Логгер инициализируется ПОСЛЕ захвата лока (F1): иначе два
    // одновременных старта могли оба сдвинуть архивы ротации лога,
    // прежде чем один из них отвалится по локу.
    let instance_lock = acquire_instance_lock(&config_path)?;

    // Путь к логу резолвится в рантайме: на unix относительный путь — от
    // per-user каталога состояния (Linux/BSD — XDG, macOS — ~/Library/Application
    // Support; под systemd/launchd каталог запуска непредсказуем), на Windows
    // — от каталога запуска (прежнее поведение).
    let log_path = resolve_data_path(Path::new(&config.settings.log_file));
    logging::init(Some(&log_path));
    logging::info(&format!(
        "mailnotify запущен; конфиг: {}",
        config_path.display()
    ));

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
    // Битый файл не игнорируем молча: логируем warn и начинаем с пустого
    // состояния (R2).
    let (store, corrupt) = state::StateStore::load(state::resolve_path(
        &config.settings.state_file,
    ));
    if corrupt {
        logging::warn(
            "файл состояния не распарсился — начинаем с пустого состояния \
             (прогресс чтения с прежнего файла потерян)",
        );
    }
    let state = Arc::new(store);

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
    // H3: граница свежести апдейтов для автоопределения chat_id — «старт
    // демона минус окно»; апдейты старше не привязываем (см. resolve_chat_id).
    let chat_freshness_before = std::time::SystemTime::now() - CHAT_FRESHNESS_WINDOW;
    let send_task = tokio::spawn(run_send_loop(
        rx,
        telegram,
        chat_id,
        chat_freshness_before,
        Arc::clone(&state),
        Arc::clone(&shutdown),
    ));

    // Ждём сигнал остановки (Ctrl+C; на unix — также SIGTERM, см.
    // wait_shutdown_signal), затем общий путь завершения: дренаж очереди,
    // лог «остановлен», Drop лока.
    let signal = wait_shutdown_signal().await;
    logging::info(&format!("{signal} — корректная остановка"));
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

/// Ждём сигнал остановки и возвращаем его человекочитаемое имя для лога.
///
/// На unix обрабатывается также SIGTERM: `systemctl --user stop` и `launchctl
/// bootout`/`kickstart -k` шлют именно его — без обработки демон погибал бы
/// мгновенно (без дренажа очереди, без удаления лока, без лога остановки).
/// Если зарегистрировать обработчик SIGTERM не удалось — деградируем до
/// ожидания одного Ctrl+C (с предупреждением). Поведение Windows не
/// меняется: только Ctrl+C.
async fn wait_shutdown_signal() -> &'static str {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        match signal(SignalKind::terminate()) {
            Ok(mut sigterm) => tokio::select! {
                _ = tokio::signal::ctrl_c() => "получен Ctrl+C",
                _ = sigterm.recv() => "получен SIGTERM",
            },
            Err(err) => {
                logging::warn(&format!(
                    "не удалось зарегистрировать обработчик SIGTERM: {err} — \
                     жду только Ctrl+C"
                ));
                let _ = tokio::signal::ctrl_c().await;
                "получен Ctrl+C"
            }
        }
    }
    #[cfg(not(unix))]
    {
        // Ждём Ctrl+C.
        let _ = tokio::signal::ctrl_c().await;
        "получен Ctrl+C"
    }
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
                // Дефолтный путь к конфигу различается по платформам
                // (item 3 ревью 0.2.0): на unix — per-user каталог (Linux/BSD —
                // XDG, macOS — ~/Library), Windows — рядом с exe.
                #[cfg(target_os = "macos")]
                let default_hint = "По умолчанию (macOS) берётся \
                                    ~/Library/Application Support/mailnotify/config.toml \
                                    (приоритет — $XDG_CONFIG_HOME/mailnotify/config.toml, \
                                    если задан).";
                #[cfg(all(unix, not(target_os = "macos")))]
                let default_hint = "По умолчанию (Linux/Unix) берётся \
                                    $XDG_CONFIG_HOME/mailnotify/config.toml \
                                    (фолбэк $HOME/.config/mailnotify/config.toml).";
                #[cfg(not(unix))]
                let default_hint = "По умолчанию берётся config.toml рядом с исполняемым файлом.";
                println!(
                    "mailnotify — коннектор «любая почта → Telegram-бот».\n\n\
                     Использование:\n\
                     \x20 mailnotify [-c <путь к config.toml>]        демон (уведомления о письмах)\n\
                     \x20 mailnotify onboard [-c <путь к config.toml>] мастер настройки (TUI)\n\n\
                     {default_hint}\n\
                     Если config.toml отсутствует, демон запускает мастер настройки (onboard)."
                );
                std::process::exit(0);
            }
            other => anyhow::bail!("неизвестный аргумент: {other} (см. --help)"),
        }
    }
    Ok((mode, config_path.unwrap_or_else(default_config_path)))
}

/// Путь к конфигу демона по умолчанию.
///
/// На unix — per-user каталог конфигурации (config_dir): Linux/BSD — XDG
/// ($XDG_CONFIG_HOME/mailnotify, фолбэк $HOME/.config/mailnotify), macOS —
/// нативный ~/Library/Application Support/mailnotify: каталог рядом с exe
/// на Linux обычно read-only (/usr/bin), юзер туда не запишет. На Windows —
/// как раньше: config.toml рядом с исполняемым файлом. Приоритет -c/--config
/// сохраняется (parse_args).
fn default_config_path() -> PathBuf {
    #[cfg(unix)]
    {
        if let Some(dir) = config_dir() {
            return dir.join("config.toml");
        }
    }
    // Windows: рядом с исполняемым файлом; на unix без XDG_CONFIG_HOME/HOME —
    // тот же last-resort фолбэк.
    sibling_config_path("config.toml")
}

/// Файл `name` в каталоге исполняемого файла (или cwd — best effort).
fn sibling_config_path(name: &str) -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(name)))
        .unwrap_or_else(|| PathBuf::from(name))
}

/// Разрешить путь к data-файлу демона (лог, state-файл) в рантайме.
///
/// На unix относительный путь резолвится в per-user каталог состояния
/// (state_dir): Linux/BSD — XDG ($XDG_STATE_HOME/mailnotify, фолбэк
/// $HOME/.local/state/mailnotify), macOS — нативный
/// ~/Library/Application Support/mailnotify: под systemd/launchd/сервисом
/// каталог запуска непредсказуем (CWD — /), и писать state/логи в системные
/// каталоги юзер не может. Абсолютный путь — как есть. На Windows —
/// относительный путь от каталога запуска (прежнее поведение).
pub(crate) fn resolve_data_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        return path.to_path_buf();
    }
    #[cfg(unix)]
    {
        state_dir().join(path)
    }
    #[cfg(not(unix))]
    {
        std::env::current_dir()
            .map(|dir| dir.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    }
}

/// Per-user каталог конфигурации демона (unix).
///
/// $XDG_CONFIG_HOME/mailnotify имеет приоритет везде (соглашение XDG);
/// фолбэк: Linux/BSD — $HOME/.config/mailnotify, macOS — нативный
/// ~/Library/Application Support/mailnotify (~/Library per-user, по умолчанию
/// 0700 — защита от чужих локальных юзеров сохраняется). None — если не
/// задано ни XDG_CONFIG_HOME, ни HOME.
#[cfg(unix)]
fn config_dir() -> Option<PathBuf> {
    if let Some(dir) = absolute_env_dir("XDG_CONFIG_HOME") {
        return Some(dir.join("mailnotify"));
    }
    let home = home_dir()?;
    #[cfg(target_os = "macos")]
    {
        Some(home.join("Library").join("Application Support").join("mailnotify"))
    }
    #[cfg(not(target_os = "macos"))]
    {
        Some(home.join(".config").join("mailnotify"))
    }
}

/// Per-user каталог состояния демона (unix).
///
/// $XDG_STATE_HOME/mailnotify имеет приоритет везде; фолбэк: Linux/BSD —
/// $HOME/.local/state/mailnotify, macOS — тот же нативный каталог, что и
/// конфиг (~/Library/Application Support/mailnotify: config.toml + state +
/// лог в одном месте). Last resort — temp-каталог (когда HOME не задан;
/// консистентно с фолбэком лок-файла).
#[cfg(unix)]
fn state_dir() -> PathBuf {
    if let Some(dir) = absolute_env_dir("XDG_STATE_HOME") {
        return dir.join("mailnotify");
    }
    if let Some(home) = home_dir() {
        #[cfg(target_os = "macos")]
        {
            return home
                .join("Library")
                .join("Application Support")
                .join("mailnotify");
        }
        #[cfg(not(target_os = "macos"))]
        {
            return home.join(".local").join("state").join("mailnotify");
        }
    }
    // Last resort: ни XDG_STATE_HOME, ни HOME не заданы — temp-фолбэк
    // (явные 0700 + однократное предупреждение; security-ревью item 2).
    let dir = std::env::temp_dir().join("mailnotify");
    prepare_temp_fallback_dir(&dir);
    dir
}

/// Подготовить temp-фолбэк-каталог на unix (security-ревью item 2): temp
/// world-writable и путь предсказуем — создаём каталог с явными 0700 (best
/// effort: если каталог уже пре-создан чужим юзером, права могут не лечь)
/// и один раз за запуск печатаем предупреждение в stderr (логгер на этих
/// шагах ещё не инициализирован). На macOS используется так же при unset
/// HOME (тогда нативные пути ~/Library недоступны); текст предупреждения
/// общий для всех unix-систем (HOME/XDG_* — актуальный совет и там, и там).
#[cfg(unix)]
fn prepare_temp_fallback_dir(dir: &Path) {
    static WARNED: AtomicBool = AtomicBool::new(false);
    if !WARNED.swap(true, Ordering::Relaxed) {
        eprintln!(
            "предупреждение: HOME/XDG не заданы — данные демона (state/лог/лок) \
             в world-writable temp ({}); задайте HOME или XDG_STATE_HOME/XDG_CONFIG_HOME",
            dir.display()
        );
    }
    let _ = std::fs::create_dir_all(dir);
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
}

/// Значение переменной окружения как абсолютный каталог (соглашение XDG:
/// пути должны быть абсолютными; пустые/относительные значения игнорируются).
#[cfg(unix)]
fn absolute_env_dir(name: &str) -> Option<PathBuf> {
    let path = PathBuf::from(std::env::var_os(name)?);
    if path.is_absolute() {
        Some(path)
    } else {
        None
    }
}

/// Абсолютный путь домашнего каталога (unix): HOME, если задан и абсолютен.
#[cfg(unix)]
fn home_dir() -> Option<PathBuf> {
    absolute_env_dir("HOME")
}

/// Сколько раз перечитать пустой лок-файл, прежде чем считать его
/// устаревшим (R3: между create_new и записью PID другой экземпляр держит
/// лок пустым — это «занимается», а не «устарел»).
const LOCK_EMPTY_RETRIES: u32 = 5;
/// Пауза между перечитываниями пустого лок-файла (R3).
const LOCK_EMPTY_RETRY_DELAY: Duration = Duration::from_millis(200);

/// Заблокировать запуск второго экземпляра демона: лок-файл с PID и путём
/// к конфигу.
///
/// Файл создаётся атомарно (create_new). Если файл занят и процесс жив — это
/// второй экземпляр (понятная ошибка, код 2; в сообщении — путь к конфигу
/// занятого экземпляра, item 7 ревью 0.2.0). Если процесс мёртв (устаревший
/// лок после сбоя) — захватываем файл. Пустой файл (PID ещё не записан) —
/// короткий цикл ретраев, а не немедленный захват (R3).
pub(crate) fn acquire_instance_lock(config_path: &Path) -> Result<InstanceLock> {
    let path = instance_lock_path();
    // Каталог лока может ещё не существовать (фолбэки: ~/.cache/mailnotify
    // на Linux/BSD без XDG_RUNTIME_DIR, ~/Library/Caches/mailnotify на macOS):
    // создаём best effort — при неудаче ошибку даст create_new ниже (с путём
    // в сообщении).
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
        // Явные 0700 на каталог лока (security low №1): create_dir_all
        // создаёт каталог по umask (022 → 0755), и другие локальные юзеры
        // могли бы просматривать его содержимое. XDG_RUNTIME_DIR не трогаем —
        // там права выставляет менеджер сессии (systemd/logind); для
        // фолбэков (~/.cache/mailnotify на Linux/BSD, ~/Library/Caches/mailnotify
        // на macOS) ставим 0700 зеркально temp-фолбэку. Best effort: ошибки
        // игнорируем (на Windows-ветке блок не компилируется).
        #[cfg(unix)]
        {
            let from_xdg_runtime = std::env::var_os("XDG_RUNTIME_DIR")
                .map(|dir| PathBuf::from(dir) == *parent)
                .unwrap_or(false);
            if !from_xdg_runtime {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(
                    parent,
                    std::fs::Permissions::from_mode(0o700),
                );
            }
        }
    }
    // Счётчик перечитываний пустого лок-файла (R3).
    let mut empty_lock_retries = 0u32;
    loop {
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                use std::io::Write;
                let _ = writeln!(file, "{}", std::process::id());
                // Вторая строка — путь к конфигу этого экземпляра: по нему в
                // ошибке показывают, какой конфиг занят другим демоном.
                // Переводы строк в имени файла вырезаем (имя должно быть в одну строку).
                let config_display = config_path.display().to_string();
                let _ = writeln!(file, "{}", config_display.replace(['\r', '\n'], " "));
                let _ = file.flush();
                return Ok(InstanceLock { path });
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                match read_lock_pid(&path) {
                    Some(pid) if process_alive(pid) => {
                        // Показываем конфигу занятого экземпляра: если юзер
                        // запустил второй демон с другим конфигом, сообщение
                        // объясняет, почему запуск заблокирован (item 7).
                        let other_config = read_lock_config(&path)
                            .map(|config| format!(", конфиг: {config}"))
                            .unwrap_or_default();
                        logging::error(&format!(
                            "уже запущен другой экземпляр mailnotify (демон), \
                             PID {pid}{other_config} — лок: {}. mailnotify допускает \
                             только один экземпляр; если это ошибка, удалите лок-файл \
                             и повторите запуск.",
                            path.display()
                        ));
                        std::process::exit(2);
                    }
                    // Процесс мёртв — устаревший лок; захватываем.
                    Some(_) => {
                        let _ = std::fs::remove_file(&path);
                    }
                    // PID не прочитан: файл пуст — другой экземпляр между
                    // create_new и записью PID. Это «занимается», а не
                    // «устарел» (R3): ждём короткими ретраями.
                    None if empty_lock_retries < LOCK_EMPTY_RETRIES => {
                        empty_lock_retries += 1;
                        std::thread::sleep(LOCK_EMPTY_RETRY_DELAY);
                    }
                    // Ждали — файл так и пуст: писавший экземпляр, вероятно,
                    // умер до записи PID; считаем лок устаревшим.
                    None => {
                        let _ = std::fs::remove_file(&path);
                    }
                }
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
/// старта); без XDG_RUNTIME_DIR фолбэк — ~/.cache/mailnotify (тоже per-user;
/// item 5 ревью 0.2.0). На macOS XDG_RUNTIME_DIR не используется: нативный
/// ~/Library/Caches/mailnotify (~/Library per-user, по умолчанию 0700). На
/// Windows `std::env::temp_dir()` уже изолирован по пользователю.
fn instance_lock_path() -> PathBuf {
    runtime_base_dir().join("mailnotify-daemon.lock")
}

/// Per-user базовый каталог для лок-файлов (пункт 8 аудита).
///
/// Linux: XDG_RUNTIME_DIR (фолбэк ~/.cache/mailnotify); macOS: нативный
/// ~/Library/Caches/mailnotify (XDG_RUNTIME_DIR намеренно не используем);
/// прочие unix: ~/.cache/mailnotify; Windows: temp_dir() (уже изолирован
/// по пользователю).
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
    // Unix: per-user каталог вместо world-writable temp — иначе любой
    // локальный юзер мог пре-создать лок с живым PID и устроить DoS старта
    // (пункт 8 аудита, item 5 ревью 0.2.0). Без HOME — last-resort
    // подкаталог в temp: явные 0700 + однократное предупреждение
    // (security-ревью item 2).
    #[cfg(unix)]
    {
        if let Some(home) = home_dir() {
            // macOS: нативный per-user каталог ~/Library/Caches/mailnotify
            // (~/Library по умолчанию 0700 — защита per-user сохраняется).
            // Прочие unix: ~/.cache/mailnotify.
            #[cfg(target_os = "macos")]
            {
                return home.join("Library").join("Caches").join("mailnotify");
            }
            #[cfg(not(target_os = "macos"))]
            {
                return home.join(".cache").join("mailnotify");
            }
        }
        let dir = std::env::temp_dir().join("mailnotify");
        prepare_temp_fallback_dir(&dir);
        dir
    }
    // На Windows temp_dir() уже изолирован по пользователю — без изменений.
    #[cfg(not(unix))]
    {
        std::env::temp_dir()
    }
}

/// Прочитать PID из лок-файла (первая строка; вторая — путь к конфигу).
fn read_lock_pid(path: &Path) -> Option<u32> {
    let text = std::fs::read_to_string(path).ok()?;
    text.lines().next()?.trim().parse().ok()
}

/// Прочитать путь к конфигу другого экземпляра из лок-файла (вторая строка).
/// None — если лок старого формата (только PID) или строка пуста.
fn read_lock_config(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let line = text.lines().nth(1)?.trim();
    if line.is_empty() {
        None
    } else {
        Some(line.to_string())
    }
}

/// Жив ли процесс с данным PID.
#[cfg(windows)]
fn process_alive(pid: u32) -> bool {
    // tasklist есть в любой Windows. Точное сравнение (S2): парсим вторую
    // колонку вывода (PID — после имени образа) и сравниваем число;
    // подстрочный поиск матчил бы, например, 1234 на «123».
    match std::process::Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/NH"])
        .output()
    {
        Ok(out) => String::from_utf8_lossy(&out.stdout).lines().any(|line| {
            // Имя образа может содержать пробелы («Google Chrome.exe
            // 1234 …»), поэтому позиция PID-колонки не фиксирована:
            // ищем ПЕРВУЮ числовую колонку строки — это PID (имя образа
            // с числом без расширения не бывает; Session#/Mem идут
            // после PID, а Mem ещё и с разделителями тысяч) (F2).
            line.split_whitespace()
                .find_map(|token| token.parse::<u32>().ok())
                .is_some_and(|found| found == pid)
        }),
        // Не смогли проверить — считаем живым (консервативно, не отберём лок).
        Err(_) => true,
    }
}

/// Жив ли процесс с данным PID.
///
/// Проверка через /proc рассчитана на Linux (там /proc — виртуальная ФС ядра).
#[cfg(target_os = "linux")]
fn process_alive(pid: u32) -> bool {
    std::path::Path::new(&format!("/proc/{pid}")).exists()
}

/// Жив ли процесс с данным PID (macOS/BSD: /proc нет).
///
/// Проверка через `ps -p <pid> -o pid=`: вывод локали-независим — процесс
/// жив, ps печатает PID и завершается с кодом 0; мёртв — пустой stdout и
/// ненулевой код выхода (Command::output() при этом НЕ возвращает Err,
/// поэтому проверяем и статус, и непустой stdout). Не смогли запустить ps —
/// консервативно считаем живым (тот же стиль, что в Windows-ветке с
/// tasklist: не отберём лок).
#[cfg(all(unix, not(target_os = "linux")))]
fn process_alive(pid: u32) -> bool {
    match std::process::Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "pid="])
        .output()
    {
        Ok(out) => out.status.success() && !out.stdout.is_empty(),
        // Не смогли проверить — считаем живым (консервативно, не отберём лок).
        Err(_) => true,
    }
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

/// См. #[cfg(unix)]-версию. На Windows — no-op (S7): каталог данных демона
/// per-user (temp/рядом с exe), ACL наследуется от каталога-родителя;
/// выставлять «только владелец» без отдельного кода ACL нечем.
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
    chat_freshness_before: std::time::SystemTime,
    chat_delay: &mut Duration,
    next_chat_attempt: &mut tokio::time::Instant,
    conflict_warned: &mut bool,
) {
    match telegram.resolve_chat_id(chat_freshness_before).await {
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
    chat_freshness_before: std::time::SystemTime,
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
                            resolve_chat_id_step(
                                &telegram,
                                &state,
                                &mut chat_id,
                                chat_freshness_before,
                                &mut chat_delay,
                                &mut next_chat_attempt,
                                &mut conflict_warned,
                            )
                            .await;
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
                resolve_chat_id_step(
                    &telegram,
                    &state,
                    &mut chat_id,
                    chat_freshness_before,
                    &mut chat_delay,
                    &mut next_chat_attempt,
                    &mut conflict_warned,
                )
                .await;
            }
        }
    }
}

/// Отправить уведомление о новом письме; чат может быть ещё не определён.
/// Бюджет отправки — общий дедлайн [`NOTIFICATION_TIMEOUT`], передаваемый
/// в send_message (R7): она выходит по нему сама, внешний таймаут не нужен.
async fn send_notification(telegram: &telegram::TelegramClient, chat_id: Option<i64>, event: MailEvent) {
    match chat_id {
        Some(id) => {
            let text = notify::format_notification(&event);
            let deadline = tokio::time::Instant::now() + NOTIFICATION_TIMEOUT;
            match telegram.send_message(id, &text, deadline).await {
                Ok(()) => {}
                Err(error) => {
                    // Ошибка одного уведомления не роняет демон; send_message
                    // уже сделал отведённые попытки (или вышел по дедлайну).
                    // Письмо остаётся непрочитанным на сервере IMAP — в
                    // почтовом клиенте оно будет видно.
                    logging::error(&format!(
                        "не удалось отправить уведомление (письмо останется непрочитанным \
                         на сервере): {}",
                        telegram.hide_secret(&format!("{error:#}"))
                    ));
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
        path::{Path, PathBuf},
        sync::{Mutex, OnceLock},
    };

    static LOGGER: OnceLock<Mutex<Option<Inner>>> = OnceLock::new();

    /// Порог ротации файла лога: при достижении сдвигаем лог в архивы
    /// (лог → лог.1 → лог.2; хранится не больше двух архивов) и начинаем
    /// новый файл (S6).
    const LOG_ROTATE_BYTES: u64 = 5 * 1024 * 1024;

    /// Путь архива лога с номером `index` (лог.1, лог.2).
    fn log_archive_path(path: &Path, index: u32) -> PathBuf {
        let mut name = path.as_os_str().to_os_string();
        name.push(format!(".{index}"));
        PathBuf::from(name)
    }

    /// Ротация лога по размеру (S6): если файл не меньше порога — сдвигаем
    /// архивы (лог.2 ← лог.1, лог.1 ← лог) и открываем новый пустой лог.
    /// Вызывается при инициализации логгера; ошибки — best effort.
    ///
    /// Принятое ограничение (F6): ротация только при открытии (старте
    /// демона) — на Windows переименовать открытый файл нельзя, поэтому
    /// долгоживущий демон может раздуть лог выше порога до рестарта.
    fn rotate_log_if_large(path: &Path) {
        let Ok(metadata) = std::fs::metadata(path) else {
            return;
        };
        if metadata.len() < LOG_ROTATE_BYTES {
            return;
        }
        let _ = std::fs::remove_file(log_archive_path(path, 2));
        let _ = std::fs::rename(log_archive_path(path, 1), log_archive_path(path, 2));
        let _ = std::fs::rename(path, log_archive_path(path, 1));
    }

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
            // Каталог лога может ещё не существовать (дефолт на unix —
            // per-user каталог состояния: Linux/BSD — XDG, macOS —
            // ~/Library/Application Support): создаём best effort; если файл
            // всё же не откроется, сработает предупреждение ниже (фолбэк в
            // stdout).
            if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                let _ = std::fs::create_dir_all(parent);
                // H2: каталог лога — тот же per-user каталог состояния;
                // выставляем 0700 на unix (create_dir_all даёт 0755 по
                // umask). На Windows права наследуются. «.» не трогаем.
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    if parent != Path::new(".") {
                        let _ = std::fs::set_permissions(
                            parent,
                            std::fs::Permissions::from_mode(0o700),
                        );
                    }
                }
            }
            // Ротация по размеру перед открытием (S6): старый лог уходит в
            // архивы, новый файл начинается пустым.
            rotate_log_if_large(path);
            // unix: режим 0600 при создании лога — ДО записи (окно
            // читаемости PII при дефолтных 0644 закрыто). На Windows mode не
            // влияет и не вызывается.
            #[cfg(unix)]
            let opened = {
                use std::os::unix::fs::OpenOptionsExt;
                OpenOptions::new()
                    .create(true)
                    .append(true)
                    .mode(0o600)
                    .open(path)
            };
            #[cfg(not(unix))]
            let opened = OpenOptions::new().create(true).append(true).open(path);
            match opened {
                Ok(mut file) => {
                    // BOM нового файла — только для Windows (PowerShell 5.1);
                    // на unix BOM не пишем (item 6 ревью 0.2.0).
                    write_utf8_bom_if_empty(&mut file);
                    // Лог содержит PII (отправители/темы писем) — закрываем
                    // права до «только владелец» (0600 на unix). mode при
                    // создании покрывает новый файл; set_owner_only — для
                    // уже существующего лога (например, от версии до 0.7.0).
                    // Best effort: ошибку не логируем (логгер ещё не готов),
                    // не роняем демон.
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

    /// Дописать UTF-8 BOM в начало пустого файла лога. Нужен только
    /// Windows: так содержимое корректно читается, в том числе PowerShell 5.1
    /// (Get-Content). На unix BOM не пишем — стандартные инструменты (tail,
    /// less, journalctl) читают UTF-8 и без него, а часть утилит показывает
    /// его как мусор (item 6 ревью 0.2.0).
    #[cfg(windows)]
    fn write_utf8_bom_if_empty(file: &mut File) {
        if let Ok(metadata) = file.metadata() {
            if metadata.len() == 0 {
                let _ = file.write_all(&[0xEF, 0xBB, 0xBF]);
            }
        }
    }

    /// См. #[cfg(windows)]-версию: на unix — no-op.
    #[cfg(not(windows))]
    fn write_utf8_bom_if_empty(_file: &mut File) {}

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

        #[test]
        fn rotate_log_if_large_shifts_archives() {
            // F6: при размере выше порога ротация сдвигает архивы
            // (лог.2 ← старый лог.1, лог.1 ← лог); исходный файл
            // перемещается, новый лог пересоздаст OpenOptions при
            // инициализации. Мелкий лог не ротируется.
            let dir = std::env::temp_dir().join(format!(
                "mailnotify-rotate-{}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("mailnotify.log");
            let first = log_archive_path(&path, 1);
            let second = log_archive_path(&path, 2);
            for file in [&path, &first, &second] {
                let _ = std::fs::remove_file(file);
            }
            // Старый архив лог.1 и лог больше порога ротации.
            std::fs::write(&first, b"old archive").unwrap();
            let big = vec![b'x'; LOG_ROTATE_BYTES as usize + 1];
            std::fs::write(&path, &big).unwrap();
            rotate_log_if_large(&path);
            assert!(first.exists(), "лог.1 должен появиться");
            assert!(second.exists(), "лог.2 должен получить старый лог.1");
            assert!(!path.exists(), "исходный лог перемещён в лог.1");
            assert_eq!(std::fs::read(&first).unwrap(), big);
            assert_eq!(std::fs::read(&second).unwrap(), b"old archive");
            // Мелкий лог не ротируется.
            std::fs::write(&path, b"small").unwrap();
            rotate_log_if_large(&path);
            assert!(path.exists(), "мелкий лог не должен ротироваться");
            for file in [&path, &first, &second] {
                let _ = std::fs::remove_file(file);
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_file_stores_pid_and_config_path() {
        // Лок-файл: строка 1 — PID, строка 2 — путь к конфигу; PID читается
        // только из первой строки (иначе «123\nпуть» не распарсится — item 7
        // ревью 0.2.0). Лок старого формата (один PID) — конфиг неизвестен.
        let dir = std::env::temp_dir().join(format!(
            "mailnotify-lock-test-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        // Guard: каталог удаляется и на успех-пути, и при провале ассертов
        // (паника раскручивает стек через Drop).
        struct DirGuard(std::path::PathBuf);
        impl Drop for DirGuard {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _guard = DirGuard(dir.clone());
        let path = dir.join("mailnotify-daemon.lock");
        let config = dir.join("config.toml");
        std::fs::write(
            &path,
            format!("{}\n{}\n", std::process::id(), config.display()),
        )
        .unwrap();
        assert_eq!(read_lock_pid(&path), Some(std::process::id()));
        assert_eq!(
            read_lock_config(&path),
            Some(config.display().to_string())
        );
        std::fs::write(&path, format!("{}\n", std::process::id())).unwrap();
        assert_eq!(read_lock_pid(&path), Some(std::process::id()));
        assert_eq!(read_lock_config(&path), None);
    }

    #[test]
    fn resolve_data_path_absolute_is_unchanged() {
        // Абсолютный путь возвращается как есть на всех платформах.
        // Относительный резолвится по-разному (unix — per-user каталог
        // состояния: Linux/BSD — XDG, macOS — ~/Library/Application Support;
        // Windows — каталог запуска); env-зависимые ветки здесь намеренно не
        // проверяем: выставление переменных окружения гонится с другими
        // тестами, запущенными в параллели.
        let abs = std::env::temp_dir().join("mailnotify-data-test.log");
        assert_eq!(resolve_data_path(&abs), abs);
    }

    #[cfg(unix)]
    #[test]
    fn process_alive_self_is_true_and_max_pid_false() {
        // Собственный процесс жив: на linux /proc/<pid> существует, на
        // macOS/BSD `ps -p <pid> -o pid=` печатает PID и выходит с кодом 0.
        assert!(process_alive(std::process::id()));
        // u32::MAX живым процессом быть не может ни на одном unix: на linux
        // ядро не выдаёт pid больше kernel.max_pid (дефолт 32768, максимум
        // 4194304 = 2^22 < 2^32-1), так что /proc/4294967295 не существует;
        // на macOS/BSD ps вернёт ненулевой код и пустой stdout.
        assert!(!process_alive(u32::MAX));
    }
}

