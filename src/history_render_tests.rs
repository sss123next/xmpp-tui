//! Рендер истории: перенос длинных строк и сообщение выше экрана.
//!
//! Оба дефекта живут на границе «строка буфера ≠ строка экрана»: окно чата
//! считается строками буфера (`Buffer::visible_window`), а рисует его
//! `Paragraph` уже перенесёнными строками. Пока переполнение оценивалось
//! делением числа символов на ширину, оценка оказывалась МЕНЬШЕ фактической
//! (перенос ищет границу слов, а не режет по символам), overflow не
//! срабатывал, и `Paragraph` молча резал низ окна — то есть последние буквы
//! последнего слова самого свежего сообщения.

use crate::app::scroll::{scroll_chat, scroll_chat_top};
use crate::test_harness::*;
use ratatui::widgets::{Paragraph, Wrap};

/// Буквы тела сообщения. Ни одна не встречается в подписях интерфейса
/// («Roster», «Chat», «Input», «Disconnected», «test@example.org»,
/// «bob@test»), так что символы сообщения в кадре считаются напрямую.
const BODY_CHARS: &str = "qzjkv";

/// Единственное в теле окончание: по нему видно, что последняя строка
/// переноса дорисована целиком.
const TAIL: &str = "zqkvjqzvkq";

/// Начало сообщения — чтобы видеть, не срезана ли его голова.
const HEAD_MARK: &str = "kqjvz";

/// Конец сообщения — тот самый «последний символ последнего слова».
const TAIL_MARK: &str = "zqkvj";

const PREFIX: &str = "[2026-01-01 00:00:00] <bob@test> ";

fn word(w: usize, len: usize) -> String {
    (0..len)
        .map(|i| BODY_CHARS.as_bytes()[(w * 3 + i * 2 + w / 5) % 5] as char)
        .collect()
}

fn words(count: usize, len: usize) -> String {
    (0..count).map(|w| word(w, len)).collect::<Vec<_>>().join(" ")
}

/// Сообщение из `count` слов длины `len`; `HEAD_MARK{n}`/`TAIL_MARK{n}`
/// помечают его первую и последнюю строку переноса.
fn marked(n: usize, count: usize, len: usize) -> String {
    format!("{PREFIX}{HEAD_MARK}{n} {} {TAIL_MARK}{n}", words(count, len))
}

fn render(app: &App, w: u16, h: u16) -> Vec<String> {
    let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
    terminal.draw(|f| ui(f, app)).unwrap();
    frame_rows(&terminal)
}

fn chat_app(lines: &[String]) -> App {
    let mut app = make_app();
    let idx = app.buffers.get_or_create_chat("bob@test");
    for l in lines {
        app.buffers.buffers[idx].push(l.clone());
    }
    app.activate_buffer(idx);
    app
}

fn layout(app: &App, w: u16, h: u16) -> Screen {
    screen_layout(
        Rect::new(0, 0, w, h),
        app.tab_visible(),
        app.roster_width(),
        app.input_height(h),
    )
}

/// Только внутренность чата: рамка, ростер и поле ввода в проверках не
/// участвуют. Тестовые сообщения — ASCII, так что столбец равен индексу
/// символа.
fn pane(rows: &[String], s: &Screen) -> Vec<String> {
    let y = s.chat_inner.y as usize;
    let h = s.chat_inner.height as usize;
    rows[y..y + h]
        .iter()
        .map(|r| {
            r.chars()
                .skip(s.chat_inner.x as usize)
                .take(s.chat_inner.width as usize)
                .collect()
        })
        .collect()
}

/// (фактические строки экрана, оценка прежнего кода) для окна из `lines`.
///
/// Факт считается тем же переносом, которым рисует `Paragraph` (`line_count`
/// у параграфа с выставленным `wrap`); оценка — прежняя арифметика
/// `ceil(символы / ширина)`, из-за которой overflow и не срабатывал.
fn window_rows(app: &App, lines: &[String], pane_width: u16) -> (usize, usize) {
    let mut actual = 0usize;
    let mut estimate = 0usize;
    let width = pane_width as usize;
    for l in lines {
        for line in make_message_line(l, Color::White, &app.theme) {
            let w: usize = line.spans.iter().map(|s| s.width()).sum();
            estimate += if w == 0 { 1 } else { w.div_ceil(width) };
            actual += Paragraph::new(vec![line])
                .wrap(Wrap { trim: true })
                .line_count(pane_width)
                .max(1);
        }
    }
    (actual, estimate)
}

fn full_pane(view: &[String]) -> bool {
    view.iter().all(|r| !r.trim().is_empty())
}

