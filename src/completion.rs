//! Tab-completion for commands and JIDs.
//!
//! - Слово, начинающееся с `/` → подсказка команд
//! - Всё остальное → подсказка JID из ростера / недавних контактов
//! - Многократный Tab циклит по кандидатам

/// Команды, которые дополняет Tab: справочник плюс алиасы. Отдельного списка
/// больше нет — он жил своей жизнью ровно в том смысле, что Tab дополнял
/// `/upload` и `/ft-status`, о которых `/help` молчал, а `/ibb` не дополнял
/// никогда. Сторож `test_the_help_and_tab_lists_cover_exactly_the_real_commands`
/// сверяет справочник, Tab и ветки `match` диспатчера.
fn command_words() -> Vec<&'static str> {
    crate::app::commands::COMMAND_HELP
        .iter()
        .map(|c| c.name)
        .chain(
            crate::app::commands::COMMAND_ALIASES
                .iter()
                .map(|(alias, _)| *alias),
        )
        .collect()
}

/// Состояние циклического перебора кандидатов.
#[derive(Debug)]
pub struct TabState {
    /// Все подходящие кандидаты.
    pub candidates: Vec<String>,
    /// Текущий индекс в candidates.
    pub current: usize,
    /// Текст строки до начала дополняемого слова.
    pub prefix: String,
    /// Текст после конца слова.
    pub suffix: String,
}

/// Определить начало и конец слова под курсором.
///
/// `col` — позиция курсора **в символах** (0-based), ровно то, что отдаёт
/// `TextArea::cursor()`. Возвращает `(start, end)` в **байтах**, и границы
/// всегда лежат на границе символа: режет строку по байтам под символьным
/// индексом — и первый Tab на кириллице валил клиент с `byte index is not a
/// char boundary`.
///
/// Разделитель — пробел, таб и перевод строки. Последний обязателен: ввод
/// многострочный (вставка из буфера, Enter с модификатором), а `App::handle_tab`
/// подаёт всю вводную зону одной строкой (`lines().join("\n")`). Без `\n` слово
/// на второй строке тянулось через перевод до первой — и дополнялось то, что
/// давно уехало из-под каретки.
///
/// Кавычки склеивают слово ([`crate::cmdline`]): путь с пробелом — один токен,
/// иначе пикер резал `'/tmp/my file.txt'` пополам. Для ввода без кавычек и escape
/// разбиение побайтово прежнее.
pub fn word_bounds(line: &str, col: usize) -> (usize, usize) {
    crate::cmdline::token_span(line, col)
}

/// Субкоманды `/mam`.
const MAM_SUBCOMMANDS: &[&str] = &["history", "more", "fillgaps"];

/// После `/mam <субкоманда> ` первым аргументом идёт адрес разговора. Отдельного
/// перечня нет нарочно: все текущие субкоманды JID принимают, а второй список
/// начал бы расходиться с первым ровно в тот момент, когда к нему привыкнут.
fn mam_arg_context(prefix: &str) -> bool {
    let normalized = prefix.replace('\t', " ");
    let Some(rest) = normalized.strip_prefix("/mam ") else {
        return false;
    };
    MAM_SUBCOMMANDS.contains(&rest.trim_end())
}

/// Субкоманды `/ox` — тот же набор, что разбирает `parse_ox_sub` в диспатчере:
/// Tab, обещающий подкоманду, которой диспатчер не знает (или наоборот),
/// обходится дороже молчания — человек верит Tab.
const OX_SUBCOMMANDS: &[&str] = &[
    "status",
    "publish",
    "fingerprint",
    "fetch",
    "keys",
    "key",
    "import",
    "export",
    "trust",
    "forget",
    "encrypt",
    "republish",
    "help",
];

/// Режимы `/ox encrypt` — те же слова, что принимает парсер команды; `reset`
/// снимает исключение контакта, поэтому он тут наравне с режимами.
const OX_ENCRYPT_MODES: &[&str] = &["off", "auto", "always", "reset"];

/// Ждёт ли `/ox <подкоманда>` адрес, а не путь. `prefix` — командная строка до
/// курсора (`"/ox fetch"` или `"/ox fetch al"`), поэтому смотрим на последнее
/// набранное слово: после `import`/`export` нужен файл, и туда зовём Tab-файлы.
fn ox_expects_jid(prefix: &str) -> bool {
    prefix.starts_with("/ox ")
        && matches!(
            prefix.split_whitespace().last().unwrap_or_default(),
            "fetch" | "key" | "trust" | "forget" | "republish"
        )
}

