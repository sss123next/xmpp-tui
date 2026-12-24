//! Локализация строк, которые видит человек.
//!
//! # Ключ — сама строка, а не `cmd.unknown`
//!
//! Интерфейс написан по-русски: русский текст здесь и есть исходник, а
//! тысячи строк ассертов в `src/*_tests.rs` сверяют вывод по подстроке
//! (`l.contains("из 5 книг")`). Ключевая модель (`t!("cmd.unknown")`) обязала
//! бы либо переписать половину тестовой машины, либо держать русский каталог,
//! который ассерты всё равно не соберут. Поэтому ключ каталога — русская
//! строка, то есть `msgid` в смысле gettext, а **отсутствие перевода означает
//! «напечатать ключ»**. Следствие, ради которого всё затеяно: неполный каталог
//! физически не может изменить вывод — при пустом `po/en.po` клиент печатает
//! посимвольно то же, что печатал до появления этого модуля, и весь набор
//! тестов проходит нетронутым.
//!
//! # Формат каталога
//!
//! Обычный gettext `.po` (см. `po/`): его понимают Poedit и Weblate, его
//! мержит `msgmerge`, его проверяет `msgfmt -c`. `ru.po` при этом — **каталог
//! исключений**: кириллическому `msgid` запись не нужна (фолбэк идентичен),
//! записи появляются там, где исходник написан по-английски и в русском
//! интерфейсе обязан печататься по-русски.
//!
//! Язык выбирается один на процесс ([`set`], [`configure`]) и не связан с
//! libc: `setlocale` трогать нельзя — приложение живёт в нескольких тредах
//! (tokio + воркеры соединений), а меню языка (`/lang`) переключает язык на
//! живом экране.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt::Display;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

/// Каталог одного языка: формула выбора формы и записи.
#[derive(Default)]
pub struct Catalog {
    /// Формула выбора формы; `None` — всегда нулевая.
    formula: Option<Formula>,
    /// Ключ (первый `msgid`, при наличии `msgctxt` — с префиксом контекста) →
    /// формы перевода в порядке `msgstr[i]`. Пустая форма = «не переведено».
    entries: HashMap<String, Vec<Cow<'static, str>>>,
}

impl Catalog {
    /// Разбирает текст `.po`. Неинтерпретируемые строки молча пропускаются:
    /// испорченная запись не должна утаскивать за собой весь каталог, а
    /// согласованность каталогов сторожат тесты (`i18n_tests`).
    pub fn parse(text: &'static str) -> Catalog {
        let mut catalog = Catalog {
            formula: plural_formula(text),
            entries: HashMap::new(),
        };
        let mut entry = PendingEntry::default();
        for line in text.lines() {
            let line = line.strip_suffix('\r').unwrap_or(line);
            if line.is_empty() {
                entry.commit(&mut catalog);
                continue;
            }
            entry.feed(line);
        }
        entry.commit(&mut catalog);
        catalog
    }

    /// Формы перевода `key`; `None`, если записи нет вовсе.
    pub(crate) fn forms(&self, key: &str) -> Option<&[Cow<'static, str>]> {
        self.entries.get(key).map(|v| v.as_slice())
    }

    /// Номер формы для `n` по формуле этого языка.
    pub(crate) fn index(&self, n: i64) -> usize {
        match self.formula {
            Some(formula) => formula.index(n),
            None => 0,
        }
    }

    /// Все записи каталога — нужно сторожевым тестам, которые сверяют
    /// плейсхолдеры исходной фразы и перевода.
    #[cfg(test)]
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&str, &[Cow<'static, str>])> {
        self.entries.iter().map(|(key, forms)| (key.as_str(), forms.as_slice()))
    }
}

/// Поле записи, к которому принадлежит текущая строка. Имена соответствуют
/// ключевым словам gettext (`msgid`/`msgstr`/`msgctxt`) без префикса `msg`:
/// имя типа уже говорит, чьё это поле.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Id,
    Str,
    Ctxt,
}

