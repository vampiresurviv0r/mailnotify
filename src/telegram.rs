//! Клиент Telegram Bot API: sendMessage с ретраями и автоопределение chat_id
//! через getUpdates.

use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, anyhow};
use serde_json::{json, Value};

/// Таймаут запросов к Telegram API.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Число базовых попыток sendMessage (первая — немедленная, затем две с
/// бэк-оффом). При устойчивом 429 добавляются [`FLOOD_EXTRA_ATTEMPTS`].
const SEND_ATTEMPTS: usize = 3;
/// Дополнительные попытки sendMessage при устойчивом 429 (flood-control
/// Telegram): если лимит не снялся за базовый бюджет, даём ещё пару шансов
/// вместо того чтобы терять все попытки сразу (пункт 10 ревью).
const FLOOD_EXTRA_ATTEMPTS: usize = 2;
/// Кап ожидания `retry_after` из ответа 429: держим задержку в пределах
/// общего таймаута уведомления (NOTIFICATION_TIMEOUT в main.rs), чтобы
/// дополнительные попытки успели состояться, а не легли за таймаут. Без
/// капа большой retry_after (напр. 300) съел бы весь бюджет одной отправки;
/// с капом попытки разнесены — хотя бы одна попытка приходится на момент
/// после снятия лимита (пункт 10 ревью).
const RETRY_AFTER_CAP_SECS: u64 = 30;

/// Задержки между попытками sendMessage: 2 секунды, затем 5 секунд.
const SEND_RETRY_DELAYS: [Duration; 2] = [Duration::from_secs(2), Duration::from_secs(5)];

pub struct TelegramClient {
    token: String,
    api_base: String,
    http: reqwest::Client,
}

/// Debug без секрета: токен (и производный от него api_base) маскируются.
impl std::fmt::Debug for TelegramClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TelegramClient")
            .field("token", &"***")
            .field("api_base", &"***")
            .field("http", &"<client>")
            .finish()
    }
}

/// Ошибка вызова метода Bot API.
#[derive(Debug)]
enum CallError {
    /// Сетевая/транспортная ошибка — имеет смысл повторить.
    Transport(anyhow::Error),
    /// Сервер вернул ошибку с HTTP-статусом.
    /// `retry_after` — время ожидания в секундах из `parameters.retry_after`
    /// ответа (бывает у 429): его имеет смысл взять как задержку перед повтором.
    Api {
        status: u16,
        description: String,
        retry_after: Option<u64>,
    },
}

impl CallError {
    /// Повторять ли запрос: транспортные ошибки, 429 и 5xx — да;
    /// 400 и прочие 4xx — нет (битые данные повтор не улучшат).
    fn retryable(&self) -> bool {
        match self {
            CallError::Transport(_) => true,
            CallError::Api { status, .. } => *status == 429 || *status >= 500,
        }
    }
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CallError::Transport(err) => write!(f, "{err:#}"),
            CallError::Api {
                status, description, ..
            } => {
                write!(f, "Telegram API: HTTP {status}, {description}")
            }
        }
    }
}

// Debug + Display + std::error::Error: anyhow подхватывает CallError
// blanket-конверсией в anyhow::Error.
impl std::error::Error for CallError {}

/// Является ли ошибка 409 Conflict от Telegram (у бота установлен webhook
/// или getUpdates опрашивает другой клиент)? Демон использует это в
/// автоопределении chat_id (resolve_chat_id_step, main.rs), чтобы один раз
/// явно объяснить проблему, а не сыпать полной ошибкой на каждой попытке
/// с бэк-оффом.
///
/// 409 приходит из `getUpdates` напрямую как `CallError::Api` (без обёртки
/// в context), поэтому достаточно downcast верхнего уровня anyhow-ошибки.
pub fn is_conflict(error: &anyhow::Error) -> bool {
    matches!(
        error.downcast_ref::<CallError>(),
        Some(CallError::Api { status: 409, .. })
    )
}

impl TelegramClient {
    pub fn new(token: &str) -> Result<TelegramClient> {
        let http = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .build()
            .context("не удалось создать HTTP-клиент для Telegram")?;
        Ok(TelegramClient {
            token: token.to_string(),
            api_base: format!("https://api.telegram.org/bot{token}"),
            http,
        })
    }

    /// Скрыть токен бота в тексте сообщения об ошибке (чтобы не утёк в лог).
    pub fn hide_secret(&self, text: &str) -> String {
        if self.token.is_empty() {
            return text.to_string();
        }
        text.replace(&self.token, "***")
    }

