//! Гигиена собственного тестового дерева.
//!
//! Функция `fn test_…` без `#[test]` выглядит как покрытие: она видна в
//! списке функций, упоминается в отчётах о «починенных проблемах» и не
//! исполняется никогда. `rustc` на это только сопливит `is never used` в
//! общем потоке предупреждений, а «тесты проходят» продолжает врать — то
//! есть тест перестаёт быть проверкой ровно в тот момент, когда становится
//! единственной записью о дефекте. Такое уже случилось:
//! `test_close_buffer_then_mam_finished_no_panic` жил без атрибута с самого
//! переноса в `app_tests.rs` и за это время ни разу ничего не проверил.

use std::path::{Path, PathBuf};

/// Все `.rs` дерева `src/`. Обходить надо всё: тестовые модули разбросаны по
/// отдельным файлам (`app_tests.rs`, `ui_tests.rs`, `history_*_tests.rs`) и
/// по вложенным модулям, а мёртвый тест не отличается от живого ничем, кроме
/// одной строки над ним.
fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

/// Имя функции — `test_…`? Модификаторы перебираем циклом: `pub async fn`
/// легко теряет один префикс при наивном `strip_prefix`.
fn is_test_fn(line: &str) -> bool {
    let mut head = line.trim_start();
    loop {
        let before = head;
        for prefix in ["pub(", "pub ", "async ", "const ", "unsafe ", "extern "] {
            if let Some(rest) = head.strip_prefix(prefix) {
                head = rest.trim_start();
            }
        }
        if head == before {
            break;
        }
    }
    head.strip_prefix("fn ")
        .is_some_and(|rest| rest.trim_start().starts_with("test_"))
}

/// Атрибут, который делает функцию тестом. `#[tokio::test]` — тоже тест, и
/// требовать ровно `#[test]` означало бы выдать полдеревa за мёртвые проверки.
fn is_test_attribute(t: &str) -> bool {
    let Some(rest) = t.strip_prefix("#[") else {
        return false;
    };
    let name = rest
        .split(['(', ' ', '='])
        .next()
        .unwrap_or(rest)
        .trim()
        .trim_end_matches(']');
    name == "test" || name == "ignore" || name.ends_with("::test")
}

/// Форма, которой обязан быть тест: без аргументов и без возвращаемого
/// значения — ровно то правило, по которому компилятор вообще допускает
/// `#[test]`. Хелпер `fn test_dir(prefix: &str) -> TempDir` тестом быть не
/// может ни при каком атрибуте, и требовать его было бы ложным подозрением.
fn is_test_shaped(lines: &[&str], fn_line: usize) -> bool {
    let mut head = String::from(lines[fn_line].trim_start());
    for extra in lines.get(fn_line + 1..).unwrap_or_default().iter().take(6) {
        head.push(' ');
        head.push_str(extra.trim());
        if extra.contains('{') || extra.contains(';') {
            break;
        }
    }
    let Some(open) = head.find('(') else {
        return false;
    };
    let after_open = &head[open + 1..];
    let Some(close) = after_open.find(')') else {
        return false;
    };
    if !after_open[..close].trim().is_empty() {
        return false;
    }
    let tail = &after_open[close + 1..];
    let body = tail.find('{').unwrap_or(tail.len());
    !tail[..body].contains("->")
}

/// Над строкой с `fn test_…` обязан лежать `#[test]` (или `#[ignore]` — он
/// тоже осознанный ярлык, и его отсутствие заметнее). Между атрибутом и
/// функцией имеют право стоять документы, другие атрибуты и пустые строки;
/// первая же строка, не похожая ни на что из этого, означает, что шапка
/// функции закончилась и атрибут относится к предыдущему элементу.
fn carries_test_attribute(lines: &[&str], fn_line: usize) -> bool {
    let mut i = fn_line;
    while i > 0 {
        i -= 1;
        let t = lines[i].trim();
        if t.is_empty()
            || t.starts_with("//")
            || t.starts_with("/*")
            || t.starts_with('*')
            || t.ends_with("*/")
        {
            continue;
        }
        if is_test_attribute(t) {
            return true;
        }
        if t.starts_with("#") {
            continue;
        }
        return false;
    }
    false
}

/// Файл тестов, не объявленный ни в одном `mod`, не компилируется и не
/// исполняется никогда — при этом он так же лежит в `src/` и так же честно
/// проходит ревью.
#[test]
fn test_every_test_file_is_declared_as_a_module() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    sources(&root, &mut files);
    files.sort();

    let mut all = String::new();
    for path in &files {
        all.push_str(&std::fs::read_to_string(path).expect("читаемый исходник"));
    }

    let mut orphans = Vec::new();
    for path in &files {
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        if !stem.ends_with("_tests") {
            continue;
        }
        if !all.contains(&format!("mod {stem}")) {
            orphans.push(path.display().to_string());
        }
    }

    assert!(
        orphans.is_empty(),
        "файлы тестов без `mod` — их никто не компилирует:\n{}",
        orphans.join("\n")
    );
}

#[test]
fn test_every_test_function_carries_the_test_attribute() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    sources(&root, &mut files);
    files.sort();
    assert!(
        files.len() > 20,
        "нет исходников рядом с {root:?} — проверка теряет смысл"
    );

    let mut orphaned = Vec::new();
    for path in &files {
        let text = std::fs::read_to_string(path).expect("читаемый исходник");
        let lines: Vec<&str> = text.lines().collect();
        for (i, line) in lines.iter().enumerate() {
            if is_test_fn(line)
                && is_test_shaped(&lines, i)
                && !carries_test_attribute(&lines, i)
            {
                orphaned.push(format!("{}:{}", path.display(), i + 1));
            }
        }
    }

    assert!(
        orphaned.is_empty(),
        "функции `test_*` без `#[test]` не исполняются никогда, сколько бы ни \
         выглядели как проверка:\n{}",
        orphaned.join("\n")
    );
}