/// Одна запись, накопленная до пустой строки.
#[derive(Default)]
struct PendingEntry {
    /// `msgid`/`msgid[i]`: номер формы → куски (строки-продолжения).
    ids: Vec<(usize, Vec<&'static str>)>,
    /// `msgstr`/`msgstr[i]`: номер формы → куски.
    strs: Vec<(usize, Vec<&'static str>)>,
    ctx: Vec<&'static str>,
    /// `#, fuzzy` — перевод не подтверждён переводчиком. Выводится не должен:
    /// иначе «переведено» начинает значить «угадано машинкой».
    fuzzy: bool,
    /// `#~` — запись, которую `msgmerge` признал устаревшей.
    obsolete: bool,
    field: Option<(Field, usize)>,
}

impl PendingEntry {
    fn feed(&mut self, line: &'static str) {
        if let Some(rest) = line.strip_prefix('#') {
            if let Some(flags) = rest.strip_prefix(',') {
                self.fuzzy |= flags.split(',').any(|flag| flag.trim() == "fuzzy");
            } else if rest.starts_with('~') {
                self.obsolete = true;
            }
            return;
        }
        if line.starts_with('"') {
            // Строка-продолжение предыдущего поля.
            if let Some((field, index)) = self.field {
                self.push(field, index, unquote(line));
            }
            return;
        }
        let Some((field, index, value)) = split_field(line) else {
            return;
        };
        // `msgid` без пустой строки перед ним: предыдущая запись не закрыта —
        // файл правили руками, начинаем новую, чтобы не склеить две.
        if field == Field::Id && !self.ids.is_empty() && !self.strs.is_empty() {
            self.commit_empty();
        }
        self.field = Some((field, index));
        self.push(field, index, value);
    }

    fn push(&mut self, field: Field, index: usize, value: &'static str) {
        if field == Field::Ctxt {
            self.ctx.push(value);
            return;
        }
        let slots = match field {
            Field::Id => &mut self.ids,
            _ => &mut self.strs,
        };
        match slots.iter_mut().find(|(i, _)| *i == index) {
            Some((_, pieces)) => pieces.push(value),
            None => slots.push((index, vec![value])),
        }
    }

    /// Забывает накопленное, не записывая в каталог.
    fn commit_empty(&mut self) {
        *self = PendingEntry::default();
    }

    /// Записывает накопленное в каталог и забывает его.
    fn commit(&mut self, catalog: &mut Catalog) {
        let mut this = PendingEntry::default();
        std::mem::swap(self, &mut this);
        if this.obsolete || this.ids.is_empty() {
            return;
        }
        this.ids.sort_by_key(|(i, _)| *i);
        this.strs.sort_by_key(|(i, _)| *i);
        let key = join(&this.ids[0].1);
        // Первая запись файла — заголовок (`msgid ""`): `Plural-Forms` из неё
        // уже вычитаны, как фраза она не существует.
        if key.is_empty() && this.ctx.is_empty() {
            return;
        }
        // Неподтверждённый перевод не печатается, но и фолбэк остаётся
        // русским — запись просто не попадает в каталог.
        if this.fuzzy {
            return;
        }
        let mut key = key.into_owned();
        if !this.ctx.is_empty() {
            // Контекст различает одинаковые строки с разным смыслом
            // («ключ» = клавиша и = криптографический ключ). Разделитель —
            // управляющий символ, которого нет в печатаемых строках.
            key = format!("{}\u{1}{key}", join(&this.ctx));
        }
        let mut forms: Vec<Cow<'static, str>> = Vec::with_capacity(this.strs.len());
        for (_, pieces) in this.strs {
            forms.push(join(&pieces));
        }
        catalog.entries.insert(key, forms);
    }
}

/// Склеивает строки-продолжения и раскрывает escapes gettext. Одинарная строка
/// без экранирования — частый случай — остаётся срезом текста каталога.
fn join(pieces: &[&'static str]) -> Cow<'static, str> {
    if let [alone] = pieces {
        if !alone.contains('\\') {
            return Cow::Borrowed(alone);
        }
    }
    let mut out = String::new();
    for piece in pieces {
        let mut chars = piece.chars();
        while let Some(c) = chars.next() {
            if c != '\\' {
                out.push(c);
                continue;
            }
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some('0') => {}
                Some('\\') => out.push('\\'),
                Some('"') => out.push('"'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        }
    }
    Cow::Owned(out)
}

/// Снимает кавычки с `"текст"` (побочные символы после закрывающей — хвост
/// строки редактора — отсекаются).
fn unquote(line: &'static str) -> &'static str {
    let body = line.trim();
    let body = body.strip_prefix('"').unwrap_or(body);
    // Закрывающая кавычка — первая непоэкранированная: в `"скажи \"привет\""`
    // последняя кавычка экранирована, и резать по ней значило бы потерять
    // букву и оставить хвостовой слэш. Хвост строки после закрывающей
    // (`"текст" # комментарий`) при этом всё равно отсекается.
    let mut end = body.len();
    let mut escaped = false;
    for (offset, c) in body.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '\\' => escaped = true,
            '"' => {
                end = offset;
                break;
            }
            _ => {}
        }
    }
    &body[..end]
}

/// Разбирает `msgid[1] "текст"` на (поле, номер формы, значение).
fn split_field(line: &'static str) -> Option<(Field, usize, &'static str)> {
    let (field, mut index, rest) = if let Some(rest) = line.strip_prefix("msgid_plural") {
        (Field::Id, 1usize, rest)
    } else if let Some(rest) = line.strip_prefix("msgid") {
        (Field::Id, 0usize, rest)
    } else if let Some(rest) = line.strip_prefix("msgstr") {
        (Field::Str, 0usize, rest)
    } else {
        let rest = line.strip_prefix("msgctxt")?;
        (Field::Ctxt, 0usize, rest)
    };
    // Номер формы: `msgid[0]`, `msgstr[2]`. Индексная форма — то, gettext
    // пишет для исходного языка больше чем с двумя формами (русская тройка).
    if let Some(rest) = rest.strip_prefix('[') {
        let end = rest.find(']')?;
        index = rest[..end].trim().parse().ok()?;
        Some((field, index, unquote(&rest[end + 1..])))
    } else {
        Some((field, index, unquote(rest)))
    }
}

/// Формула выбора плюральной формы из заголовка `Plural-Forms`.
///
/// Хранится как срез заголовка, а не как таблица форм: каталог обязан оставаться
/// источником того, сколько форм у языка и как они выбираются. Иначе добавление
/// языка («в китайском достаточно одной формы») превращается в правку кода.
#[derive(Clone, Copy)]
pub struct Formula {
    nplurals: usize,
    expr: &'static str,
}

impl Formula {
    /// Номер формы для `n`, зажатый в `nplurals`. Нераспознанное выражение —
    /// нулевая форма: напечатать что-то лучше, чем угадать лишнюю.
    fn index(&self, n: i64) -> usize {
        match Expr::eval(self.expr, n) {
            Some(value) if value > 0 => (value as usize).min(self.nplurals.saturating_sub(1)),
            _ => 0,
        }
    }
}

/// Вычитывает `Plural-Forms` из заголовка — первой записи файла, до первой
/// пустой строки. Раскрытия `\n` здесь не требуется: формула лежит в одной
/// строке и escapes не содержит.
fn plural_formula(text: &'static str) -> Option<Formula> {
    for line in text.lines() {
        if line.is_empty() {
            break;
        }
        let Some(at) = line.find("nplurals=") else {
            continue;
        };
        let rest = &line[at + "nplurals=".len()..];
        let end = rest.find(';')?;
        let nplurals: usize = rest[..end].trim().parse().ok()?;
        let rest = &rest[end + 1..];
        let at = rest.find("plural=")? + "plural=".len();
        let rest = &rest[at..];
        let end = rest.find(';').unwrap_or(rest.len());
        let expr = rest[..end].trim();
        if expr.is_empty() {
            return None;
        }
        return Some(Formula {
            nplurals: nplurals.max(1),
            expr,
        });
    }
    None
}

/// Интерпретатор арифметического подмножества Си, которым записаны формулы
/// gettext: `?:`, `||`, `&&`, сравнения, `+ - * %`, `!`, скобки, `n`.
struct Expr<'a> {
    src: &'a [u8],
    pos: usize,
    n: i64,
    depth: u8,
}

impl Expr<'_> {
    fn eval(expr: &str, n: i64) -> Option<i64> {
        let mut parser = Expr {
            src: expr.as_bytes(),
            pos: 0,
            n,
            depth: 0,
        };
        let value = parser.ternary()?;
        parser.skip_ws();
        // Хвост означает, что выражение кончилось раньше строки.
        if parser.pos != parser.src.len() {
            return None;
        }
        Some(value)
    }

    fn skip_ws(&mut self) {
        while matches!(self.src.get(self.pos), Some(b' ') | Some(b'\t')) {
            self.pos += 1;
        }
    }

    fn ternary(&mut self) -> Option<i64> {
        self.depth += 1;
        if self.depth > 32 {
            return None;
        }
        let cond = self.or()?;
        self.skip_ws();
        let value = if self.eat('?') {
            let then = self.ternary()?;
            self.skip_ws();
            if !self.eat(':') {
                return None;
            }
            let other = self.ternary()?;
            if cond != 0 {
                then
            } else {
                other
            }
        } else {
            cond
        };
        self.depth -= 1;
        Some(value)
    }

    fn or(&mut self) -> Option<i64> {
        let mut value = self.and()?;
        loop {
            self.skip_ws();
            if !self.peek_is("||") {
                return Some(value);
            }
            self.pos += 2;
            let other = self.and()?;
            value = i64::from(value != 0 || other != 0);
        }
    }

    fn and(&mut self) -> Option<i64> {
        let mut value = self.equality()?;
        loop {
            self.skip_ws();
            if !self.peek_is("&&") {
                return Some(value);
            }
            self.pos += 2;
            let other = self.equality()?;
            value = i64::from(value != 0 && other != 0);
        }
    }

    fn equality(&mut self) -> Option<i64> {
        let mut value = self.relation()?;
        loop {
            self.skip_ws();
            let equals = if self.peek_is("==") {
                true
            } else if self.peek_is("!=") {
                false
            } else {
                return Some(value);
            };
            self.pos += 2;
            let other = self.relation()?;
            value = i64::from(if equals { value == other } else { value != other });
        }
    }

    fn relation(&mut self) -> Option<i64> {
        let mut value = self.sum()?;
        loop {
            self.skip_ws();
            let order = if self.peek_is("<=") {
                0
            } else if self.peek_is(">=") {
                1
            } else {
                match self.src.get(self.pos) {
                    Some(b'<') => 2,
                    Some(b'>') => 3,
                    _ => return Some(value),
                }
            };
            self.pos += if order < 2 { 2 } else { 1 };
            let other = self.sum()?;
            value = i64::from(match order {
                0 => value <= other,
                1 => value >= other,
                2 => value < other,
                _ => value > other,
            });
        }
    }

    fn sum(&mut self) -> Option<i64> {
        let mut value = self.product()?;
        loop {
            self.skip_ws();
            let plus = match self.src.get(self.pos) {
                Some(b'+') => true,
                Some(b'-') => false,
                _ => return Some(value),
            };
            self.pos += 1;
            let other = self.product()?;
            value = if plus { value + other } else { value - other };
        }
    }

    fn product(&mut self) -> Option<i64> {
        let mut value = self.unary()?;
        loop {
            self.skip_ws();
            let op = match self.src.get(self.pos) {
                Some(b'*') => 0,
                Some(b'/') => 1,
                Some(b'%') => 2,
                _ => return Some(value),
            };
            self.pos += 1;
            let other = self.unary()?;
            value = match op {
                0 => value.checked_mul(other)?,
                1 => value.checked_div(other)?,
                _ => value.checked_rem(other)?,
            };
        }
    }

    fn unary(&mut self) -> Option<i64> {
        self.skip_ws();
        if self.eat('!') {
            let value = self.unary()?;
            return Some(i64::from(value == 0));
        }
        if self.eat('-') {
            let value = self.unary()?;
            return Some(-value);
        }
        self.atom()
    }

    fn atom(&mut self) -> Option<i64> {
        self.skip_ws();
        if self.eat('(') {
            let value = self.ternary()?;
            self.skip_ws();
            if !self.eat(')') {
                return None;
            }
            return Some(value);
        }
        match *self.src.get(self.pos)? {
            b'n' => {
                self.pos += 1;
                Some(self.n)
            }
            digit if digit.is_ascii_digit() => {
                let start = self.pos;
                while matches!(self.src.get(self.pos), Some(c) if c.is_ascii_digit()) {
                    self.pos += 1;
                }
                Some(std::str::from_utf8(&self.src[start..self.pos]).ok()?.parse().ok()?)
            }
            _ => None,
        }
    }

    fn eat(&mut self, c: char) -> bool {
        if self.src.get(self.pos) == Some(&(c as u8)) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn peek_is(&self, needle: &str) -> bool {
        self.src[self.pos.min(self.src.len())..].starts_with(needle.as_bytes())
    }
}

/// Подстановка аргументов в шаблон, взятый из каталога.
///
/// `format!` не подходит: ему нужен литеральный формат, а шаблон перевода —
/// рантаймовые данные. Поддерживаются `{{`, `}}`, `{}` и `{0}` — ровно то, что
/// печатает клиент. Шаблон с `{имя}` остаётся в выводе как есть: такие
/// плейсхолдеры сторожат тесты, потому что подставить значение по имени этот
/// модуль сознательно не умеет.
pub fn fill(template: &str, args: &[&dyn Display]) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut next = 0usize;
    let mut required = 0usize;
    let mut named = false;
    let bytes = template.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'{' if bytes.get(i + 1) == Some(&b'{') => {
                out.push('{');
                i += 2;
            }
            b'}' if bytes.get(i + 1) == Some(&b'}') => {
                out.push('}');
                i += 2;
            }
            b'{' => {
                // Скобка — ASCII, значит резать по ней безопасно и внутри
                // кириллицы.
                let Some(offset) = bytes[i + 1..].iter().position(|&c| c == b'}') else {
                    out.push_str(&template[i..]);
                    break;
                };
                let inner = &template[i + 1..i + 1 + offset];
                if inner.is_empty() {
                    push_arg(&mut out, args, next);
                    next += 1;
                    required = required.max(next);
                } else if inner.chars().all(|c| c.is_ascii_digit()) {
                    let index: usize = inner.parse().unwrap_or(usize::MAX);
                    push_arg(&mut out, args, index);
                    next = index + 1;
                    required = required.max(next);
                } else {
                    named = true;
                    out.push('{');
                    out.push_str(inner);
                    out.push('}');
                }
                i += offset + 2;
            }
            _ => {
                let end = bytes[i..]
                    .iter()
                    .position(|&c| c == b'{' || c == b'}')
                    .map_or(bytes.len(), |p| i + p);
                if end == i {
                    // Одиночная закрывающая скобка: не побег и не плейсхолдер.
                    // Без этого шага индекс не сдвигался бы и цикл печатал бы её
                    // вечно — шаблон с `}` в конце предложения вешал бы клиент.
                    out.push_str(&template[i..i + 1]);
                    i += 1;
                } else {
                    out.push_str(&template[i..end]);
                    i = end;
                }
            }
        }
    }
    debug_assert!(
        named || required == args.len(),
        "шаблон ждёт {required} аргументов, передано {}",
        args.len()
    );
    out
}