/// Подкоманды `/muc` — не свой список, а тот же, что у ветки диспатчера и у
/// отказа «Unknown MUC subcommand»: два списка расходятся, и расхождение видно
/// пользователю (Tab обещает то, что диспатчер отказывается выполнять).
use crate::app::commands::{FT_SUBCOMMANDS, MUC_SUBCOMMANDS, ROSTER_SUBCOMMANDS};

/// Допустимые show-значения для `/status`.
const STATUS_SHOWS: &[&str] = &["chat", "away", "dnd", "xa"];

/// Имена встроенных тем для `/theme`.
const THEME_NAMES: &[&str] = &["edge", "dark", "light"];

/// Коды языков для `/lang`. Отдельного перечня нет: берём тот же
/// `i18n::available()`, что печатает `/lang` без аргументов, и дописываем `auto`
/// — языком он не является, но как аргумент команды легален.
fn language_codes() -> Vec<String> {
    crate::i18n::available()
        .iter()
        .map(|l| l.code.to_string())
        .chain(std::iter::once("auto".to_string()))
        .collect()
}

/// Имена настроений XEP-0107 для `/mood`.
const MOOD_NAMES: &[&str] = &[
    "afraid", "amazed", "angry", "annoyed", "anxious", "aroused",
    "ashamed", "bored", "brave", "calm", "cautious", "cold",
    "confident", "confused", "contemplative", "contented", "cranky",
    "crazy", "creative", "curious", "dejected", "depressed",
    "disappointed", "disgusted", "dismayed", "distracted", "embarrassed",
    "engaged", "envious", "excited", "fascinated", "fearful",
    "feeling", "flirtatious", "friendly", "frightened", "frustrated",
    "gentle", "gloomy", "guilty", "happy", "hopeful", "hot",
    "humiliated", "hungry", "hurt", "impressed", "in_awe", "in_love",
    "indignant", "interested", "intimidated", "invigorated", "jealous",
    "lonely", "lucky", "mean", "melancholy", "miserable", "nervous",
    "neutral", "nostalgic", "offended", "outraged", "playful",
    "proud", "puzzled", "relaxed", "relieved", "remorseful", "restless",
    "sad", "sarcastic", "satisfied", "serious", "shocked", "shy",
    "sleepy", "spontaneous", "stressed", "strong", "surprised",
    "thankful", "thirsty", "tired", "troubled", "worried",
];

