//! IMAP-воркеры: подключение к ящику, мониторинг через IDLE, обработка новых писем.
//!
//! Каждый ящик отслеживается в отдельном потоке ОС (крейт `imap` синхронный).
//! Новые письма ищутся через IDLE (с периодическим переспросом) и контрольной
//! проверкой диапазона UID при каждом пробуждении.
//!
//! Состояние дедупликации (last_uid и UIDVALIDITY) хранится В ПАМЯТИ на воркер
//! и переживает переподключения; файла состояния нет. Демон не меняет флаги
//! писем на сервере: чтение идёт через BODY.PEEK (\Seen не ставится), поэтому
//! счётчик непрочитанных в почтовых клиентах сохраняется.

use std::{
    collections::HashSet,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

use anyhow::{Context, Result, anyhow};
use tokio::sync::mpsc::UnboundedSender;

use crate::{
    config::MailboxConfig,
    filter::SenderFilter,
    logging,
    render::{self, MailPreview},
};

/// Как часто переспрашивать IDLE.
///
/// Mail.ru рвёт IDLE примерно через 30 минут, а RFC 2177 советует
/// завершать и заново отправлять IDLE как минимум каждые 29 минут.
/// 20 минут — с запасом.
const IDLE_REFRESH: Duration = Duration::from_secs(20 * 60);

/// Шаг проверки флага остановки во время ожидания переподключения.
const SHUTDOWN_POLL: Duration = Duration::from_secs(1);

/// Сколько байт письма тянуть для превью при частичном фетче (RFC 3501:
/// `BODY[]<0.N>` — «начиная с 0, не более N байт»). Ограничивает память
/// на больших письмах; при обрыве MIME на середине части или если сервер
/// не поддерживает partial fetch — фолбэк на полный фетч.
const PREVIEW_FETCH_LIMIT: usize = 256_000;

/// Событие: новое письмо, подходящее под фильтр, готовое к уведомлению.
pub struct MailEvent {
    pub mailbox: String,
    pub from: String,
    pub subject: String,
    pub preview: String,
}

type Session = imap::Session<imap::Connection>;

/// Запустить поток наблюдения за ящиком.
///
/// Поток работает до остановки демона: любая ошибка сессии логируется
/// и сменяется переподключением с задержкой `reconnect_delay`.
/// `last_uid` и `uidvalidity` хранятся в памяти воркера и переживают
/// переподключения.
pub fn spawn_worker(
    cfg: MailboxConfig,
    filter: SenderFilter,
    preview_chars: usize,
    reconnect_delay: Duration,
    tx: UnboundedSender<MailEvent>,
    shutdown: Arc<AtomicBool>,
) {
    let mailbox_name = cfg.name.clone();
    thread::Builder::new()
        .name(format!("imap-{mailbox_name}"))
        .spawn(move || {
            // Состояние дедупликации (в памяти, на воркер).
            // None — «last_uid ещё не сохранён»: старые письма молча
            // пропускаются, уведомлений о них не будет.
            let mut last_uid: Option<u32> = None;
            let mut uidvalidity: u32 = 0;
            logging::info(&format!(
                "ящик \"{mailbox_name}\": воркер запущен ({}:{})",
                cfg.host, cfg.port
            ));
            while !shutdown.load(Ordering::Relaxed) {
                // Паника внутри сессии считается обычной ошибкой: демон
                // не должен умирать из-за одного битого письма. Причину
                // печатает panic-хук (см. main.rs), здесь — только сам факт.
                let session_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    run_session(
                        &cfg,
                        &filter,
                        preview_chars,
                        &tx,
                        &shutdown,
                        &mut last_uid,
                        &mut uidvalidity,
                    )
                }));
                match session_result {
                    Ok(Ok(())) => break, // запрошена остановка
                    Ok(Err(error)) => {
                        if shutdown.load(Ordering::Relaxed) {
                            break;
                        }
                        logging::error(&format!(
                            "ящик \"{mailbox_name}\": {error:#}; \
                             переподключение через {} сек",
                            reconnect_delay.as_secs()
                        ));
                        sleep_until_shutdown(reconnect_delay, &shutdown);
                    }
                    Err(_) => {
                        if shutdown.load(Ordering::Relaxed) {
                            break;
                        }
                        logging::error(&format!(
                            "ящик \"{mailbox_name}\": внутренняя ошибка в воркере; \
                             переподключение через {} сек",
                            reconnect_delay.as_secs()
                        ));
                        sleep_until_shutdown(reconnect_delay, &shutdown);
                    }
                }
            }
            logging::info(&format!("ящик \"{mailbox_name}\": воркер остановлен"));
        })
        .expect("не удалось запустить поток IMAP-воркера");
}

