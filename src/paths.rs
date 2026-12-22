//! Пути хранения, привязанные к аккаунту.
//!
//! ## Зачем
//!
//! Раньше всё клиентское добро лежало в одном каталоге: `history.db`,
//! `openpgp/`, управляющий сокет. Два запущенных клиента с разными
//! аккаунтами при этом (а) читали из одной базы чужую переписку — выборки
//! фильтруются по `jid_remote`, а контакт или комната у двух аккаунтов общие,
//! (б) дрались за один управляющий сокет, (в) имели один профиль OpenPGP на
//! двоих. Разведение по поддиректориям имени аккаунта чинит все три беды
//! разом, не требуя колонки аккаунта в каждой выборке.
//!
//! ## Что лежит по аккаунту, а что нет
//!
//! По аккаунту: база истории, ключи OpenPGP (XEP-0373), ключи OMEMO
//! (XEP-0384, когда модуль заработает), управляющий сокет. Общими остаются
//! журнал (`xmpp-tui.log`), личный словарь (`dictionary.aff`) и
//! хранилище секретов (`secrets.enc`) — последние два хранят пароль *хоста*,
//! а не аккаунта, и дублировать их значило бы множить секреты.
//!
//! ## Имя поддиректории
//!
//! Голый bare JID: `~/.config/xmpp-tui/sss@example.org/history.db`. Имя
//! проходит через [`account_dir_name`] — `/`, `\`, `%`, NUL и ведущие точки
//! экранируются percent-кодированием, поэтому JID из конфига не может увести
//! запись за пределы каталога клиента. Кодирование инъективно: разные JID
//! дают разные имена, а слишком длинное имя сворачивается в префикс плюс
//! 64-битный FNV-1a от него самого.

use std::path::{Path, PathBuf};

/// Предельная длина имени поддиректории до сворачивания. Имена файлов в
/// ext4/btrfs ограничены 255 байтами; 200 оставляют запас на хвост с хешем.
const MAX_DIR_NAME: usize = 200;

/// Имя поддиректории аккаунта по его bare JID.
///
/// `None` — пустой JID: выдумывать имя («default», «account-1») значило бы
/// молча свалить два безымянных аккаунта в одну папку.
///
/// Экранируются только те символы, что ломают путь или имя: `/` и `\`
/// (разделители), `%` (чтобы кодирование осталось инъективным), NUL и ведущие
/// точки (`.` и `..`, скрытые файлы). Остальное, включая UTF-8, остаётся как
/// написано.
pub fn account_dir_name(jid: &str) -> Option<String> {
    if jid.is_empty() {
        return None;
    }
    let mut name = String::with_capacity(jid.len());
    // Ведущие точки (все подряд) экранируются: `.` и `..` не имеют права
    // стать именем каталога, а скрытый от `ls` каталог — именем аккаунта.
    let mut leading_dots = true;
    for ch in jid.chars() {
        match ch {
            '/' => name.push_str("%2F"),
            '\\' => name.push_str("%5C"),
            '%' => name.push_str("%25"),
            '\0' => name.push_str("%00"),
            '.' if leading_dots => name.push_str("%2E"),
            other => name.push(other),
        }
        if ch != '.' {
            leading_dots = false;
        }
    }
    if name.len() <= MAX_DIR_NAME {
        return Some(name);
    }
    // Длинный JID (домен до 253 октетов) не должен обрезаться до коллизии:
    // к префиксу приклеивается свёртка от полного имени, так что разные JID
    // с общим началом всё равно расходятся по разным папкам.
    let hash = fnv1a64(name.as_bytes());
    let mut cut = MAX_DIR_NAME;
    while !name.is_char_boundary(cut) {
        cut -= 1;
    }
    let mut short = name[..cut].to_string();
    short.push('-');
    short.push_str(&format!("{hash:016x}"));
    Some(short)
}

/// Общий корень конфигурации клиента: `<XDG_CONFIG_HOME>/xmpp-tui`.
///
/// Самим файлам здесь уже тесно — история, ключи и сокет разъехались по
/// подкаталогам аккаунтов. Корень остаётся нужен ради прежней общей базы
/// истории: [`legacy_history_db`] указывает на неё, чтобы предупреждение в
/// журнале вело человека к реальным файлам, а не в догадки.
pub fn shared_config_root() -> Option<PathBuf> {
    crate::xdg_dir("XDG_CONFIG_HOME", ".config").map(|base| base.join("xmpp-tui"))
}

