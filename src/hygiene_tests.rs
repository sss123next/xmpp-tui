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

/// Разрешённые ссылки на XEP-0045: номер раздела и его заголовок в актуальной
/// редакции (1.35.x). Список — белый, а не чёрный: сослаться на раздел, которого
/// нет в таблице, можно только дописав сюда строку, — то есть, заглянув в
/// спецификацию и назвав раздел своими словами.
const MUC_SECTIONS: &[(&str, &str)] = &[
    ("7.1", "Order of Events"),
    ("7.2.1", "Basic MUC Protocol"),
    ("7.2.2", "Presence Broadcast"),
    ("7.2.8", "Nickname Conflict"),
    ("7.4", "Sending a Message to All Occupants"),
    ("7.5", "Sending a Private Message"),
    ("7.6", "Changing Nickname"),
    ("7.7", "Changing Availability Status"),
    ("7.14", "Exiting a Room"),
    ("8.1", "Modifying the Room Subject"),
    ("17.2", "Business Rules: Message"),
];

/// Номера, которыми этот репозиторий ссылался годами. Их либо нет в актуальной
/// редакции, либо они рассказывают про другую станцию; правая колонка — где
/// живёт утверждение на самом деле.
const STALE_MUC_SECTIONS: &[(&str, &str)] = &[
    ("7.3", "конфликт ника — Nickname Conflict"),
    ("8.2", "смена темы — Moderator Use Cases"),
    ("8.3", "личное сообщение участнику — Sending a Private Message"),
    ("8.5", "нагрузка muc#user в presence — Presence Broadcast"),
    ("8.1.2", "эхо автору комнатной станции — в разделе про сообщение всем"),
    ("17.2.1", "у Business Rules: Message нет подпунктов"),
];

/// Номер раздела в начале строки: цифры с точками. Возвращает номер и сколько
/// байт он занял, чтобы вызывающий мог продолжить чтение с этого места.
fn section_number(s: &str) -> Option<(String, usize)> {
    let bytes = s.as_bytes();
    let mut n = 0;
    while n < bytes.len() && (bytes[n].is_ascii_digit() || bytes[n] == b'.') {
        n += 1;
    }
    if n == 0 || !bytes[0].is_ascii_digit() {
        return None;
    }
    let raw = &s[..n];
    if raw.starts_with('.') || raw.ends_with('.') || raw.contains("..") {
        return None;
    }
    Some((raw.to_string(), n))
}

/// Разделители перечисления ссылок: «§8.1/§8.1.2», «§8.1, §8.3», «§7.4 и
/// §17.2». Слово «и» откусывается только вместе с пробелом за спиной, иначе
/// оно съело бы начало следующего слова.
fn skip_separators(s: &str) -> &str {
    let mut tail = s.trim_start();
    loop {
        let next = tail
            .strip_prefix('/')
            .or_else(|| tail.strip_prefix(','))
            .or_else(|| tail.strip_prefix('и').filter(|rest| rest.starts_with(' ')));
        match next {
            Some(rest) => tail = rest.trim_start(),
            None => return tail,
        }
    }
}

/// Все ссылки на раздел XEP-0045 в тексте: байтовый сдвиг упоминания и
/// номер раздела. `§` обязателен у первого номера — иначе версия спецификации
/// («XEP-0045 1.35.6») сошла бы за ссылку; в перечислении он уже необязателен.
fn muc_cited_sections(text: &str) -> Vec<(usize, String)> {
    const MARKER: &str = "XEP-0045";
    let mut hits = Vec::new();
    for (offset, _) in text.match_indices(MARKER) {
        let mut tail = &text[offset + MARKER.len()..];
        let mut first = true;
        loop {
            let head = skip_separators(tail);
            let marked = head.starts_with('§');
            let after_mark = head
                .strip_prefix("§§")
                .unwrap_or_else(|| head.strip_prefix('§').unwrap_or(head));
            if first && !marked {
                break;
            }
            let Some((number, taken)) = section_number(after_mark) else {
                break;
            };
            hits.push((offset, number));
            tail = &after_mark[taken..];
            first = false;
        }
    }
    hits
}