/// Одна сессия с сервером: логин, выбор папки, разбор UIDVALIDITY, IDLE-цикл.
///
/// Возвращает `Ok(())` только при запрошенной остановке; любая ошибка
/// приводит к переподключению вызывающей стороной. При каждом SELECT
/// обновляются `last_uid` и `uidvalidity` (их хранит воркер между
/// переподключениями).
fn run_session(
    cfg: &MailboxConfig,
    filter: &SenderFilter,
    preview_chars: usize,
    tx: &UnboundedSender<MailEvent>,
    shutdown: &Arc<AtomicBool>,
    last_uid: &mut Option<u32>,
    uidvalidity: &mut u32,
) -> Result<()> {
    let mailbox_name = &cfg.name;

    let client = imap::ClientBuilder::new(&cfg.host, cfg.port)
        .connect()
        .with_context(|| format!("не удалось подключиться к {}:{}", cfg.host, cfg.port))?;
    let mut session = client
        .login(&cfg.username, &cfg.password)
        .map_err(|(error, _client)| anyhow!(error))?;
    logging::info(&format!(
        "ящик \"{mailbox_name}\": выполнен вход как {}",
        cfg.username
    ));

    let mailbox = session
        .select(&cfg.folder)
        .with_context(|| format!("не удалось открыть папку \"{}\"", cfg.folder))?;
    let server_uidvalidity = mailbox.uid_validity.ok_or_else(|| {
        anyhow!(
            "сервер не вернул UIDVALIDITY для папки \"{}\"",
            cfg.folder
        )
    })?;

    // При каждом SELECT берём максимальный UID (uid_search ALL):
    // он нужен при сбросе состояния (новый воркер или изменившаяся
    // UIDVALIDITY). В режиме «продолжаем с last_uid» он не используется.
    let max_uid: u32 = session
        .uid_search("ALL")
        .context("UID SEARCH ALL не удался")?
        .into_iter()
        .max()
        .unwrap_or(0);

    if *uidvalidity != server_uidvalidity || last_uid.is_none() {
        // Воркер новый или UIDVALIDITY изменилась: старые письма молча
        // пропускаются — уведомлений о них не будет (так задумано).
        *last_uid = Some(max_uid);
        *uidvalidity = server_uidvalidity;
        logging::info(&format!(
            "ящик \"{mailbox_name}\": старые письма молча пропущены \
             (last_uid = {max_uid}, UIDVALIDITY = {server_uidvalidity})"
        ));
    } else {
        logging::info(&format!(
            "ящик \"{mailbox_name}\": продолжаем с last_uid = {}",
            last_uid.unwrap_or(0)
        ));
    }

    // Флаги писем на сервере демон не меняет: чтение через BODY.PEEK,
    // \Seen не ставится — счётчик непрочитанных в почтовых клиентах сохраняется.

    // Цикл IDLE: ждём новых писем, периодически переспрашиваем IDLE
    // и при каждом пробуждении делаем контрольную проверку диапазона UID.
    loop {
        if shutdown.load(Ordering::Relaxed) {
            return Ok(());
        }
        let mut server_said_bye = false;
        let outcome = {
            let mut idle = session.idle();
            idle.keepalive(false).timeout(IDLE_REFRESH);
            idle.wait_while(|response| match response {
                // Новое письмо: прекращаем ожидание и проверяем папку.
                imap::types::UnsolicitedResponse::Exists(_) => false,
                imap::types::UnsolicitedResponse::Bye { .. } => {
                    server_said_bye = true;
                    false
                }
                _ => true,
            })
        };
        match outcome {
            Ok(imap::extensions::idle::WaitOutcome::MailboxChanged) => {
                if server_said_bye {
                    return Err(anyhow!("сервер закрыл соединение (BYE)"));
                }
            }
            Ok(imap::extensions::idle::WaitOutcome::TimedOut) => {
                // Таймаут — IDLE будет заново отправлен в начале следующей итерации.
            }
            Err(error) => {
                return Err(anyhow!("ошибка IDLE: {error}"));
            }
        }
        check_new_mail(
            cfg,
            filter,
            preview_chars,
            tx,
            shutdown,
            last_uid,
            &mut session,
        )?;
    }
}