/// Прежняя общая база истории — та, что клиент больше не открывает.
pub fn legacy_history_db() -> Option<PathBuf> {
    shared_config_root().map(|root| root.join("history.db"))
}

/// Корень аккаунта в переданной конфиг-базе (чистая версия — без окружения).
pub fn account_root_in(base: &Path, jid: &str) -> Option<PathBuf> {
    account_dir_name(jid).map(|name| base.join("xmpp-tui").join(name))
}

/// Корень аккаунта: `<XDG_CONFIG_HOME>/xmpp-tui/<jid>`.
pub fn account_root(jid: &str) -> Option<PathBuf> {
    let base = crate::xdg_dir("XDG_CONFIG_HOME", ".config")?;
    account_root_in(&base, jid)
}

/// Директория базы истории аккаунта.
pub fn history_dir(jid: &str) -> Option<PathBuf> {
    account_root(jid)
}

/// Директория ключей OpenPGP аккаунта (XEP-0373).
pub fn openpgp_dir(jid: &str) -> Option<PathBuf> {
    account_root(jid).map(|root| root.join("openpgp"))
}

/// Чистая версия [`openpgp_dir`] для тестов без окружения.
pub fn openpgp_dir_in(base: &Path, jid: &str) -> Option<PathBuf> {
    account_root_in(base, jid).map(|root| root.join("openpgp"))
}

/// Директория ключей OMEMO аккаунта (XEP-0384).
pub fn omemo_dir(jid: &str) -> Option<PathBuf> {
    account_root(jid).map(|root| root.join("omemo"))
}

/// Чистая версия [`omemo_dir`] для тестов без окружения.
pub fn omemo_dir_in(base: &Path, jid: &str) -> Option<PathBuf> {
    account_root_in(base, jid).map(|root| root.join("omemo"))
}

/// Путь управляющего сокета аккаунта:
/// `<XDG_DATA_HOME>/xmpp-tui/<jid>/socket`.
pub fn socket_path(jid: &str) -> Option<PathBuf> {
    let base = crate::xdg_dir("XDG_DATA_HOME", ".local/share")?;
    socket_path_in(&base, jid)
}

/// Чистая версия [`socket_path`] для тестов без окружения.
pub fn socket_path_in(base: &Path, jid: &str) -> Option<PathBuf> {
    account_dir_name(jid).map(|name| base.join("xmpp-tui").join(name).join("socket"))
}

