//! TUI-онбординг: мастер-опросник для настройки демона (standalone-режим).
//!
//! Каждый пользователь заводит своего бота через @BotFather (бесплатно,
//! хостить ничего не нужно) и получает токен. Мастер: язык → режим фильтра →
//! токен бота → почта (провайдер/свой сервер + логин) → пароль приложения →
//! адреса → подтверждение. Конфиг сохраняется (бэкап + атомарная запись),
//! затем демон запускается с этим конфигом.
//!
//! Каждый шаг объясняется на выбранном языке (RU/EN); переход — по Enter.

use std::{
    io::{stdout, IsTerminal, Write},
    path::Path,
    time::Duration,
};

use anyhow::{Result, bail};
use crossterm::{
    execute,
    event::{self, Event, KeyCode, KeyEventKind, KeyModifiers},
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{
    DefaultTerminal, Frame,
    backend::CrosstermBackend,
    layout::{Constraint, Direction, Layout},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph, Wrap},
};

use crate::config::FilterMode;

/// Пресеты почтовых провайдеров (порядок = порядок выбора в мастере).
const PROVIDERS: [&str; 5] = ["mail.ru", "gmail", "yandex", "outlook", "custom"];

/// Язык интерфейса мастера.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lang {
    Ru,
    En,
}

/// Шаг мастера.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Lang,
    FilterMode,
    BotToken,
    Provider,
    CustomHost,
    CustomPort,
    Login,
    Password,
    Addresses,
    Confirm,
    Done,
}

/// Результат мастера: собранные ответы для записи конфига.
struct Answers {
    filter_mode: FilterMode,
    bot_token: String,
    provider: String,
    host: String,
    port: u16,
    login: String,
    password: String,
    addresses: Vec<String>,
}

/// Состояние мастера.
struct Wizard {
    lang: Lang,
    step: Step,
    // выбор (индексы)
    lang_idx: usize,
    mode_idx: usize,
    provider_idx: usize,
    // текстовые поля
    bot_token: String,
    host: String,
    port: String,
    login: String,
    password: String,
    addresses: String,
    // подтверждённые ответы
    filter_mode: FilterMode,
    provider: String,
    // UI
    error: Option<String>,
    cancelled: bool,
}

impl Wizard {
    fn new() -> Wizard {
        Wizard {
            lang: Lang::Ru,
            step: Step::Lang,
            lang_idx: 0,
            mode_idx: 0,
            provider_idx: 0,
            bot_token: String::new(),
            host: String::new(),
            port: String::new(),
            login: String::new(),
            password: String::new(),
            addresses: String::new(),
            filter_mode: FilterMode::Whitelist,
            provider: String::new(),
            error: None,
            cancelled: false,
        }
    }

    /// Следующий шаг с учётом выбранного провайдера (custom → host/port).
    fn next_step(&self) -> Step {
        match self.step {
            Step::Lang => Step::FilterMode,
            Step::FilterMode => Step::BotToken,
            Step::BotToken => Step::Provider,
            Step::Provider => {
                if self.provider == "custom" {
                    Step::CustomHost
                } else {
                    Step::Login
                }
            }
            Step::CustomHost => Step::CustomPort,
            Step::CustomPort => Step::Login,
            Step::Login => Step::Password,
            Step::Password => Step::Addresses,
            Step::Addresses => Step::Confirm,
            Step::Confirm => Step::Done,
            Step::Done => Step::Done,
        }
    }

    /// Активное текстовое поле текущего шага (для ввода).
    fn active_input(&mut self) -> Option<&mut String> {
        match self.step {
            Step::BotToken => Some(&mut self.bot_token),
            Step::CustomHost => Some(&mut self.host),
            Step::CustomPort => Some(&mut self.port),
            Step::Login => Some(&mut self.login),
            Step::Password => Some(&mut self.password),
            Step::Addresses => Some(&mut self.addresses),
            _ => None,
        }
    }