    /// Вызвать метод Bot API (одна попытка); возвращает поле `result`.
    async fn call(&self, method: &str, body: Value) -> std::result::Result<Value, CallError> {
        let url = format!("{}/{}", self.api_base, method);
        let response = self
            .http
            .post(&url)
            .json(&body)
            .send()
            .await
            .map_err(|err| {
                // reqwest тащит в Display полный URL с токеном — маскируем
                // на источнике, чтобы токен не утёк в лог/ошибку (пункт 9 ревью).
                let masked = self.hide_secret(&format!("{err:#}"));
                CallError::Transport(
                    anyhow::anyhow!(masked)
                        .context(format!("не удалось отправить запрос к Telegram ({method})")),
                )
            })?;
        let status = response.status().as_u16();
        // Статус запоминаем до `.json()` — он перемещает `response`.
        let value: Value = response.json().await.map_err(|err| {
            let masked = self.hide_secret(&format!("{err:#}"));
            CallError::Transport(
                anyhow::anyhow!(masked).context(format!("не удалось разобрать ответ Telegram ({method})")),
            )
        })?;
        let description = value
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("неизвестная ошибка")
            .to_string();
        // Время ожидания из ответа с 429 (parameters.retry_after): может
        // быть использовано как задержка перед повтором вместо бэк-оффа.
        let retry_after = value
            .get("parameters")
            .and_then(|parameters| parameters.get("retry_after"))
            .and_then(Value::as_u64);
        if !(200..300).contains(&status)
            || value.get("ok").and_then(Value::as_bool) != Some(true)
        {
            return Err(CallError::Api {
                status,
                description,
                retry_after,
            });
        }
        Ok(value.get("result").cloned().unwrap_or(Value::Null))
    }

    /// Отправить сообщение с parse_mode=HTML.
    ///
    /// Текст должен быть заранее экранирован вызывающей стороной
    /// (см. [`escape_html`]). При сетевых ошибках, 429 и 5xx выполняется
    /// до [`SEND_ATTEMPTS`] попыток: задержки — [`SEND_RETRY_DELAYS`],
    /// но при 429 вместо бэк-оффа берётся время ожидания из ответа
    /// (`parameters.retry_after`, с капом [`RETRY_AFTER_CAP_SECS`]), иначе
    /// повтор может опередить снятие ограничения Telegram и все попытки
    /// пропадут зря. При устойчивом 429 добавляются [`FLOOD_EXTRA_ATTEMPTS`]
    /// попыток (пункт 10 ревью): лимит Telegram мог не сняться за базовый
    /// бюджет. При 400 (и прочих ошибках без шанса на успех) — ошибка сразу.
    ///
    /// `deadline` — общий бюджет отправки (R7): попытки и задержки не
    /// выходят за него, а выполняющийся запрос обрезается остатком бюджета
    /// (раньше внешний таймаут в main.rs обрывал отправку посреди ретраев —
    /// внутренний худший случай был больше внешнего бюджета).
    ///
    /// Если все попытки исчерпаны, вызывающая сторона логирует потерю
    /// уведомления: письмо остаётся непрочитанным на сервере IMAP.
    pub async fn send_message(
        &self,
        chat_id: i64,
        text: &str,
        deadline: tokio::time::Instant,
    ) -> Result<()> {
        let body = json!({
            "chat_id": chat_id,
            "text": text,
            "parse_mode": "HTML",
        });
        let mut last_error = None;
        // Базовый бюджет попыток + дополнительные при устойчивом 429
        // (пункт 10 ревью).
        let max_attempts = SEND_ATTEMPTS + FLOOD_EXTRA_ATTEMPTS;
        for attempt in 0..max_attempts {
            if attempt > 0 {
                // Задержка перед повтором: для 429 — retry_after из ответа
                // Telegram (с капом, чтобы уложиться в общий дедлайн
                // отправки), иначе стандартный бэк-офф (2 секунды, затем 5).
                // Задержку не растягиваем за дедлайн (R7).
                let delay = match &last_error {
                    Some(CallError::Api {
                        retry_after: Some(secs),
                        ..
                    }) => Duration::from_secs((*secs).min(RETRY_AFTER_CAP_SECS)),
                    _ => SEND_RETRY_DELAYS[(attempt - 1).min(SEND_RETRY_DELAYS.len() - 1)],
                };
                let remaining = deadline
                    .checked_duration_since(tokio::time::Instant::now())
                    .unwrap_or(Duration::ZERO);
                tokio::time::sleep(delay.min(remaining)).await;
                if tokio::time::Instant::now() >= deadline {
                    break;
                }
            }
            // Запрос обрезаем остатком дедлайна: он не может выйти за бюджет
            // (R7).
            let remaining = deadline
                .checked_duration_since(tokio::time::Instant::now())
                .unwrap_or(Duration::ZERO);
            match tokio::time::timeout(remaining, self.call("sendMessage", body.clone())).await {
                Ok(Ok(_)) => return Ok(()),
                Ok(Err(error)) => {
                    if !error.retryable() {
                        return Err(error.into());
                    }
                    let was_flood = matches!(&error, CallError::Api { status: 429, .. });
                    last_error = Some(error);
                    // Дополнительные попытки даём только пока продолжаем
                    // упираться в 429: если базовые попытки исчерпаны, а
                    // последняя ошибка — не flood, не растягиваем отправку.
                    if attempt + 1 >= SEND_ATTEMPTS && !was_flood {
                        break;
                    }
                }
                // Дедлайн исчерпан во время запроса — это конец бюджета (R7).
                Err(_) => {
                    last_error = Some(CallError::Transport(anyhow!(
                        "дедлайн отправки уведомления исчерпан"
                    )));
                    break;
                }
            }
        }
        match last_error {
            Some(error) => Err(error.into()),
            // Дедлайн исчерпан до первой попытки — ошибка, а не паника.
            None => Err(anyhow!("дедлайн отправки уведомления исчерпан")),
        }
    }