/// Слова, по которым читается тема раздела. Проверка дымовая, а не доказательная:
/// она не устанавливает, что ссылка верна, но не пускает дальше номер, вокруг
/// которого нет ни одного слова его собственной темы. Именно так и случилось с
/// «§8.1 требует type='groupchat'»: номер существует, а утверждение — в другом
/// разделе, и глазами такая ссылка выглядит правильно.
const MUC_SECTION_CLUES: &[(&str, &[&str])] = &[
    ("7.2.1", &["muc", "вход", "join", "presence", "ник", "nick"]),
    ("7.2.2", &["muc#user", "presence", "присутстви"]),
    ("7.2.8", &["conflict", "конфликт", "ник", "nick"]),
    (
        "7.4",
        &[
            "groupchat",
            "сообщени",
            "message",
            "станц",
            "реплик",
            "эхо",
            "автор",
            "отправител",
        ],
    ),
    ("7.5", &["личн", "private", "chat", "nick", "участник", "разговор"]),
    ("7.6", &["nick", "ник", "presence", "occupant"]),
    ("7.7", &["show", "доступност", "away", "dnd", "presence"]),
    (
        "7.14",
        &["unavailable", "выход", "leave", "presence", "ник", "nick"],
    ),
    ("8.1", &["subject", "тем"]),
    (
        "17.2",
        &["composing", "0085", "печатает", "message", "typed", "состояни"],
    ),
];

/// Текст строки с цитатой, строки до неё и двух после: предложение в
/// документации переносится, и слово спокойно сидит через перенос.
fn citation_window(text: &str, offset: usize) -> String {
    let start = text[..offset].rfind('\n').map_or(0, |i| i + 1);
    let mut end = start;
    for _ in 0..3 {
        match text[end..].find('\n') {
            Some(n) => end += n + 1,
            None => break,
        }
    }
    let head = text[..start].trim_end_matches('\n');
    let before = head.rfind('\n').map_or(0, |i| i + 1);
    text[before..end].to_lowercase()
}

/// Все `.md` дерева: отдельно рекурсивный обход и отдельно файлы самого
/// каталога — `README.md` лежит в корне репозитория, а `docs/` нужен целиком.
fn markdown(dir: &Path, top_level_only: bool, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if !top_level_only {
                markdown(&path, false, out);
            }
        } else if path.extension().is_some_and(|ext| ext == "md") {
            out.push(path);
        }
    }
}

/// Ссылка на спецификацию обязана вести в раздел, где процитированное
/// утверждение напечатано. Это не косметика: номер раздела — единственная
/// проверка, доступная читателю комментария, и когда он указывает в пустоту,
/// правится и само утверждение. Так вышло с MUC: репозиторий ссылался на
/// «§8.1» в вопросе типа комнатной станции, на «§8.3» там, где личное
/// сообщение, и на «§8.5» там, где presence — а по этим номерам в актуальной
/// редакции лежали смена темы модератором, выдача голоса и бан.
#[test]
fn test_the_muc_citations_point_at_real_sections() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    sources(&root.join("src"), &mut files);
    markdown(root, true, &mut files);
    markdown(&root.join("docs"), false, &mut files);
    files.sort();
    assert!(
        files.len() > 20,
        "рядом с {root:?} нет ни исходников, ни документации — проверка теряет смысл"
    );

    let mut wrong = Vec::new();
    let mut cited = 0usize;
    for path in &files {
        let text = std::fs::read_to_string(path).expect("читаемый исходник");
        for (offset, number) in muc_cited_sections(&text) {
            cited += 1;
            let line = text[..offset].matches('\n').count() + 1;
            let Some((_, title)) = MUC_SECTIONS.iter().find(|(n, _)| *n == number) else {
                let hint = STALE_MUC_SECTIONS
                    .iter()
                    .find(|(n, _)| *n == number)
                    .map_or(String::new(), |(_, where_it_lives)| {
                        format!(" — {where_it_lives}")
                    });
                wrong.push(format!(
                    "{}:{}: XEP-0045 §{number}{hint}",
                    path.display(),
                    line
                ));
                continue;
            };
            let Some((_, clues)) = MUC_SECTION_CLUES.iter().find(|(n, _)| *n == number) else {
                continue;
            };
            let window = citation_window(&text, offset);
            if !clues.iter().any(|clue| window.contains(*clue)) {
                wrong.push(format!(
                    "{}:{}: XEP-0045 §{number} — это «{title}», а вокруг нет ни одного \
                     слова из {clues:?}",
                    path.display(),
                    line
                ));
            }
        }
    }

    assert!(
        cited > 30,
        "найдено всего {cited} ссылок на XEP-0045 — обход сломался, а не ссылки"
    );
    assert!(
        wrong.is_empty(),
        "ссылки ведут в разделы, где процитированного утверждения нет:\n{}",
        wrong.join("\n")
    );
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

