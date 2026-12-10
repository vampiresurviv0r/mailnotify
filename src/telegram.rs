//! Клиент Telegram Bot API: sendMessage с ретраями и автоопределение chat_id
//! через getUpdates.

use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use serde_json::{json, Value};

/// Таймаут запросов к Telegram API.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Число попыток sendMessage (первая — немедленная, затем две с бэк-оффом).
const SEND_ATTEMPTS: usize = 3;

/// Задержки между попытками sendMessage: 2 секунды, затем 5 секунд.
const SEND_RETRY_DELAYS: [Duration; 2] = [Duration::from_secs(2), Duration::from_secs(5)];

pub struct TelegramClient {
    token: String,
    api_base: String,
    http: reqwest::Client,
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
                CallError::Transport(
                    anyhow::Error::new(err)
                        .context(format!("не удалось отправить запрос к Telegram ({method})")),
                )
            })?;
        let status = response.status().as_u16();
        // Статус запоминаем до `.json()` — он перемещает `response`.
        let value: Value = response.json().await.map_err(|err| {
            CallError::Transport(
                anyhow::Error::new(err)
                    .context(format!("не удалось разобрать ответ Telegram ({method})")),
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
    /// (`parameters.retry_after`), иначе повтор может опередить снятие
    /// ограничения Telegram и все попытки пропадут зря.
    /// При 400 (и прочих ошибках без шанса на успех) — ошибка сразу.
    ///
    /// Если все попытки исчерпаны, вызывающая сторона логирует потерю
    /// уведомления: письмо остаётся непрочитанным на сервере IMAP.
    pub async fn send_message(&self, chat_id: i64, text: &str) -> Result<()> {
        let body = json!({
            "chat_id": chat_id,
            "text": text,
            "parse_mode": "HTML",
        });
        let mut last_error = None;
        for attempt in 0..SEND_ATTEMPTS {
            if attempt > 0 {
                // Задержка перед повтором: для 429 — retry_after из ответа
                // Telegram (если поле есть), иначе стандартный бэк-офф
                // (2 секунды, затем 5 секунд).
                let delay = match &last_error {
                    Some(CallError::Api {
                        retry_after: Some(secs),
                        ..
                    }) => Duration::from_secs(*secs),
                    _ => SEND_RETRY_DELAYS[attempt - 1],
                };
                tokio::time::sleep(delay).await;
            }
            match self.call("sendMessage", body.clone()).await {
                Ok(_) => return Ok(()),
                Err(error) => {
                    if !error.retryable() {
                        return Err(error.into());
                    }
                    last_error = Some(error);
                }
            }
        }
        Err(last_error
            .expect("цикл выполняется хотя бы одну итерацию")
            .into())
    }

    /// Определить chat_id через getUpdates: чат последнего входящего сообщения.
    ///
    /// Возвращает id чата и его тип (private/group/channel/…). Если у бота
    /// ещё нет входящих сообщений — ошибка; вызывающая сторона повторяет
    /// попытку с бэк-оффом.
    ///
    /// Внимание: если у бота установлен webhook или getUpdates опрашивает
    /// другой клиент, API вернёт 409 Conflict — рекомендуется задавать
    /// chat_id явно в конфиге (см. README).
    pub async fn resolve_chat_id(&self) -> Result<(i64, String)> {
        let result = self.call("getUpdates", json!({})).await?;
        extract_last_chat(&result)
            .ok_or_else(|| anyhow!("у бота ещё нет входящих сообщений"))
    }
}

/// Извлечь id и тип чата последнего апдейта с чатом из ответа getUpdates.
pub fn extract_last_chat(result: &Value) -> Option<(i64, String)> {
    let updates = result.as_array()?;
    let mut last = None;
    for update in updates {
        for field in [
            "message",
            "edited_message",
            "channel_post",
            "edited_channel_post",
        ] {
            if let Some(chat) = update
                .get(field)
                .and_then(|message| message.get("chat"))
            {
                if let Some(chat_id) = chat.get("id").and_then(Value::as_i64) {
                    let chat_type = chat
                        .get("type")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown")
                        .to_string();
                    last = Some((chat_id, chat_type));
                    break;
                }
            }
        }
    }
    last
}

/// Экранировать пользовательские данные для Telegram HTML parse_mode.
pub fn escape_html(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => result.push_str("&amp;"),
            '<' => result.push_str("&lt;"),
            '>' => result.push_str("&gt;"),
            _ => result.push(ch),
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
    fn extract_last_chat_handles_channels_and_empty() {
        let result = json!([
            {
                "update_id": 1,
                "channel_post": { "chat": { "id": -1001234567890i64, "type": "channel" } }
            }
        ]);
        assert_eq!(
            extract_last_chat(&result),
            Some((-1001234567890, "channel".to_string()))
        );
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
}