/// Прежняя оценка влезала в экран, а перенесённое содержимое — нет, и
/// `Paragraph` обрезал низ окна: у самого свежего сообщения пропадали
/// последние строки, вплоть до последней буквы последнего слова.
#[test]
fn t_overflow_clips_the_oldest_rows_not_the_newest_tail() {
    let lines: Vec<String> = (0..4).map(|n| marked(n, 5, 30)).collect();
    let app = chat_app(&lines);
    let s = layout(&app, 80, 24);
    let height = s.chat_inner.height as usize;
    let (actual, estimate) = window_rows(&app, &lines, chat_text_width(s.chat_inner.width));
    assert!(
        estimate <= height && actual > height,
        "премисса: оценка {estimate} влезала в экран ({height}), а по факту {actual} строк — \
         только такой случай и резался снизу\n{}\n(pane {}x{height})",
        lines.join("\n"),
        s.chat_inner.width,
    );

    let view = pane(&render(&app, 80, 24), &s);
    assert!(full_pane(&view), "окно заполнено целиком:\n{}", view.join("\n"));
    assert!(
        view.iter().any(|r| r.contains(&format!("{HEAD_MARK}3"))),
        "голова самого свежего сообщения видна:\n{}",
        view.join("\n")
    );
    assert!(
        view.iter().any(|r| r.contains(&format!("{TAIL_MARK}3"))),
        "хвост самого свежего сообщения отрезан:\n{}",
        view.join("\n")
    );
}

/// На живом хвосте (`scroll == 0`) должно быть видно самое СВЕЖЕЕ, то есть
/// конец сообщения: прижимать длинное сообщение к верху окна можно только в
/// отмотке назад.
#[test]
fn t_tall_last_message_shows_its_tail_at_the_live_bottom() {
    let lines = vec![
        format!("{PREFIX}older"),
        format!("{PREFIX}{} {TAIL}", words(100, 10)),
    ];
    let app = chat_app(&lines);
    let s = layout(&app, 80, 14);
    let view = pane(&render(&app, 80, 14), &s);
    assert!(full_pane(&view), "окно заполнено:\n{}", view.join("\n"));
    assert!(
        view.iter().any(|r| r.contains(TAIL)),
        "на live-хвосте показан конец самого свежего сообщения:\n{}",
        view.join("\n")
    );
}

/// Сообщение, которое выше экрана, не должно ни выталкивать соседей, ни
/// оставлять пустых строк, ни превращать прокрутку в бессмысленное движение.
#[test]
fn t_message_taller_than_the_screen_walks_instead_of_stalling() {
    let lines = vec![
        format!("{PREFIX}older-one"),
        format!("{PREFIX}older-two"),
        format!("{PREFIX}{} {TAIL}", words(100, 10)),
        format!("{PREFIX}newest"),
    ];
    let app = chat_app(&lines);
    let s = layout(&app, 80, 14);
    let rows = render(&app, 80, 14);
    let view = pane(&rows, &s);
    assert!(
        full_pane(&view),
        "окно заполнено целиком, пустых строк снизу нет:\n{}",
        rows.join("\n")
    );
    assert!(
        view.iter().any(|r| r.contains(TAIL)),
        "хвост длинного сообщения виден:\n{}",
        rows.join("\n")
    );
    assert!(
        view.iter().any(|r| r.contains("newest")),
        "соседнее сообщение не вытеснено:\n{}",
        rows.join("\n")
    );

    let mut scrolled = chat_app(&lines);
    let idx = scrolled.buffers.active;
    scrolled.buffers.buffers[idx].set_scroll(1);
    let rows1 = render(&scrolled, 80, 14);
    assert_ne!(
        rows, rows1,
        "прокрутка на строку не сдвигает содержимое:\n{}",
        rows.join("\n")
    );
    let view1 = pane(&rows1, &s);
    assert!(full_pane(&view1), "и на прокрутке окно заполнено:\n{}", rows1.join("\n"));

    // Голова сообщения, которое выше экрана, достижима: шаг прокрутки — строка
    // терминала, поэтому до неё можно дошагать (и дойти с `Home`), а не
    // перескакивать сообщение целиком, как когда смещение мерилось строками.
    scroll_chat_top(&mut scrolled, &s);
    let rows_top = render(&scrolled, 80, 14);
    let view_top = pane(&rows_top, &s);
    assert!(
        view_top[0].contains("<bob@test>"),
        "голова сообщения выше экрана недостижима прокруткой:\n{}",
        rows_top.join("\n")
    );
    assert!(full_pane(&view_top), "наверху истории окно пусто:\n{}", rows_top.join("\n"));
}

// ---------------------------------------------------------------------------
// Инвариант панели: перенос не выходит за правую рамку
// ---------------------------------------------------------------------------
//
// `WordWrapper` ratatui решает «пора переносить» по ширине слова, набранного
// ДО текущего символа, а `render_line` пишет собранную строку в буфер, не
// глядя на правый край текстовой области. Если последним словом строки встал
// широкий графем (эмодзи, CJK — две ячейки), строка оказывается на ячейку
// шире панели, и её последний символ рисуется поверх правой рамки, то есть
// за пределами чата: символ съеден вместе с рамкой.

/// Широкие вершины: `😀`/`🔑`/`你好` по две ячейки, `⚠️` — две code point в
/// одной ячейке.
const WIDE: &str = "😀🔑⚠️你好";

