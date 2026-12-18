//! Персистентное состояние чтения ящиков: last_uid + UIDVALIDITY на ящик.
//!
//! Без файла состояния демон после перезапуска считал бы, что это «новый
//! воркер», и молча пропускал бы письма, пришедшие пока он был выключен.
//! Здесь прогресс сохраняется в JSON-файл и восстанавливается при старте.
//!
//! Ключ ящика — «host:username:folder» в нижнем регистре (тот же, что и для
//! проверки дублей в config.rs). Файл не хранит токенов/паролей, но содержит
//! email владельца в ключах (PII) и chat_id уведомлений; не должен попадать в
//! git (на unix выставляются права 0600).

use std::{
    collections::HashMap,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use serde::{Deserialize, Serialize};

/// Состояние одного ящика (папки).
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct MailboxState {
    last_uid: u32,
    uidvalidity: u32,
}

/// Содержимое файла состояния.
#[derive(Debug, Default, Serialize, Deserialize)]
struct StateFile {
    #[serde(default)]
    mailboxes: HashMap<String, MailboxState>,
    /// chat_id, успешно определённый через getUpdates при первом запуске:
    /// при последующих перезапусках демон берёт его как «дефолт» и НЕ
    /// перепривязывается через getUpdates (security-аудит: иначе чат
    /// третьего лица, написавшего боту пока демон был выключен, мог бы
    /// снова стать «последним private-чатом»). Перепривязка — только по
    /// явному chat_id в конфиге.
    #[serde(default)]
    chat_id: Option<i64>,
}

/// Потокобезопасное хранилище состояния с записью на диск при каждом изменении.
pub struct StateStore {
    path: PathBuf,
    inner: Mutex<StateFile>,
    /// Счётчик записей: даёт уникальное имя временного файла для каждой
    /// атомарной записи (параллельные IMAP-воркеры не должны делить один
    /// tmp — пункт 3 ревью).
    write_seq: AtomicUsize,
}

impl StateStore {
    /// Открыть (или создать) хранилище состояния по пути `path`.
    ///
    /// Возвращает (хранилище, признак порчи): если файл отсутствует или
    /// распарсился — признак false; если файл СУЩЕСТВОВАЛ, но не
    /// распарсился — true, и вызывающая сторона логирует warn (модуль
    /// намеренно не зависит от логера).
    pub fn load(path: PathBuf) -> (StateStore, bool) {
        let mut corrupt = false;
        let file = std::fs::read_to_string(&path).ok().and_then(|text| {
            match serde_json::from_str::<StateFile>(&text) {
                Ok(file) => Some(file),
                Err(_) => {
                    corrupt = true;
                    None
                }
            }
        });
        (
            StateStore {
                path,
                inner: Mutex::new(file.unwrap_or_default()),
                write_seq: AtomicUsize::new(0),
            },
            corrupt,
        )
    }

    /// Ключ ящика для файла состояния: «host:username:folder» (нижний регистр).
    pub fn key(host: &str, username: &str, folder: &str) -> String {
        format!("{host}:{username}:{folder}").to_lowercase()
    }

    /// Прочитать сохранённый прогресс ящика: (last_uid, uidvalidity).
    pub fn get(&self, key: &str) -> Option<(u32, u32)> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.mailboxes.get(key).map(|state| (state.last_uid, state.uidvalidity))
    }

    /// Сохранить прогресс ящика и сразу записать файл на диск.
    ///
    /// Возвращает признак успеха записи на диск (результат
    /// [`StateStore::flush`]): ошибки по-прежнему не роняют демон (состояние
    /// — best effort, его отсутствие ведёт к деградации — пропуск писем после
    /// перезапуска), но вызывающий может по флагу понять, что запись не
    /// состоялась и повторить её позже.
    pub fn set(&self, key: &str, last_uid: u32, uidvalidity: u32) -> bool {
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.mailboxes.insert(
                key.to_string(),
                MailboxState {
                    last_uid,
                    uidvalidity,
                },
            );
        }
        self.flush()
    }

    /// Прочитать сохранённый chat_id (если демон уже определял его ранее).
    ///
    /// Используется при старте как «дефолт»: если chat_id есть в state, демон
    /// не перепривязывается через getUpdates (security-аудит).
    pub fn get_chat_id(&self) -> Option<i64> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.chat_id
    }

    /// Сохранить успешно определённый chat_id и сразу записать файл на диск
    /// (best effort — те же причины, что и у [`StateStore::set`]).
    pub fn set_chat_id(&self, chat_id: i64) {
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.chat_id = Some(chat_id);
        }
        self.flush();
    }

    /// Сериализовать текущее состояние и атомарно записать его на диск.
    ///
    /// Ошибки игнорируются (best effort). Весь цикл снапшот → запись tmp →
    /// rename выполняется под ТЕМ ЖЕ мьютексом (R1): иначе при параллельных
    /// persist_state возможен порядок «снапшот A → снапшот B → rename B →
    /// rename A», и на диске оставался бы СТАРЫЙ снапшот. Временный файл
    /// уникальный (PID + счётчик записей) — параллельные IMAP-воркеры не
    /// делят один tmp. На unix tmp создаётся с режимом 0600 ЕЩЁ ДО записи:
    /// файл содержит email владельца в ключах (PII), а fs::write по umask
    /// дал бы окно читаемости до chmod (F5). Данные синхронизируются на
    /// диск ПЕРЕД rename (H5); при провале записи или rename tmp
    /// удаляется (S5/F5). Возвращает true, если файл записан и переименован
    /// успешно; false — при любой ошибке (вызывающий по флагу решает,
    /// повторять ли запись).
    fn flush(&self) -> bool {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(bytes) = serde_json::to_vec_pretty(&*guard) else {
            return false;
        };
        let seq = self.write_seq.fetch_add(1, Ordering::Relaxed);
        let tmp = tmp_path_for(&self.path, seq);
        // Каталог state-файла может ещё не существовать (дефолт на unix —
        // per-user каталог состояния: Linux/BSD — XDG, macOS —
        // ~/Library/Application Support): создаём best effort; если не
        // выйдет, запись просто не состоится (state и так best effort).
        if let Some(parent) = tmp.parent().filter(|p| !p.as_os_str().is_empty()) {
            let _ = std::fs::create_dir_all(parent);
            // H2: каталог состояния per-user — выставляем 0700 на unix
            // (create_dir_all даёт 0755 по umask). На Windows права
            // наследуются от каталога-родителя. «.» не трогаем — это cwd.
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
        // unix: явный режим 0600 при создании tmp — до записи (F5a).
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
        match opened {
            Ok(mut file) => {
                if file.write_all(&bytes).is_ok() {
                    // H5: данные на диск ПЕРЕД rename — иначе после краша
                    // переименованный файл может оказаться нулевой длины.
                    let _ = file.sync_all();
                    // S5: при провале rename удаляем tmp — он содержит PII.
                    if std::fs::rename(&tmp, &self.path).is_err() {
                        let _ = std::fs::remove_file(&tmp);
                        return false;
                    }
                    true
                } else {
                    // F5b: частично записанный tmp удаляем (как и при
                    // провале rename) — PII не остаётся на диске.
                    let _ = std::fs::remove_file(&tmp);
                    false
                }
            }
            Err(_) => false,
        }
    }
}

