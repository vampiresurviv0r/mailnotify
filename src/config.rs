//! Загрузка и проверка конфигурации демона из config.toml.

use std::{collections::HashSet, path::Path};

use anyhow::{Result, bail};
use serde::Deserialize;

/// Максимально допустимая длина превью: итоговый текст уведомления
/// ограничен лимитом Telegram (4096 символов), см. main.rs.
pub const MAX_PREVIEW_CHARS: usize = 3500;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub telegram: TelegramConfig,
    pub mailboxes: Vec<MailboxConfig>,
    #[serde(default)]
    pub filter: FilterConfig,
    #[serde(default)]
    pub settings: Settings,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TelegramConfig {
    /// Токен бота, выданный @BotFather.
    pub bot_token: String,
    /// Чат для уведомлений.
    ///
    /// Может отсутствовать или быть пустым — тогда chat_id определяется
    /// автоматически через getUpdates (чат последнего входящего сообщения).
    /// Может быть задан целым числом или строкой.
    #[serde(default, deserialize_with = "deserialize_chat_id")]
    pub chat_id: Option<i64>,
}

/// chat_id может отсутствовать, быть пустой строкой, целым числом или строкой-числом.
fn deserialize_chat_id<'de, D>(deserializer: D) -> Result<Option<i64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = toml::Value::deserialize(deserializer)?;
    match value {
        toml::Value::Integer(number) => Ok(Some(number)),
        toml::Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                trimmed
                    .parse::<i64>()
                    .map(Some)
                    .map_err(|err| {
                        serde::de::Error::custom(format!(
                            "некорректное значение chat_id \"{text}\": {err}"
                        ))
                    })
            }
        }
        other => Err(serde::de::Error::custom(format!(
            "chat_id должен быть целым числом или строкой, получен: {other:?}"
        ))),
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MailboxConfig {
    /// Произвольное имя ящика (используется в логах и уведомлениях).
    pub name: String,
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    /// Полный email-адрес (логин).
    pub username: String,
    /// «Пароль приложения» Mail.ru.
    pub password: String,
    #[serde(default = "default_folder")]
    pub folder: String,
}

fn default_port() -> u16 {
    993
}

fn default_folder() -> String {
    "INBOX".to_string()
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilterConfig {
    /// Whitelist отправителей:
    /// записи с «@» сопоставляются точно с адресом From,
    /// остальные — как подстрока заголовка From.
    #[serde(default)]
    pub senders: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Settings {
    /// Длина превью в символах (обрезка с «…»); не более MAX_PREVIEW_CHARS.
    pub preview_chars: usize,
    /// Минимальная задержка между попытками переподключения к IMAP, в секундах.
    /// Фактический цикл переподключений включает также время самой попытки
    /// подключения (см. README).
    pub reconnect_delay_secs: u64,
    /// Файл логов (относительный путь — от каталога запуска).
    pub log_file: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            preview_chars: 300,
            reconnect_delay_secs: 60,
            log_file: "mailnotify.log".to_string(),
        }
    }
}

impl Config {
    /// Прочитать конфигурацию из файла и проверить её.
    pub fn load(path: &Path) -> Result<Config> {
        let text = std::fs::read_to_string(path)
            .map_err(|err| anyhow::anyhow!("не удалось прочитать файл конфига {}: {err}", path.display()))?;
        let config: Config = toml::from_str(&text).map_err(|err| {
            // Снаппет ошибки toml повторяет строку исходника — рядом с
            // паролем это могла утечь в консоль, поэтому прокидываем
            // только позицию и краткую причину.
            anyhow::anyhow!(
                "некорректный файл конфига {}: {}",
                path.display(),
                sanitize_toml_error(&err)
            )
        })?;
        config.validate()?;
        Ok(config)
    }