fn push_arg(out: &mut String, args: &[&dyn Display], index: usize) {
    match args.get(index) {
        Some(arg) => out.push_str(&arg.to_string()),
        None => debug_assert!(false, "плейсхолдер #{index} без аргумента"),
    }
}

/// Один доступный язык интерфейса.
pub struct Language {
    /// Код — он же значение `[ui] language` и аргумент `/lang`.
    pub code: &'static str,
    /// Название на самом языке: список печатается так, чтобы человек узнал
    /// свой язык, даже если весь интерфейс пока на чужом.
    pub native: &'static str,
    /// Текст каталога, вшитый в бинарник.
    po: &'static str,
}

/// Языки, собранные в бинарник. **Первый — исходный язык** ([`SOURCE`]): от
/// него считаются фолбэки и исходная плюральная формула.
const LANGUAGES: &[Language] = &[
    Language {
        code: "ru",
        native: "русский",
        po: include_str!("../po/ru.po"),
    },
    Language {
        code: "en",
        native: "English",
        po: include_str!("../po/en.po"),
    },
    Language {
        code: "zh",
        native: "中文",
        po: include_str!("../po/zh.po"),
    },
];

/// Шаблон каталога: знаменатель в [`coverage`] — сколько фраз клиент вообще
/// просит перевести.
const TEMPLATE: &str = include_str!("../po/xmpp-tui.pot");

