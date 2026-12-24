//! Разбор строки ввода на аргументы: кавычки и escape, которых не хватает
//! `split_whitespace`.
//!
//! Между нами нет шелла, который снял бы кавычки до команды: клиент читает
//! аргументы сам ([`crate::filepick`], `/upload`, `/ibb`). Поэтому путь
//! `/upload my file.png` значил «файл `my` и хвост `file.png`», а
//! `~/Мои документы/act 2.pdf` был недостижим. Правила shell-подобные: одинарные
//! кавычки, двойные кавычки с escape, backslash вне кавычек; в одинарных кавычках
//! escape не работает — как в шелле. Незакрытая кавычка живёт до конца строки:
//! каретка пикера стоит ровно там, и молчать на полуслове хуже, чем дополнить
//! то, что набрано.

/// Разбить аргументы, понимая кавычки и backslash-escape. Пустой токен из кавычек
/// (`""`) существует — `split_whitespace` его теряет, и команда теряет аргумент.
pub fn split_shell_words(input: &str) -> Vec<String> {
    tokens_with_spans(input).into_iter().map(|(_, word)| word).collect()
}

/// Границы логического токена (в байтах), внутри которого стоит `col` — символ,
/// как его отдаёт каретка ([`crate::completion`] считает так же). Кавычки склеивают
/// слово: путь с пробелом — один токен. Каретка между токенами даёт пустой span на
/// месте каретки — ровно как разбиение по разделителям.
pub fn token_span(line: &str, col: usize) -> (usize, usize) {
    // Контракт дополнения (его тесты это и фиксируют): пустая строка и каретка
    // за концом — пустой span у начала, без паники.
    if line.is_empty() || col > line.chars().count() {
        return (0, 0);
    }
    let target = line
        .char_indices()
        .nth(col)
        .map(|(i, _)| i)
        .unwrap_or(line.len());
    for (span, _) in tokens_with_spans(line) {
        if span.0 <= target && target <= span.1 {
            return span;
        }
    }
    (target, target)
}

/// Нуждается ли токен в котировании при подстановке в строку ввода.
pub fn needs_quote(s: &str) -> bool {
    s.chars().any(|c| c.is_whitespace() || c == '"' || c == '\'' || c == '\\')
}

/// Обернуть токен в кавычки для безопасной подстановки: одинарные, а если внутри
/// есть одинарная кавычка — двойные с escape. Пустая строка не котрируется.
pub fn quote_arg(s: &str) -> String {
    if !needs_quote(s) {
        return s.to_string();
    }
    if !s.contains('\'') {
        format!("'{s}'")
    } else {
        let escaped = s.replace('\\', "\\\\").replace('"', "\\\"");
        format!("\"{escaped}\"")
    }
}

/// Один проход: токены как пары `(байтовые границы сырого текста, снятое значение)`.
pub(crate) fn tokens_with_spans(input: &str) -> Vec<((usize, usize), String)> {
    let mut words: Vec<((usize, usize), String)> = Vec::new();
    // Текущий токен: `None` — токена ещё нет; `Some` — существует, даже пустой.
    let mut cur: Option<(usize, String)> = None;
    let mut quote: Option<char> = None;
    let mut escaped = false;

    for (i, c) in input.char_indices() {
        if escaped {
            let e = cur.get_or_insert((i, String::new()));
            e.1.push(c);
            escaped = false;
            continue;
        }
        match (quote, c) {
            (_, '\\') if !matches!(quote, Some('\'')) => {
                escaped = true;
                cur.get_or_insert((i, String::new()));
            }
            (Some(q), _) if q == c => quote = None,
            (None, '"') | (None, '\'') => {
                quote = Some(c);
                cur.get_or_insert((i, String::new()));
            }
            (_, c) if c.is_whitespace() && quote.is_none() => {
                if let Some((start, word)) = cur.take() {
                    // границы захватывают кавычки: это место в строке, а не значение
                    words.push(((start, i), word));
                }
            }
            (_, c) => {
                cur.get_or_insert((i, String::new())).1.push(c);
            }
        }
    }
    if let Some((start, word)) = cur.take() {
        words.push(((start, input.len()), word));
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_plain_words_split_as_usual() {
        assert_eq!(split_shell_words("/upload a.txt"), vec!["/upload", "a.txt"]);
        assert_eq!(
            split_shell_words("/upload  a.txt\t--jid b@c "),
            vec!["/upload", "a.txt", "--jid", "b@c"]
        );
    }

    #[test]
    fn test_quotes_hold_spaces() {
        assert_eq!(
            split_shell_words("/upload 'my file.png'"),
            vec!["/upload", "my file.png"]
        );
        assert_eq!(
            split_shell_words(r#"/upload "my file.png" --jid b@c"#),
            vec!["/upload", "my file.png", "--jid", "b@c"]
        );
    }

    #[test]
    fn test_backslash_escape_holds_a_space() {
        assert_eq!(
            split_shell_words("/upload my\\ file.png"),
            vec!["/upload", "my file.png"]
        );
    }

    /// Незакрытая кавычка — не ошибка: каретка пикера стоит ровно там, и токен
    /// обязан тянуться до конца строки.
    #[test]
    fn test_unclosed_quote_reaches_end_of_line() {
        assert_eq!(split_shell_words("/upload 'my doc"), vec!["/upload", "my doc"]);
    }

    #[test]
    fn test_needs_quote_and_quoting_roundtrip() {
        assert!(!needs_quote("plain.txt"));
        assert!(needs_quote("my file"));
        assert_eq!(quote_arg("my file"), "'my file'");
        assert_eq!(split_shell_words(&quote_arg("my file")), vec!["my file"]);

        let odd = "it's here";
        assert_eq!(split_shell_words(&quote_arg(odd)), vec![odd]);
    }

    #[test]
    fn test_token_span_covers_the_whole_quoted_path() {
        // курсор в конце quoted-токена — span обязан захватить путь с кавычками,
        // иначе пикер дополняет половину имени
        let line = "/upload 'my file.png'";
        assert_eq!(token_span(line, line.chars().count()), (8, line.len()));

        // курсор внутри того же токена — тот же span
        let col = line.find("file").unwrap(); // символ `f` уже внутри кавычек
        assert_eq!(token_span(line, col), (8, line.len()));

        // обычный токен без кавычек — как раньше
        assert_eq!(token_span("/upload a.txt", 13), (8, 13));

        // каретка на пробеле после команды — пустой span, пикеру там не место
        let plain = "/upload ";
        assert_eq!(token_span(plain, plain.chars().count()), (plain.len(), plain.len()));
    }
}