fn compact(text: &str) -> String {
    // Сервисный хвост клетки — разрушитель связи из `stream_barrier`: нем,
    // колонку не стоит, в кадре его быть не должно ни при каком терминале.
    text.chars().filter(|c| !c.is_whitespace() && *c != '\u{200c}').collect()
}

/// Текст панели, собранный по **ячейкам**. Срез строки кадра по символам тут
/// не годится: `⚠️` — два символа в одной ячейке, `你` — один символ на две
/// ячейки, из-за чего столбцы разъезжаются и проверка врёт.
fn pane_cells(app: &App, w: u16, h: u16, s: &Screen) -> Vec<String> {
    let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
    terminal.draw(|f| ui(f, app)).unwrap();
    let buf = terminal.backend().buffer();
    (s.chat_inner.y..s.chat_inner.bottom())
        .map(|y| {
            (s.chat_inner.x..s.chat_inner.right())
                .map(|x| buf[(x, y)].symbol())
                .collect()
        })
        .collect()
}

/// Правая рамка панели — столбец, на который вылезает переполненная строка.
/// Символ рамки сравнивается с пустым чатом, чтобы тест не зависел от темы.
fn border_cells(app: &App, w: u16, h: u16, s: &Screen) -> Vec<String> {
    let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
    terminal.draw(|f| ui(f, app)).unwrap();
    let buf = terminal.backend().buffer();
    let x = s.chat_inner.x + s.chat_inner.width;
    (s.chat_inner.y..s.chat_inner.bottom())
        .map(|y| buf[(x, y)].symbol().to_string())
        .collect()
}

/// Каждое сообщение с широкими символами в каждом возможном столбце переноса
/// обязано остаться внутри панели целиком: и рамка, и последние символы.
#[test]
fn t_wide_graphemes_do_not_eat_the_last_characters() {
    let plain = make_app();
    let s = layout(&plain, 80, 24);
    let border_empty = border_cells(&plain, 80, 24, &s);
    let mut broken = Vec::new();

    for pad in 0..s.chat_inner.width as usize {
        // Тело: `pad` символов, широкие вершины, окончание. Сдвиг по `pad`
        // ставит широкую вершину на каждый возможный столбец переноса.
        let body = format!("{PREFIX}{} {WIDE} {TAIL}", "q".repeat(pad));
        let app = chat_app(std::slice::from_ref(&body));
        let view = pane_cells(&app, 80, 24, &s);
        let got = compact(&view.concat());
        let want = compact(&body);
        if !got.contains(&want) || border_cells(&app, 80, 24, &s) != border_empty {
            broken.push(format!(
                "pad={pad}\n--- панель ---\n{}\n--- рамка --- {:?}",
                view.join("\n"),
                border_cells(&app, 80, 24, &s)
            ));
        }
    }
    assert!(
        broken.is_empty(),
        "широкие символы съели последние символы сообщения на {} из {} positions:\n{}",
        broken.len(),
        s.chat_inner.width,
        broken.join("\n")
    );
}

