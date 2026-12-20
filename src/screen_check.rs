//! Сверка ЭКРАНА ТЕРМИНАЛА с буфером ratatui — диагностика «съедаемых» символов.
//!
//! Буферные тесты этот класс дефектов не видят в принципе: `TestBackend`
//! сравнивает БУФЕРЫ целиком, а в терминал уезжает `diff` между кадрами. Если
//! ячейку на экране стёр кто-то мимо кадра (или дифф в неё не доехал),
//! `previous`-буфер ratatui по-прежнему уверен в старом символе — значит, diff
//! туда больше никогда не придёт, и дыра проживёт до полной перерисовки.
//! Симптом ровно такой, каким его описывает пользователь: последние символы
//! строки пропали, копия из буфера полная, перерисовка меню поверх конца строки
//! символы возвращает.
//!
//! Отсюда единственный честный оракул — сам терминал:
//!
//! * [`want_rows`] — что мы ХОТИМ видеть (из буфера кадра);
//! * [`capture_screen`] — что терминал реально показывает (сетка панели tmux,
//!   а без tmux — kitty по remote control); то есть наш поток байтов уже
//!   прожит настоящим эмулятором, ничего не смоделировано.
//!
//! Задержку разбора tmux от устойчивой дыры отличает повторный захват: свежий
//! кадр ещё не разобран — через десятки миллисекунд разберётся. Настоящая дыра
//! от перезахвата не исчезает (дифф не шлёт то, что `previous` уже «знает»),
//! поэтому о расхождении сообщаем только когда оно пережило все повторы.
//!
//! Пережившее повторы расхождение — не только строчка в логе: `previous` больше
//! не описывает экран, и следующий дифф вправе молчать про потерянную ячейку
//! (именно так дыра и жила, пока её не закрывало меню). [`ScreenChecker::after_frame`]
//! возвращает требование выбросить кэш — вызывающий отвечает `Terminal::clear()`,
//! и next кадр рисуется заново целиком.
//!
//! [`ScreenChecker`] подключается к боевому циклу и включается переменной
//! `XMPP_TUI_SCREEN_CHECK=/path/to/log`. По умолчанию выключен: захват экрана —
//! это отдельный процесс и единицы миллисекунд на кадр, в обычном запуске они
//! не нужны. Если сверять нечем (нет ни tmux, ни kitty remote control),
//! чекер пишет это один раз и сам отключается — не должен плодить процессы 60
//! раз в секунду.

use std::cell::Cell;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use ratatui::buffer::{Buffer, CellWidth};
use unicode_width::UnicodeWidthChar;

/// Сколько раз перезахватить экран, прежде чем признать расхождение устойчивым.
const CAPTURE_RETRIES: usize = 8;
const CAPTURE_DELAY: Duration = Duration::from_millis(15);

/// Пауза между требованиями полной перерисовки. Расхождение, которое не уходит
/// за кадр, означает, что мы НЕ знаем, как этот терминал считает ширину, — и
/// сбрасывать кэш на каждом кадре значит гонять полный экран 60 раз в секунду.
const REPAINT_COOLDOWN: Duration = Duration::from_millis(500);

/// Скаляры, не тратящие ячеек, из сравнения выброшены.
///
/// Ячейка кластера (`♥`+U+FE0E, `ر`+U+064B, слово через ZWSP) занимает ОДНУ
/// ячейку, а скаляров в ней несколько — и `capture-pane` вправе отдать её
/// одной базой. Поскалярное сравнение записывало бы каждый вариационный
/// селектор в «съеденные символы», и под шумом не стало видно настоящих
/// находок. «Ноль ячеек» берётся из той же таблицы, что у нашей модели
/// ширины (`unicode-width`, на котором сидит `ratatui`), поэтому оракул и
/// рендер не могут разойтись в том, что считать невидимым.
///
/// Управляющие символы (`width() == None`) остаются как есть: ячейку под них
/// мы не обещали, зато их последствия — перемещение курсора, очистку строки —
/// на сетке видно целиком, и терять этот сигнал нельзя.
fn visible_cells(line: &str) -> String {
    line.chars().filter(|c| visible(*c)).collect()
}

/// Печатается ли скаляр на сетке (терминал не рисует нулевую ширину).
fn visible(ch: char) -> bool {
    ch.width().unwrap_or(1) != 0
}