/// Код исходного языка — языка, которым написан интерфейс.
pub const SOURCE: &str = "ru";

static CATALOGS: OnceLock<Vec<Catalog>> = OnceLock::new();
static TEMPLATE_COUNT: OnceLock<usize> = OnceLock::new();
/// Активный язык — индекс в [`LANGUAGES`]. Атомарный: пишет `/lang` из треда
/// диспетчера, читает тред рендера.
static ACTIVE: AtomicUsize = AtomicUsize::new(0);

/// --- Тестовая сериализация языка -------------------------------------------
///
/// Язык один на весь процесс, а `cargo test` гоняет `#[test]` в параллельных
/// тредах: тест, который переключился на `en`, показал бы чужим ассертам
/// английский вывод вместо русского (тот же класс гонок, что у переменных
/// окружения и [`crate::EnvGuard`]). Поэтому в тестовой сборке каждый перевод
/// берёт `LANG` на чтение, а переключение — на запись: пока идёт тест с
/// переключением, переводы остальных тестов ждут. В рабочей сборке здесь ничего
/// нет — узкий путь печати не должен платить за тестовую дисциплину.
#[cfg(test)]
static LANG: std::sync::RwLock<()> = std::sync::RwLock::new(());

// Тред держит `LANG` на запись. Нужен, чтобы он же мог и переводить:
// диспетчер `/lang` строит ответный текст тем же `t!` на том же треде, а
// `RwLock` не реентерабелен — без этой метки такой тест ждал бы сам себя до
// конца света. Обычный комментарий: над вызовом макроса doc-комментарий rustc
// считает неиспользованным.
#[cfg(test)]
thread_local! {
    static HOLDS_LANGUAGE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Страж чтения на время одного перевода (`()` в рабочей сборке).
#[cfg(test)]
fn reading() -> Option<std::sync::RwLockReadGuard<'static, ()>> {
    if HOLDS_LANGUAGE.with(|held| held.get()) {
        return None;
    }
    Some(LANG.read().unwrap_or_else(|e| e.into_inner()))
}

