//! Загрузка и проверка конфигурации демона из config.toml.

use std::{
    collections::HashSet,
    path::{Component, Path},
};

use anyhow::{Result, anyhow, bail};
use serde::Deserialize;

/// Максимально допустимая длина превью: итоговый текст уведомления
/// ограничен лимитом Telegram (4096 символов), см. main.rs.
pub const MAX_PREVIEW_CHARS: usize = 3500;

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Telegram-бот: прямая доставка уведомлений в чат (standalone-режим —
    /// единственный режим работы демона).
    #[serde(default)]
    pub telegram: Option<TelegramConfig>,
    pub mailboxes: Vec<MailboxConfig>,
    #[serde(default)]
    pub filter: FilterConfig,
    #[serde(default)]
    pub settings: Settings,
}

/// Debug без секретов: токен бота и пароли маскируются.
impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("telegram", &self.telegram)
            .field("mailboxes", &self.mailboxes)
            .field("filter", &self.filter)
            .field("settings", &self.settings)
            .finish()
    }
}

/// Секрет из конфига (пароль приложения, токен бота). Значение не
/// раскрывается через `{:?}` — Debug маскирует, чтобы случайная печать
/// структуры в лог не утекла секретом (H4). Deref до `str` позволяет
/// передавать секрет в API без явного вызова.
#[derive(Clone, Deserialize)]
pub struct Secret(String);

impl Secret {
    /// Значение секрета как `&str`.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::ops::Deref for Secret {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for Secret {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("***")
    }
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TelegramConfig {
    /// Токен бота, выданный @BotFather.
    pub bot_token: Secret,
    /// Чат для уведомлений.
    ///
    /// Может отсутствовать или быть пустым — тогда chat_id определяется
    /// автоматически через getUpdates (чат последнего входящего сообщения).
    /// Может быть задан целым числом или строкой.
    #[serde(default, deserialize_with = "deserialize_chat_id")]
    pub chat_id: Option<i64>,
}

/// Debug без секрета: токен бота маскируется.
impl std::fmt::Debug for TelegramConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TelegramConfig")
            .field("bot_token", &"***")
            .field("chat_id", &self.chat_id)
            .finish()
    }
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

/// Пресет IMAP-провайдера: дефолтный хост подключения.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    MailRu,
    Gmail,
    Yandex,
    Outlook,
    /// Любой сервер: хост задаётся явно.
    Custom,
}

impl Provider {
    /// Разобрать имя провайдера из конфига (без учёта регистра).
    pub fn parse(name: &str) -> Option<Provider> {
        match name.trim().to_lowercase().as_str() {
            "mail.ru" | "mailru" | "mail" => Some(Provider::MailRu),
            "gmail" | "google" => Some(Provider::Gmail),
            "yandex" => Some(Provider::Yandex),
            "outlook" | "office365" | "hotmail" => Some(Provider::Outlook),
            "custom" | "" => Some(Provider::Custom),
            _ => None,
        }
    }

    /// Дефолтный хост пресета (None — для Custom).
    pub fn default_host(self) -> Option<&'static str> {
        match self {
            Provider::MailRu => Some("imap.mail.ru"),
            Provider::Gmail => Some("imap.gmail.com"),
            Provider::Yandex => Some("imap.yandex.ru"),
            Provider::Outlook => Some("outlook.office365.com"),
            Provider::Custom => None,
        }
    }

    /// Список имён для сообщений об ошибках.
    pub const NAMES: &'static str = "mail.ru, gmail, yandex, outlook, custom";
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MailboxConfig {
    /// Произвольное имя ящика (используется в логах и уведомлениях).
    pub name: String,
    /// Пресет провайдера (mail.ru, gmail, yandex, outlook, custom):
    /// даёт дефолтный хост. Может отсутствовать.
    #[serde(default)]
    pub provider: Option<String>,
    /// Хост сервера. Если не задан — берётся из пресета провайдера.
    #[serde(default)]
    pub host: Option<String>,
    /// Порт (по умолчанию 993 — IMAP поверх SSL).
    #[serde(default)]
    pub port: Option<u16>,
    /// Полный email-адрес (логин).
    pub username: String,
    /// «Пароль приложения» почтового провайдера (НЕ основной пароль).
    pub password: Secret,
    /// Папки для наблюдения: строка («INBOX») или массив строк.
    /// По умолчанию — только INBOX. Дубликаты отбрасываются.
    #[serde(default = "default_folders", deserialize_with = "deserialize_folders")]
    pub folder: Vec<String>,
}

