//! Разбор тапа байтового потока: что реально уехало в терминал вокруг одной
//! потерянной ячейки.
//!
//! Стенд (`render-sim --tap=ФАЙЛ`) пишет все байты, отправленные в терминал, и
//! при находке печатает диапазон байтов кадра. Этот бинарник проигрывает этот
//! диапазон как VT-поток и отвечает на единственный вопрос: был ли в потерянную
//! ячейку за кадр записан символ, или ratatui счёл её совпавшей и промолчал.
//! Ответ различает две принципиально разные поломки — «дифф не доехал» и
//! «дифф доехал, а терминал его потерял», — и буферные тесты её не видят в
//! принципе: в буфере-то всё правильно.
//!
//! ```text
//! tap-trace ФАЙЛ НАЧАЛО КОНЕЦ СТРОКА КОЛОНКА [ШИРИНА [ВЫСОТА]]
//! ```

use std::io::Read;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Сетка, которую набирает поток байтов. Курсор иpending-wrap — как в xterm:
/// символ в последней колонке не сдвигает курсор, а следующий за ним уезжает
/// на новую строку (именно pending-wrap чаще всего и делает «съеденный хвост»
/// неотличимым от «там и не было»).
#[derive(Debug, Clone)]
struct Emu {
    w: usize,
    h: usize,
    cells: Vec<Vec<char>>,
    row: usize,
    col: usize,
    wrap_pending: bool,
    /// Все операции, затронувшие ячейку слежки: (смещение в потоке, что).
    touched: Vec<(usize, String)>,
    /// Если задано — пишем в `walk` каждую запись строки, а не одну ячейку.
    /// Так видно, после какого кластера угон курса расходится с буфером:
    /// одной ячейки слежки для этого мало, нужен весь прогон печати.
    trace_row: Option<usize>,
    walk: Vec<(usize, usize, String)>,
    target: (usize, usize),
    /// Интервал колонок последней полной перерисовки строки слежки.
    last_row_span: Option<(usize, usize, usize)>,
    row_run: Option<(usize, usize, usize)>,
    /// Сколько раз поток прокрутил сетку вверх (нижняя строка + LF).
    shifted: usize,
}

impl Emu {
    fn new(w: usize, h: usize, target: (usize, usize)) -> Self {
        Self {
            w,
            h,
            cells: vec![vec![' '; w]; h],
            row: 0,
            col: 0,
            wrap_pending: false,
            touched: Vec::new(),
            trace_row: None,
            walk: Vec::new(),
            target,
            last_row_span: None,
            row_run: None,
            shifted: 0,
        }
    }

    /// Следим за всей строкой, а не за одной ячейкой.
    fn trace_row(&mut self, row: usize) {
        self.trace_row = Some(row);
    }

    fn note(&mut self, at: usize, row: usize, col: usize, what: String) {
        if row == self.target.0 && col == self.target.1 {
            self.touched.push((at, what.clone()));
        }
        if self.trace_row == Some(row) {
            self.walk.push((at, col, what));
        }
    }

    fn put(&mut self, at: usize, ch: char) {
        let width = ch.width().unwrap_or(1);
        if self.wrap_pending {
            self.newline();
        }
        if width == 0 {
            // Нулевой скаляр прилипает к предыдущей ячейке: отдельной записи
            // нет и курсор не идёт. В след он всё равно попадает — иначе
            // кластер в разборе невидим.
            let (row, col) = if self.col > 0 {
                (self.row, self.col - 1)
            } else if self.row > 0 {
                (self.row - 1, self.w - 1)
            } else {
                (self.row, self.col)
            };
            self.note(at, row, col, format!("кластер {ch:?}"));
            return;
        }
        let row = self.row.min(self.h - 1);
        let col = self.col.min(self.w - 1);
        self.note(at, row, col, format!("символ {ch:?}"));
        self.cells[row][col] = ch;
        if col + width >= self.w {
            self.col = self.w - 1;
            self.wrap_pending = true;
        } else {
            self.col = col + width;
            self.wrap_pending = false;
        }
        if row == self.target.0 {
            self.row_run = Some(match self.row_run {
                // Тот же прогон печати, если колонки идут подряд.
                Some((r, from, to)) if r == row && col <= to + 1 => (r, from, col.max(to)),
                _ => (row, col, col),
            });
        }
    }