/// Все `#[allow(dead_code)]` дерева с тем, к чему они приклеены. Исключение
/// обязано быть названо здесь: молча выключенный `rustc` — это молча живущий в
/// дереве неисзываемый код, а он обрастает документацией, которая со временем
/// начинает описывать соседа (см. `request_mam`, над которым висело
/// «Unix-время сейчас (секунды)»).
const DEAD_CODE_EXCEPTIONS: &[(&str, &str)] = &[
    // Значение поля-хранителя не читает никто — в этом и смысл RAII: guard
    // держит lock до `Drop`, и «мёртвое» поле здесь единственное живое.
    ("src/lib.rs", "std::sync::MutexGuard<'static, ()>,"),
    // Поле-мишень теста `test_unknown_scroll_action_is_rejected`: оно нужно,
    // чтобы парсер вообще добрался до разбора значения `wheel = "hist"`, а
    // проверяется в тесте отказ десериализации, не поле.
    ("src/config.rs", "struct W {"),
];

/// Документирующий блок, отделённый пустой строкой от следующего документирующего
/// блока, — не второй абзац той же документации, а осиротевший комментарий:
/// компилятор склеивает все `///` перед элементом, и висячий текст доезжает до
/// чужой функции. Так над `presence_show_name` стояло «Разобрать MUC JID
/// (room@conference/nick) на комнату и ник.», а над `message_ids` — рассказ про
/// `<delay/>`. Домашний стиль — пустая строка *внутри* блока (голый `///`),
/// поэтому пустая строка между блоками не несёт смысла и обязана исчезнуть
/// вместе с осиротевшим текстом.
#[test]
fn test_no_doc_block_dangles_over_the_next_one() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    sources(&root, &mut files);
    files.sort();
    assert!(
        files.len() > 20,
        "нет исходников рядом с {root:?} — проверка теряет смысл"
    );

    let mut dangling = Vec::new();
    for path in &files {
        let text = std::fs::read_to_string(path).expect("читаемый исходник");
        let mut after_doc = false;
        let mut blank = false;
        for (i, line) in text.lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.starts_with("///") {
                if after_doc && blank {
                    dangling.push(format!("{}:{}: {}", path.display(), i + 1, trimmed));
                }
                after_doc = true;
                blank = false;
            } else if trimmed.is_empty() {
                blank = true;
            } else {
                after_doc = false;
                blank = false;
            }
        }
    }

    assert!(
        dangling.is_empty(),
        "документирующие блоки висят над другим документирующим блоком, то есть \
         приклеятся к элементу ниже него, а не к тому, о котором пишут:\n{}",
        dangling.join("\n")
    );
}