/// Найти кандидаты для дополнения слова.
///
/// - Если слово начинается с `/` — ищем команды.
/// - Если слово начинается с `/` и `prefix` заканчивается на `/mam ` — ищем
///   субкоманды MAM.
/// - Иначе — ищем JID в `jid_candidates`, где JID содержит слово.
///   Возвращает `None`, если кандидатов нет.
pub fn find_candidates(
    word: &str,
    jid_candidates: &[String],
    muc_candidates: &[String],
    prefix: Option<&str>,
) -> Option<Vec<String>> {
    // Пустое слово — показываем все кандидаты известного контекста,
    // иначе ничего.
    if word.is_empty() {
        if let Some(prefix) = prefix {
            if prefix.ends_with("/status ") || prefix.ends_with("/status\t") {
                return Some(STATUS_SHOWS.iter().map(|c| c.to_string()).collect());
            }
            if prefix.ends_with("/theme ") || prefix.ends_with("/theme\t") {
                return Some(THEME_NAMES.iter().map(|c| c.to_string()).collect());
            }
            if prefix.ends_with("/lang ") || prefix.ends_with("/lang\t") {
                return Some(language_codes());
            }
            if prefix.ends_with("/mood ") || prefix.ends_with("/mood\t") {
                return Some(MOOD_NAMES.iter().map(|c| c.to_string()).collect());
            }
            if prefix.ends_with("/mam ") || prefix.ends_with("/mam\t") {
                return Some(MAM_SUBCOMMANDS.iter().map(|c| c.to_string()).collect());
            }
            if prefix.ends_with("/ox ") || prefix.ends_with("/ox\t") {
                return Some(OX_SUBCOMMANDS.iter().map(|c| c.to_string()).collect());
            }
            if prefix.ends_with("/muc ") || prefix.ends_with("/muc\t") {
                return Some(MUC_SUBCOMMANDS.iter().map(|c| c.to_string()).collect());
            }
            if prefix.ends_with("/ft ") || prefix.ends_with("/ft\t") {
                return Some(FT_SUBCOMMANDS.iter().map(|c| c.to_string()).collect());
            }
            if prefix.ends_with("/roster ") || prefix.ends_with("/roster\t") {
                return Some(ROSTER_SUBCOMMANDS.iter().map(|c| c.to_string()).collect());
            }
            // `/join` — только MUC-комнаты (букмарки + открытые MUC). `/muc join`
            // — та же команда за префиксом раздела, значит и список тот же.
            if prefix.ends_with("/join ")
                || prefix.ends_with("/join\t")
                || prefix.ends_with("/muc join ")
                || prefix.ends_with("/muc join\t")
            {
                return Some(muc_candidates.to_vec());
            }
            // `/open` — все контакты (ростер + буферы)
            if prefix.ends_with("/open ") || prefix.ends_with("/open\t") {
                return Some(jid_candidates.to_vec());
            }
            // `/mam <субкоманда> ` — адрес разговора: контакты и комнаты одним
            // списком (П.5). Без выбранной вкладки это единственный способ
            // назвать цель, поэтому комната здесь на равных с контактом.
            if mam_arg_context(prefix) {
                let all = crate::mam::candidate_list(jid_candidates, muc_candidates);
                if !all.is_empty() {
                    return Some(all);
                }
            }
            // Команды, где первый аргумент — JID (ростер/буферы). У `/roster`
            // адрес называют четыре подкоманды; у `rename`/`move` за адресом
            // идёт имя/группа — свободный текст, списка для него нет.
            if prefix.ends_with("/msg ")
                || prefix.ends_with("/msg\t")
                || prefix.ends_with("/target ")
                || prefix.ends_with("/target\t")
                || prefix.ends_with("/roster add ")
                || prefix.ends_with("/roster add\t")
                || prefix.ends_with("/roster remove ")
                || prefix.ends_with("/roster remove\t")
                || prefix.ends_with("/roster rename ")
                || prefix.ends_with("/roster rename\t")
                || prefix.ends_with("/roster move ")
                || prefix.ends_with("/roster move\t")
                || ox_expects_jid(prefix)
            {
                return Some(jid_candidates.to_vec());
            }
            // После `/ox encrypt ` ждут режимы, а не адреса: `always` в списке
            // контактов выглядел бы приглашением набрать его как JID.
            if prefix.ends_with("/ox encrypt ") || prefix.ends_with("/ox encrypt\t") {
                return Some(OX_ENCRYPT_MODES.iter().map(|c| c.to_string()).collect());
            }
        }
        return None;
    }

    // Контекстная подсказка: после `/ox encrypt ` дополняем режимы и тем же
    // списком, что принимает разбор (`/ox encrypt au` → Tab → `auto`).
    if let Some(prefix) = prefix {
        if prefix.ends_with("/ox encrypt ") || prefix.ends_with("/ox encrypt\t") {
            let modes: Vec<String> = OX_ENCRYPT_MODES
                .iter()
                .filter(|m| m.starts_with(word))
                .map(|m| m.to_string())
                .collect();
            if !modes.is_empty() {
                return Some(modes);
            }
        }
    }

    // Контекстная подсказка: после `/mam ` дополняем субкоманды
    if let Some(prefix) = prefix {
        if prefix.ends_with("/mam ") || prefix.ends_with("/mam\t") {
            let sub_matches: Vec<String> = MAM_SUBCOMMANDS
                .iter()
                .filter(|c| c.starts_with(word))
                .map(|c| c.to_string())
                .collect();
            if !sub_matches.is_empty() {
                return Some(sub_matches);
            }
        }
    }

    // Контекстная подсказка: после `/muc ` дополняем подкоманды раздела
    if let Some(prefix) = prefix {
        if prefix.ends_with("/muc ") || prefix.ends_with("/muc\t") {
            let sub_matches: Vec<String> = MUC_SUBCOMMANDS
                .iter()
                .filter(|c| c.starts_with(word))
                .map(|c| c.to_string())
                .collect();
            if !sub_matches.is_empty() {
                return Some(sub_matches);
            }
        }
    }

    // Контекстная подсказка: после `/ft ` дополняем подкоманды раздела
    if let Some(prefix) = prefix {
        if prefix.ends_with("/ft ") || prefix.ends_with("/ft\t") {
            let sub_matches: Vec<String> = FT_SUBCOMMANDS
                .iter()
                .filter(|c| c.starts_with(word))
                .map(|c| c.to_string())
                .collect();
            if !sub_matches.is_empty() {
                return Some(sub_matches);
            }
        }
    }

    // Контекстная подсказка: после `/roster ` дополняем подкоманды раздела
    if let Some(prefix) = prefix {
        if prefix.ends_with("/roster ") || prefix.ends_with("/roster\t") {
            let sub_matches: Vec<String> = ROSTER_SUBCOMMANDS
                .iter()
                .filter(|c| c.starts_with(word))
                .map(|c| c.to_string())
                .collect();
            if !sub_matches.is_empty() {
                return Some(sub_matches);
            }
        }
    }

    // Контекстная подсказка: после `/ox ` дополняем субкоманды
    if let Some(prefix) = prefix {
        if prefix.ends_with("/ox ") || prefix.ends_with("/ox\t") {
            let sub_matches: Vec<String> = OX_SUBCOMMANDS
                .iter()
                .filter(|c| c.starts_with(word))
                .map(|c| c.to_string())
                .collect();
            if !sub_matches.is_empty() {
                return Some(sub_matches);
            }
        }
    }

    // Контекстная подсказка: после `/status ` дополняем show-значения
    if let Some(prefix) = prefix {
        if prefix.ends_with("/status ") || prefix.ends_with("/status\t") {
            let matches: Vec<String> = STATUS_SHOWS
                .iter()
                .filter(|c| c.starts_with(word))
                .map(|c| c.to_string())
                .collect();
            if !matches.is_empty() {
                return Some(matches);
            }
        }
    }

    // Контекстная подсказка: после `/theme ` дополняем имена тем
    if let Some(prefix) = prefix {
        if prefix.ends_with("/theme ") || prefix.ends_with("/theme\t") {
            let matches: Vec<String> = THEME_NAMES
                .iter()
                .filter(|c| c.starts_with(word))
                .map(|c| c.to_string())
                .collect();
            if !matches.is_empty() {
                return Some(matches);
            }
        }
    }

    // Контекстная подсказка: после `/lang ` дополняем коды языков
    if let Some(prefix) = prefix {
        if prefix.ends_with("/lang ") || prefix.ends_with("/lang\t") {
            let matches: Vec<String> = language_codes()
                .iter()
                .filter(|c| c.starts_with(word))
                .cloned()
                .collect();
            if !matches.is_empty() {
                return Some(matches);
            }
        }
    }

    // Контекстная подсказка: после `/mood ` дополняем имена настроений
    if let Some(prefix) = prefix {
        if prefix.ends_with("/mood ") || prefix.ends_with("/mood\t") {
            let matches: Vec<String> = MOOD_NAMES
                .iter()
                .filter(|c| c.starts_with(word))
                .map(|c| c.to_string())
                .collect();
            if !matches.is_empty() {
                return Some(matches);
            }
        }
    }

    // Контекстная подсказка: после `/join ` фильтруем MUC-комнаты
    if let Some(prefix) = prefix {
        if prefix.ends_with("/join ")
            || prefix.ends_with("/join\t")
            || prefix.ends_with("/muc join ")
            || prefix.ends_with("/muc join\t")
        {
            let lower = word.to_lowercase();
            let matches: Vec<String> = muc_candidates
                .iter()
                .filter(|jid| jid.to_lowercase().contains(&lower))
                .cloned()
                .collect();
            if !matches.is_empty() {
                return Some(matches);
            }
        }
    }

    // Контекстная подсказка: после `/open ` фильтруем контакты
    if let Some(prefix) = prefix {
        if prefix.ends_with("/open ") || prefix.ends_with("/open\t") {
            let lower = word.to_lowercase();
            let matches: Vec<String> = jid_candidates
                .iter()
                .filter(|jid| jid.to_lowercase().contains(&lower))
                .cloned()
                .collect();
            if !matches.is_empty() {
                return Some(matches);
            }
        }
    }

    // Контекстная подсказка: после `/mam <субкоманда> ` фильтруем контакты и
    // комнаты тем же списком, по которому аргумент разбирает
    // `mam::resolve_jid_arg` — иначе Tab обещает одно, а команда отвечает другим.
    if let Some(prefix) = prefix {
        if mam_arg_context(prefix) {
            let lower = word.to_lowercase();
            let matches: Vec<String> = crate::mam::candidate_list(jid_candidates, muc_candidates)
                .into_iter()
                .filter(|jid| jid.to_lowercase().contains(&lower))
                .collect();
            if !matches.is_empty() {
                return Some(matches);
            }
        }
    }

    if let Some(partial) = word.strip_prefix('/') {
        let matches: Vec<String> = command_words()
            .into_iter()
            .filter(|c| c.starts_with(partial))
            .map(|c| format!("/{c}"))
            .collect();
        if matches.is_empty() {
            None
        } else {
            Some(matches)
        }
    } else {
        let lower = word.to_lowercase();
        let matches: Vec<String> = jid_candidates
            .iter()
            .filter(|jid| jid.to_lowercase().contains(&lower))
            .cloned()
            .collect();
        if matches.is_empty() {
            None
        } else {
            Some(matches)
        }
    }
}