/// Скаляры строки буфера с колонками их клеток: `(скаляр, x)`.
///
/// Единственный обход, из которого растут и [`want_rows`], и [`want_grid`] —
/// иначе индекс символа и колонка экрана неизбежно разъедутся (именно так и
/// было, пока колонок не было вовсе). Шаг по x — фактическая ширина клетки
/// (`ForcedWidth` важнее суммы ширин скаляров символа): ею же шагает дифф и
/// за ней идёт терминал. Шаг по `UnicodeWidthStr` роняет следующую клетку
/// после каждого кластера, где терминал платит меньше модели (деванагари
/// `कि`), — и оракул винит терминал в съеденном символе, которого тот не
/// терял. Хвост пробелов режется здесь же: `capture-pane` их тоже не отдаёт.
fn want_scalars(buf: &Buffer) -> Vec<Vec<(char, u16)>> {
    let (w, h) = (buf.area.width, buf.area.height);
    (0..h)
        .map(|y| {
            let mut cells: Vec<(char, u16)> = Vec::new();
            let mut x = 0u16;
            while x < w {
                let cell = &buf[(x, y)];
                cells.extend(cell.symbol().chars().filter(|c| visible(*c)).map(|ch| (ch, x)));
                x += cell.cell_width().max(1);
            }
            while cells.last().is_some_and(|(ch, _)| ch.is_whitespace()) {
                cells.pop();
            }
            cells
        })
        .collect()
}

/// Строки, которые обязаны быть на экране.
///
/// Широкий символ занимает две ячейки, вторую терминал не печатает, и без
/// шага по клеткам любое сравнение с `capture-pane` разъезжалось бы на каждой
/// строке с CJK. Позиция в такой строке — НЕ колонка терминала (см.
/// [`want_grid`]): кластер сворачивается в один скаляр, а keycap стоит при
/// этом две колонки.
pub fn want_rows(buf: &Buffer) -> Vec<String> {
    want_scalars(buf)
        .into_iter()
        .map(|cells| cells.into_iter().map(|(ch, _)| ch).collect())
        .collect()
}

/// Колонка сетки для каждого скаляра [`want_rows`]: `grid[y][i]` — где на
/// экране лежит `i`-й символ `want_rows(y)`.
///
/// Без этой таблицы отчёт адресует экран пальцем в свёрнутую строку: после
/// каждого keycap/VS16-кластера (один скаляр на две колонки) «колонка» в логе
/// отстаёт от настоящей клетки ещё на одну. Стенд на этом же разрыве стирал
/// хвост не в той клетке и возвращал его другой ширины — то есть сам рисовал
/// дыру, которую потом искал у продукта.
pub fn want_grid(buf: &Buffer) -> Vec<Vec<u16>> {
    want_scalars(buf)
        .into_iter()
        .map(|cells| cells.into_iter().map(|(_, x)| x).collect())
        .collect()
}

/// Сетка, полученная от терминала, — к единому виду (с той же сверткой
/// кластеров, что и [`want_rows`], иначе сравнивать нечего).
pub fn normalize(text: &str) -> Vec<String> {
    let mut rows: Vec<String> = text
        .replace("\r\n", "\n")
        .lines()
        .map(|l| visible_cells(l).trim_end().to_string())
        .collect();
    while rows.last().is_some_and(|r| r.is_empty()) {
        rows.pop();
    }
    rows
}

/// Первая позиция (в свёрнутой строке), в которой они разошлись, либо `None`.
///
/// Это НЕ колонка терминала: см. [`want_grid`].
pub fn first_diff(want: &str, got: &str) -> Option<usize> {
    let same = want.chars().zip(got.chars()).position(|(a, b)| a != b);
    same.or_else(|| {
        let (nw, ng) = (want.chars().count(), got.chars().count());
        if nw == ng {
            None
        } else {
            Some(nw.min(ng))
        }
    })
}

/// Отчёт о расхождении: пары want/got и caret под первой разошедшейся позицией.
///
/// Caret ставится на ту же позицию строки, где лежит символ у `want`, — с
/// поправкой на префикс `  want: `. Координата подписана «позиция», а не
/// «колонка»: строки свёрнуты (кластер = один скаляр), и за таким кластером
/// позиция отстаёт от колонки терминала. Колонку знает только дамп клеток
/// стенда, которому для этого отдали [`want_grid`].
pub fn describe(want: &[String], got: &[String], limit: usize) -> String {
    const PREFIX: usize = "  want: ".len();
    let mut out = String::new();
    if want.len() != got.len() {
        out.push_str(&format!(
            "  строк: буфер {}, панель {} (панель меньше = кадр уехал за край)\n",
            want.len(),
            got.len()
        ));
    }
    let differing: Vec<(usize, &str, &str)> = want
        .iter()
        .zip(got.iter())
        .enumerate()
        .filter(|(_, (w, g))| w != g)
        .take(limit)
        .map(|(y, (w, g))| (y, w.as_str(), g.as_str()))
        .collect();
    for (y, w, g) in differing {
        let col = first_diff(w, g).unwrap_or(0);
        out.push_str(&format!("  строка {y}:\n  want: {w}\n  got : {g}\n"));
        out.push_str(&format!(
            "{}^ позиция {col}\n",
            " ".repeat(PREFIX + col.min(w.chars().count()))
        ));
        let (ew, eg) = (escape_row(w), escape_row(g));
        if ew != *w || eg != *g {
            out.push_str(&format!("  ?want: {ew}\n  ?got : {eg}\n"));
        }
    }
    out
}