#[cfg(not(test))]
fn reading() -> LanguageGuard {
    LanguageGuard
}

/// В рабочей сборке стражу держать нечего: активный язык — атомарное число, а
/// каталоги после инициализации только читаются. Тип оставлен, чтобы вызов
/// `reading()` выглядел одинаково в обеих сборках и не требовал `#[cfg]` на
/// каждом месте перевода.
#[cfg(not(test))]
pub(crate) struct LanguageGuard;

/// Переключает язык так, чтобы ни один чужой перевод не попал в это окно:
/// возвращает guard, на время которого язык принадлежит тесту. Язык, который
/// был до захвата, возвращается сам при снятии guard — иначе паника на
/// середине теста оставляла бы весь остальной прогон на чужом каталоге.
#[cfg(test)]
pub(crate) fn lock_language() -> LanguageGuard {
    let guard = LANG.write().unwrap_or_else(|e| e.into_inner());
    HOLDS_LANGUAGE.with(|held| held.set(true));
    LanguageGuard {
        _guard: Some(guard),
        saved: ACTIVE.load(Ordering::Relaxed),
    }
}

#[cfg(test)]
pub(crate) struct LanguageGuard {
    _guard: Option<std::sync::RwLockWriteGuard<'static, ()>>,
    saved: usize,
}