/// Контрольная проверка новых писем: UID-диапазон от last_uid+1 и выше.
///
/// Письма обрабатываются по возрастанию UID; после обработки всей пачки
/// last_uid сдвигается до максимального UID пачки. Если ошибка случилась
/// в середине пачки, last_uid не сдвигается: после переподключения пачка
/// обрабатывается заново (возможны повторные уведомления о письмах,
/// уже отправленных до ошибки — цена батчевой семантики).
fn check_new_mail(
    cfg: &MailboxConfig,
    filter: &SenderFilter,
    preview_chars: usize,
    tx: &UnboundedSender<MailEvent>,
    shutdown: &Arc<AtomicBool>,
    last_uid: &mut Option<u32>,
    session: &mut Session,
) -> Result<()> {
    let mailbox_name = &cfg.name;
    let current_last_uid = last_uid.unwrap_or(0);
    let search_from = current_last_uid.saturating_add(1).max(1);

    let found_uids: HashSet<imap::types::Uid> = session
        .uid_search(&format!("UID {}:*", search_from))
        .with_context(|| format!("UID SEARCH не удался (с UID {})", search_from))?;

    let mut new_uids: Vec<imap::types::Uid> = found_uids
        .into_iter()
        .filter(|uid| *uid >= search_from)
        .collect();
    new_uids.sort_unstable();

    let mut processed = 0usize;
    let mut max_processed_uid = current_last_uid;
    for uid in new_uids {
        if shutdown.load(Ordering::Relaxed) {
            return Ok(());
        }
        // Сначала частичный фетч (ограничивает память на больших письмах).
        let mut raw = match fetch_message_partial(session, uid) {
            Ok(raw) => raw,
            Err(error) => {
                // Сервер может не поддерживать partial fetch — берём всё письмо.
                logging::warn(&format!(
                    "ящик \"{mailbox_name}\": UID {uid}: частичный фетч не удался \
                     ({error:#}), беру письмо целиком"
                ));
                fetch_message_full(session, uid)?
            }
        };
        let mut preview: MailPreview = render::extract(&raw, preview_chars);
        // Если разбор упал — фолбэк на полный фетч. Если письмо обрезано
        // лимитом и текст не нашёлся, но MIME-структура могла оборваться
        // (скрытые части за точкой обрыва) — тоже фолбэк. Когда структура
        // точно полная (одночастное письмо или закрывающий разделитель в
        // данных), NO_TEXT — честный результат (письмо без текста, например
        // счёт или PDF), и лишний полный фетч не нужен.
        if !preview.parsed
            || (raw.len() >= PREVIEW_FETCH_LIMIT
                && preview.preview == render::NO_TEXT
                && !preview.structure_complete)
        {
            logging::warn(&format!(
                "ящик \"{mailbox_name}\": UID {uid}: частичных данных не хватило, \
                 беру письмо целиком"
            ));
            raw = fetch_message_full(session, uid)?;
            preview = render::extract(&raw, preview_chars);
        }

        if filter.matches(&preview.from_raw) {
            logging::info(&format!(
                "ящик \"{mailbox_name}\": новое письмо: {} — {}",
                preview.from_display, preview.subject
            ));
            if tx
                .send(MailEvent {
                    mailbox: cfg.name.clone(),
                    from: preview.from_display,
                    subject: preview.subject,
                    preview: preview.preview,
                })
                .is_err()
            {
                logging::warn("основной цикл уже остановлен: уведомление не отправлено");
            }
        }
        max_processed_uid = uid;
        processed += 1;
    }

    if processed > 0 {
        // Сдвиг last_uid — после обработки всей пачки.
        *last_uid = Some(max_processed_uid);
        logging::info(&format!(
            "ящик \"{mailbox_name}\": обработано новых писем: {processed} \
             (текущий last_uid {max_processed_uid})"
        ));
    }
    Ok(())
}

/// Частичный фетч письма для превью: `BODY.PEEK[]<0.LIMIT>` (не ставит \Seen).
fn fetch_message_partial(session: &mut Session, uid: u32) -> Result<Vec<u8>> {
    let query = format!("BODY.PEEK[]<0.{PREVIEW_FETCH_LIMIT}>");
    let fetches = session
        .uid_fetch(&uid.to_string(), &query)
        .with_context(|| format!("UID FETCH {uid} (частичный) не удался"))?;
    Ok(fetches
        .iter()
        .next()
        .and_then(|fetch| fetch.body())
        .unwrap_or_default()
        .to_vec())
}

/// Полный фетч письма (фолбэк): `BODY.PEEK[]` (не ставит \Seen).
fn fetch_message_full(session: &mut Session, uid: u32) -> Result<Vec<u8>> {
    let fetches = session
        .uid_fetch(&uid.to_string(), "BODY.PEEK[]")
        .with_context(|| format!("UID FETCH {uid} (полный) не удался"))?;
    Ok(fetches
        .iter()
        .next()
        .and_then(|fetch| fetch.body())
        .unwrap_or_default()
        .to_vec())
}

/// Спать `delay`, просыпаясь раз в секунду, чтобы быстро реагировать на остановку.
fn sleep_until_shutdown(delay: Duration, shutdown: &AtomicBool) {
    let mut remaining = delay;
    while remaining > Duration::ZERO && !shutdown.load(Ordering::Relaxed) {
        let step = remaining.min(SHUTDOWN_POLL);
        thread::sleep(step);
        remaining -= step;
    }
}