/// Строка, в которой невидимые кодовые точки стали видимыми.
///
/// `escape_debug` печатаемые символы оставляет как есть, а zero-width space,
/// combining mark, вариационные селекторы и управляющие выводит как
/// `\u{200b}`. Граница съеденного символа — ровно то место, где такая точка и
/// должна была бы объяснить расхождение, а на экране её нет по определению.
fn escape_row(s: &str) -> String {
    s.chars().flat_map(char::escape_debug).collect()
}

/// Реальная геометрия панели tmux.
///
/// Нужна, чтобы не путать «терминал съел правый край» с «мы рисуем в окно
/// другого размера»: по картинке эти два случая неразличимы, а лечатся
/// по-разному.
pub fn pane_geometry() -> Option<(u16, u16)> {
    let pane = std::env::var("TMUX_PANE").ok()?;
    let output = Command::new("tmux")
        .arg("display-message")
        .arg("-p")
        .arg("-t")
        .arg(&pane)
        .arg("#{pane_width}x#{pane_height}")
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let (w, h) = text.split_once('x')?;
    Some((w.parse().ok()?, h.parse().ok()?))
}

/// Как панель показывала кадр в момент захвата.
///
/// `capture-pane` отдаёт то, что человек ВИДИТ: прокрученная назад панель или
/// copy-mode — это просмотр истории, а не тот кадр, который мы напечатали
/// секунду назад. Сравнивать с таким захватом нельзя, а отличается ли он от
/// настоящего «украденного хвоста» — видно только по этим полям.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaneView {
    /// Панель в режиме копирования: экран отдан просмотру истории.
    pub in_mode: bool,
    /// На сколько строк экран поднят над живой границей.
    pub scroll_position: u32,
    /// `#{pane_width}x#{pane_height}` на момент запроса.
    pub geometry: (u16, u16),
}

impl PaneView {
    /// Захват нельзя верить: показан не живой кадр.
    pub fn blinded(&self) -> bool {
        self.in_mode || self.scroll_position != 0
    }
}

/// Разбор ответа `display-message` для [`pane_view`]. `None` — формат не тот:
/// «не разобрали» и «панель живая» — разные ответы, подставлять второй нельзя.
///
/// Ключи ищутся по имени, а не по позиции, и пустое значение — законный ответ:
/// tmux 3.7 определяет `scroll_position` только находясь в copy-mode, поэтому
/// вне его строка приходит как `in_mode=0 scroll= geom=128x18`.
pub fn parse_pane_view(text: &str) -> Option<PaneView> {
    let mut in_mode: Option<bool> = None;
    let mut scroll_position: Option<u32> = None;
    let mut geometry: Option<(u16, u16)> = None;
    for token in text.split_whitespace() {
        let (key, value) = token.split_once('=')?;
        match key {
            "in_mode" => in_mode = Some(value.parse::<u8>().ok()? != 0),
            // Пустое значение = переменной нет = панель не прокручена.
            "scroll" => scroll_position = Some(if value.is_empty() { 0 } else { value.parse().ok()? }),
            "geom" => {
                let (w, h) = value.split_once('x')?;
                geometry = Some((w.parse().ok()?, h.parse().ok()?));
            }
            _ => {}
        }
    }
    Some(PaneView {
        in_mode: in_mode?,
        scroll_position: scroll_position?,
        geometry: geometry?,
    })
}

/// Состояние панели tmux прямо сейчас. `None` — вне tmux либо ответ не разобрался.
pub fn pane_view() -> Option<PaneView> {
    let pane = std::env::var("TMUX_PANE").ok()?;
    let output = Command::new("tmux")
        .arg("display-message")
        .arg("-p")
        .arg("-t")
        .arg(&pane)
        .arg("in_mode=#{pane_in_mode} scroll=#{scroll_position} geom=#{pane_width}x#{pane_height}")
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_pane_view(&String::from_utf8_lossy(&output.stdout))
}

