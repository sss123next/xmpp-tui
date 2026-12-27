pub mod app;
pub mod buffer;
/// Разбор строки ввода на аргументы: кавычки и escape для путей с пробелами.
pub mod cmdline;
pub mod completion;
pub mod config;
pub mod control;
pub mod corpus;
/// Выбор файла и каталога для Tab: содержимое каталога под набираемым путём.
pub mod filepick;
/// fzf-подобный поиск по списку — один движок на окно дополнения, browse-окно
/// справки и выбор файла.
pub mod fuzzy;
/// Длинные справки: список тем для `/help` + Tab и страницы для `/help <key>`.
pub mod help;
pub mod history;
/// Локализация печатаемых строк: ключ — сама русская строка, каталог — gettext
/// `.po`, отсутствие перевода означает «напечатать ключ».
pub mod i18n;
pub mod mam;
/// Пути хранения по аккаунтам: своя поддиректория на каждый bare JID.
pub mod paths;
pub mod screen_check;
/// Санитизация входящего текста: управляющие знаки сети не доезжают до
/// терминала (каретная нотация вместо глифов, которые иначе выбрасывает чужой
/// crate).
pub mod scrub;
pub mod secret;
pub mod spell;
pub mod strangers;
pub mod terminal;
pub mod theme;
pub mod tofu;
pub mod tui;
pub mod ui;
pub mod wrap;
pub mod xep_0065;
pub mod xep_0184;
pub mod xep_0313;
pub mod xep_0334;
pub mod xep_0363;
pub mod xep_0373;
pub mod xep_0384;
pub mod xep_0402;
pub mod xep_0441;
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

/// Раскрывает ведущее `~` в путь домашнего каталога.
///
/// Клиент читает аргументы сам (`split_whitespace`), шелл между человеком и
/// нами не стоит: набранное руками `/upload ~/plot.png` и путь, который
/// выдал пикер файлов, доходили до `Path::new` дословно и клиент отвечал
/// «File not found» на существующий файл.
///
/// Раскрывается только `~` и `~/…`. `~other/x` остаётся как написано:
/// домашний каталог чужого пользователя нам неизвестен, а подставить в него
/// свой — значит молча отдать чужие файлы вместо отказа.
pub fn expand_tilde(input: &str) -> String {
    expand_tilde_from(input, std::env::var_os("HOME").as_deref())
}

