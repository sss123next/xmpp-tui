//! Спелл-чекер на основе zspell (Hunspell-совместимые словари).
//!
//! Проверка орфографии в реальном времени при вводе текста.
//! - Загружает системные словари (.aff + .dic)
//! - Ведёт пользовательский словарь (исключения и добавления)
//! - Не проверяет: команды (`/`), JID (`@`), URL (`://`)

use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Результат проверки одного слова.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpellCheckResult {
    /// Слово верное.
    Correct,
    /// Слово с ошибкой. Предложения — отдельным вызовом (`suggestions`):
    /// единственный читатель результата — подсветка поля ввода, которая
    /// пересчитывается на каждое нажатие клавиши и предложений не показывает.
    Misspelled,
    /// Слово пропущено (команда, JID, URL — не проверяем).
    Skipped,
}

/// Что делать с пользовательским словарём (`ui.spelling.custom_dict`).
#[derive(Debug, Clone)]
pub enum CustomDict {
    /// Файл по умолчанию: `$XDG_DATA_HOME/xmpp-tui/dictionary.aff`.
    Default,
    /// Явный путь (тесты, нестандартная раскладка).
    Path(PathBuf),
    /// Только память: файл ни читается, ни пишется (`custom_dict = false`).
    Off,
}

/// Спелл-чекер.
pub struct SpellChecker {
    /// Загруженный словарь zspell.
    dict: Option<zspell::Dictionary>,
    /// Пользовательский словарь (добавленные слова).
    custom_words: HashSet<String>,
    /// Язык (код, например "en_US").
    lang: String,
    /// Путь к пользовательскому словарю.
    custom_dict_path: Option<PathBuf>,
    /// Флаг: проверять команды (начинающиеся с `/`).
    check_commands: bool,
}

impl SpellChecker {
    /// Создать спелл-чекер.
    ///
    /// Пытается найти системный словарь для `lang`. Если не находит —
    /// проверка орфографии отключена (все слова считаются Correct).
    ///
    /// `custom_dict` — судьба пользовательского словаря: файл по умолчанию,
    /// явный путь или `Off` (только память, см. `ui.spelling.custom_dict`).
    pub fn new(lang: &str, check_commands: bool, custom_dict: CustomDict) -> Self {
        let dict = Self::load_dictionary(lang);
        if dict.is_none() {
            tracing::warn!(
                "Spell checker: no dictionary found for '{lang}', spell checking disabled"
            );
        }

        let custom_dict_path = match custom_dict {
            CustomDict::Off => None,
            CustomDict::Path(path) => Some(path),
            // Путь может не построиться (нет ни `$XDG_DATA_HOME`, ни `$HOME`) —
            // тогда словарь живёт только в памяти, как при `custom_dict = false`.
            CustomDict::Default => Self::default_custom_dict_path(),
        };

        let custom_words = Self::load_custom_dict(custom_dict_path.as_ref());

        Self {
            dict,
            custom_words,
            lang: lang.to_string(),
            custom_dict_path,
            check_commands,
        }
    }

    /// Путь пользовательского словаря по умолчанию (`XDG_DATA_HOME`, с
    /// фолбэком на `~/.local/share`).
    ///
    /// `None` — когда не задано ни переменной (пустая = не задана, XDG Base
    /// Directory), ни `HOME`: словарь в текущей директории означал бы, что
    /// добавленные слова исчезают при следующем запуске из другого каталога.
    fn default_custom_dict_path() -> Option<PathBuf> {
        crate::xdg_dir("XDG_DATA_HOME", ".local/share")
            .map(|base| base.join("xmpp-tui").join("dictionary.aff"))
    }

    /// Персистентен ли пользовательский словарь (`false` при `CustomDict::Off`).
    ///
    /// Из клиента не вызывается: показать это в интерфейсе негде — см.
    /// [`add_word`].
    pub fn persists_custom_dict(&self) -> bool {
        self.custom_dict_path.is_some()
    }

