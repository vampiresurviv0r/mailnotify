# mailnotify

Открытый коннектор **«любая почта → Telegram-бот»**: демон на вашем компьютере
следит за IMAP-ящиком и присылает уведомление о новых письмах в Telegram через
вашего собственного бота.

Платформы: Windows, Linux, macOS, BSD (FreeBSD / OpenBSD / NetBSD — поддержка
на уровне исходников).

[Русский](#русский) · [English](#english)

---

## Русский

### Что это и как работает

`mailnotify` — локальный демон, который:

- подключается к вашему почтовому ящику по IMAP (пресеты провайдеров
  **mail.ru, gmail, yandex, outlook** или произвольный сервер — `custom`);
- фильтрует письма по списку отправителей (**whitelist** или **blacklist**);
- присылает уведомление о новом письме (отправитель, тема, превью текста)
  в ваш чат с Telegram-ботом.

**Всё происходит на вашем компьютере.** Демон сам подключается к почтовому
серверу и к Telegram Bot API прямо с вашей машины — почта не покидает
компьютер и не проходит через чужие серверы. Бота вы создаёте сами через
@BotFather — это бесплатно и хостить нечего: модель «свой бот» выбрана вместо
общего хаба, чтобы каждому пользователю не требовался сервер.

Как это работает:

1. Создаёте бота через @BotFather и получаете токен (см. ниже, по шагам).
2. Запускаете `mailnotify onboard` (или просто `mailnotify` — если `config.toml`
   ещё нет, мастер запустится автоматически).
3. Демон следит за IMAP-ящиком и шлёт уведомления о новых письмах в ваш чат.

Секреты (токен бота, пароли ящиков) в логах и в отладочном выводе маскируются.

### Как завести бота (BotFather, по шагам)

1. Откройте в Telegram **@BotFather** — официальный бот для создания ботов.
2. Отправьте команду **/newbot**.
3. Укажите **имя бота** — отображаемое имя (может быть любым).
4. Укажите **username** — уникальное имя, заканчивающееся на `bot`
   (например, `my_mail_notify_bot`).
5. BotFather пришлёт **токен бота** — строка вида `123456789:AAH...`.
   Скопируйте его.
6. Рекомендуется: отправьте @BotFather команду **/deleteWebhook** — чтобы
   автоопределение `chat_id` через `getUpdates` не натолкнулось на 409.

Что делать с токеном: ввести его в мастере настройки (`mailnotify onboard`)
или прописать в `config.toml` в блок `[telegram]` (`bot_token`).

**Безопасность токена:**

- **Не публикуйте токен** (в чатах, репозиториях, скриншотах). Тот, у кого
  есть токен, может читать всю переписку бота через `getUpdates` и отправлять
  сообщения в чат.
- **При утечке** — BotFather → `/revoke`: старый токен перестанет работать,
  выдайте новый.
- `config.toml` добавлен в `.gitignore` — не коммитьте его. На Linux выставьте
  права `chmod 600 config.toml` (мастер выставляет их сам).
- **Один токен = один экземпляр демона.** Второй демон с тем же токеном будет
  опрашивать `getUpdates` и получит 409 Conflict (плюс демон защищён лок-файлом
  от второго экземпляра на этой же машине).

### Как получить пароль приложения

**Основной пароль от почты не сработает** — для IMAP-доступа нужен
**пароль приложения**. Его можно отозвать в любой момент, не меняя основной
пароль.

- **Mail.ru**: [id.mail.ru](https://id.mail.ru) → «Безопасность» →
  «Пароли приложений» → создать пароль для почтового клиента.
- **Gmail**: аккаунт Google → «Безопасность» → включите «Двухшаговую
  проверку» (без неё паролей приложений нет) → «Пароли приложений».
  Дополнительно в веб-версии Gmail включите IMAP: «Настройки» →
  «Пересылка и POP/IMAP» → «Включить IMAP».
- **Yandex**: Яндекс ID ([id.yandex.ru](https://id.yandex.ru)) →
  «Безопасность» → «Пароли приложений». Также в настройках почты разрешите
  доступ по IMAP.
- **Outlook/Hotmail**: ⚠️ честное предупреждение — личные аккаунты Microsoft
  с сентября 2024 не принимают basic auth (пароль) — только XOAUTH2, который
  `mailnotify` не поддерживает. Пресет `outlook` может не удаться для личных
  аккаунтов. Корпоративные аккаунты с включённым basic auth — да.
- **Custom IMAP**: хост и порт выдаёт ваш провайдер почты или хостинг
  (обычно вида `imap.example.com`, порт 993, TLS). Пример блока:

  ```toml
  [[mailboxes]]
  name = "work"
  provider = "custom"
  host = "imap.example.com"
  port = 993
  username = "user@example.com"
  password = "APP_PASSWORD"
  ```

### Установка и запуск

#### Установка через инсталлятор (.exe)

Готовый установщик: `mailnotify-setup-<версия>.exe` — скачайте в GitHub
Releases: https://github.com/vampiresurviv0r/mailnotify/releases/latest
(скрипты сборки инсталлятора в репозиторий не входят).

Установка per-user, без UAC; каталог по умолчанию —
`%LOCALAPPDATA%\Programs\mailnotify` (можно изменить). Визард:

1. **Язык** — Русский или English.
2. **Приветствие** — краткое описание демона.
3. **Директория установки**.
4. **Дополнительные задачи** — чекбокс «Запускать MailNotify при входе в
   систему (автозапуск)», по умолчанию выключен.
5. **Установка** → предложение поставить звёздочку на GitHub → финиш с чекбоксом «Запустить MailNotify»
   (отмечен по умолчанию).

Демон — консольное приложение: при первом запуске (если `config.toml` ещё
нет) откроется мастер настройки, окно демона будет видно.

Удаление: uninstaller (Параметры → «Приложения и возможности») удаляет
задачу автозапуска только если её добавлял инсталлятор. `config.toml`,
state-файл и логи при установке и удалении НЕ трогаются.

> **SmartScreen.** Инсталлятор не подписан цифровой подписью: Windows может
> показать «Система защитила ваш ПК… Неизвестный издатель» — нажмите
> «Подробнее» → «Выполнить в любом случае».

> **Windows on ARM.** Есть нативный ARM64-инсталлятор
> `mailnotify-setup-<версия>-arm64.exe` (в GitHub Releases, публикуется
> вручную мейнтейнером); x64-инсталлятор на ARM Windows тоже работает —
> через эмуляцию Prism. Переносимый вариант — архив
> `mailnotify_<версия>_windows-arm64.zip` (бинарь + документация +
> install-autostart.ps1): распакуйте в любой каталог и запустите
> `mailnotify.exe` — при первом запуске (если `config.toml` ещё нет рядом
> с исполняемым файлом) откроется мастер настройки. Автозапуск в zip-варианте
> настраивается скриптом `install-autostart.ps1` из архива (см. «Автозапуск»).

#### Установка на Linux (.deb / tar.gz)

Готовые пакеты — в GitHub Releases:
https://github.com/vampiresurviv0r/mailnotify/releases/latest (x86_64 + arm64).

> **Минимальная система:** Ubuntu 22.04+ / Debian 12+ (glibc ≥ 2.35), x86_64/arm64.
> Пакеты собираются на раннере Ubuntu 24.04 (glibc 2.39): на более старых
> дистрибутивах бинарь может не запуститься (`GLIBC_2.xx not found`) — для них
> собирайте из исходников. Демону нужен системный OpenSSL (`libssl3`; на
> Ubuntu 24.04 пакет называется `libssl3t64`) — `.deb` ставит его как
> зависимость, для `tar.gz` поставьте сами: `sudo apt install libssl3`.

Есть пакеты и для arm64 (aarch64 — Raspberry Pi, ARM-серверы и т.п.): `.deb`
(`mailnotify_<версия>_arm64.deb`) и `tar.gz`
(`mailnotify_<версия>_linux-arm64.tar.gz`); требования те же, что у x86_64:
Ubuntu 22.04+/Debian 12+ arm64, системный OpenSSL (`libssl3`).

Есть также полностью статические **musl**-сборки `tar.gz` — без
рантайм-зависимостей (OpenSSL вкомпилован), работают на любом Linux-
дистрибутиве, включая Alpine: `mailnotify_<версия>_linux-x86_64-musl.tar.gz`
и `mailnotify_<версия>_linux-arm64-musl.tar.gz`. Ставятся так же, как
обычный tar.gz (команды ниже); OpenSSL пересобирается с каждым релизом.

**.deb** (рекомендуется):

```
sudo apt install ./mailnotify_0.7.0_amd64.deb
```

Пакет ставит `/usr/bin/mailnotify`, systemd user-unit
(`/usr/lib/systemd/user/mailnotify.service`) и документацию
(`/usr/share/doc/mailnotify/`). После установки/обновления перечитайте индекс
юнитов: `systemctl --user daemon-reload`.

**tar.gz** (переносимый вариант). Структура архива: `bin/mailnotify`,
`share/doc/mailnotify/README.md`, `share/doc/mailnotify/LICENSE`,
`lib/systemd/user/mailnotify.service`:

```
tar -xzf mailnotify_0.7.0_linux-x86_64.tar.gz
# бинарь — в каталог из PATH (например ~/.local/bin):
install -Dm755 mailnotify/bin/mailnotify ~/.local/bin/mailnotify
# (или системно: sudo install -Dm755 mailnotify/bin/mailnotify /usr/local/bin/mailnotify)
# если ~/.local/bin не в PATH — добавьте (и перезайдите в сессию):
echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.bashrc
# systemd user-unit (без рута — в домашний каталог):
mkdir -p ~/.config/systemd/user
install -m644 mailnotify/lib/systemd/user/mailnotify.service ~/.config/systemd/user/
# (или системно: sudo install -Dm644 mailnotify/lib/systemd/user/mailnotify.service /usr/lib/systemd/user/)
# ВНИМАНИЕ: юнит из архива рассчитан на /usr/bin/mailnotify — если бинарь
# поставлен в другое место (например ~/.local/bin), откройте юнит и поправьте
# ExecStart под свой путь установки.
systemctl --user daemon-reload
```

> **Без systemd.** На дистрибутивах без systemd (Devuan, Alpine, WSL без
> подсистемы systemd) `.deb` ставится, но user-unit — мёртвый груз:
> запускайте демон вручную или настраивайте автозапуск средствами вашего
> init (openrc/runit/dinit — см. «Другие init-системы и дистрибутивы»).

После установки один раз запустите мастер настройки в терминале
(`mailnotify onboard` — см. «Мастер настройки»), затем настройте автозапуск
(см. «Автозапуск»).

**Где конфиг/state/лог на Linux** (XDG-стандарт):

- конфиг — `$XDG_CONFIG_HOME/mailnotify/config.toml` (фолбэк
  `~/.config/mailnotify/config.toml`);
- state-файл и лог — `$XDG_STATE_HOME/mailnotify/` (фолбэк
  `~/.local/state/mailnotify/`): `mailnotify-state.json` и `mailnotify.log`.

Относительные `log_file`/`state_file` в конфиге на Linux и macOS резолвятся
от per-user каталога состояния (Linux — XDG, macOS —
`~/Library/Application Support`; не от каталога запуска). Путь к конфигу
можно переопределить: `mailnotify -c <путь>`.

#### Установка на macOS (tar.gz)

Готовые пакеты — в GitHub Releases:
https://github.com/vampiresurviv0r/mailnotify/releases/latest. Архитектуру
проверьте командой `uname -m` (`arm64` — Apple Silicon, `x86_64` — Intel).

> **Минимальная система:** macOS 12+.

```
# распакуйте tar.gz своей архитектуры (например arm64):
tar -xzf mailnotify_0.7.0_macos-arm64.tar.gz
# бинарь — в каталог из PATH (на Apple Silicon запись в /usr/local/bin
# обычно требует sudo):
sudo install -Dm755 mailnotify/bin/mailnotify /usr/local/bin/mailnotify
# (или per-user без sudo: install -Dm755 mailnotify/bin/mailnotify ~/.local/bin/mailnotify
#  — тогда поправьте ProgramArguments в plist под свой путь, см. ниже)
# мастер настройки — ОДИН РАЗ в терминале (у launchd нет TTY):
mailnotify onboard
# автозапуск — LaunchAgent (файл из архива):
mkdir -p ~/Library/LaunchAgents
install -m644 mailnotify/Library/LaunchAgents/dev.vampiresurviv0r.mailnotify.plist ~/Library/LaunchAgents/
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/dev.vampiresurviv0r.mailnotify.plist
# остановить агента (временная выгрузка):
launchctl bootout gui/$(id -u)/dev.vampiresurviv0r.mailnotify
```

LaunchAgent из архива настроен на `/usr/local/bin/mailnotify` — если бинарь
поставлен в другое место (например `~/.local/bin/mailnotify`), поправьте
`ProgramArguments` в plist до bootstrap (по образцу заметки в Linux-юните).

> **Порядок важен:** сначала `mailnotify onboard`, потом `bootstrap`. У
> launchd нет защиты от crash-loop (аналога systemd StartLimitBurst): без
> `config.toml` демон пытается запустить интерактивный мастер, падает, а
> KeepAlive перезапускает его каждые 10 секунд. Останов — `bootout` (см.
> выше); учтите: bootout НЕ отключает автозапуск — plist в
> `~/Library/LaunchAgents` подхватится снова при следующем входе; полное
> отключение — `launchctl disable gui/$(id -u)/dev.vampiresurviv0r.mailnotify`
> или удалите plist.

> **Gatekeeper/Rosetta.** Бинарь не подписан: при скачивании через браузер
> macOS может заблокировать первый запуск (см. Траблшутинг). Для x86_64-сборки
> на Apple Silicon нужен Rosetta 2: `softwareupdate --install-rosetta`.

**Где конфиг/state/лог на macOS** (нативные каталоги):

- конфиг — `~/Library/Application Support/mailnotify/config.toml`
  (приоритет — `$XDG_CONFIG_HOME/mailnotify/config.toml`, если задан и абсолютен);
- state-файл и лог — в том же каталоге (единое место хранения):
  `mailnotify-state.json` и `mailnotify.log`;
- лок-файл — `~/Library/Caches/mailnotify/mailnotify-daemon.lock`.

`~/Library` per-user (по умолчанию 0700) — защита конфиг/state/лог от других
локальных юзеров сохраняется. Рабочий лог пишет сам демон (у launchd не
заданы StandardOutPath/StandardErrorPath — launchd не раскрывает в них `~`;
предстартовые сообщения и паники в файл не попадают). Метки времени в логе —
UTC (часовой пояс на unix не определяется).

#### Arch Linux и дистрибутивы на его базе

1. **tar.gz** работает из коробки (Arch совместим — glibc back-compat):
   ставьте бинарь и запускайте как описано выше; нужен только системный
   OpenSSL: `sudo pacman -S openssl`.
2. **Пакет из исходников** — PKGBUILD в репозитории
   (`packaging/arch/PKGBUILD`, собирает релизный тег `v<pkgver>` с GitHub):

   ```
   # из чистого каталога — makepkg создаёт ./src и ./pkg в CWD:
   mkdir -p ~/mailnotify-build && cd ~/mailnotify-build
   makepkg -p <путь-к-репо>/packaging/arch/PKGBUILD -si
   ```

   makedepends (`cargo`) ставятся автоматически. При каждом релизе
   синхронизируйте `pkgver` с версией в Cargo.toml.

#### BSD (FreeBSD / OpenBSD / NetBSD)

Поддержка на уровне исходников: готовых BSD-бинарников нет (в CI нет
BSD-раннеров), но код использует стандартные unix-механизмы (XDG-пути,
SIGTERM, `ps -p <pid>` для проверки PID) — отдельные BSD-ветки не требуются.

1. Установите Rust и OpenSSL (актуальные имена/версии — в pkg/ports своей
   системы):
   - FreeBSD: `pkg install rust openssl` (lang/rust + security/openssl);
   - OpenBSD: `pkg_add rust` (бинарные пакеты lang/rust есть); OpenSSL в
     базе — это LibreSSL (OpenBSD 7.7 — 4.1.0; openssl-sys 0.9.x
     поддерживает LibreSSL 3.5–4.4.x и OpenSSL 1.0.2–4.x; на старых 7.x он
     может быть < 3.5 — тогда поставьте OpenSSL: `pkg_add openssl`);
   - NetBSD: `pkgin install rust` (pkgsrc, lang/rust); OpenSSL в базе
     (фолбэк: pkgsrc security/openssl + buildlink3.mk).
2. Соберите и установите (бинарь — в каталог из PATH):

   ```
   cargo build --release --locked
   install -Dm755 target/release/mailnotify ~/.local/bin/mailnotify
   # (или системно: sudo install -Dm755 target/release/mailnotify /usr/local/bin/mailnotify)
   ```

   Нужен Rust ≥ 1.88 (`rust-version` в Cargo.toml — максимум rust-version
   закреплённых версий зависимостей).

3. Пути и права — как на Linux (XDG): конфиг
   `~/.config/mailnotify/config.toml` (держите права 0600: `chmod 600`;
   пример — `config.example.toml` в репозитории), state/лог —
   `~/.local/state/mailnotify/`, лок-файл — `~/.cache/mailnotify/`
   (XDG_RUNTIME_DIR на BSD обычно не задан — работает per-user фолбэк
   `~/.cache`).
4. Первый запуск: `mailnotify onboard` ОДИН РАЗ в терминале (у rc.d/cron нет
   TTY — мастер там не запустится).
5. Автозапуск (основной способ — cron от своего пользователя: демон не
   форкается в фон, а rc.d-скрипты исполняются от root):
   - **рекомендуется — cron**: строка `@reboot /путь/к/mailnotify` в
     `crontab -e` пользователя (под cron HOME задан — демон работает под
     своим пользователем, конфиг/state/лог в его же XDG-каталогах);
   - **системно — rc.d** (опционально): примеры в `packaging/bsd/` —
     `mailnotify.rcd` (FreeBSD/NetBSD: обёртка daemon(8) + pidfile; на
     NetBSD daemon(8) в базе нет — см. комментарий в файле) и
     `mailnotify.rcd.openbsd` (OpenBSD: идиома rc.subr, rc_bg=YES).
     **ВНИМАНИЕ:** rc.d исполняется от root — демон тоже будет работать от
     root, его конфиг/state/лог окажутся в root-каталогах
     (`/root/.config/...`, `/root/.local/state/...`), и пользовательский
     `mailnotify onboard` этот конфиг не найдёт; per-user через rc.d вслепую
     обещать нельзя (`${name}_user`/`daemon_user` сохраняют окружение
     запускающего с HOME=root). Для user-level демона cron @reboot проще
     и безопаснее.

Скелетоны портов для всех трёх систем (FreeBSD ports, OpenBSD ports, pkgsrc) —
в `packaging/bsd/`: это скелетоны, перед сабмитом в ports проверьте
комментарии в файлах.

> **Тестирование.** Поддержка не проверялась на реальном BSD-железе/VM (в CI
> нет BSD-раннеров) — если что-то не так, заведите issue:
> https://github.com/vampiresurviv0r/mailnotify/issues. DragonFly BSD —
> вероятно работает (наследие FreeBSD), но не тестировалось.

#### Другие init-системы и дистрибутивы (openrc, runit, dinit, Alpine, Gentoo, Void)

Демон работает в переднем плане (сам не демонизируется) — подходит любому
супервизору: openrc (Alpine/Gentoo/Artix), runit (Void/Alpine/Artix), dinit
(Chimera Linux/Artix/antiX). Конфиг/state/лог — per-user (XDG:
`~/.config/mailnotify/config.toml`, `~/.local/state/mailnotify/`): во всех
примерах пользователь сервиса — плейсхолдер (`mailnotify`); правьте переменные
в начале файлов (`command_user`/`user`/`run-as` и пути к бинарю). Рантайм-
зависимость glibc-сборок — системный OpenSSL (Linux: imap → native-tls →
openssl-sys); у статических musl-сборок рантайм-зависимостей нет (OpenSSL
вкомпилован). `mailnotify onboard` запускается ОДИН РАЗ вручную от имени
пользователя-владельца сервиса (мастеру нужен TTY — у супервизоров его нет).
Скрипты в репозитории хранятся без execute-бита (Windows) — после копирования
сделайте `chmod 755`.

1. **openrc** (Alpine/Gentoo/Artix): `packaging/openrc/mailnotify` →
   `/etc/init.d/mailnotify`, правка `command_user` (пользователь) и `command`
   (путь к бинарю), включение: `rc-update add mailnotify default`; управление:
   `rc-service mailnotify start|stop|status`. openrc гоняет сервисы от root —
   `command_user` сбрасывает демона на пользователя, а start-stop-daemon
   (реализация openrc) выставляет HOME из passwd-записи пользователя
   (start-stop-daemon.openrc(8)). Лог демон пишет сам в
   `~/.local/state/mailnotify/`.
2. **runit** (Void/Alpine/Artix): создайте каталог `/etc/sv/mailnotify`,
   скопируйте `packaging/runit/run` → `/etc/sv/mailnotify/run` и
   `packaging/runit/log/run` → `/etc/sv/mailnotify/log/run` (+ `chmod 755`),
   правка `user`/`home`/`bin` в начале `run`. Включение (Void): `ln -s
   /etc/sv/mailnotify /var/service/`; управление: `sv up|down|restart|status
   mailnotify`. `chpst -u` меняет только uid/gid (chpst(8)) — HOME/XDG_* в
   `run` задаются явно. Каталог логов создайте заранее: `install -d -m 700
   -o root -g root /var/log/mailnotify` — в логах ПДн (темы/отправители
   писем), каталог не должен читаться другими пользователями. Логи —
   `svlogd -tt` в `/var/log/mailnotify` с автоматической ротацией
   (параметры — файл `config` в каталоге логов, svlogd(8)).
3. **dinit** (Chimera Linux/Artix/antiX): `packaging/dinit/mailnotify` →
   `/etc/dinit.d/mailnotify`, правка `run-as` (пользователь) и `command`.
   Управление: `dinitctl start|stop|status mailnotify` (список всех
   сервисов — `dinitctl list`); автозапуск при
   загрузке — зависимость от загрузочной цепочки дистрибутива или
   `dinitctl enable`. `run-as` сам по себе HOME не выставляет — в файле есть
   `load-options: export-passwd-vars` (HOME/USER из passwd-записи
   пользователя).
4. **Void Linux** (xbps-src): скелет шаблона `packaging/void/template` —
   скопируйте в `srcpkgs/mailnotify/template` дерева void-packages, сборка:
   `./xbps-src pkg mailnotify`. Пакет ставит бинарь + сервисный каталог
   runit (`/etc/sv/mailnotify`). В шаблоне — TODO-комментарии: checksum
   (sha256 tar.gz) и maintainer (void-packages не принимает адреса
   users.noreply.github.com).
5. **Alpine Linux**: два варианта. (1) Статический musl `tar.gz` из
   Releases — `mailnotify_<версия>_linux-x86_64-musl.tar.gz` (arm64 —
   `mailnotify_<версия>_linux-arm64-musl.tar.gz`): полностью статический
   бинарь, рантайм-зависимости не нужны. (2) Сборка из исходников через
   `packaging/alpine/APKBUILD` (abuild: `abuild checksum` заполнит суммы,
   затем `abuild deps` и `abuild` — шаги в шапке файла); пакет кладёт
   openrc-скрипт в `/etc/init.d/mailnotify` (включите `rc-update add
   mailnotify default`). Автозапуск — openrc/runit-скрипты из `packaging/`
   (пункты 1-2 выше). Замечание: glibc tar.gz из Releases на Alpine (musl)
   нативно не работают.
6. **Gentoo**: скелет ebuild `packaging/gentoo/mailnotify-0.7.0.ebuild` —
   файл кладётся в свой overlay (пример категории — app-misc), затем
   `emerge app-misc/mailnotify`. Требования: dev-lang/rust ≥ 1.88 (MSRV
   проекта; rust в Gentoo слотуется по версии), системный OpenSSL. Init —
   openrc-скрипт (`/etc/init.d/mailnotify` + `rc-update add`); на профилях с
   systemd демон запускается user-unit'ом из секции «Автозапуск»
   (`packaging/linux/mailnotify.service`). В ebuild — TODO: сеть/песочница
   Portage для cargo (network-sandbox/vendoring — на решение мейнтейнера) и
   стабилизация KEYWORDS.

> **Тестирование.** Это скелеты/примеры на уровне исходников: на реальных
> системах не проверялись (в CI нет раннеров Alpine/Void/Gentoo) — если
> что-то не так, заведите issue:
> https://github.com/vampiresurviv0r/mailnotify/issues.

#### Сборка из исходников

Проект на Rust (edition 2021). Соберите релиз:

```
cargo build --release
```

Исполняемый файл: `target/release/mailnotify` (на Windows — `.exe`).

> **Windows без MSVC.** Используется toolchain `x86_64-pc-windows-gnu`
> (rustup override). TLS-стек: `rustls` (через `reqwest`) и `schannel`
> (через `native-tls` у криейта `imap`) — оба собираются под GNU без MSVC
> Build Tools. На Windows on ARM нативный таргет — `aarch64-pc-windows-msvc`
> (нужен MSVC Build Tools); gnu-таргет — только для x86_64.

#### Мастер настройки (TUI)

```
mailnotify onboard
```

(либо просто `mailnotify` — если `config.toml` ещё нет, демон автоматически
запустит мастер). Мастер — это TUI-опросник (ratatui + crossterm): каждый шаг
объясняется на выбранном языке, переход на следующий — по **Enter**, выход —
**Esc**.

Шаги:

1. **Язык** — Русский или English (стрелками, Enter — далее).
2. **Режим фильтра** — `whitelist` (уведомлять только из списка) или
   `blacklist` (обо всех, кроме списка).
3. **Токен бота** — введите токен, полученный от @BotFather (вводится скрыто;
   подсказка по созданию бота — на самом шаге).
4. **Почта** — выберите провайдера (mail.ru / gmail / yandex / outlook) или
   `custom` (тогда дополнительно спросит хост и порт); затем ваш email-адрес.
5. **Пароль приложения** — «пароль приложения» почтового провайдера (НЕ
   основной пароль). Вводится скрыто.
6. **Адреса** — для whitelist: отправители, о которых уведомлять; для
   blacklist: адреса, о которых НЕ уведомлять. Через запятую.
7. **Подтверждение** — проверьте сводку; Enter — сохранить `config.toml`
   (с бэкапом старого и атомарной записью) и запустить демон.

#### Ручной config.toml

Скопируйте пример и заполните:

```
cp config.example.toml config.toml
```

Минимальный набор: `[telegram]` с `bot_token` (и опционально `chat_id`),
блок `[[mailboxes]]`, `[filter]`, `[settings]`. На Linux: `chmod 600 config.toml`.
Запуск: `mailnotify [-c путь_к_config.toml]`. Путь по умолчанию: на Windows —
`config.toml` рядом с исполняемым файлом; на Linux —
`$XDG_CONFIG_HOME/mailnotify/config.toml` (фолбэк
`~/.config/mailnotify/config.toml`); на macOS —
`~/Library/Application Support/mailnotify/config.toml`.

#### Автозапуск

**Windows** — скрипт `install-autostart.ps1` регистрирует задачу в Планировщике
задач (Task Scheduler) на запуск при входе в систему. Запустите от имени
пользователя, который будет использовать демон:

```powershell
.\install-autostart.ps1 -ExePath "C:\mailnotify\target\release\mailnotify.exe" -ConfigPath "C:\mailnotify\config.toml"
# удалить задачу:
.\install-autostart.ps1 -Uninstall
```

Через инсталлятор (.exe) автозапуск настраивается чекбоксом на этапе
«Выбор дополнительных задач»: задача `MailNotify` в Планировщике задач (тот
же механизм — Task Scheduler, запуск при входе, без elevation). Uninstaller
удаляет её при удалении, если задачу добавлял инсталлятор. Скрипт
install-autostart.ps1 — ручной вариант (например, для установки из
исходников или с произвольным путём к `config.toml`).

**Linux** — systemd user-unit. Пакет `.deb` ставит его в
`/usr/lib/systemd/user/mailnotify.service`; для tar.gz/сборки из исходников
скопируйте юнит `packaging/linux/mailnotify.service` в
`~/.config/systemd/user/mailnotify.service` (см. «Установка на Linux»).

Мастер настройки (`mailnotify onboard`) интерактивный — сначала один раз
запустите его в терминале, затем включите автозапуск:

```
systemctl --user daemon-reload
systemctl --user enable --now mailnotify
journalctl --user -u mailnotify -f     # смотреть логи
```

Чтобы демон работал и без активного входа в систему, включите linger:
`sudo loginctl enable-linger $USER` — без него после выхода из сессии демон
остановится.

**macOS** — LaunchAgent (`packaging/macos/dev.vampiresurviv0r.mailnotify.plist`;
в tar.gz — под `Library/LaunchAgents/`). Сначала один раз `mailnotify onboard`
в терминале (у launchd нет TTY), затем зарегистрируйте агента:

```
mkdir -p ~/Library/LaunchAgents
install -m644 mailnotify/Library/LaunchAgents/dev.vampiresurviv0r.mailnotify.plist ~/Library/LaunchAgents/
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/dev.vampiresurviv0r.mailnotify.plist
# остановить:
launchctl bootout gui/$(id -u)/dev.vampiresurviv0r.mailnotify
```

bootout не отключает автозапуск (plist в `~/Library/LaunchAgents` подхватится
снова при следующем входе); полное отключение — `launchctl disable
gui/$(id -u)/dev.vampiresurviv0r.mailnotify` или удалите plist (см.
«Установка на macOS»).

### Whitelist/blacklist, папки и пресеты

- **Режим фильтра** (`filter.mode`): `whitelist` (уведомлять только о
  совпавших отправителях; по умолчанию) или `blacklist` (обо всех, КРОМЕ
  совпавших; пустой список = обо всех).
- **Правила записей `filter.senders`**:
  - запись с «@» (или разборная как адрес, напр. «Иван <addr@x.ru>») —
    точное совпадение адреса из заголовка From (без учёта регистра);
  - иначе — подстрока во всём заголовке From (имя или адрес).
  - Внимание: в blacklist подстрочные правила вырезают целые категории
    отправителей (напр. «Рассылка») — для blacklist лучше использовать
    точные адреса.
- **Папки** (`folder`): строка («INBOX») или массив строк
  (`["INBOX", "Social", "Newsletters"]`). Mail.ru раскладывает письма по
  подпапкам — можно наблюдать несколько папок, по одной на блок
  `[[mailboxes]]`.
- **Пресеты провайдеров** (`provider`): `mail.ru`, `gmail`, `yandex`,
  `outlook` дают дефолтный хост; `custom` (или явный `host`) — свой сервер.
  Явный `host`/`port` перекрывает пресет. Порт по умолчанию 993 (IMAP поверх
  SSL).

### Траблшутинг

- **chat_id не определился.** Напишите боту любое сообщение — демон определит
  чат автоматически (пополлинг `getUpdates` с бэк-оффом). Если не помогает —
  задайте `chat_id` явно в `[telegram]`. Ошибка **409 Conflict** означает:
  у бота установлен webhook (лечится `/deleteWebhook` в BotFather) или
  `getUpdates` опрашивает другой клиент (второй демон с тем же токеном).
  Демон печатает крупное предупреждение при автопривязке: если боту раньше
  вас напишет третье лицо, привязка могла уйти в его чат — задавайте `chat_id`
  явно.
- **429 Too Many Requests.** Демон сам ретраит: бэк-офф + `retry_after` из
  ответа Telegram (ограничен сверху 30 секундами). Если 429 повторяются — не
  запускайте второй демон с тем же токеном и проверьте, нет ли шторма писем.
- **Не приходят уведомления.** Проверьте: (1) `filter.mode = whitelist` при
  пустом `senders` — так уведомления не приходят (демон пишет об этом в лог);
  (2) не запущен ли второй экземпляр (лок-файл, демон завершится с кодом 2);
  (3) совпадает ли адрес отправителя с правилами фильтра; (4) лог
  `mailnotify.log`.
- **Где логи и как читать.** Демон пишет в stdout и в файл `log_file`
  (по умолчанию `mailnotify.log`): на Windows относительный путь — от
  каталога запуска (под Task Scheduler рабочий каталог задаёт скрипт
  `install-autostart.ps1`); на Linux — от XDG-каталога состояния
  (`~/.local/state/mailnotify/mailnotify.log`); на macOS — от
  `~/Library/Application Support/mailnotify/mailnotify.log`. Под systemd
  смотрите также журнал юнита: `journalctl --user -u mailnotify -f`. Лог
  содержит PII (см. «Ограничения») и ротируется при старте демона (порог 5 МБ, два архива лог.1/лог.2).
- **Linux: демон не запускается под systemd.** Проверьте: (1) запускался ли
  `mailnotify onboard` в терминале — мастер интерактивный, под systemd он
  вернёт ошибку «нет TTY» (конфиг должен быть создан заранее);
  (2) `sudo loginctl enable-linger $USER` — нужен для работы без сессии;
  (3) журнал — `journalctl --user -u mailnotify`; (4) в ошибке про лок-файл
  указан путь: на Linux это `$XDG_RUNTIME_DIR/mailnotify-daemon.lock`
  (фолбэк `~/.cache/mailnotify/`), на macOS —
  `~/Library/Caches/mailnotify/mailnotify-daemon.lock` — удалите файл, если
  процесс мёртв.
- **macOS: бинарь заблокирован / не запускается.** Бинарь не подписан: при
  скачивании через браузер ставится атрибут `com.apple.quarantine` — снимите
  его командой `xattr -dr com.apple.quarantine <путь>/mailnotify` (или
  System Settings → Privacy & Security → «Открыть в любом случае»). Для
  x86_64-сборки на Apple Silicon нужен Rosetta 2:
  `softwareupdate --install-rosetta`.
- **macOS: демон не запускается / перезапускается под launchd.** Проверьте:
  (1) запускался ли `mailnotify onboard` в терминале (у launchd нет TTY —
  без `config.toml` агент попадает в цикл перезапусков каждые 10 секунд);
  (2) состояние агента — `launchctl print
  gui/$(id -u)/dev.vampiresurviv0r.mailnotify`; (3) в ошибке про лок-файл
  указан путь: на macOS это `~/Library/Caches/mailnotify/mailnotify-daemon.lock`
  — удалите файл, если процесс мёртв.
- **Апгрейд с 0.1.0.** Не запускайте старую и новую версии одновременно на
  одной машине: лок-файл новой версии двухстрочный (PID + путь к конфигу),
  старый демон его не распарсит и может счесть лок устаревшим. Обновляйтесь
  с остановленным демоном.
- **Firewall/прокси.** Демону нужен исходящий доступ к IMAP-серверу (порт
  993) и к Telegram Bot API (HTTPS, порт 443). Прокси для IMAP не
  поддерживается — при блокировке откройте прямой доступ.
- **Telegram заблокирован в вашей стране.** Если `api.telegram.org`
  недоступен из вашей сети (например, Telegram заблокирован в России),
  уведомления до бота не дойдут: демон сделает до 3 попыток с паузами (при устойчивом 429 — до 5),
  запишет ошибку в лог и пойдёт дальше. Письмо останется непрочитанным на
  сервере (в почтовом клиенте оно будет видно), но повторно уведомление о
  нём не придёт — прогресс чтения уже сдвинут. Обходной путь: запустите
  демон через локальный прокси — задайте переменную окружения `HTTPS_PROXY`
  (например, `http://127.0.0.1:порт` вашего VPN-клиента) и перезапустите
  демон; HTTP-клиент Telegram уважает эту переменную. Для IMAP прокси не
  поддерживается (почта обычно не блокируется). Учтите: при прокси трафик
  до Telegram пойдёт через прокси-клиент.
- **Токен утёк.** BotFather → `/revoke`, затем обновите `bot_token` в
  `config.toml` и перезапустите демон.

### FAQ

- **Почта покидает компьютер?** Нет. Демон подключается к IMAP-серверу и
  Telegram API напрямую с вашей машины; посредников нет.
- **Нужен ли сервер/VPS?** Нет. Демон работает на вашем ПК; бот создаётся
  через @BotFather бесплатно.
- **Можно несколько ящиков?** Да: сколько угодно блоков `[[mailboxes]]`
  (разные ящики или разные папки одного).
- **Можно использовать основной пароль почты?** Нет — только «пароль
  приложения» (см. выше).
- **Как отвязаться от бота?** Удалите задачу автозапуска, остановите демон и
  отзовите токен в BotFather (`/revoke` или удаление бота через /deletebot).

### Ограничения и безопасность

- **Outlook.** Личные аккаунты Microsoft с сентября 2024 не принимают basic
  auth (пароль) — только XOAUTH2, который `mailnotify` не поддерживает.
  Пресет `outlook` может не удаться для личных аккаунтов (корпоративные
  аккаунты с включённым basic auth — да). При выборе Outlook демон печатает
  предупреждение.
- **PII в логах и в чате.** Лог содержит отправителей и темы писем и
  **ротируется при старте демона** (порог 5 МБ, два архива лог.1/лог.2).
  Кроме того,
  превью письма (~300 символов текста по умолчанию) уходит в чат бота: при
  ошибочной привязке (см. предупреждение про `chat_id` выше) это утечка PII в
  чат третьего лица.
- **Файлы состояния/секретов.** `config.toml` (токен, пароли),
  `mailnotify-state.json` (прогресс чтения), `*.log`, бэкапы `*.toml.bak` —
  в `.gitignore`, в репозиторий не попадают. На Linux держите права 0600.
- **chat_id и автопривязка.** Если `chat_id` не задан в `[telegram]`, демон
  определяет его через getUpdates, **привязываясь только к последнему
  private-чату** (группы/каналы игнорируются). Пока чат не определён,
  уведомления пропускаются (пишется в лог), а прогресс чтения ящика при этом
  сдвигается — письма, пришедшие в этот промежуток, повторно не уведомятся.
  **Чтобы не потерять уведомления и не привязаться не к тому чату, задайте
  `chat_id` явно в конфиге.**
- **Фильтр — не аутентификация отправителя.** Фильтр отправителей
  (whitelist/blacklist) сверяется с заголовком `From`, который легко
  подделать — это свойство самой почты, а не ошибка mailnotify.
  Не полагайтесь на фильтр как на средство безопасности; это удобный инструмент
  для отбора уведомлений.
- **UIDVALIDITY.** Если сервер не возвращает UIDVALIDITY, демон деградирует с
  предупреждением (дедупликация может быть неточной), а не уходит в
  бесконечное переподключение.
- **IDLE.** Если сервер не поддерживает IDLE, воркер деградирует до
  периодического поллинга (каждые 60 сек), а не в бесконечный цикл
  переподключений.
- **Огромные письма.** Фетч письма ограничен: превью берётся частичным
  фетчем; полный фетч — только если письмо укладывается в бюджет
  (иначе превью помечается как обрезанное). Защита от DoS.
- **Сборки для Linux/macOS/Windows/BSD.** Linux-пакеты — x86_64 + arm64
  (aarch64), собраны на Ubuntu 24.04 (glibc 2.39): на старых дистрибутивах
  (glibc < 2.35 — Ubuntu 20.04, Debian 11) могут не запуститься; для них —
  сборка из исходников. Также в релизе — полностью статические musl-сборки
  (x86_64 + arm64, `*_linux-*-musl.tar.gz`): без рантайм-зависимостей,
  работают на любом Linux, включая Alpine. macOS-сборки (arm64 + кросс-сборка
  x86_64) делаются в CI на macos-latest. Windows: нативный arm64 — zip-архив
  в Releases (бинарь + install-autostart.ps1 + документация) и ARM64-инсталлятор
  (публикуется вручную мейнтейнером); x64-инсталлятор тоже в Releases
  (публикуется вручную мейнтейнером). Для Arch Linux —
  PKGBUILD (`packaging/arch/PKGBUILD`) или сборка из исходников (см.
  «Arch Linux и дистрибутивы на его базе»). BSD (FreeBSD/OpenBSD/NetBSD) —
  только исходники: BSD-раннеров в CI нет, BSD-бинарников в релизе нет
  (см. «BSD (FreeBSD / OpenBSD / NetBSD)»).

### Структура проекта

```
src/
  main.rs        — точка входа, CLI (демон/onboard), цикл отправки
  config.rs      — загрузка и проверка config.toml (провайдеры, фильтр)
  filter.rs      — фильтр отправителей (whitelist/blacklist)
  imap_mail.rs   — IMAP-воркеры (IDLE/поллинг, фетч, дедупликация)
  render.rs      — разбор письма (MIME) и превью
  notify.rs      — форматирование уведомления (Telegram HTML)
  state.rs       — персистентный прогресс чтения (last_uid/uidvalidity)
  telegram.rs    — клиент Telegram Bot API (sendMessage, getUpdates)
  onboard.rs     — TUI-мастер настройки (ratatui + crossterm)
config.example.toml — пример конфига демона
install-autostart.ps1 — регистрация автозапуска в Windows
packaging/linux/mailnotify.service — systemd user-unit для Linux
packaging/macos/dev.vampiresurviv0r.mailnotify.plist — LaunchAgent для macOS
packaging/arch/PKGBUILD — пакет для Arch Linux (сборка из исходников)
packaging/bsd/ — BSD: пример rc.d-скрипта + скелетоны портов (FreeBSD/OpenBSD/NetBSD)
packaging/openrc/mailnotify — пример openrc-скрипта (Alpine/Gentoo/Artix)
packaging/runit/ — runit-скрипты сервиса (run + log/run; Void/Alpine/Artix)
packaging/dinit/mailnotify — файл сервиса dinit
packaging/void/template — скелет xbps-src-шаблона (Void Linux)
packaging/alpine/APKBUILD — скелет APKBUILD (Alpine, сборка из исходников)
packaging/gentoo/mailnotify-0.7.0.ebuild — скелет ebuild (Gentoo, overlay)
```

### Тесты

```
cargo test
```

---

## English

### What is this and how it works

`mailnotify` is an open-source connector **"any mail → Telegram bot"**: a
daemon on your computer watches your IMAP mailbox and sends you a
notification about new mail in Telegram through your own bot.

Platforms: Windows, Linux, macOS, BSD (FreeBSD / OpenBSD / NetBSD — source-level
support).

- Connects to your mailbox over IMAP (provider presets **mail.ru, gmail,
  yandex, outlook** or any custom server — `custom`).
- Filters mail by sender list (**whitelist** or **blacklist**).
- Sends a notification about new mail (sender, subject, text preview) to your
  chat with the Telegram bot.

**Everything happens on your computer.** The daemon connects to the mail
server and to the Telegram Bot API directly from your machine — your mail
never leaves your computer and goes through no third-party servers. You
create the bot yourself via @BotFather — it is free and there is nothing to
host: the "own bot" model was chosen instead of a shared hub so that no user
needs a server.

How it works:

1. Create a bot via @BotFather and get a token (steps below).
2. Run `mailnotify onboard` (or just `mailnotify` — if there is no
   `config.toml` yet, the wizard starts automatically).
3. The daemon watches your IMAP mailbox and sends notifications about new
   mail to your chat.

Secrets (bot token, mailbox passwords) are masked in logs and debug output.

### How to create a bot (BotFather, step by step)

1. Open **@BotFather** in Telegram — the official bot for creating bots.
2. Send the **/newbot** command.
3. Enter the **bot name** — the display name (anything you like).
4. Enter the **username** — a unique name ending in `bot`
   (e.g. `my_mail_notify_bot`).
5. BotFather replies with the **bot token** — a string like
   `123456789:AAH...`. Copy it.
6. Recommended: send **/deleteWebhook** to @BotFather — so that
   automatic `chat_id` detection via `getUpdates` does not hit a 409.

What to do with the token: enter it in the setup wizard
(`mailnotify onboard`) or put it in `config.toml` in the `[telegram]` block
(`bot_token`).

**Token security:**

- **Never publish the token** (in chats, repositories, screenshots). Anyone
  holding the token can read the bot's entire conversation via `getUpdates`
  and send messages to the chat.
- **On leak** — BotFather → `/revoke`: the old token stops working, issue a
  new one.
- `config.toml` is in `.gitignore` — do not commit it. On Linux set the
  permissions `chmod 600 config.toml` (the wizard does it for you).
- **One token = one daemon instance.** A second daemon with the same token
  will poll `getUpdates` and get a 409 Conflict (plus the daemon is
  protected by a lock file against a second instance on the same machine).

### How to get an app password

**Your main mail password will NOT work** — IMAP access requires an
**app password**. It can be revoked at any time without changing your main
password.

- **Mail.ru**: [id.mail.ru](https://id.mail.ru) → "Security" →
  "App passwords" → create a password for a mail client.
- **Gmail**: Google Account → "Security" → enable "2-Step Verification"
  (without it there are no app passwords) → "App passwords". Additionally,
  enable IMAP in Gmail web: "Settings" → "Forwarding and POP/IMAP" →
  "Enable IMAP".
- **Yandex**: Yandex ID ([id.yandex.ru](https://id.yandex.ru)) →
  "Security" → "App passwords". Also allow IMAP access in your mail
  settings.
- **Outlook/Hotmail**: ⚠️ honest warning — Microsoft personal accounts since
  September 2024 do not accept basic auth (password) — only XOAUTH2, which
  `mailnotify` does not support. The `outlook` preset may not work for
  personal accounts. Corporate accounts with basic auth enabled — yes.
- **Custom IMAP**: the host and port are provided by your mail provider or
  hosting (typically something like `imap.example.com`, port 993, TLS).
  Example block:

  ```toml
  [[mailboxes]]
  name = "work"
  provider = "custom"
  host = "imap.example.com"
  port = 993
  username = "user@example.com"
  password = "APP_PASSWORD"
  ```

### Install and run

#### Install via installer (.exe)

Ready-made installer: `mailnotify-setup-<version>.exe` — download from GitHub
Releases: https://github.com/vampiresurviv0r/mailnotify/releases/latest
(installer build scripts are not part of the repository).

Per-user install, no UAC; default directory —
`%LOCALAPPDATA%\Programs\mailnotify` (changeable). The wizard:

1. **Language** — Русский or English.
2. **Welcome** — a short description of the daemon.
3. **Destination location**.
4. **Additional tasks** — "Run MailNotify at system login (autostart)"
   checkbox, off by default.
5. **Install** → an offer to star the project on GitHub (appears once the
   repository is created) → the finish page with the "Launch MailNotify"
   checkbox (checked by default).

The daemon is a console application: on the first launch (if there is no
`config.toml` yet) the setup wizard opens; the daemon window is visible.

Uninstall: the uninstaller (Settings → "Apps and features") removes the
autostart task only if it was added by the installer. `config.toml`, the
state file and logs are NOT touched during install/uninstall.

> **SmartScreen.** The installer is not code-signed: Windows may show
> "Windows protected your PC… Unknown publisher" — click "More info" →
> "Run anyway".

> **Windows on ARM.** There is a native ARM64 installer
> `mailnotify-setup-<version>-arm64.exe` (in GitHub Releases, published
> manually by the maintainer); the x64 installer also works on ARM Windows —
> via Prism emulation. The portable option is the archive
> `mailnotify_<version>_windows-arm64.zip` (binary + docs +
> install-autostart.ps1): extract it anywhere and run
> `mailnotify.exe` — on the first launch (if there is no `config.toml` next
> to the executable yet) the setup wizard opens. In the zip variant autostart
> is set up with the `install-autostart.ps1` script from the archive (see "Autostart").

#### Install on Linux (.deb / tar.gz)

Ready-made packages are in GitHub Releases:
https://github.com/vampiresurviv0r/mailnotify/releases/latest (x86_64 + arm64).

> **Minimum system:** Ubuntu 22.04+ / Debian 12+ (glibc ≥ 2.35), x86_64/arm64.
> The packages are built on an Ubuntu 24.04 runner (glibc 2.39): on older
> distributions the binary may fail to start (`GLIBC_2.xx not found`) — build
> from source for those. The daemon needs the system OpenSSL (`libssl3`; on
> Ubuntu 24.04 the package is called `libssl3t64`) — the `.deb` pulls it in
> as a dependency; for `tar.gz` install it yourself:
> `sudo apt install libssl3`.

There are also packages for arm64 (aarch64 — Raspberry Pi, ARM servers, etc.):
`.deb` (`mailnotify_<version>_arm64.deb`) and `tar.gz`
(`mailnotify_<version>_linux-arm64.tar.gz`); the requirements are the same as
x86_64: Ubuntu 22.04+/Debian 12+ arm64, system OpenSSL (`libssl3`).

There are also fully static **musl** `tar.gz` builds — no runtime dependencies
(OpenSSL is built in), they run on any Linux distribution including Alpine:
`mailnotify_<version>_linux-x86_64-musl.tar.gz` and
`mailnotify_<version>_linux-arm64-musl.tar.gz`. Install them like the regular
tar.gz (commands below); OpenSSL is rebuilt with every release.

**.deb** (recommended):

```
sudo apt install ./mailnotify_0.7.0_amd64.deb
```

The package installs `/usr/bin/mailnotify`, the systemd user-unit
(`/usr/lib/systemd/user/mailnotify.service`) and documentation
(`/usr/share/doc/mailnotify/`). After install/upgrade, reload the unit index:
`systemctl --user daemon-reload`.

**tar.gz** (portable). Archive layout: `bin/mailnotify`,
`share/doc/mailnotify/README.md`, `share/doc/mailnotify/LICENSE`,
`lib/systemd/user/mailnotify.service`:

```
tar -xzf mailnotify_0.7.0_linux-x86_64.tar.gz
# binary — into a directory in PATH (e.g. ~/.local/bin):
install -Dm755 mailnotify/bin/mailnotify ~/.local/bin/mailnotify
# (or system-wide: sudo install -Dm755 mailnotify/bin/mailnotify /usr/local/bin/mailnotify)
# if ~/.local/bin is not in PATH — add it (and re-login):
echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.bashrc
# systemd user-unit (without root — into the home directory):
mkdir -p ~/.config/systemd/user
install -m644 mailnotify/lib/systemd/user/mailnotify.service ~/.config/systemd/user/
# (or system-wide: sudo install -Dm644 mailnotify/lib/systemd/user/mailnotify.service /usr/lib/systemd/user/)
# NOTE: the unit from the archive expects /usr/bin/mailnotify — if the binary
# was installed elsewhere (e.g. ~/.local/bin), open the unit and fix ExecStart
# to your installation path.
systemctl --user daemon-reload
```

> **Without systemd.** On distributions without systemd (Devuan, Alpine, WSL
> without the systemd subsystem) the `.deb` installs fine, but the user-unit
> is dead weight — run the daemon manually or set up autostart with your
> init system (openrc/runit/dinit — see "Other init systems and
> distributions").

After installing, run the setup wizard once in a terminal (`mailnotify
onboard` — see "Setup wizard"), then set up autostart (see "Autostart").

**Where config/state/log live on Linux** (XDG standard):

- config — `$XDG_CONFIG_HOME/mailnotify/config.toml` (fallback
  `~/.config/mailnotify/config.toml`);
- state file and log — `$XDG_STATE_HOME/mailnotify/` (fallback
  `~/.local/state/mailnotify/`): `mailnotify-state.json` and `mailnotify.log`.

Relative `log_file`/`state_file` in the config resolve on Linux and macOS
from the per-user state directory (Linux — XDG, macOS —
`~/Library/Application Support`; not from the launch directory). The config
path can be overridden: `mailnotify -c <path>`.

#### Install on macOS (tar.gz)

Ready-made packages are in GitHub Releases:
https://github.com/vampiresurviv0r/mailnotify/releases/latest. Check your
architecture with `uname -m` (`arm64` — Apple Silicon, `x86_64` — Intel).

> **Minimum system:** macOS 12+.

```
# extract the tar.gz for your architecture (e.g. arm64):
tar -xzf mailnotify_0.7.0_macos-arm64.tar.gz
# binary — into a directory in PATH (on Apple Silicon writing to
# /usr/local/bin usually requires sudo):
sudo install -Dm755 mailnotify/bin/mailnotify /usr/local/bin/mailnotify
# (or per-user without sudo: install -Dm755 mailnotify/bin/mailnotify ~/.local/bin/mailnotify
#  — then fix ProgramArguments in the plist to your path, see below)
# setup wizard — ONCE in a terminal (launchd has no TTY):
mailnotify onboard
# autostart — LaunchAgent (file from the archive):
mkdir -p ~/Library/LaunchAgents
install -m644 mailnotify/Library/LaunchAgents/dev.vampiresurviv0r.mailnotify.plist ~/Library/LaunchAgents/
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/dev.vampiresurviv0r.mailnotify.plist
# stop the agent (temporary unload):
launchctl bootout gui/$(id -u)/dev.vampiresurviv0r.mailnotify
```

The LaunchAgent from the archive expects `/usr/local/bin/mailnotify` — if the
binary was installed elsewhere (e.g. `~/.local/bin/mailnotify`), fix
`ProgramArguments` in the plist before bootstrap (like the note in the Linux
systemd unit).

> **Order matters:** first `mailnotify onboard`, then `bootstrap`. launchd has
> no crash-loop protection (no analog of systemd StartLimitBurst): without
> `config.toml` the daemon tries to start the interactive wizard, fails, and
> KeepAlive restarts it every 10 seconds. Stop — `bootout` (see above); note:
> bootout does NOT disable autostart — a plist in `~/Library/LaunchAgents` is
> picked up again on the next login; full disable —
> `launchctl disable gui/$(id -u)/dev.vampiresurviv0r.mailnotify` or remove
> the plist.

> **Gatekeeper/Rosetta.** The binary is not code-signed: when downloaded via
> a browser, macOS may block the first launch (see Troubleshooting). The
> x86_64 build on Apple Silicon needs Rosetta 2:
> `softwareupdate --install-rosetta`.

**Where config/state/log live on macOS** (native paths):

- config — `~/Library/Application Support/mailnotify/config.toml` (priority —
  `$XDG_CONFIG_HOME/mailnotify/config.toml`, if set and absolute);
- state file and log — in the same directory (single storage location):
  `mailnotify-state.json` and `mailnotify.log`;
- lock file — `~/Library/Caches/mailnotify/mailnotify-daemon.lock`.

`~/Library` is per-user (0700 by default) — protection of config/state/log
from other local users is preserved. The daemon writes the working log itself
(launchd's StandardOutPath/StandardErrorPath are not set — launchd does not
expand `~` in them; pre-start messages and panics never reach the file). Log
timestamps — UTC (the timezone is not detected on unix).

#### Arch Linux and distributions based on it

1. **tar.gz** works out of the box (Arch is compatible — glibc back-compat):
   install the binary and run it as described above; only the system OpenSSL
   is required: `sudo pacman -S openssl`.
2. **Package from source** — PKGBUILD in the repository
   (`packaging/arch/PKGBUILD`, builds the release tag `v<pkgver>` from
   GitHub):

   ```
   # from a clean directory — makepkg creates ./src and ./pkg in the CWD:
   mkdir -p ~/mailnotify-build && cd ~/mailnotify-build
   makepkg -p <path-to-repo>/packaging/arch/PKGBUILD -si
   ```

   makedepends (`cargo`) is installed automatically. On every release, keep
   `pkgver` in sync with the version in Cargo.toml.

#### BSD (FreeBSD / OpenBSD / NetBSD)

Source-level support: there are no ready-made BSD binaries (there are no BSD
runners in CI), but the code uses standard unix mechanisms (XDG paths,
SIGTERM, `ps -p <pid>` for PID checks) — no separate BSD branches are needed.

1. Install Rust and OpenSSL (check your system's pkg/ports for the actual
   names/versions):
   - FreeBSD: `pkg install rust openssl` (lang/rust + security/openssl);
   - OpenBSD: `pkg_add rust` (binary lang/rust packages exist); OpenSSL is in
     the base — it is LibreSSL (OpenBSD 7.7 — 4.1.0; openssl-sys 0.9.x
     supports LibreSSL 3.5–4.4.x and OpenSSL 1.0.2–4.x; on older 7.x it may
     be < 3.5 — in that case install OpenSSL: `pkg_add openssl`);
   - NetBSD: `pkgin install rust` (pkgsrc, lang/rust); OpenSSL is in the base
     (fallback: pkgsrc security/openssl + buildlink3.mk).
2. Build and install (put the binary into a directory from PATH):

   ```
   cargo build --release --locked
   install -Dm755 target/release/mailnotify ~/.local/bin/mailnotify
   # (or system-wide: sudo install -Dm755 target/release/mailnotify /usr/local/bin/mailnotify)
   ```

   Rust ≥ 1.88 is required (`rust-version` in Cargo.toml — the maximum
   rust-version of the pinned dependency versions).

3. Paths and permissions — the same as on Linux (XDG): config
   `~/.config/mailnotify/config.toml` (keep the permissions 0600: `chmod 600`;
   the example is `config.example.toml` in the repository), state/log —
   `~/.local/state/mailnotify/`, lock file — `~/.cache/mailnotify/`
   (XDG_RUNTIME_DIR is usually not set on BSD — the per-user `~/.cache`
   fallback kicks in).
4. First run: `mailnotify onboard` ONCE in a terminal (rc.d/cron have no TTY —
   the wizard won't start there).
5. Autostart (the main way — cron as your own user: the daemon does not fork
   to the background, and rc.d scripts run as root):
   - **recommended — cron**: a `@reboot /path/to/mailnotify` line in your
     user's `crontab -e` (HOME is set under cron — the daemon runs as your
     user, config/state/log in its own XDG directories);
   - **system-wide — rc.d** (optional): examples in `packaging/bsd/` —
     `mailnotify.rcd` (FreeBSD/NetBSD: daemon(8) wrapper + pidfile; on
     NetBSD there is no daemon(8) in base — see the comment in the file) and
     `mailnotify.rcd.openbsd` (OpenBSD: rc.subr idiom, rc_bg=YES).
     **NOTE:** rc.d runs as root — the daemon will run as root too, its
     config/state/log will end up in the root directories
     (`/root/.config/...`, `/root/.local/state/...`), and the user's
     `mailnotify onboard` won't find that config; per-user via rc.d cannot be
     promised blindly (`${name}_user`/`daemon_user` keep the invoking
     environment with HOME=root). For a user-level daemon, cron @reboot is
     simpler and safer.

Port skeletons for all three systems (FreeBSD ports, OpenBSD ports, pkgsrc) —
in `packaging/bsd/`: these are skeletons — before submitting to ports, check
the comments in the files.

> **Testing.** The support was not verified on real BSD hardware/VM (there are
> no BSD runners in CI) — if something is off, open an issue:
> https://github.com/vampiresurviv0r/mailnotify/issues. DragonFly BSD —
> likely works (FreeBSD heritage), but was not tested.

#### Other init systems and distributions (openrc, runit, dinit, Alpine, Gentoo, Void)

The daemon runs in the foreground (it does not daemonize itself) — it suits
any supervisor: openrc (Alpine/Gentoo/Artix), runit (Void/Alpine/Artix),
dinit (Chimera Linux/Artix/antiX). Config/state/log are per-user (XDG:
`~/.config/mailnotify/config.toml`, `~/.local/state/mailnotify/`): in all
examples the service user is a placeholder (`mailnotify`); edit the variables
at the top of the files (`command_user`/`user`/`run-as` and the binary
paths). Runtime dependency of the glibc builds — the system OpenSSL (Linux:
imap → native-tls → openssl-sys); the static musl builds have no runtime
dependencies (OpenSSL is built in). `mailnotify onboard` is run ONCE
manually as the service-owner user (the wizard needs a TTY — supervisors do
not have one). The scripts in the repository are stored without the execute
bit (Windows) — after copying run `chmod 755`.

1. **openrc** (Alpine/Gentoo/Artix): `packaging/openrc/mailnotify` →
   `/etc/init.d/mailnotify`, edit `command_user` (user) and `command`
   (binary path), enable: `rc-update add mailnotify default`; control:
   `rc-service mailnotify start|stop|status`. openrc runs services as root —
   `command_user` drops the daemon to the user, and start-stop-daemon (the
   openrc implementation) sets HOME from the user's passwd entry
   (start-stop-daemon.openrc(8)). The daemon writes its own log to
   `~/.local/state/mailnotify/`.
2. **runit** (Void/Alpine/Artix): create the `/etc/sv/mailnotify` directory,
   copy `packaging/runit/run` → `/etc/sv/mailnotify/run` and
   `packaging/runit/log/run` → `/etc/sv/mailnotify/log/run` (+ `chmod 755`),
   edit `user`/`home`/`bin` at the top of `run`. Enable (Void): `ln -s
   /etc/sv/mailnotify /var/service/`; control: `sv up|down|restart|status
   mailnotify`. `chpst -u` changes only uid/gid (chpst(8)) — HOME/XDG_* are
   set explicitly in `run`. Create the log directory upfront: `install -d
   -m 700 -o root -g root /var/log/mailnotify` — the logs contain PII
   (mail subjects/senders), the directory must not be readable by other
   users. Logs — `svlogd -tt` into `/var/log/mailnotify` with automatic
   rotation (parameters — the `config` file in the log directory,
   svlogd(8)).
3. **dinit** (Chimera Linux/Artix/antiX): `packaging/dinit/mailnotify` →
   `/etc/dinit.d/mailnotify`, edit `run-as` (user) and `command`. Control:
   `dinitctl start|stop|status mailnotify` (list all services —
   `dinitctl list`); autostart at boot — a
   dependency on the distribution's boot chain or `dinitctl enable`.
   `run-as` does not set HOME by itself — the file has
   `load-options: export-passwd-vars` (HOME/USER from the user's passwd
   entry).
4. **Void Linux** (xbps-src): the template skeleton `packaging/void/template`
   — copy it into `srcpkgs/mailnotify/template` of the void-packages tree,
   build: `./xbps-src pkg mailnotify`. The package installs the binary + the
   runit service directory (`/etc/sv/mailnotify`). The template has
   TODO-comments: checksum (sha256 of the tar.gz) and maintainer
   (void-packages does not accept users.noreply.github.com addresses).
5. **Alpine Linux**: two options. (1) The static musl `tar.gz` from
   Releases — `mailnotify_<version>_linux-x86_64-musl.tar.gz` (arm64 —
   `mailnotify_<version>_linux-arm64-musl.tar.gz`): fully static binary, no
   runtime dependencies. (2) Build from source via
   `packaging/alpine/APKBUILD` (abuild: `abuild checksum` fills the sums,
   then `abuild deps` and `abuild` — steps in the file header); the package
   puts the openrc script into `/etc/init.d/mailnotify` (enable with
   `rc-update add mailnotify default`). Autostart — the openrc/runit
   scripts from `packaging/` (items 1-2 above). Note: the glibc tar.gz from
   Releases do not work natively on Alpine (musl).
6. **Gentoo**: the ebuild skeleton `packaging/gentoo/mailnotify-0.7.0.ebuild`
   — the file goes into your own overlay (example category — app-misc), then
   `emerge app-misc/mailnotify`. Requirements: dev-lang/rust ≥ 1.88 (the
   project's MSRV; rust in Gentoo is slotted by version), the system
   OpenSSL. Init — the openrc script (`/etc/init.d/mailnotify` +
   `rc-update add`); on systemd profiles the daemon is started by the
   user-unit from the "Autostart" section
   (`packaging/linux/mailnotify.service`). The ebuild has TODOs: Portage
   sandbox/network for cargo (network-sandbox/vendoring — the maintainer's
   decision) and KEYWORDS stabilization.

> **Testing.** These are skeletons/examples at the source level: they were
> not verified on real systems (there are no Alpine/Void/Gentoo runners in
> CI) — if something is off, open an issue:
> https://github.com/vampiresurviv0r/mailnotify/issues.

#### Build from source

The project is Rust (edition 2021). Build a release:

```
cargo build --release
```

Binary: `target/release/mailnotify` (`.exe` on Windows).

> **Windows without MSVC.** Uses the `x86_64-pc-windows-gnu` toolchain (rustup
> override). TLS stack: `rustls` (via `reqwest`) and `schannel` (via
> `native-tls` in the `imap` crate) — both build under GNU without MSVC Build
> Tools. On Windows on ARM the native target is `aarch64-pc-windows-msvc`
> (MSVC Build Tools required); the gnu target is x86_64-only.

#### Setup wizard (TUI)

```
mailnotify onboard
```

(or just `mailnotify` — if there is no `config.toml` yet, the daemon starts
the wizard automatically). The wizard is a TUI questionnaire (ratatui +
crossterm): each step is explained in the chosen language, advance with
**Enter**, quit with **Esc**.

Steps:

1. **Language** — Русский or English (arrows to select, Enter to continue).
2. **Filter mode** — `whitelist` (notify only about listed senders) or
   `blacklist` (about everyone except the list).
3. **Bot token** — enter the token received from @BotFather (entered hidden;
   the step itself shows how to create a bot).
4. **Mail** — pick a provider (mail.ru / gmail / yandex / outlook) or
   `custom` (then it also asks for host and port); then your email address.
5. **App password** — your mail provider's "app password" (NOT your main
   password). Entered hidden.
6. **Addresses** — for whitelist: senders to notify about; for blacklist:
   addresses NOT to notify about. Comma-separated.
7. **Confirmation** — review the summary; Enter — save `config.toml`
   (with a backup of the old one and an atomic write) and start the daemon.

#### Manual config.toml

Copy the example and fill it in:

```
cp config.example.toml config.toml
```

Minimal set: `[telegram]` with `bot_token` (and optionally `chat_id`),
a `[[mailboxes]]` block, `[filter]`, `[settings]`. On Linux:
`chmod 600 config.toml`. Run: `mailnotify [-c path/to/config.toml]`.
Default path: on Windows — `config.toml` next to the executable; on Linux —
`$XDG_CONFIG_HOME/mailnotify/config.toml` (fallback
`~/.config/mailnotify/config.toml`); on macOS —
`~/Library/Application Support/mailnotify/config.toml`.

#### Autostart

**Windows** — the `install-autostart.ps1` script registers a Task Scheduler
task to run on login. Run it as the user who will use the daemon:

```powershell
.\install-autostart.ps1 -ExePath "C:\mailnotify\target\release\mailnotify.exe" -ConfigPath "C:\mailnotify\config.toml"
# remove the task:
.\install-autostart.ps1 -Uninstall
```

Via the installer (.exe), autostart is configured by a checkbox on the
"Select Additional Tasks" step: a `MailNotify` Task Scheduler task (the same
mechanism — Task Scheduler, run at logon, no elevation). The uninstaller
removes it on uninstall if the installer added the task. The
install-autostart.ps1 script remains the manual option (e.g. for source
builds or a custom `config.toml` path).

**Linux** — systemd user-unit. The `.deb` package installs it to
`/usr/lib/systemd/user/mailnotify.service`; for tar.gz/source builds, copy
the `packaging/linux/mailnotify.service` unit to
`~/.config/systemd/user/mailnotify.service` (see "Install on Linux").

The setup wizard (`mailnotify onboard`) is interactive — run it once in a
terminal first, then enable autostart:

```
systemctl --user daemon-reload
systemctl --user enable --now mailnotify
journalctl --user -u mailnotify -f     # watch the logs
```

To keep the daemon running without an active login session, enable linger:
`sudo loginctl enable-linger $USER` — without it, the daemon stops when you
log out.

**macOS** — LaunchAgent
(`packaging/macos/dev.vampiresurviv0r.mailnotify.plist`; in the tar.gz — under
`Library/LaunchAgents/`). First run `mailnotify onboard` once in a terminal
(launchd has no TTY), then register the agent:

```
mkdir -p ~/Library/LaunchAgents
install -m644 mailnotify/Library/LaunchAgents/dev.vampiresurviv0r.mailnotify.plist ~/Library/LaunchAgents/
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/dev.vampiresurviv0r.mailnotify.plist
# stop:
launchctl bootout gui/$(id -u)/dev.vampiresurviv0r.mailnotify
```

bootout does not disable autostart (a plist in `~/Library/LaunchAgents` is
picked up again on the next login); full disable — `launchctl disable
gui/$(id -u)/dev.vampiresurviv0r.mailnotify` or remove the plist (see
"Install on macOS").

### Whitelist/blacklist, folders and presets

- **Filter mode** (`filter.mode`): `whitelist` (notify only about matching
  senders; the default) or `blacklist` (about everyone EXCEPT matching ones;
  empty list = about everyone).
- **`filter.senders` entry rules**:
  - an entry containing "@" (or parseable as an address, e.g.
    "Ivan <addr@x.ru>") — exact match of the From address (case-insensitive);
  - otherwise — a substring of the whole From header (name or address).
  - Warning: in blacklist, substring rules cut out whole sender categories
    (e.g. "Newsletter") — for blacklist, prefer exact addresses.
- **Folders** (`folder`): a string ("INBOX") or an array of strings
  (`["INBOX", "Social", "Newsletters"]`). Mail.ru sorts mail into subfolders —
  you can watch several folders, one per `[[mailboxes]]` block.
- **Provider presets** (`provider`): `mail.ru`, `gmail`, `yandex`,
  `outlook` supply the default host; `custom` (or an explicit `host`) —
  your own server. An explicit `host`/`port` overrides the preset. The port
  defaults to 993 (IMAP over SSL).

### Troubleshooting

- **chat_id was not resolved.** Message the bot anything — the daemon
  resolves the chat automatically (`getUpdates` polling with back-off). If
  that does not help — set `chat_id` explicitly in `[telegram]`. A **409
  Conflict** error means: the bot has a webhook (fix with `/deleteWebhook` in
  BotFather) or `getUpdates` is polled by another client (a second daemon
  with the same token). The daemon prints a prominent warning on automatic
  binding: if a third party messages the bot before you, the binding may go
  to their chat — set `chat_id` explicitly.
- **429 Too Many Requests.** The daemon retries on its own: back-off +
  `retry_after` from the Telegram response (capped at 30 seconds). If 429s
  persist — do not run a second daemon with the same token, and check for a
  storm of mail.
- **No notifications arrive.** Check: (1) `filter.mode = whitelist` with an
  empty `senders` — then no notifications come (the daemon logs it);
  (2) whether a second instance is running (lock file, the daemon exits with
  code 2); (3) whether the sender address matches the filter rules;
  (4) the `mailnotify.log` log.
- **Where are the logs and how to read them.** The daemon writes to stdout
  and to the `log_file` (default `mailnotify.log`): on Windows a relative
  path resolves from the launch directory (under Task Scheduler the working
  directory is set by the `install-autostart.ps1` script); on Linux — from
  the XDG state directory (`~/.local/state/mailnotify/mailnotify.log`); on
  macOS — from `~/Library/Application Support/mailnotify/mailnotify.log`.
  Under systemd also watch the unit journal:
  `journalctl --user -u mailnotify -f`. The log contains PII (see
  "Limitations"); it is rotated at daemon start (5 MB threshold, two archives log.1/log.2).
- **Linux: the daemon does not start under systemd.** Check: (1) whether
  `mailnotify onboard` was ever run in a terminal — the wizard is
  interactive and under systemd returns a "no TTY" error (the config must be
  created beforehand); (2) `sudo loginctl enable-linger $USER` — needed to
  run without a login session; (3) the journal —
  `journalctl --user -u mailnotify`; (4) a lock-file error mentions the
  path: on Linux it is `$XDG_RUNTIME_DIR/mailnotify-daemon.lock` (fallback
  `~/.cache/mailnotify/`), on macOS —
  `~/Library/Caches/mailnotify/mailnotify-daemon.lock` — remove the file if
  the process is dead.
- **macOS: the binary is blocked / does not start.** The binary is not
  code-signed: when downloaded via a browser, the `com.apple.quarantine`
  attribute is set — remove it with
  `xattr -dr com.apple.quarantine <path>/mailnotify` (or System Settings →
  Privacy & Security → "Open Anyway"). The x86_64 build on Apple Silicon
  needs Rosetta 2: `softwareupdate --install-rosetta`.
- **macOS: the daemon does not start / keeps restarting under launchd.**
  Check: (1) whether `mailnotify onboard` was ever run in a terminal
  (launchd has no TTY — without `config.toml` the agent falls into a restart
  loop every 10 seconds); (2) the agent state — `launchctl print
  gui/$(id -u)/dev.vampiresurviv0r.mailnotify`; (3) a lock-file error
  mentions the path: on macOS it is
  `~/Library/Caches/mailnotify/mailnotify-daemon.lock` — remove the file if
  the process is dead.
- **Upgrading from 0.1.0.** Do not run the old and new versions at the same
  time on one machine: the new version's lock file is two lines (PID + config
  path), and the old daemon cannot parse it and may treat the lock as stale.
  Upgrade with the daemon stopped.
- **Firewall/proxy.** The daemon needs outbound access to the IMAP server
  (port 993) and to the Telegram Bot API (HTTPS, port 443). Proxies are not
  supported for IMAP — if it is blocked, allow direct access.
- **Telegram is blocked in your country.** If `api.telegram.org` is
  unreachable from your network (e.g. Telegram is blocked in Russia),
  notifications will not reach the bot: the daemon retries up to 3 times
  with pauses (up to 5 on sustained 429), logs the error and moves on. The mail stays unread on the
  server (visible in your mail client), but it will not be re-notified —
  the read progress has already advanced. Workaround: run the daemon
  through a local proxy — set the `HTTPS_PROXY` environment variable
  (e.g. `http://127.0.0.1:port` of your VPN client) and restart the daemon;
  the Telegram HTTP client honours it. Proxies are not supported for IMAP
  (mail is usually not blocked). Note: with a proxy, Telegram traffic goes
  through your proxy client.
- **The token leaked.** BotFather → `/revoke`, then update `bot_token` in
  `config.toml` and restart the daemon.

### FAQ

- **Does my mail leave my computer?** No. The daemon connects to the IMAP
  server and the Telegram API directly from your machine; there are no
  intermediaries.
- **Do I need a server/VPS?** No. The daemon runs on your PC; the bot is
  created via @BotFather for free.
- **Can I use several mailboxes?** Yes: any number of `[[mailboxes]]` blocks
  (different mailboxes or different folders of one).
- **Can I use my main mail password?** No — an "app password" only (see
  above).
- **How do I unbind from the bot?** Remove the autostart task, stop the
  daemon, and revoke the token in BotFather (`/revoke` or delete the bot via
  /deletebot).

### Limitations and security

- **Outlook.** Microsoft personal accounts since September 2024 do not accept
  basic auth (password) — only XOAUTH2, which `mailnotify` does not support.
  The `outlook` preset may not work for personal accounts (corporate accounts
  with basic auth enabled — yes). The daemon prints a warning when Outlook is
  chosen.
- **PII in logs and in chat.** The log contains senders and mail subjects and
  is **rotated at daemon start** (5 MB threshold, two archives log.1/log.2).
  Besides, the mail preview (~300 chars of text by default) goes to the bot
  chat: with a wrong binding (see the `chat_id` warning above) this is a PII
  leak into a third party's chat.
- **State/secret files.** `config.toml` (token, passwords),
  `mailnotify-state.json` (read progress), `*.log`, backups `*.toml.bak` —
  in `.gitignore`, never committed. On Linux keep the permissions 0600.
- **chat_id and auto-binding.** If `chat_id` is not set in `[telegram]`, the
  daemon determines it via getUpdates, **binding only to the last private
  chat** (groups/channels are ignored). Until the chat is resolved,
  notifications are skipped (logged), while the mailbox read progress still
  advances — mail that arrives in this window is not re-notified.
  **To avoid losing notifications or binding to the wrong chat, set
  `chat_id` explicitly in the config.**
- **The filter is not sender authentication.** The sender filter
  (whitelist/blacklist) checks the `From` header, which is easy to spoof —
  this is a property of email itself, not a mailnotify bug. Do not rely on the
  filter as a security measure; it is a convenience tool for selecting
  notifications.
- **UIDVALIDITY.** If the server does not return UIDVALIDITY, the daemon
  degrades with a warning (deduplication may be inaccurate) instead of an
  infinite reconnect loop.
- **IDLE.** If the server does not support IDLE, the worker degrades to
  periodic polling (every 60 sec) instead of an infinite reconnect loop.
- **Huge mail.** Message fetching is limited: the preview uses a partial
  fetch; a full fetch happens only if the message fits the budget (otherwise
  the preview is marked as truncated). DoS protection.
- **Linux/macOS/Windows/BSD builds.** Linux packages — x86_64 + arm64
  (aarch64), built on Ubuntu 24.04 (glibc 2.39): on older distributions
  (glibc < 2.35 — Ubuntu 20.04, Debian 11) they may not start; build from
  source for those. The release also includes fully static musl builds
  (x86_64 + arm64, `*_linux-*-musl.tar.gz`): no runtime dependencies, they
  run on any Linux including Alpine. macOS builds (arm64 + cross-built
  x86_64) are produced in CI on macos-latest. Windows: native arm64 — a zip
  archive in Releases (binary + install-autostart.ps1 + docs) and an ARM64
  installer (published manually by the maintainer); the x64 installer is also
  in Releases (published manually by the maintainer). For
  Arch Linux — PKGBUILD (`packaging/arch/PKGBUILD`) or build from source
  (see "Arch Linux and distributions based on it"). BSD (FreeBSD/OpenBSD/
  NetBSD) — source only: there are no BSD runners in CI, so there are no
  BSD binaries in the release (see "BSD (FreeBSD / OpenBSD / NetBSD)").

### Project structure

```
src/
  main.rs        — entry point, CLI (daemon/onboard), send loop
  config.rs      — config.toml loading and validation (providers, filter)
  filter.rs      — sender filter (whitelist/blacklist)
  imap_mail.rs   — IMAP workers (IDLE/polling, fetch, dedup)
  render.rs      — mail (MIME) parsing and preview
  notify.rs      — notification formatting (Telegram HTML)
  state.rs       — persistent read progress (last_uid/uidvalidity)
  telegram.rs    — Telegram Bot API client (sendMessage, getUpdates)
  onboard.rs     — TUI setup wizard (ratatui + crossterm)
config.example.toml — daemon config example
install-autostart.ps1 — Windows autostart registration
packaging/linux/mailnotify.service — systemd user-unit for Linux
packaging/macos/dev.vampiresurviv0r.mailnotify.plist — LaunchAgent for macOS
packaging/arch/PKGBUILD — Arch Linux package (build from source)
packaging/bsd/ — BSD: example rc.d script + port skeletons (FreeBSD/OpenBSD/NetBSD)
packaging/openrc/mailnotify — example openrc script (Alpine/Gentoo/Artix)
packaging/runit/ — runit service scripts (run + log/run; Void/Alpine/Artix)
packaging/dinit/mailnotify — dinit service file
packaging/void/template — xbps-src template skeleton (Void Linux)
packaging/alpine/APKBUILD — APKBUILD skeleton (Alpine, build from source)
packaging/gentoo/mailnotify-0.7.0.ebuild — ebuild skeleton (Gentoo, overlay)
```

### Tests

```
cargo test
```