/// Выполнить дополнение: подставить кандидата вместо слова `[start, end)`.
/// Возвращает новую строку целиком. `start`/`end` — байты ровно те, что вернул
/// [`word_bounds`], то есть на границе символа.
///
/// Зовёт его первый Tab: у него на руках исходная строка и границы слова.
/// Обратный цикл (`Shift+Tab`) пересобирает строку из сохранённых
/// `prefix`/`suffix` — к тому моменту ввод уже изменён, и границ слова в нём
/// больше нет.
pub fn apply_completion(line: &str, (start, end): (usize, usize), candidate: &str) -> String {
    let prefix = &line[..start];
    let suffix = &line[end..];
    format!("{prefix}{candidate}{suffix}")
}

/// Позиция курсора `(row, col)` **в символах** сразу после `head` — ровно то,
/// что нужно `TextArea`, чтобы после `clear()` + `insert_str()` каретка
/// осталась на конце подставленного кандидата, а не уехала в конец строки.
pub fn cursor_after(head: &str) -> (usize, usize) {
    let row = head.matches('\n').count();
    let tail = match head.rfind('\n') {
        // `'\n'` — один байт, так что `nl + 1` гарантированно граница символа.
        Some(nl) => &head[nl + 1..],
        None => head,
    };
    (row, tail.chars().count())
}