/// Чистая версия [`expand_tilde`] — `$HOME` передаётся аргументом, окружение
/// не читается. Так правило проверяется тестом без `set_var` (и без гонок с
/// параллельными тестами), а [`expand_tilde`] остаётся тонкой обёрткой.
///
/// Путь возвращается строкой: полем ввода у нас тоже `String`, и путь,
/// который в нём не помещается, невозможно ни показать, ни отправить. Такой
/// ввод остаётся нераскрытым — честный «File not found» лучше пути с
/// подменёнными байтами.
pub fn expand_tilde_from(input: &str, home: Option<&std::ffi::OsStr>) -> String {
    let rest = match input.strip_prefix('~') {
        Some("") => "",
        Some(rest) => match rest.strip_prefix('/') {
            Some(rest) => rest,
            None => return input.to_string(),
        },
        None => return input.to_string(),
    };
    let Some(home) = home.filter(|home| !home.is_empty()) else {
        return input.to_string();
    };
    // `join("")` дописал бы разделитель на конце, и голое `~` раскрылось бы в
    // путь со слэшем — на проверку файла это не влияет, а в журнале читается
    // как опечатка.
    let joined = if rest.is_empty() {
        PathBuf::from(home)
    } else {
        PathBuf::from(home).join(rest)
    };
    match joined.to_str() {
        Some(path) => path.to_string(),
        None => input.to_string(),
    }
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

// Общие хелперы для тестов (make_app, make_msg_event, …).
#[cfg(test)]
pub(crate) mod test_harness;

// Локализация: разбор `.po`, плюральные формулы из заголовка, мини-форматтер и
// обещание, что на исходном языке вывод не меняется.
#[cfg(test)]
mod i18n_tests;

// Интеграционные тесты MAM (scroll, expand, dedup, …).
#[cfg(test)]
mod mam_tests;

// MAM против спецификаций: байты запроса (XEP-0313 §4/§4.1, XEP-0059, XEP-0004),
// разбор `<fin/>`, отказ сервера и чем движок отвечает на каждую страницу.
#[cfg(test)]
mod mam_protocol_tests;

// Тесты всей связки истории: SQLite → буфер → merge → скролл → рендер.
#[cfg(test)]
mod history_chain_tests;

// Симуляция «дырявого» MAM-сервера: догрузка при скролле, локальные разрывы
// и полная синхронизация через пустые интервалы архива.
#[cfg(test)]
mod mam_hole_sim_tests;

// Стенд профилирования CPU: ростер 1000 контактов, комнаты, трафик. Долгий,
// потому #[ignore]; как его гонять — в шапке модуля.
#[cfg(test)]
mod cpu_sim_tests;

// Рендер истории: перенос строк и скролл сообщения длиннее экрана.
#[cfg(test)]
mod history_render_tests;

// Файлообмен: машина IBB (XEP-0047) и поиск HTTP Upload-сервиса (XEP-0363).
#[cfg(test)]
mod ft_tests;

// Ширина глифов: chrome не имеет права печатать то, что эмулятор считает шире
// (`src/bin/width-probe.rs` — таблица замеров, откуда взялся этот набор).
#[cfg(test)]
mod width_contract_tests;

// UI rendering / interaction tests.
#[cfg(test)]
mod ui_tests;

// Поведенческие тесты приложения (команды, ростер, присутствия, …).
#[cfg(test)]
mod app_tests;

// Все тесты (кроме единичных в lib.rs) — в отдельном файле.
#[cfg(test)]
mod tests;

// Проверки самого тестового дерева.
#[cfg(test)]
mod hygiene_tests;

// Раскрытие `~` — чистая функция, проверяется без окружения и без temp-каталогов.
#[cfg(test)]
mod tilde_tests {
    use super::expand_tilde_from;
    use std::ffi::OsStr;

    fn home() -> &'static OsStr {
        OsStr::new("/home/tester")
    }

    #[test]
    fn test_a_leading_tilde_becomes_the_home_directory() {
        assert_eq!(expand_tilde_from("~/plot.png", Some(home())), "/home/tester/plot.png");
        assert_eq!(
            expand_tilde_from("~/a/b/../c", Some(home())),
            "/home/tester/a/b/../c",
            "`..` — дело `Path`, а не строки: здесь разбор только у ведущей тильды"
        );
        assert_eq!(expand_tilde_from("~", Some(home())), "/home/tester");
        assert_eq!(
            expand_tilde_from("~/", Some(home())),
            "/home/tester",
            "хвостовой слэш — украшение: `read_dir` и `exists` видят тот же каталог"
        );
    }

    #[test]
    fn test_only_a_leading_tilde_is_expanded() {
        for word in ["~x", "a~b", "./~x", "/tmp/~x", ""] {
            assert_eq!(
                expand_tilde_from(word, Some(home())),
                word,
                "раскрываем только ведущую тильду своего пользователя"
            );
        }
    }

    /// Домашний каталог чужого пользователя нам неизвестен. Подставить в него
    /// свой — значит молча отдать чужие файлы вместо честного отказа.
    #[test]
    fn test_another_users_home_is_left_as_written() {
        assert_eq!(
            expand_tilde_from("~root/.ssh/id_ed25519", Some(home())),
            "~root/.ssh/id_ed25519"
        );
    }

    #[test]
    fn test_without_a_home_the_word_stays_as_written() {
        for home in [None, Some(OsStr::new(""))] {
            assert_eq!(expand_tilde_from("~/plot.png", home), "~/plot.png");
        }
    }
}

