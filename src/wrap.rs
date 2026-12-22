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
//!
//! Мера одна на всё: и здесь, и в раскладчике ([`TermLines`]) — цена кластера
//! в сетке терминала ([`term_advance`]), а не сумма модельных ширин его
//! скаляров. Расхождение этих мер стоило дороже, чем можно подумать: буфер,
//! который шагает `unicode-width`, после кластера, за который терминал не
//! платит ([`extra`] — обратная сторона, переоценка), считает правую часть
//! строки стоящей не в той клетке; дифф сравнивает буфер с самим собой,
//! расхождения не видит и перестаёт писать хвост строки. Отсюда и «съеденный
//! последний символ» в сообщениях, где нет ничего особенного: сдвигает строку
//! знак в начале, страдает хвост. Запас до правого края, который здесь
//! держали раньше, таких строк не касался — он лишь отнимал колонки у
//! содержимого.

use ratatui::buffer::{Buffer, CellDiffOption, CellWidth};
use ratatui::layout::{Alignment, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span, StyledGrapheme};
use ratatui::widgets::Widget;
use std::borrow::Cow;
use std::num::NonZeroU16;
use unicode_width::UnicodeWidthChar;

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
        // Ширина берётся уже по согласованному написанию: иначе перенос
        // планирует одними клетками, а терминал рисует другими, и к правому
        // краю строки курсор приходит сугоном.
        let safe = agreed_symbol(g.symbol);
        let symbol: &str = &safe;
        if symbol.is_empty() {
            return;
        }
        let width = term_advance(symbol);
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
            self.gap.push_grapheme(symbol, g.style, width);
            return;
        }
        if width > max {
            // Графем шире самой панели не влезет ни в одну строку.
            return;
        }
        let overflow = self.row.width + self.gap.width + self.word.width + width > max;
        let word_full =
            !self.word.is_empty() && self.row.width + self.gap.width + self.word.width >= max;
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
        self.word.push_grapheme(symbol, g.style, width);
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

/// Скаляры, за которые в одиночку хотя бы один измеренный терминал платит
/// больше, чем `unicode-width` (на нём сидит ratatui). Значение — худшая из
/// замеренных ширин, а не «истина»: цель не угадать терминал, а не вынести
/// строку за край.
///
/// Замеры 2026-12: kitty (`wcswidth` по 887 скалярам корпуса), tmux — DSR
/// `ESC[6n` по 28 кластерам и зонд переноса строки (`src/bin/width-probe.rs`) на
/// 375 глифах. Одиночные индикаторы региона замерены выборочно (`U+1F1E9` и
/// ещё пять), правило ниже распространяет их на все `U+1F1E6..=U+1F1FF`.
const MEASURED_WIDER: &[(char, usize)] = &[
    ('\u{270C}', 2),  // ✌ мы 1, kitty 2, tmux 2
    ('\u{270D}', 2),  // ✍ то же
    ('\u{1F3CC}', 2), // 🏌 то же
    ('\u{302A}', 2),  // 〪 мы 0, kitty 2
    // Мягкий перенос: мы (ratatui) не платим ничего, tmux замерил одну клетку
    // — и в кириллическом теле платил по клетке за каждый из трёх. Без запаса
    // строка едет на три ячейки левее сетки, хвост (правая рамка) теряется.
    ('\u{00AD}', 1), // ­ мягкий перенос: мы 0, tmux 1
    ('\u{3164}', 2),  // hangul filler: мы 0, kitty 2
    ('\u{1161}', 1),  // ᅡ джаммо: мы 0, kitty 1
    ('\u{1162}', 1),  // ᅢ
    ('\u{11A8}', 1),  // ᆨ
    ('\u{11AB}', 1),  // ᆫ
    ('\u{FF9F}', 1),  // ￟ полуширинное джаммо
    ('\u{2630}', 2),  // ☰ мы 1, tmux 2 (kitty согласен с нами)
    ('\u{2631}', 2),  // ☱
    ('\u{2632}', 2),  // ☲ — весь блок триграмм 2630..2637, свип tmux 2026-12
    ('\u{2633}', 2),  // ☳
    ('\u{2634}', 2),  // ☴
    ('\u{2635}', 2),  // ☵
    ('\u{2636}', 2),  // ☶
    ('\u{2637}', 2),  // ☷
    ('\u{261D}', 2),  // ☝ указатель: мы 1, tmux 2
    ('\u{26F9}', 2),  // ⛹ жест: мы 1, tmux 2
    ('\u{268A}', 2),  // ⚊ игральные кости 268A..268F — те же 2 у tmux
    ('\u{268B}', 2),  // ⚋
    ('\u{268C}', 2),  // ⚌
    ('\u{268D}', 2),  // ⚍
    ('\u{268E}', 2),  // ⚎
    ('\u{268F}', 2),  // ⚏
    ('\u{31E4}', 2),  // ㇤ кидай: мы 1, tmux 2
    ('\u{31E5}', 2),  // ㇥
    // Malayalam bindusign и vedic угловой анусвара: свип tmux заплатил по
    // клетке, ratatui — ничего (оба Mn). Недооценка двигает хвост влево.
    ('\u{0D4E}', 1), // ഞ
    ('\u{A8FA}', 1), // ꣺
];

/// Ровные блоки из `MEASURED_WIDER`: свип прогнал их по точкам и ширины
/// оказались одинаковыми на всём диапазоне, заводить 64 строки незачем.
const MEASURED_WIDER_RANGES: &[(char, char, usize)] = &[
    ('\u{4DC0}', '\u{4DFF}', 2), // гексаграммы И-цзин: tmux платит 2 за каждую
];

// Тот же приём, что с MEASURED_NARROWER: таблицы ищутся на каждый единственный
// скаляр (то есть на каждый символ текста), поэтому копия с ключом-кодпоинтом
// сортируется на стадии компиляции, а промах мимо диапазона обеих таблиц
// (весь ASCII) выходит до поиска. Стабильная сортировка вставками на дублях
// сохраняет порядок объявления — семантику прежнего линейного find.
const WIDER_SORTED: [(u32, usize); MEASURED_WIDER.len()] = {
    let mut t = [(0u32, 0usize); MEASURED_WIDER.len()];
    let mut i = 0;
    while i < t.len() {
        t[i] = (MEASURED_WIDER[i].0 as u32, MEASURED_WIDER[i].1);
        i += 1;
    }
    let mut i = 1;
    while i < t.len() {
        let mut j = i;
        while j > 0 && t[j - 1].0 > t[j].0 {
            let x = t[j];
            t[j] = t[j - 1];
            t[j - 1] = x;
            j -= 1;
        }
        i += 1;
    }
    t
};

const WIDER_LO: u32 = {
    let mut m = u32::MAX;
    let mut i = 0;
    while i < MEASURED_WIDER.len() {
        let v = MEASURED_WIDER[i].0 as u32;
        if v < m {
            m = v;
        }
        i += 1;
    }
    let mut i = 0;
    while i < MEASURED_WIDER_RANGES.len() {
        let v = MEASURED_WIDER_RANGES[i].0 as u32;
        if v < m {
            m = v;
        }
        i += 1;
    }
    if m == u32::MAX {
        0
    } else {
        m
    }
};

const WIDER_HI: u32 = {
    let mut m = 0u32;
    let mut i = 0;
    while i < MEASURED_WIDER.len() {
        let v = MEASURED_WIDER[i].0 as u32;
        if v > m {
            m = v;
        }
        i += 1;
    }
    let mut i = 0;
    while i < MEASURED_WIDER_RANGES.len() {
        let v = MEASURED_WIDER_RANGES[i].1 as u32;
        if v > m {
            m = v;
        }
        i += 1;
    }
    m
};

/// Сколько ячеек сверх нашей модели стоит кластер в худшем из измеренных
/// терминалов. Ноль — обычному тексту запас не нужен вообще.
///
/// Учитывается только переоценка («терминал платит дороже нас»): недооценка
/// тоже есть (kitty местами платит *меньше* — деванагари, кхмер), но сдвигает
/// текст влево и за правый край не выносит, а запасом её не вылечить.
pub fn extra(cluster: &str) -> usize {
    let ours = cluster.cell_width() as usize;
    let mut worst = ours;
    // Всё считается одним проходом по скалярам без вектора на кластер:
    // `extra` бежит по каждому кластеру каждой измеряемой строки, а два
    // `Vec<char>` на кластер съедали шестую часть процессорного времени
    // клиента (`research/perf-plan.md`).
    let mut scalars = 0usize;
    let mut selectors = 0usize;
    let mut has_vs16 = false;
    let mut has_vs15 = false;
    let mut base_count = 0usize;
    let mut base: Option<char> = None;
    for c in cluster.chars() {
        scalars += 1;
        match c {
            '\u{FE0F}' => {
                has_vs16 = true;
                selectors += 1;
            }
            '\u{FE0E}' => {
                has_vs15 = true;
                selectors += 1;
            }
            _ => {
                base_count += 1;
                if base_count == 1 {
                    base = Some(c);
                }
            }
        }
    }

    if scalars > 0 && selectors == scalars {
        // Осиротевший селектор: у нас 0 ячеек, tmux ставит в каждый по одной.
        worst = worst.max(scalars);
    } else if has_vs16 {
        // VS16 на узкой базе: `A️` — мы 1 ячейка, tmux 2.
        worst = worst.max(2);
    } else if has_vs15 {
        // VS15 снимает ширину у нас, а tmux оставляет базе её эмодзи-ширину:
        // `⚡︎` — мы 1, tmux 2; `❤︎` — 1 у всех троих, отсюда разбор по базе.
        worst = worst.max(
            scalars_except_vs15(cluster)
                .map(|c| c.width().unwrap_or(0))
                .max()
                .unwrap_or(0),
        );
    }
    if let Some(scalar) = base.filter(|_| base_count == 1) {
        // Замеренная ширина относится к базе: VS15 терминал не уважает (`✌︎` —
        // те же 2 ячейки, что и без селектора), так что таблица смотрится и для
        // кластеров с селектором. Осиротевший селектор (base пуст) — не скаляр.
        // Одиночные индикаторы региона (половина флага): kitty платит 2.
        if matches!(scalar, '\u{1F1E6}'..='\u{1F1FF}') {
            worst = worst.max(2);
        }
        let cp = scalar as u32;
        if (WIDER_LO..=WIDER_HI).contains(&cp) {
            if let Ok(i) = WIDER_SORTED.binary_search_by_key(&cp, |entry| entry.0) {
                let mut first = i;
                while first > 0 && WIDER_SORTED[first - 1].0 == cp {
                    first -= 1;
                }
                worst = worst.max(WIDER_SORTED[first].1);
            }
            for &(lo, hi, w) in MEASURED_WIDER_RANGES {
                if lo <= scalar && scalar <= hi {
                    worst = worst.max(w);
                }
            }
        }
    }
    worst.saturating_sub(ours)
}