/// Разобранный долг: осиротевшие блоки `src/tests.rs`, чьи тексты описывают
/// тесты, уехавшие в `app_tests.rs` и `ui_tests.rs`. Переносить их надо по
/// одному, сверяя абзац с телом владельца, — пачкой это делает ровно то, что и
/// сам долг: приклеивает рационал не к тому тесту. Ключ — первые 48 символов
/// первой строки блока: номер строки в списке не живёт (район правят), а текст
/// обязан быть узнаваем, чтобы запись нельзя было протащить «на глаз».
const DOC_ORPHAN_DEBT: &[(&str, &str)] = &[
    ("src/tests.rs", "/// `/quit` из управляющего сокета обязан заверш"),
    ("src/tests.rs", "/// Цикл рисования зовёт подсветку на каждом вит"),
    ("src/tests.rs", "/// Индикатор относится к разговору, а не к чужо"),
    ("src/tests.rs", "/// Настроение принадлежит контакту, а ростер кл"),
    ("src/tests.rs", "/// `Jid` нормализует адрес: `Room@Conf.Test` об"),
    ("src/tests.rs", "/// Колесо над ростером листает список на `scrol"),
    ("src/tests.rs", "/// Отметка «печатает» принадлежит человеку. В 1"),
    ("src/tests.rs", "/// Реплика от `room@conf/nick` с `type='chat'` "),
    ("src/tests.rs", "/// parse_roster_query нормализует JID (RFC 7622"),
    ("src/tests.rs", "/// Симулирует реальный сеанс: сервер прислал Ro"),
    ("src/tests.rs", "/// Проверяет, что `/mam fillgaps` отправляет Re"),
    ("src/tests.rs", "/// Базовый сценарий: Latest (Dec 13) → Expand ("),
    ("src/tests.rs", "/// Проверяет, что после scroll-догрузки хроноло"),
    ("src/tests.rs", "/// Симулирует одновременную работу Latest (свеж"),
    ("src/tests.rs", "/// Проверяет что при каждом скролле load_histor"),
    ("src/tests.rs", "/// Симулируем сценарий:"),
    ("src/tests.rs", "/// Scroll near top + oldest_stamp set + count<l"),
    ("src/tests.rs", "/// Expand single segment: messages + MamFinishe"),
];

/// Под документирующим блоком обязан лежать элемент. Пустая строка, обычный
/// комментарий или закрывающая скобка означают, что элемент ушёл (или уехал в
/// другой файл), а текст остался. Компилятору смысл текста неинтересен: он
/// приклеит `///` к первому элементу ниже — до баннера района дело не касается,
/// там нет элемента, поэтому висячий док доезжает до первого `#[test]`
/// следующего района и «документирует» чужую проверку. Так в `src/tests.rs`
/// висело 27 блоков — рационалы тестов, тела которых переехали в `app_tests.rs`
/// и `ui_tests.rs`: знание пережило переезд, но перестало относиться к чему-либо.
#[test]
fn test_every_doc_block_has_an_item_below_it() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    sources(&root.join("src"), &mut files);
    files.sort();
    assert!(
        files.len() > 20,
        "нет исходников рядом с {root:?} — проверка теряет смысл"
    );

    let mut orphaned = Vec::new();
    for path in &files {
        let text = std::fs::read_to_string(path).expect("читаемый исходник");
        let relative = path
            .strip_prefix(root)
            .unwrap_or(path.as_path())
            .display()
            .to_string();
        let lines: Vec<&str> = text.lines().map(str::trim).collect();
        for (i, line) in lines.iter().enumerate() {
            if !line.starts_with("///") {
                continue;
            }
            let next = lines.get(i + 1).copied().unwrap_or("");
            if next.starts_with("///") {
                continue; // середина блока, не его конец
            }
            // Вариант enum, поле структуры, атрибут, `let` — элементы, документ
            // над ними на месте. Не элементом считаются пустая строка,
            // комментарий любого вида и закрывающая скобка.
            let glued = !next.is_empty()
                && !next.starts_with("//")
                && !next.starts_with("/*")
                && !next.starts_with('*')
                && !next.starts_with('}')
                && !next.starts_with(')');
            if glued {
                continue;
            }
            let mut start = i;
            while start > 0 && lines[start - 1].starts_with("///") {
                start -= 1;
            }
            orphaned.push((relative.clone(), lines[start].to_string()));
        }
    }

    let mut debt = DOC_ORPHAN_DEBT.to_vec();
    let mut unexpected = Vec::new();
    for (file, block) in &orphaned {
        match debt.iter().position(|(f, p)| f == file && block.starts_with(*p)) {
            Some(hit) => {
                debt.remove(hit);
            }
            None => unexpected.push(format!("{file}: {block}")),
        }
    }
    let forgotten: Vec<String> = debt.iter().map(|(f, p)| format!("{f}: {p}")).collect();

    assert!(
        unexpected.is_empty() && forgotten.is_empty(),
        "документирующие блоки висят над пустотой или комментарием: компилятор отдаст их \
         первому элементу ниже, а не тому, о котором в них написано.\nновые осиротевшие \
         блоки (перенесите текст к владельцу):\n{}\nзабытые в списке долга (текста в дереве \
         больше нет — уберите строку):\n{}",
        unexpected.join("\n"),
        forgotten.join("\n")
    );
}

