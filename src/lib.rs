pub mod app;
pub mod buffer;
pub mod completion;
pub mod config;
pub mod control;
pub mod history;
pub mod mam;
pub mod secret;
pub mod spell;
pub mod terminal;
pub mod theme;
pub mod tofu;
pub mod tui;
pub mod ui;
pub mod xep_0313;
pub mod xep_0363;
pub mod xep_0373;
pub mod xep_0384;
pub mod xep_0402;
pub mod xmpp;

use std::path::PathBuf;

/// Базовый каталог по спецификации XDG Base Directory.
///
/// Переменная окружения задаёт путь только когда она **непустая**:
/// спецификация формулирует это как «if it is either not set or empty, a
/// default equal to $HOME/… should be used». Прежняя проверка
/// `env::var(..).is_ok()` считала пустую переменную заданной,
/// `PathBuf::from("")` склеивался с относительным путём — и база истории,
/// зашифрованные секреты, ключи OpenPGP, управляющий сокет, пользовательский
/// словарь и журнал уезжали в директорию, из которой клиент запустили.
///
/// `home_relative` — путь относительно `$HOME` без ведущего `/`
/// (`.config`, `.local/share`, `.local/state`).
///
/// `None` — когда не задано ничего, что можно подставить, включая `$HOME`.
/// Относительный путь здесь означал бы ровно тот же сюрприз, что и пустая
/// переменная, поэтому вызывающая сторона обязана отказать явно.
pub fn xdg_dir(var: &str, home_relative: &str) -> Option<PathBuf> {
    let raw = std::env::var_os(var);
    let home = std::env::var_os("HOME");
    xdg_dir_from(raw.as_deref(), home.as_deref(), home_relative)
}

/// Чистая версия [`xdg_dir`] — значения передаются аргументами, окружение не
/// читается. Так правило проверяется тестом без `set_var` (и без гонок с
/// параллельными тестами), а [`xdg_dir`] остаётся тонкой обёрткой над ним.
pub fn xdg_dir_from(
    raw: Option<&std::ffi::OsStr>,
    home: Option<&std::ffi::OsStr>,
    home_relative: &str,
) -> Option<PathBuf> {
    if let Some(value) = raw {
        if !value.is_empty() {
            return Some(PathBuf::from(value));
        }
    }
    home.filter(|home| !home.is_empty())
        .map(|home| PathBuf::from(home).join(home_relative))
}

/// Сериализует тесты, мутирующие переменные окружения процесса.
///
/// `cargo test` гоняет `#[test]` в параллельных тредах одного процесса, а
/// `std::env::set_var`/`remove_var` меняют окружение глобально для всего
/// процесса. Тесты, читающие `HOME`/`XDG_*`/`TERM` и т.п., иначе гонятся
/// между собой. Захватите этот guard в начале такого теста — он держит
/// глобальный lock до конца области видимости (RAII), пропуская env-тесты
/// строго по одному.
#[cfg(test)]
pub(crate) struct EnvGuard(
    // Значение поля не читает никто — в этом и смысл RAII-хранителя: guard
    // держит lock до `Drop`. Компилатор этого не знает и считает поле мёртвым.
    #[allow(dead_code)] std::sync::MutexGuard<'static, ()>,
);

