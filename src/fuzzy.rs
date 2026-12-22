//! fzf-подобный поиск по списку: подпоследовательность с оценкой, а не
//! `contains`.
//!
//! Движок один на всё дерево: окно Tab-дополнения, browse-окно справки и выбор
//! файла фильтруют список одними руками. Второй движок — это два понимания
//! «что нашлось», и разъезжаются они молча: человек набирает `s26`, окно
//! отвечает пусто, и непонятно, то ли файла нет, то ли поиск его не ищет.
//!
//! Почему жадный левый проход, а не динамическое программирование, как в
//! настоящем fzf: `CompletionPopup::filtered()` зовётся на каждое движение
//! каретки и на каждую отрисовку, а список — это каталог, в котором бывает
//! несколько тысяч строк. Левое-левое совпадение стоит дороже правого ровно
//! в тех случаях, где человек это заметит (дополнение путей), и стоит ноль
//! лишних аллокаций на каждое нажатие клавиши.

/// После этих символов буква стоит дороже: `src/m` находят по `sm`, и это тот
/// же приём, по которому шелл дополняет пути.
const SEPARATORS: [char; 7] = ['/', '-', '_', '.', ' ', ':', '@'];

/// Совпала первая буква строки — кандидат читается как начало слова.
const START_BONUS: i64 = 10;
/// Буква сразу после разделителя — начало следующего элемента пути или слова.
const SEPARATOR_BONUS: i64 = 8;
/// Буква сразу за предыдущей совпавшей — фрагент набран слитно, как в имени.
const CONSECUTIVE_BONUS: i64 = 6;
/// Любое совпадение вообще.
const MATCH: i64 = 1;
/// За каждую пропущенную между совпадениями букву.
const GAP_PENALTY: i64 = 1;

/// Регистрация без аллокаций: `char::to_lowercase` возвращает итератор
/// (у `İ` две буквы), нам достаточно первой.
fn lower(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// Оценка соответствия `haystack` запросу `needle`; `None` — если игла не
/// набирается подпоследовательностью и показывать этот кандидат не за что.
///
/// Регистр не важен, и не только ASCII: фильтр по-русски обязан находить
/// русское же слово.
pub fn score(haystack: &str, needle: &str) -> Option<i64> {
    if needle.is_empty() {
        return Some(0);
    }
    let needle: Vec<char> = needle.chars().map(lower).collect();
    score_lower(haystack, &needle)
}

/// Кандидаты, набранные из запроса, лучший — первым; оценивается ключ, а не
/// сам элемент, и возвращаются ссылки на элементы, а не копии.
///
/// Ключ отделён от элемента нарочно: список файлов набирается по имени, а
/// наружу отдаётся путь целиком. Оценивайся путь — и буквы каталога, в котором
/// лежит файл, искали бы то, чего в фильтре нет (`/tmp/repo/notes.txt`
/// набиралось из `re` буквами `repo`). Там, где список и есть то, что фильтруют
/// — команды, адреса, темы справки, — ключом отдают саму строку.
///
/// Ничьи сохраняют порядок списка: `sort_by_key` устойчива, а список каталога и
/// так отсортирован так, как его показывают.
pub fn rank_by<'a, T, F>(items: &'a [T], needle: &str, mut key: F) -> Vec<&'a T>
where
    F: for<'b> FnMut(&'b T) -> &'b str,
{
    if needle.is_empty() {
        return items.iter().collect();
    }
    let needle: Vec<char> = needle.chars().map(lower).collect();
    let mut scored: Vec<(i64, &T)> = items
        .iter()
        .filter_map(|item| score_lower(key(item), &needle).map(|s| (s, item)))
        .collect();
    // `sort_by_key` устойчива, как и `sort_by`: ничьи остаются в порядке списка.
    scored.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    scored.into_iter().map(|(_, item)| item).collect()
}