/// Скаляры кластера без VS15 — ширина базы под `⚡︎` считается по остальным.
fn scalars_except_vs15(cluster: &str) -> impl Iterator<Item = char> + '_ {
    cluster.chars().filter(|c| *c != '\u{FE0E}')
}

/// Написание кластера, ширину которого все измеренные терминалы видят как мы.
///
/// [`extra`] компенсирует перерасход запасом до правого края, но запас бессилен
/// при полной перерисовке строки: новый текст дифф пишет одним прогоном, и
/// каждая спорная клетка уводит курсор на ячейку правее. К концу строки её
/// последний символ — правая рамка — доезжает уже за экран, а `previous`
/// остаётся уверен, что там и так нужное: символ потерян навсегда. Согласование
/// по написанию убирает сам угон; теряется стиль написания (эмодзи/текст), а не
/// символ — в отличие от съеденного хвоста.
pub fn agreed_symbol(cluster: &str) -> Cow<'_, str> {
    agreed_from_extra(cluster, extra(cluster))
}

/// То же, что [`agreed_symbol`], но для вызывающего, который цену кластера
/// уже посчитал: `term_advance` спрашивает `extra` на каждом кластере, и
/// второй вызов внутри удваивал всю стоимость согласия.
fn agreed_from_extra(cluster: &str, extra_cost: usize) -> Cow<'_, str> {
    // Висячий связующий (U+200D) в конце кластера не соединяет уже ничего: за
    // ним идёт другая клетка. Терминал его молча проглотить не может — tmux
    // после связующего продолжает набирать составную клетку и следующую
    // эмодзи печатает внутри предыдущей (замер DSR 2026-12: `␣`+ZWJ — 1
    // ячейка, `␣`+ZWJ+`😀` — та же 1 вместо наших 3; на `A`+ZWJ+`B` гибнет
    // только эмодзи). Снятие меняет только написание: U+200D невидим, а клетка
    // возвращается к своей ширине.
    if cluster.ends_with('\u{200D}') {
        return Cow::Owned(agreed_symbol(cluster.trim_end_matches('\u{200D}')).into_owned());
    }
    if extra_cost == 0 {
        return Cow::Borrowed(cluster);
    }
    let bare: String = cluster
        .chars()
        .filter(|c| !matches!(c, '\u{FE0E}' | '\u{FE0F}'))
        .collect();
    if bare.is_empty() {
        // Осиротевшие селекторы: у нас 0 ячеек, tmux ставит по одной в каждый.
        return Cow::Borrowed("");
    }
    // Переписываем только там, где это действительно мирит модели: если спорна
    // сама база (`✌` — 1 у нас, 2 у обоих терминалов), селектор не при чём и
    // его снятие ничего не стоит, кроме испорченного написания.
    if bare != cluster && extra(&bare) == 0 {
        return Cow::Owned(bare);
    }
    // Спорна сама база. Одиночному скаляру можно дописать VS16 — письменную
    // форму «это эмодзи, две клетки», которую наша модель считает широкой:
    // `✌` → `✌️`. Замер (tmux и kitty DSR) подтверждает: обе формы стоят 2
    // ячейки, а селектор примиряет уже нашу ширину с их. Там, где VS16 ширину
    // меняет (`☰`) или, наоборот, портит согласованное (`🇩` — один индикатор
    // региона tmux рисует в 1 ячейку, а с VS16 берёт 2), условие ниже не
    // выполняется и кластер остаётся как есть.
    if bare.chars().count() == 1 {
        let widened = format!("{bare}\u{FE0F}");
        if extra(&widened) == 0 {
            return Cow::Owned(widened);
        }
    }
    Cow::Borrowed(cluster)
}