    /// Проверка согласованности: нет ли пустых полей, дублей ящиков
    /// и значений вне допустимых диапазонов.
    pub fn validate(&self) -> Result<()> {
        if self.telegram.bot_token.trim().is_empty() {
            bail!("telegram.bot_token пуст: укажите токен бота от @BotFather");
        }
        if self.mailboxes.is_empty() {
            bail!("не задано ни одного ящика: добавьте блок [[mailboxes]]");
        }
        let mut names = HashSet::new();
        let mut keys = HashSet::new();
        for mailbox in &self.mailboxes {
            for (field, value) in [
                ("name", &mailbox.name),
                ("host", &mailbox.host),
                ("username", &mailbox.username),
                ("password", &mailbox.password),
                ("folder", &mailbox.folder),
            ] {
                if value.trim().is_empty() {
                    bail!("пустое поле \"{field}\" в ящиках");
                }
            }
            if !names.insert(mailbox.name.as_str()) {
                bail!("дублирующееся имя ящика \"{}\"", mailbox.name);
            }
            let key = format!(
                "{}:{}:{}",
                mailbox.host, mailbox.username, mailbox.folder
            )
            .to_lowercase();
            if !keys.insert(key) {
                bail!(
                    "дублирующийся ящик {}:{} (папка \"{}\")",
                    mailbox.host,
                    mailbox.username,
                    mailbox.folder
                );
            }
        }
        if self.settings.preview_chars == 0 {
            bail!("settings.preview_chars должен быть больше нуля");
        }
        if self.settings.preview_chars > MAX_PREVIEW_CHARS {
            bail!(
                "settings.preview_chars не должен превышать {MAX_PREVIEW_CHARS}: \
                 итоговый текст ограничен лимитом Telegram"
            );
        }
        if self.settings.reconnect_delay_secs < 1 {
            bail!(
                "settings.reconnect_delay_secs должен быть не меньше 1: \
                 нулевая задержка приведёт к шторму переподключений"
            );
        }
        if self.settings.log_file.trim().is_empty() {
            bail!("settings.log_file пуст: укажите путь к файлу логов");
        }
        if self.filter.senders.iter().any(|sender| sender.trim().is_empty()) {
            bail!("filter.senders содержит пустую запись");
        }
        Ok(())
    }
}