/// Debug без секрета: пароль приложения маскируется.
impl std::fmt::Debug for MailboxConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MailboxConfig")
            .field("name", &self.name)
            .field("provider", &self.provider)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field("password", &"***")
            .field("folder", &self.folder)
            .finish()
    }
}

/// Значение поля folder по умолчанию: только INBOX.
fn default_folders() -> Vec<String> {
    vec!["INBOX".to_string()]
}

/// Поле folder принимает и строку, и массив строк (обратная совместимость
/// со старыми конфигами); записи обрезаются, пустые отбрасываются,
/// дубликаты удаляются.
fn deserialize_folders<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = toml::Value::deserialize(deserializer)?;
    let entries = match value {
        toml::Value::String(text) => vec![text],
        toml::Value::Array(items) => items
            .into_iter()
            .map(|item| match item {
                toml::Value::String(text) => Ok(text),
                other => Err(serde::de::Error::custom(format!(
                    "folder: элемент массива должен быть строкой, получен: {other:?}"
                ))),
            })
            .collect::<Result<Vec<String>, _>>()?,
        other => {
            return Err(serde::de::Error::custom(format!(
                "folder должен быть строкой или массивом строк, получен: {other:?}"
            )));
        }
    };
    let mut folders: Vec<String> = Vec::new();
    for entry in entries {
        let trimmed = entry.trim();
        if trimmed.is_empty() {
            return Err(serde::de::Error::custom(
                "folder содержит пустую запись",
            ));
        }
        if !folders.iter().any(|existing| existing == trimmed) {
            folders.push(trimmed.to_string());
        }
    }
    if folders.is_empty() {
        return Err(serde::de::Error::custom(
            "folder не может быть пустым массивом",
        ));
    }
    Ok(folders)
}

/// Ящик с разрешёнными хостом и портом (готов к подключению).
/// Один экземпляр — одна папка (при нескольких папках resolve()
/// возвращает по экземпляру на каждую).
#[derive(Clone)]
pub struct ResolvedMailbox {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: Secret,
    pub folder: String,
    /// Пресет провайдера (Custom, если не задан) — для предупреждений.
    pub provider: Provider,
}

/// Debug без секрета: пароль маскируется (S1), логин — тоже (адрес
/// владельца — PII; в логах он и так печатается явно, но не через {:?}).
impl std::fmt::Debug for ResolvedMailbox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResolvedMailbox")
            .field("name", &self.name)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &"***")
            .field("password", &self.password)
            .field("folder", &self.folder)
            .field("provider", &self.provider)
            .finish()
    }
}

impl MailboxConfig {
    /// Разрешить хост/порт и раскрутить список папок: явные значения имеют
    /// приоритет над пресетом провайдера; при custom без host — ошибка.
    /// Возвращает по экземпляру [`ResolvedMailbox`] на каждую папку.
    pub fn resolve(&self) -> Result<Vec<ResolvedMailbox>> {
        let provider = match self.provider.as_deref() {
            Some(name) => Provider::parse(name).ok_or_else(|| {
                anyhow!(
                    "неизвестный провайдер \"{}\" в ящике \"{}\" (ожидалось: {})",
                    name,
                    self.name,
                    Provider::NAMES
                )
            })?,
            None => Provider::Custom,
        };
        let host = self
            .host
            .as_deref()
            .map(str::trim)
            .filter(|host| !host.is_empty())
            .map(str::to_string)
            .or_else(|| provider.default_host().map(str::to_string))
            .ok_or_else(|| {
                anyhow!(
                    "ящик \"{}\": не задан host — укажите host или пресет провайдера ({})",
                    self.name,
                    Provider::NAMES
                )
            })?;
        let port = self.port.unwrap_or_else(default_port);
        Ok(self
            .folder
            .iter()
            .map(|folder| ResolvedMailbox {
                name: self.name.clone(),
                host: host.clone(),
                port,
                username: self.username.clone(),
                password: self.password.clone(),
                folder: folder.clone(),
                provider,
            })
            .collect())
    }
}

