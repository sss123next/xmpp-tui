//! Tab-completion for commands and JIDs.
//!
//! - Слово, начинающееся с `/` → подсказка команд
//! - Всё остальное → подсказка JID из ростера / недавних контактов
//! - Многократный Tab циклит по кандидатам

/// Список известных команд (без слэша).
const COMMANDS: &[&str] = &[
    "help", "h",
    "msg",
    "say",
    "target",
    "search",
    "join",
    "leave",
    "topic",
    "clear",
    "theme",
    "mood",
    "quit", "q",
];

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
/// `col` — позиция курсора (0-based). Возвращает (start, end) в байтах.
pub fn word_bounds(line: &str, col: usize) -> (usize, usize) {
    if line.is_empty() || col > line.len() {
        return (0, 0);
    }
    // Идём назад от col до разделителя
    let start = line[..col]
        .rfind(|c: char| c == ' ' || c == '\t')
        .map(|i| i + 1)
        .unwrap_or(0);
    // Идём вперёд от col до разделителя
    let after = &line[col..];
    let end = col + after
        .find(|c: char| c == ' ' || c == '\t')
        .unwrap_or(after.len());
    (start, end)
}

/// Найти кандидаты для дополнения слова.
///
/// - Если слово начинается с `/` — ищем команды.
/// - Иначе — ищем JID в `jid_candidates`, где JID содержит слово.
/// Возвращает `None`, если кандидатов нет.
pub fn find_candidates(word: &str, jid_candidates: &[String]) -> Option<Vec<String>> {
    if word.is_empty() {
        return None;
    }

    if word.starts_with('/') {
        let partial = &word[1..]; // без слэша
        let matches: Vec<String> = COMMANDS
            .iter()
            .filter(|c| c.starts_with(partial))
            .map(|c| format!("/{c}"))
            .collect();
        if matches.is_empty() { None } else { Some(matches) }
    } else {
        let lower = word.to_lowercase();
        let matches: Vec<String> = jid_candidates
            .iter()
            .filter(|jid| jid.to_lowercase().contains(&lower))
            .cloned()
            .collect();
        if matches.is_empty() { None } else { Some(matches) }
    }
}

/// Выполнить дополнение: подставить первый кандидат.
/// Возвращает новую строку целиком.
pub fn apply_completion(line: &str, (start, end): (usize, usize), candidate: &str) -> String {
    let prefix = &line[..start];
    let suffix = &line[end..];
    format!("{prefix}{candidate}{suffix}")
}

/// Циклический перебор кандидатов от текущего состояния.
/// Возвращает `None`, если `state` пуст.
pub fn cycle_tab(state: &mut TabState) -> Option<&str> {
    if state.candidates.is_empty() {
        return None;
    }
    let candidate = &state.candidates[state.current];
    state.current = (state.current + 1) % state.candidates.len();
    Some(candidate.as_str())
}

/// Цикл в обратную сторону.
pub fn cycle_shift_tab(state: &mut TabState) -> Option<&str> {
    if state.candidates.is_empty() {
        return None;
    }
    // Вычитаем с учётом wrapping
    state.current = if state.current == 0 {
        state.candidates.len() - 1
    } else {
        state.current - 1
    };
    let candidate = &state.candidates[state.current];
    Some(candidate.as_str())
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

    #[test]
    fn test_find_candidates_commands() {
        let jids: Vec<String> = vec![];
        // /h → help, h
        let r = find_candidates("/h", &jids).unwrap();
        assert!(r.contains(&"/help".to_string()));
        assert!(r.contains(&"/h".to_string()));
    }

    #[test]
    fn test_find_candidates_command_exact() {
        let jids: Vec<String> = vec![];
        let r = find_candidates("/msg", &jids).unwrap();
        assert_eq!(r, vec!["/msg"]);
    }

    #[test]
    fn test_find_candidates_command_no_match() {
        let jids: Vec<String> = vec![];
        assert!(find_candidates("/zzz", &jids).is_none());
    }

    #[test]
    fn test_find_candidates_jid() {
        let jids = vec!["friend@example.org".into(), "buddy@xmpp.example".into(), "other@test.org".into()];
        let r = find_candidates("friend", &jids).unwrap();
        assert_eq!(r, vec!["friend@example.org"]);
    }

    #[test]
    fn test_find_candidates_jid_partial() {
        let jids = vec!["friend@example.org".into(), "best_friend@test.org".into()];
        let r = find_candidates("frie", &jids).unwrap();
        // Both match: "friend" and "best_friend" both contain "frie"
        assert_eq!(r.len(), 2);
        assert!(r.contains(&"friend@example.org".to_string()));
        assert!(r.contains(&"best_friend@test.org".to_string()));
    }

    #[test]
    fn test_find_candidates_jid_case_insensitive() {
        let jids = vec!["Friend@Example.Org".into()];
        let r = find_candidates("friend", &jids).unwrap();
        assert_eq!(r, vec!["Friend@Example.Org"]);
    }

    #[test]
    fn test_find_candidates_jid_no_match() {
        let jids = vec!["friend@example.org".into()];
        assert!(find_candidates("unknown", &jids).is_none());
    }

    #[test]
    fn test_find_candidates_empty_word() {
        let jids = vec!["a@b".into()];
        assert!(find_candidates("", &jids).is_none());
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
}