    /// Обработать нажатие клавиши (меняет состояние мастера: шаг/отмена/ошибка).
    fn handle_key(&mut self, code: KeyCode, modifiers: KeyModifiers) {
        // Глобальная отмена: Ctrl+C или Esc (на шаге языка Esc не срабатывает).
        if modifiers.contains(KeyModifiers::CONTROL) && code == KeyCode::Char('c') {
            self.cancelled = true;
            return;
        }
        if code == KeyCode::Esc && self.step != Step::Lang {
            self.cancelled = true;
            return;
        }
        self.error = None;
        match self.step {
            Step::Lang => self.handle_choice_key(code, |w, idx| w.lang_idx = idx, 2),
            Step::FilterMode => self.handle_choice_key(code, |w, idx| w.mode_idx = idx, 2),
            Step::Provider => {
                self.handle_choice_key(code, |w, idx| w.provider_idx = idx, PROVIDERS.len())
            }
            Step::Confirm => {
                if code == KeyCode::Enter {
                    self.step = Step::Done;
                }
            }
            Step::BotToken
            | Step::CustomHost
            | Step::CustomPort
            | Step::Login
            | Step::Password
            | Step::Addresses => self.handle_text_key(code),
            Step::Done => {}
        }
    }

    /// Клавиши шага-выбора: стрелки/Tab — переключение, Enter — подтверждение.
    fn handle_choice_key(
        &mut self,
        code: KeyCode,
        set_idx: impl Fn(&mut Wizard, usize),
        count: usize,
    ) {
        match code {
            KeyCode::Left | KeyCode::Up => {
                let next = (self.choice_idx() + count - 1) % count;
                set_idx(self, next);
            }
            KeyCode::Right | KeyCode::Down | KeyCode::Tab => {
                let next = (self.choice_idx() + 1) % count;
                set_idx(self, next);
            }
            KeyCode::Enter => {
                self.commit_choice();
                self.step = self.next_step();
            }
            _ => {}
        }
    }

    fn choice_idx(&self) -> usize {
        match self.step {
            Step::Lang => self.lang_idx,
            Step::FilterMode => self.mode_idx,
            Step::Provider => self.provider_idx,
            _ => 0,
        }
    }

    /// Зафиксировать выбор на шаге-выборе (до перехода дальше).
    fn commit_choice(&mut self) {
        match self.step {
            Step::Lang => {
                self.lang = if self.lang_idx == 1 { Lang::En } else { Lang::Ru };
            }
            Step::FilterMode => {
                self.filter_mode = if self.mode_idx == 1 {
                    FilterMode::Blacklist
                } else {
                    FilterMode::Whitelist
                };
            }
            Step::Provider => {
                self.provider = PROVIDERS[self.provider_idx].to_string();
            }
            _ => {}
        }
    }