    fn newline(&mut self) {
        if self.row + 1 < self.h {
            self.row += 1;
        } else {
            // Прокрутка: нижняя строка уходит вверх, и ячейка слежки вместе с
            // ней — без этого «пропал символ» оказалось бы не объяснить.
            self.cells.remove(0);
            self.cells.push(vec![' '; self.w]);
            self.shifted += 1;
        }
        self.wrap_pending = false;
    }

    fn move_to(&mut self, at: usize, row: usize, col: usize) {
        self.row = row.min(self.h - 1);
        self.col = col.min(self.w - 1);
        self.wrap_pending = false;
        if self.trace_row == Some(self.row) {
            self.walk
                .push((at, self.col, "курсор сюда (CUP)".to_string()));
        }
    }

    /// `ESC[K`: 0 — до конца строки, 1 — от начала до курсора, 2 — вся строка.
    fn erase_line(&mut self, at: usize, mode: usize) {
        let row = self.row.min(self.h - 1);
        let (from, to) = match mode {
            1 => (0, self.col.min(self.w - 1)),
            2 => (0, self.w - 1),
            _ => (self.col.min(self.w - 1), self.w - 1),
        };
        for col in from..=to {
            self.note(at, row, col, format!("стерто (ESC[{mode}K от колонки {from})"));
            self.cells[row][col] = ' ';
        }
        if row == self.target.0 {
            self.last_row_span = Some((row, from, to));
        }
    }

    fn erase_display(&mut self, at: usize, mode: usize) {
        match mode {
            2 | 3 => {
                for row in 0..self.h {
                    for col in 0..self.w {
                        self.note(at, row, col, "стерто (ESC[2J)".to_string());
                        self.cells[row][col] = ' ';
                    }
                }
            }
            0 => {
                for col in self.col.min(self.w - 1)..self.w {
                    self.note(at, self.row, col, "стерто (ESC[J)".to_string());
                    self.cells[self.row][col] = ' ';
                }
                for row in self.row + 1..self.h {
                    for col in 0..self.w {
                        self.cells[row][col] = ' ';
                    }
                }
            }
            _ => {}
        }
    }

    fn cell(&self) -> char {
        self.cells[self.target.0.min(self.h - 1)][self.target.1.min(self.w - 1)]
    }
}

/// Разбирает поток и возвращает эмулятор. неизвестные последовательности
/// молча пропускаются: нас интересует геометрия записей, а не цвета.
fn feed(emu: &mut Emu, bytes: &[u8]) {
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            0x1b => {
                let Some(&next) = bytes.get(i + 1) else { break };
                match next {
                    b'[' => match csi(bytes, i) {
                        Some((final_byte, params, len)) => {
                            apply_csi(emu, i, final_byte, &params);
                            i += len;
                        }
                        None => break,
                    },
                    b']' => {
                        // OSC до BEL или ESC\.
                        let mut j = i + 2;
                        while j < bytes.len() {
                            if bytes[j] == 0x07 {
                                j += 1;
                                break;
                            }
                            if bytes[j] == 0x1b && bytes.get(j + 1) == Some(&b'\\') {
                                j += 2;
                                break;
                            }
                            j += 1;
                        }
                        i = j;
                    }
                    b'(' | b')' | b'#' => i += 3,
                    _ => i += 2,
                }
            }
            b'\r' => {
                emu.col = 0;
                emu.wrap_pending = false;
                i += 1;
            }
            b'\n' => {
                emu.newline();
                i += 1;
            }
            0x08 => {
                emu.col = emu.col.saturating_sub(1);
                emu.wrap_pending = false;
                i += 1;
            }
            byte if byte < 0x20 => i += 1,
            _ => {
                let text = String::from_utf8_lossy(&bytes[i..]);
                let ch = text.chars().next().unwrap_or(' ');
                let size = ch.len_utf8();
                emu.put(i, ch);
                i += size;
            }
        }
    }
}

/// CSI-последовательность: байт завершения и параметры до него.
fn csi(bytes: &[u8], at: usize) -> Option<(u8, Vec<usize>, usize)> {
    let mut j = at + 2;
    let mut param = String::new();
    while j < bytes.len() {
        let b = bytes[j];
        if (0x40..=0x7e).contains(&b) {
            let params = param
                .split(';')
                .map(|p| p.trim_start_matches('?').parse().unwrap_or(0))
                .collect();
            return Some((b, params, j - at + 1));
        }
        param.push(b as char);
        j += 1;
    }
    None
}