#[cfg(test)]
impl EnvGuard {
    pub(crate) fn lock() -> Self {
        static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        // Восстановление из poisoning: упавший тест не должен вешать весь набор.
        EnvGuard(ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

#[cfg(test)]
mod tests {
    use super::{xdg_dir, xdg_dir_from};

    #[test]
    fn test_xdg_dir_prefers_a_nonempty_variable() {
        let _env = crate::EnvGuard::lock();
        let saved_var = std::env::var("XDG_DATA_HOME").ok();
        let saved_home = std::env::var("HOME").ok();
        std::env::set_var("XDG_DATA_HOME", "/srv/xdg-data");
        std::env::set_var("HOME", "/home/tester");

        assert_eq!(
            xdg_dir("XDG_DATA_HOME", ".local/share"),
            Some(std::path::PathBuf::from("/srv/xdg-data"))
        );

        if let Some(v) = saved_var {
            std::env::set_var("XDG_DATA_HOME", v);
        } else {
            std::env::remove_var("XDG_DATA_HOME");
        }
        if let Some(v) = saved_home {
            std::env::set_var("HOME", v);
        } else {
            std::env::remove_var("HOME");
        }
    }

    /// То же правило без окружения: пустое значение ≠ заданное, пустой
    /// `$HOME` — тоже не дом. Этот тест не берёт `EnvGuard`, потому что ничего
    /// не меняет в процессе.
    #[test]
    fn test_xdg_dir_from_rules() {
        use std::ffi::OsStr;
        let home: Option<&OsStr> = Some(OsStr::new("/home/tester"));
        let missing: Option<&OsStr> = None;
        let empty: Option<&OsStr> = Some(OsStr::new(""));

        assert_eq!(
            xdg_dir_from(Some(OsStr::new("/srv/data")), home, ".local/share").as_deref(),
            Some(std::path::Path::new("/srv/data")),
            "непустая переменная главнее HOME"
        );
        assert_eq!(
            xdg_dir_from(empty, home, ".local/share").as_deref(),
            Some(std::path::Path::new("/home/tester/.local/share")),
            "пустая переменная обязана уступать HOME"
        );
        assert_eq!(
            xdg_dir_from(missing, empty, ".config"),
            None,
            "пустой HOME — не дом"
        );
        assert_eq!(xdg_dir_from(missing, missing, ".config"), None);
    }

    /// Сердце дефекта: `XDG_...=` (пустое значение) встречается в профиллях,
    /// systemd user-юнитах и docker-образах. Считалось, что переменка задана,
    /// `PathBuf::from("")` давал относительный путь, и всё состояние — история,
    /// секреты, ключи, сокет, журнал — создавалось в директории запуска.
    #[test]
    fn test_xdg_dir_treats_an_empty_variable_as_unset() {
        let _env = crate::EnvGuard::lock();
        let saved_var = std::env::var("XDG_DATA_HOME").ok();
        let saved_home = std::env::var("HOME").ok();
        std::env::set_var("XDG_DATA_HOME", "");
        std::env::set_var("HOME", "/home/tester");

        assert_eq!(
            xdg_dir("XDG_DATA_HOME", ".local/share"),
            Some(std::path::PathBuf::from("/home/tester/.local/share")),
            "пустая переменная обязана означать «используй $HOME»"
        );

        if let Some(v) = saved_var {
            std::env::set_var("XDG_DATA_HOME", v);
        } else {
            std::env::remove_var("XDG_DATA_HOME");
        }
        if let Some(v) = saved_home {
            std::env::set_var("HOME", v);
        } else {
            std::env::remove_var("HOME");
        }
    }

    /// Пустой `$HOME` — то же самое, что отсутствующий: путь `xmpp-tui/...`
    /// относительно CWD лучше не строить никогда.
    #[test]
    fn test_xdg_dir_without_any_base_is_none() {
        let _env = crate::EnvGuard::lock();
        let saved_var = std::env::var("XDG_STATE_HOME").ok();
        let saved_home = std::env::var("HOME").ok();
        std::env::remove_var("XDG_STATE_HOME");
        std::env::set_var("HOME", "");

        assert_eq!(xdg_dir("XDG_STATE_HOME", ".local/state"), None);

        std::env::remove_var("HOME");
        assert_eq!(xdg_dir("XDG_STATE_HOME", ".local/state"), None);

        if let Some(v) = saved_var {
            std::env::set_var("XDG_STATE_HOME", v);
        } else {
            std::env::remove_var("XDG_STATE_HOME");
        }
        if let Some(v) = saved_home {
            std::env::set_var("HOME", v);
        } else {
            std::env::remove_var("HOME");
        }
    }
}