    /// Клавиши текстового шага: ввод, Backspace, Enter (валидация+переход).
    fn handle_text_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Backspace => {
                if let Some(input) = self.active_input() {
                    input.pop();
                }
            }
            KeyCode::Enter => {
                if let Some(err) = self.validate_step() {
                    self.error = Some(err);
                    return;
                }
                self.step = self.next_step();
            }
            KeyCode::Char(c) => {
                // Ограничение по типу поля: порт — только цифры.
                let allowed = match self.step {
                    Step::CustomPort => c.is_ascii_digit(),
                    _ => !c.is_control(),
                };
                if allowed {
                    if let Some(input) = self.active_input() {
                        input.push(c);
                    }
                }
            }
            _ => {}
        }
    }

    /// Валидация текущего текстового шага; Some(текст) — ошибка.
    fn validate_step(&self) -> Option<String> {
        let ru = self.lang == Lang::Ru;
        match self.step {
            Step::BotToken => {
                if self.bot_token.trim().is_empty() {
                    return Some(t(
                        ru,
                        "Токен бота не может быть пустым \
                         (его выдаёт @BotFather после /newbot)",
                        "Bot token cannot be empty \
                         (it is issued by @BotFather after /newbot)",
                    ));
                }
                None
            }
            Step::CustomHost => {
                if self.host.trim().is_empty() {
                    return Some(t(ru, "Хост не может быть пустым", "Host cannot be empty"));
                }
                None
            }
            Step::CustomPort => {
                let port = self.port.trim();
                if port.is_empty() {
                    return None; // пусто → дефолтный 993
                }
                match port.parse::<u16>() {
                    // 0 — не валидный порт (R5): в конфиг такой не пишем.
                    Ok(0) => Some(t(ru, "Порт не может быть 0", "Port cannot be 0")),
                    Ok(_) => None,
                    Err(_) => Some(t(ru, "Порт — число", "Port must be a number")),
                }
            }
            Step::Login => {
                if self.login.trim().is_empty() {
                    return Some(t(
                        ru,
                        "Адрес почты (логин) не может быть пустым",
                        "Email address (login) cannot be empty",
                    ));
                }
                None
            }
            Step::Password => {
                if self.password.is_empty() {
                    return Some(t(
                        ru,
                        "Пароль приложения не может быть пустым",
                        "App password cannot be empty",
                    ));
                }
                None
            }
            Step::Addresses => None, // адреса могут быть пусты
            _ => None,
        }
    }

    /// Собрать ответы для записи конфига.
    fn answers(&self) -> Answers {
        let port = if self.port.trim().is_empty() {
            993
        } else {
            // 0 невалиден (validate_step отклоняет), но answers() может
            // вызываться и без валидации — страхуемся дефолтом (R5).
            self.port
                .trim()
                .parse()
                .ok()
                .filter(|port| *port != 0)
                .unwrap_or(993)
        };
        let addresses = self
            .addresses
            .split([',', ' ', '\n'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        Answers {
            filter_mode: self.filter_mode,
            bot_token: self.bot_token.trim().to_string(),
            provider: self.provider.clone(),
            host: self.host.trim().to_string(),
            port,
            login: self.login.trim().to_string(),
            password: self.password.clone(),
            addresses,
        }
    }
}

/// Короткая функция локализации: выбрать RU или EN вариант.
fn t(ru: bool, ru_text: &str, en_text: &str) -> String {
    if ru {
        ru_text.to_string()
    } else {
        en_text.to_string()
    }
}

/// Запустить мастер-опросник; при успехе записать конфиг в `config_path`.
///
/// Возвращает Ok(()) если пользователь завершил мастер и конфиг записан;
/// Err — если мастер отменён или запись не удалась.
pub fn run(config_path: &Path) -> Result<()> {
    // Мастер интерактивный (TUI): нужен терминал. Под systemd/nohup/ssh без
    // TTY enable_raw_mode упал бы с непонятной ошибкой, а юнит с
    // Restart=on-failure ушёл бы в crash-loop — проверяем заранее и даём
    // понятную ошибку (item 1 ревью 0.2.0).
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        bail!(
            "нет TTY (терминала): мастер настройки интерактивный — запустите \
             `mailnotify onboard` в терминале"
        );
    }
    enable_raw_mode()?;
    let mut stdout = stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = ratatui::Terminal::new(backend)?;

    let result = event_loop(&mut terminal);

    // Восстановление терминала — на всех путях (в т.ч. при ошибке): оба
    // режима снимаем НЕЗАВИСИМО друг от друга (R10) — иначе при ошибке
    // disable_raw_mode терминал залипал бы в alternate screen. Ошибки
    // суммируем и печатаем после записи конфига.
    let mut restore_errors: Vec<String> = Vec::new();
    if let Err(err) = disable_raw_mode() {
        restore_errors.push(format!("не удалось выключить raw-режим: {err}"));
    }
    if let Err(err) = execute!(terminal.backend_mut(), LeaveAlternateScreen) {
        restore_errors.push(format!("не удалось выйти из alternate screen: {err}"));
    }
    if let Err(err) = terminal.show_cursor() {
        restore_errors.push(format!("не удалось показать курсор: {err}"));
    }

    let answers = result?;
    write_config(config_path, &answers)?;
    if !restore_errors.is_empty() {
        eprintln!("предупреждение: {}", restore_errors.join("; "));
    }
    Ok(())
}

