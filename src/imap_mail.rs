//! IMAP-воркеры: подключение к ящику, мониторинг через IDLE, обработка новых писем.
//!
//! Каждый ящик (точнее — каждая папка ящика) отслечивается в отдельном потоке ОС
//! (крейт `imap` синхронный). Новые письма ищутся через IDLE (с периодическим
//! переспросом) и контрольной проверкой диапазона UID при каждом пробуждении.
//! Если сервер не поддерживает IDLE, воркер деградирует до периодического
//! поллинга (UID SEARCH) вместо бесконечных переподключений.
//!
//! Состояние дедупликации (last_uid и UIDVALIDITY) хранится в [`StateStore`]
//! (файл рядом с логом) и переживает перезапуски демона: письма, пришедшие пока
//! демон был выключен, не теряются. Демон не меняет флаги писем на сервере:
//! чтение идёт через BODY.PEEK (\Seen не ставится), поэтому счётчик непрочитанных
//! в почтовых клиентах сохраняется.
//!
//! Фетч письма ограничен: сначала частичный (BODY[]<0.N>), полный — только если
//! письмо укладывается в бюджет [`MAX_FULL_FETCH`] (защита от DoS огромными
//! письмами). Иначе превью помечается как обрезанное.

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
use tokio::sync::mpsc::Sender;

use crate::{
    config::ResolvedMailbox,
    filter::SenderFilter,
    logging,
    render::{self, MailPreview},
    state::StateStore,
};

/// Как часто переспрашивать IDLE.
///
/// Mail.ru рвёт IDLE примерно через 30 минут, а RFC 2177 советует
/// завершать и заново отправлять IDLE как минимум каждые 29 минут.
/// 20 минут — с запасом.
const IDLE_REFRESH: Duration = Duration::from_secs(20 * 60);

/// Шаг проверки флага остановки во время ожидания переподключения.
const SHUTDOWN_POLL: Duration = Duration::from_secs(1);

/// Интервал поллинга, если сервер не поддерживает IDLE (фолбэк).
const IDLE_FALLBACK_POLL: Duration = Duration::from_secs(60);

/// Сколько байт письма тянуть для превью при частичном фетче (RFC 3501:
/// `BODY[]<0.N>` — «начиная с 0, не более N байт»). Ограничивает память
/// на больших письмах; при обрыве MIME на середине части или если сервер
/// не поддерживает partial fetch — фолбэк на полный фетч (но только если
/// письмо укладывается в [`MAX_FULL_FETCH`]).
const PREVIEW_FETCH_LIMIT: usize = 256_000;

/// Бюджет полного фетча письма: полнее превью не тянем, если письмо больше.
/// Защита от DoS: враждебное огромное multipart-письмо не выкачивается целиком.
const MAX_FULL_FETCH: u64 = 5_000_000;

/// Стек потока IMAP-воркера. Поток делает только блокирующий IMAP-I/O,
/// форматирование строк и фетчи с буферами в куче ([`PREVIEW_FETCH_LIMIT`]
/// 256 КБ, [`MAX_FULL_FETCH`] 5 МБ — это heap, не стек). 512 КБ — компромисс:
/// рез против дефолтных 1–2 МБ ОС, но с запасом на рекурсивный разбор
/// mailparse (вложенный multipart — рекурсия на десятки байт на уровень;
/// стек-оверфлоу catch_unwind НЕ ловит — это abort демона).
const IMAP_THREAD_STACK: usize = 512 * 1024;

/// Пометка обрезанного превью (письмо не удалось дочитать безопасно).
const TRUNCATED_NOTE: &str = " […обрезано]";
/// Пометка для письма, превью которого не удалось получить безопасно.
const TOO_LARGE_NOTE: &str = "письмо слишком большое — превью недоступно";

/// Событие: новое письмо, подходящее под фильтр, готовое к уведомлению.
pub struct MailEvent {
    pub mailbox: String,
    pub from: String,
    pub subject: String,
    pub preview: String,
}

type Session = imap::Session<imap::Connection>;

/// Отображаемое имя ящика: имя + папка (для логов и уведомления), если папка
/// отлична от INBOX.
fn display_name(cfg: &ResolvedMailbox) -> String {
    if cfg.folder.eq_ignore_ascii_case("INBOX") {
        cfg.name.clone()
    } else {
        format!("{} ({})", cfg.name, cfg.folder)
    }
}

