//! Перенос строк чата.
//!
//! Собственный, а не `Paragraph::wrap`, по трём причинам:
//!
//! * `WordWrapper` ratatui решает «пора переносить» по ширине слова, набранного
//!   ДО текущего графема, а последний `flush` строки делает без проверки
//!   ширины — строка может выйти на ячейку шире области, и `render_line`
//!   напечатает её поверх правой рамки (символы за краем съедены).
//! * Число строк экрана, на которые разбивается сообщение, нужно *до* рендера:
//!   им считается прокрутка. Держать две копии одного алгоритма (здесь и в
//!   `Paragraph`) — значит гарантированно разойтись, а расхождение = отрезанные
//!   строки истории.
//! * `WordWrapper` приватен (`mod reflow;` не реэкспортируется), переиспользовать
//!   его нельзя — только повторить алгоритм.
//!
//! Повторены состояния `WordWrapper`: набираемое слово (`word`), пробелы между
//! словом и набором строки (`gap`) и сама строка (`row`); пробелы на границе
//! переноса и ведущие выбрасываются, как при `Wrap { trim: true }`. Отличие —
//! инвариант `row + gap + word <= width`, который держится на каждом шаге, то
//! есть выходящая строка шире области быть не может.

use ratatui::buffer::CellWidth;
use ratatui::style::Style;
use ratatui::text::{Line, Span, StyledGrapheme};

/// Собираемая строка: куски текста с их стилями и ширина в ячейках.
#[derive(Default)]
struct Row {
    spans: Vec<Span<'static>>,
    width: usize,
}

impl Row {
    fn push_grapheme(&mut self, symbol: &str, style: Style, width: usize) {
        match self.spans.last_mut() {
            Some(last) if last.style == style => last.content.to_mut().push_str(symbol),
            _ => self.spans.push(Span::styled(symbol.to_string(), style)),
        }
        self.width += width;
    }

    fn append(&mut self, other: Row) {
        self.spans.extend(other.spans);
        self.width += other.width;
    }

    fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }

    fn take(&mut self) -> Row {
        let width = self.width;
        self.width = 0;
        Row {
            spans: std::mem::take(&mut self.spans),
            width,
        }
    }
}

impl From<Row> for Line<'static> {
    fn from(row: Row) -> Self {
        Line::from(row.spans)
    }
}

/// Состояние переноса одной входной строки.
#[derive(Default)]
struct Wrapper {
    /// Уже набранное, что останется на текущей строке.
    row: Row,
    /// Пробелы после последнего слова: встанут в строку, если туда влезет
    /// следующее слово, иначе свернутся на перенос.
    gap: Row,
    /// Набираемое слово.
    word: Row,
    /// Строка набита настолько, что следующее слово обязано начать новую.
    break_pending: bool,
    rows: Vec<Row>,
}

impl Wrapper {
    /// Сброс перед новой входной строкой.
    fn begin_line(&mut self) {
        self.row = Row::default();
        self.gap = Row::default();
        self.word = Row::default();
        self.break_pending = false;
        self.rows.clear();
    }

    /// Инвариант после каждого графема: `row.width + gap.width + word.width <= max`.
    fn grapheme(&mut self, g: &StyledGrapheme<'_>, max: usize) {
        let width = g.symbol.cell_width() as usize;
        if g.is_whitespace() {
            self.flush_word();
            if self.row.is_empty() {
                // Ведущие пробелы строки (и пробелы сразу после переноса)
                // выбрасываются, как при `Wrap { trim: true }`.
                self.break_pending = false;
                return;
            }
            if self.break_pending || self.row.width + self.gap.width + width > max {
                // Пробел не влезает: он и есть граница переноса, сам не нужен.
                self.break_pending = true;
                return;
            }
            self.gap.push_grapheme(g.symbol, g.style, width);
            return;
        }
        if width > max {
            // Графем шире самой панели не влезет ни в одну строку.
            return;
        }
        let overflow = self.row.width + self.gap.width + self.word.width + width > max;
        let word_full = !self.word.is_empty()
            && self.row.width + self.gap.width + self.word.width >= max;
        if overflow || word_full || self.break_pending {
            if self.row.is_empty() {
                // Строка и так пуста, а слово не влезает: режем слово по
                // ячейкам, иначе перенос не сдвинулся бы никогда. `gap` здесь
                // заведомо пуст — ведущие пробелы выброшены выше.
                let word = self.word.take();
                self.rows.push(word);
            } else {
                // Слово уходит на новую строку целиком: перенос по границе
                // слова, а не посередине. Пробел на границе сворачивается.
                self.gap = Row::default();
                let row = self.row.take();
                self.rows.push(row);
            }
            self.break_pending = false;
        }
        self.word.push_grapheme(g.symbol, g.style, width);
    }