/// Основной цикл опроса клавиш до завершения/отмены мастера.
fn event_loop(terminal: &mut DefaultTerminal) -> Result<Answers> {
    let mut wizard = Wizard::new();
    loop {
        terminal.draw(|frame| draw(frame, &wizard))?;
        if wizard.cancelled {
            bail!("онбординг отменён пользователем");
        }
        if wizard.step == Step::Done {
            return Ok(wizard.answers());
        }
        if !event::poll(Duration::from_millis(200))? {
            continue;
        }
        if let Event::Key(key) = event::read()? {
            // На Windows crossterm может слать и Release/Repeat — берём Press/Repeat.
            if key.kind == KeyEventKind::Press || key.kind == KeyEventKind::Repeat {
                wizard.handle_key(key.code, key.modifiers);
            }
        }
    }
}

/// Отрисовка текущего шага мастера.
fn draw(frame: &mut Frame, wizard: &Wizard) {
    let area = frame.area();
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // заголовок
            Constraint::Min(0),    // тело
            Constraint::Length(3), // подсказка/ошибка
        ])
        .split(area);

    // Заголовок.
    let ru = wizard.lang == Lang::Ru;
    let title = t(
        ru,
        " mailnotify — настройка демона ",
        " mailnotify — daemon setup ",
    );
    frame.render_widget(
        Paragraph::new(title)
            .style(Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD))
            .block(Block::default().borders(Borders::BOTTOM)),
        chunks[0],
    );

    // Тело: объяснение + ввод/выбор.
    let body = Block::default().borders(Borders::ALL).title(step_title(wizard));
    frame.render_widget(body, chunks[1]);
    let inner = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(3), Constraint::Min(0)])
        .split(chunks[1]);
    // Объяснение шага.
    frame.render_widget(
        Paragraph::new(step_description(wizard))
            .wrap(Wrap { trim: false })
            .style(Style::default().fg(Color::Gray)),
        inner[0],
    );
    // Ввод/выбор.
    match wizard.step {
        Step::Lang | Step::FilterMode | Step::Provider => {
            render_choices(frame, inner[1], wizard);
        }
        Step::Confirm => {
            render_confirm(frame, inner[1], wizard);
        }
        _ => {
            render_input(frame, inner[1], wizard);
        }
    }

    // Подсказка / ошибка.
    let footer = if let Some(err) = &wizard.error {
        Line::from(Span::styled(
            format!(" {err}"),
            Style::default().fg(Color::Red),
        ))
    } else {
        Line::from(Span::styled(
            t(
                ru,
                " Enter — далее · Esc — выход",
                " Enter — next · Esc — quit",
            ),
            Style::default().fg(Color::DarkGray),
        ))
    };
    frame.render_widget(Paragraph::new(footer), chunks[2]);
}

/// Заголовок шага (локализованный).
fn step_title(wizard: &Wizard) -> Line<'static> {
    let ru = wizard.lang == Lang::Ru;
    let text = match wizard.step {
        Step::Lang => t(ru, "Язык", "Language"),
        Step::FilterMode => t(ru, "Режим фильтра", "Filter mode"),
        Step::BotToken => t(ru, "Токен бота", "Bot token"),
        Step::Provider => t(ru, "Провайдер почты", "Mail provider"),
        Step::CustomHost => t(ru, "Хост сервера", "Server host"),
        Step::CustomPort => t(ru, "Порт сервера", "Server port"),
        Step::Login => t(ru, "Адрес почты", "Email address"),
        Step::Password => t(ru, "Пароль приложения", "App password"),
        Step::Addresses => match wizard.filter_mode {
            FilterMode::Whitelist => t(ru, "Whitelist-адреса", "Whitelist addresses"),
            FilterMode::Blacklist => t(ru, "Blacklist-адреса", "Blacklist addresses"),
        },
        Step::Confirm => t(ru, "Подтверждение", "Confirmation"),
        Step::Done => String::new(),
    };
    Line::from(text)
}