/// Запустить поток наблюдения за ящиком (одной папке).
///
/// Поток работает до остановки демона: любая ошибка сессии логируется
/// и сменяется переподключением с задержкой `reconnect_delay`.
/// `last_uid` и `uidvalidity` восстанавливаются из [`StateStore`] и
/// сохраняются туда после каждой обработанной пачки.
pub fn spawn_worker(
    cfg: ResolvedMailbox,
    filter: SenderFilter,
    preview_chars: usize,
    reconnect_delay: Duration,
    state: Arc<StateStore>,
    tx: Sender<MailEvent>,
    shutdown: Arc<AtomicBool>,
) {
    let mailbox_name = display_name(&cfg);
    let state_key = StateStore::key(&cfg.host, &cfg.username, &cfg.folder);
    thread::Builder::new()
        .name(format!("imap-{mailbox_name}"))
        .stack_size(IMAP_THREAD_STACK)
        .spawn(move || {
            // Состояние дедупликации: восстанавливаем из файла состояния.
            // None — «last_uid ещё не сохранён»: старые письма молча
            // пропускаются, уведомлений о них не будет.
            let (mut last_uid, mut uidvalidity) = match state.get(&state_key) {
                Some((uid, validity)) => {
                    logging::info(&format!(
                        "ящик \"{mailbox_name}\": восстановлено состояние \
                         (last_uid = {uid}, UIDVALIDITY = {validity})"
                    ));
                    (Some(uid), validity)
                }
                None => (None, 0),
            };
            // Что уже сохранено в файле (чтобы писать только изменения).
            let mut saved: Option<(u32, u32)> = last_uid.map(|uid| (uid, uidvalidity));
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
                        &state,
                        &state_key,
                        &mut saved,
                    )
                }));
                match session_result {
                    Ok(Ok(())) => {
                        // Запрошена остановка: перед выходом сохраняем прогресс.
                        persist_state(
                            &state,
                            &state_key,
                            last_uid,
                            uidvalidity,
                            &mut saved,
                        );
                        break;
                    }
                    Ok(Err(error)) => {
                        if shutdown.load(Ordering::Relaxed) {
                            persist_state(
                                &state,
                                &state_key,
                                last_uid,
                                uidvalidity,
                                &mut saved,
                            );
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
                            persist_state(
                                &state,
                                &state_key,
                                last_uid,
                                uidvalidity,
                                &mut saved,
                            );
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
                // Сохраняем прогресс после каждой сессии (успех или ошибка —
                // last_uid мог сдвинуться до обрыва соединения).
                persist_state(
                    &state,
                    &state_key,
                    last_uid,
                    uidvalidity,
                    &mut saved,
                );
            }
            logging::info(&format!("ящик \"{mailbox_name}\": воркер остановлен"));
        })
        .expect("не удалось запустить поток IMAP-воркера");
}

