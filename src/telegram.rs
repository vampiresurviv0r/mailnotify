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
    Api { status: u16, description: String },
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
            CallError::Api { status, description } => {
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
        if !(200..300).contains(&status)
            || value.get("ok").and_then(Value::as_bool) != Some(true)
        {
            return Err(CallError::Api { status, description });
        }
        Ok(value.get("result").cloned().unwrap_or(Value::Null))
    }

    /// Отправить сообщение с parse_mode=HTML.
    ///
    /// Текст должен быть заранее экранирован вызывающей стороной
    /// (см. [`escape_html`]). При сетевых ошибках, 429 и 5xx выполняется
    /// до [`SEND_ATTEMPTS`] попыток с бэк-оффом [`SEND_RETRY_DELAYS`];
    /// при 400 (и прочих ошибках без шанса на успех) — ошибка сразу.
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
                // Бэк-офф между попытками: 2 секунды, затем 5 секунд.
                tokio::time::sleep(SEND_RETRY_DELAYS[attempt - 1]).await;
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
            description: "Too Many Requests".into()
        }
        .retryable());
        assert!(CallError::Api {
            status: 502,
            description: "Bad Gateway".into()
        }
        .retryable());
        assert!(!CallError::Api {
            status: 400,
            description: "Bad Request".into()
        }
        .retryable());
        assert!(!CallError::Api {
            status: 401,
            description: "Unauthorized".into()
        }
        .retryable());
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