    /// Определить chat_id через getUpdates: чат последнего входящего сообщения.
    ///
    /// `not_before` — граница свежести (H3): рассматриваются только апдейты,
    /// у которых дата сообщения не раньше этого момента. Старый апдейт (чат
    /// третьего лица, написавшего боту, пока демон был выключен) не
    /// привязываем — вызывающая сторона логирует ошибку и повторяет с
    /// бэк-оффом.
    ///
    /// Возвращает id чата, его тип (private/group/channel/…) и читаемый
    /// идентификатор отправителя последнего private-чата
    /// (message.from.username или first_name) — для предупреждения при
    /// привязке (чтобы владелец заметил, если боту написал чужой человек).
    /// Если свежих входящих сообщений нет — ошибка; вызывающая сторона
    /// повторяет попытку с бэк-оффом.
    ///
    /// Внимание: если у бота установлен webhook или getUpdates опрашивает
    /// другой клиент, API вернёт 409 Conflict — рекомендуется задавать
    /// chat_id явно в конфиге (см. README).
    pub async fn resolve_chat_id(
        &self,
        not_before: SystemTime,
    ) -> Result<(i64, String, Option<String>)> {
        let result = self.call("getUpdates", json!({})).await?;
        // H3: свежесть — только апдейты в окне от старта демона; апдейты
        // без поля date отбрасываются (свежесть не подтвердить).
        let not_before_unix = not_before
            .duration_since(std::time::UNIX_EPOCH)
            .map(|secs| secs.as_secs() as i64)
            .unwrap_or_default();
        let fresh = filter_fresh_updates(&result, not_before_unix);
        let (id, chat_type) = extract_last_chat(&fresh).ok_or_else(|| {
            let had_updates = result.as_array().map(|updates| !updates.is_empty()).unwrap_or(false);
            if had_updates {
                anyhow!("свежих входящих сообщений нет (все старше окна привязки)")
            } else {
                anyhow!("у бота ещё нет входящих сообщений")
            }
        })?;
        let sender = extract_last_sender_label(&fresh);
        Ok((id, chat_type, sender))
    }
}

/// Отфильтровать апдейты getUpdates по свежести (H3): оставить только те,
/// у которых message/edited_message.date >= not_before_unix. Апдейты без
/// поля date отбрасываются (свежесть не подтвердить).
fn filter_fresh_updates(result: &Value, not_before_unix: i64) -> Value {
    let Some(updates) = result.as_array() else {
        return Value::Array(Vec::new());
    };
    let fresh = updates
        .iter()
        .filter(|update| {
            ["message", "edited_message"]
                .iter()
                .filter_map(|field| update.get(field))
                .any(|message| {
                    message
                        .get("date")
                        .and_then(Value::as_i64)
                        .is_some_and(|date| date >= not_before_unix)
                })
        })
        .cloned()
        .collect();
    Value::Array(fresh)
}

