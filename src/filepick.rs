//! Выбор файла и каталога для Tab: список того, что лежит по набираемому пути.
//!
//! Окно одно на всё дерево — то же, что показывает `fzf`-дополнение команд и
//! browse-окно [`crate::help`], и фильтр в нём тот же ([`crate::fuzzy`]). Здесь
//! только модель: какое слово раскрыть в каталог и что в нём видно.
//!
//! Почему список строит отдельный модуль, а не `completion::find_candidates`:
//! у дополнения путей другая единица — каталог вместо ростера, слэш на конце у
//! каталога и своя причина молчать (файла нет). Разъезжаются они ровно здесь, в
//! решении «какое слово дополняем», которое принимает `App::handle_tab`: два
//! места, выбирающих режим порознь, обязательно разошлись бы — Enter подставлял
//! бы одно, а рисовальщик показывал другое.

use std::path::PathBuf;

/// Команды корня, у которых аргумент — файл на диске: `/ox import` берёт его
/// вторым словом (после подкоманды), `/ox export` — третьим (перед ним
/// необязательный адрес). Список короткий нарочно: `/open <jid>` дополняется
/// адресами, `/config [example]` — ключами, и файловый список там только
/// мешал бы под кареткой. Сторож
/// `test_the_picker_covers_every_command_that_takes_a_file` не даст списку
/// отстать от справочника. Файловые аргументы `/ft` живут отдельно:
/// [`FT_FILE_SUBS`] — подкоманды раздела не команды, и в справочнике корня
/// их нет.
const PATH_ARG_COMMANDS: [&str; 1] = ["ox"];

/// Подкоманды `/ft`, у которых просят файл: `/ft upload`, `/ft ibb`,
/// `/ft s5b`. У `/ft status` и `/ft s5b-proxy` файла нет, и список под ними
/// показывать нечего.
const FT_FILE_SUBS: [&str; 3] = ["upload", "ibb", "s5b"];

/// Что раскрыть в список: каталог на диске, как он набран и что уже набрано
/// после него.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// Каталог так, как его читает [`std::fs::read_dir`] — с раскрытой `~`.
    pub dir: PathBuf,
    /// Как каталог набран в строке, со слэшем на конце. Кандидаты возвращаются
    /// в этом написании, чтобы в поле ввода не появлялся путь, которого человек
    /// не набирал: `~` остаётся `~`, а относительный путь остаётся относительным.
    pub prefix: String,
    /// Набранное после последнего слэша — он же фильтр окна.
    pub tail: String,
}

/// Разбирает дополняемое слово на каталог и хвост.
///
/// `~` раскрываем сами ([`crate::expand_tilde`]): шелла между нами нет, и
/// `/ft upload ~/plot.png` читает аргументы клиент. Раскрытие живёт только в
/// [`Target::dir`] — набранное написание остаётся в строке ввода.
pub fn split(word: &str) -> Target {
    let (prefix, tail) = match word.rfind('/') {
        Some(i) => (word[..=i].to_string(), word[i + 1..].to_string()),
        None => (String::new(), word.to_string()),
    };
    // Без слэша в слове каталог — текущий. Берём `"."`, а не `current_dir()`:
    // `read_dir` раскроет его сам, и тестам не придётся владеть рабочим
    // каталогом процесса, который делят все тесты сразу.
    let dir = if prefix.is_empty() {
        PathBuf::from(".")
    } else {
        PathBuf::from(crate::expand_tilde(&prefix))
    };
    Target { dir, prefix, tail }
}

impl Target {
    /// Байт, с которого в кандидате [`listing`] начинается имя файла. Им же
    /// отмеряется то, что читает фильтр окна: набранный путь — это место, а не
    /// запрос, и его буквы в поиск не входят.
    pub fn name_at(&self) -> usize {
        self.prefix.len()
    }
}