/// Единственный бесплатный сторож мёртвого кода — предупреждение `rustc`;
/// `#[allow(dead_code)]` выключает его навсегда, и дерево начинает копить
/// функции, которые никто не вызывает. Каждое исключение перечислено в
/// `DEAD_CODE_EXCEPTIONS` и обязано объяснять причину.
#[test]
fn test_dead_code_allowances_are_only_the_listed_ones() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    sources(&root.join("src"), &mut files);
    files.sort();

    let mut found = Vec::new();
    for path in &files {
        let text = std::fs::read_to_string(path).expect("читаемый исходник");
        let relative = path
            .strip_prefix(root)
            .unwrap_or(path.as_path())
            .display()
            .to_string();
        let lines: Vec<&str> = text.lines().map(str::trim).collect();
        for (i, line) in lines.iter().enumerate() {
            if !line.starts_with("#[allow(dead_code") {
                continue;
            }
            // Атрибут может стоять и в той же строке, что и поле (кортежное
            // поле-хранитель), и над следующим элементом через другие атрибуты.
            let tail = line.trim_start_matches("#[allow(dead_code)]").trim();
            let item = if tail.is_empty() {
                lines[i + 1..]
                    .iter()
                    .find(|next| !next.is_empty() && !next.starts_with('#'))
                    .copied()
                    .unwrap_or("<конец файла>")
            } else {
                tail
            };
            found.push((relative.clone(), item.to_string()));
        }
    }

    let mut extra = Vec::new();
    let mut listed = DEAD_CODE_EXCEPTIONS.to_vec();
    for (file, item) in &found {
        if let Some(hit) = listed.iter().position(|(f, i)| f == file && i == item) {
            listed.remove(hit);
        } else {
            extra.push(format!("{file}: {item}"));
        }
    }
    let forgotten: Vec<String> = listed.iter().map(|(f, i)| format!("{f}: {i}")).collect();

    assert!(
        extra.is_empty() && forgotten.is_empty(),
        "белый список `#[allow(dead_code)]` разошёлся с деревом.\nлишние в дереве (их нет в \
         списке — это выключенный сторож мёртвого кода):\n{}\nзабытые в списке (в дереве их \
         больше нет):\n{}",
        extra.join("\n"),
        forgotten.join("\n")
    );
}