/// Объяснение шага (локализованное).
fn step_description(wizard: &Wizard) -> String {
    let ru = wizard.lang == Lang::Ru;
    match wizard.step {
        Step::Lang => t(
            ru,
            "Выберите язык интерфейса. Стрелки — выбор, Enter — далее.",
            "Choose the interface language. Arrows — select, Enter — next.",
        ),
        Step::FilterMode => t(
            ru,
            "whitelist — уведомления только об отправителях из списка;\nblacklist — обо всех, КРОМЕ адресов из списка.",
            "whitelist — notify only about senders from the list;\nblacklist — about everyone EXCEPT addresses from the list.",
        ),
        Step::BotToken => t(
            ru,
            "Создайте бота через @BotFather: /newbot → имя → username → токен.\n\
             Введите полученный токен полностью.\n\
             ВНИМАНИЕ: токен даёт полный контроль над ботом — никому его не сообщайте.",
            "Create a bot via @BotFather: /newbot → name → username → token.\n\
             Enter the token you received in full.\n\
             WARNING: the token grants full control over the bot — never share it.",
        ),
        Step::Provider => t(
            ru,
            "Выберите провайдер почты или custom (свой сервер).\nOutlook: личные аккаунты с 2024 не принимают basic auth\n(нужен XOAUTH2) — может не удаться.",
            "Choose a mail provider or custom (your own server).\nOutlook: personal accounts since 2024 reject basic auth\n(XOAUTH2 required) — may not work.",
        ),
        Step::CustomHost => t(
            ru,
            "Хост IMAP-сервера (например imap.example.com).",
            "IMAP server host (e.g. imap.example.com).",
        ),
        Step::CustomPort => t(
            ru,
            "Порт IMAP-сервера (обычно 993; пусто — 993).",
            "IMAP server port (usually 993; empty — 993).",
        ),
        Step::Login => t(
            ru,
            "Ваш полный email-адрес (логин для входа на сервер).",
            "Your full email address (login for the server).",
        ),
        Step::Password => t(
            ru,
            "«Пароль приложения» почтового провайдера (НЕ основной пароль).\nВводится скрыто.",
            "The mail provider's \"app password\" (NOT your main password).\nEntered hidden.",
        ),
        Step::Addresses => match wizard.filter_mode {
            FilterMode::Whitelist => t(
                ru,
                "Адреса отправителей для whitelist через запятую.\nПусто — уведомления не будут приходить.",
                "Sender addresses for whitelist, comma-separated.\nEmpty — no notifications will arrive.",
            ),
            FilterMode::Blacklist => t(
                ru,
                "Адреса для blacklist через запятую (не уведомлять о них).\nПусто — уведомлять обо всех.",
                "Blacklist addresses, comma-separated (don't notify about them).\nEmpty — notify about everyone.",
            ),
        },
        Step::Confirm => t(
            ru,
            "Проверьте данные. Enter — сохранить и запустить; Esc — отмена.",
            "Review the data. Enter — save and start; Esc — cancel.",
        ),
        Step::Done => String::new(),
    }
}

/// Отрисовка шага-выбора (стрелками, выбранное — подсвечено).
fn render_choices(frame: &mut Frame, area: ratatui::layout::Rect, wizard: &Wizard) {
    let ru = wizard.lang == Lang::Ru;
    let options: Vec<String> = match wizard.step {
        // Названия языков — самоназвания, не зависят от текущего языка.
        Step::Lang => vec!["Русский".to_string(), "English".to_string()],
        Step::FilterMode => vec![
            t(ru, "whitelist (только из списка)", "whitelist (only from list)"),
            t(ru, "blacklist (все, кроме списка)", "blacklist (all except list)"),
        ],
        Step::Provider => PROVIDERS.iter().map(|p| p.to_string()).collect(),
        _ => vec![],
    };
    let selected = wizard.choice_idx();
    let mut lines = Vec::new();
    for (idx, option) in options.iter().enumerate() {
        let style = if idx == selected {
            Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)
        } else {
            Style::default()
        };
        let marker = if idx == selected { "▶ " } else { "  " };
        lines.push(Line::from(Span::styled(format!("{marker}{option}"), style)));
    }
    frame.render_widget(Paragraph::new(lines), area);
}