    /// Создать спелл-чекер с отключённой проверкой (все слова Correct).
    /// Полезно для тестов или когда словарь не найден.
    pub fn disabled() -> Self {
        Self {
            dict: None,
            custom_words: HashSet::new(),
            lang: "disabled".into(),
            custom_dict_path: None,
            check_commands: false,
        }
    }

    /// Проверить слово.
    pub fn check(&self, word: &str) -> SpellCheckResult {
        // Пропускаем пустые слова
        if word.is_empty() {
            return SpellCheckResult::Skipped;
        }

        // Команды (начинаются с /)
        if word.starts_with('/') && !self.check_commands {
            return SpellCheckResult::Skipped;
        }

        // JID (содержит @) или URL (содержит ://).
        if is_address_like(word) {
            return SpellCheckResult::Skipped;
        }

        // Пользовательский словарь
        if self.custom_words.contains(&word.to_lowercase()) {
            return SpellCheckResult::Correct;
        }

        // Основная проверка
        match &self.dict {
            Some(dict) => {
                if dict.check_word(word) {
                    SpellCheckResult::Correct
                } else {
                    SpellCheckResult::Misspelled
                }
            }
            None => SpellCheckResult::Correct, // без словаря всё считается Correct
        }
    }

    /// Предложения к слову.
    ///
    /// Самый дорогой ход словаря: поиск по редакционным расстояниям, а не
    /// проверка наличия. Поэтому вызывается отдельно, а не вместе с `check` —
    /// `check` живёт в подсветке ввода и на длинной строке зовётся с каждого
    /// нажатия клавиши; звать туда `suggestions` значит платить за каждое слово
    /// строки на каждое нажатие.
    ///
    /// Из интерфейса вызывается пунктом контекстного меню «Suggest fixes»
    /// (`execute_menu_action`) с 2026-12-20 — в момент выбора пункта, а не при
    /// наведении мыши. Там же его результат впервые стал видим человеком; до
    /// этого функция жила публичной и протестированной в ожидании своего UI.
    pub fn suggestions(&self, word: &str) -> Vec<String> {
        match &self.dict {
            Some(dict) => dict
                .entry(word)
                .suggest()
                .unwrap_or_default()
                .into_iter()
                .map(|s| s.to_string())
                .collect(),
            None => Vec::new(),
        }
    }