/// Таблица клавиш обязана описывать то, что делает код, — читатель верит ей
/// буквально. `PageUp`/`PageDown` листают на страницу, то есть на высоту
/// панели чата (`screen.chat_inner.height`), а не на «10 строк»: с 2026-12-09
/// страница отмеряется строками экрана, потому что прежние `scroll += 10` на
/// истории с переносами были полэкрана или два, а без потолка ещё и уводили
/// окно в пустой экран. Строка без слова о высоте — это либо устаревшее
/// обещание, либо исчезнувшее описание; читатель не различит ни то ни другое.
#[test]
fn test_the_key_tables_promise_the_real_page_size() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut wrong = Vec::new();
    for relative in ["README.md", "docs/USAGE.md"] {
        let path = root.join(relative);
        let text = std::fs::read_to_string(&path).expect("читаемая документация пользователя");
        let row = text
            .lines()
            .map(str::trim)
            // `Ctrl+PageUp` — переключение буфера, другая ветка и другая строка
            // таблицы; под проверкой только листовка чата.
            .find(|line| {
                line.starts_with('|')
                    && line.contains("PageUp")
                    && line.contains("PageDown")
                    && !line.contains("Ctrl")
            });
        match row {
            None => wrong.push(format!("{relative}: в таблице клавиш нет строки про `PageUp` / `PageDown`")),
            Some(line) if !line.contains("высот") => {
                wrong.push(format!("{relative}: {line}"))
            }
            Some(_) => {}
        }
    }
    assert!(
        wrong.is_empty(),
        "страница чата равна высоте панели (`screen.chat_inner.height`), а таблицы клавиш \
         обещают иное:\n{}",
        wrong.join("\n")
    );
}

/// Справка — не то, что человек откроет, прочтя исходники: browse-окно и
/// длинную страницу он обязан найти в документации, иначе темы остаются
/// функцией, о которой знает только её автор. Проверка не пересказывает текст,
/// а требует три факт, которые нельзя вывести из интерфейса до того, как в него
/// попали: как открыть список (`Tab` после `/help`), как позвать одну страницу
/// (`/help <тема>`) и что означают многоточие в предпросмотре (страница
/// обрезана, а не короткая).
#[test]
fn test_the_docs_tell_how_to_open_and_read_the_help() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut wrong = Vec::new();
    for relative in ["README.md", "docs/USAGE.md"] {
        let path = root.join(relative);
        let text = std::fs::read_to_string(&path).expect("читаемая документация пользователя");
        if !text.contains("/help <") {
            wrong.push(format!(
                "{relative}: нет формы `/help <тема>` — читатель не узнает, что одна страница вызывается напрямую"
            ));
        }
        if !text
            .lines()
            .any(|line| line.contains("/help") && line.contains("Tab"))
        {
            wrong.push(format!(
                "{relative}: ни одна строка не связывает `/help` с `Tab` — вход в browse-окно описан только в коде"
            ));
        }
    }
    // Многоточие — единственный признак, что страница длиннее предпросмотра:
    // без него читатель решает, что справка и правда обрывается.
    let usage = std::fs::read_to_string(root.join("docs/USAGE.md")).expect("USAGE читается");
    if !usage.contains("page continues") {
        wrong.push("docs/USAGE.md: не объяснена пометка `… page continues` в предпросмотре".into());
    }
    assert!(
        wrong.is_empty(),
        "документация молчит о справке, которую умеет клиент:\n{}",
        wrong.join("\n")
    );
}

/// Имена всех `/команд`, которые диспатчер знает по-настоящему: литералы-ветки
/// `match` в `src/app/commands.rs`. Источник должен быть исполняемый, а не
/// ещё один рукописный список — иначе проверка «доки совпадают с кодом»
/// опирается на тот же класс ошибок, который ловит.
///
/// Из строки берём только часть до `=>`: литералы тела ветки («Usage:
/// /upload …») командами не являются. Первым именем строки считается основная
/// команда, остальные — алиасы (`"/quit" | "/q" =>`).
pub(crate) fn command_arms() -> (Vec<String>, Vec<String>) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/app/commands.rs");
    let text = std::fs::read_to_string(&path).expect("диспатч читается");
    let mut primary = Vec::new();
    let mut aliases = Vec::new();
    for line in text.lines() {
        let line = line.trim_start();
        if !line.starts_with('"') {
            continue;
        }
        let arms = line.split("=>").next().unwrap_or("");
        let mut rest = arms;
        let mut first = true;
        while let Some(at) = rest.find("\"/") {
            let name = slash_word(&rest[at + 2..]);
            if !name.is_empty() {
                if first {
                    primary.push(name.clone());
                    first = false;
                } else {
                    aliases.push(name);
                }
            }
            rest = &rest[at + 2..];
        }
    }
    primary.sort();
    primary.dedup();
    aliases.sort();
    aliases.dedup();
    (primary, aliases)
}