fn apply_csi(emu: &mut Emu, at: usize, final_byte: u8, params: &[usize]) {
    let one = |i: usize| params.get(i).copied().unwrap_or(1).max(1);
    match final_byte {
        b'H' | b'f' => emu.move_to(at, one(0) - 1, one(1) - 1),
        b'A' => emu.row = emu.row.saturating_sub(one(0)),
        b'B' => emu.row = (emu.row + one(0)).min(emu.h - 1),
        b'C' => emu.col = (emu.col + one(0)).min(emu.w - 1),
        b'D' => emu.col = emu.col.saturating_sub(one(0)),
        b'G' => emu.col = (one(0) - 1).min(emu.w - 1),
        b'd' => emu.row = (one(0) - 1).min(emu.h - 1),
        b'J' => emu.erase_display(at, params.first().copied().unwrap_or(0)),
        b'K' => emu.erase_line(at, params.first().copied().unwrap_or(0)),
        _ => {}
    }
}

/// Кластеры, на которых модель ширины и терминалы расходятся; мерится и
/// пишется таблицей: `--widths` без остальных аргументов.
const PROBE_CLUSTERS: &[(&str, &str)] = &[
    ("2764+FE0F", "❤️"),
    ("2764", "❤"),
    ("26A1+FE0F", "⚡️"),
    ("231A+FE0F", "⌚️"),
    ("270C+FE0F", "✌️"),
    ("1F550", "🕐"),
    ("1F1EC+1F1E7", "🇬🇧"),
    ("0031+FE0F+20E3", "1️⃣"),
    ("1F469+200D+1F469+200D+1F467", "👩‍👩‍👧"),
];

/// Что говорит о ширине кластера наша модель (та же таблица, что у ratatui) —
/// и строкой, и суммой скаляров: расхождение этих двух колонок и есть ловушка,
/// в которую попадает всё, что считает ширину по скалярам.
///
/// `--widths=ФАЙЛ` меряет то же самое по списку `имя\tкластер` — так таблица
/// склеивается с замерами kitty и tmux без правки исходника.
fn print_widths(from: Option<&str>) {
    println!("кластер\tнаша\tскалярами\tstr");
    let owned: Vec<(String, String)>;
    let rows: Vec<(&str, &str)> = match from {
        Some(path) => {
            owned = std::fs::read_to_string(path)
                .expect("файл кластеров не читается")
                .lines()
                .filter(|l| !l.is_empty())
                .map(|l| {
                    let name = l.split('\t').next().unwrap_or_default().to_string();
                    let body = l.split('\t').nth(1).unwrap_or_default().to_string();
                    (name, body)
                })
                .collect();
            owned.iter().map(|(n, c)| (n.as_str(), c.as_str())).collect()
        }
        None => PROBE_CLUSTERS.iter().map(|(n, c)| (*n, *c)).collect(),
    };
    for (name, cluster) in rows {
        let as_str = cluster.width();
        let as_scalars: usize = cluster.chars().map(|c| c.width().unwrap_or(0)).sum();
        println!("{name}\t{as_str}\t{as_scalars}\t{cluster}");
    }
}

/// Ширина каждого кейса корпуса по НАШЕЙ модели — TSV, чтобы склеить с
/// замерами терминалов (`--case-widths > cases.tsv`). Оракул обязан знать, где
/// сетка тестового терминала расходится с моделью: иначе расхождение
/// приписывается продукту, а не стенду.
fn print_case_widths() {
    for case in xmpp_tui::corpus::printable_cases() {
        let body = case.body;
        println!(
            "{}\t{}\t{}\t{}",
            case.group,
            case.name,
            body.width(),
            body.replace(['\t', '\n', '\r'], " ")
        );
    }
}

/// Ширина КАЖДОЙ кодовой точки корпуса по нашей модели: TSV `U+XXXX\tour`.
/// Склеивается с замерами терминалов — расхождение «терминал шире, чем мы» и
/// есть причина съеденного хвоста: терминал съедает ячейку больше, чем мы
/// отвели, и всё после неё уезжает за правый край.
fn print_scalar_widths(path: &str) {
    let text = std::fs::read_to_string(path).expect("cases.tsv не читается");
    let mut seen: std::collections::BTreeSet<char> = std::collections::BTreeSet::new();
    for line in text.lines() {
        for field in line.split('\t').skip(3) {
            seen.extend(field.chars().filter(|c| !c.is_control()));
        }
    }
    for c in seen {
        let scalar = format!("U+{:04X}", c as u32);
        println!("{scalar}\t{}", c.width().unwrap_or(0));
    }
}