/// Извлечь id и тип чата последнего апдейта с чатом из ответа getUpdates.
///
/// Принимаются ТОЛЬКО private-чаты (пункт 2 аудита): автоопределение не
/// должно привязываться к группам/каналам — иначе, если третье лицо напишет
/// боту раньше владельца, PII-уведомления могут уйти в чат атакующего.
/// Поэтому channel_post/edited_channel_post не рассматриваются вовсе, а
/// группы (type != "private") пропускаются.
pub fn extract_last_chat(result: &Value) -> Option<(i64, String)> {
    let updates = result.as_array()?;
    let mut last = None;
    for update in updates {
        for field in ["message", "edited_message"] {
            let Some(chat) = update
                .get(field)
                .and_then(|message| message.get("chat"))
            else {
                continue;
            };
            // Только private-чаты: группы/каналы не привязываем (пункт 2 аудита).
            let chat_type = chat
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            if chat_type != "private" {
                continue;
            }
            if let Some(chat_id) = chat.get("id").and_then(Value::as_i64) {
                last = Some((chat_id, chat_type.to_string()));
                break;
            }
        }
    }
    last
}

/// Извлечь читаемый идентификатор отправителя последнего private-чата
/// (message.from.username, иначе first_name) из ответа getUpdates.
///
/// Используется для предупреждения при привязке chat_id: чтобы владелец
/// заметил, если боту раньше написал чужой человек (security-аудит). Обход
/// зеркалит [`extract_last_chat`]: берётся ПОСЛЕДНИЙ private-чат. Возвращает
/// None, если from отсутствует/пуст (вызывающая сторона не логирует идентификатор).
pub fn extract_last_sender_label(result: &Value) -> Option<String> {
    let updates = result.as_array()?;
    let mut label = None;
    for update in updates {
        for field in ["message", "edited_message"] {
            let Some(message) = update.get(field) else {
                continue;
            };
            let Some(chat) = message.get("chat") else {
                continue;
            };
            let chat_type = chat
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            // Только private-чаты (зеркалим extract_last_chat).
            if chat_type != "private" {
                continue;
            }
            if let Some(from) = message.get("from") {
                let username = from.get("username").and_then(Value::as_str);
                let first_name = from.get("first_name").and_then(Value::as_str);
                label = Some(match (username, first_name) {
                    (Some(u), _) if !u.is_empty() => format!("@{u}"),
                    (_, Some(n)) if !n.is_empty() => n.to_string(),
                    _ => String::new(),
                });
            }
            break; // одно сообщение на апдейт (зеркалим extract_last_chat)
        }
    }
    label.filter(|label| !label.is_empty())
}

/// Экранировать пользовательские данные для Telegram HTML parse_mode.
///
/// Дополнительно вырезает C0/C1 control-символы (кроме \t\n\r) и «невидимые»
/// Cf-символы (ZWSP, LRM/RLM, bidi override, BOM): враждебное письмо не должно
/// инъецировать ANSI-последовательности, control-мусор или невидимые символы,
/// визуально подменяющие текст, в консоль/чат Telegram (пункт 5 аудита +
/// security-аудит).
pub fn escape_html(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    for ch in text.chars() {
        if is_invisible_ch(ch)
            || (is_control_ch(ch) && ch != '\t' && ch != '\n' && ch != '\r')
        {
            continue;
        }
        match ch {
            '&' => result.push_str("&amp;"),
            '<' => result.push_str("&lt;"),
            '>' => result.push_str("&gt;"),
            _ => result.push(ch),
        }
    }
    result
}