/// Снимает все U+200D из строки ДО раскладки; `None` — если связующих нет.
///
/// Чистая реплика на tmux 3.8 (байты из файла; прежние «замеры» bash-printf
/// ломали сам ZWJ и врали): `ESC[H` + текст + семейка `👩‍👩‍👧‍👦‍🐕` —
/// курсор НЕ сдвигается, в сетке не появляется ни одной клетки, хвост
/// последующих прогонов дописывается поверх ожиданий diff. kitty рисует ту же
/// байтовую последовательность настоящим склеенным глифом в 2 ячейки. Общую
/// цену этим байтовым рядом не имеет: спор убирается снятием связующего —
/// тогда пять самостоятельных эмодзи стоят по две ячейки в обоих терминалах,
/// а видимые глифы остаются теми же. Снятие согласуется с [`agreed_symbol`],
/// который так же снимает висячий связующий, но здесь режется и содержимое
/// кластеров: после нормализации кластеры пересобираются заново.
fn strip_joiners(line: &Line<'_>) -> Option<Line<'static>> {
    if !line.spans.iter().any(|s| s.content.contains('\u{200D}')) {
        return None;
    }
    let spans: Vec<Span<'static>> = line
        .spans
        .iter()
        .map(|s| Span::styled(s.content.replace('\u{200D}', ""), s.style))
        .collect();
    let mut out = Line::from(spans);
    if let Some(a) = line.alignment {
        out = out.alignment(a);
    }
    Some(out)
}

/// Переносит строки в `width` ячеек так, что ни одна выходящая строка не шире
/// `width` — в КОЛОНКАХ ТЕРМИНАЛА, а не в сумме модельных ширин кластеров
/// ([`term_advance`]). Пустая входная строка даёт ровно одну пустую, перенос
/// ищется по границам слов, слово длиннее строки режется по ячейкам.
///
/// Запас до правого края («вдруг терминал возьмёт сверх нашей модели»)
/// держали здесь ровно столько, сколько цена кластера была неизвестна: теперь
/// она посчитана для каждого кластера — и перерасход ([`extra`], и недоплата
/// входят в [`term_advance`]). Отнимать её ещё раз у ширины строки означало бы
/// выбрасывать содержимое, которое в панель уместилось глазами терминала.
pub fn wrap_lines(lines: &[Line<'_>], width: usize) -> Vec<Line<'static>> {
    let mut out = Vec::with_capacity(lines.len());
    let mut wrapper = Wrapper::default();
    for line in lines {
        let normalized = strip_joiners(line);
        let line = normalized.as_ref().unwrap_or(line);
        wrapper.begin_line();
        let max = width;
        for g in line.styled_graphemes(line.style) {
            wrapper.grapheme(&g, max);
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
/// переноса разошлись бы, а расхождение — это отрезанные строки.
pub fn wrapped_height(lines: &[Line<'_>], width: usize) -> usize {
    wrap_lines(lines, width).len()
}

/// Строки чата, разложенные по клеткам так, как их напечатает ТЕРМИНАЛ.
///
/// `Paragraph` расставляет кластеры, шагая на `cell_width()` — ширину по
/// `unicode-width`. Там, где измеренный терминал платит за кластер другую цену
/// ([`term_advance`]), правая часть строки уезжает в буфере относительно сетки
/// терминала; сам дифф этого не видит (он сравнивает буфер с самим собой) и
/// молча не досчитается последнего символа строки. Здесь и расстановка, и
/// перенос ([`wrap_lines`]) сидят на одной терминальной мере, а клетка
/// объявляет диффу ровно столько колонок, сколько заняла, — иначе шаг диффа
/// разойдётся с шагом терминала на той же самой клетке.
pub struct TermLines {
    lines: Vec<Line<'static>>,
    scroll: u16,
}

impl TermLines {
    pub fn new(lines: Vec<Line<'static>>) -> Self {
        // Тот же нормализатор, что и в [`wrap_lines`]: раскладка и прокрутка
        // считают одним переносом, иначе цена строки разъедется с тем, что
        // печатает клеточный проход.
        let lines = lines
            .into_iter()
            .map(|l| strip_joiners(&l).unwrap_or(l))
            .collect();
        Self { lines, scroll: 0 }
    }

    /// Сколько строк экрана отрезано сверху (прокрутка чата).
    pub fn scroll(mut self, rows: u16) -> Self {
        self.scroll = rows;
        self
    }
}

impl Widget for TermLines {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let mut skip = self.scroll;
        let mut y = area.top();
        for line in &self.lines {
            if skip > 0 {
                skip -= 1;
                continue;
            }
            if y >= area.bottom() {
                break;
            }
            paint_line(buf, area, y, line);
            y += 1;
        }
    }
}

/// Сколько ячеек сетки терминал тратит на один скаляр: измеренную цену, если
/// скаляр в таблице сужений ([`MEASURED_NARROWER`]), иначе модельную ширину.
fn grid_width(c: char) -> usize {
    match MEASURED_NARROWER
        .iter()
        .find(|(cp, _)| *cp == c as u32)
    {
        Some((_, w)) => *w,
        None => c.width().unwrap_or(0),
    }
}

/// На какие части терминал раскладывает кластер по клеткам сетки.
///
/// Замер (tmux 3.8, чистая реплика через файл байтов, 2026-12): кластер без
/// join-контекста терминал ХРАНИТ РАЗРЕЗАННЫМ по границам ширины-1 — `X र ् Y`
/// ложится в сетку как `X | र ् | Y`, и перезапись клетки `र ्` стирает `Y`.
/// Наша модель до этого замера паковала такую конъюнкцию в одну клетку с тенью
/// и при перерисовке писала теневой пробел поверх живого символа терминала —
/// отсюда «съеденный символ» в строках без единого спецсимвола и самопочинка
/// при закрытии перекрывающего меню (прямоугольная перерисовка совмещала
/// сетки заново). Теперь раскладка ставит ровно те же границы клеток, что и
/// терминал: новая клетка начинается там, где терминал потратил на скаляр
/// ячейку; нулевые знаки доклеиваются к текущей клетке, как в его сетке.
///
/// Join-контексты не режем: связующий (U+200D) и селекторы письменности
/// склеивают клетку для терминала, а бег индикаторов региона он собирает в
/// флаг. Разрез легален только если не меняет цену строки: части должны в
/// сумме стоить ровно `term_advance` кластера (на котором считает перенос),
/// иначе кластер остаётся целиком — перенос и раскладка не разъедутся.
pub fn display_parts(cluster: &str) -> Vec<Cow<'_, str>> {
    const WHOLE: [char; 3] = ['\u{200D}', '\u{FE0F}', '\u{FE0E}'];
    if cluster.contains(WHOLE)
        || cluster
            .chars()
            .all(|c| matches!(c, '\u{1F1E6}'..='\u{1F1FF}'))
    {
        return vec![Cow::Borrowed(cluster)];
    }
    let mut cuts: Vec<usize> = Vec::new();
    for (i, c) in cluster.char_indices() {
        if i > 0 && grid_width(c) >= 1 {
            cuts.push(i);
        }
    }
    if cuts.is_empty() {
        return vec![Cow::Borrowed(cluster)];
    }
    let mut bounds = Vec::with_capacity(cuts.len() + 1);
    bounds.push(0);
    bounds.extend(cuts);
    bounds.push(cluster.len());
    let parts: Vec<Cow<'_, str>> =
        bounds.windows(2).map(|w| Cow::Borrowed(&cluster[w[0]..w[1]])).collect();
    if parts.iter().map(|p| term_advance(p)).sum::<usize>() != term_advance(cluster) {
        return vec![Cow::Borrowed(cluster)];
    }
    parts
}

/// Клетка, записанная в поток целиком, не должна оставлять терминал в
/// состоянии «клетка ждёт продолжения». kitty композитный: он доклеивает
/// следующий базовый символ в последнюю клетку, если та кончается неоплаченным
/// знаком (`split_into_graphemes("र\u094d" + "र")` даёт одну графему, когда байты
/// идут подряд, — ровно то, что делает дифф, пишущий строку слева направо без
/// прыжка курсора). Наша разрезка при этом тратит две клетки на то, что kitty
/// положил в одну, и хвост строки уезжает влево: «съеденный» хвост в другую
/// сторону. Немой U+200C (ZWNJ) разрывает связь: kitty рисует клетки раздельно,
/// tmux приклеивает барьер в ту же клетку бесплатно (замеры: `कि X` был 2,
/// с барьером 3 — как и наша разрезка; одиночная матра с барьером стоит
/// лишнюю клетку, поэтому последний заряженный знак — пробел — барьера не
/// просит: висячий знак ему без разницы).
fn stream_barrier(symbol: Cow<'_, str>) -> Cow<'_, str> {
    let chars: Vec<char> = symbol.chars().collect();
    let Some(&last) = chars.last() else {
        return symbol;
    };
    if term_advance(&last.to_string()) == 0 && last != '\u{200c}' {
        let last_charged = chars
            .iter()
            .rev()
            .find(|c| term_advance(&c.to_string()) > 0)
            .copied()
            .unwrap_or(' ');
        if last_charged != ' ' {
            let mut guarded = symbol.into_owned();
            guarded.push('\u{200c}');
            return Cow::Owned(guarded);
        }
    }
    symbol
}

/// Набивает одну строку в ряд `y`, не выходя за `area`.
fn paint_line(buf: &mut Buffer, area: Rect, y: u16, line: &Line<'_>) {
    let width = line_cells(line) as u16;
    let mut x = match line.alignment {
        Some(Alignment::Center) => area.x + area.width.saturating_sub(width) / 2,
        Some(Alignment::Right) => area.x + area.width.saturating_sub(width),
        _ => area.x,
    };
    'clusters: for g in line.styled_graphemes(line.style) {
        for part in display_parts(g.symbol) {
            // Символ клетки = ровно те байты, которые терминал примет в эту
            // клетку: база части плюс приклеенные к ней нулевые знаки. Весь
            // кластер сюда писать нельзя — поток удвоит символы следующей
            // части, а терминал наберёт их в следующие же клетки. Барьер
            // дописывается сюда, а не в разрезку: в буфере клетка остаётся
            // своей ширины (немой хвост), а поток получает закрытую клетку.
            let symbol = stream_barrier(agreed_symbol(&part));
            if symbol.is_empty() {
                continue;
            }
            let advance = term_advance(&symbol) as u16;
            if advance == 0 {
                continue;
            }
            if x.saturating_add(advance) > area.right() {
                // До края не влезает: строку сюда положил переносчик, который
                // меряет теми же колонками, — значит это последний кластер.
                break 'clusters;
            }
            let cell = &mut buf[(x, y)];
            cell.set_symbol(&symbol).set_style(g.style);
            // Опция ставится только спорному кластеру: обычная клетка обязана
            // идти штатным путём диффа (там очистка тени широкого глифа и
            // принудительная перезапись, если предыдущий глиф был шире).
            if advance != symbol.cell_width() as u16 {
                if let Some(forced) = NonZeroU16::new(advance) {
                    cell.set_diff_option(CellDiffOption::ForcedWidth(forced));
                }
            }
            // Тень широкого кластера обязана быть пуста: в неё терминал поставил
            // свою половину глифа, а любая запись сюда означала бы пробел поверх
            // следующего символа (см. `shield_vs16_shadows`).
            for shadow in 1..advance {
                if let Some(cell) = buf.cell_mut((x + shadow, y)) {
                    cell.reset();
                }
            }
            x += advance;
        }
    }
}

/// Знак присоединения, после которого `unicode-width` обнуляет согласную:
/// UAX #11 объявляет подстрочную букву бесплатной. Измеренные терминалы этого
/// исключения не знают — `width-probe` (tmux 3.8, 2026-12) набил `ក្ខ` две
/// колонки там, где `str::cell_width` обещает одну.
///
/// Деванагари-вирáм (U+094D) в список не вошёл: там `cell_width` и так берёт с
/// базы полную клетку — `क्र`=2 и `क्र्र`=3 совпали с терминалом без надбавки.
/// Добавлять знак в список можно только по замеру `--probehex`.
const COENG: char = '\u{17d2}';

/// Сколько колонок терминал берет за согласную после коенги сверх оценки
/// `cell_width`. Коенга в конце кластера (подстрочной буквы нет) ни за что не
/// платит — за ней должен стоять именно скаляр.
fn coeng_debt(cluster: &str) -> usize {
    let mut debt = 0;
    let mut prev = None;
    for c in cluster.chars() {
        if prev == Some(COENG) {
            debt += c.width().unwrap_or(0);
        }
        prev = Some(c);
    }
    debt
}

/// Сколько ячеек кластер занимает в СЕТКЕ ТЕРМИНАЛА.
///
/// Это не сумма ширин его скаляров: [`str::cell_width`] (на нём сидит ratatui)
/// складывает ширины, а терминал набивает кластер в сетку по-своему — и по
/// замерам 2026-12 местами платит МЕНЬШЕ. Разница стоит не «лишнего пробела»:
/// буфер после такого кластера считает, что правая часть строки на ячейку
/// правее, чем она стоит в терминале, и следующие символы дифф пишет в те
/// клетки, куда терминал уже поставил предыдущие, — а последняя клетка строки
/// не пишется вовсе. Отсюда «съеденный последний символ» в строках, где сами
/// символы самые обычные: сдвигает строку знак в начале, страдает хвост.
///
/// [`extra`] считает перерасход («терминал берет дороже»), [`coeng_debt`] —
/// недооценку, которую таблица Unicode делает молча, эта функция — итоговую
/// цену кластера со всех сторон, на ней должны сидеть и перенос, и расстановка
/// клеток.
pub fn term_advance(cluster: &str) -> usize {
    let extra_cost = extra(cluster);
    let agreed = agreed_from_extra(cluster, extra_cost);
    // Если кластер переписан, цену берём уже с новой написанной формы;
    // совпало с исходной — extra для неё известен заранее.
    let extra_cost = if &*agreed == cluster {
        extra_cost
    } else {
        extra(&agreed)
    };
    let ours = agreed.cell_width() as usize;
    ours + extra_cost + coeng_debt(&agreed) - narrowing(&agreed)
}

/// Сколько колонок терминала стоит строка — та же мера, которой её набивает
/// [`TermLines`], а не сумма модельных ширин кластеров.
pub fn line_cells(line: &Line<'_>) -> usize {
    line.styled_graphemes(line.style)
        .map(|g| term_advance(g.symbol))
        .sum()
}

/// Кодовые точки, за которые измеренный терминал платит меньше, чем
/// [`str::cell_width`] — то есть доклеивает знак к базовой клетке, не тратя
/// своей. Пары (кодовая точка, ширина терминала). Замеры 2026-12: tmux 3.8
/// (зонд переноса строки, `src/bin/width-probe.rs --sweep` по блокам
/// соединяющихся знаков, 2239 скаляров) и kitty 0.51 (`wcswidth`); в таблицу
/// вошли только те 197 точек, где оба измеренных терминала согласны.
const MEASURED_NARROWER: &[(u32, usize)] = &[
    // арабские префиксные знаки (Cf): перед числом или цифатой
    (0x0600, 0),
    (0x0601, 0),
    (0x0602, 0),
    (0x0603, 0),
    (0x0604, 0),
    // деванагари: висарга и интерлинейные гласные
    (0x0903, 0),
    (0x093B, 0),
    (0x093E, 0),
    (0x093F, 0),
    (0x0940, 0),
    (0x0949, 0),
    (0x094A, 0),
    (0x094B, 0),
    (0x094C, 0),
    (0x094E, 0),
    (0x094F, 0),
    // бенгали
    (0x0982, 0),
    (0x0983, 0),
    (0x09BF, 0),
    (0x09C0, 0),
    (0x09C7, 0),
    (0x09C8, 0),
    (0x09CB, 0),
    (0x09CC, 0),
    // гурмукхи
    (0x0A03, 0),
    (0x0A3E, 0),
    (0x0A3F, 0),
    (0x0A40, 0),
    // гуджарати
    (0x0A83, 0),
    (0x0ABE, 0),
    (0x0ABF, 0),
    (0x0AC0, 0),
    (0x0AC9, 0),
    (0x0ACB, 0),
    (0x0ACC, 0),
    // ория
    (0x0B02, 0),
    (0x0B03, 0),
    (0x0B40, 0),
    (0x0B47, 0),
    (0x0B48, 0),
    (0x0B4B, 0),
    (0x0B4C, 0),
    // тамильское письмо
    (0x0BBF, 0),
    (0x0BC1, 0),
    (0x0BC2, 0),
    (0x0BC6, 0),
    (0x0BC7, 0),
    (0x0BC8, 0),
    (0x0BCA, 0),
    (0x0BCB, 0),
    (0x0BCC, 0),
    // телугу
    (0x0C01, 0),
    (0x0C02, 0),
    (0x0C03, 0),
    (0x0C41, 0),
    (0x0C42, 0),
    (0x0C43, 0),
    (0x0C44, 0),
    // каннада
    (0x0C82, 0),
    (0x0C83, 0),
    (0x0CBE, 0),
    (0x0CC1, 0),
    (0x0CC3, 0),
    (0x0CC4, 0),
    (0x0CF3, 0),
    // малаялам
    (0x0D02, 0),
    (0x0D03, 0),
    (0x0D3F, 0),
    (0x0D40, 0),
    (0x0D46, 0),
    (0x0D47, 0),
    (0x0D48, 0),
    (0x0D4A, 0),
    (0x0D4B, 0),
    (0x0D4C, 0),
    // сингальское письмо
    (0x0D82, 0),
    (0x0D83, 0),
    (0x0DD0, 0),
    (0x0DD1, 0),
    (0x0DD8, 0),
    (0x0DD9, 0),
    (0x0DDA, 0),
    (0x0DDB, 0),
    (0x0DDC, 0),
    (0x0DDD, 0),
    (0x0DDE, 0),
    (0x0DF2, 0),
    (0x0DF3, 0),
    // тибетское письмо
    (0x0F3E, 0),
    (0x0F3F, 0),
    (0x0F7F, 0),
    // мьянма
    (0x102B, 0),
    (0x102C, 0),
    (0x1031, 0),
    (0x1038, 0),
    (0x103B, 0),
    (0x103C, 0),
    (0x1056, 0),
    (0x1057, 0),
    (0x1062, 0),
    (0x1063, 0),
    (0x1064, 0),
    (0x1067, 0),
    (0x1068, 0),
    (0x1069, 0),
    (0x106A, 0),
    (0x106B, 0),
    (0x106C, 0),
    (0x106D, 0),
    (0x1083, 0),
    (0x1084, 0),
    (0x1087, 0),
    (0x1088, 0),
    (0x1089, 0),
    (0x108A, 0),
    (0x108B, 0),
    (0x108C, 0),
    (0x108F, 0),
    (0x109A, 0),
    (0x109B, 0),
    (0x109C, 0),
    // кхмерские знаки
    (0x17B6, 0),
    (0x17BE, 0),
    (0x17BF, 0),
    (0x17C0, 0),
    (0x17C1, 0),
    (0x17C2, 0),
    (0x17C3, 0),
    (0x17C4, 0),
    (0x17C5, 0),
    (0x17C7, 0),
    (0x17C8, 0),
    // шан, тай-тхам, бали, сунда, лепча, ведические расширения
    (0x1930, 0),
    (0x1931, 0),
    (0x1933, 0),
    (0x1934, 0),
    (0x1935, 0),
    (0x1936, 0),
    (0x1937, 0),
    (0x1938, 0),
    (0x1A19, 0),
    (0x1A1A, 0),
    (0x1ACF, 0),
    (0x1AD0, 0),
    (0x1AD1, 0),
    (0x1AD2, 0),
    (0x1AD3, 0),
    (0x1AD4, 0),
    (0x1AD5, 0),
    (0x1AD6, 0),
    (0x1AD7, 0),
    (0x1AD8, 0),
    (0x1AD9, 0),
    (0x1ADA, 0),
    (0x1ADB, 0),
    (0x1ADC, 0),
    (0x1ADD, 0),
    (0x1AE0, 0),
    (0x1AE1, 0),
    (0x1AE2, 0),
    (0x1AE3, 0),
    (0x1AE4, 0),
    (0x1AE5, 0),
    (0x1AE6, 0),
    (0x1AE7, 0),
    (0x1AE8, 0),
    (0x1AE9, 0),
    (0x1AEA, 0),
    (0x1AEB, 0),
    (0x1B04, 0),
    (0x1B3E, 0),
    (0x1B3F, 0),
    (0x1B40, 0),
    (0x1B41, 0),
    (0x1B44, 0),
    (0x1B82, 0),
    (0x1BA1, 0),
    (0x1BA6, 0),
    (0x1BA7, 0),
    (0x1BAA, 0),
    (0x1BE7, 0),
    (0x1BEA, 0),
    (0x1BEB, 0),
    (0x1BEC, 0),
    (0x1BEE, 0),
    (0x1BF2, 0),
    (0x1BF3, 0),
    (0x1C24, 0),
    (0x1C25, 0),
    (0x1C26, 0),
    (0x1C27, 0),
    (0x1C28, 0),
    (0x1C29, 0),
    (0x1C2A, 0),
    (0x1C2B, 0),
    (0x1C34, 0),
    (0x1C35, 0),
    // Расширенный свип tmux 2026-12: пробник мерит теперь и нулевые скаляры
    // (старый фильтр `width == Some(1)` их отрезал, и они не были измерены
    // ни разу). Всё, что tmux приклеил к базе за 0 ячеек, — сюда.
    (0x05C8, 0),
    (0x05C9, 0),
    (0x06DD, 0),
    (0x0B53, 0),
    (0x0B54, 0),
    (0x1715, 0),
    (0x1734, 0),
    (0x1ADE, 0),
    (0x1ADF, 0),
    (0x1AEC, 0),
    (0x1AED, 0),
    (0x1AEE, 0),
    (0x1AEF, 0),
    (0x1AF0, 0),
    (0x1CE1, 0),
    (0x1CF7, 0),
    (0x2028, 0),
    (0x2029, 0),
    (0x2D7F, 0),
    (0xA952, 0),
    (0xA953, 0),
    (0xA9C0, 0),
    (0xABEC, 0),
    // U+FFFB (INTERLINEAR ANNOTATION ANCHOR): tmux приклеил к базе за 0 ячеек,
    // ratatui выставил единицу — тело currency-nf (FFFB..FFE5) измерялось 15
    // против наших 16, ровно на одну FFFB.
    (0xFFFB, 0),
];

/// На сколько ячеек наша модель дороже терминальной сетки.
fn narrowing(cluster: &str) -> usize {
    cluster.chars().map(narrowing_delta).sum()
}

// Исходная таблица сгруппирована по скриптам — для чтения человеком.
// Бинарный поиск требует порядка, а правка вручную порядка не гарантирует,
// поэтому копия сортируется на стадии компиляции. Сортировка вставками
// стабильна: при дублях сохраняется порядок объявления — тот же, что
// выбирал прежний линейный `.find()`.
const NARROWER_SORTED: [(u32, usize); MEASURED_NARROWER.len()] = {
    let mut t = [(0u32, 0usize); MEASURED_NARROWER.len()];
    let mut i = 0;
    while i < t.len() {
        t[i] = MEASURED_NARROWER[i];
        i += 1;
    }
    let mut i = 1;
    while i < t.len() {
        let mut j = i;
        while j > 0 && t[j - 1].0 > t[j].0 {
            let x = t[j];
            t[j] = t[j - 1];
            t[j - 1] = x;
            j -= 1;
        }
        i += 1;
    }
    t
};

// Границы таблицы: промах мимо диапазона (весь ASCII, кириллица, эмодзи)
// обязан заканчиваться до поиска.
const NARROWER_FIRST: u32 = NARROWER_SORTED[0].0;
const NARROWER_LAST: u32 = NARROWER_SORTED[NARROWER_SORTED.len() - 1].0;

/// Дельта на один символ. `narrowing` зовётся на каждый кластер каждой
/// измеряемой строки, поэтому таблица ищется логарифмически, а не линейным
/// сканом: прежний `.find()` на каждом символе съедал ~15 % CPU клиента
/// (`research/perf-plan.md`).
fn narrowing_delta(c: char) -> usize {
    let cp = c as u32;
    if !(NARROWER_FIRST..=NARROWER_LAST).contains(&cp) {
        return 0;
    }
    let mut i = match NARROWER_SORTED.binary_search_by_key(&cp, |entry| entry.0) {
        Ok(i) => i,
        Err(_) => return 0,
    };
    // На дублях линейный скан брал первое вхождение — берём и мы.
    while i > 0 && NARROWER_SORTED[i - 1].0 == cp {
        i -= 1;
    }
    c.width().unwrap_or(0).saturating_sub(NARROWER_SORTED[i].1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_harness::*;
    use ratatui::widgets::{Paragraph, Wrap};

    /// Строки, нарезанные нашим переносчиком и набитые в буфер нашим
    /// раскладчиком — то есть ровно то, что увидит сетка терминала.
    fn rows(lines: &[Line<'_>], width: u16) -> Vec<String> {
        rows_rendered(TermLines::new(wrap_lines(lines, width as usize)), width)
    }

    /// Замер tmux 3.8 (`width-probe --probehex`, 2026-12): кластер, склеенный
    /// не связующим, а знаком присоединения (кхмерская коенг U+17D2), платит за
    /// каждую базу СВОЕЙ клеткой. `unicode-width` знает про коенгу исключение
    /// UAX #11 и обнуляет согласную после неё, терминал — нет: `ក្ខ` он набил в
    /// 2 колонки там, где таблица обещала 1, и правый край строки уехал за
    /// экран («съеденный» хвост в `combining/lao-khmer`).
    #[test]
    fn t_glued_cluster_without_joiner_pays_for_every_base() {
        assert_eq!(term_advance("\u{1780}\u{17d2}\u{1781}"), 2);
        assert_eq!(term_advance("\u{1780}\u{17d2}\u{1781}\u{17c1}"), 2);
        assert_eq!(term_advance("\u{1780}\u{17d2}\u{1781}\u{17be}"), 2);
        assert_eq!(
            term_advance("\u{1780}\u{17d2}\u{1781}\u{17c1}\u{1781}\u{17c1}"),
            3
        );
        // Коенга без подстрочной буквы (знак повис в конце кластера) платит
        // ровно за свою базу — наивный «+клетка за каждую коенгу» тут бы
        // пересчитал.
        assert_eq!(term_advance("\u{1780}\u{17d2}"), 1);
        // Разрез обязан идти по тем же границам, что у терминала: части
        // `ក្ | ខេ` стоят по клетке и в сумме отдают цену целого кластера.
        assert_eq!(
            display_parts("\u{1780}\u{17d2}\u{1781}\u{17c1}")
                .iter()
                .map(|p| term_advance(p))
                .sum::<usize>(),
            term_advance("\u{1780}\u{17d2}\u{1781}\u{17c1}")
        );
        // То же тело целиком (combining/lao-khmer): tmux набил 6 колонок.
        assert_eq!(
            line_cells(&Line::from(
                "\u{e81}\u{eb1}\u{e99}\u{eb2} \u{1780}\u{17d2}\u{1781}\u{17c1}"
            )),
            6
        );
        // Экономия narrowing остаётся в силе там, где база за знак заплатила.
        assert_eq!(term_advance("\u{1781}\u{17c1}"), 1);
        assert_eq!(term_advance("\u{915}\u{93f}\u{930}\u{94d}\u{930}\u{93c}"), 3);
        assert_eq!(term_advance("\u{915}\u{93f}"), 1);
        // Вирáм деванагари такой уценки не делает: база и так платит клетку.
        assert_eq!(term_advance("\u{915}\u{94d}\u{930}"), 2);
        assert_eq!(term_advance("\u{915}\u{94d}\u{930}\u{94d}\u{930}"), 3);
        // Эмодзи-правила `cell_width` (keycap и флаг — по две клетки) не теряются.
        assert_eq!(term_advance("\u{31}\u{fe0f}\u{20e3}"), 2);
        assert_eq!(term_advance("\u{1f1f7}\u{1f1fa}"), 2);
    }

    /// Связующий U+200D склеивает базы по-настоящему: терминал набивает всю
    /// связку в одну клетку, и тут `cell_width` прав. В живом пути U+200D
    /// снимает `strip_joiners` ещё до раскладки, так что это страховка самого
    /// правила, а не рабочий маршрут.
    #[test]
    fn t_joiner_cluster_stays_a_single_cell() {
        assert_eq!(term_advance("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}"), 2);
    }

    fn render_rows<'a>(paragraph: &Paragraph<'a>, width: u16) -> Vec<String> {
        rows_rendered(paragraph, width)
    }

    /// Что нарисует виджет: содержимое строк без пробелов. Широкая вершина
    /// занимает две ячейки, а раскладчик чистит только первую, вторая остаётся
    /// пробелом буфера — по сырым ячейкам строки не сравнить.
    fn rows_rendered<W: Widget>(widget: W, width: u16) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(width, 200)).unwrap();
        terminal
            .draw(|f| f.render_widget(widget, Rect::new(0, 0, width, 200)))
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

    /// Сколько ячеек съест строка у ТЕРМИНАЛА, а не у нашей модели: ширина
    /// кластера по нашей таблице плюс замеренная переоценка.
    fn terminal_cells(line: &Line<'_>) -> usize {
        line.styled_graphemes(Span::default().style)
            .map(|g| g.symbol.cell_width() as usize + extra(g.symbol))
            .sum()
    }

    /// Не пустые клетки нулевой строки: (колонка, символ). Нужен там, где
    /// важно НЕ «что видно глазами», а какие байты лежат в какой КЛЕТКЕ —
    /// именно клетка, а не строка, диктует, куда дифф напишет следующий кадр.
    fn row_cells(body: &str, width: u16) -> Vec<(u16, String)> {
        let mut terminal = Terminal::new(TestBackend::new(width, 3)).unwrap();
        let widget = TermLines::new(wrap_lines(&text(body), width as usize));
        terminal
            .draw(|f| f.render_widget(widget, Rect::new(0, 0, width, 3)))
            .unwrap();
        let buf = terminal.backend().buffer();
        let mut out = Vec::new();
        for x in 0..width {
            let sym = buf[(x, 0)].symbol();
            if !sym.is_empty() && sym != " " {
                out.push((x, sym.to_string()));
            }
        }
        out
    }

    /// Терминал режет входящий поток по границам width-1: `र` + ` virama` + `र`
    /// — это ДВЕ клетки (`र्` и `र`), а не одна с тенью. Замер 2026-12
    /// (`split-test.sh` в панели tmux): перезапись клетки после `र ् Y` стирает
    /// `Y`, то есть `Y` лежит в своей клетке. Пока модель пакует такую цепочку
    /// в одну клетку, её теневой пробел диффом пишется ПОВЕРХ живого символа
    /// терминала — это и есть «съеденный последний символ».
    #[test]
    fn t_unjoined_cluster_is_split_where_the_terminal_splits_it() {
        let body = "a\u{200c}b\u{200c}c \u{915}\u{93f}\u{930}\u{200c}\u{930}\u{94d}\u{930} tail";
        let got: Vec<(u16, String)> = row_cells(body, 40);
        let want: Vec<(u16, String)> = [
            (0u16, "a\u{200c}"),
            (1, "b\u{200c}"),
            (2, "c"),
            (4, "\u{915}\u{93f}\u{200c}"),
            (5, "\u{930}\u{200c}"),
            (6, "\u{930}\u{94d}\u{200c}"),
            (7, "\u{930}"),
            (9, "t"),
            (10, "a"),
            (11, "i"),
            (12, "l"),
        ]
        .into_iter()
        .map(|(x, s)| (x, s.to_string()))
        .collect();
        assert_eq!(
            got.iter()
                .map(|(x, s)| (*x, s.as_str()))
                .collect::<Vec<_>>(),
            want.iter()
                .map(|(x, s)| (*x, s.as_str()))
                .collect::<Vec<_>>(),
            "конъюнкция без join-символа обязана лежать в клетках так же, как её нарезал терминал"
        );
        // Суммарная ширина строки от разрезки не меняется — перенос не едет.
        assert_eq!(
            line_cells(&Line::from(body.to_string())),
            13,
            "разрезанные клетки не берут ни одной лишней колонки"
        );
    }

    /// Напечатанная клетка не оставляет терминал в состоянии «ждём
    /// продолжения». kitty (0.51.1, `split_into_graphemes`) доклеивает
    /// следующий базовый символ в незавершённую клетку, если байты идут подряд
    /// (`"र\u094d" + "र"` = одна графема w=1) — а дифф пишет именно подряд.
    /// tmux (`DSR` в живой панели) клетки держит раздельно. Замеры: конъюнкция
    /// `X कि YZ` в tmux = 4 клетки (наша разрезка), а `X र् र YZ` в kitty без
    /// барьера схлопывается в 3; с U+200C kitty даёт 2 самостоятельные клетки,
    /// а tmux приклеивает барьер бесплатно (5 = базовые 4 + 0). Исключение —
    /// хвост после пробела: там барьер стоит колонки (`A ␣ी ZWNJ B` = 4
    /// против 3), а склейке и так не от кого брать.
    #[test]
    fn t_printed_cell_with_open_tail_gets_stream_barrier() {
        let body = "X\u{930}\u{94d}\u{930} tail";
        let painted = row_cells(body, 40);
        let syms: Vec<&str> = painted.iter().map(|(_, s)| s.as_str()).collect();
        assert_eq!(syms[0], "X");
        assert_eq!(
            syms[1],
            "\u{930}\u{94d}\u{200c}",
            "клетка, кончающаяся висячим знаком, закрыта барьером: {syms:?}"
        );
        assert_eq!(syms[2], "\u{930}", "следующая база — своя клетка");
        assert_eq!(
            syms.get(3).copied(),
            Some("t"),
            "хвост строки на своей колонке, не сдвинут: {syms:?}"
        );
        assert_eq!(
            line_cells(&Line::from(body.to_string())),
            8,
            "немой барьер не стоит ни одной колонки"
        );
        // Хвост после пробела: барьер не ставим — он там стоит колонки.
        let orphan = row_cells("A \u{940}B", 40);
        let osyms: Vec<&str> = orphan.iter().map(|(_, s)| s.as_str()).collect();
        assert_eq!(osyms[0], "A");
        assert_eq!(
            osyms[1],
            " \u{940}",
            "матра при пробеле без барьера (иначе tmux съест колонку): {osyms:?}"
        );
        assert_eq!(osyms[2], "B");
        // Чистая латинь вообще не обрастает барьерами.
        let plain = row_cells("hello world", 40);
        assert!(
            plain.iter().all(|(_, s)| !s.contains('\u{200c}')),
            "латинь без сервисного хвоста: {plain:?}"
        );
    }

    /// Join-контексты трогать нельзя: `strip_joiners` снимает ZWJ сам (иначе
    /// tmux набирает составную клетку поверх следующей эмодзи), а расклейка не
    /// должна сожрать ни одной колонки — каждая половинка остаётся при своих
    /// двух ячейках.
    #[test]
    fn t_joiner_stripping_keeps_each_pictograph_whole() {
        let body = "a \u{1F469}\u{200D}\u{1F4BB} b";
        let painted = row_cells(body, 40);
        let syms: Vec<&str> = painted.iter().map(|(_, s)| s.as_str()).collect();
        assert!(
            syms.contains(&"\u{1F469}"),
            "женщина осталась целым глифом: {syms:?}"
        );
        assert!(
            syms.contains(&"\u{1F4BB}"),
            "ноутбук остался целым глифом: {syms:?}"
        );
        assert_eq!(
            painted.iter().map(|(x, _)| *x).collect::<Vec<_>>(),
            vec![0, 2, 4, 7],
            "каждая эмодзи заняла ровно свои две ячейки, хвост на месте"
        );
    }

    /// Запас платит ровно тот кластер, который расходится с терминалом, и
    /// только за свою переоценку. Положительные случаи — измерены, отрицательные
    /// важнее положительных: это ширина, которую мы отдали бы зря.
    #[test]
    fn t_extra_is_the_measured_overcharge_of_a_cluster() {
        assert_eq!(extra("a"), 0, "обычная буква ничего не платит");
        assert_eq!(extra("привет"), 0, "кириллица — тоже");
        assert_eq!(extra("\u{270C}"), 1, "✌: мы 1, kitty и tmux 2");
        assert_eq!(extra("\u{270D}"), 1, "✍: то же");
        assert_eq!(
            extra("\u{26A1}\u{FE0E}"),
            1,
            "⚡︎: VS15 снимает ширину у нас, не в tmux"
        );
        assert_eq!(extra("\u{2764}\u{FE0E}"), 0, "❤︎: здесь все трое согласны");
        assert_eq!(extra("A\u{FE0F}"), 1, "A️: VS16 на узкой базе, tmux 2");
        assert_eq!(extra("\u{1F1EC}"), 1, "одинокий индикатор региона: kitty 2");
        assert_eq!(
            extra("\u{1F1EC}\u{1F1E7}"),
            0,
            "пара индикаторов — 2 ячейки у всех"
        );
        assert_eq!(extra("\u{270C}\u{FE0F}"), 0, "✌️ уже стоит 2 и у нас");
        assert_eq!(
            extra("\u{1F469}\u{200D}\u{1F469}\u{200D}\u{1F467}"),
            0,
            "семья через ZWJ — 2 ячейки у всех троих"
        );
        assert_eq!(
            extra("\u{FE0F}"),
            1,
            "осиротевший VS16: tmux ставит в него 1"
        );
    }

    /// Цена кластера в СЕТКЕ ТЕРМИНАЛА, а не сумма ширин его скаляров.
    ///
    /// Замеры 2026-12 независимо в двух терминалах: tmux 3.8 — зонд переноса
    /// строки (`src/bin/width-probe.rs`), kitty 0.51 — её собственный
    /// `wcswidth`. Обе меры сходятся: интерлинейные гласные индийских скриптов
    /// (`Mc`) и тибетские знаки терминал доклеивает к базовой клетке бесплатно,
    /// а `unicode-width` берёт за каждый по ячейке. Пока раскладка планирует
    /// строку модельной шириной, всё после такого кластера стоит в буфере
    /// правее, чем в терминале, и хвост строки не дописывается.
    #[test]
    fn t_the_price_of_a_cluster_is_what_the_terminal_pays() {
        assert_eq!(term_advance("a"), 1, "обычная буква");
        assert_eq!(term_advance("привет"), 6, "кириллица — по ячейке за букву");
        assert_eq!(
            term_advance("\u{4F60}"),
            2,
            "иероглиф: и мы 2, и терминал 2"
        );
        assert_eq!(
            term_advance("\u{0915}\u{093F}"),
            1,
            "कि: модель 2, tmux 1, kitty 1"
        );
        assert_eq!(
            term_advance("\u{0930}\u{094D}\u{092E}\u{093E}"),
            2,
            "र्मा: модель 3, терминал 2"
        );
        assert_eq!(
            term_advance("\u{0F68}\u{0F7F}"),
            1,
            "ཨཿ: модель 2, tmux 1, kitty 1"
        );
        assert_eq!(
            term_advance("\u{17B6}\u{17C6}"),
            0,
            "ំ: модель 1, терминал 0 (обa знака доклеиваются в предыдущую клетку)"
        );
        assert_eq!(
            term_advance("\u{2630}"),
            2,
            "☰: переоценку никто не отменял"
        );
        assert_eq!(term_advance("\u{1F600}"), 2, "😀 — две клетки у всех");
    }

    /// Блоки, которые tmux замерил дороже нашей модели, но в `MEASURED_WIDER`
    /// они не попали: триграммы `U+2630..=U+2637` (в таблице лежат только
    /// четыре из восьми), игральные кости `U+268A..=U+268F`, указатель
    /// `U+261D`, жест `U+26F9`, китайские транслитерации `U+31E4`/`U+31E5` и
    /// весь блок гексаграмм `U+4DC0..=U+4DFF`. Замеры 2026-12
    /// (`width-probe --sweep`, оракул переноса): tmux платит за каждый две
    /// ячейки, `unicode-width` — одну. недооценка стоит строку вправо: хвост
    /// уезжает на рамку, а `previous` уверен, что там всё на месте — ровно
    /// «съеденный символ» с обратной стороны сдвига.
    #[test]
    fn t_every_scalar_tmux_measured_twice_charges_two_cells() {
        let mut points: Vec<u32> = (0x2630..=0x2637).chain(0x268A..=0x268F).collect();
        points.extend([0x261D, 0x26F9, 0x31E4, 0x31E5]);
        points.extend(0x4DC0..=0x4DFF);
        for cp in points {
            let cluster = char::from_u32(cp).unwrap().to_string();
            assert_eq!(term_advance(&cluster), 2, "U+{cp:04X}: tmux платит 2");
        }
    }

    /// Свип 2026-12 мёрил не только одиночные скаляры, но и тела корпусных
    /// кейсов целиком (`case_probes`). Оракул переноса отдал цену семи телам;
    /// два расхождения в них настоящие — U+00AD tmux оценил в клетку (у нас
    /// было 0), U+FFFB — в ноль (у нас была клетка). Третье («überstraße٩e»)
    /// оказалось артефактом оракула: заполнитель считается по букве `A`, а
    /// `A` стояла в самом теле — цена вышла на клетку меньше; оракул
    /// исправлен, ожидание здесь — уже исправленный замер. Остальные тела
    /// (девагари, тибетское, ZWNJ) сошлись сразу — tmux режет их кластеры
    /// нашей же графемной моделью, граница клетки не расходится. Тест держит
    /// тела на измеренной цене; разбивка — та же, что у [`TermLines`].
    #[test]
    fn t_case_bodies_charge_measured_grid_cells() {
        fn body(cps: &[u32]) -> String {
            cps.iter().map(|&cp| char::from_u32(cp).unwrap()).collect()
        }
        const CASES: &[(&[u32], usize)] = &[
            // कि रऱ क्षर्मा (devanagari-nfd, состыкованное тело)
            (&[0x0915, 0x093F, 0x0930, 0x094D, 0x0930, 0x093C, 0x0020, 0x0915, 0x094D, 0x0937, 0x0930, 0x094D, 0x092E, 0x093E], 8),
            // अांआींऔ॒॑॓
            (&[0x0905, 0x093E, 0x0902, 0x0906, 0x0940, 0x0901, 0x0914, 0x0951, 0x0952, 0x0953], 3),
            // ཨཿའཱིུ ༼ༀ
            (&[0x0F68, 0x0F7F, 0x0F60, 0x0F71, 0x0F72, 0x0F74, 0x0020, 0x0F83, 0x0F80], 3),
            // überstraße٩e ÅÄB̈C̈ — 14 (13 в сырых замерах: оракул считал
            // букву A из тела как заполнитель)
            (&[0x0075, 0x0062, 0x0065, 0x0072, 0x0308, 0x0073, 0x0074, 0x0072, 0x0061, 0x06F9, 0x0065, 0x0020, 0x0041, 0x0308, 0x0042, 0x0308, 0x0043, 0x0308], 14),
            // abc‍कि‍र्र
            (&[0x0061, 0x200C, 0x0062, 0x200C, 0x0063, 0x0020, 0x0915, 0x093F, 0x0930, 0x200C, 0x0930, 0x094D, 0x0930], 8),
            // софт\u{AD}тск\u{AD} софт\u{AD}b\u{AD}c — tmux платит за мягкий перенос
            (&[0x0441, 0x043E, 0x0444, 0x0435, 0x0442, 0x00AD, 0x043A, 0x043E, 0x0444, 0x044C, 0x0020, 0x0061, 0x00AD, 0x0062, 0x00AD, 0x0063], 16),
            // FFFB..FFE5: полноширинные знаки валют — одна клетка не по нашей мере
            (&[0xFFFB, 0xFFFC, 0xFFFD, 0xFFE0, 0xFFE1, 0xFFE2, 0x0020, 0xFFE3, 0xFFE4, 0xFFE5], 15),
        ];
        for (cps, tmux) in CASES {
            let text = body(cps);
            let line = Line::from(text.clone());
            let ours = line_cells(&line);
            assert_eq!(ours, *tmux, "тело {:X?}: мы {ours}, tmux {tmux}", &cps[..4.min(cps.len())]);
        }
    }

    /// Расширенный свип tmux 2026-12 (пробник наконец мерит и нулевые знаки —
    /// старый фильтр `width == Some(1)` не пропускал весь Mn/Cf, и эти скаляры
    /// не были измерены ни разу) показал: после базы tmux не платит за них
    /// ни одной ячейки, хотя `unicode-width` выставляет им единицу. Цена за
    /// них двигает правую часть строки правее сетки терминала — та же
    /// переплата, из-за которой переносчик недооценяет строку, а дифф
    /// перестаёт писать её хвост.
    #[test]
    fn t_scalars_tmux_measured_unpaid_charge_nothing() {
        const UNPAID: [u32; 24] = [
            0x05C8, 0x05C9, 0x06DD, 0x0B53, 0x0B54, 0x1715, 0x1734, 0x1ADE, 0x1ADF, 0x1AEC, 0x1AED,
            0x1AEE, 0x1AEF, 0x1AF0, 0x1CE1, 0x1CF7, 0x2028, 0x2029, 0x2D7F, 0xA952, 0xA953, 0xA9C0,
            0xABEC, 0xFFFB,
        ];
        for cp in UNPAID {
            let cluster = char::from_u32(cp).unwrap().to_string();
            assert_eq!(
                term_advance(&cluster),
                0,
                "U+{cp:04X}: tmux не заплатил за него ни ячейки"
            );
        }
    }

    /// Каждая запись `MEASURED_WIDER` обязана доходить до сетки именно своей
    /// шириной: таблица — единственное место, где недооценка терминала (tmux
    /// платит клетку там, где мы не платили — мягкий перенос, `U+0D4E`,
    /// `U+A8FA`) превращается в доплату. Дубликат или промах в записи молча
    /// вернёт в мир съеденных хвостов, поэтому сверяем всю таблицу целиком.
    #[test]
    fn t_every_measured_wider_scalar_charges_its_measured_cells() {
        for &(c, w) in MEASURED_WIDER {
            assert_eq!(
                term_advance(&c.to_string()),
                w,
                "MEASURED_WIDER: {c:?} заявлен {w}, движок платит иначе"
            );
        }
    }

    /// Строки, набитые в буфер раскладчиком чата — так, как их увидит сетка
    /// терминала (в отличие от `rows`, который рисует `Paragraph`).
    fn paint(lines: &[Line<'static>], width: u16) -> Buffer {
        let area = Rect::new(0, 0, width, 4);
        let mut buf = Buffer::empty(area);
        TermLines::new(lines.to_vec()).render(area, &mut buf);
        buf
    }

    /// Клетки строки буфера одним текстом — для сообщений об ошибке.
    fn cells(buf: &Buffer, y: u16) -> String {
        (0..buf.area().width)
            .map(|x| buf[(x, y)].symbol())
            .collect::<String>()
    }

    /// Кластер, за который терминал не платит ячейку, не сдвигает правую часть
    /// строки в буфере. `Paragraph` шагает клеткой по `unicode-width` и ставит
    /// `b` на колонку правее, чем её увидит терминал; дальше расхождение только
    /// растёт, а последней клетке строки не достаёт уже ничего.
    #[test]
    fn t_an_unpaid_cluster_keeps_the_line_on_terminal_columns() {
        // `a` + `कि` + `bc`: терминал тратит 1+1+2 = 4 колонки, модель — 5.
        let buf = paint(&text("a\u{0915}\u{093F}bc"), 8);
        assert_eq!(
            buf[(1u16, 0u16)].symbol(),
            "\u{0915}\u{093F}\u{200c}",
            "кластер целиком в своей клетке (с барьером на открытом хвосте): {}",
            cells(&buf, 0)
        );
        assert_eq!(
            buf[(2u16, 0u16)].symbol(),
            "b",
            "следом идёт `b`, а не тень кластера: {}",
            cells(&buf, 0)
        );
        assert_eq!(buf[(3u16, 0u16)].symbol(), "c");
        assert_eq!(
            buf[(1u16, 0u16)].cell_width(),
            1,
            "ровно столько колонок пройдёт и дифф"
        );
    }

    /// Буквально исходная жалоба: последний символ строки доживает до края.
    /// Строка стоит ровно `width` колонок терминала, значит обязана влезть
    /// целиком — моделью она на колонку шире, и `Paragraph` теряет `h`.
    #[test]
    fn t_the_last_character_of_a_line_survives_to_the_edge() {
        let body = format!("\u{0915}\u{093F}{}", "abcdefg");
        let line = Line::from(body);
        assert_eq!(line_cells(&line), 8, "мера терминала — ровно панель");
        let buf = paint(&[line], 8);
        assert_eq!(
            buf[(7u16, 0u16)].symbol(),
            "g",
            "хвост строки потерян: {}",
            cells(&buf, 0)
        );
    }

    /// Кластер, за который терминал платит ДОРОЖЕ нашей модели, обязан занять
    /// свои колонки и оставить тень пустой: иначе строка вылезет за правую
    /// рамку, а дифф напечатает в тени пробел поверх следующего глифа.
    #[test]
    fn t_a_dearer_cluster_declares_its_real_price_to_the_diff() {
        let buf = paint(&text("\u{2630}abc"), 8); // ☰: мы 1, tmux 2
        assert_eq!(buf[(0u16, 0u16)].symbol(), "\u{2630}");
        assert_eq!(
            buf[(0u16, 0u16)].cell_width(),
            2,
            "дифф обязан шагнуть две колонки: {}",
            cells(&buf, 0)
        );
        assert_eq!(buf[(1u16, 0u16)].symbol(), " ", "тень широкого кластера чиста");
        assert_eq!(buf[(2u16, 0u16)].symbol(), "a", "следующий глиф — за тенью");
    }

    /// Честная мера вместо запаса до правого края: строка, которая влезает в
    /// панель глазами терминала, не переносится и не отдаёт ни одного символа.
    /// Запас [`extra`] отнимал эти колонки у содержимого вслепую.
    #[test]
    fn t_a_line_the_terminal_fits_is_not_wrapped() {
        let body = format!("{}\u{0020}", "\u{270C}".repeat(20));
        assert_eq!(line_cells(&Line::from(body.clone())), 41, "20×2 + пробел");
        let rows = wrap_lines(&text(&body), 41);
        assert_eq!(
            rows.len(),
            1,
            "41 колонка терминала в панель шириной 41: {}",
            rows.iter().map(|l| l.to_string()).collect::<Vec<_>>().join(" | ")
        );
    }

    /// Строка из спорных глифов обязана не доставать до правого края ровно
    /// на столько ячеек, сколько терминал возьмёт сверх нашей модели. Иначе
    /// хвост уезжает за экран, а `previous` остаётся уверен, что там и так
    /// нужное, — то есть пропадает навсегда.
    #[test]
    fn t_a_contested_line_stops_short_of_the_edge() {
        let body = "\u{270C}".repeat(60);
        let width = 40;
        let rows = wrap_lines(&text(&body), width);
        assert!(rows.len() > 1, "такая строка обязана перенестись");
        for row in &rows {
            let cells = terminal_cells(row);
            assert!(
                cells <= width,
                "строка влезет в {cells} ячеек терминала при ширине {width}: хвост за краем"
            );
        }
    }

    /// Согласованное написание: где расхождение лечится снятием селектора — он
    /// снят, где спорна сама база — кластер не тронут (там работает запас).
    #[test]
    fn t_a_disputed_cluster_is_agreed_not_guessed() {
        assert_eq!(
            agreed_symbol("\u{26A1}\u{FE0E}"),
            "\u{26A1}",
            "⚡︎ → ⚡: 2 ячейки у всех троих"
        );
        assert_eq!(agreed_symbol("\u{231A}\u{FE0E}"), "\u{231A}", "⌚︎ → ⌚");
        assert_eq!(agreed_symbol("A\u{FE0F}"), "A", "A️ → A: 1 ячейка у всех");
        assert_eq!(
            agreed_symbol("\u{FE0F}\u{FE0E}"),
            "",
            "осиротевшие селекторы не несут смысла"
        );
        assert_eq!(
            agreed_symbol("\u{2764}\u{FE0E}"),
            "\u{2764}\u{FE0E}",
            "❤︎ согласован и так"
        );
        assert_eq!(
            agreed_symbol("\u{2764}\u{FE0F}"),
            "\u{2764}\u{FE0F}",
            "❤️ = 2 ячейки у всех"
        );
        assert_eq!(
            agreed_symbol("1\u{FE0F}\u{20E3}"),
            "1\u{FE0F}\u{20E3}",
            "кейкап = 2 у всех"
        );
        assert_eq!(
            agreed_symbol("\u{270C}\u{FE0E}"),
            "\u{270C}\u{FE0F}",
            "✌︎ → ✌️: VS15 терминал не уважает, согласует только VS16 (замер)"
        );
        assert_eq!(
            agreed_symbol("\u{2630}"),
            "\u{2630}",
            "☰ без селекторов: остаётся запас"
        );
        assert_eq!(
            agreed_symbol("привет world 123"),
            "привет world 123",
            "обычный текст не трогаем"
        );
    }

    /// По всему корпусу: если расхождение кластера было только в селекторах,
    /// после согласования компенсировать нечего. И согласование никогда не
    /// делает хуже — запас остаётся ровно там, где переписать нечем.
    #[test]
    fn t_no_corpus_cluster_keeps_a_selector_only_excess() {
        for case in crate::corpus::printable_cases() {
            for g in Line::from(case.body).styled_graphemes(Style::default()) {
                let has_selector = g.symbol.contains('\u{FE0E}') || g.symbol.contains('\u{FE0F}');
                let bare: String = g
                    .symbol
                    .chars()
                    .filter(|c| !matches!(c, '\u{FE0E}' | '\u{FE0F}'))
                    .collect();
                let before = extra(g.symbol);
                let after = extra(&agreed_symbol(g.symbol));
                assert!(
                    after <= before,
                    "согласование ухудшило {:?} (кейс {})",
                    g.symbol,
                    case.name
                );
                if has_selector && extra(&bare) == 0 {
                    assert_eq!(
                        after, 0,
                        "расхождение было лишь в селекторах, а запас остался: {:?} (кейс {})",
                        g.symbol, case.name
                    );
                }
            }
        }
    }

    /// Одиночный скаляр, который оба измеренных терминала рисуют в две ячейки,
    /// а `unicode-width` — в одну. Если дописанный VS16 примиряет модели (наша
    /// ширина тоже становится 2), пишем с ним: тот же глиф, те же клетки, что
    /// на деле платят оба терминала. Чего VS16 не лечит — не трогаем.
    #[test]
    fn t_a_scalar_both_terminals_widen_is_written_with_vs16() {
        assert_eq!(
            agreed_symbol("\u{270C}"),
            "\u{270C}\u{FE0F}",
            "✌ → ✌️: 2 ячейки у всех (замер tmux и kitty)"
        );
        assert_eq!(
            agreed_symbol("\u{270D}"),
            "\u{270D}\u{FE0F}",
            "✍ → ✍️: 2 ячейки (замер tmux)"
        );
        assert_eq!(
            agreed_symbol("\u{1F3CC}"),
            "\u{1F3CC}\u{FE0F}",
            "🏌 → 🏌️: 2 ячейки (замер tmux)"
        );
        // Наша ширина после селектора не изменилась — согласования нет, и
        // дописывать его значит врать уже про другую клетку.
        assert_eq!(
            agreed_symbol("\u{2630}"),
            "\u{2630}",
            "☰: у нас и с VS16 одна ячейка"
        );
        assert_eq!(
            agreed_symbol("\u{1F1E9}"),
            "\u{1F1E9}",
            "одинокий 🇩: tmux 1, а с VS16 берёт 2"
        );
        assert_eq!(
            agreed_symbol("\u{3164}"),
            "\u{3164}",
            "hangul filler: у нас 0 ячеек"
        );
        assert_eq!(
            agreed_symbol("\u{00AD}"),
            "\u{00AD}",
            "мягкий перенос: то же"
        );
    }

    /// Замер tmux (`ESC[6n`): VS15 он не уважает вовсе — `✌︎` и `✍︎` стоят 2
    /// ячейки, как без селектора, тогда как `❤︎` остаётся 1, а `⚡︎` и так 2.
    /// Значит снятие VS15 согласует написание, но пока база спорная, кластер
    /// обязан нести запас: иначе строка с `✌︎` уйдёт за правый край, и дифф
    /// больше не вернётся в съеденную клетку.
    #[test]
    fn t_vs15_does_not_persuade_the_terminal_about_a_disputed_base() {
        assert_eq!(
            extra("\u{270C}\u{FE0E}"),
            1,
            "✌︎: tmux платит 2 (замер), мы 1"
        );
        assert_eq!(extra("\u{270D}\u{FE0E}"), 1, "✍︎: то же");
        assert_eq!(extra("\u{1F3CC}\u{FE0E}"), 1, "🏌︎: то же");
        assert_eq!(extra("\u{2764}\u{FE0E}"), 0, "❤︎: tmux согласен — 1 ячейка");
        assert_eq!(extra("\u{26A1}\u{FE0E}"), 1, "⚡︎: мы 1, терминал 2");
        // Согласование обязано убрать и спор, и бесполезный селектор.
        assert_eq!(
            agreed_symbol("\u{270C}\u{FE0E}"),
            "\u{270C}\u{FE0F}",
            "✌︎ → ✌️: та же клетка у всех, VS15 терминалу не указ"
        );
    }

    /// Висячий U+200D оканчивает наш кластер, но не оканчивает набор терминала:
    /// увидев связующий, tmux продолжает набирать составную клетку и следующую
    /// эмодзи печатает внутри предыдущей клетки — глиф исчезает. Замер DSR
    /// (tmux, 2026-12): `␣`+ZWJ — 1 ячейка, `␣`+ZWJ+`😀` — 1 вместо наших 3,
    /// `😀`+ZWJ+`😀` — 2 вместо 4, а `A`+ZWJ+`B` — 2, то есть гибнет только
    /// эмодзи. Связывать висячему нечего (следом идёт другая клетка), поэтому
    /// снимаем его: видимых символов ровно те же, а клетки — свои.
    #[test]
    fn t_a_dangling_joiner_is_not_written_to_the_terminal() {
        assert_eq!(
            agreed_symbol(" \u{200D}"),
            " ",
            "пробел со связующим — просто пробел"
        );
        assert_eq!(agreed_symbol("A\u{200D}"), "A");
        assert_eq!(
            agreed_symbol("\u{200D}"),
            "",
            "осиротевший связующий не клетки"
        );
        assert_eq!(agreed_symbol("\u{1F468}\u{200D}"), "\u{1F468}");
        assert_eq!(
            agreed_symbol("\u{270C}\u{200D}"),
            "\u{270C}\u{FE0F}",
            "снятие связующего не отменяет согласование базы"
        );
    }

    /// Связующие внутри кластера — содержимое: семейство-эмодзи остаётся одним
    /// кластером и одним глифом. Расхождение здесь другое и безобидное: tmux
    /// кладёт склейку в 2 ячейки, мы считаем больше, — текст от этого уезжает
    /// влево, а не за край, и запасом ([`extra`]) не лечится.
    #[test]
    fn t_a_joined_sequence_keeps_its_joiners() {
        let family = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}";
        assert_eq!(agreed_symbol(family), family);
        assert_eq!(
            agreed_symbol("\u{1F469}\u{200D}\u{1F4BB}"),
            "\u{1F469}\u{200D}\u{1F4BB}",
            "женщина-техник: связующий между пиктограммами не висячий"
        );
    }

    /// Строка dingbats из контрольного прогона: `✌` и `✍` уводили курсор на
    /// две ячейки, и правая рамка строки доезжала уже за экран (а на месте
    /// рамки оставалась клетка, которую дифф с тех пор не трогает никогда).
    /// В выходной строке не должно остаться кластеров, за которые терминал
    /// платит сверх нашей модели.
    /// Семейка-эмодзи через U+200D. Чистая реплика на tmux 3.8 (байты в файл,
    /// без bash-printf, который сам порол ZWJ и давал ложные «замеры»): вся
    /// последовательность `👩‍👩‍👧‍👦‍🐕` съедается НЕ В ТРАТАЯ клетку —
    /// курсор не сдвигается вообще. kitty, наоборот, рисует склейку настоящим
    /// глифом в 2 ячейки. Договорить два терминала об одной байтовой цене
    /// нельзя; можно только убрать сам спор — снять связующие ДО раскладки,
    /// тогда обе стороны тратят по две ячейки на каждую эмодзи.
    #[test]
    fn t_a_zwj_family_is_rewritten_into_cells_the_terminal_pays_for() {
        let family = "\u{1F469}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{200D}\u{1F466}\u{200D}\u{1F415}END";
        let rows = wrap_lines(&text(family), 40);
        assert_eq!(rows.len(), 1, "строка влезает целиком");
        let got: String = rows[0]
            .spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect();
        assert_eq!(
            got,
            "\u{1F469}\u{1F469}\u{1F467}\u{1F466}\u{1F415}END",
            "связующие сняты: пять самостоятельных эмодзи, каждая по своей цене"
        );
        let buf = paint(&rows, 40);
        // Пять эмодзи по две ячейки — `E` обязан стоять в колонке 10.
        assert_eq!(
            buf[(10, 0)].symbol(),
            "E",
            "хвост строки стоит там, где за него заплатил терминал"
        );
    }

    #[test]
    fn t_a_dingbat_row_asks_the_terminal_for_exactly_our_cells() {
        let body = "\u{2702}\u{2705}\u{2708}\u{2709}\u{270C}\u{270D}\u{270F} 34tail34end";
        let rows = wrap_lines(&text(body), 126);
        assert_eq!(rows.len(), 1, "такая строка влезает в панель целиком");
        for row in &rows {
            let over: usize = row
                .styled_graphemes(Style::default())
                .map(|g| extra(g.symbol))
                .sum();
            assert_eq!(over, 0, "хвост строки уедет за правый край на {over} ячеек");
        }
    }

    /// Запас из [`extra`] не помогает при ПОЛНОЙ перерисовке строки: дифф
    /// пишет всю строку подряд, и каждая спорная клетка уводит курсор на
    /// ячейку правее — к концу строки правая рамка уезжает за экран. Профиль
    /// такой ситуации — строка истории, пришедшая новым сообщением. Значит
    /// спорное написание надо убрать ДО раскладки, а не компенсировать после.
    #[test]
    fn t_a_line_the_terminals_disagree_about_is_rewritten_before_layout() {
        let body: String = wrap_lines(&text("a\u{26A1}\u{FE0E}b"), 40)
            .iter()
            .flat_map(|l| l.spans.iter().map(|s| s.content.as_ref()))
            .collect();
        assert_eq!(
            body, "a\u{26A1}b",
            "VS15 на широкой базе: мы 1 ячейка, tmux 2 — селектор надо снять, \
             кластер останется ⚡ и будет стоить 2 у всех троих"
        );

        let body: String = wrap_lines(&text("A\u{FE0F}b"), 40)
            .iter()
            .flat_map(|l| l.spans.iter().map(|s| s.content.as_ref()))
            .collect();
        assert_eq!(
            body, "Ab",
            "VS16 на узкой базе: мы 1, tmux 2 — без селектора согласованы все"
        );
    }

    /// Обычный текст не отдаёт ни одной ячейки: запас — плата спорных кластеров,
    /// а не налог на всю историю чата.
    #[test]
    fn t_an_ordinary_line_gives_up_nothing() {
        assert_eq!(widths(&text(&"a".repeat(100)), 40), vec![40, 40, 20]);
        assert_eq!(
            rows(&text("word word word"), 9),
            vec!["wordword", "word"],
            "перенос по границе слова не сдвинулся"
        );
    }

    /// Инвариант переносчика: строка не шире области и ничего, кроме пробелов
    /// на границах переноса, не потеряно. Ровно этот инвариант нарушал последний
    /// `flush` у ratatui: эмодзи последним словом — и последние символы
    /// сообщения рисовались за правой рамкой.
    #[test]
    fn t_rows_never_exceed_the_width_and_lose_only_break_spaces() {
        let wide = "😀🔑⚠️你好";
        let squashed = |s: &str| -> String {
            s.chars().filter(|c| !c.is_whitespace() && *c != '\u{200c}').collect()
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
                let mut theirs =
                    render_rows(&Paragraph::new(text(body)).wrap(Wrap { trim: true }), width);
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

    /// Таблица ведётся вручную группами по скриптам, поэтому кодпоинты в ней
    /// идут как автору угодно — но дублей быть не должно (компилят копейку
    /// двояко), а сортированная копия обязана быть перестановкой оригинала.
    #[test]
    fn t_measured_narrower_copy_is_a_sorted_permutation() {
        let mut cps: Vec<u32> = MEASURED_NARROWER.iter().map(|e| e.0).collect();
        cps.sort_unstable();
        assert!(
            cps.windows(2).all(|w| w[0] != w[1]),
            "в таблице дублирующиеся кодпоинты"
        );
        let mut copy: Vec<(u32, usize)> = NARROWER_SORTED.to_vec();
        copy.sort_unstable();
        assert_eq!(copy.len(), MEASURED_NARROWER.len());
        assert_eq!(
            copy.iter().map(|e| e.0).collect::<Vec<_>>(),
            cps,
            "сортированная копия потеряла или придумала записи"
        );
        assert!(NARROWER_SORTED.windows(2).all(|w| w[0].0 < w[1].0));
    }

    /// Копия `MEASURED_WIDER` — та же перестановка без дублей, иначе
    /// бинарный поиск в `extra` врёт про запас справа.
    #[test]
    fn t_measured_wider_copy_is_a_sorted_permutation() {
        let mut cps: Vec<u32> = MEASURED_WIDER.iter().map(|e| e.0 as u32).collect();
        cps.sort_unstable();
        assert!(
            cps.windows(2).all(|w| w[0] != w[1]),
            "в таблице дублирующиеся символы"
        );
        let mut copy: Vec<(u32, usize)> = WIDER_SORTED.to_vec();
        copy.sort_unstable();
        assert_eq!(copy.len(), MEASURED_WIDER.len());
        assert_eq!(
            copy.iter().map(|e| e.0).collect::<Vec<_>>(),
            cps,
            "сортированная копия потеряла или придумала записи"
        );
        assert!(WIDER_SORTED.windows(2).all(|w| w[0].0 < w[1].0));
    }

    /// Бинарный поиск обязан давать ровно то же, что эталонный линейный
    /// скан, — на каждой записи таблицы ±2 и на контрольных кодпоинтах.
    #[test]
    fn t_narrowing_matches_the_linear_reference() {
        let reference = |cluster: &str| -> usize {
            cluster
                .chars()
                .map(|c| {
                    MEASURED_NARROWER
                        .iter()
                        .find(|(measured, _)| *measured == c as u32)
                        .map_or(0, |(_, width)| {
                            c.width().unwrap_or(0).saturating_sub(*width)
                        })
                })
                .sum()
        };
        let mut cps: Vec<u32> = Vec::new();
        for &(m, _) in MEASURED_NARROWER {
            cps.extend(m.saturating_sub(2)..=(m + 2));
        }
        cps.extend([0, 0x20, 0x41, 0x7E, 0x100, 0x410, 0x1F600, 0x10FFFF]);
        for cp in cps {
            let Some(c) = char::from_u32(cp) else {
                continue;
            };
            let mut buf = [0u8; 4];
            let cluster = c.encode_utf8(&mut buf);
            assert_eq!(
                narrowing(cluster),
                reference(cluster),
                "U+{cp:04X} ({c:?})"
            );
        }
        // Кластер из нескольких символов — сумма дельт по символам.
        let multi = "\u{0903}\u{093E}a\u{1F600}";
        assert_eq!(narrowing(multi), reference(multi));
    }
}