#[cfg(test)]
impl Drop for LanguageGuard {
    fn drop(&mut self) {
        ACTIVE.store(self.saved, Ordering::Relaxed);
        HOLDS_LANGUAGE.with(|held| held.set(false));
        self._guard.take();
    }
}

fn catalogs() -> &'static [Catalog] {
    CATALOGS.get_or_init(|| LANGUAGES.iter().map(|l| Catalog::parse(l.po)).collect())
}

fn active() -> usize {
    ACTIVE.load(Ordering::Relaxed).min(LANGUAGES.len() - 1)
}

/// Доступные языки — в том порядке, в котором их печатать.
pub fn available() -> &'static [Language] {
    LANGUAGES
}

/// Текущий язык.
pub fn code() -> &'static str {
    let _guard = reading();
    LANGUAGES[active()].code
}

/// Активен исходный язык?
pub fn is_source() -> bool {
    code() == SOURCE
}

/// Название языка на самом языке по коду. Код — `'static` и возвращается
/// `'static`: на неизвестном коде справочнику предложить нечего, кроме самого
/// кода, а живут в нём только имена из `LANGUAGES`.
pub fn native(code: &'static str) -> &'static str {
    match LANGUAGES.iter().find(|l| l.code == code) {
        Some(lang) => lang.native,
        None => code,
    }
}

/// Делает язык активным; `false`, если такого языка нет в сборке.
pub fn set(value: &str) -> bool {
    match LANGUAGES
        .iter()
        .position(|l| l.code.eq_ignore_ascii_case(value.trim()))
    {
        Some(index) => {
            ACTIVE.store(index, Ordering::Relaxed);
            true
        }
        None => false,
    }
}

/// Применяет значение `[ui] language`: `auto` (и пустое) — определение по
/// окружению, неизвестный код — исходный язык. Возвращает итоговый код, чтобы
/// вызывающий успел сказать человеку, что его настройка не сработала.
pub fn configure(value: &str) -> &'static str {
    let value = value.trim();
    if value.is_empty() || value.eq_ignore_ascii_case("auto") {
        let found = autodetect();
        let _ = set(found);
    } else if !set(value) {
        let _ = set(SOURCE);
    }
    code()
}