fn default_port() -> u16 {
    993
}

/// Режим фильтра отправителей (filter.mode).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FilterMode {
    /// Уведомлять только о отправителях из списка filter.senders.
    #[default]
    Whitelist,
    /// Уведомлять обо всех, КРОМЕ отправителей из списка filter.senders.
    Blacklist,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilterConfig {
    /// Режим фильтра: "whitelist" (по умолчанию) или "blacklist".
    #[serde(default)]
    pub mode: FilterMode,
    /// Список адресов:
    /// записи с «@» сопоставляются точно с адресом From,
    /// остальные — как подстрока заголовка From.
    /// В режиме blacklist — адреса, о которых НЕ уведомлять.
    /// Подстрочные правила действуют в обоих режимах (см. filter.rs).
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
    /// Файл логов. Относительный путь резолвится в рантайме: на unix — от
    /// per-user каталога состояния (Linux — XDG: $XDG_STATE_HOME/mailnotify,
    /// фолбэк $HOME/.local/state/mailnotify; macOS — нативный
    /// ~/Library/Application Support/mailnotify), на Windows — от каталога
    /// запуска.
    pub log_file: String,
    /// Файл состояния (прогресс чтения last_uid/uidvalidity по ящикам);
    /// относительный путь — как у log_file (unix — per-user каталог
    /// состояния, Windows — каталог запуска). Пишется демоном, не должен
    /// попадать в git.
    pub state_file: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            preview_chars: 300,
            reconnect_delay_secs: 60,
            log_file: "mailnotify.log".to_string(),
            state_file: "mailnotify-state.json".to_string(),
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
    /// и значений вне допустимых диапазонов. Блок [telegram] с bot_token
    /// обязателен: демон работает со своим ботом (standalone).
    pub fn validate(&self) -> Result<()> {
        // Режим доставки: standalone — нужен [telegram] с токеном бота.
        match &self.telegram {
            Some(telegram) => {
                if telegram.bot_token.trim().is_empty() {
                    bail!("telegram.bot_token пуст: укажите токен бота от @BotFather");
                }
            }
            None => {
                bail!(
                    "не задан [telegram]: укажите bot_token вашего бота \
                     (создайте бота через @BotFather, см. README)"
                );
            }
        }
        // chat_id личного чата положителен; отрицательный/нулевой — ошибка
        // конфига (иначе каждая отправка будет падать с 400 от Telegram).
        if let Some(id) = self.telegram.as_ref().and_then(|tg| tg.chat_id) {
            if id <= 0 {
                bail!(
                    "telegram.chat_id = {id}: id личного чата положительный — \
                     укажите chat_id из getUpdates (см. README, «Траблшутинг»)"
                );
            }
        }
        if self.mailboxes.is_empty() {
            bail!("не задано ни одного ящика: добавьте блок [[mailboxes]]");
        }
        let mut names = HashSet::new();
        let mut keys = HashSet::new();
        for mailbox in &self.mailboxes {
            for (field, value) in [
                ("name", mailbox.name.as_str()),
                ("username", mailbox.username.as_str()),
                ("password", mailbox.password.expose()),
            ] {
                if value.trim().is_empty() {
                    bail!("пустое поле \"{field}\" в ящиках");
                }
            }
            // Порт 0 невалиден: онбординг отклоняет его в validate_step,
            // но рукописный конфиг проверяется только здесь (F3).
            if mailbox.port == Some(0) {
                bail!("ящик \"{}\": port не может быть 0", mailbox.name);
            }
            if !names.insert(mailbox.name.as_str()) {
                bail!("дублирующееся имя ящика \"{}\"", mailbox.name);
            }
            // Разрешение хоста/порта: ловит неизвестный провайдер и
            // отсутствующий host (пресет custom без явного хоста).
            for resolved in mailbox.resolve()? {
                let key = format!(
                    "{}:{}:{}",
                    resolved.host, resolved.username, resolved.folder
                )
                .to_lowercase();
                if !keys.insert(key) {
                    bail!(
                        "дублирующийся ящик {}:{} (папка \"{}\")",
                        resolved.host,
                        resolved.username,
                        resolved.folder
                    );
                }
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
        if self.settings.state_file.trim().is_empty() {
            bail!("settings.state_file пуст: укажите путь к файлу состояния");
        }
        // S8: компонента «..» может вывести лог/state за per-user каталог
        // (unix-ветка resolve_data_path резолвит относительный путь от
        // каталога состояния) — отклоняем в относительных и абсолютных путях.
        for (field, value) in [
            ("settings.log_file", self.settings.log_file.trim()),
            ("settings.state_file", self.settings.state_file.trim()),
        ] {
            if Path::new(value)
                .components()
                .any(|component| component == Component::ParentDir)
            {
                bail!("{field} не должен содержать компоненту «..»");
            }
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
pub(crate) fn sanitize_toml_error(err: &toml::de::Error) -> String {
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
        assert!(!config.telegram.expect("[telegram] обязателен").bot_token.trim().is_empty());
        assert!(!config.mailboxes.is_empty());
        let mailbox = &config.mailboxes[0];
        let resolved = mailbox.resolve().unwrap();
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].host, "imap.mail.ru");
        assert_eq!(resolved[0].port, 993);
        assert_eq!(resolved[0].folder, "INBOX");
        assert!(!config.filter.senders.is_empty());
        assert_eq!(config.settings.preview_chars, 300);
        assert_eq!(config.settings.reconnect_delay_secs, 60);
        assert_eq!(config.settings.log_file, "mailnotify.log");
        assert_eq!(config.settings.state_file, "mailnotify-state.json");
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
        assert_eq!(config.telegram.as_ref().unwrap().chat_id, None);
        let resolved = config.mailboxes[0].resolve().unwrap();
        assert_eq!(resolved[0].port, 993);
        assert_eq!(resolved[0].folder, "INBOX");
        assert!(config.filter.senders.is_empty());
        assert_eq!(config.filter.mode, FilterMode::Whitelist);
        assert_eq!(config.settings.preview_chars, 300);
        assert_eq!(config.settings.reconnect_delay_secs, 60);
        assert_eq!(config.settings.log_file, "mailnotify.log");
        assert_eq!(config.settings.state_file, "mailnotify-state.json");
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
            assert_eq!(
                config.telegram.as_ref().unwrap().chat_id,
                expected,
                "строка: {line}"
            );
        }
        // поле полностью отсутствует
        let source = base.replace("{chat_line}", "");
        let config: Config = toml::from_str(&source).unwrap();
        assert_eq!(config.telegram.as_ref().unwrap().chat_id, None);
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
    fn chat_id_rejects_non_positive() {
        // id личного чата положителен: 0 и отрицательные значения — ошибка
        // валидации (иначе каждая отправка падала бы с 400 от Telegram).
        for line in ["chat_id = 0", "chat_id = -5", "chat_id = \"-5\""] {
            let source = format!(
                r#"
[telegram]
bot_token = "42:TEST"
{line}

[[mailboxes]]
name = "test"
host = "imap.mail.ru"
username = "user@mail.ru"
password = "secret"
"#
            );
            let config: Config = toml::from_str(&source).unwrap();
            assert!(config.validate().is_err(), "строка: {line}");
        }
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

    /// Собрать конфиг с одним ящиком из переданного блока [[mailboxes]]-полей.
    fn config_with_mailbox(mailbox_block: &str) -> Config {
        let source = format!(
            r#"
[telegram]
bot_token = "42:TEST"

{mailbox_block}
"#
        );
        toml::from_str(&source).unwrap()
    }

    #[test]
    fn provider_presets_supply_default_host() {
        let cases = [
            ("mail.ru", "imap.mail.ru"),
            ("gmail", "imap.gmail.com"),
            ("yandex", "imap.yandex.ru"),
            ("outlook", "outlook.office365.com"),
        ];
        for (provider, host) in cases {
            let config = config_with_mailbox(&format!(
                "[[mailboxes]]\nname = \"t\"\nprovider = \"{provider}\"\nusername = \"u@example.com\"\npassword = \"secret\"\n"
            ));
            config.validate().unwrap();
            let resolved = config.mailboxes[0].resolve().unwrap();
            assert_eq!(resolved[0].host, host, "провайдер {provider}");
            assert_eq!(resolved[0].port, 993);
        }
    }

    #[test]
    fn explicit_host_overrides_provider_and_custom_needs_host() {
        // явный host важнее пресета
        let config = config_with_mailbox(
            "[[mailboxes]]\nname = \"t\"\nprovider = \"gmail\"\nhost = \"imap.example.org\"\nport = 1993\nusername = \"u@example.com\"\npassword = \"secret\"\n",
        );
        let resolved = config.mailboxes[0].resolve().unwrap();
        assert_eq!(resolved[0].host, "imap.example.org");
        assert_eq!(resolved[0].port, 1993);

        // custom без host — ошибка
        let config = config_with_mailbox(
            "[[mailboxes]]\nname = \"t\"\nprovider = \"custom\"\nusername = \"u@example.com\"\npassword = \"secret\"\n",
        );
        assert!(config.validate().is_err());
        assert!(config.mailboxes[0].resolve().is_err());

        // неизвестный провайдер — ошибка
        let config = config_with_mailbox(
            "[[mailboxes]]\nname = \"t\"\nprovider = \"fogmail\"\nusername = \"u@example.com\"\npassword = \"secret\"\n",
        );
        assert!(config.validate().is_err());
    }

    #[test]
    fn folder_accepts_string_and_array_with_dedup() {
        // строка (обратная совместимость)
        let config = config_with_mailbox(
            "[[mailboxes]]\nname = \"t\"\nprovider = \"mail.ru\"\nusername = \"u@mail.ru\"\npassword = \"secret\"\nfolder = \"Social\"\n",
        );
        let resolved = config.mailboxes[0].resolve().unwrap();
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].folder, "Social");

        // массив + дубликаты + пробелы
        let config = config_with_mailbox(
            "[[mailboxes]]\nname = \"t\"\nprovider = \"mail.ru\"\nusername = \"u@mail.ru\"\npassword = \"secret\"\nfolder = [\"INBOX\", \" Social \", \"INBOX\", \"Newsletters\"]\n",
        );
        let resolved = config.mailboxes[0].resolve().unwrap();
        let folders: Vec<&str> = resolved.iter().map(|m| m.folder.as_str()).collect();
        assert_eq!(folders, ["INBOX", "Social", "Newsletters"]);

        // пустой массив — ошибка разбора
        let source = "[telegram]\nbot_token = \"42:TEST\"\n[[mailboxes]]\nname = \"t\"\nprovider = \"mail.ru\"\nusername = \"u@mail.ru\"\npassword = \"secret\"\nfolder = []\n";
        assert!(toml::from_str::<Config>(source).is_err());
    }

    #[test]
    fn filter_mode_parses_and_defaults_to_whitelist() {
        let config = config_with_mailbox(
            "[[mailboxes]]\nname = \"t\"\nprovider = \"mail.ru\"\nusername = \"u@mail.ru\"\npassword = \"secret\"\n[filter]\nmode = \"blacklist\"\nsenders = [\"spam@example.com\"]\n",
        );
        config.validate().unwrap();
        assert_eq!(config.filter.mode, FilterMode::Blacklist);

        // по умолчанию whitelist
        let config = config_with_mailbox(
            "[[mailboxes]]\nname = \"t\"\nprovider = \"mail.ru\"\nusername = \"u@mail.ru\"\npassword = \"secret\"\n",
        );
        assert_eq!(config.filter.mode, FilterMode::Whitelist);

        // некорректное значение — ошибка разбора
        let source = "[telegram]\nbot_token = \"42:TEST\"\n[[mailboxes]]\nname = \"t\"\nprovider = \"mail.ru\"\nusername = \"u@mail.ru\"\npassword = \"secret\"\n[filter]\nmode = \"graylist\"\n";
        assert!(toml::from_str::<Config>(source).is_err());
    }

    #[test]
    fn debug_masks_secrets() {
        let config = config_with_mailbox(
            "[[mailboxes]]\nname = \"t\"\nprovider = \"mail.ru\"\nusername = \"u@mail.ru\"\npassword = \"super-secret\"\n",
        );
        let debug = format!("{config:?}");
        assert!(!debug.contains("super-secret"), "пароль утёк в Debug: {debug}");
        assert!(!debug.contains("42:TEST"), "токен утёк в Debug: {debug}");
        assert!(debug.contains("***"));
    }

    #[test]
    fn validate_requires_telegram_block() {
        // без [telegram] → ошибка (standalone: бот обязателен)
        let source = r#"
[[mailboxes]]
name = "test"
provider = "mail.ru"
username = "u@mail.ru"
password = "secret"
"#;
        let config: Config = toml::from_str(source).unwrap();
        assert!(config.validate().is_err());

        // [telegram] без bot_token → ошибка разбора (поле обязательное)
        let source = r#"
[telegram]
chat_id = 42

[[mailboxes]]
name = "test"
provider = "mail.ru"
username = "u@mail.ru"
password = "secret"
"#;
        assert!(toml::from_str::<Config>(source).is_err());
    }

    #[test]
    fn provider_parse_aliases_and_default_hosts() {
        assert_eq!(Provider::parse("mail.ru"), Some(Provider::MailRu));
        assert_eq!(Provider::parse("Mail.RU"), Some(Provider::MailRu)); // регистр
        assert_eq!(Provider::parse(" mailru "), Some(Provider::MailRu)); // trim + алиас
        assert_eq!(Provider::parse("mail"), Some(Provider::MailRu));
        assert_eq!(Provider::parse("gmail"), Some(Provider::Gmail));
        assert_eq!(Provider::parse("google"), Some(Provider::Gmail));
        assert_eq!(Provider::parse("yandex"), Some(Provider::Yandex));
        assert_eq!(Provider::parse("outlook"), Some(Provider::Outlook));
        assert_eq!(Provider::parse("office365"), Some(Provider::Outlook));
        assert_eq!(Provider::parse("hotmail"), Some(Provider::Outlook));
        assert_eq!(Provider::parse("custom"), Some(Provider::Custom));
        assert_eq!(Provider::parse(""), Some(Provider::Custom));
        assert_eq!(Provider::parse("yahoo"), None);
        // Дефолтные хосты пресетов.
        assert_eq!(Provider::MailRu.default_host(), Some("imap.mail.ru"));
        assert_eq!(Provider::Gmail.default_host(), Some("imap.gmail.com"));
        assert_eq!(Provider::Yandex.default_host(), Some("imap.yandex.ru"));
        assert_eq!(Provider::Outlook.default_host(), Some("outlook.office365.com"));
        assert_eq!(Provider::Custom.default_host(), None);
    }

    #[test]
    fn old_config_format_without_provider_and_string_folder() {
        // Старый формат конфига (обратная совместимость #[serde(default)]):
        // без provider, host задан явно, folder — строка, секции [filter] нет.
        let source = r#"
[telegram]
bot_token = "42:TEST"

[[mailboxes]]
name = "old"
host = "imap.old.example"
port = 1993
username = "user@old.example"
password = "secret"
folder = "Archive"
"#;
        let config: Config = toml::from_str(source).unwrap();
        config.validate().unwrap();
        let resolved = config.mailboxes[0].resolve().unwrap();
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].host, "imap.old.example");
        assert_eq!(resolved[0].port, 1993);
        assert_eq!(resolved[0].folder, "Archive");
        // Провайдер не задан → Custom.
        assert_eq!(resolved[0].provider, Provider::Custom);
        // filter — дефолтный whitelist с пустым списком.
        assert_eq!(config.filter.mode, FilterMode::Whitelist);
        assert!(config.filter.senders.is_empty());
    }
}