    /// Разбить строку на слова (для подсветки в input).
    ///
    /// Возвращает список (слово, начало, конец, результат проверки).
    ///
    /// Сначала строка режется кусками по пробелам, и кусок-адрес (`@` или `://`)
    /// отдаётся целиком, не разрезаясь. `@` и `:` сидят в списке разделителей, и
    /// если резать сразу по ним, в `check` приходит уже `user` / `example` / `org`:
    /// защита от адресов не срабатывает, а подсветка чертит красным середину
    /// адреса, который напечатали правильно. Остальные куски режутся по
    /// пунктуации, как раньше.
    pub fn check_line<'a>(
        &'a self,
        line: &'a str,
    ) -> Vec<(&'a str, usize, usize, SpellCheckResult)> {
        let mut results = Vec::new();
        let bytes = line.as_bytes();
        let len = bytes.len();
        let mut cursor = 0;

        while cursor < len {
            // Пробел — единственный разделитель, который не может быть частью адреса.
            while cursor < len && bytes[cursor].is_ascii_whitespace() {
                cursor += 1;
            }
            let chunk_start = cursor;
            while cursor < len && !bytes[cursor].is_ascii_whitespace() {
                cursor += 1;
            }
            let chunk_end = cursor;
            let chunk = &line[chunk_start..chunk_end];

            if is_address_like(chunk) {
                results.push((chunk, chunk_start, chunk_end, SpellCheckResult::Skipped));
                continue;
            }

            // Обычный кусок: ищем слова между разделителями.
            let mut start = chunk_start;
            while start < chunk_end {
                while start < chunk_end && is_word_separator(bytes[start]) {
                    start += 1;
                }
                if start >= chunk_end {
                    break;
                }
                let mut end = start;
                while end < chunk_end && !is_word_separator(bytes[end]) {
                    end += 1;
                }

                let word = &line[start..end];
                let result = self.check(word);
                results.push((word, start, end, result));
                start = end;
            }
        }

        results
    }

    /// Добавить слово в пользовательский словарь.
    ///
    /// При `CustomDict::Off` слово живёт до конца процесса: пути нет, на диск
    /// не пишем — это и есть обещание `custom_dict = false`.
    ///
    /// Из интерфейса вызывается пунктом контекстного меню «Add to dictionary»
    /// (`execute_menu_action`), с 2026-12-20. Команды добавления слова по-прежнему
    /// нет, так что на диск файл пользовательского словаря пишут этот пункт и
    /// тесты. Читается же он на старте как обещано — слова, записанные в файл
    /// руками, работают.
    pub fn add_word(&mut self, word: &str) -> Result<(), String> {
        let lower = word.to_lowercase();
        if lower.is_empty() {
            return Err("Cannot add empty word".into());
        }
        self.custom_words.insert(lower.clone());

        // Сохранить на диск
        if let Some(path) = &self.custom_dict_path {
            if let Err(e) = self.save_custom_dict(path) {
                let msg = format!("Failed to save custom dictionary: {e}");
                tracing::warn!("{msg}");
                return Err(msg);
            }
        }

        Ok(())
    }

    /// Проверить, доступен ли словарь.
    pub fn is_available(&self) -> bool {
        self.dict.is_some()
    }

    /// Код языка словаря. Клиент его не спрашивает: в интерфейсе язык не показывается.
    pub fn lang(&self) -> &str {
        &self.lang
    }

    // -----------------------------------------------------------------------
    // Приватные методы
    // -----------------------------------------------------------------------

    /// Загрузить системный словарь для указанного языка.
    fn load_dictionary(lang: &str) -> Option<zspell::Dictionary> {
        // Пути поиска словарей
        let search_paths: Vec<PathBuf> = vec![
            PathBuf::from("/usr/share/hunspell"),
            PathBuf::from("/usr/share/myspell"),
            PathBuf::from("/usr/share/myspell/dicts"),
        ];

        // Переменная окружения HUNSPELL_DICTIONARIES (Nix)
        let env_paths: Vec<PathBuf> = std::env::var("HUNSPELL_DICTIONARIES")
            .ok()
            .map(|s| std::env::split_paths(&s).collect())
            .unwrap_or_default();

        // Пробуем найти .aff файл
        for base in search_paths.iter().chain(env_paths.iter()) {
            let aff_path = base.join(format!("{lang}.aff"));
            let dic_path = base.join(format!("{lang}.dic"));
            if aff_path.exists() && dic_path.exists() {
                match Self::load_from_files(&aff_path, &dic_path) {
                    Ok(dict) => return Some(dict),
                    Err(e) => {
                        tracing::warn!("Failed to load dictionary {aff_path:?}: {e}");
                    }
                }
            }
        }

        None
    }

    /// Загрузить словарь из файлов .aff и .dic.
    fn load_from_files(aff_path: &Path, dic_path: &Path) -> Result<zspell::Dictionary, String> {
        let aff_content = std::fs::read_to_string(aff_path)
            .map_err(|e| format!("Cannot read {aff_path:?}: {e}"))?;
        let dic_content = std::fs::read_to_string(dic_path)
            .map_err(|e| format!("Cannot read {dic_path:?}: {e}"))?;

        zspell::builder()
            .config_str(&aff_content)
            .dict_str(&dic_content)
            .build()
            .map_err(|e| format!("Failed to build dictionary: {e}"))
    }

    /// Загрузить пользовательский словарь.
    fn load_custom_dict(path: Option<&PathBuf>) -> HashSet<String> {
        let mut words = HashSet::new();

        if let Some(path) = path {
            if path.exists() {
                match std::fs::read_to_string(path) {
                    Ok(content) => {
                        for line in content.lines() {
                            let trimmed = line.trim();
                            if !trimmed.is_empty() && !trimmed.starts_with('#') {
                                words.insert(trimmed.to_lowercase());
                            }
                        }
                    }
                    Err(e) => {
                        tracing::warn!("Cannot read custom dictionary {path:?}: {e}");
                    }
                }
            }
        }

        words
    }

    /// Сохранить пользовательский словарь.
    fn save_custom_dict(&self, path: &Path) -> Result<(), std::io::Error> {
        // Создаём родительскую директорию
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        let mut content = String::new();
        content.push_str("# xmpp-tui custom dictionary\n");
        content.push_str("# one word per line, lowercase\n");

        let mut sorted: Vec<&String> = self.custom_words.iter().collect();
        sorted.sort();
        for word in &sorted {
            content.push_str(word);
            content.push('\n');
        }

        std::fs::write(path, content)
    }
}