/// Язык по переменным окружения — в порядке GNU gettext: `LANGUAGE`, `LC_ALL`,
/// `LC_MESSAGES`, `LANG`. Значение узнаётся по префиксу кода (`ru_RU.UTF-8` →
/// `ru`); `C`, `POSIX` и незнакомое остаются на исходном языке.
pub fn autodetect() -> &'static str {
    for name in ["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"] {
        let Ok(value) = std::env::var(name) else {
            continue;
        };
        for part in value.split([':', ';']) {
            let part = part.trim().to_ascii_lowercase();
            if part.is_empty() || part == "c" || part.starts_with("posix") {
                continue;
            }
            for language in LANGUAGES {
                let boundary = matches!(
                    part.as_bytes().get(language.code.len()),
                    None | Some(b'_') | Some(b'-') | Some(b'.')
                );
                if part.starts_with(language.code) && boundary {
                    return language.code;
                }
            }
        }
    }
    SOURCE
}

/// Сколько фраз каталога переведено и сколько их в шаблоне. `/lang` печатает
/// эти числа, чтобы «переключено» не выглядело обещанием полного перевода.
pub fn coverage(code: &str) -> (usize, usize) {
    let total = *TEMPLATE_COUNT.get_or_init(|| count_entries(TEMPLATE));
    let Some(index) = LANGUAGES.iter().position(|l| l.code == code) else {
        return (0, total);
    };
    let done = catalogs()[index]
        .entries
        .values()
        .filter(|forms| !forms.is_empty() && forms.iter().all(|f| !f.is_empty()))
        .count();
    (done, total)
}

/// Считает записи шаблона: записи разделены пустыми строками, первая —
/// заголовок, она фразой не является.
fn count_entries(text: &str) -> usize {
    let mut count: usize = 0;
    let mut in_entry = false;
    for line in text.lines() {
        if line.is_empty() {
            in_entry = false;
            continue;
        }
        if !in_entry && line.starts_with("msgid") {
            count += 1;
            in_entry = true;
        }
    }
    count.saturating_sub(1)
}

/// Форма активного каталога по ключу, если она непустая.
fn translated(key: &str, index: usize) -> Option<&'static str> {
    // Единственная точка, где перевод читает и каталог, и активный язык, —
    // страж только здесь, иначе вложенные `t!` владели бы read-lock друг в
    // друге и тест с переключением умер бы на ожидании собственного lock.
    let _guard = reading();
    let catalog = &catalogs()[active()];
    let forms = catalog.entries.get(key).map(|v| v.as_slice())?;
    let form = forms.get(index.min(forms.len().saturating_sub(1)))?;
    if form.is_empty() {
        None
    } else {
        Some(form)
    }
}