/// Строки экрана, на которые `Paragraph` разбивает сообщение: тот же перенос
/// и та же ширина, что у рендера, но отрисованные отдельно — независимый
/// источник истины для проверки «из панели ничего не пропало».
fn truth_rows(msg: &str, app: &App, width: u16) -> Vec<String> {
    let mut rows = Vec::new();
    for line in make_message_line(msg, Color::White, &app.theme) {
        let mut terminal = Terminal::new(TestBackend::new(width, 200)).unwrap();
        terminal
            .draw(|f| {
                f.render_widget(
                    Paragraph::new(vec![line]).wrap(Wrap { trim: true }),
                    Rect::new(0, 0, width, 200),
                )
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        let mut one = (0..200u16)
            .map(|y| compact(&(0..width).map(|x| buf[(x, y)].symbol()).collect::<String>()))
            .collect::<Vec<_>>();
        while one.last().is_some_and(|r| r.is_empty()) {
            one.pop();
        }
        rows.extend(one);
    }
    rows
}

/// На прокрутке окно сдвигается, состав строк переноса меняется — и из панели
/// не обязана теряться ни одна строка: чат показывает непрерывный кусок
/// перенесённого текста окна, а не его начало с дырами.
#[test]
fn t_wide_graphemes_survive_scrolling() {
    let plain = make_app();
    let s = layout(&plain, 80, 24);
    let border_empty = border_cells(&plain, 80, 24, &s);
    let text_width = chat_text_width(s.chat_inner.width);
    let height = s.chat_inner.height as usize;
    // Сообщений ровно столько, чтобы прокрутка была достижима (`scroll_chat`
    // непускает окно дальше «сообщений минус высота»), и каждое достаточно
    // длинное, чтобы перенестись на несколько строк экрана.
    let lines: Vec<String> = (0..24)
        .map(|n| {
            format!(
                "{PREFIX}{HEAD_MARK}{n} {WIDE} {} {WIDE} {TAIL}",
                words(3, 9)
            )
        })
        .collect();

    for scroll in 0..=lines.len() - height {
        let mut app = chat_app(&lines);
        app.buffers.active_mut().set_scroll(scroll);
        let (start, end) = app.buffers.active().visible_window(height);
        let truth: Vec<String> = (start..end)
            .flat_map(|i| truth_rows(&lines[i], &app, text_width))
            .collect();
        let view = pane_cells(&app, 80, 24, &s);
        assert!(
            full_pane(&view),
            "scroll={scroll}: снизу окна пустые строки:\n{}",
            view.join("\n")
        );
        let got: Vec<String> = view
            .iter()
            .map(|r| compact(r))
            .filter(|r| !r.is_empty())
            .collect();
        assert!(
            got.len() <= truth.len(),
            "scroll={scroll}: панель длиннее самого окна ({} строк против {})",
            got.len(),
            truth.len()
        );
        assert!(
            truth.windows(got.len()).any(|w| w == got),
            "scroll={scroll}: панель ({} строк) не непрерывный кусок окна ({} строк):\n{}",
            got.len(),
            truth.len(),
            view.join("\n")
        );
        assert_eq!(
            border_cells(&app, 80, 24, &s),
            border_empty,
            "scroll={scroll}: перенос нарисован поверх правой рамки:\n{}",
            view.join("\n")
        );
    }
}

/// Строки экрана, на которые сообщение разбивается *тем же* переносом, каким
/// его рисует чат (`wrap_lines`, потом `Paragraph` без `wrap`), но отрисованные
/// отдельно — вне окна, без прокрутки и без рамки.
fn wrapped_rows(msg: &str, app: &App, width: u16) -> Vec<String> {
    let mut rows = Vec::new();
    for line in make_message_line(msg, Color::White, &app.theme) {
        let wrapped = crate::wrap::wrap_lines(std::slice::from_ref(&line), width as usize);
        let mut terminal = Terminal::new(TestBackend::new(width, 200)).unwrap();
        terminal
            .draw(|f| {
                f.render_widget(
                    Paragraph::new(wrapped),
                    Rect::new(0, 0, width, 200),
                )
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        let mut one = (0..200u16)
            .map(|y| compact(&(0..width).map(|x| buf[(x, y)].symbol()).collect::<String>()))
            .collect::<Vec<_>>();
        while one.last().is_some_and(|r| r.is_empty()) {
            one.pop();
        }
        rows.extend(one);
    }
    rows
}

/// История, где сообщение **кончается** широкой вершиной.
///
/// Прежний корпус ставил `WIDE` в середину, а последним шёл ASCII-хвост, то
/// есть буквально «последний символ сообщения» не проверялся ни на одной
/// прокрутке: съеденная последняя идеограмма выглядела бы как целое сообщение,
/// потому что ASCII-окончание оставалось на месте.
fn wide_tailed_history(n: usize) -> Vec<String> {
    (0..n)
        .map(|i| match i % 3 {
            0 => format!("{PREFIX}{HEAD_MARK}{i} {} {WIDE}", words(1 + i % 4, 6 + i % 5)),
            1 => format!("{PREFIX}{HEAD_MARK}{i} {WIDE} {} 你好{i}", words(2 + i % 3, 9)),
            _ => format!("{PREFIX}{HEAD_MARK}{i} {}", words(3 + i % 2, 11 + i % 4)),
        })
        .collect()
}

/// Съедаемый последний символ — перепроверка на чистом рендере: несколько
/// ширин терминала, все достижимые прокрутки, сообщения с широким хвостом.
///
/// Три утверждения, каждое ловит свой способ потерять символ:
///
/// * правая рамка не тронута — строка не вылезла за панель;
/// * содержимое панели — **хвост** перенесённых строк окна (`ends_with`): ни
///   строки не потеряно из конца, дыр нет, обрезаётся самое старое начало;
/// * последняя строка последнего сообщения окна нарисована целиком — те самые
///   последние символы, за которыми пришла исходная жалоба.
#[test]
fn t_wide_tails_survive_every_width_and_scroll() {
    let lines = wide_tailed_history(32);
    let mut broken = Vec::new();
    let mut total = 0usize;

    for width in [44u16, 53, 64, 72, 80, 96] {
        let plain = make_app();
        let s = layout(&plain, width, 24);
        let border_empty = border_cells(&plain, width, 24, &s);
        let text_width = chat_text_width(s.chat_inner.width);
        let height = s.chat_inner.height as usize;
        if lines.len() <= height {
            broken.push(format!("width={width}: истории не за что прокручивать"));
            continue;
        }

        for scroll in 0..=lines.len() - height {
            total += 1;
            let mut app = chat_app(&lines);
            app.buffers.active_mut().set_scroll(scroll);
            let (start, end) = app.buffers.active().visible_window(height);
            let expected: Vec<String> = (start..end)
                .flat_map(|i| wrapped_rows(&lines[i], &app, text_width))
                .collect();
            let view = pane_cells(&app, width, 24, &s);
            let got: Vec<String> = view
                .iter()
                .map(|r| compact(r))
                .filter(|r| !r.is_empty())
                .collect();
            let ctx = format!(
                "width={width} scroll={scroll} окно={start}..{end}\n--- панель ---\n{}\n--- ожидалось (последние {} из {}) ---\n{}",
                view.join("\n"),
                expected.len().min(24),
                expected.len(),
                expected[expected.len().saturating_sub(24)..].join("\n")
            );

            if border_cells(&app, width, 24, &s) != border_empty {
                broken.push(format!("{ctx}\n>>> перенос нарисован поверх правой рамки"));
                continue;
            }
            if !expected.ends_with(got.as_slice()) {
                let tail = |rows: &[String]| format!("{:?}", &rows[rows.len().saturating_sub(3)..]);
                broken.push(format!(
                    "{ctx}\n>>> панель ({} строк) не хвост окна ({} строк): снизу потеряны \
                     строки. Конец панели {}, конец окна {}",
                    got.len(),
                    expected.len(),
                    tail(&got),
                    tail(&expected)
                ));
                continue;
            }
            let last_row = expected.last().cloned().unwrap_or_default();
            if got.last().map(String::as_str) != Some(last_row.as_str()) {
                broken.push(format!(
                    "{ctx}\n>>> последняя строка последнего сообщения не дорисована: ждали {last_row:?}"
                ));
            }
            if scroll == 0 {
                // Вне зависимости от `visible_window`: самое свежее сообщение
                // буфера обязано быть на экране целиком. Остальные проверки
                // строятся от того же окна, что и рисует код, — если бы окно
                // перестало пускать последнее сообщение, они бы этого не
                // заметили, а человек увидел бы ровно «нет последних строк».
                let newest = compact(lines.last().unwrap());
                let shown = compact(&got.concat());
                if !shown.contains(&newest) {
                    broken.push(format!("{ctx}\n>>> самое свежее сообщение не дорисовано: {newest}"));
                }
            }
        }
    }

    assert!(
        broken.is_empty(),
        "широкий хвост сообщения съеден на {} случаях из {}:\n{}",
        broken.len(),
        total,
        broken[..broken.len().min(3)].join("\n")
    );
}

#[test]
fn t_click_follows_wrapped_rows() {
    let lines = vec![
        format!("{PREFIX}{} {TAIL}", words(20, 10)),
        format!("{PREFIX}after"),
    ];
    let app = chat_app(&lines);
    let s = layout(&app, 80, 24);
    let rows = render(&app, 80, 24);
    for (i, r) in pane(&rows, &s).iter().enumerate() {
        let hit = message_at_point(&app, &s, s.chat_inner.x, s.chat_inner.y + i as u16);
        let expected = if r.chars().any(|c| BODY_CHARS.contains(c)) {
            Some(0)
        } else if r.contains("after") {
            Some(1)
        } else {
            None
        };
        assert_eq!(hit, expected, "строка {i} окна: {r:?}");
    }
}

// ---------------------------------------------------------------------------
// Прокрутка: шаг — одна строка экрана, верх истории — полный экран
// ---------------------------------------------------------------------------
//
// `Buffer::scroll` измеряется строками буфера, а панель показывает строки
// переноса. Пока смещение считалось сообщениями, шаг колеса листал чат на
// 2–4 строки экрана (целиком сообщение), а `scroll_to_top` оставлял под самым
// старым сообщением пустые строки: окно бралось по числу *строк буфера*, и на
// верху в него не успевало попасть ни одного следующего сообщения.

/// Содержимое панели строками без пробелов — так, как его видит терминал.
fn pane_rows(app: &App, w: u16, h: u16, s: &Screen) -> Vec<String> {
    pane_cells(app, w, h, s)
        .iter()
        .map(|r| compact(r))
        .collect()
}

/// История сообщениями заведомо разной высоты (от двух до четырёх строк
/// экрана) и глубже экрана.
fn ragged_history(n: usize) -> Vec<String> {
    (0..n).map(|i| marked(i, 1 + i % 5, 20)).collect()
}

/// Один шаг прокрутки обязан двигать панель ровно на одну строку экрана — и
/// так до самого верха истории, где панель заполнена целиком.
#[test]
fn t_scroll_step_moves_exactly_one_screen_row() {
    let lines = ragged_history(12);
    let mut app = chat_app(&lines);
    let s = layout(&app, 80, 24);
    let height = s.chat_inner.height as usize;
    // Независимый источник истины: все строки экрана всего чата по порядку.
    let truth: Vec<String> = lines
        .iter()
        .flat_map(|m| truth_rows(m, &app, chat_text_width(s.chat_inner.width)))
        .collect();
    assert!(
        truth.len() > height + 4,
        "премисса: чат глубже экрана ({} строк против {} в панели)",
        truth.len(),
        height
    );

    let mut broken = Vec::new();
    let mut last = Vec::new();
    let mut walk: Vec<Vec<String>> = Vec::new();
    for step in 0..=truth.len() {
        let view = pane_rows(&app, 80, 24, &s);
        let bottom = truth.len() - step;
        if bottom < height {
            break;
        }
        let want = &truth[bottom - height..bottom];
        if want != view {
            broken.push(format!(
                "шаг {step}: панель — не строки {}..{} чата\n--- панель ---\n{}\n--- должно быть ---\n{}",
                bottom - height,
                bottom,
                view.join("\n"),
                want.join("\n")
            ));
        }
        walk.push(view.clone());
        scroll_chat(&mut app, &s, 1);
        let after = pane_rows(&app, 80, 24, &s);
        if after == view {
            // Ход дальше только в пустоту: это мнимый верх — панель обязана
            // показывать первые `height` строк чата, а не упираться в середину.
            let top = &truth[..height];
            if top != after {
                broken.push(format!(
                    "шаг {step}: прокрутка уперлась, не дойдя до начала чата (показаны не первые {height} строк)\n--- панель ---\n{}\n--- должно быть ---\n{}",
                    after.join("\n"),
                    top.join("\n")
                ));
            }
            last = after;
            break;
        }
    }
    assert!(
        !last.is_empty(),
        "прокрутка не дошла до верха истории за {} шагов",
        truth.len()
    );
    // Обратный ход обязан раскрутить чат по тем же строкам: `cut` и окно
    // сдвигаются симметрично, иначе история «сползает» на каждом цикле.
    // Последний кадр прохода вверх — он же упор в начало (шаг назад ничего не
    // изменил), поэтому раскрутка начинается с предыдущего.
    let back = walk.len().saturating_sub(1);
    for (step, want) in walk[..back].iter().enumerate().rev() {
        scroll_chat(&mut app, &s, -1);
        let view = pane_rows(&app, 80, 24, &s);
        if &view != want {
            broken.push(format!(
                "обратный шаг {step}: панель не совпала с прямой прокруткой\n--- панель ---\n{}\n--- должно быть ---\n{}",
                view.join("\n"),
                want.join("\n")
            ));
            break;
        }
    }
    assert!(
        broken.is_empty(),
        "прокрутка листает чат не по строке экрана ({}):\n{}",
        broken.len(),
        broken[..broken.len().min(3)].join("\n")
    );
}

/// Наверху истории панель обязана быть полной: под самым старым сообщением
/// есть что показать, а не пустые строки до самого поля ввода.
#[test]
fn t_the_top_of_history_fills_the_pane() {
    let lines = ragged_history(12);
    let mut app = chat_app(&lines);
    let s = layout(&app, 80, 24);
    // Не `Buffer::scroll_to_top` — тот отмеряет строки буфера и оставляет под
    // старым сообщением пустоту; панели нужны строки экрана.
    scroll_chat_top(&mut app, &s);
    let view = pane_rows(&app, 80, 24, &s);
    assert!(
        full_pane(&view),
        "под самым старым сообщением пустые строки:\n{}",
        view.join("\n")
    );
    assert!(
        view[0].contains(&format!("{HEAD_MARK}0")),
        "самое старое сообщение не прижато к верху панели:\n{}",
        view.join("\n")
    );
}

// ── Поисковый буфер ───────────────────────────────────────────────────────

/// Совпадение выдачи с переносом: `M{i:02}` — начало его первой строки,
/// `T{i:02}` — последнее слово последней. Тело заведомо шире панели, поэтому
/// одно совпадение — две строки экрана при одной строке буфера.
fn search_body(i: usize) -> String {
    format!("M{i:02} {} T{i:02}", words(3, 14))
}

/// Буфер `/search` в том виде, в каком его собирает `XmppEvent::SearchResult`:
/// заголовок, группа по JID и совпадения с пустой строкой после каждого.
fn search_app(bodies: &[String]) -> App {
    let mut app = make_app();
    app.ui.tab_bar.enabled = false;
    let items: Vec<crate::history::SearchResultItem> = bodies
        .iter()
        .enumerate()
        .map(|(i, b)| make_test_search_item("bob@test", b, 1000 + i as i64))
        .collect();
    app.handle_xmpp_event(XmppEvent::SearchResult {
        query: Some("qzjkv".into()),
        items,
        lines: vec![],
    });
    // `/search` активирует буфер сам (`search_buffer_for` только создаёт его) —
    // здесь тот же порядок, что видит пользователь.
    let idx = app
        .buffers
        .buffers
        .iter()
        .position(|b| b.kind == BufferKind::Search)
        .expect("буфер поиска создан");
    app.activate_buffer(idx);
    app
}

/// Ветка рендера поиска брала окно `visible_window` — `height` строк буфера —
/// и не пересчитывала его по переносу: при двух строках экрана на совпадение
/// параграф получал вдвое больше строк, чем панель, и нижняя половина выдачи
/// не рисовалась вовсе. Самые свежие совпадения — те, ради которых поиск и
/// запускают — пропадали молча.
#[test]
fn t_search_results_are_windowed_by_wrapped_rows() {
    let bodies: Vec<String> = (0..14).map(search_body).collect();
    let app = search_app(&bodies);
    let s = layout(&app, 80, 24);
    let height = s.chat_inner.height as usize;
    let view = pane_cells(&app, 80, 24, &s);
    assert!(
        view.iter().any(|r| r.contains("M13")),
        "самого свежего совпадения нет в панели ({} строк):\n{}",
        height,
        view.join("\n")
    );
    assert!(
        view.iter().any(|r| r.contains("T13")),
        "хвост самого свежего совпадения отрезан:\n{}",
        view.join("\n")
    );
}

/// Мышь считает окно по строкам экрана (`chat_viewport`), а панель поиска
/// рисовала строки буфера: клик по строке одного совпадения возвращал другое,
/// и Enter открывал не тот разговор.
#[test]
fn t_click_in_search_results_hits_the_visible_result() {
    let bodies: Vec<String> = (0..14).map(search_body).collect();
    let app = search_app(&bodies);
    let s = layout(&app, 80, 24);
    let view = pane_cells(&app, 80, 24, &s);
    let row = view
        .iter()
        .position(|r| r.contains("M13"))
        .unwrap_or_else(|| panic!("свежее совпадение не показано:\n{}", view.join("\n")));
    let want = app
        .buffers
        .active()
        .messages
        .iter()
        .position(|m| m.contains("M13"))
        .expect("совпадение есть в буфере");
    let hit = message_at_point(&app, &s, s.chat_inner.x + 6, s.chat_inner.y + row as u16);
    assert_eq!(
        hit,
        Some(want),
        "клик по {}-й строке панели, где показано M13 (строка буфера {want})",
        row
    );
}

/// Enter в поисковом буфере обязан открывать тот результат, который показан.
/// Прежний `search_item_at_scroll` вырезал тело из строки по разделителю
/// `": "`, которого в отформатированной строке нет: время пишется `[ЧЧ:ММ]`
/// либо RFC 3339, где двоеточие всегда склеено с цифрами. Совпадение не
/// находилось никогда, Enter молча проваливался в отправку пустого ввода, и
/// даже прыжок «в середину окна» ничего не искал — окно он считал числом
/// строк буфера ниже позиции скролла.
#[test]
fn t_enter_opens_the_result_shown_on_screen() {
    let bodies: Vec<String> = (0..14).map(search_body).collect();
    let app = search_app(&bodies);
    let s = layout(&app, 80, 24);
    let middle = s.chat_inner.y + s.chat_inner.height / 2;
    let line = message_at_point(&app, &s, s.chat_inner.x + 1, middle)
        .expect("в середине панели есть строка выдачи");
    let shown = &app.buffers.active().messages[line];
    let hits: Vec<(String, i64)> = app.search_result_items[&app.buffers.active]
        .iter()
        .filter(|item| shown.contains(&item.body))
        .map(|item| (item.jid_remote.clone(), item.timestamp))
        .collect();
    assert_eq!(
        hits.len(),
        1,
        "на строке {line} ({shown}) должно быть ровно одно совпадение:\n{shown}"
    );
    assert_eq!(
        app.search_item_at_line(line),
        hits.first().cloned(),
        "Enter должен открывать результат, показанный на строке {line}"
    );
}

/// Буфер на пределе + крупный архив: прокрутка вверх не имеет права
/// останавливаться, а верх экрана — перебирать прибывающие страницы. Пока
/// оверфлоу резал голову, страница архива вставлялась в ту же голову и тут
/// же уезжала обратно: `len` замирал, вместе с ним замирал `end = len -
/// scroll`, окно стояло на месте, а наверху мигал то один, то другой кусок
/// истории.
#[test]
fn t_reading_up_past_the_buffer_limit_never_stalls() {
    // Метка сообщения в строке ленты: `msg0007` у живых, `p001m042` у
    // пришедших из архива. По ней и считаем, что именно видно вверху экрана.
    let marker = |line: &str| -> Option<String> {
        line.split_whitespace().find(|t| {
            let b = t.as_bytes();
            b.starts_with(b"msg") || (b.first() == Some(&b'p') && b.get(1).is_some_and(|c| c.is_ascii_digit()))
        }).map(str::to_string)
    };
    // Порядок строк ленты: чем больше число, тем свежее. Живые сообщения
    // новее любых страниц архива; чем больше номер страницы, тем она старее,
    // а внутри страницы строки идут по возрастанию `k` (`prepend_stamped`
    // разворачивает пачку задом наперёд).
    let mut rank: std::collections::HashMap<String, i64> = std::collections::HashMap::new();
    for i in 0..200i64 {
        rank.insert(format!("msg{i:04}"), 1_000 + i);
    }

    let mut app = make_app();
    let idx = app.buffers.get_or_create_chat("bob@test");
    // Сообщения переносятся на несколько строк экрана — как живой MUC-треп:
    // именно так проверяется шаг на строку терминала, а не на сообщение.
    for i in 0..200 {
        app.buffers.buffers[idx].push(format!(
            "{PREFIX}msg{i:04} {}",
            (0..30)
                .map(|w| format!("слово{w}{}", (i + w) % 10))
                .collect::<Vec<_>>()
                .join(" ")
        ));
    }
    app.activate_buffer(idx);
    app.buffers.buffers[idx].set_max_lines(200);
    let s = layout(&app, 80, 16);
    let h = s.chat_inner.height as usize;
    // Читатель уже у верхнего края ленты — то самое состояние, в котором
    // `try_auto_load_more` обязан вызвать подгрузку.
    scroll_chat_top(&mut app, &s);

    let mut page = 0usize;
    let mut prev_rank: Option<i64> = None;
    let (mut first_rank, mut last_rank) = (0i64, 0i64);
    let window = |app: &App| -> Vec<String> {
        let buf = app.buffers.active();
        let (st, en) = buf.visible_window(h);
        buf.messages[st..en].to_vec()
    };
    for step in 0..120 {
        let (scroll, len, anchor) = {
            let buf = app.buffers.active();
            let end = buf.messages.len() - buf.scroll;
            (
                buf.scroll,
                buf.messages.len(),
                buf.messages[..end].last().cloned().unwrap_or_default(),
            )
        };
        // Так же решает `try_auto_load_more`: страница приходит, когда окно
        // дошло до верхнего края.
        let loaded = if scroll + 3 >= len.saturating_sub(h) {
            page += 1;
            for k in (0..50).rev() {
                let body = format!("p{page:03}m{k:03}");
                let stamp = k as i64 - page as i64 * 50;
                rank.insert(body.clone(), stamp);
                app.buffers.buffers[idx]
                    .prepend_stamped(format!("{PREFIX}{body} zz zzzz zzzzz zzzzzz zzzzzzz zzzz"), Some(stamp));
            }
            app.buffers.buffers[idx].trim_far_edge_to_max();
            true
        } else {
            false
        };
        {
            let buf = app.buffers.active();
            // Назад ленте разрешено расти до `reader_cap` — иначе подгрузка
            // резала бы либо читаемое, либо свежий хвост.
            let cap = buf.reader_cap();
            assert!(
                buf.messages.len() <= cap,
                "шаг {step}: буфер раздут сверх потолка {cap}"
            );
            assert_eq!(
                buf.stamps.len(),
                buf.messages.len(),
                "шаг {step}: метки разъехались со строками"
            );
            if loaded {
                // Строка, на которой держалось чтение, обязана пережить
                // подгрузку и остаться в окне: срез с нового края её
                // проглатывает, и читатель слетает на чужое место.
                assert!(
                    window(&app).contains(&anchor),
                    "шаг {step}: подгрузка выбросила из окна строку, на которой читал: {anchor}"
                );
            }
        }
        scroll_chat(&mut app, &s, h as isize);

        // Верх экрана — первое сообщение, чья метка попалась в панели.
        let screen_rows = pane(&render(&app, 80, 16), &s);
        let top_rank = screen_rows
            .iter()
            .find_map(|r| marker(r))
            .and_then(|m| rank.get(&m).copied())
            .expect("в панели обязательно есть помеченное сообщение");
        if let Some(prev) = prev_rank {
            assert!(
                top_rank <= prev,
                "шаг {step}: экран отъехал вниз от того, что читатель уже прочитал ({prev} -> {top_rank})"
            );
        }
        if step == 0 {
            first_rank = top_rank;
        }
        last_rank = top_rank;
        prev_rank = Some(top_rank);
    }

    assert!(page >= 3, "страницы действительно подгружались: {page}");
    assert!(
        first_rank - last_rank >= 30,
        "читатель продвинулся в прошлое только на {} строк",
        first_rank - last_rank
    );
    // Дальний от читателя край (самые новые строки) уехал из буфера — в
    // противоположном конце ленты теперь самая старая строка архива.
    let oldest = format!("p{page:03}m000");
    assert!(
        app.buffers.buffers[idx]
            .messages
            .first()
            .is_some_and(|l| l.contains(&oldest)),
        "история ушла в прошлое дальше лимита: {:?}",
        app.buffers.buffers[idx].messages.first()
    );
}

/// Одна реплика длиной в несколько капив не имеет права останавливать
/// рисование. Замер 2026-12-25 (Ш18): перенос 131 КиБ занимает ~0,25 с, 400 КиБ
/// — ~0,8 с, то есть рост линейный и потолок по высоте экрана держится. Вечный
/// цикл, который вешает клиента на выкладке из локальной истории, живёт НЕ
/// здесь — этот тест остаётся как граница: если переносчик когда-нибудь
/// начнёт петлять на длинном слове, тест не завершится никогда.
#[test]
fn test_гигантское_тело_переносится_без_остановки_рисования() {
    let app = make_app();
    for body in [
        "ы".repeat(200),
        "A".repeat(crate::scrub::MAX_INBOUND_BODY),
        "ы".repeat(65_515),
        "ы".repeat(200_000),
    ] {
        let rows = wrapped_rows(&body, &app, 100);
        assert!(
            rows.len() <= 200,
            "тело в {} байт разлилось на {} строк сверх холста 200",
            body.len(),
            rows.len()
        );
        assert!(
            rows.iter().any(|r| !r.is_empty()),
            "тело в {} байт не нарисовалось вовсе",
            body.len()
        );
    }
}