/// JID это или ссылка — то, что проверять на орфографию нельзя.
///
/// `@` и `:` — законные части адреса, а не опечатка, поэтому адрес опознаётся
/// по этим символам и больше не режется (`check_line`).
fn is_address_like(word: &str) -> bool {
    word.contains('@') || word.contains("://")
}

/// Проверить, является ли байт разделителем слова.
///
/// `@` здесь нет намеренно: кусок с `@` — адрес, и до разбора на слова он не
/// доходит (`check_line` отдаёт его целиком). Держать `@` в этом списке значит
/// резать адреса на фрагменты, которые словарь считает опечатками.
fn is_word_separator(b: u8) -> bool {
    b.is_ascii_whitespace()
        || b == b','
        || b == b'.'
        || b == b'!'
        || b == b'?'
        || b == b';'
        || b == b':'
        || b == b'"'
        || b == b'\''
        || b == b'('
        || b == b')'
        || b == b'['
        || b == b']'
        || b == b'{'
        || b == b'}'
        || b == b'_'
        || b == b'\\'
        || b == b'|'
        || b == b'~'
        || b == b'`'
        || b == b'#'
        || b == b'$'
        || b == b'%'
        || b == b'^'
        || b == b'&'
        || b == b'*'
        || b == b'+'
        || b == b'='
        || b == b'<'
        || b == b'>'
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

/// Спелл-чекер с крошечным словарём из `words` — для тестов соседних модулей.
/// Без загруженного словаря любое слово считается `Correct`, а поля структуры
/// из чужого модуля не видны. Файлы живут ровно до сборки словаря: zspell
/// строится из строк и диск не держит.
#[cfg(test)]
pub(crate) fn for_test(words: &[&str]) -> SpellChecker {
    let dir = tempfile::TempDir::with_prefix("xmpp-tui-spell-fixture-").expect("tempdir");
    let aff = dir.path().join("t.aff");
    let dic = dir.path().join("t.dic");
    let mut body = format!("{}\n", words.len());
    for w in words {
        body.push_str(w);
        body.push('\n');
    }
    std::fs::write(&aff, "SET UTF-8\n").expect("аффиксный файл");
    std::fs::write(&dic, body).expect("файл слов");
    let dict = SpellChecker::load_from_files(&aff, &dic).expect("минимальный словарь");
    SpellChecker {
        dict: Some(dict),
        custom_words: HashSet::new(),
        lang: "t".into(),
        custom_dict_path: None,
        check_commands: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_harness::*;

    // -----------------------------------------------------------------------
    // SpellChecker disabled
    // -----------------------------------------------------------------------

    #[test]
    fn test_disabled_checker() {
        let sc = SpellChecker::disabled();
        assert!(!sc.is_available());
        assert_eq!(sc.check("hello"), SpellCheckResult::Correct);
        assert_eq!(sc.check("asdfxyz"), SpellCheckResult::Correct);
    }

    // -----------------------------------------------------------------------
    // Word tokenization (check_line)
    // -----------------------------------------------------------------------

    #[test]
    fn test_check_line_simple() {
        let sc = SpellChecker::disabled();
        let results = sc.check_line("hello world");
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].0, "hello");
        assert_eq!(results[1].0, "world");
    }

    #[test]
    fn test_check_line_punctuation() {
        let sc = SpellChecker::disabled();
        let results = sc.check_line("hello, world!");
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].0, "hello");
        assert_eq!(results[1].0, "world");
    }

    #[test]
    fn test_check_line_multiple_spaces() {
        let sc = SpellChecker::disabled();
        let results = sc.check_line("hello    world");
        assert_eq!(results.len(), 2);
    }

    #[test]
    fn test_check_line_leading_trailing_spaces() {
        let sc = SpellChecker::disabled();
        let results = sc.check_line("  hello world  ");
        assert_eq!(results.len(), 2);
    }

    #[test]
    fn test_check_line_empty() {
        let sc = SpellChecker::disabled();
        let results = sc.check_line("");
        assert!(results.is_empty());
    }

    // -----------------------------------------------------------------------
    // Skip logic (commands, JID, URL)
    // -----------------------------------------------------------------------

    #[test]
    fn test_skip_command() {
        let sc = SpellChecker::disabled();
        assert_eq!(sc.check("/say"), SpellCheckResult::Skipped);
        assert_eq!(sc.check("/msg"), SpellCheckResult::Skipped);
        assert_eq!(sc.check("/join"), SpellCheckResult::Skipped);
    }

    #[test]
    fn test_check_commands_when_enabled() {
        let sc = SpellChecker {
            dict: None,
            custom_words: HashSet::new(),
            lang: "en_US".into(),
            custom_dict_path: None,
            check_commands: true,
        };
        // Без словаря всё Correct, но не Skipped
        assert_eq!(sc.check("/customcmd"), SpellCheckResult::Correct);
    }

    #[test]
    fn test_skip_jid() {
        let sc = SpellChecker::disabled();
        assert_eq!(sc.check("user@example.org"), SpellCheckResult::Skipped);
    }

    #[test]
    fn test_skip_url() {
        let sc = SpellChecker::disabled();
        assert_eq!(sc.check("https://example.com"), SpellCheckResult::Skipped);
        assert_eq!(sc.check("http://example.com"), SpellCheckResult::Skipped);
    }

    /// Словарь из двух слов. Нужен именно словарь: без него любое слово —
    /// `Correct`, и «в строке нет ошибок» ничего не проверяло бы.
    fn checker_with_tiny_dict() -> SpellChecker {
        for_test(&["hello", "world"])
    }

    /// Предложения считает `suggestions`, а не `check`: единственный потребитель
    /// `check_line` — подсветка поля ввода, которая пересчитывается на каждое
    /// нажатие клавиши, — их не показывает вовсе.
    #[test]
    fn test_suggestions_are_opt_in() {
        let sc = checker_with_tiny_dict();
        assert_eq!(sc.check("helo"), SpellCheckResult::Misspelled);
        assert!(
            sc.suggestions("helo").contains(&"hello".to_string()),
            "предложения обязаны быть доступны по запросу"
        );
    }

    /// Адрес — не токен. `@` стоит в списке разделителей, поэтому JID рвался на
    /// `user` / `example` / `org`, и каждый кусок уходил в словарь; защита от JID
    /// в `check` была недостижима из `check_line` — то есть из единственного места,
    /// где её результат видно человеку: подсветка ввода чертила красным по середине
    /// адреса, который пользователь только что напечатал правильно.
    #[test]
    fn test_check_line_keeps_a_jid_whole() {
        let sc = checker_with_tiny_dict();
        assert!(sc.is_available(), "без словаря тест ничего не проверяет");
        // Предпосылка: словарь живой — неизвестное слово действительно Misspelled.
        assert!(
            matches!(sc.check("zqxwr"), SpellCheckResult::Misspelled),
            "предпосылка теста: словаря нет или он не читает слова"
        );

        let results = sc.check_line("write to user@example.org");
        let words: Vec<&str> = results.iter().map(|(w, ..)| *w).collect();
        assert_eq!(words, ["write", "to", "user@example.org"], "JID разрезан");
        assert_eq!(results[2].1, 9, "начало адреса не то");
        assert_eq!(results[2].2, 25, "конец адреса не то");
        assert_eq!(results[2].3, SpellCheckResult::Skipped);
    }

    /// То же со ссылкой: `:` в разделителях режет `https://…` так, что `://` не
    /// попадает ни в один токен, а `//example` спасается только случайно — он
    /// начинается с `/` и попадает под защиту от команд. Остальное
    /// (`org/xmpp-tui/notes`) — одно «ошибочное» слово на всё поле ввода.
    #[test]
    fn test_check_line_keeps_a_url_whole() {
        let sc = checker_with_tiny_dict();
        let results = sc.check_line("see https://example.org/xmpp-tui/notes");
        let words: Vec<&str> = results.iter().map(|(w, ..)| *w).collect();
        assert_eq!(words, ["see", "https://example.org/xmpp-tui/notes"]);
        assert_eq!(results[1].3, SpellCheckResult::Skipped);
        // Подсветка в поле ввода = Misspelled. Внутри адреса (4..38) не должно
        // быть ни одного фрагмента, а значит и подчёркивания. `see` снаружи
        // адреса словарь из двух слов не знает — это нормально.
        let in_url: Vec<&str> = results
            .iter()
            .filter(|(_, s, e, _)| *s >= 4 && *e <= 38)
            .map(|(w, ..)| *w)
            .collect();
        assert_eq!(in_url, ["https://example.org/xmpp-tui/notes"]);
        assert!(
            results
                .iter()
                .filter(|(_, s, e, _)| *s >= 4 && *e <= 38)
                .all(|(_, _, _, r)| matches!(r, SpellCheckResult::Skipped)),
            "внутри ссылки нашлось подчёркивание: {results:?}"
        );
    }

    /// Слово с адресом внутри всё равно режется по обычной пунктуации — защита
    /// от адресов не должна превращать всю строку в один токен. Хвостовая
    /// запятая едет вместе с адресом намеренно: единственный потребитель
    /// `check_line` — подсветка, а обрезать пунктуацию значило бы снова резать
    /// адрес.
    #[test]
    fn test_check_line_still_splits_ordinary_words_around_an_address() {
        let sc = checker_with_tiny_dict();
        let results = sc.check_line("hello, world! mail a@b.ru, kthxbye");
        let words: Vec<&str> = results.iter().map(|(w, ..)| *w).collect();
        assert_eq!(
            words,
            ["hello", "world", "mail", "a@b.ru,", "kthxbye"],
            "обычные слова разрезались или склеились с адресом"
        );
    }

    // -----------------------------------------------------------------------
    // Custom dictionary
    // -----------------------------------------------------------------------

    #[test]
    fn test_custom_dict_add_word() {
        let mut sc = SpellChecker::disabled();
        sc.add_word("mycustomword").unwrap();
        assert!(sc.custom_words.contains("mycustomword"));
    }

    #[test]
    fn test_custom_dict_empty_word() {
        let mut sc = SpellChecker::disabled();
        let result = sc.add_word("");
        assert!(result.is_err());
    }

    // -----------------------------------------------------------------------
    // is_word_separator
    // -----------------------------------------------------------------------

    #[test]
    fn test_word_separators() {
        assert!(is_word_separator(b' '));
        assert!(is_word_separator(b','));
        assert!(is_word_separator(b'.'));
        assert!(is_word_separator(b'!'));
        assert!(!is_word_separator(b'a'));
        assert!(!is_word_separator(b'1'));
        // `@` — не разделитель: он помечает адрес, а адрес не режется вовсе.
        assert!(!is_word_separator(b'@'));
    }

    // -----------------------------------------------------------------------
    // Custom dictionary file I/O
    // -----------------------------------------------------------------------

    #[test]
    fn test_custom_dict_file_roundtrip() {
        use tempfile::TempDir;

        let dir = TempDir::with_prefix("xmpp-tui-spell-test-").unwrap();
        let dict_path = dir.path().join("dictionary.aff");

        // Создаём чекер с путём к словарю
        let mut sc = SpellChecker::disabled();
        sc.custom_dict_path = Some(dict_path.clone());

        // Добавляем слова
        sc.add_word("foo").unwrap();
        sc.add_word("bar").unwrap();
        sc.add_word("baz").unwrap();

        // Проверяем, что файл создан
        assert!(dict_path.exists());

        // Перечитываем
        let loaded = SpellChecker::load_custom_dict(Some(&dict_path));
        assert!(loaded.contains("foo"));
        assert!(loaded.contains("bar"));
        assert!(loaded.contains("baz"));
        assert_eq!(loaded.len(), 3);
    }

    #[test]
    fn test_custom_dict_append() {
        use tempfile::TempDir;

        let dir = TempDir::with_prefix("xmpp-tui-spell-test-").unwrap();
        let dict_path = dir.path().join("dictionary.aff");

        // Создаём предзаполненный файл
        std::fs::write(&dict_path, "# test\nalice\nbob\n").unwrap();

        let loaded = SpellChecker::load_custom_dict(Some(&dict_path));
        assert!(loaded.contains("alice"));
        assert!(loaded.contains("bob"));
        assert_eq!(loaded.len(), 2);
    }

    // -----------------------------------------------------------------------
    // SpellChecker::new with env helpers
    // -----------------------------------------------------------------------

    #[test]
    fn test_new_disabled_when_no_dict() {
        // Не должно упасть при отсутствии системного словаря
        let sc = SpellChecker::new("nonexistent_LANG", false, CustomDict::Off);
        assert!(!sc.is_available());
        // Все слова Correct при недоступном словаре
        assert_eq!(sc.check("hello"), SpellCheckResult::Correct);
    }

    // -----------------------------------------------------------------------
    // CustomDict — судьба пользовательского словаря (ui.spelling.custom_dict)
    // -----------------------------------------------------------------------

    #[test]
    fn test_custom_dict_path_is_read_at_startup() {
        use tempfile::TempDir;

        let dir = TempDir::with_prefix("xmpp-tui-spell-test-").unwrap();
        let path = dir.path().join("dictionary.aff");
        std::fs::write(&path, "# тест\nxmpp-tui-rocks\n").unwrap();

        let sc = SpellChecker::new("nonexistent_LANG", false, CustomDict::Path(path));
        assert!(sc.persists_custom_dict());
        assert!(
            sc.custom_words.contains("xmpp-tui-rocks"),
            "файл по явному пути обязан читаться на старте"
        );
    }

    #[test]
    fn test_custom_dict_off_neither_reads_nor_writes() {
        use tempfile::TempDir;

        let dir = TempDir::with_prefix("xmpp-tui-spell-test-").unwrap();
        let path = dir.path().join("dictionary.aff");
        std::fs::write(&path, "alice\n").unwrap();

        let mut sc = SpellChecker::new("nonexistent_LANG", false, CustomDict::Off);
        assert!(!sc.persists_custom_dict(), "Off — персистентности нет");
        assert!(sc.custom_words.is_empty(), "Off — файл не читается");

        // Слово принимается, но живёт только в памяти
        sc.add_word("newword").unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "alice\n",
            "Off — файл не должен меняться"
        );
    }

    #[test]
    fn test_custom_dict_path_saves_on_add_word() {
        use tempfile::TempDir;

        let dir = TempDir::with_prefix("xmpp-tui-spell-test-").unwrap();
        let path = dir.path().join("dictionary.aff");

        let mut sc = SpellChecker::new("nonexistent_LANG", false, CustomDict::Path(path.clone()));
        sc.add_word("saved").unwrap();
        assert!(path.exists(), "явный путь — слово пишется на диск");
        assert!(SpellChecker::load_custom_dict(Some(&path)).contains("saved"));
    }

    #[test]
    fn test_custom_dict_default_path_follows_xdg_data_home() {
        let _env = crate::EnvGuard::lock();
        use tempfile::TempDir;

        let dir = TempDir::with_prefix("xmpp-tui-spell-test-").unwrap();
        let saved = std::env::var("XDG_DATA_HOME").ok();
        std::env::set_var("XDG_DATA_HOME", dir.path());
        let sc = SpellChecker::new("nonexistent_LANG", false, CustomDict::Default);
        match saved {
            Some(v) => std::env::set_var("XDG_DATA_HOME", v),
            None => std::env::remove_var("XDG_DATA_HOME"),
        }

        let path = sc.custom_dict_path.expect("Default обязан вычислить путь");
        assert!(path.starts_with(dir.path()), "{path:?} вне XDG_DATA_HOME");
        assert!(
            path.ends_with("xmpp-tui/dictionary.aff"),
            "{path:?} не тот файл"
        );
    }

    #[test]
    fn test_check_line_results_correct_without_dict() {
        let sc = SpellChecker::disabled();
        let results = sc.check_line("hello world");
        for (_, _, _, result) in &results {
            assert_eq!(*result, SpellCheckResult::Correct);
        }
    }

    #[test]
    fn test_check_line_skip_command() {
        let sc = SpellChecker::disabled();
        let results = sc.check_line("/say hello world");
        assert_eq!(results.len(), 3);
        assert_eq!(results[0].0, "/say");
        assert_eq!(results[0].3, SpellCheckResult::Skipped);
    }

    /// Пустой `XDG_DATA_HOME` = отсутствующий. Иначе пользовательский словарь
    /// читался и писался в `xmpp-tui/dictionary.aff` рядом с текущей
    /// директорией, а добавленные слова «пропадали» при следующем запуске.
    #[test]
    fn test_custom_dict_path_ignores_an_empty_xdg_data_home() {
        let _env = crate::EnvGuard::lock();
        let saved_data = std::env::var("XDG_DATA_HOME").ok();
        let saved_home = std::env::var("HOME").ok();
        std::env::set_var("XDG_DATA_HOME", "");
        std::env::set_var("HOME", "/home/tester");

        assert_eq!(
            SpellChecker::default_custom_dict_path().unwrap(),
            std::path::PathBuf::from("/home/tester/.local/share/xmpp-tui/dictionary.aff"),
            "пустой XDG_DATA_HOME не обязан делать путь относительным"
        );

        if let Some(v) = saved_data {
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

    #[test]
    fn test_spell_highlights_are_not_recomputed_for_unchanged_text() {
        let mut app = make_app_with_spell();
        app.input.insert_str("hello zqxwr");
        app.update_spell_highlights();
        assert!(error_cells(&app) > 0, "премисса: слова нет в словарике");

        app.input.clear_custom_highlight();
        app.update_spell_highlights();
        assert_eq!(
            error_cells(&app),
            0,
            "текст не менялся — пересчёта и новой работы быть не должно"
        );
    }



    #[test]
    fn test_spell_highlights_follow_the_text() {
        let mut app = make_app_with_spell();
        app.input.insert_str("hello world");
        app.update_spell_highlights();
        assert_eq!(error_cells(&app), 0, "оба слова из словарика");

        app.input.insert_str(" zqxwr");
        app.update_spell_highlights();
        assert!(error_cells(&app) > 0, "новое слово обязано подсветиться");
    }



    #[test]
    fn test_spell_highlights_follow_the_theme_too() {
        let mut app = make_app_with_spell();
        app.input.insert_str("hello zqxwr");
        app.update_spell_highlights();
        assert!(error_cells(&app) > 0, "премисса: слово подсвечено");

        app.theme = Theme::dark();
        app.input.clear_custom_highlight();
        app.update_spell_highlights();
        assert!(
            error_cells(&app) > 0,
            "после смены темы подсветка обязана вернуться"
        );
    }


    #[test]
    fn test_spell_underlines_only_the_typo() {
        let mut app = make_app_with_spell();
        app.input.insert_str("hello zqxwr");
        app.update_spell_highlights();
        assert_eq!(
            underlined_cells(&app),
            5,
            "подчёркнуто только битое слово, а не вся строка"
        );
    }



}