/// 64-битный FNV-1a — свёртка для хвоста длинного имени. Локальная, чтобы не
/// тянуть зависимость ради одного числа.
fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_имя_директории_аккаунта_это_голый_bare_jid() {
        assert_eq!(
            account_dir_name("sss@example.org").as_deref(),
            Some("sss@example.org"),
            "bare JID обязан читаться в имени папки глазами, а не хешем"
        );
    }

    #[test]
    fn test_два_аккаунта_никогда_не_получают_одну_директорию() {
        let a = account_dir_name("sss@example.org").unwrap();
        let b = account_dir_name("sss@other.example").unwrap();
        assert_ne!(a, b, "разные домены — разные папки");
        let c = account_dir_name("boss@example.org").unwrap();
        assert_ne!(a, c, "разные локал-части — разные папки");
    }

    #[test]
    fn test_слэш_в_jid_из_конфига_не_выводит_за_каталог_клиента() {
        // Голый JID по XEP-0029 слэша не содержит, но конфиг парсится
        // снисходительно: `../escape@host` обязан остаться внутри `xmpp-tui`.
        let base = Path::new("/home/tester/.config");
        let dir = account_root_in(base, "../escape@host").unwrap();
        assert_eq!(
            dir,
            Path::new("/home/tester/.config/xmpp-tui/%2E%2E%2Fescape@host"),
            "восходящий путь обязан экранироваться, а не раскрываться"
        );
        assert!(
            dir.starts_with(base.join("xmpp-tui")),
            "путь аккаунта не имеет права покидать каталог клиента: {dir:?}"
        );
    }

    #[test]
    fn test_имена_разных_jid_не_сталкиваются_после_экранирования() {
        // `%2F` в имени — тоже JID: `a%2fb@h` и `a/b@h` не имеют права
        // сойтись в одну папку, иначе история одного аккаунта уедет другому.
        let encoded = account_dir_name("a%2fb@h").unwrap();
        let escaped = account_dir_name("a/b@h").unwrap();
        assert_ne!(encoded, escaped, "кодирование обязано быть инъективным");
    }

    #[test]
    fn test_нулевой_байт_и_пустой_jid_не_становятся_путём() {
        assert_eq!(account_dir_name(""), None, "пустому JID папки нет");
        let name = account_dir_name("a\0b@h").unwrap();
        assert!(!name.contains('\0'), "NUL в имени файла — не путь: {name}");
    }

    #[test]
    fn test_ведущая_точка_не_делает_папку_невидимой_или_восходящей() {
        assert_eq!(
            account_dir_name(".hidden").as_deref(),
            Some("%2Ehidden"),
            "ведущая точка экранируется"
        );
        assert_eq!(
            account_dir_name("..").as_deref(),
            Some("%2E%2E"),
            "`..` не имеет права стать именем каталога"
        );
    }

    #[test]
    fn test_неascii_jid_остается_читаемым_а_не_хешированным() {
        assert_eq!(
            account_dir_name("тест@пример.рф").as_deref(),
            Some("тест@пример.рф"),
            "UTF-8 в JID не причина прятать имя за кодированием"
        );
    }

    #[test]
    fn test_слишком_длинный_jid_сворачивается_а_не_обрезается_в_обрезок() {
        let long = format!("{}@example.org", "u".repeat(300));
        let other = format!("{}@other.example", "u".repeat(300));
        let name = account_dir_name(&long).unwrap();
        assert!(
            name.len() < 255,
            "имя обязано влезть в лимит имени файла: {} байт",
            name.len()
        );
        assert!(
            name.starts_with(&"u".repeat(100)),
            "префикс обязан оставаться читаемым в имени папки"
        );
        assert_eq!(
            name,
            account_dir_name(&long).unwrap(),
            "одно и то же JID обязано находить свою папку при каждом запуске"
        );
        assert_ne!(
            name,
            account_dir_name(&other).unwrap(),
            "JID с общим началом не имеют права сойтись в одну папку"
        );
    }

    #[test]
    fn test_путь_сокетов_двух_аккаунтов_разный() {
        let base = Path::new("/home/tester/.local/share");
        let a = socket_path_in(base, "sss@example.org").unwrap();
        let b = socket_path_in(base, "boss@example.org").unwrap();
        assert_eq!(
            a,
            Path::new("/home/tester/.local/share/xmpp-tui/sss@example.org/socket")
        );
        assert_ne!(a, b, "второй клиент не имеет права отбирать сокет первого");
    }

    #[test]
    fn test_каталоги_истории_и_openpgp_лежат_в_папке_аккаунта() {
        let base = Path::new("/home/tester/.config");
        assert_eq!(
            openpgp_dir_in(base, "sss@example.org").unwrap(),
            Path::new("/home/tester/.config/xmpp-tui/sss@example.org/openpgp")
        );
        assert_eq!(
            omemo_dir_in(base, "sss@example.org").unwrap(),
            Path::new("/home/tester/.config/xmpp-tui/sss@example.org/omemo")
        );
    }

    #[test]
    fn test_пустой_xdg_config_home_не_делает_папку_аккаунта_относительной() {
        let _env = crate::EnvGuard::lock();
        let saved_xdg = std::env::var("XDG_CONFIG_HOME").ok();
        let saved_home = std::env::var("HOME").ok();
        std::env::set_var("XDG_CONFIG_HOME", "");
        std::env::set_var("HOME", "/home/tester");

        assert_eq!(
            account_root("sss@example.org").unwrap(),
            Path::new("/home/tester/.config/xmpp-tui/sss@example.org"),
            "пустой XDG_CONFIG_HOME не обязан прятать историю в директорию запуска"
        );
        assert_eq!(
            shared_config_root().unwrap(),
            Path::new("/home/tester/.config/xmpp-tui"),
            "пустой XDG_CONFIG_HOME не обязан прятать историю в директорию запуска"
        );

        std::env::remove_var("XDG_CONFIG_HOME");
        std::env::remove_var("HOME");
        assert!(
            account_root("sss@example.org").is_none(),
            "без HOME путь аккаунта обязан не строиться, а не стать относительным"
        );

        for (var, value) in [("XDG_CONFIG_HOME", saved_xdg), ("HOME", saved_home)] {
            match value {
                Some(v) => std::env::set_var(var, v),
                None => std::env::remove_var(var),
            }
        }
    }
}