/// Является ли символ C0/C1 control-символом (пункт 5 аудита). \t (0x09),
/// \n (0x0A), \r (0x0D) формально входят в C0, но безвредны — их не режем.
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn escape_html_escapes_dangerous_characters() {
        assert_eq!(escape_html("<b>"), "&lt;b&gt;");
        assert_eq!(escape_html("a & b"), "a &amp; b");
        assert_eq!(escape_html("plain text"), "plain text");
        assert_eq!(escape_html("Привет <мир> & ко"), "Привет &lt;мир&gt; &amp; ко");
        assert_eq!(escape_html(""), "");
    }

    #[test]
    fn extract_last_chat_picks_last_message() {
        let result = json!([
            {
                "update_id": 1,
                "message": { "message_id": 10, "chat": { "id": 111, "type": "private" } }
            },
            {
                "update_id": 2,
                "message": { "message_id": 11, "chat": { "id": 222, "type": "private" } }
            },
            { "update_id": 3 } // апдейт без сообщения
        ]);
        assert_eq!(
            extract_last_chat(&result),
            Some((222, "private".to_string()))
        );
    }

    #[test]
    fn extract_last_chat_ignores_non_private_chats() {
        // Пункт 2 аудита: автоопределение привязывается только к private-чатам.
        // channel_post не рассматривается, групповое сообщение пропускается —
        // иначе PII-уведомления могли бы уйти в чат атакующего.
        let result = json!([
            {
                "update_id": 1,
                "channel_post": { "chat": { "id": -1001234567890i64, "type": "channel" } }
            },
            {
                "update_id": 2,
                "message": { "chat": { "id": 333, "type": "group" } }
            }
        ]);
        assert_eq!(extract_last_chat(&result), None);
        assert_eq!(extract_last_chat(&json!([])), None);
        assert_eq!(extract_last_chat(&json!({"not": "array"})), None);
    }

    #[test]
    fn call_error_retryable_classification() {
        assert!(CallError::Transport(anyhow::anyhow!("network")).retryable());
        assert!(CallError::Api {
            status: 429,
            description: "Too Many Requests".into(),
            retry_after: None,
        }
        .retryable());
        assert!(CallError::Api {
            status: 502,
            description: "Bad Gateway".into(),
            retry_after: None,
        }
        .retryable());
        assert!(!CallError::Api {
            status: 400,
            description: "Bad Request".into(),
            retry_after: None,
        }
        .retryable());
        assert!(!CallError::Api {
            status: 401,
            description: "Unauthorized".into(),
            retry_after: None,
        }
        .retryable());
    }

    /// Запустить мок-сервер Bot API на случайном порту 127.0.0.1: каждый
    /// запрос отвечает заготовкой (status, reason, body). Возвращает базовый
    /// URL. Поток с сервером живёт до конца процесса тестов.
    fn mock_bot_api(status: u16, reason: &str, body: &str) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        // Владеем данными до переезда в поток.
        let reason = reason.to_string();
        let body = body.to_string();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                // Читаем запрос (для маленького POST заголовки и тело
                // обычно приходят одним сегментом).
                let mut buf = [0u8; 8192];
                let _ = stream.read(&mut buf);
                let head = format!(
                    "HTTP/1.1 {status} {reason}\r\n\
                     Content-Type: application/json\r\n\
                     Content-Length: {}\r\n\
                     Connection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(body.as_bytes());
                let _ = stream.flush();
            }
        });
        format!("http://127.0.0.1:{port}")
    }

    #[tokio::test]
    async fn call_extracts_retry_after_from_429_response() {
        // Мок-ответ Telegram на 429 с parameters.retry_after.
        let body = r#"{"ok":false,"error_code":429,"description":"Too Many Requests: retry after 7","parameters":{"retry_after":7}}"#;
        let base = mock_bot_api(429, "Too Many Requests", body);
        let client = TelegramClient {
            token: "test-token".to_string(),
            api_base: base,
            http: reqwest::Client::new(),
        };
        match client.call("sendMessage", json!({})).await {
            Err(CallError::Api {
                status,
                description,
                retry_after,
            }) => {
                assert_eq!(status, 429);
                assert_eq!(retry_after, Some(7));
                assert!(description.contains("retry after 7"));
            }
            other => panic!("ожидалась Api-ошибка с 429, получено: {other:?}"),
        }
    }

    #[tokio::test]
    async fn call_without_retry_after_field_returns_none() {
        // 429 без parameters.retry_after: разбирать нечего — бэк-офф.
        let body = r#"{"ok":false,"error_code":429,"description":"Too Many Requests"}"#;
        let base = mock_bot_api(429, "Too Many Requests", body);
        let client = TelegramClient {
            token: "test-token".to_string(),
            api_base: base,
            http: reqwest::Client::new(),
        };
        match client.call("sendMessage", json!({})).await {
            Err(CallError::Api {
                status, retry_after, ..
            }) => {
                assert_eq!(status, 429);
                assert_eq!(retry_after, None);
            }
            other => panic!("ожидалась Api-ошибка с 429, получено: {other:?}"),
        }
    }

    #[test]
    fn hide_secret_removes_token() {
        let client = TelegramClient {
            token: "secret-token".to_string(),
            api_base: "https://api.telegram.org/botsecret-token".to_string(),
            http: reqwest::Client::new(),
        };
        assert_eq!(
            client.hide_secret("error at https://api.telegram.org/botsecret-token/sendMessage"),
            "error at https://api.telegram.org/bot***/sendMessage"
        );
    }

    /// Мок Bot API с ОЧЕРЕДЬЮ ответов: каждый запрос получает следующий
    /// ответ из очереди (последний — повторяется). Возвращает базовый URL
    /// и счётчик полностью прочитанных запросов (для проверок бюджета
    /// попыток). Поток с сервером живёт до конца процесса тестов.
    fn mock_bot_api_seq(responses: Vec<(u16, String)>) -> (String, Arc<AtomicUsize>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(!responses.is_empty(), "нужен хотя бы один ответ");
        let responses = Arc::new(responses);
        let counter = Arc::new(AtomicUsize::new(0));
        let counter_thread = Arc::clone(&counter);
        std::thread::spawn(move || {
            let mut idx = 0usize;
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                // Читаем запрос целиком: заголовки до \r\n\r\n + тело по
                // Content-Length (надёжнее одиночного read).
                let mut buf: Vec<u8> = Vec::new();
                let mut chunk = [0u8; 4096];
                let headers_end = loop {
                    match stream.read(&mut chunk) {
                        Ok(0) => break None,
                        Ok(n) => {
                            buf.extend_from_slice(&chunk[..n]);
                            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                break Some(pos + 4);
                            }
                        }
                        Err(_) => break None,
                    }
                };
                let Some(headers_end) = headers_end else { continue };
                let headers = String::from_utf8_lossy(&buf[..headers_end]).into_owned();
                let content_length: usize = headers
                    .lines()
                    .filter_map(|line| line.split_once(':'))
                    .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                    .and_then(|(_, value)| value.trim().parse().ok())
                    .unwrap_or(0);
                while buf.len().saturating_sub(headers_end) < content_length {
                    match stream.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                }
                counter_thread.fetch_add(1, Ordering::SeqCst);
                let (status, body) = responses[idx.min(responses.len() - 1)].clone();
                idx += 1;
                let head = format!(
                    "HTTP/1.1 {status} Status\r\n\
                     Content-Type: application/json\r\n\
                     Content-Length: {}\r\n\
                     Connection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(body.as_bytes());
                let _ = stream.flush();
            }
        });
        (format!("http://127.0.0.1:{port}"), counter)
    }

    fn test_client(base: String) -> TelegramClient {
        TelegramClient {
            token: "test-token".to_string(),
            api_base: base,
            http: reqwest::Client::new(),
        }
    }

    #[test]
    fn is_conflict_matches_only_409_api_error() {
        // 409 из getUpdates приходит как CallError::Api без обёртки —
        // downcast верхнего уровня anyhow-ошибки.
        let conflict = anyhow::Error::new(CallError::Api {
            status: 409,
            description: "Conflict: webhook is set".into(),
            retry_after: None,
        });
        assert!(is_conflict(&conflict));
        // 409 с retry_after — тоже конфликт.
        let conflict2 = anyhow::Error::new(CallError::Api {
            status: 409,
            description: "x".into(),
            retry_after: Some(1),
        });
        assert!(is_conflict(&conflict2));
        // Прочие статусы — не конфликт.
        for status in [400u16, 401, 429, 500] {
            let err = anyhow::Error::new(CallError::Api {
                status,
                description: "x".into(),
                retry_after: None,
            });
            assert!(!is_conflict(&err), "статус {status} не должен считаться конфликтом");
        }
        // Транспортная ошибка и обычная ошибка — не конфликт.
        assert!(!is_conflict(&anyhow::Error::new(CallError::Transport(anyhow::anyhow!(
            "net"
        )))));
        assert!(!is_conflict(&anyhow::anyhow!("plain")));
    }

    #[test]
    fn escape_html_strips_c0_c1_controls() {
        // C0 (кроме \t\n\r) и C1 — вырезаются (пункт 5 аудита).
        assert_eq!(escape_html("a\u{0000}b\u{0007}\u{001F}c"), "abc");
        assert_eq!(escape_html("a\u{0080}b\u{009B}c"), "abc");
        // \t\n\r — формально C0, но безвредны: сохраняются.
        assert_eq!(escape_html("a\tb\nc\rd"), "a\tb\nc\rd");
        // Юникод/CJK/emoji не режутся.
        assert_eq!(escape_html("Привет 你好 🚀"), "Привет 你好 🚀");
        // Контролы + экранирование вместе.
        assert_eq!(escape_html("<b>\u{0001}</b>"), "&lt;b&gt;&lt;/b&gt;");
    }

    #[test]
    fn escape_html_strips_invisible_cf_chars() {
        // Вырезаются (security-аудит): ZWSP, LRM/RLM, bidi-переопределения,
        // word joiner/невидимые разделители, BOM.
        assert_eq!(escape_html("a\u{200B}b"), "ab"); // ZWSP
        assert_eq!(escape_html("a\u{200E}b"), "ab"); // LRM
        assert_eq!(escape_html("a\u{200F}b"), "ab"); // RLM
        assert_eq!(escape_html("a\u{202A}b"), "ab"); // LRE
        assert_eq!(escape_html("a\u{202B}b"), "ab"); // RLE
        assert_eq!(escape_html("a\u{202C}b"), "ab"); // PDF
        assert_eq!(escape_html("a\u{202D}b"), "ab"); // LRO
        assert_eq!(escape_html("a\u{202E}b"), "ab"); // RLO
        assert_eq!(escape_html("a\u{2060}b"), "ab"); // word joiner
        assert_eq!(escape_html("a\u{2061}b"), "ab"); // function application
        assert_eq!(escape_html("a\u{2062}b"), "ab"); // invisible times
        assert_eq!(escape_html("a\u{2063}b"), "ab"); // invisible separator
        assert_eq!(escape_html("a\u{2064}b"), "ab"); // invisible plus
        assert_eq!(escape_html("a\u{FEFF}b"), "ab"); // BOM
        // Легитимные языки/эмодзи не затрагиваются.
        assert_eq!(escape_html("Привет 你好 🚀"), "Привет 你好 🚀");
    }

    #[test]
    fn escape_html_preserves_zwnj_zwj() {
        // НЕ вырезаются (легитимны): ZWNJ (200C — персидский/урду/индийские
        // письмена) и ZWJ (200D — составные эмодзи); вектор подмены минимален.
        assert_eq!(escape_html("a\u{200C}b"), "a\u{200C}b"); // ZWNJ сохранён
        assert_eq!(escape_html("a\u{200D}b"), "a\u{200D}b"); // ZWJ сохранён
        // Составное эмодзи (семья) не ломается: ZWJ между эмодзи сохранён.
        assert_eq!(
            escape_html("👨\u{200D}👩\u{200D}👧"),
            "👨\u{200D}👩\u{200D}👧"
        );
    }

    #[test]
    fn extract_last_sender_label_reads_username_or_first_name() {
        // @username приоритетнее; иначе first_name; побеждает последний private-чат.
        let result = json!([
            { "update_id": 1, "message": { "chat": { "id": 111, "type": "private" },
                "from": { "username": "ivan", "first_name": "Ivan" } } },
            { "update_id": 2, "message": { "chat": { "id": 222, "type": "private" },
                "from": { "first_name": "Petr" } } }
        ]);
        assert_eq!(extract_last_sender_label(&result), Some("Petr".to_string()));
        // username предпочитается first_name.
        let result = json!([
            { "update_id": 1, "message": { "chat": { "id": 111, "type": "private" },
                "from": { "username": "ivan", "first_name": "Ivan" } } }
        ]);
        assert_eq!(extract_last_sender_label(&result), Some("@ivan".to_string()));
        // Нет from (или пустой) — None.
        let result = json!([
            { "update_id": 1, "message": { "chat": { "id": 111, "type": "private" } } }
        ]);
        assert_eq!(extract_last_sender_label(&result), None);
    }

    #[test]
    fn hide_secret_edge_cases() {
        // Пустой токен — текст без изменений (прятать нечего).
        let client = TelegramClient {
            token: String::new(),
            api_base: String::new(),
            http: reqwest::Client::new(),
        };
        assert_eq!(client.hide_secret("any text"), "any text");
        // Все вхождения заменяются; без токена — без изменений.
        let client = TelegramClient {
            token: "SUP3R-S3CR3T".to_string(),
            api_base: String::new(),
            http: reqwest::Client::new(),
        };
        assert_eq!(
            client.hide_secret("SUP3R-S3CR3T and SUP3R-S3CR3T"),
            "*** and ***"
        );
        assert_eq!(client.hide_secret("clean text"), "clean text");
        // Debug не раскрывает токен.
        let debug = format!("{client:?}");
        assert!(!debug.contains("SUP3R-S3CR3T"), "токен утёк в Debug: {debug}");
    }

    #[test]
    fn extract_last_chat_covers_edited_updates_and_malformed() {
        // edited_message c private-чатом — принимается.
        let result = json!([
            {
                "update_id": 1,
                "edited_message": { "chat": { "id": 555, "type": "private" } }
            }
        ]);
        assert_eq!(extract_last_chat(&result), Some((555, "private".to_string())));
        // edited_channel_post / channel_post — не рассматриваются вовсе.
        let result = json!([
            {
                "update_id": 1,
                "edited_channel_post": { "chat": { "id": -1001i64, "type": "channel" } }
            }
        ]);
        assert_eq!(extract_last_chat(&result), None);
        // Чат без type → "unknown" → пропускается.
        let result = json!([
            { "update_id": 1, "message": { "chat": { "id": 777 } } }
        ]);
        assert_eq!(extract_last_chat(&result), None);
        // private-чат без id — пропускается.
        let result = json!([
            { "update_id": 1, "message": { "chat": { "type": "private" } } }
        ]);
        assert_eq!(extract_last_chat(&result), None);
        // Последний private-апдейт побеждает, даже если позже был group.
        let result = json!([
            { "update_id": 1, "message": { "chat": { "id": 111, "type": "private" } } },
            { "update_id": 2, "message": { "chat": { "id": 222, "type": "group" } } },
            { "update_id": 3, "message": { "chat": { "id": 333, "type": "private" } } }
        ]);
        assert_eq!(extract_last_chat(&result), Some((333, "private".to_string())));
    }

    #[tokio::test]
    async fn send_message_sustained_429_spends_full_budget() {
        // Устойчивый 429 (retry_after=0 — без ожидания): базовый бюджет
        // SEND_ATTEMPTS + FLOOD_EXTRA_ATTEMPTS попыток, затем ошибка.
        let body = r#"{"ok":false,"error_code":429,"description":"Too Many Requests","parameters":{"retry_after":0}}"#;
        let (base, counter) = mock_bot_api_seq(vec![(429, body.to_string())]);
        let client = test_client(base);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(90);
        let result = client.send_message(1, "text", deadline).await;
        assert!(result.is_err());
        assert_eq!(
            counter.load(Ordering::SeqCst),
            SEND_ATTEMPTS + FLOOD_EXTRA_ATTEMPTS,
            "устойчивый 429 должен получить расширенный бюджет попыток"
        );
    }

    #[tokio::test]
    async fn send_message_stops_immediately_on_non_retryable() {
        // 400 — не ретраится (битый запрос повтор не улучшит).
        let body = r#"{"ok":false,"error_code":400,"description":"Bad Request"}"#;
        let (base, counter) = mock_bot_api_seq(vec![(400, body.to_string())]);
        let client = test_client(base);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(90);
        let result = client.send_message(1, "text", deadline).await;
        assert!(result.is_err());
        assert_eq!(counter.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn send_message_uses_retry_after_instead_of_backoff() {
        // 429 с retry_after=0: задержка берётся из ответа, а не из базового
        // бэк-оффа (2 с). Прошедшее время должно быть заметно меньше базовой
        // задержки — иначе retry_after игнорируется.
        let responses = vec![
            (
                429,
                r#"{"ok":false,"error_code":429,"parameters":{"retry_after":0}}"#.to_string(),
            ),
            (200, r#"{"ok":true,"result":true}"#.to_string()),
        ];
        let (base, counter) = mock_bot_api_seq(responses);
        let client = test_client(base);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(90);
        let start = std::time::Instant::now();
        assert!(client.send_message(1, "text", deadline).await.is_ok());
        let elapsed = start.elapsed();
        assert_eq!(counter.load(Ordering::SeqCst), 2);
        assert!(
            elapsed < Duration::from_secs(2),
            "retry_after=0 не должен ждать базовый бэк-офф 2с: {elapsed:?}"
        );
    }

    /// Тест капа занимает ~30 с реального времени (это и есть значение капа):
    /// запускать отдельно через `cargo test -- --ignored`.
    #[tokio::test]
    #[ignore]
    async fn send_message_caps_retry_after_at_30_secs() {
        // retry_after=300 (больше капа): задержка должна быть ограничена
        // RETRY_AFTER_CAP_SECS=30, а не 300.
        let responses = vec![
            (
                429,
                r#"{"ok":false,"error_code":429,"parameters":{"retry_after":300}}"#.to_string(),
            ),
            (200, r#"{"ok":true,"result":true}"#.to_string()),
        ];
        let (base, counter) = mock_bot_api_seq(responses);
        let client = test_client(base);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(90);
        let start = std::time::Instant::now();
        assert!(client.send_message(1, "text", deadline).await.is_ok());
        let elapsed = start.elapsed();
        assert_eq!(counter.load(Ordering::SeqCst), 2);
        assert!(
            elapsed >= Duration::from_secs(29) && elapsed < Duration::from_secs(60),
            "задержка должна быть capped на 30с, получено: {elapsed:?}"
        );
    }
}