/// Циклический перебор кандидатов от текущего состояния.
/// Возвращает `None`, если `state` пуст.
///
/// Индекс нормализуется **до** обращения к списку: `handle_tab` заводит состояние
/// с `current = 1` («первого уже применили»), и когда кандидат ровно один это
/// читается как `candidates[1]` при `len == 1` — то есть `index out of bounds` и
/// падение клиента ровно на втором Tab после уникального дополнения.
pub fn cycle_tab(state: &mut TabState) -> Option<&str> {
    let len = state.candidates.len();
    if len == 0 {
        return None;
    }
    let idx = state.current % len;
    state.current = (idx + 1) % len;
    Some(state.candidates[idx].as_str())
}

/// Цикл в обратную сторону (индекс нормализуется так же — до обращения).
pub fn cycle_shift_tab(state: &mut TabState) -> Option<&str> {
    let len = state.candidates.len();
    if len == 0 {
        return None;
    }
    let cur = state.current % len;
    state.current = if cur == 0 { len - 1 } else { cur - 1 };
    Some(state.candidates[state.current].as_str())
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_word_bounds_empty() {
        assert_eq!(word_bounds("", 0), (0, 0));
        assert_eq!(word_bounds("abc", 99), (0, 0));
    }

    #[test]
    fn test_word_bounds_simple() {
        assert_eq!(word_bounds("hello world", 0), (0, 5));
        assert_eq!(word_bounds("hello world", 3), (0, 5));
        assert_eq!(word_bounds("hello world", 6), (6, 11));
    }

    #[test]
    fn test_word_bounds_at_spaces() {
        assert_eq!(word_bounds("a b c", 1), (0, 1), "cursor at 'a'");
        assert_eq!(word_bounds("a b c", 2), (2, 3), "cursor at 'b'");
        assert_eq!(word_bounds("a b c", 4), (4, 5), "cursor at 'c'");
    }

    #[test]
    fn test_word_bounds_start_end() {
        assert_eq!(word_bounds("/help me", 0), (0, 5));
        assert_eq!(word_bounds("/help me", 6), (6, 8));
    }

    /// `TextArea::cursor()` считает позицию в символах, а строка режется по
    /// байтам: на кириллице срез попадал в середину символа, и первый же Tab
    /// ронял клиента с `byte index is not a char boundary`.
    #[test]
    fn test_word_bounds_char_column_on_multibyte() {
        let line = "/сообщение аль";
        let col = line.chars().count();
        assert!(
            col < line.len(),
            "тест должен бить по байт/символьному расхождению"
        );
        let (s, e) = word_bounds(line, col);
        assert_eq!(&line[s..e], "аль");

        let line = "привет 你好世界";
        let (s, e) = word_bounds(line, line.chars().count());
        assert_eq!(&line[s..e], "你好世界");
    }

    #[test]
    fn test_word_bounds_char_column_mid_phrase() {
        // Tab в середине фразы: до курсора — не-ASCII, после — ещё слова
        let line = "отправь аль васе";
        let col = "отправь аль".chars().count();
        let (s, e) = word_bounds(line, col);
        assert_eq!(&line[s..e], "аль");
    }

    #[test]
    fn test_word_bounds_char_column_beyond_chars() {
        let line = "привет";
        let (s, e) = word_bounds(line, 6);
        assert_eq!(&line[s..e], "привет", "курсор в конце — слово целиком");
        assert_eq!(
            word_bounds(line, 7),
            (0, 0),
            "за конец строки — пусто, без паники"
        );
    }

    #[test]
    fn test_find_candidates_completes_room_commands() {
        // `/occupants` и `/who` диспетчер понимает, а в списке Tab их не было —
        // Tab их не дополнял.
        let jids: Vec<String> = vec![];
        assert_eq!(
            find_candidates("/occupants", &jids, &[], None).unwrap(),
            vec!["/occupants"]
        );
        assert_eq!(
            // `/whois` начинается с `/who`, поэтому префикс отдаёт обе команды:
            // список Tab обязан показывать всё, что диспетчер примет с клавиатуры.
            find_candidates("/who", &jids, &[], None).unwrap(),
            vec!["/whois", "/who"]
        );
        assert_eq!(
            find_candidates("/occ", &jids, &[], None).unwrap(),
            vec!["/occupants"]
        );
    }

    /// `/muc` — раздел по образцу `/mam`, и Tab обязан вести себя так же: после
    /// префикса подсказывать подкоманды. Иначе префикс строго хуже голого
    /// написания: там список команд держит в голове человек.
    #[test]
    fn test_find_candidates_muc_prefix_offers_subcommands() {
        let jids: Vec<String> = vec![];
        assert_eq!(
            find_candidates("", &jids, &[], Some("/muc ")).unwrap(),
            vec!["join", "leave", "nick", "topic", "occupants", "who", "bookmark", "bookmarks"],
            "Tab сразу после префикса перечисляет подкоманды"
        );
        assert_eq!(
            find_candidates("bo", &jids, &[], Some("/muc ")).unwrap(),
            vec!["bookmark", "bookmarks"]
        );
        assert_eq!(
            find_candidates("zz", &jids, &[], Some("/muc ")),
            None,
            "нет подходящей подкоманды — не выдумываем кандидатов"
        );
    }

    /// Аргумент подкоманды — та же комната, что у голого написания: `/muc join `
    /// дополняется списком комнат, как `/join `.
    #[test]
    fn test_find_candidates_muc_subcommand_offers_rooms() {
        let rooms = vec!["room@conf.test".to_string()];
        let jids: Vec<String> = vec![];
        assert_eq!(
            find_candidates("", &jids, &rooms, Some("/muc join ")).unwrap(),
            rooms,
            "после `/muc join ` — список комнат"
        );
        assert_eq!(
            find_candidates("room", &jids, &rooms, Some("/muc join ")).unwrap(),
            rooms
        );
    }

    /// Аргумент команды архива — адрес разговора, и Tab обязан предлагать по нему
    /// контакты **и** комнаты: без выбранной вкладки это единственный способ
    /// назвать цель, а `/open` и `/join` по отдельности не дают ни того, ни
    /// другого одним списком.
    #[test]
    fn test_субкоманда_mam_дополняется_контактами_и_комнатами() {
        let jids = vec!["peer@localhost".to_string(), "dev@host".to_string()];
        let rooms = vec![
            "dev@conf.example".to_string(),
            "bots@conference.localhost".to_string(),
        ];
        for sub in MAM_SUBCOMMANDS {
            let prefix = format!("/mam {sub} ");
            assert_eq!(
                find_candidates("", &jids, &rooms, Some(&prefix))
                    .unwrap_or_default()
                    .join(" "),
                "peer@localhost dev@host dev@conf.example bots@conference.localhost",
                "пустое слово после `{prefix}` перечисляет контакты и комнаты"
            );
            let found = find_candidates("conf", &jids, &rooms, Some(&prefix))
                .unwrap_or_default()
                .join(" ");
            assert_eq!(
                found, "dev@conf.example bots@conference.localhost",
                "фильтр `{sub}` ищет по адресу целиком"
            );
        }
    }

    /// Пока субкоманда не дописана, Tab остаётся подсказкой субкоманд, а не
    /// прыгает в адреса: `/mam hist` → `history`, а не список контактов.
    #[test]
    fn test_недописанная_субкоманда_mam_остается_подсказкой_субкоманд() {
        let jids = vec!["hist@localhost".to_string()];
        assert_eq!(
            find_candidates("hist", &jids, &[], Some("/mam ")).unwrap(),
            vec!["history".to_string()],
            "адреса после голого `/mam ` не лезут вместо субкоманд"
        );
    }

    /// Tab обещает то же, что принимает разбор: подкоманды `/ox` — все, режимы
    /// `encrypt` — только режимы, а после `fetch` — адреса, а не список файлов и
    /// не подкоманды заново.
    #[test]
    fn test_окс_дополняет_подкоманды_режимы_и_адреса() {
        let jids = vec!["alice@example.org".to_string()];
        let all = find_candidates("", &jids, &[], Some("/ox ")).unwrap();
        assert_eq!(all.len(), OX_SUBCOMMANDS.len(), "полный список подкоманд");
        assert!(all.contains(&"republish".to_string()));
        assert_eq!(
            find_candidates("imp", &jids, &[], Some("/ox ")).unwrap(),
            vec!["import".to_string()],
            "недописанная подкоманда остаётся подсказкой подкоманд"
        );

        assert_eq!(
            find_candidates("", &jids, &[], Some("/ox encrypt ")).unwrap(),
            OX_ENCRYPT_MODES.iter().map(|m| m.to_string()).collect::<Vec<_>>(),
            "после `encrypt` ждём режим, а не контакт"
        );
        assert_eq!(
            find_candidates("al", &jids, &[], Some("/ox encrypt ")).unwrap(),
            vec!["always".to_string()],
            "адреса в список режимов лезть не должны"
        );

        assert_eq!(
            find_candidates("", &jids, &[], Some("/ox fetch ")).unwrap(),
            jids,
            "после `fetch` — адреса"
        );
        assert_eq!(
            find_candidates("ali", &jids, &[], Some("/ox trust ")).unwrap(),
            jids,
            "по набору адреса фильтруем ростер, а не молчим"
        );
        assert!(
            find_candidates("bob", &jids, &[], Some("/ox trust ")).is_none(),
            "нет такого контакта — нет и окна"
        );
    }

    #[test]
    fn test_cursor_after_is_char_position() {
        assert_eq!(cursor_after(""), (0, 0));
        assert_eq!(cursor_after("привет "), (0, 7), "символы, не байты");
        assert_eq!(cursor_after("первая\nвторая"), (1, 6));
        assert_eq!(cursor_after("а\nб\n"), (2, 0));
    }

    #[test]
    fn test_find_candidates_commands() {
        let jids: Vec<String> = vec![];
        // /h → help, h
        let r = find_candidates("/h", &jids, &[], None).unwrap();
        assert!(r.contains(&"/help".to_string()));
        assert!(r.contains(&"/h".to_string()));
    }

    #[test]
    fn test_find_candidates_command_exact() {
        let jids: Vec<String> = vec![];
        let r = find_candidates("/msg", &jids, &[], None).unwrap();
        assert_eq!(r, vec!["/msg"]);
    }

    #[test]
    fn test_find_candidates_command_no_match() {
        let jids: Vec<String> = vec![];
        assert!(find_candidates("/zzz", &jids, &[], None).is_none());
    }

    #[test]
    fn test_find_candidates_jid() {
        let jids = vec![
            "friend@example.org".into(),
            "buddy@xmpp.example".into(),
            "other@test.org".into(),
        ];
        let r = find_candidates("friend", &jids, &[], None).unwrap();
        assert_eq!(r, vec!["friend@example.org"]);
    }

    #[test]
    fn test_find_candidates_jid_partial() {
        let jids = vec!["friend@example.org".into(), "best_friend@test.org".into()];
        let r = find_candidates("frie", &jids, &[], None).unwrap();
        // Both match: "friend" and "best_friend" both contain "frie"
        assert_eq!(r.len(), 2);
        assert!(r.contains(&"friend@example.org".to_string()));
        assert!(r.contains(&"best_friend@test.org".to_string()));
    }

    #[test]
    fn test_find_candidates_jid_case_insensitive() {
        let jids = vec!["Friend@Example.Org".into()];
        let r = find_candidates("friend", &jids, &[], None).unwrap();
        assert_eq!(r, vec!["Friend@Example.Org"]);
    }

    #[test]
    fn test_find_candidates_jid_no_match() {
        let jids = vec!["friend@example.org".into()];
        assert!(find_candidates("unknown", &jids, &[], None).is_none());
    }

    #[test]
    fn test_find_candidates_empty_word() {
        let jids = vec!["a@b".into()];
        assert!(find_candidates("", &jids, &[], None).is_none());
    }

    #[test]
    fn test_apply_completion() {
        let line = "/h world";
        let bounds = word_bounds(line, 1);
        assert_eq!(bounds, (0, 2));
        let result = apply_completion(line, bounds, "/help");
        assert_eq!(result, "/help world");
    }

    #[test]
    fn test_apply_completion_middle() {
        let line = "say /h dude";
        let bounds = word_bounds(line, 6);
        assert_eq!(bounds, (4, 6));
        let result = apply_completion(line, bounds, "/help");
        assert_eq!(result, "say /help dude");
    }

    #[test]
    fn test_cycle_tab() {
        let mut state = TabState {
            candidates: vec!["a".into(), "b".into(), "c".into()],
            current: 0,
            prefix: "".into(),
            suffix: "".into(),
        };
        assert_eq!(cycle_tab(&mut state), Some("a"));
        assert_eq!(state.current, 1);
        assert_eq!(cycle_tab(&mut state), Some("b"));
        assert_eq!(state.current, 2);
        assert_eq!(cycle_tab(&mut state), Some("c"));
        assert_eq!(state.current, 0); // wrap
    }

    #[test]
    fn test_cycle_shift_tab() {
        let mut state = TabState {
            candidates: vec!["a".into(), "b".into(), "c".into()],
            current: 0,
            prefix: "".into(),
            suffix: "".into(),
        };
        // Shift+Tab retreats, then shows: 0→2→"c"
        assert_eq!(cycle_shift_tab(&mut state), Some("c"));
        assert_eq!(state.current, 2);
        // Next: 2→1→"b"
        assert_eq!(cycle_shift_tab(&mut state), Some("b"));
        assert_eq!(state.current, 1);
        // Next: 1→0→"a"
        assert_eq!(cycle_shift_tab(&mut state), Some("a"));
        assert_eq!(state.current, 0);
    }

    #[test]
    fn test_cycle_empty() {
        let mut state = TabState {
            candidates: vec![],
            current: 0,
            prefix: "".into(),
            suffix: "".into(),
        };
        assert!(cycle_tab(&mut state).is_none());
        assert!(cycle_shift_tab(&mut state).is_none());
    }

    /// `handle_tab` заводит цикл с `current = 1` («первого уже применили»).
    /// Когда кандидат один, это индекс за границей списка — до нормализации
    /// второй Tab после уникального дополнения читал `candidates[1]` при
    /// `len == 1` и вешал клиент (`index out of bounds`).
    #[test]
    fn test_cycle_with_out_of_range_index_wraps_instead_of_panicking() {
        let mut state = TabState {
            candidates: vec!["/theme".into()],
            current: 1,
            prefix: "".into(),
            suffix: "".into(),
        };
        assert_eq!(cycle_tab(&mut state), Some("/theme"));
        assert_eq!(state.current, 0, "индекс нормализован");
        assert_eq!(cycle_shift_tab(&mut state), Some("/theme"));

        let mut state = TabState {
            candidates: vec!["a".into(), "b".into(), "c".into()],
            current: 7,
            prefix: "".into(),
            suffix: "".into(),
        };
        assert_eq!(cycle_tab(&mut state), Some("b"), "7 % 3 = 1");
        assert_eq!(state.current, 2);
    }

    /// `handle_tab` подаёт всю вводную зону одной строкой (`lines().join("\n")`),
    /// поэтому перевод строки — такой же разделитель слов, как пробел: иначе Tab
    /// на второй строке дополнял то, что написано на первой.
    #[test]
    fn test_word_bounds_stops_at_a_newline() {
        let line = "привет\n/me";
        // Колонка каретки считается как символы предыдущих строк плюс перевод —
        // ровно так, как это делает `App::handle_tab`.
        let col = "привет".chars().count() + 1 + "/me".chars().count();
        assert_eq!(
            word_bounds(line, col),
            (13, 16),
            "слово — только `/me` второй строки, а не вся вводная зона"
        );
    }
}