/// Форма исходного языка — по его собственной формуле, то есть по
/// `Plural-Forms` каталога `ru.po`, а не по хардкоду.
fn source_index(n: i64) -> usize {
    catalogs()[0].index(n)
}

/// Номер формы, по которому стоит искать перевод: если запись в активном
/// каталоге есть — по формуле активного языка, если её нет (печатать всё
/// равно формы исходника) — по формуле исходного языка.
fn index_for(key: &str, n: i64) -> usize {
    if catalogs()[active()].forms(key).is_some() {
        catalogs()[active()].index(n)
    } else {
        source_index(n)
    }
}

/// Перевод строки; без перевода — сама строка.
pub fn tr(msgid: &'static str) -> &'static str {
    translated(msgid, 0).unwrap_or(msgid)
}

/// Перевод строки с аргументами.
pub fn trf(msgid: &'static str, args: &[&dyn Display]) -> String {
    fill(tr(msgid), args)
}

/// Перевод со счётной формой в две формы (модель gettext `ngettext`).
pub fn tn(one: &'static str, many: &'static str, n: i64) -> &'static str {
    let index = index_for(one, n);
    if let Some(form) = translated(one, index) {
        return form;
    }
    // Фолбэк: у вызывающего всего две формы, а русская формула даёт 1 и для
    // «2 файла», и для «5 файлов». Русской счётной строке нужна [`tn3`] —
    // иначе форма будет грамматически неверной, и это единственное, что об
    // этом напомнит.
    match index.min(1) {
        0 => one,
        _ => many,
    }
}

/// Перевод со счётной формой в две формы и аргументами.
pub fn tna(one: &'static str, many: &'static str, n: i64, args: &[&dyn Display]) -> String {
    fill(tn(one, many, n), args)
}

/// Перевод со счётной формой в русскую тройку («1 файл / 2 файла / 5 файлов»).
///
/// В каталоге такая запись лежит индексным `msgid[0..2]` — именно его gettext
/// использует для исходного языка больше чем с двумя формами.
pub fn tn3(one: &'static str, few: &'static str, many: &'static str, n: i64) -> &'static str {
    let index = index_for(one, n);
    if let Some(form) = translated(one, index) {
        return form;
    }
    match index {
        0 => one,
        1 => few,
        _ => many,
    }
}

/// Перевод со счётной формой в русскую тройку и аргументами.
pub fn tn3a(
    one: &'static str,
    few: &'static str,
    many: &'static str,
    n: i64,
    args: &[&dyn Display],
) -> String {
    fill(tn3(one, few, many, n), args)
}

/// Перевод строки. Ключ — сама строка; обоснование — в шапке модуля.
#[macro_export]
macro_rules! t {
    ($lit:literal) => { $crate::i18n::tr($lit) };
    ($lit:literal, $($arg:expr),+ $(,)?) => { $crate::i18n::trf($lit, &[$(&$arg),+]) };
}

/// Перевод со счётной формой в две формы.
#[macro_export]
macro_rules! tn {
    ($one:literal, $many:literal, $n:expr $(,)?) => { $crate::i18n::tn($one, $many, $n as i64) };
    ($one:literal, $many:literal, $n:expr, $($arg:expr),+ $(,)?) => {
        $crate::i18n::tna($one, $many, $n as i64, &[$(&$arg),+])
    };
}

/// Перевод со счётной формой в русскую тройку.
///
/// `$n` выбирает форму и в текст не подставляется: счётчик в шаблоне (`{}`)
/// печатается отдельным аргументом — как в `ngettext`, где его тоже носят
/// дважды.
#[macro_export]
macro_rules! tn3 {
    ($one:literal, $few:literal, $many:literal, $n:expr $(,)?) => {
        $crate::i18n::tn3($one, $few, $many, $n as i64)
    };
    ($one:literal, $few:literal, $many:literal, $n:expr, $($arg:expr),+ $(,)?) => {
        $crate::i18n::tn3a($one, $few, $many, $n as i64, &[$(&$arg),+])
    };
}