/// Отрисовка текстового ввода (токен бота и пароль — звёздочками).
fn render_input(frame: &mut Frame, area: ratatui::layout::Rect, wizard: &Wizard) {
    let masked = matches!(wizard.step, Step::Password | Step::BotToken);
    let value = wizard
        .active_input_value()
        .unwrap_or("")
        .to_string();
    let shown = if masked {
        "*".repeat(value.chars().count())
    } else {
        value
    };
    let line = Line::from(vec![
        Span::raw(" "),
        Span::styled(shown, Style::default().fg(Color::White)),
        Span::styled("_", Style::default().fg(Color::DarkGray)),
    ]);
    frame.render_widget(Paragraph::new(line), area);
}

/// Отрисовка экрана подтверждения (сводка ответов, секреты маскируются).
/// Подписи локализованы на выбранный язык (пункт 12 ревью).
fn render_confirm(frame: &mut Frame, area: ratatui::layout::Rect, wizard: &Wizard) {
    let answers = wizard.answers();
    let ru = wizard.lang == Lang::Ru;
    let mode = match answers.filter_mode {
        FilterMode::Whitelist => "whitelist",
        FilterMode::Blacklist => "blacklist",
    };
    let mail = if answers.provider == "custom" {
        format!("{}:{} (custom)", answers.host, answers.port)
    } else {
        answers.provider.clone()
    };
    let mut lines = vec![
        Line::from(format!(
            "{}: {mode}",
            t(ru, "Режим фильтра", "Filter mode")
        )),
        // Токен бота — как пароль: полностью не показываем (секрет).
        Line::from(format!(
            "{}: ***",
            t(ru, "Токен бота", "Bot token")
        )),
        Line::from(format!("{}: {mail}", t(ru, "Почта", "Mail"))),
        Line::from(format!(
            "{}: {}",
            t(ru, "Логин", "Login"),
            answers.login
        )),
        Line::from(format!(
            "{}: ***",
            t(ru, "Пароль приложения", "App password")
        )),
        Line::from(format!(
            "{} ({}): {}",
            t(ru, "Адреса", "Addresses"),
            if answers.addresses.is_empty() {
                t(ru, "пусто", "empty")
            } else {
                t(ru, "список", "list")
            },
            answers.addresses.join(", ")
        )),
    ];
    // Пустой whitelist: демон не пришлёт ни одного уведомления — лучше
    // знать сразу, чем гадать потом (дублирует предупреждение демона в логе).
    if answers.filter_mode == FilterMode::Whitelist && answers.addresses.is_empty() {
        lines.push(Line::from(Span::styled(
            t(
                ru,
                "Внимание: whitelist пуст — уведомления приходить не будут.",
                "Warning: whitelist is empty — no notifications will arrive.",
            ),
            Style::default().fg(Color::Yellow),
        )));
    }
    // Пункт 11 аудита: фильтр сверяется с заголовком From, который легко
    // подделать — в whitelist-режиме предупреждаем, что это НЕ аутентификация
    // отправителя.
    if answers.filter_mode == FilterMode::Whitelist {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            t(
                ru,
                "Внимание: whitelist сверяется с заголовком From, который легко \
                 подделать. Фильтр — НЕ аутентификация отправителя.",
                "Warning: whitelist checks the From header, which is easy to \
                 spoof. The filter is NOT sender authentication.",
            ),
            Style::default().fg(Color::Yellow),
        )));
    }
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), area);
}

impl Wizard {
    /// Значение активного текстового поля (для отрисовки).
    fn active_input_value(&self) -> Option<&str> {
        match self.step {
            Step::BotToken => Some(&self.bot_token),
            Step::CustomHost => Some(&self.host),
            Step::CustomPort => Some(&self.port),
            Step::Login => Some(&self.login),
            Step::Password => Some(&self.password),
            Step::Addresses => Some(&self.addresses),
            _ => None,
        }
    }
}

