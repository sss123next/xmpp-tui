//! Экстрактор фраз интерфейса в шаблон каталога (`.pot`).
//!
//! ```console
//! cargo run --example pot-extract -- po/xmpp-tui.pot
//! cargo run --example pot-extract -- --check po/xmpp-tui.pot   # отстал -> код 3
//! ```
//!
//! `xgettext` Rust не понимает, поэтому исходники обходит `syn`: наружу берутся
//! вызовы `t!`, `tn!` и `tn3!`, а формы исходного языка раскладываются в
//! индексные `msgid[i]` — ровно так, как их ждёт gettext от языка с тремя
//! плюральными формами.
//!
//! Что внутрь шаблона не попадает и почему:
//!   * файлы `*_tests.rs` и `test_harness.rs`, `#[cfg(test)] mod` и `#[test]`
//!     функции, `src/bin/` — фразы, которые печатает только тест или инструмент
//!     разработчика, переводчику не нужны;
//!   * комментарии и doc-строки — `syn` их выражениями не считает;
//!   * тело чужого макроса, которое не разбирается как список выражений
//!     (`select!`, `matches!`, `vec![x; n]`) — внутри DSL синтаксис не языковой
//!     и AST там нет. `t!` внутри обычного макроса (`format!`) виден; если он
//!     попал в неразбираемое тело, экстрактор говорит об этом в stderr — такая
//!     фраза в шаблон не попадёт, её надо вынести.
//!
//! Порядок записей детерминирован (сортировка по первой форме), заголовок уже
//! лежащего файла сохраняется дословно, и файл не перезаписывается, когда
//! содержимое не изменилось: `include_str!` следит за временем правки, и холостая
//! запись каждый раз пересобирала бы библиотеку.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::{env, fs, io, process};

use syn::parse::Parser;
use syn::punctuated::Punctuated;
use syn::visit::Visit;
use syn::{Expr, Lit, Macro, Meta};

/// Заголовок для шаблона, которого ещё нет. Отметки времени здесь нет намеренно:
/// файл лежит в git, и дата шумела бы в диффе на каждую перегенерацию. Формула
/// описывает исходный язык — русский, с его тремя плюральными формами.
const DEFAULT_HEADER: &str = concat!(
    "# Список фраз интерфейса xmpp-tui; порождается `examples/pot-extract.rs`.\n",
    "msgid \"\"\n",
    "msgstr \"\"\n",
    "\"Project-Id-Version: xmpp-tui\\n\"\n",
    "\"MIME-Version: 1.0\\n\"\n",
    "\"Content-Type: text/plain; charset=UTF-8\\n\"\n",
    "\"Content-Transfer-Encoding: 8bit\\n\"\n",
    "\"Plural-Forms: nplurals=3; plural=(n%10==1 && n%100!=11 ? 0 : n%10>=2 && n%10<=4 && (n%100 < 10 || n%100 >= 20) ? 1 : 2);\\n\"\n",
    "\"X-Generator: examples/pot-extract.rs\\n\"\n",
);

/// Макросы, чьи аргументы мы считаем фразами интерфейса, и число форм в каждой.
const PHRASE_MACROS: [(&str, usize); 3] = [("t", 1), ("tn", 2), ("tn3", 3)];

/// Одна фраза: формы исходного языка (`msgid[i]`) и файлы, где она встречается.
#[derive(Default)]
struct Phrase {
    forms: Vec<String>,
    files: BTreeSet<String>,
}

struct Extractor<'a> {
    file: &'a str,
    phrases: &'a mut BTreeMap<String, Phrase>,
    errors: &'a mut Vec<String>,
}

impl<'ast> Visit<'ast> for Extractor<'_> {
    fn visit_macro(&mut self, mac: &'ast Macro) {
        if let Some((name, count)) = phrase_macro(mac) {
            if let Err(reason) = self.collect(name, count, mac) {
                self.errors.push(format!("{}: {reason}", self.file));
            }
        }
        self.descend(mac);
    }

    fn visit_item_mod(&mut self, node: &'ast syn::ItemMod) {
        if is_cfg_test(&node.attrs) || node.ident == "tests" {
            return;
        }
        syn::visit::visit_item_mod(self, node);
    }

    fn visit_item_fn(&mut self, node: &'ast syn::ItemFn) {
        if has_test_attr(&node.attrs) {
            return;
        }
        syn::visit::visit_item_fn(self, node);
    }

    fn visit_impl_item_fn(&mut self, node: &'ast syn::ImplItemFn) {
        if has_test_attr(&node.attrs) {
            return;
        }
        syn::visit::visit_impl_item_fn(self, node);
    }
}