    fn flush_word(&mut self) {
        if !self.word.is_empty() {
            let gap = self.gap.take();
            self.row.append(gap);
            let word = self.word.take();
            self.row.append(word);
        }
    }

    fn finish_row(&mut self) {
        self.flush_word();
        if !self.row.is_empty() {
            let row = self.row.take();
            self.rows.push(row);
        }
        self.gap = Row::default();
    }

    fn finish_line(&mut self) {
        self.finish_row();
        self.word = Row::default();
        self.break_pending = false;
        if self.rows.is_empty() {
            self.rows.push(Row::default());
        }
    }
}

/// Переносит строки в `width` ячеек так, что ни одна выходящая строка не шире
/// `width`. Пустая входная строка даёт ровно одну пустую, перенос ищется по
/// границам слов, слово длиннее строки режется по ячейкам.
pub fn wrap_lines(lines: &[Line<'_>], width: usize) -> Vec<Line<'static>> {
    let mut out = Vec::with_capacity(lines.len());
    let mut wrapper = Wrapper::default();
    for line in lines {
        wrapper.begin_line();
        for g in line.styled_graphemes(line.style) {
            wrapper.grapheme(&g, width);
        }
        wrapper.finish_line();
        let alignment = line.alignment;
        out.extend(wrapper.rows.drain(..).map(|row| {
            let line = Line::from(row);
            match alignment {
                Some(a) => line.alignment(a),
                None => line,
            }
        }));
    }
    out
}

/// Сколько строк экрана займут строки при переносе в `width` ячеек.
///
/// Считается тем же `wrap_lines`, что и рисует: два независимых подсчёта одного
/// переноса обязательно разошлись бы, а расхождение — это отрезанные строки.
pub fn wrapped_height(lines: &[Line<'_>], width: usize) -> usize {
    wrap_lines(lines, width).len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_harness::*;
    use ratatui::widgets::{Paragraph, Wrap};

    /// Строки, нарезанные нашим переносчиком, — так, как их увидит терминал:
    /// тот же `Paragraph` (уже без `wrap`) и та же ширина.
    ///
    /// Возвращает содержимое строк без пробелов: широкая вершина занимает две
    /// ячейки, а `render_line` чистит только первую, вторая остаётся пробелом
    /// буфера — по сырым ячейкам строки не сравнить.
    fn rows(lines: &[Line<'_>], width: u16) -> Vec<String> {
        render_rows(
            &Paragraph::new(wrap_lines(lines, width as usize)),
            width,
        )
    }

    fn render_rows<'a>(paragraph: &Paragraph<'a>, width: u16) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(width, 200)).unwrap();
        terminal
            .draw(|f| {
                f.render_widget(
                    paragraph,
                    Rect::new(0, 0, width, 200),
                )
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        let mut out = (0..200u16)
            .map(|y| {
                (0..width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .collect::<String>()
            })
            .collect::<Vec<_>>();
        while out.last().is_some_and(|r| r.is_empty()) {
            out.pop();
        }
        out
    }

    /// Ширина string-ов, вышедших из переносчика, в ячейках.
    fn widths(lines: &[Line<'_>], width: usize) -> Vec<usize> {
        wrap_lines(lines, width)
            .iter()
            .map(|l| l.spans.iter().map(|s| s.width()).sum())
            .collect()
    }

    fn text(body: &str) -> Vec<Line<'static>> {
        vec![Line::from(body.to_string())]
    }

    /// Инвариант переносчика: строка не шире области и ничего, кроме пробелов
    /// на границах переноса, не потеряно. Ровно этот инвариант нарушал последний
    /// `flush` у ratatui: эмодзи последним словом — и последние символы
    /// сообщения рисовались за правой рамкой.
    #[test]
    fn t_rows_never_exceed_the_width_and_lose_only_break_spaces() {
        let wide = "😀🔑⚠️你好";
        let squashed = |s: &str| -> String {
            s.chars().filter(|c| !c.is_whitespace()).collect()
        };
        let mut broken = Vec::new();
        for width in 2..=60usize {
            for pad in 0..width {
                let body = format!("{} {wide} хвостзкю", "q".repeat(pad));
                let lines = text(&body);
                let too_wide = widths(&lines, width)
                    .into_iter()
                    .filter(|w| *w > width)
                    .collect::<Vec<_>>();
                let got = rows(&lines, width as u16);
                if !too_wide.is_empty() || squashed(&got.concat()) != squashed(&body) {
                    broken.push(format!(
                        "width={width} pad={pad}: ширины {too_wide:?}\n{}",
                        got.join("\n")
                    ));
                }
            }
        }
        assert!(
            broken.is_empty(),
            "перенос ломает ширину или теряет символы на {} случаях из {}:\n{}",
            broken.len(),
            59 * 60,
            broken[..broken.len().min(5)].join("\n")
        );
    }

    /// Там, где ratatui переносил корректно (без вылезания за край), наш
    /// переносчик обязан давать ровно те же строки: иначе история начнёт
    /// расходить с оценкой прокрутки.
    #[test]
    fn t_matches_ratatui_wrap_while_it_does_not_overflow() {
        let bodies = [
            "short line",
            "",
            "one",
            "слово в слово через пробел и ещё несколько слов для переноса",
            "a",
            "   ведущие пробелы потом слова для переноса строк",
            "непереносимословодлинойвэкранбольшечемвсяпанельчата",
            "abc def ghi jkl mno pqr stu vwx yz 0123456789",
        ];
        let mut diffs = Vec::new();
        for width in [1u16, 2, 3, 5, 8, 13, 21, 52] {
            for body in bodies {
                let ours = rows(&text(body), width);
                let mut theirs = render_rows(
                    &Paragraph::new(text(body)).wrap(Wrap { trim: true }),
                    width,
                );
                // Единственное осознанное расхождение: leading-пробелы, которые
                // не влезли в пустую строку, ratatui превращает в лишнюю пустую
                // строку перед содержимым. Мы их просто выбрасываем.
                if body.starts_with(' ') && theirs.first().is_some_and(|r| r.is_empty()) {
                    theirs.remove(0);
                }
                if ours != theirs {
                    diffs.push(format!(
                        "width={width} body={body:?}\n--- наш ---\n{}\n--- ratatui ---\n{}",
                        ours.join("\n"),
                        theirs.join("\n")
                    ));
                }
            }
        }
        assert!(
            diffs.is_empty(),
            "расхождение с переносом ratatui на {} случаях:\n{}",
            diffs.len(),
            diffs.join("\n")
        );
    }

    /// Слово длиннее строки режется по ячейкам, а не накапливается вечно.
    #[test]
    fn t_word_longer_than_the_row_is_cut_by_cells() {
        let body = "a".repeat(10);
        assert_eq!(
            rows(&text(&body), 4),
            vec!["aaaa", "aaaa", "aa"],
            "слово в 10 ячеек при ширине 4"
        );
    }

    /// Пустая строка — одна строка экрана (иначе пустые сообщения исчезнут из
    /// прокрутки, а вместе с ними и место под ними).
    #[test]
    fn t_empty_line_is_one_row() {
        assert_eq!(rows(&text(""), 10), Vec::<String>::new());
        assert_eq!(wrapped_height(&text(""), 10), 1);
        assert_eq!(wrapped_height(&text("abc"), 10), 1);
        assert_eq!(wrapped_height(&text("abc"), 2), 2);
    }

    /// Высота оценки обязана совпадать с числом реально нарезанных строк —
    /// прокрутка считается по ней.
    #[test]
    fn t_height_estimate_matches_the_real_rows() {
        let bodies: Vec<String> = vec![
            "abc".into(),
            String::new(),
            "hello world, this is a longer message with several words".into(),
            "😀🔑⚠️你好 mixed with ascii and words".into(),
            "a".repeat(30),
            "   spaces   everywhere   ".into(),
        ];
        for width in [1usize, 2, 4, 7, 16, 52] {
            for body in &bodies {
                let lines = text(body);
                let height = wrapped_height(&lines, width);
                let actual = rows(&lines, width as u16).len().max(1);
                assert_eq!(height, actual, "width={width} body={body:?}");
            }
        }
        // Ноль строк входа — ноль строк экрана.
        assert_eq!(wrapped_height(&[], 10), 0);
    }
}