/// Уникальный путь временного файла для атомарной записи `path`.
///
/// Имя включает PID и счётчик записей, чтобы параллельные писатели не
/// пересекались в одном tmp-файле. Суффикс `.json.tmp` сохраняется, чтобы
/// временный файл попадал под паттерн .gitignore (и не осел в git, если
/// rename по какой-то причине не состоялся).
fn tmp_path_for(path: &Path, seq: usize) -> PathBuf {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("state");
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    parent.join(format!(
        "{stem}.{}.{seq}.json.tmp",
        std::process::id()
    ))
}

/// Разрешить путь к файлу состояния: абсолютный — как есть; относительный на
/// unix — от per-user каталога состояния (Linux/BSD — XDG: $XDG_STATE_HOME/
/// mailnotify, фолбэк $HOME/.local/state/mailnotify; macOS — нативный
/// ~/Library/Application Support/mailnotify), на Windows — от каталога
/// запуска (вся логика в crate::resolve_data_path).
pub fn resolve_path(state_file: &str) -> PathBuf {
    crate::resolve_data_path(Path::new(state_file))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_is_lowercase_and_colon_separated() {
        assert_eq!(StateStore::key("Imap.Mail.Ru", "User@Mail.ru", "INBOX"), "imap.mail.ru:user@mail.ru:inbox");
    }

    #[test]
    fn set_then_get_roundtrips() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!("mailnotify-state-test-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        {
            let (store, _) = StateStore::load(path.clone());
            assert_eq!(store.get("k"), None);
            store.set("k", 42, 7);
            assert_eq!(store.get("k"), Some((42, 7)));
        }
        // перечитываем с диска
        {
            let (store, _) = StateStore::load(path.clone());
            assert_eq!(store.get("k"), Some((42, 7)));
        }
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn chat_id_roundtrips_and_survives_reload() {
        // chat_id, сохранённый после успешного резолва через getUpdates,
        // читается при перезапуске (security: не перепривязываться заново).
        let dir = std::env::temp_dir();
        let path = dir.join(format!("mailnotify-state-chat-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        {
            let (store, _) = StateStore::load(path.clone());
            assert_eq!(store.get_chat_id(), None);
            store.set_chat_id(7075323281);
            assert_eq!(store.get_chat_id(), Some(7075323281));
        }
        // Перечитываем с диска: chat_id переживает перезапуск.
        {
            let (store, _) = StateStore::load(path.clone());
            assert_eq!(store.get_chat_id(), Some(7075323281));
        }
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn corrupt_file_starts_empty() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!("mailnotify-state-corrupt-{}.json", std::process::id()));
        let _ = std::fs::write(&path, b"not json");
        let (store, corrupt) = StateStore::load(path.clone());
        assert_eq!(store.get("k"), None);
        // Файл существовал, но не распарсился — признак порчи поднят (R2).
        assert!(corrupt);
        let _ = std::fs::remove_file(&path);
    }

    /// Имена временных файлов в каталоге (для проверки отсутствия «хвостов»).
    fn tmp_leftovers(dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".json.tmp"))
            .collect()
    }

    #[test]
    fn tmp_path_unique_per_writer() {
        // Уникальное имя tmp: PID + счётчик записей (пункт 3 ревью).
        let path = Path::new("dir/state.json");
        assert_ne!(tmp_path_for(path, 0), tmp_path_for(path, 1));
        let name = tmp_path_for(path, 3)
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert!(name.starts_with("state."), "stem из исходного пути: {name}");
        assert!(
            name.contains(&std::process::id().to_string()),
            "имя должно содержать PID: {name}"
        );
        assert!(name.ends_with(".json.tmp"), "суффикс для .gitignore: {name}");
    }

    #[test]
    fn batch_then_reload_keeps_all_keys() {
        // Персист после пачки: несколько ящиков подряд + перезапись —
        // всё переживает перечитывание с диска.
        let dir = std::env::temp_dir().join(format!(
            "mailnotify-state-batch-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.json");
        {
            let (store, _) = StateStore::load(path.clone());
            for i in 0..10 {
                store.set(&format!("box{i}"), i, 100 + i);
            }
            // Перезапись того же ключа — побеждает последняя.
            store.set("box0", 999, 500);
        }
        let (store, _) = StateStore::load(path.clone());
        for i in 1..10 {
            assert_eq!(store.get(&format!("box{i}")), Some((i, 100 + i)));
        }
        assert_eq!(store.get("box0"), Some((999, 500)));
        // Временных файлов не осталось (rename состоялся).
        assert!(tmp_leftovers(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_writers_leave_valid_file() {
        // Параллельные IMAP-воркеры пишут в один StateStore: файл всегда
        // валидный JSON (атомарный rename), битого состояния не бывает
        // (пункт 3 ревью). Полнота всех ключей не гарантирована (best
        // effort: гонка rename может потерять промежуточное обновление) —
        // проверяем валидность и финальную запись.
        let dir = std::env::temp_dir().join(format!(
            "mailnotify-state-conc-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.json");
        let _ = std::fs::remove_file(&path);
        let (store, _) = StateStore::load(path.clone());
        let store = std::sync::Arc::new(store);
        std::thread::scope(|scope| {
            for t in 0..8 {
                // Клон Arc на каждый поток: общий StateStore, раздельные
                // счётчики записей внутри.
                let store = std::sync::Arc::clone(&store);
                scope.spawn(move || {
                    for i in 0..25 {
                        store.set(&format!("t{t}-k{i}"), i, 1);
                    }
                });
            }
        });
        // Финальная запись после join — гарантированно в файле.
        store.set("final", 42, 42);
        let text = std::fs::read_to_string(&path).unwrap();
        let parsed: serde_json::Value =
            serde_json::from_str(&text).expect("файл состояния должен быть валидным JSON");
        assert_eq!(parsed["mailboxes"]["final"]["last_uid"].as_u64(), Some(42));
        assert_eq!(parsed["mailboxes"]["final"]["uidvalidity"].as_u64(), Some(42));
        // Временных файлов не осталось.
        assert!(tmp_leftovers(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}