/// Записать сгенерированный конфиг демона (standalone: свой бот) в `config_path`.
fn write_config(config_path: &Path, answers: &Answers) -> Result<()> {
    // На дефолтном каталоге конфига (Linux/BSD — ~/.config/mailnotify, macOS —
    // ~/Library/Application Support/mailnotify) он может ещё не существовать
    // — создаём до бэкапа и до записи (item 2 ревью 0.2.0).
    if let Some(parent) = config_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|err| {
            anyhow::anyhow!(
                "не удалось создать каталог конфига {}: {err}",
                parent.display()
            )
        })?;
        // H2: каталог конфига per-user — выставляем 0700 на unix
        // (create_dir_all даёт 0755 по umask). На Windows права
        // наследуются от каталога. «.» не трогаем — это cwd.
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
    let mut toml = String::new();
    toml.push_str("# Конфигурация mailnotify, создана онбордингом.\n");
    toml.push_str("# Файл содержит секреты (токен бота, пароль приложения) — не коммитьте\n");
    toml.push_str("# его в git (в .gitignore). На unix (Linux/macOS/BSD) держите права 0600: chmod 600.\n\n");
    // Секция бота: токен обязателен; chat_id — опционально (по умолчанию
    // определяется автоматически через getUpdates).
    toml.push_str("[telegram]\n");
    toml.push_str(&format!("bot_token = {}\n", toml_string(&answers.bot_token)));
    toml.push_str("# chat_id = 123456789  # опционально: чат определится автоматически\n");
    toml.push_str("# (напишите боту любое сообщение после запуска демона) либо задайте явно.\n\n");
    // Ящик.
    toml.push_str("[[mailboxes]]\n");
    toml.push_str(&format!("name = {}\n", toml_string("main")));
    if answers.provider == "custom" {
        toml.push_str(&format!("host = {}\n", toml_string(&answers.host)));
        toml.push_str(&format!("port = {}\n", answers.port));
    } else {
        toml.push_str(&format!(
            "provider = {}\n",
            toml_string(&answers.provider)
        ));
    }
    toml.push_str(&format!("username = {}\n", toml_string(&answers.login)));
    toml.push_str(&format!(
        "password = {}  # «пароль приложения», НЕ основной пароль\n",
        toml_string(&answers.password)
    ));
    toml.push_str("folder = \"INBOX\"\n\n");
    // Фильтр.
    toml.push_str("[filter]\n");
    let mode = match answers.filter_mode {
        FilterMode::Whitelist => "whitelist",
        FilterMode::Blacklist => "blacklist",
    };
    toml.push_str(&format!("mode = \"{mode}\"\n"));
    toml.push_str("senders = [");
    for (idx, address) in answers.addresses.iter().enumerate() {
        if idx > 0 {
            toml.push_str(", ");
        }
        toml.push_str(&toml_string(address));
    }
    toml.push_str("]\n\n");
    // Настройки (дефолты).
    toml.push_str("[settings]\n");
    toml.push_str("preview_chars = 300\n");
    toml.push_str("reconnect_delay_secs = 60\n");
    toml.push_str("log_file = \"mailnotify.log\"\n");
    toml.push_str("state_file = \"mailnotify-state.json\"\n");

    // Если конфиг уже существует — сохраняем бэкап, чтобы явный запуск
    // `mailnotify onboard` не затёр его молча (пункт 4 ревью). Ошибку копии
    // не глотаем: лучше не перезаписывать, чем потерять старый конфиг.
    if config_path.exists() {
        let backup = config_path.with_extension("toml.bak");
        std::fs::copy(config_path, &backup).map_err(|err| {
            anyhow::anyhow!(
                "не удалось сделать бэкап существующего конфига в {}: {err}",
                backup.display()
            )
        })?;
        // Бэкап тоже содержит секреты — закрываем права (0600 на unix).
        // Residual-окно (security-аудит): копия делается с правами источника
        // (возможно 0644) и лишь затем chmod — между этими шагами бэкап
        // коротко читаем другими локальными юзерами. Порядок верный (chmod во
        // время копии не сделать), окно принято как residual.
        crate::set_owner_only(&backup)?;
        println!(
            "существующий конфиг сохранён в бэкап: {}",
            backup.display()
        );
    }
    // Атомарная запись: сначала во временный файл, затем rename (пункт 4
    // ревью) — конфиг не останется наполовину записанным при сбое. При ошибке
    // любого шага удаляем tmp: не оставляем на диске файл с токеном/паролем
    // при правах 0644 (security-аудит).
    let tmp = config_path.with_extension("toml.tmp");
    // unix: явный режим 0600 при создании tmp — ДО записи (тот же приём,
    // что в state.rs для tmp-state): короткое окно читаемости секрета при
    // дефолтных 0644 закрыто.
    #[cfg(unix)]
    let opened = {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
    };
    #[cfg(not(unix))]
    let opened = std::fs::File::create(&tmp);
    if let Err(err) = opened.and_then(|mut file| file.write_all(toml.as_bytes())) {
        let _ = std::fs::remove_file(&tmp);
        return Err(anyhow::anyhow!(
            "не удалось записать временный конфиг {}: {err}",
            tmp.display()
        ));
    }
    // Права выставляем ДО rename: rename сохраняет inode. mode при создании
    // покрывает новый файл; set_owner_only — подстраховка для остаточного
    // tmp от прошлой неудачной записи (mode применяется только при создании).
    if let Err(err) = crate::set_owner_only(&tmp) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    if let Err(err) = std::fs::rename(&tmp, config_path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(anyhow::anyhow!(
            "не удалось сохранить конфиг {}: {err}",
            config_path.display()
        ));
    }
    Ok(())
}