/// Сетка панели tmux: то, как tmux разобрал наш поток байтов.
fn capture_tmux() -> Option<Vec<String>> {
    let pane = std::env::var("TMUX_PANE").ok()?;
    let output = Command::new("tmux")
        .args(["capture-pane", "-p", "-t"])
        .arg(&pane)
        // Ни один поток ребёнка не должен видеть наш tty: иначе чекер, который
        // сам пишет в терминал мимо кадра, ловил бы собственные байты.
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(normalize(&String::from_utf8_lossy(&output.stdout)))
}

/// Сетка окна kitty (`kitty @ get-text`) — оракул для запуска вне tmux.
///
/// tmux — промежуточный эмулятор: он сам пересобирает строки панели и
/// показывает наружу СВОЮ сетку, поэтому pending-wrap и часть kitty-специфики
/// из-под tmux не наблюдаются. Требует `allow_remote_control yes`.
fn capture_kitty() -> Option<Vec<String>> {
    std::env::var("KITTY_WINDOW_ID").ok()?;
    let output = Command::new("kitty")
        .args(["@", "get-text", "--extent", "screen"])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(normalize(&String::from_utf8_lossy(&output.stdout)))
}

/// Что терминал показывает сейчас. `None` — сверять нечем.
pub fn capture_screen() -> Option<Vec<String>> {
    if std::env::var("TMUX_PANE").is_ok() {
        if let Some(rows) = capture_tmux() {
            return Some(rows);
        }
    }
    capture_kitty()
}

/// Чекер для боевого цикла.
#[derive(Debug, Default)]
pub struct ScreenChecker {
    log: Option<PathBuf>,
    mismatches: usize,
    geometry_warned: bool,
    /// Когда в последний раз требовали полный кадр. `Cell`, а не поле `&mut`:
    /// решение о перерисовке принимается по расхождению, а откатка привязана к
    /// времени, которое передаёт вызывающий.
    last_repaint: Cell<Option<Instant>>,
}

impl ScreenChecker {
    /// Путь к файлу отчёта. Пусто или нет переменной — сверка выключена.
    pub const ENV: &'static str = "XMPP_TUI_SCREEN_CHECK";