/// Содержимое каталога кандидатами окна: каталоги первыми и со слэшем, файлы
/// за ними, скрытые — только если их уже начали набирать.
///
/// Порядок важнее фильтра: в каталог смотрят сверху вниз и сначала идут внутрь,
/// поэтому `sub/` стоит перед `notes.txt`, а не там, где её поставила бы
/// сортировка по имени.
///
/// Набранное после слэша фильтрует имя, а не путь: `/ft upload /tmp/s2probe/s2` —
/// просьба про файлы на `s2`, а не про всё, что лежит в каталоге, где встречены
/// `s` и `2`. Окно Tab-дополнения фильтрует тот же список теми же руками
/// ([`crate::app::CompletionPopup::filtered`]), и там правило читается по
/// [`Target::name_at`].
pub fn listing(target: &Target) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(&target.dir) else {
        return Vec::new();
    };
    // Скрытое показано, только если его уже начали набирать: точка в фильтре —
    // это явная просьба посмотреть и то, что за ней.
    let show_hidden = target.tail.starts_with('.');
    let mut dirs: Vec<Entry> = Vec::new();
    let mut files: Vec<Entry> = Vec::new();
    for entry in entries.flatten() {
        let mut name = entry.file_name().to_string_lossy().to_string();
        if !show_hidden && name.starts_with('.') {
            continue;
        }
        // `is_dir` идёт за ссылкой: симлинк на каталог — тоже вход в него.
        let is_dir = entry.path().is_dir();
        if is_dir && !name.ends_with('/') {
            name.push('/');
        }
        let item = Entry {
            path: format!("{}{}", target.prefix, name),
            name,
        };
        if is_dir {
            dirs.push(item);
        } else {
            files.push(item);
        }
    }
    dirs.sort_by(|a, b| a.name.cmp(&b.name));
    files.sort_by(|a, b| a.name.cmp(&b.name));
    dirs.extend(files);
    if target.tail.is_empty() {
        return dirs.into_iter().map(|item| item.path).collect();
    }
    crate::fuzzy::rank_by(&dirs, &target.tail, name_of)
        .into_iter()
        .map(|item| item.path.clone())
        .collect()
}

/// Одна строка списка: путём целиком она подставляется в строку ввода, а
/// набирается по имени.
struct Entry {
    path: String,
    name: String,
}

/// Ключ фильтра — имя, а не путь: каталог, в имени которого набрано то же, что
/// и в фильтре, не имеет права показать всё своё содержимое.
fn name_of(item: &Entry) -> &str {
    &item.name
}

/// Сколько первых токенов строки — имя команды, у которой просят файл, и
/// сколько positional-слов файл вправе предварять: `/ft upload` — два токена
/// и ноль слов, `/ox export alice@x` — два токена и одно слово (необязательный
/// адрес). `None` — строка не про файл: `strip_prefix` требует ведущей косой
/// черты, так что сообщение «upload the file» пикер не ловит. Голых `/upload`
/// и `/ibb` больше нет: подкоманды раздела — в [`FT_FILE_SUBS`].
fn path_command(line: &str) -> Option<(usize, usize)> {
    let mut tokens = line.split_whitespace();
    let head = tokens.next()?.strip_prefix('/')?;
    if head == "ox" {
        // У `/ox` файл не первый positional: его ищет подкоманда, и права
        // адреса (`export [jid] <file>`) тут тоже есть.
        match tokens.next()?.trim_start_matches('/') {
            "import" => Some((2, 0)),
            "export" => Some((2, 1)),
            _ => None,
        }
    } else if head == "ft" {
        let sub = tokens.next()?.trim_start_matches('/');
        FT_FILE_SUBS.contains(&sub).then_some((2, 0))
    } else {
        PATH_ARG_COMMANDS.contains(&head).then_some((1, 0))
    }
}