impl Extractor<'_> {
    /// Спускается в аргументы макроса. Штатный `visit_macro` не обходит ничего:
    /// тело макроса — это `TokenStream`, а не AST, так что `t!`, сидящий внутри
    /// `format!`, остался бы для экстрактора невидимкой — ровно так терялись
    /// фразы, напечатанные `format!("… {}", t!("…"))`. Тело разбирается как
    /// список выражений; где разбор невозможен (чужой DSL), кричим в stderr:
    /// потерянная фраза, о которой молчат, — хуже шумного предупреждения.
    fn descend(&mut self, mac: &Macro) {
        // `macro_rules!` — определение макроса, а не вызов: внутри него шаблон
        // вызова, а не фраза, и кричать на него — значит глушить полезные
        // сообщения.
        if mac
            .path
            .segments
            .last()
            .is_some_and(|s| s.ident == "macro_rules")
        {
            return;
        }
        let Ok(args) =
            Punctuated::<Expr, syn::token::Comma>::parse_terminated.parse2(mac.tokens.clone())
        else {
            // Тело не разбирается как список выражений — чужой DSL (`select!`,
            // `matches!`, `vec![x; n]`). Тревожимся только когда внутри правда
            // мелькает имя макроса-фразы: иначе предупреждение выло бы на
            // каждый `matches!`, а потерять надо ровно одну фразу.
            let body = mac.tokens.to_string();
            if PHRASE_MACROS
                .iter()
                .any(|(name, _)| mentions_word(&body, name))
            {
                let name = mac
                    .path
                    .segments
                    .last()
                    .map_or_else(String::new, |s| s.ident.to_string());
                eprintln!(
                    "warning: {}: `t!` внутри `{name}!` — тело не разобрано, фраза в шаблон \
                     не попала; вынесите её из тела макроса",
                    self.file
                );
            }
            return;
        };
        for arg in args {
            self.visit_expr(&arg);
        }
    }

    /// Разбирает вызов `t!`/`tn!`/`tn3!`: первые `count` аргументов обязаны быть
    /// строковыми литералами, остальные — аргументы подстановки — нас не касаются.
    fn collect(&mut self, name: &str, count: usize, mac: &Macro) -> Result<(), String> {
        if !matches!(mac.delimiter, syn::MacroDelimiter::Paren(_)) {
            return Err(format!("`{name}!` в чужих скобках — ждём круглых"));
        }
        let args = Punctuated::<Expr, syn::token::Comma>::parse_terminated
            .parse2(mac.tokens.clone())
            .map_err(|e| format!("`{name}!` не разобран: {e}"))?;
        if args.len() < count {
            return Err(format!("`{name}!` ждёт {count} форм, передано {}", args.len()));
        }
        let mut forms = Vec::with_capacity(count);
        for (index, arg) in args.iter().take(count).enumerate() {
            let Some(Lit::Str(text)) = literal(arg) else {
                return Err(format!(
                    "форма {index} фразы `{name}` — не строковый литерал: ключом каталога \
                     может быть только написанная в исходнике строка"
                ));
            };
            let value = text.value();
            if value.is_empty() {
                return Err(format!("форма {index} фразы `{name}` пуста"));
            }
            forms.push(value);
        }
        let phrase = self.phrases.entry(forms[0].clone()).or_default();
        if phrase.forms.is_empty() {
            phrase.forms = forms.clone();
        } else if phrase.forms != forms {
            return Err(format!(
                "фраза {:?} встречается с разными формами: {:?} и {:?} — одинаковый ключ \
                 обязан означать одну и ту же запись",
                phrase.forms[0], phrase.forms, forms
            ));
        }
        phrase.files.insert(self.file.to_string());
        Ok(())
    }
}

fn literal(arg: &Expr) -> Option<&Lit> {
    match arg {
        Expr::Lit(literal) => Some(&literal.lit),
        _ => None,
    }
}

/// `word` встречается в тексте отдельным словом. Тело неразобранного макроса
/// смотрим по «печатному» виду токенов: `TokenStream` печатает их с пробелами
/// вокруг знаков препинания (`t ! ("x")`), поэтому имя macro-вызова становится
/// отдельным токеном. Подстрокой искать нельзя — `t` нашёлся бы в `format` или
/// `write`.
fn mentions_word(text: &str, word: &str) -> bool {
    text.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .any(|part| part == word)
}

/// Макрос фразы интерфейса и число его форм; путь до имени (`crate::t!`) не важен.
fn phrase_macro(mac: &Macro) -> Option<(&'static str, usize)> {
    let ident = &mac.path.segments.last()?.ident;
    PHRASE_MACROS.into_iter().find(|(name, _)| ident == *name)
}

/// `#[cfg(test)]` — ищется отдельным элементом списка, а не подстрокой: подстрока
/// нашла бы её в `#[cfg(not(test))]` и в `#[cfg(feature = "test")]`.
fn is_cfg_test(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        if !attr.path().is_ident("cfg") {
            return false;
        }
        attr.parse_args_with(Punctuated::<Meta, syn::token::Comma>::parse_terminated)
            .map(|nested| {
                nested
                    .into_iter()
                    .any(|meta| matches!(meta, Meta::Path(path) if path.is_ident("test")))
            })
            .unwrap_or(false)
    })
}

fn has_test_attr(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| attr.path().is_ident("test") || attr.path().is_ident("test_log"))
}