    pub fn from_env() -> Self {
        let log = std::env::var_os(Self::ENV)
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty());
        Self {
            log,
            ..Default::default()
        }
    }

    pub fn enabled(&self) -> bool {
        self.log.is_some()
    }

    pub fn mismatches(&self) -> usize {
        self.mismatches
    }

    fn note(&self, text: &str) {
        let Some(path) = self.log.as_ref() else {
            return;
        };
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(file, "{text}");
            let _ = file.flush();
        }
    }

    /// Расхождение пережило перезахваты: `previous` больше не описывает экран,
    /// а значит следующий дифф вправе молчать про пропавшую ячейку. Ответ —
    /// «сбрось кэш и нарисуй кадр целиком»; не чаще раза на
    /// [`REPAINT_COOLDOWN`], иначе расхождение, которого нет в нашей таблице
    /// замеров, превратит экран в стробоскоп.
    fn want_repaint(&self, now: Instant) -> bool {
        if self
            .last_repaint
            .get()
            .is_some_and(|at| now.saturating_duration_since(at) < REPAINT_COOLDOWN)
        {
            return false;
        }
        self.last_repaint.set(Some(now));
        true
    }

    /// Сверить экран с буфером после кадра. `area` — размер, в котором рисовали.
    ///
    /// Вызывается на каждом кадре, поэтому выключенный чекер обязан сразу
    /// возвращаться: иначе диагностика стоила бы самой неисправленной ошибки.
    ///
    /// `true` — экран противоречит буферу: кэш диффа больше нельзя считать
    /// истинным, нужен полный кадр (см. [`ScreenChecker::want_repaint`]).
    pub fn after_frame(&mut self, want: &[String], area: (u16, u16), tag: &str) -> bool {
        if !self.enabled() {
            return false;
        }

        // Размер важнее содержимого: пока окно не совпало с кадром, любая
        // дыра в отчёте — собственная рассинхронизация размеров, а не дефект.
        if let Some(geometry) = pane_geometry() {
            if geometry != area {
                if !self.geometry_warned {
                    self.geometry_warned = true;
                    self.note(&format!(
                        "screen-check {tag}: панель {0}×{1}, кадр {2}×{3} — размеры разошлись, \
                         сверка приостановлена",
                        geometry.0, geometry.1, area.0, area.1
                    ));
                }
                return false;
            }
            self.geometry_warned = false;
        }

        let Some(mut got) = capture_screen() else {
            self.note(
                "screen-check: сверять нечем — нет ни сетки панели tmux (`TMUX_PANE` + \
                 `tmux capture-pane`), ни kitty remote control (`KITTY_WINDOW_ID` + \
                 `allow_remote_control yes`); чекер отключается",
            );
            self.log = None;
            return false;
        };

        let mut retries = 0;
        while got != want && retries < CAPTURE_RETRIES {
            std::thread::sleep(CAPTURE_DELAY);
            retries += 1;
            got = capture_screen().unwrap_or_default();
        }
        if got != want {
            self.mismatches += 1;
            let repaint = self.want_repaint(Instant::now());
            self.note(&format!(
                "screen-check {tag}: РАСХОЖДЕНИЕ пережило {retries} перезахватов{}\n{}",
                if repaint {
                    " — previous больше не описывает экран, требуем полный кадр"
                } else {
                    " — полный кадр уже запрошен, ждём откатку"
                },
                describe(want, &got, 6)
            ));
            return repaint;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::buffer::Cell;
    use ratatui::layout::Rect;

    fn buf_with(w: u16, h: u16, rows: &[&str]) -> Buffer {
        let mut buf = Buffer::empty(Rect::new(0, 0, w, h));
        for (y, row) in rows.iter().enumerate() {
            for (x, ch) in row.chars().enumerate() {
                buf[(x as u16, y as u16)] = Cell::from(ch);
            }
        }
        buf
    }

    #[test]
    fn t_want_rows_reads_cells_and_trims_tail() {
        let buf = buf_with(10, 2, &["tail", ""]);
        let rows = want_rows(&buf);
        assert_eq!(rows.len(), 2, "строк столько же, сколько ячеек по высоте");
        assert_eq!(rows[0], "tail", "хвостовые пробелы обрезаются");
        assert_eq!(rows[1], "");
    }

    /// Широкий символ занимает две ячейки, вторую терминал не печатает. Если
    /// идти по x единичкой, вторая ячейка даст пустой символ — и каждая строка
    /// с CJK разойдётся с `capture-pane` на ровном месте.
    #[test]
    fn t_want_rows_does_not_duplicate_the_right_half_of_a_wide_cell() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 6, 1));
        buf[(0, 0)].set_symbol("中");
        buf[(2, 0)] = Cell::from('a');
        assert_eq!(want_rows(&buf), vec!["中a"]);
    }

    /// Клетка, чья терминальная ширина расходится с суммой ширин своих
    /// скаляров, объявляет её диффу через `ForcedWidth` — и оракул обязан
    /// шагать по клеткам тем же числом. С наивным шагом по `UnicodeWidthStr`
    /// `कि` (сумма 2, сетка 1) проглатывает следующую клетку, и стенд рисует
    /// честный терминал «съевшим символ»: матрицы `अ+ा`/`आ+ी`/`कि` оставляли
    /// 46 ложных находок на кадр, одинаковых с обеими сторонами барьера.
    #[test]
    fn t_want_rows_steps_by_forced_width() {
        use ratatui::buffer::CellDiffOption;
        use std::num::NonZeroU16;
        let mut buf = Buffer::empty(Rect::new(0, 0, 6, 1));
        buf[(0, 0)]
            .set_symbol("\u{915}\u{93F}\u{200C}")
            .set_diff_option(CellDiffOption::ForcedWidth(NonZeroU16::new(1).unwrap()));
        buf[(1, 0)] = Cell::from('X');
        // Барьерный ZWNJ выпадает вместе с прочими нулевыми скалярами.
        assert_eq!(want_rows(&buf), vec!["\u{915}\u{93F}X"]);
    }

    /// `want_rows` сворачивает кластер в один скаляр, и позиция в такой строке
    /// перестаёт быть колонкой терминала: keycap `1`+U+FE0F+U+20E3 — один скаляр
    /// на ДВЕ колонки сетки. Без таблицы колонок отчёт подписывает «колонка 56»
    /// там, где клетка стоит в 58, а самопроверка стенда стирает хвост на
    /// клетку левее и возвращает его другой ширины — то есть рисует дыру сама.
    #[test]
    fn t_want_grid_maps_folded_scalars_to_terminal_columns() {
        use ratatui::buffer::CellDiffOption;
        use std::num::NonZeroU16;
        let mut buf = Buffer::empty(Rect::new(0, 0, 8, 2));
        for x in [0, 2] {
            buf[(x, 0)]
                .set_symbol("1\u{FE0F}\u{20E3}")
                .set_diff_option(CellDiffOption::ForcedWidth(NonZeroU16::new(2).unwrap()));
        }
        buf[(4, 0)] = Cell::from('A');
        buf[(6, 0)] = Cell::from('B');

        let rows = want_rows(&buf);
        assert_eq!(rows[0], "11A B", "кластер сворачивается в видимую базу");
        assert_eq!(
            want_grid(&buf)[0],
            vec![0, 2, 4, 5, 6],
            "колонки обязаны быть сеткой, а не индексами свёрнутой строки"
        );

        // Инвариант, на котором держится весь отчёт: у каждого скаляра
        // свёрнутой строки есть своя колонка — иначе любой «cN» адресует
        // экран мимо того места, где символ действительно нарисован.
        for (row, grid) in want_rows(&buf).iter().zip(want_grid(&buf)) {
            assert_eq!(
                row.chars().count(),
                grid.len(),
                "строка {row:?} и таблица колонок {grid:?} разъехались"
            );
        }
    }

    /// Хвостовые пробелы режутся и в строке, и в таблице — иначе инвариант
    /// длины breaks на каждой строке, у которой справа пустота (то есть почти
    /// на каждой).
    #[test]
    fn t_want_grid_trims_blanks_with_the_row() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 6, 1));
        buf[(0, 0)] = Cell::from('x');
        assert_eq!(want_rows(&buf), vec!["x"]);
        assert_eq!(want_grid(&buf), vec![vec![0u16]]);
    }

    #[test]
    fn t_normalize_crlf_and_trailing_blanks() {
        assert_eq!(normalize("a  \r\nb\t\r\n\r\n\r\n"), vec!["a", "b"]);
        assert_eq!(normalize(""), Vec::<String>::new());
    }

    /// Ячейка кластера занимает одну ячейку, а скаляров в ней может быть
    /// несколько: `♥`+U+FE0E, `ر`+U+064B, слово через ZWSP. `capture-pane`
    /// вправе вернуть наружу только базу — и это НЕ съеденный символ. Пока
    /// сравнение этого не знает, каждый вариационный селектор в корпусе
    /// записывается в отчёт как кража, а настоящие находки тонут в шуме.
    #[test]
    fn t_normalize_folds_a_cluster_to_its_visible_cells() {
        let ours = "♥\u{FE0E} привет\u{200D} мир\u{0301} \u{200B}";
        let theirs = "♥ привет мир";
        assert_eq!(
            normalize(ours),
            normalize(theirs),
            "нулевые по ширине скаляры ячеек не занимают — терминал вправе их не вернуть"
        );
    }

    /// Обратная сторона: нормализация не имеет права заглушить сдвиг. Если
    /// лишняя ячейка сдвинула строку и на её месте не стало рамки — это и есть
    /// та находка, ради которой оракул существует.
    #[test]
    fn t_normalize_still_sees_a_border_lost_to_a_shift() {
        assert_ne!(normalize("└──┘tail"), normalize(" ──┘tail"));
        assert_ne!(
            normalize("x♥\u{FE0E}tail"),
            normalize("x♥ ta il"),
            "перестановка символов — не кластер"
        );
    }

    /// Оракул сравнивает СЕТКУ, а сетка прокрученного назад экрана — это
    /// просмотр истории, а не тот кадр, что мы только что напечатали. Пока
    /// стенд этого не различает, прокрутка панели (коесо мыши ушло не нам, а
    /// эмулятору) даёт ровно те же «украденные хвосты», что и настоящий
    /// дефект, — и стенд начинает орать на собственный оракул.
    #[test]
    fn t_parse_pane_view_reads_a_live_grid() {
        // tmux 3.7 вне copy-mode вообще не определяет `scroll_position`:
        // ключ остаётся, значение пустое. Это живой кадр, а не «разбор не удался».
        let view = parse_pane_view("in_mode=0 scroll= geom=128x18").expect("ответ tmux разбирается");
        assert!(!view.in_mode);
        assert_eq!(view.scroll_position, 0);
        assert_eq!(view.geometry, (128, 18));
        assert!(!view.blinded(), "живая панель — сравнивать можно");
    }

    #[test]
    fn t_parse_pane_view_flags_a_grid_scrolled_back() {
        let view = parse_pane_view("in_mode=1 scroll=16 geom=128x18").expect("ответ tmux разбирается");
        assert_eq!(view.scroll_position, 16);
        assert!(
            view.blinded(),
            "16 строк над нижней границей — это просмотр истории, а не кадр"
        );
    }

    #[test]
    fn t_parse_pane_view_flags_copy_mode() {
        let view = parse_pane_view("in_mode=1 scroll= geom=88x24").expect("ответ tmux разбирается");
        assert!(view.in_mode);
        assert!(view.blinded());
        assert_eq!(view.geometry, (88, 24));
    }

    #[test]
    fn t_parse_pane_view_ignores_key_order_and_strays() {
        let view = parse_pane_view("geom=100x30 note=?? in_mode=0 scroll=3")
            .expect("ключи ищутся по имени, а не по позиции");
        assert_eq!(view.geometry, (100, 30));
        assert_eq!(view.scroll_position, 3);
        assert!(view.blinded());
    }

    /// На мусоре — `None`, а не дефолт: «не разобрали» и «панель живая» — разные
    /// ответы, и выдать второе за первое значит оглушить стенд.
    #[test]
    fn t_parse_pane_view_refuses_to_guess_on_junk() {
        assert!(parse_pane_view("").is_none());
        assert!(parse_pane_view("не tmux").is_none());
        assert!(parse_pane_view("in_mode=x scroll= geom=128x18").is_none());
        assert!(parse_pane_view("in_mode=0 geom=128").is_none(), "нет прокрутки");
        assert!(parse_pane_view("in_mode=0 scroll=").is_none(), "нет геометрии");
    }

    #[test]
    fn t_first_diff_reports_column_and_length_difference() {
        assert_eq!(first_diff("абвгд", "абвгд"), None);
        assert_eq!(first_diff("абвгд", "абвг"), Some(4), "съеден последний");
        assert_eq!(first_diff("абвгд", "абвхд"), Some(3), "сопоставка по символам");
        assert_eq!(first_diff("", "x"), Some(0));
    }

    /// Отчёт обязан указать колонку, где символ пропал, — это единственное, что
    /// потом можно сопоставить с кодом. Caret стоит на позиции символа в
    /// строке `want`, то есть со сдвигом на префикс `  want: `.
    #[test]
    fn t_describe_points_at_the_missing_column() {
        let report = describe(&["привет мир".to_string()], &["привет ми".to_string()], 5);
        assert!(report.contains("want: привет мир"), "{report}");
        assert!(report.contains("got : привет ми"), "{report}");
        let caret = report
            .lines()
            .find(|l| l.contains('^'))
            .unwrap_or_else(|| panic!("нет caret: {report}"));
        assert_eq!(
            caret.find('^'),
            Some("  want: ".len() + 9),
            "caret под пропавшим символом: {report}"
        );
    }

    /// Невидимые кодовые точки в отчёте обязаны быть ВИДИМЫ. Граница
    /// съеденного символа — самое вероятное место для zero-width space,
    /// combining mark или вариационного селектора, а на экране их нет по
    /// определению: без экранирования лог покажет две одинаковые строки и
    /// расхождение, которое невозможно объяснить.
    #[test]
    fn t_describe_shows_invisible_codepoints() {
        let want = vec!["абв\u{200b}гд".to_string()];
        let got = vec!["абвгд".to_string()];
        let report = describe(&want, &got, 5);
        assert!(
            report.contains(r"\u{200b}"),
            "невидимый символ должен быть виден в логе:\n{report}"
        );
    }

    /// Если невидимок нет, дублировать строки эскейпами не нужно: лог
    /// боевой сессии и так длинный.
    #[test]
    fn t_describe_omits_the_escaped_copy_when_nothing_is_hidden() {
        let report = describe(&["привет мир".to_string()], &["привет ми".to_string()], 5);
        assert!(
            !report.contains("?want:"),
            "обычный текст не надо плодить дважды:\n{report}"
        );
    }

    /// Координата в отчёте — позиция в СВЁРНУТОЙ строке, а не колонка
    /// терминала: за каждым keycap/VS16-кластером они расходятся ещё на
    /// клетку. Пока caret подписывался «колонкой», разбор лога отправлял к
    /// неверной клетке буфера (в стенде — «колонка 56» при клетке x=58).
    #[test]
    fn t_describe_does_not_call_a_folded_position_a_terminal_column() {
        let report = describe(&["привет мир".to_string()], &["привет ми".to_string()], 5);
        let caret = report
            .lines()
            .find(|l| l.contains('^'))
            .unwrap_or_else(|| panic!("нет caret: {report}"));
        assert!(caret.contains("позиция"), "координату надо звать позицией: {report}");
        assert!(!caret.contains("колонка"), "колонкой свёрнутую позицию звать нельзя: {report}");
    }

    #[test]
    fn t_describe_only_lists_rows_that_differ() {
        let want = vec!["одинаково".to_string(), "а".to_string()];
        let got = vec!["одинаково".to_string(), "б".to_string()];
        let report = describe(&want, &got, 5);
        assert!(!report.contains("одинаково"), "совпавшие строки не нужны: {report}");
        assert!(report.contains("строка 1"), "{report}");
    }

    #[test]
    fn t_checker_is_off_without_env_and_on_with_a_path() {
        let _env = crate::EnvGuard::lock();
        std::env::remove_var(ScreenChecker::ENV);
        assert!(!ScreenChecker::from_env().enabled(), "по умолчанию сверки нет");

        std::env::set_var(ScreenChecker::ENV, "");
        assert!(!ScreenChecker::from_env().enabled(), "пустое значение — тоже выключено");

        std::env::set_var(ScreenChecker::ENV, "/tmp/screen-check.log");
        let checker = ScreenChecker::from_env();
        assert!(checker.enabled(), "путь в переменной — включено");
        std::env::remove_var(ScreenChecker::ENV);
    }

    /// Расхождение, пережившее перезахваты, значит, что `previous` врал про
    /// экран: дифф, который считает ячейку совпавшей, молчит о ней до полной
    /// перерисовки — именно так дыра и жила, пока её не закрывало меню. Значит
    /// чекер обязан ТРЕБОВАТЬ полный кадр, а не только писать в лог, и делать
    /// это не чаще раза на откатку: незаметное нам расхождение иначе превратит
    /// интерфейс в стробоскоп.
    #[test]
    fn t_a_survived_mismatch_demands_a_full_repaint() {
        let checker = ScreenChecker::default();
        let t0 = Instant::now();
        assert!(checker.want_repaint(t0), "первое расхождение — полный кадр");
        assert!(
            !checker.want_repaint(t0 + Duration::from_millis(5)),
            "расхождение не ушло — перерисовку уже запрошено, второй кадр подряд гонять нельзя"
        );
        assert!(
            checker.want_repaint(t0 + REPAINT_COOLDOWN),
            "откатка кончилась, расхождение всё ещё есть — требуем кадр снова"
        );
    }

    /// Выключенный чекер не имеет права порождать процессы и вообще что-либо
    /// делать: он вызывается на каждом кадре боевого цикла.
    #[test]
    fn t_disabled_checker_does_nothing_and_costs_nothing() {
        let _env = crate::EnvGuard::lock();
        std::env::remove_var(ScreenChecker::ENV);
        let mut checker = ScreenChecker::from_env();
        checker.after_frame(&["что-то".to_string()], (80, 24), "кадр");
        assert_eq!(checker.mismatches(), 0);
        assert!(!checker.enabled());
    }

    /// Если оракул недоступен (нет tmux и нет kitty remote control), сверка
    /// обязана выключиться сама: иначе боевой цикл будет плодить process по
    /// захвату экрана на каждый кадр до конца сессии.
    #[test]
    fn t_checker_disables_itself_when_there_is_nothing_to_capture() {
        let _env = crate::EnvGuard::lock();
        let saved_pane = std::env::var("TMUX_PANE").ok();
        let saved_win = std::env::var("KITTY_WINDOW_ID").ok();
        std::env::remove_var("TMUX_PANE");
        std::env::remove_var("KITTY_WINDOW_ID");
        std::env::set_var(ScreenChecker::ENV, "/tmp/screen-check-test.log");

        let mut checker = ScreenChecker::from_env();
        assert!(checker.enabled());
        checker.after_frame(&["строка".to_string()], (80, 24), "кадр");
        assert!(
            !checker.enabled(),
            "оракула нет — чекер обязан отключиться, а не звать tmux каждый кадр"
        );

        match saved_pane {
            Some(v) => std::env::set_var("TMUX_PANE", v),
            None => std::env::remove_var("TMUX_PANE"),
        }
        match saved_win {
            Some(v) => std::env::set_var("KITTY_WINDOW_ID", v),
            None => std::env::remove_var("KITTY_WINDOW_ID"),
        }
        std::env::remove_var(ScreenChecker::ENV);
    }

    /// При разошедшихся размерах сверять нечего: стенд рисует шире панели,
    /// правый край обрезается, и собственная рассинхронизация размеров
    /// записывается в отчёт как украденный символ. Такой кадр надо промолчать.
    #[test]
    fn t_geometry_mismatch_is_not_reported_as_a_stolen_symbol() {
        let _env = crate::EnvGuard::lock();
        std::env::set_var(ScreenChecker::ENV, "/tmp/screen-check-test.log");
        let mut checker = ScreenChecker::from_env();
        // Заведомо невозможный размер кадра: панель tmux такого не вернёт ни при
        // каком окне, а значит расхождения быть не должно — только предупреждение.
        checker.after_frame(&vec!["x".to_string(); 300], (4000, 300), "кадр");
        assert_eq!(
            checker.mismatches(),
            0,
            "рассинхронизация размеров — не съеденный символ"
        );
        std::env::remove_var(ScreenChecker::ENV);
    }
}