/// Экранировать строку как TOML basic string (в кавычках).
fn toml_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            // Прочие control-символы (< 0x20) ломают TOML — экранируем
            // как \uXXXX (TOML это поддерживает) (R6).
            other if (other as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04X}", other as u32));
            }
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::{toml_string, write_config, Answers, FilterMode};

    fn answers() -> Answers {
        Answers {
            filter_mode: FilterMode::Whitelist,
            bot_token: "123:ABC".to_string(),
            provider: "mail.ru".to_string(),
            host: String::new(),
            port: 993,
            login: "user@example.com".to_string(),
            password: "секрет".to_string(),
            addresses: vec!["friend@example.com".to_string()],
        }
    }

    #[test]
    fn toml_string_escapes_quotes_backslash_and_newlines() {
        assert_eq!(toml_string("plain"), "\"plain\"");
        assert_eq!(toml_string("a\"b"), "\"a\\\"b\"");
        assert_eq!(toml_string("a\\b"), "\"a\\\\b\"");
        assert_eq!(toml_string("a\nb\r\tc"), "\"a\\nb\\r\\tc\"");
    }

    #[test]
    fn toml_string_escapes_control_chars_as_unicode() {
        // Control-символы < 0x20 (кроме \n \r \t) — как \uXXXX (R6).
        assert_eq!(toml_string("\u{0}"), "\"\\u0000\"");
        assert_eq!(toml_string("\u{1F}"), "\"\\u001F\"");
        assert_eq!(toml_string("a\u{7}b"), "\"a\\u0007b\"");
        // 0x20 и выше не экранируются.
        assert_eq!(toml_string(" "), "\" \"");
    }

    #[test]
    fn write_config_backs_up_existing_and_leaves_no_tmp() {
        let dir =
            std::env::temp_dir().join(format!("mailnotify-onboard-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let config = dir.join("config.toml");
        let bak = dir.join("config.toml.bak");
        let tmp = config.with_extension("toml.tmp");
        let _ = std::fs::remove_file(&config);
        let _ = std::fs::remove_file(&bak);

        // Существующий конфиг — бэкап со СТАРЫМ содержимым, новый конфиг
        // записан, остаточного tmp нет (атомарная запись).
        std::fs::write(&config, "старый конфиг\n").unwrap();
        write_config(&config, &answers()).unwrap();
        assert_eq!(std::fs::read_to_string(&bak).unwrap(), "старый конфиг\n");
        let text = std::fs::read_to_string(&config).unwrap();
        assert!(text.contains("bot_token = \"123:ABC\""));
        assert!(!tmp.exists());

        // Путь провала: tmp занят каталогом — open падает, write_config
        // возвращает ошибку (конфиг не перезаписан).
        std::fs::create_dir(&tmp).unwrap();
        let err = write_config(&config, &answers()).unwrap_err();
        assert!(err.to_string().contains("временный конфиг"));
        std::fs::remove_dir(&tmp).unwrap();

        let _ = std::fs::remove_dir_all(&dir);
    }
}