/// Слово, над которым надо показать список файлов; `None` — пикеру здесь не
/// место, и Tab решает `completion::find_candidates`.
///
/// `col` — символ в склеенной строке ввода, ровно то, что считает
/// `App::handle_tab`. Проверяется пять вещей, и каждая ловит свою беду: команда
/// берёт файл; каретка в конце слова; слово — не имя команды и не её подкоманда;
/// слот файла ещё свободен и каретка не стоит после флага.
pub fn word_under_cursor(line: &str, col: usize) -> Option<String> {
    let (consumed, ahead) = path_command(line)?;
    let (start, end) = crate::completion::word_bounds(line, col);
    // Каретка в середине слова — человек правит набранное, а не просит список.
    if end != col {
        return None;
    }
    let head = &line[..start];
    // Между именем команды и словом обязан быть пробел: `/ft upload<Tab>` про саму
    // команду, а не про файлы текущего каталога.
    if !head.chars().any(char::is_whitespace) {
        return None;
    }
    let tokens: Vec<&str> = head.split_whitespace().collect();
    // Имя команды — два токена (`/ft upload`, `/ox import`), и пока второй не
    // набран, под кареткой сама подкоманда: ей список команд, а не каталог.
    if tokens.len() < consumed {
        return None;
    }
    // После флага значение набирают не файлом: у `--jid` свой список — адреса,
    // у `--mime` — тип содержимого.
    if tokens.last().is_some_and(|token| token.starts_with('-')) {
        return None;
    }
    let positional = tokens
        .iter()
        .skip(consumed)
        .filter(|token| !token.starts_with('-'))
        .count();
    if positional > ahead {
        return None;
    }
    // Значение со снятыми кавычками: пикеру нужен путь, а не его запись. Пустой
    // span (каретка на пустом месте после пробела) — как раньше, пустое слово.
    Some(
        crate::cmdline::tokens_with_spans(line)
            .into_iter()
            .find(|(span, _)| *span == (start, end))
            .map(|(_, value)| value)
            .unwrap_or_default(),
    )
}