/// Что остаётся спорным ПОСЛЕ согласования написания: TSV
/// `скаляры\tнаша\tзапас\tв кейсах`.
///
/// Это список того, чем запас по-настоящему не вылечить: при полной
/// перерисовке строки такой кластер всё равно уводит курсор, и рамка уедет за
/// край. Склеивается с замерами терминалов — согласен ли терминал с нами уже
/// теперь (запас можно снимать) или кластер требует переписывания.
fn print_leftovers() {
    use ratatui::buffer::CellWidth;
    use ratatui::style::Style;
    use ratatui::text::Line;
    use std::collections::BTreeMap;

    let mut seen: BTreeMap<String, (usize, usize, usize)> = BTreeMap::new();
    for case in xmpp_tui::corpus::printable_cases() {
        for g in Line::from(case.body).styled_graphemes(Style::default()) {
            let safe: String = xmpp_tui::wrap::agreed_symbol(g.symbol).into_owned();
            let over = xmpp_tui::wrap::extra(&safe);
            if over == 0 {
                continue;
            }
            let e = seen
                .entry(safe)
                .or_insert((g.symbol.cell_width() as usize, over, 0));
            e.2 += 1;
        }
    }
    println!("скаляры\tнаша\tзапас\tв кейсах");
    for (cluster, (ours, over, hits)) in seen {
        let esc = cluster
            .chars()
            .map(|c| format!("U+{:04X}", c as u32))
            .collect::<Vec<_>>()
            .join("+");
        println!("{esc}\t{ours}\t{over}\t{hits}");
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--leftovers") {
        print_leftovers();
        return;
    }
    if let Some(at) = args.iter().position(|a| a == "--scalar-widths") {
        let path = args.get(at + 1).map(String::as_str).unwrap_or("cases.tsv");
        print_scalar_widths(path);
        return;
    }
    if args.iter().any(|a| a == "--case-widths") {
        print_case_widths();
        return;
    }
    if let Some(at) = args.iter().position(|a| *a == *"--widths" || a.starts_with("--widths=")) {
        let path = args[at]
            .split_once('=')
            .map(|(_, p)| p.to_string())
            .filter(|p| !p.is_empty());
        print_widths(path.as_deref());
        return;
    }
    let get = |i: usize| args.get(i).and_then(|v| v.parse::<usize>().ok());
    if args.len() < 6 {
        eprintln!("употребление: tap-trace ФАЙЛ НАЧАЛО КОНЕЦ СТРОКА КОЛОНКА [ШИРИНА [ВЫСОТА]]");
        eprintln!("КОЛОНКА >= ШИРИНА — обойти всю СТРОКУ и распечатать каждую запись");
        std::process::exit(2);
    }
    let path = &args[1];
    let (start, end, row, col) = (get(2), get(3), get(4), get(5));
    let (Some(start), Some(end), Some(row), Some(col)) = (start, end, row, col) else {
        eprintln!("числа должны быть числами");
        std::process::exit(2);
    };
    let width = get(6).unwrap_or(128);
    let height = get(7).unwrap_or(18);

    let mut raw = Vec::new();
    std::fs::File::open(path)
        .and_then(|mut f| f.read_to_end(&mut raw))
        .expect("тап не читается");
    let end = end.min(raw.len());
    if start >= end {
        eprintln!("диапазон {start}..{end} пуст (файл {} байт)", raw.len());
        std::process::exit(2);
    }

    let mut emu = Emu::new(width, height, (row, col));
    // Колонка за краем сетки = «обойти всю строку»: по одной ячейке слежки не
    // видно, после какого именно кластера угон курса расходится с буфером.
    if col >= width {
        emu.trace_row(row);
    }
    feed(&mut emu, &raw[start..end]);

    println!(
        "кадр: байты {start}..{end} ({} байт), сетка {width}×{height}",
        end - start
    );
    println!("ячейка ({row},{col}) после кадра: {:?}", emu.cell());
    if col < width {
        if emu.touched.is_empty() {
            println!("за кадр в эту ячейку НЕ было ни одной записи — ratatui счёл её совпавшей");
        }
        for (at, what) in &emu.touched {
            println!("  смещение {at} (абсолютно {}): {what}", start + at);
        }
    } else {
        println!("обход строки {row}: {} записей", emu.walk.len());
        for (at, wcol, what) in &emu.walk {
            println!(
                "  смещение {at} (абсолютно {}): колонка {wcol} — {what}",
                start + at
            );
        }
    }
    if let Some((_, from, to)) = emu.last_row_span {
        println!("последнее стирание строки {row}: колонки {from}..{to}");
    }
    if let Some((_, from, to)) = emu.row_run {
        println!("последний прогон печати по строке {row}: колонки {from}..{to}");
    }
    if emu.shifted != 0 {
        println!("поток прокрутил сетку вверх на {} строк", emu.shifted);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trace(input: &str, target: (usize, usize)) -> Emu {
        let mut emu = Emu::new(20, 5, target);
        feed(&mut emu, input.as_bytes());
        emu
    }

    #[test]
    fn test_cup_then_print_lands_at_the_cell() {
        let emu = trace("\x1b[3;5Habc", (2, 4));
        assert_eq!(emu.cell(), 'a', "ESC[3;5H — это строка 3, колонка 5");
        assert_eq!(emu.touched.len(), 1);
    }

    #[test]
    fn test_erase_to_end_of_line_blanks_the_tail() {
        let emu = trace("\x1b[2;1Habcde\x1b[2;3H\x1b[K", (1, 4));
        assert_eq!(emu.cell(), ' ', "ESC[K стёрла хвост от колонки 3");
        let (_, last) = emu.touched.last().expect("ячейку трогали");
        assert!(last.starts_with("стерто"), "чем стёрло — видно в следе: {last:?}");
    }

    #[test]
    fn test_a_frame_that_never_touches_the_cell_says_so() {
        let emu = trace("\x1b[1;1Hxyz\x1b[3;1H\x1b[K", (1, 4));
        assert!(emu.touched.is_empty(), "строка 2 не тронута");
    }

    #[test]
    fn test_wide_char_reserves_two_columns() {
        let emu = trace("\x1b[1;1Hあb", (0, 1));
        assert_eq!(emu.cell(), ' ', "вторую ячейку широкого символа не печатали");
        let emu = trace("\x1b[1;1Hあb", (0, 2));
        assert_eq!(emu.cell(), 'b', "за широким символом курсор в колонке 3");
    }

    #[test]
    fn test_pending_wrap_does_not_walk_off_the_row() {
        let emu = trace("\x1b[1;20Hab", (0, 19));
        assert_eq!(emu.cell(), 'a', "символ в последней колонке на месте");
        assert_eq!(emu.row, 1, "следующий символ ушёл на новую строку");
    }

    /// Скаляр нулевой ширины (вариационный селектор, combining mark) ячейки не
    /// стоит. Завышая его хоть на единицу, эмулятор раздувает «прогон печати»
    /// и показывает запись там, где курсор на самом деле не был, — именно так
    /// он и прятал настоящий сдвиг, приписывая его терминалу.
    #[test]
    fn test_a_zero_width_scalar_costs_no_cell() {
        let emu = trace("\x1b[1;1Ha\u{FE0E}b", (0, 1));
        assert_eq!(emu.cell(), 'b', "U+FE0E ячейки не стоит — b идёт сразу за a");

        let emu = trace("\x1b[1;1Ha\u{FE0E}", (0, 0));
        assert_eq!(emu.cell(), 'a', "селектор не затёр базу");
        let what: String = emu
            .touched
            .iter()
            .map(|(_, w)| w.as_str())
            .collect::<Vec<_>>()
            .join(" + ");
        assert!(
            what.contains("\\u{fe0e}"),
            "нулевой скаляр обязан остаться в следе, иначе кластер не видно: {what}"
        );
    }

    /// Обход строки: колонки и переходы курсора. По одной ячейке слежки не
    /// видно, где прогон печати расходится с буфером, — а именно это и решает,
    /// чей запас ширины виноват: наш или терминала.
    #[test]
    fn test_the_row_walk_shows_every_cell_and_cup() {
        let mut emu = Emu::new(20, 5, (0, 20));
        emu.trace_row(0);
        feed(&mut emu, b"\x1b[1;1Ha\x1b[1;4Hb");
        let cols: Vec<usize> = emu.walk.iter().map(|(_, col, _)| *col).collect();
        assert_eq!(
            cols,
            vec![0, 0, 3, 3],
            "CUP в 0, запись в 0, CUP в 3, запись в 3: {:?}",
            emu.walk
        );

        let mut emu = Emu::new(20, 5, (0, 20));
        emu.trace_row(0);
        feed(&mut emu, "\x1b[1;1Hあb".as_bytes());
        let cols: Vec<usize> = emu.walk.iter().map(|(_, col, _)| *col).collect();
        assert_eq!(
            cols,
            vec![0, 0, 2],
            "за широким символом курсор ушёл на две колонки, второй ячейки никто касался"
        );
    }
}