/// Одна сессия с сервером: логин, выбор папки, разбор UIDVALIDITY, IDLE-цикл
/// (или поллинг, если IDLE недоступен).
///
/// Возвращает `Ok(())` только при запрошенной остановке; любая ошибка
/// приводит к переподключению вызывающей стороной. При каждом SELECT
/// обновляются `last_uid` и `uidvalidity` (их хранит воркер между
/// переподключениями).
fn run_session(
    cfg: &ResolvedMailbox,
    filter: &SenderFilter,
    preview_chars: usize,
    tx: &Sender<MailEvent>,
    shutdown: &AtomicBool,
    last_uid: &mut Option<u32>,
    uidvalidity: &mut u32,
    state: &StateStore,
    state_key: &str,
    saved: &mut Option<(u32, u32)>,
) -> Result<()> {
    let mailbox_name = display_name(cfg);

    // S4 (принятое ограничение): у imap 3.0 нет таймаута TCP-connect —
    // «чёрная дыра» (сервер, принимающий соединения без ответа) блокирует
    // воркер до дефолтного таймаута ОС (~2 мин). Это задержка
    // переподключения, а не вечная блокировка (воркер переподключается с
    // reconnect_delay_secs); обёртка с таймаутом потребовала бы
    // пред-подключения отдельным сокетом (двойное соединение) — не стоит оно того.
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

    // UIDVALIDITY может отсутствовать у некоторых серверов: деградируем
    // с предупреждением (используем 0), а не уходим в бесконечное
    // переподключение (пункт 16 ревью).
    let server_uidvalidity = match mailbox.uid_validity {
        Some(value) => value,
        None => {
            logging::warn(&format!(
                "ящик \"{mailbox_name}\": сервер не вернул UIDVALIDITY — \
                 дедупликация может быть неточной"
            ));
            0
        }
    };

    // Максимальный UID (uid_search ALL) нужен ТОЛЬКО при сбросе состояния
    // (новый воркер или изменившаяся UIDVALIDITY): в режиме «продолжаем с
    // last_uid» он не используется. Запрос ленивый — uid_search("ALL")
    // дорог на больших ящиках, а при каждом переподключении делать его
    // незачем (пункт 11 ревью).
    if *uidvalidity != server_uidvalidity || last_uid.is_none() {
        // Воркер новый или UIDVALIDITY изменилась: старые письма молча
        // пропускаются — уведомлений о них не будет (так задумано).
        let max_uid: u32 = session
            .uid_search("ALL")
            .context("UID SEARCH ALL не удался")?
            .into_iter()
            .max()
            .unwrap_or(0);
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
    // После SELECT сохраняем прогресс: при сбросе состояния last_uid уже
    // сдвинут на текущий максимум (пункт 1 ревью — не теряем его при
    // последующем обрыве соединения).
    persist_state(state, state_key, *last_uid, *uidvalidity, saved);

    // Флаги писем на сервере демон не меняет: чтение через BODY.PEEK,
    // \Seen не ставится — счётчик непрочитанных в почтовых клиентах сохраняется.

    // Поддерживает ли сервер IDLE: если нет — деградируем до поллинга.
    let supports_idle = match session.capabilities() {
        Ok(caps) => caps.has_str("IDLE"),
        Err(error) => {
            logging::warn(&format!(
                "ящик \"{mailbox_name}\": не удалось получить capabilities ({error:#}); \
                 пробую IDLE"
            ));
            true
        }
    };

    if supports_idle {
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
                *uidvalidity,
                &mut session,
                state,
                state_key,
                saved,
            )?;
        }
    } else {
        // Сервер без IDLE: периодический поллинг (UID SEARCH) вместо IDLE.
        logging::warn(&format!(
            "ящик \"{mailbox_name}\": сервер не поддерживает IDLE — \
             переключаюсь на поллинг каждые {} сек",
            IDLE_FALLBACK_POLL.as_secs()
        ));
        loop {
            if shutdown.load(Ordering::Relaxed) {
                return Ok(());
            }
            sleep_until_shutdown(IDLE_FALLBACK_POLL, shutdown);
            if shutdown.load(Ordering::Relaxed) {
                return Ok(());
            }
            check_new_mail(
                cfg,
                filter,
                preview_chars,
                tx,
                shutdown,
                last_uid,
                *uidvalidity,
                &mut session,
                state,
                state_key,
                saved,
            )?;
        }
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
    cfg: &ResolvedMailbox,
    filter: &SenderFilter,
    preview_chars: usize,
    tx: &Sender<MailEvent>,
    shutdown: &AtomicBool,
    last_uid: &mut Option<u32>,
    uidvalidity: u32,
    session: &mut Session,
    state: &StateStore,
    state_key: &str,
    saved: &mut Option<(u32, u32)>,
) -> Result<()> {
    let mailbox_name = display_name(cfg);
    let current_last_uid = last_uid.unwrap_or(0);
    let search_from = search_from(current_last_uid);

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
        let preview = fetch_preview(session, uid, preview_chars)?;

        if filter.matches(&preview.from_raw) {
            logging::info(&format!(
                "ящик \"{mailbox_name}\": новое письмо: {} — {}",
                preview.from_display, preview.subject
            ));
            let event = MailEvent {
                mailbox: display_name(cfg),
                from: preview.from_display,
                subject: preview.subject,
                preview: preview.preview,
            };
            // bounded-канал: при переполнении дропаем уведомление с логом,
            // чтобы демоны не копили бесконечную очередь (пункт 2 ревью).
            match tx.try_send(event) {
                Ok(()) => {}
                Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => {
                    logging::warn(&format!(
                        "ящик \"{mailbox_name}\": очередь отправки переполнена — \
                         уведомление отброшено"
                    ));
                }
                Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => {
                    logging::warn("основной цикл уже остановлен: уведомление не отправлено");
                }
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
        // Персистим прогресс сразу после каждой обработанной пачки (пункт 1
        // ревью): в долгой стабильной сессии без этого last_uid жил бы только
        // в памяти и при жёсткой гибели процесса сдвинулся бы назад — с
        // дублями уведомлений или пропуском писем после перезапуска.
        persist_state(state, state_key, *last_uid, uidvalidity, saved);
    }
    Ok(())
}

/// Получить превью письма с ограничением на объём фетча.
///
/// Сначала частичный фетч (BODY[]<0.PREVIEW_FETCH_LIMIT>). Если данных не
/// хватило для превью, полный фетч делается только когда письмо укладывается
/// в бюджет [`MAX_FULL_FETCH`] (по RFC822.SIZE); иначе превью помечается
/// как обрезанное (защита от DoS огромными письмами).
fn fetch_preview(
    session: &mut Session,
    uid: u32,
    preview_chars: usize,
) -> Result<MailPreview> {
    // Пробуем частичный фетч. Пустой raw при непустом письме считаем
    // неудачей частичного фетча (R8): иначе тело письма терялось бы, а
    // полный фетч-фолбэк не срабатывал бы.
    let partial = fetch_message_partial(session, uid)
        .ok()
        .filter(|raw| !raw.is_empty());
    let (raw, mut preview) = match partial {
        Some(raw) => {
            let preview = render::extract(&raw, preview_chars);
            (raw, preview)
        }
        None => {
            // Частичный фетч не поддерживается — пробуем полный, если размер безопасен.
            if fetch_within_budget(session, uid) {
                let raw = fetch_message_full(session, uid)?;
                let preview = render::extract(&raw, preview_chars);
                (raw, preview)
            } else {
                // Безопасно дочитать не удалось — пустое превью с пометкой.
                return Ok(MailPreview {
                    from_raw: String::new(),
                    from_display: render::UNKNOWN_SENDER.to_string(),
                    subject: render::NO_SUBJECT.to_string(),
                    preview: TOO_LARGE_NOTE.to_string(),
                    parsed: false,
                    structure_complete: false,
                });
            }
        }
    };

    // Хватило ли частичных данных: если письмо не разобрано либо обрезано
    // лимитом и текст не нашёлся при неполной MIME-структуре — пробуем полнее.
    let insufficient = !preview.parsed
        || (raw.len() >= PREVIEW_FETCH_LIMIT
            && preview.preview == render::NO_TEXT
            && !preview.structure_complete);

    if insufficient {
        if fetch_within_budget(session, uid) {
            let raw = fetch_message_full(session, uid)?;
            preview = render::extract(&raw, preview_chars);
        } else {
            // Письмо больше бюджета — помечаем превью как обрезанное.
            preview.preview = mark_truncated(&preview.preview);
        }
    }
    Ok(preview)
}

/// Пометить превью как обрезанное (добавить пометку, не ломая существующий текст).
fn mark_truncated(preview: &str) -> String {
    if preview == render::NO_TEXT || preview.trim().is_empty() {
        TOO_LARGE_NOTE.to_string()
    } else {
        format!("{preview}{TRUNCATED_NOTE}")
    }
}

/// Безопасен ли полный фетч письма: размер (RFC822.SIZE) не больше бюджета.
/// Ошибку получения размера считаем «не безопасен» (консервативно против DoS).
fn fetch_within_budget(session: &mut Session, uid: u32) -> bool {
    match fetch_message_size(session, uid) {
        Ok(Some(size)) => size <= MAX_FULL_FETCH,
        _ => false,
    }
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

/// Размер письма в байтах через RFC822.SIZE (None — если сервер не отдал).
fn fetch_message_size(session: &mut Session, uid: u32) -> Result<Option<u64>> {
    let fetches = session
        .uid_fetch(&uid.to_string(), "RFC822.SIZE")
        .with_context(|| format!("UID FETCH {uid} (RFC822.SIZE) не удался"))?;
    Ok(fetches.iter().next().and_then(|fetch| fetch.size).map(|size| size as u64))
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

/// Сохранить прогресс чтения ящика в [`StateStore`], если он изменился.
///
/// `saved` хранит то, что уже лежит на диске, чтобы не переписывать файл на
/// каждом шаге при неизменном `last_uid`. Вызывается после каждой обработанной
/// пачки писем и перед каждым выходом воркера (успех/ошибка/остановка), чтобы
/// Ctrl+C не терял уже отправленные уведомления (дубли) и не молча
/// пропускал письма, пришедшие пока демон был выключен.
fn persist_state(
    state: &StateStore,
    key: &str,
    last_uid: Option<u32>,
    uidvalidity: u32,
    saved: &mut Option<(u32, u32)>,
) {
    if let Some(uid) = last_uid {
        let current = (uid, uidvalidity);
        if saved.as_ref() != Some(&current) {
            // saved двигаем только при успешной записи на диск: при ошибке
            // следующий вызов повторит попытку (окно best-effort закрыто).
            if state.set(key, uid, uidvalidity) {
                *saved = Some(current);
            }
        }
    }
}

/// Стартовый UID для UID SEARCH: следующий после последнего обработанного
/// (0 при первом запуске). Saturating: при u32::MAX повторный поиск всё равно
/// невозможнен, но и паники не будет.
fn search_from(last_uid: u32) -> u32 {
    last_uid.saturating_add(1).max(1)
}

#[cfg(test)]
mod tests {
    use super::search_from;

    #[test]
    fn search_from_first_run_and_normal() {
        // Первый запуск (последнего UID нет — на входе 0): ищем с UID 1.
        assert_eq!(search_from(0), 1);
        // Обычный случай: следующий после последнего обработанного.
        assert_eq!(search_from(42), 43);
    }

    #[test]
    fn search_from_u32_max_saturates() {
        // u32::MAX: saturating_add не паникует, поиск остаётся в диапазоне.
        assert_eq!(search_from(u32::MAX), u32::MAX);
    }
}