/// Имена команд, чей аргумент — файл (ради сторожа над справочником).
pub fn path_arg_names() -> &'static [&'static str] {
    &PATH_ARG_COMMANDS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> tempfile::TempDir {
        tempfile::TempDir::with_prefix(format!("xmpp-tui-pick-{tag}-")).unwrap()
    }

    /// Кандидаты с общим префиксом `/tmp/…/` сравнимы только по имени: префикс
    /// на порядок не влияет, а в ожидании он съел бы каждую строку.
    fn names(target: &Target) -> Vec<String> {
        listing(target)
            .into_iter()
            .map(|c| c[target.prefix.len()..].to_string())
            .collect()
    }

    #[test]
    fn test_the_word_splits_into_a_typed_prefix_and_a_tail() {
        assert_eq!(split("/etc/pa").prefix, "/etc/");
        assert_eq!(split("/etc/pa").tail, "pa");
        assert_eq!(split("/etc/").tail, "", "слэш на конце — уже другой случай");
        assert_eq!(split("plot").prefix, "", "без слэша ищем в текущем");
        assert_eq!(split("plot").tail, "plot");
        assert_eq!(split("/").dir, PathBuf::from("/"));
    }

    /// `~` раскрываем для чтения каталога, но не для строки ввода: человек
    /// набрал тильду — тильду и обязан увидеть. Если HOME не задан, раскрытия
    /// нет и сравнение двух одинаковых `~/` ничего не проверяет — но и ломаться
    /// нечему.
    #[test]
    fn test_tilde_opens_the_home_directory_without_rewriting_the_line() {
        let target = split("~/proj");
        assert_eq!(target.prefix, "~/", "в строке остаётся то, что набрано");
        assert_eq!(target.tail, "proj");
        assert_eq!(
            target.dir,
            PathBuf::from(crate::expand_tilde("~/")),
            "а с диска читается раскрытый путь, а не каталог с тильдой в имени"
        );
    }

    #[test]
    fn test_directories_come_first_and_carry_a_trailing_slash() {
        let dir = tmp("order");
        std::fs::write(dir.path().join("aaa.txt"), b"x").unwrap();
        std::fs::create_dir(dir.path().join("zzz")).unwrap();
        std::fs::write(dir.path().join("mmm.md"), b"x").unwrap();

        let target = split(&format!("{}/", dir.path().display()));
        assert_eq!(
            names(&target),
            ["zzz/", "aaa.txt", "mmm.md"],
            "каталог — не буква в алфавите, а вход внутрь"
        );
    }

    #[test]
    fn test_hidden_files_show_only_once_asked_for() {
        let dir = tmp("hidden");
        std::fs::write(dir.path().join(".netrc"), b"x").unwrap();
        std::fs::write(dir.path().join("plot.png"), b"x").unwrap();

        let all = split(&format!("{}/", dir.path().display()));
        assert_eq!(names(&all), ["plot.png"], "файл без точки не прячется");

        let asked = Target { tail: ".".to_string(), ..all.clone() };
        assert_eq!(
            names(&asked),
            [".netrc", "plot.png"],
            "набрал точку — покажите и то, что за ней"
        );
    }

    /// `s26` находят по `screenshot_2026.png`: тот же движок, что у остального
    /// дополнения, иначе два понимания «что нашлось» в одном клиенте.
    #[test]
    fn test_the_tail_filters_the_listing_like_the_rest_of_the_completion() {
        let dir = tmp("tail");
        std::fs::write(dir.path().join("screenshot_2026.png"), b"x").unwrap();
        std::fs::write(dir.path().join("notes.txt"), b"x").unwrap();

        let target = split(&format!("{}/s2", dir.path().display()));
        assert_eq!(names(&target), ["screenshot_2026.png"]);
    }

    /// Каталог, в имени которого набрано то же, что и в фильтре, не имеет
    /// права показать своё содержимое: `/ft upload /tmp/s2probe/s2` — просьба про
    /// файлы на `s2`, а не про всё, что лежит в каталоге, где встречены `s` и
    /// `2`. Пока список ранжировался путём целиком, окно зависело от того, в
    /// какой TMPDIR гоняется тест, — и `notes.txt` попадал в него на ровном месте.
    #[test]
    fn test_the_filter_reads_the_name_not_the_directory_it_lives_in() {
        let dir = tmp("s2");
        std::fs::write(dir.path().join("notes.txt"), b"x").unwrap();
        std::fs::write(dir.path().join("plot.png"), b"x").unwrap();
        std::fs::create_dir(dir.path().join("s2-archive")).unwrap();
        let all = split(&format!("{}/", dir.path().display()));
        assert_eq!(
            names(&all),
            ["s2-archive/", "notes.txt", "plot.png"],
            "содержимое каталога предсказуемо, иначе проверка ничего не стоит"
        );

        let asked = Target {
            tail: "s2".to_string(),
            ..all.clone()
        };
        assert_eq!(
            names(&asked),
            ["s2-archive/"],
            "по фильтру идёт имя, а не путь к нему"
        );

        let missed = Target {
            tail: "zz".to_string(),
            ..all
        };
        assert!(
            names(&missed).is_empty(),
            "нет совпадения по имени — нет строки в окне: {:?}",
            names(&missed)
        );
    }

    #[test]
    fn test_a_missing_directory_is_silence_rather_than_an_error() {
        let dir = tmp("gone");
        let target = split(&format!("{}/nope/", dir.path().display()));
        assert!(listing(&target).is_empty());
    }

    fn word(line: &str) -> Option<String> {
        word_under_cursor(line, line.chars().count())
    }

    #[test]
    fn test_only_the_free_file_slot_asks_for_a_listing() {
        assert_eq!(word("/ft upload "), Some(String::new()));
        assert_eq!(word("/ft ibb plot"), Some("plot".to_string()));
        // Имя подкоманды дополняется списком подкоманд, а не каталогом.
        assert_eq!(word("/ft upload"), None);
        // Голые формы пикера больше не знают: команды уехали под `/ft`, и
        // каталог под несуществующей командой показывать не за чем.
        assert_eq!(word("/upload "), None);
        assert_eq!(word("/ibb plot"), None);
        // Слот файла занят — под кареткой уже второй аргумент.
        assert_eq!(word("/ft upload plot.png notes"), None);
        // У флага своё дополнение.
        assert_eq!(word("/ft upload plot.png --jid "), None);
        assert_eq!(word("/ft upload plot.png --jid alice@ex.org "), None);
        assert_eq!(word("/ft upload plot.png --mime "), None);
    }

    /// `/ox import <file>` и `/ox export [jid] <file>` просят файл не на первом
    /// слоте: его предваряет подкоманда, а у `export` — ещё и необязательный
    /// адрес. Справочник обещает `<file>`, сторож `hygiene_tests` требует, чтобы
    /// пикер это знал, — знать он обязан по-своему: `/ox fetch ` — это адреса.
    #[test]
    fn test_the_key_file_of_ox_is_a_file_slot() {
        assert_eq!(word("/ox import "), Some(String::new()));
        assert_eq!(
            word("/ox import ~/.xmpp"),
            Some("~/.xmpp".to_string()),
            "набранный путь остаётся набранным"
        );
        assert_eq!(
            word("/ox export "),
            Some(String::new()),
            "`export` без адреса: файл — следующее слово"
        );
        assert_eq!(
            word("/ox export alice@example.org "),
            Some(String::new()),
            "адрес перед файлом слот не съедает — он необязательный"
        );
        // Файл уже назван — третьего слота нет.
        assert_eq!(word("/ox import alice.asc extra"), None);
        // Подкоманда дополняется списком подкоманд, а не каталогом.
        assert_eq!(word("/ox import"), None);
        assert_eq!(word("/ox "), None);
        // Остальное про адреса и статус, не про файлы.
        assert_eq!(word("/ox fetch "), None);
        assert_eq!(word("/ox trust "), None);
    }

    /// Пикер обязан молчать в сообщении: «upload the file» — текст, а не вызов
    /// команды, и список файлов посреди фразы ничего не просит.
    #[test]
    fn test_a_message_about_uploading_is_not_a_command() {
        assert_eq!(word("upload the file"), None);
        assert_eq!(word("/msg alice upload the "), None);
        assert_eq!(word("/help upload "), None, "справка решает окно сама");
    }

    /// Каретка в середине слова — человек правит путь, список съел бы место и
    /// ничего не предложил бы по делу.
    #[test]
    fn test_a_caret_inside_the_word_completes_nothing() {
        let typed = "/ft upload /etc";
        assert_eq!(word(typed), Some("/etc".to_string()));
        assert_eq!(word("/ft upload /et"), Some("/et".to_string()));
        assert_eq!(
            word_under_cursor("/ft upload /etc/hosts", "/ft upload /et".chars().count()),
            None,
            "каретка не в конце слова"
        );
    }

    /// Разделители слов не косая черта, а пробел: путь читается одним словом,
    /// иначе `/ft upload /etc/hosts` дополнялся бы по кусочкам.
    #[test]
    fn test_a_path_is_one_word() {
        assert_eq!(word("/ft upload /etc/hos"), Some("/etc/hos".to_string()));
    }

    /// Кавычки склеивают путь в одно слово, но пикеру нужно значение без кавычек:
    /// с ними [`split`] искал бы каталог с кавычкой в имени. Незакрытая кавычка —
    /// это состояние набора, и она тоже снимается.
    #[test]
    fn test_a_quoted_word_is_one_path_without_its_quotes() {
        assert_eq!(
            word("/ft upload '/tmp/my file'"),
            Some("/tmp/my file".to_string())
        );
        assert_eq!(
            word(r#"/ft upload "/tmp/my file""#),
            Some("/tmp/my file".to_string())
        );
        assert_eq!(
            word("/ft upload '/tmp/my fi"),
            Some("/tmp/my fi".to_string()),
            "незакрытая кавычка — середина набора, не ошибка"
        );
    }

    /// Путь через пробел читается с диска: слово со снятыми кавычками раскрывается
    /// в `split` и каталог находится целиком.
    #[test]
    fn test_a_quoted_directory_with_a_space_lists_its_contents() {
        let root = tmp("spaced");
        let dir = root.path().join("my dir");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("one file.txt"), b"x").unwrap();

        let quoted = format!("/ft upload '{}/'", dir.display());
        let target = split(&word(&quoted).unwrap());
        assert_eq!(target.dir, dir);
        assert_eq!(names(&target), vec!["one file.txt".to_string()]);
    }
}