/// Имя команды в начале строки: латинические строчные буквы, цифры и дефис.
fn slash_word(s: &str) -> String {
    s.chars()
        .take_while(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-')
        .collect()
}

/// Команды, названные в markdown: всё, что стоит в inline-коде и начинается
/// со `/`, и всё, чем начинается строка внутри fenced-блока (образцы ввода).
///
/// Пути отсекаем по второму слэшу и точке: `/run/user/1000/xmpp-tui.sock` и
/// `/tmp/x.log` — не команды, а `/history friend@host` — обещание команды.
fn documented_commands(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut fenced = false;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            if trimmed.starts_with('/') {
                push_command(&mut out, trimmed);
            }
            continue;
        }
        let mut rest = line;
        while let Some(open) = rest.find('`') {
            let after_open = &rest[open + 1..];
            let Some(close) = after_open.find('`') else { break };
            push_command(&mut out, &after_open[..close]);
            rest = &after_open[close + 1..];
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Один `/<имя>` в начале строки или inline-кода: аргументы, путь и расширение
/// имени не входят в команду.
fn push_command(out: &mut Vec<String>, span: &str) {
    let Some(body) = span.strip_prefix('/') else { return };
    let name = slash_word(body);
    let tail = &body[name.len()..];
    if !name.is_empty() && !tail.starts_with('/') && !tail.starts_with('.') {
        out.push(name);
    }
}

/// Команды из абзаца, который клянётся, что их нет («Из запланированного не
/// реализовано …»). Это единственный легальный способ упомянуть в README
/// несуществующую команду.
fn readme_absent_commands(text: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut in_paragraph = false;
    for line in text.lines() {
        if line.trim().is_empty() {
            in_paragraph = false;
            continue;
        }
        if line.contains("не реализовано") {
            in_paragraph = true;
        }
        if in_paragraph {
            names.extend(documented_commands(line));
        }
    }
    names.sort();
    names.dedup();
    names
}

/// Читатель верит документации буквально: строка таблицы «Все команды» — это
/// обещание, что команда существует и работает. `docs/USAGE.md` врал ровно так:
/// в таблице висела строка `/history [jid]`, которой диспатчер не знает
/// (настоящая команда — `/mam history`), а `/search` и `/config` стояли в
/// README-списке «не реализовано», хотя выполняются. Проверка двусторонняя:
/// таблица обязана перечислять ровно те команды, что умеет диспетчер.
#[test]
fn test_no_doc_promise_or_denial_about_commands_lies() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let (primary, aliases) = command_arms();
    let mut real = primary.clone();
    real.extend(aliases.iter().cloned());
    real.sort();
    real.dedup();

    let usage =
        std::fs::read_to_string(root.join("docs/USAGE.md")).expect("USAGE читается");
    let readme = std::fs::read_to_string(root.join("README.md")).expect("README читается");
    let absent = readme_absent_commands(&readme);

    let mut wrong = Vec::new();
    for name in documented_commands(&usage) {
        if !real.contains(&name) {
            wrong.push(format!("docs/USAGE.md называет несуществующую команду `/{name}`"));
        }
    }
    for name in documented_commands(&readme) {
        if !real.contains(&name) && !absent.contains(&name) {
            wrong.push(format!(
                "README называет несуществующую команду `/{name}` (её нет и в списке «не реализовано»)"
            ));
        }
    }
    for name in &absent {
        if real.contains(name) {
            wrong.push(format!(
                "README числится как «не реализовано», а `/{name}` выполняется"
            ));
        }
    }
    assert!(
        wrong.is_empty(),
        "список команд в документации разошёлся с диспатчером `src/app/commands.rs`:\n{}",
        wrong.join("\n")
    );
}

/// Команд у клиента три списка: ветки `match`, справочник `COMMAND_HELP` (он
/// же `/help`, он же usage-подсказка) и список Tab-дополнения. README клянёт,
/// что последний «один и тот же (`COMMAND_HELP`)», — это было неправдой:
/// `completion::COMMANDS` жил отдельно и пережил несколько команд, о которых
/// справочник не знал (`/upload`, `/ft-status`, `/ibb`). Расхождение видно
/// только по поведению: Tab дополняет команду, `/help` её молча не перечисляет,
/// а вызов без аргументов отвечает «Unknown» о команде, которая работает.
///
/// Проверка замкнутая: справочник обязан покрывать ровно основные команды
/// диспатчера, а Tab — основные плюс алиасы. Ни лишнего, ни недостающего.
#[test]
fn test_the_help_and_tab_lists_cover_exactly_the_real_commands() {
    let (primary, aliases) = command_arms();

    let help: Vec<String> = crate::app::commands::COMMAND_HELP
        .iter()
        .map(|c| c.name.to_string())
        .collect();
    let mut tab: Vec<String> = crate::completion::find_candidates("/", &[], &[], None)
        .unwrap_or_default()
        .into_iter()
        .map(|word| word.trim_start_matches('/').to_string())
        .collect();
    tab.sort();
    tab.dedup();

    let mut expected_tab = primary.clone();
    expected_tab.extend(aliases.iter().cloned());
    expected_tab.sort();
    expected_tab.dedup();

    let wrong = [
        missing(&primary, &help, "в `COMMAND_HELP`"),
        extra(&help, &primary, &aliases, "в `COMMAND_HELP`"),
        missing(&expected_tab, &tab, "в Tab-дополнении"),
        extra(&tab, &primary, &aliases, "в Tab-дополнении"),
    ]
    .concat();

    assert!(
        wrong.is_empty(),
        "списки команд разошлись с ветками `match` в `src/app/commands.rs`:\n{}",
        wrong.join("\n")
    );
}

/// Чего нет в `list`, хотя должно быть.
fn missing(expected: &[String], list: &[String], where_: &str) -> Vec<String> {
    expected
        .iter()
        .filter(|name| !list.contains(name))
        .map(|name| format!("`/{name}` нет {where_}, хотя диспатчер её знает"))
        .collect()
}

/// Что в `list` лишнее: ни основной команды, ни алиаса.
fn extra(list: &[String], primary: &[String], aliases: &[String], where_: &str) -> Vec<String> {
    list.iter()
        .filter(|name| !primary.contains(name) && !aliases.contains(name))
        .map(|name| format!("`/{name}` есть {where_}, а такой команды диспатчер не знает"))
        .collect()
}

/// Команды, чей аргумент — файл, узнаются по `<file>` в справочнике, а пикер
/// держит свой короткий список. Расхождение обоюдно и оба молчаливы: команда с
/// `<file>` без пикера предложит под файлом адреса, а пикер без такой команды в
/// справочнике — предложит файлы там, где их больше не просят.
#[test]
fn test_the_picker_covers_every_command_that_takes_a_file() {
    let picker: Vec<String> = crate::filepick::path_arg_names()
        .iter()
        .map(|name| name.to_string())
        .collect();
    let declared: Vec<String> = crate::app::commands::COMMAND_HELP
        .iter()
        .filter(|c| c.usage.contains("<file>") || c.usage.contains("<path>"))
        .map(|c| c.name.to_string())
        .collect();

    let mut wrong: Vec<String> = declared
        .iter()
        .filter(|name| !picker.contains(name))
        .map(|name| format!("`/{name}` берёт файл, а пикер её не знает"))
        .collect();
    wrong.extend(
        picker
            .iter()
            .filter(|name| !declared.contains(name))
            .map(|name| format!("пикер знает `/{name}`, а справочник не обещает файла")),
    );

    assert!(
        wrong.is_empty(),
        "список пикера файлов (`filepick::path_arg_names`) разошёлся со справочником:\n{}",
        wrong.join("\n")
    );
}
