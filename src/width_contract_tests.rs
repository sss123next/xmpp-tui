//! Договор о ширине глифов: интерфейс не печатает то, ширину чего эмулятор
//! понимает иначе, чем мы.
//!
//! «Съеденный при прокрутке последний символ» — это НЕ съеденный символ, а
//! СДВИГ. Если эмулятор тратит на глиф две ячейки, а мы посчитали одну, хвост
//! строки уезжает на ячейку вперёд, последняя ячейка строки встаёт туда, где у
//! нас стоял пробел, а колонка правее остаётся с символом ПРОШЛОГО кадра: дифф
//! в неё не приезжает, потому что `previous`-буфер уверен, что там и так нужное.
//! Отсюда ровно те симптомы, что описал пользователь: копия из буфера полная,
//! перерисовка строки (меню поверх, колесо мыши) символы возвращает, а сами
//! строки набраны «обычными» буквами — потому что сдвигает строку глиф в
//! НАЧАЛЕ (иконка, рамка, таб-бар), а страдают буквы в КОНЦЕ.
//!
//! Буферные тесты механизм не видят в принципе: `TestBackend` сверяет БУФЕРЫ, а
//! в терминал уезжает дифф между ними. Власть над эмулятором нулевая, поэтому
//! политика одна: ни один глиф из таблицы ниже не должен появляться в нашем
//! выводе. Остальное — обещание, которое может исполнить только таблица замеров
//! (`src/bin/width-probe.rs`), а не поправка на глаз.

use std::collections::HashMap;

use crate::buffer::BufferKind;
use crate::test_harness::*;

/// Глифы, ширина которых расходится между `unicode-width` (на ней сидит
/// ratatui, то есть наши расчёты) и tmux 3.8.
///
/// Числа — результат замера `src/bin/width-probe.rs` (375 глифов, разошлись
/// эти; оракул — сам факт переноса строки в панели известной ширины). Это
/// именно измерение, а не подозрение: например, `❤`+U+FE0E считали двухъячеечным,
/// а по факту 1/1 — догадки здесь уже стоили дня работы.
///
/// В тексте входящих сообщений мы такие глифы удержать не властны — этот набор
/// ограничивает НАШ chrome: иконки, заголовки, системные строки.
const CONTESTED: &[(char, &str)] = &[
    ('\u{2630}', "☰ мы 1 ячейка, tmux 2"),
    ('\u{2631}', "☱ мы 1 ячейка, tmux 2"),
    ('\u{2633}', "☳ мы 1 ячейка, tmux 2"),
    ('\u{2637}', "☷ мы 1 ячейка, tmux 2"),
    ('\u{270C}', "✌ мы 1 ячейка, tmux 2"),
    ('\u{FE0E}', "вариационный селектор VS15: мы 0 ячеек, tmux 1"),
    ('\u{FE0F}', "вариационный селектор VS16: мы 0 ячеек, tmux 1"),
    ('\u{00AD}', "мягкий перенос: мы 0 ячеек, tmux 1"),
];

/// Чем именно текст нарушает договор (пусто = не нарушает).
fn contested_in(text: &str) -> Vec<String> {
    text.chars()
        .filter_map(|c| {
            CONTESTED
                .iter()
                .find(|(ch, _)| *ch == c)
                .map(|(_, why)| why.to_string())
        })
        .collect()
}

/// Что реально уехало на экран: нарушения по всем ячейкам кадра.
fn hits_on_screen(app: &App, width: u16, height: u16) -> Vec<String> {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|f| ui(f, app)).unwrap();
    let buf = terminal.backend().buffer().clone();
    let mut hits = Vec::new();
    for y in 0..buf.area().height {
        for x in 0..buf.area().width {
            for why in contested_in(buf[(x, y)].symbol()) {
                hits.push(format!("строка {y}, колонка {x}: {why}"));
            }
        }
    }
    hits
}

/// Приложение с ростером: заголовки групп рисуются тем же глифом, что и
/// иконка списка, и живут в колонке, стоящей левее чата.
fn app_with_grouped_roster() -> App {
    App {
        roster: HashMap::from([
            (
                "a@example.org".to_string(),
                RosterEntry {
                    jid: "a@example.org".into(),
                    display: "● a".into(),
                    presence: RosterPresence::Online,
                    groups: vec!["General".into()],
                    roster_name: None,
                },
            ),
            (
                "b@example.org".to_string(),
                RosterEntry {
                    jid: "b@example.org".into(),
                    display: "○ b".into(),
                    presence: RosterPresence::Offline,
                    groups: vec!["Friends".into()],
                    roster_name: None,
                },
            ),
        ]),
        ..make_app()
    }
}

/// Все виды буферов — то есть весь набор иконок, который таб-бар и hotlist
/// способны напечатать. Новый вариант `BufferKind` надо добавить сюда: иначе
/// его иконка окажется вне договора, молча.
const ALL_KINDS: &[BufferKind] = &[
    BufferKind::Chat,
    BufferKind::Muc,
    BufferKind::Hotlist,
    BufferKind::Status,
    BufferKind::Debug,
    BufferKind::Search,
    BufferKind::Bookmarks,
];

#[test]
fn test_no_buffer_icon_is_a_disputed_glyph() {
    let mut bad = Vec::new();
    for kind in ALL_KINDS {
        for why in contested_in(kind.icon()) {
            bad.push(format!("{kind:?} → «{}»: {why}", kind.icon()));
        }
    }
    assert!(
        bad.is_empty(),
        "иконка буфера шире, чем мы обещали эмулятору, — строка таббара \
         сдвинется, и хвост вкладок («…orgg») будет выглядеть украденным:\n{}",
        bad.join("\n")
    );
}

#[test]
fn test_rendered_chrome_has_no_disputed_glyphs() {
    // `make_app` выключает таб-бар (тесты layout'а считают высоты без него), а
    // именно в таббаре иконка стоит левее всех текстов — включаем обратно.
    let mut app = make_app();
    app.ui.tab_bar.enabled = true;
    let mut hits = hits_on_screen(&app, 120, 30);

    let grouped = app_with_grouped_roster();
    hits.extend(hits_on_screen(&grouped, 120, 30));

    assert!(
        hits.is_empty(),
        "интерфейс печатает глиф, на который эмулятор тратит другую ширину — \
         вся строка правее него уедет на ячейку, а колонка на правом крае \
         останется с символом прошлого кадра:\n{}",
        hits.join("\n")
    );
}

#[test]
fn test_system_status_lines_have_no_disputed_glyphs() {
    let mut app = make_app();
    app.roster.insert(
        "bob@example.org".to_string(),
        RosterEntry {
            jid: "bob@example.org".into(),
            display: "● bob".into(),
            presence: RosterPresence::Online,
            groups: vec![],
            roster_name: None,
        },
    );
    app.handle_xmpp_event(XmppEvent::RosterItemRemoved {
        jid: "bob@example.org".into(),
    });

    let lines: Vec<&String> = app.buffers.buffers.iter().flat_map(|b| &b.messages).collect();
    assert!(
        lines.iter().any(|m| m.contains("removed from the roster")),
        "тест обязан проверить сгенерированную строку, а не пустоту вместо неё"
    );

    let mut bad = Vec::new();
    for msg in &lines {
        for why in contested_in(msg) {
            bad.push(format!("{msg}: {why}"));
        }
    }
    assert!(
        bad.is_empty(),
        "системная строка содержит спорный глиф — хвост строки статуса \
         уедет за правый край:\n{}",
        bad.join("\n")
    );
}