/// Жадный левый проход по `haystack`. Счёт копится по буквам иглы: начало
/// строки и буква после разделителя дороже середины слова, слитный фрагмент
/// дороже разнесённого по строке, разрыв между буквами наказывается.
///
/// Разрыв перед первой совпавшей буквой не наказывается: в списке каталога
/// человек ищет по имени, а имя лежит в хвосте пути, и штраф за префикс
/// уронил бы ровно те строки, которые ему нужны.
fn score_lower(haystack: &str, needle: &[char]) -> Option<i64> {
    let hay: Vec<char> = haystack.chars().map(lower).collect();
    let mut score = 0i64;
    let mut hit = 0usize;
    let mut prev: Option<usize> = None;
    for (i, &c) in hay.iter().enumerate() {
        if hit >= needle.len() {
            break;
        }
        if c != needle[hit] {
            continue;
        }
        let mut gain = MATCH;
        if i == 0 {
            gain += START_BONUS;
        } else if SEPARATORS.contains(&hay[i - 1]) {
            gain += SEPARATOR_BONUS;
        }
        if prev.is_some_and(|p| p + 1 == i) {
            gain += CONSECUTIVE_BONUS;
        }
        if let Some(p) = prev {
            score -= (i - p - 1) as i64 * GAP_PENALTY;
        }
        score += gain;
        prev = Some(i);
        hit += 1;
    }
    (hit == needle.len()).then_some(score)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ключ — сама строка: список команд и адресов фильтруется целиком, там
    /// делить путь и имя нечего.
    fn whole(item: &String) -> &str {
        item
    }

    fn ranks(items: &[&str], needle: &str) -> Vec<String> {
        let owned: Vec<String> = items.iter().map(|s| s.to_string()).collect();
        rank_by(&owned, needle, whole)
            .into_iter()
            .cloned()
            .collect()
    }

    #[test]
    fn test_a_subsequence_matches_and_a_missing_letter_does_not() {
        assert!(score("worried", "wd").is_some(), "между буквами есть разрыв");
        assert!(score("screenshot_2026.png", "s26").is_some());
        assert!(score("worried", "dw").is_none(), "порядок букв не обсуждается");
        assert!(score("worried", "worriedx").is_none(), "буквы, которой нет, не простить");
        assert!(score("ab", "abc").is_none(), "игла длиннее сена");
    }

    #[test]
    fn test_an_empty_needle_matches_everything_equally() {
        assert_eq!(score("anything", ""), Some(0));
        assert_eq!(ranks(&["b", "a"], ""), ["b", "a"], "пустой запрос — порядок списка");
    }

    #[test]
    fn test_the_better_match_wins() {
        assert_eq!(
            ranks(&["ashamed", "sad", "satisfied"], "sa").as_slice(),
            ["sad", "satisfied", "ashamed"],
            "начало строки и слитный фрагмент дороже середины слова"
        );
        assert!(
            score("sad", "sa").unwrap() > score("ashamed", "sa").unwrap(),
            "цена совпадения идёт от начала строки и слитности, а не от порядка списка"
        );
    }

    /// `src/m` находят по `sm`, а буква после `/` стоит дороже той, что в
    /// середине имени — иначе список каталога сортировался бы против того, как
    /// в него смотрят.
    #[test]
    fn test_a_letter_after_a_separator_beats_one_inside_a_word() {
        assert_eq!(
            ranks(&["axb", "a-b"], "ab").as_slice(),
            ["a-b", "axb"],
            "буква после разделителя дороже буквы внутри слова"
        );
        assert_eq!(
            ranks(&["report.md", "mine/report.md"], "rep").as_slice(),
            ["report.md", "mine/report.md"],
            "то, что лежит ближе, впереди"
        );
    }

    #[test]
    fn test_the_gap_between_letters_is_penalised() {
        // Разделителей в наполнителе нет нарочно: буква после `-` или `/`
        // стоит дороже сама по себе, и этот бонус заглушил бы штраф за разрыв.
        assert!(
            score("abcd", "ad").unwrap() > score("aXXXXXXd", "ad").unwrap(),
            "разрыв в две буквы дешевле разрыва в шесть"
        );
    }

    /// Регистр не важен, и не только ASCII: фильтр по-русски обязан находить
    /// русское же слово.
    #[test]
    fn test_the_filter_ignores_case_beyond_ascii() {
        assert_eq!(
            ranks(&["Friend@Example.Org"], "fe").len(),
            1,
            "латиница в разных регистрах"
        );
        assert_eq!(
            ranks(&["сообщение"], "ОБЩ").len(),
            1,
            "кириллица в разных регистрах"
        );
        assert!(score("сообщение", "общ").is_some());
    }

    /// Ничьи сохраняют порядок списка: каталог отсортирован так, как его
    /// показывают, и перестановка равных по цене строк — это дрожащий список.
    #[test]
    fn test_equal_scores_keep_the_order_of_the_list() {
        assert_eq!(
            ranks(&["aa", "ab", "ac"], "a").as_slice(),
            ["aa", "ab", "ac"]
        );
    }

    /// Оценивают ключ, а отдают элемент целиком: список файлов набирается по
    /// имени, а показывает путь к файлу.
    #[test]
    fn test_rank_by_scores_the_key_and_returns_the_item() {
        #[derive(Debug, PartialEq)]
        struct Entry {
            path: String,
            name: String,
        }
        fn name(entry: &Entry) -> &str {
            &entry.name
        }
        let entries = vec![
            Entry {
                path: "/tmp/repo/notes.txt".into(),
                name: "notes.txt".into(),
            },
            Entry {
                path: "/tmp/repo/report.md".into(),
                name: "report.md".into(),
            },
        ];
        assert_eq!(
            rank_by(&entries, "re", name),
            vec![&entries[1]],
            "буквы каталога в поиске по имени не участвуют"
        );
        assert_eq!(
            rank_by(&entries, "", name),
            vec![&entries[0], &entries[1]],
            "пустой запрос — порядок списка"
        );
    }

    /// Игла и сено могут быть не по-английски: посимвольный проход не имеет
    /// права ни сорваться на границе символа, ни перепутать порядок букв.
    #[test]
    fn test_multibyte_needle_does_not_panic_on_boundaries() {
        assert!(score("你好世界", "好世").is_some());
        assert!(score("你好世界", "世好").is_none());
    }
}