/// Ошибка разбора TOML без снаппета исходника: только позиция и краткая причина.
///
/// Стандартный вывод toml содержит строку-снаппет («5 | password = ...»),
/// которая могла повторить секрет; отбрасываем её.
fn sanitize_toml_error(err: &toml::de::Error) -> String {
    let text = err.to_string();
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() <= 1 {
        return text;
    }
    // Первая строка — «TOML parse error at line L, column C»: она безопасна.
    // Причина — последняя строка, не входящая в снаппет.
    let cause = lines.iter().rev().find(|line| {
        let trimmed = line.trim();
        !trimmed.is_empty() && !trimmed.starts_with('|') && !line.contains(" | ")
    });
    match cause {
        Some(cause) if *cause != lines[0] => format!("{}; {}", lines[0], cause.trim()),
        _ => lines[0].to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example_path() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("config.example.toml")
    }

    #[test]
    fn example_config_loads_and_validates() {
        let config = Config::load(&example_path()).expect("config.example.toml должен загружаться");
        assert!(!config.telegram.bot_token.trim().is_empty());
        assert!(!config.mailboxes.is_empty());
        let mailbox = &config.mailboxes[0];
        assert_eq!(mailbox.host, "imap.mail.ru");
        assert_eq!(mailbox.port, 993);
        assert_eq!(mailbox.folder, "INBOX");
        assert!(!config.filter.senders.is_empty());
        assert_eq!(config.settings.preview_chars, 300);
        assert_eq!(config.settings.reconnect_delay_secs, 60);
        assert_eq!(config.settings.log_file, "mailnotify.log");
    }

    #[test]
    fn minimal_config_gets_defaults() {
        let source = r#"
[telegram]
bot_token = "42:TEST"

[[mailboxes]]
name = "test"
host = "imap.mail.ru"
username = "user@mail.ru"
password = "secret"
"#;
        let config: Config = toml::from_str(source).unwrap();
        config.validate().unwrap();
        assert_eq!(config.telegram.chat_id, None);
        assert_eq!(config.mailboxes[0].port, 993);
        assert_eq!(config.mailboxes[0].folder, "INBOX");
        assert!(config.filter.senders.is_empty());
        assert_eq!(config.settings.preview_chars, 300);
        assert_eq!(config.settings.reconnect_delay_secs, 60);
        assert_eq!(config.settings.log_file, "mailnotify.log");
    }

    #[test]
    fn chat_id_accepts_integer_and_string() {
        let base = r#"
[telegram]
bot_token = "42:TEST"
{chat_line}

[[mailboxes]]
name = "test"
host = "imap.mail.ru"
username = "user@mail.ru"
password = "secret"
"#;
        for (line, expected) in [
            ("chat_id = 12345", Some(12345)),
            ("chat_id = \"12345\"", Some(12345)),
            ("chat_id = \"\"", None),
            ("chat_id = \"   \"", None),
        ] {
            let source = base.replace("{chat_line}", line);
            let config: Config =
                toml::from_str(&source).unwrap_or_else(|err| panic!("строка {line}: {err}"));
            assert_eq!(config.telegram.chat_id, expected, "строка: {line}");
        }
        // поле полностью отсутствует
        let source = base.replace("{chat_line}", "");
        let config: Config = toml::from_str(&source).unwrap();
        assert_eq!(config.telegram.chat_id, None);
    }

    #[test]
    fn chat_id_rejects_garbage() {
        let source = r#"
[telegram]
bot_token = "42:TEST"
chat_id = "not-a-number"

[[mailboxes]]
name = "test"
host = "imap.mail.ru"
username = "user@mail.ru"
password = "secret"
"#;
        assert!(toml::from_str::<Config>(source).is_err());
    }

    #[test]
    fn validation_catches_problems() {
        // пустой токен
        let source = r#"
[telegram]
bot_token = "  "

[[mailboxes]]
name = "test"
host = "imap.mail.ru"
username = "user@mail.ru"
password = "secret"
"#;
        let config: Config = toml::from_str(source).unwrap();
        assert!(config.validate().is_err());

        // нет ни одного ящика (пустой массив)
        let source = r#"
mailboxes = []

[telegram]
bot_token = "42:TEST"
"#;
        let config: Config = toml::from_str(source).unwrap();
        assert!(config.validate().is_err());

        // дублирующееся имя ящика
        let source = r#"
[telegram]
bot_token = "42:TEST"

[[mailboxes]]
name = "dup"
host = "imap.mail.ru"
username = "user@mail.ru"
password = "secret"

[[mailboxes]]
name = "dup"
host = "imap.example.com"
username = "other@mail.ru"
password = "secret"
"#;
        let config: Config = toml::from_str(source).unwrap();
        assert!(config.validate().is_err());
    }

    /// Собрать валидный конфиг с переданным [settings]-блоком.
    fn config_with_settings(settings_block: &str) -> Config {
        let source = format!(
            r#"
[telegram]
bot_token = "42:TEST"

[[mailboxes]]
name = "test"
host = "imap.mail.ru"
username = "user@mail.ru"
password = "secret"

{settings_block}
"#
        );
        toml::from_str(&source).unwrap()
    }

    #[test]
    fn validation_rejects_bad_settings() {
        // превью больше лимита Telegram
        let config = config_with_settings("[settings]\npreview_chars = 5000\n");
        assert!(config.validate().is_err());

        // нулевая задержка переподключения — шторм переподключений
        let config = config_with_settings("[settings]\nreconnect_delay_secs = 0\n");
        assert!(config.validate().is_err());

        // пустой файл логов
        let config = config_with_settings("[settings]\nlog_file = \"\"\n");
        assert!(config.validate().is_err());

        // гранично допустимые значения проходят
        let config = config_with_settings(
            "[settings]\npreview_chars = 3500\nreconnect_delay_secs = 1\nlog_file = \"x.log\"\n",
        );
        assert!(config.validate().is_ok());
    }

    #[test]
    fn toml_error_does_not_echo_source_lines() {
        // синтаксическая ошибка рядом со строкой password: снаппет с
        // содержимым строки не должен попасть в сообщение об ошибке
        let source = "bot_token = \"42:TEST\"\npassword = \"super-secret\"\n[[broken\n";
        let err = toml::from_str::<Config>(source).unwrap_err();
        let sanitized = sanitize_toml_error(&err);
        assert!(!sanitized.contains("super-secret"), "секрет утёк в ошибку: {sanitized}");
        assert!(sanitized.contains("line"), "позиция должна сохраняться: {sanitized}");
    }
}