/// Файлы, чьи фразы в шаблон не идут: тесты и инструменты разработчика.
fn skipped(path: &Path) -> bool {
    let name = path.file_name().and_then(|name| name.to_str()).unwrap_or("");
    path.starts_with("src/bin")
        || name.ends_with("_tests.rs")
        || name == "test_harness.rs"
}

fn sources(root: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    for entry in fs::read_dir(root).map_err(|e| format!("{}: {e}", root.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        if entry.file_type().map_err(|e| e.to_string())?.is_dir() {
            sources(&path, out)?;
        } else if path.extension().is_some_and(|ext| ext == "rs") && !skipped(&path) {
            out.push(path);
        }
    }
    Ok(())
}

/// Экранирует строку так, как gettext пишет её в кавычках, — обратная операция к
/// раскрытию escapes в `i18n`.
fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\{:03o}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn render(phrases: &BTreeMap<String, Phrase>) -> String {
    let mut out = String::new();
    for phrase in phrases.values() {
        out.push_str("#:");
        for file in &phrase.files {
            out.push(' ');
            out.push_str(file);
        }
        out.push('\n');
        match phrase.forms.len() {
            1 => {
                out.push_str(&format!("msgid {}\nmsgstr \"\"\n", quote(&phrase.forms[0])));
            }
            2 => {
                out.push_str(&format!(
                    "msgid {}\nmsgid_plural {}\nmsgstr[0] \"\"\nmsgstr[1] \"\"\n",
                    quote(&phrase.forms[0]),
                    quote(&phrase.forms[1])
                ));
            }
            _ => {
                for (index, form) in phrase.forms.iter().enumerate() {
                    out.push_str(&format!("msgid[{index}] {}\n", quote(form)));
                }
                for index in 0..phrase.forms.len() {
                    out.push_str(&format!("msgstr[{index}] \"\"\n"));
                }
            }
        }
        out.push('\n');
    }
    out
}

/// Заголовок уже лежащего в файле шаблона — до первой пустой строки. Сохраняем
/// его дословно: поправить форму или добавить `X-Translator` может человек, и
/// перегенерация не имеет права это затирать.
fn existing_header(text: &str) -> Option<&str> {
    if !text.contains("nplurals=") {
        return None;
    }
    Some(&text[..text.find("\n\n").unwrap_or(text.len())])
}

fn assemble(header: &str, body: &str) -> String {
    if body.is_empty() {
        format!("{}\n", header.trim_end())
    } else {
        format!("{}\n\n{body}", header.trim_end())
    }
}

fn main() {
    let mut check = false;
    let mut target: Option<PathBuf> = None;
    for arg in env::args().skip(1) {
        if arg == "--check" {
            check = true;
        } else if arg.starts_with('-') {
            eprintln!("неизвестный флаг {arg} — знаю только --check");
            process::exit(2);
        } else if target.is_none() {
            target = Some(PathBuf::from(arg));
        }
    }
    let target = target.unwrap_or_else(|| PathBuf::from("po/xmpp-tui.pot"));

    let mut files = Vec::new();
    if let Err(reason) = sources(Path::new("src"), &mut files) {
        eprintln!("pot-extract: {reason}");
        process::exit(1);
    }
    files.sort();

    let mut phrases: BTreeMap<String, Phrase> = BTreeMap::new();
    let mut errors = Vec::new();
    for path in &files {
        let display = path.display().to_string();
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) => {
                errors.push(format!("{display}: {e}"));
                continue;
            }
        };
        let syntax = match syn::parse_file(&text) {
            Ok(syntax) => syntax,
            Err(e) => {
                errors.push(format!("{display}: синтаксис: {e}"));
                continue;
            }
        };
        let mut extractor =
            Extractor { file: &display, phrases: &mut phrases, errors: &mut errors };
        extractor.visit_file(&syntax);
    }

    if !errors.is_empty() {
        for error in &errors {
            eprintln!("pot-extract: {error}");
        }
        eprintln!("pot-extract: фразы не записаны — шаблон остался как был");
        process::exit(1);
    }

    let existing = fs::read_to_string(&target).unwrap_or_default();
    let header = existing_header(&existing).unwrap_or(DEFAULT_HEADER);
    let rendered = assemble(header, &render(&phrases));

    if check {
        if rendered != existing {
            eprintln!(
                "pot-extract: {} отстаёт от исходников — фраз сейчас {}, перегенерируйте",
                target.display(),
                phrases.len()
            );
            process::exit(3);
        }
        println!("{}: актуален, фраз {}", target.display(), phrases.len());
        return;
    }

    if rendered == existing {
        println!("{}: без изменений, фраз {}", target.display(), phrases.len());
        return;
    }
    if let Err(e) = write(&target, &rendered) {
        eprintln!("{}: {e}", target.display());
        process::exit(1);
    }
    println!("{}: фраз {}", target.display(), phrases.len());
}

fn write(path: &Path, text: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, text)
}
