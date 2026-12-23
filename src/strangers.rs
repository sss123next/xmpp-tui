//! Незнакомцы: живые сообщения от тех, кого нет в ростере.
//!
//! Правило простое, но решить его нужно ДО создания буфера: `get_or_create_chat`
//! заводит вкладку как побочный эффект, и «отложить вкладку» постфактум
//! означало бы либо закрывать её (а закрытая вкладка — это ещё и строка в
//! ленте), либо переносить сообщения между буферами. Поэтому решение принимает
//! [`incoming_route`], а вызывающий (`src/app/event.rs`) только исполняет.
//!
//! Список собеседников живёт в `App::strangers` ([`Parked`]), строки вкладке
//! пересобираются целиком ([`stranger_line`]) по образцу hotlist: список — вид,
//! а не хранилище. Полный текст каждой реплики пишет история (`history.db`),
//! так что из списка ничего не теряется: Enter по строке заводит чат, и
//! `load_history_if_empty` достаёт из базы всё, что было накоплено.

/// Куда уходит входящее 1-на-1 сообщение.
#[derive(Debug, PartialEq, Eq)]
pub enum Route {
    /// Обычная дорога: свой буфер-чат.
    Chat,
    /// Вкладка незнакомцев, чат не заводится.
    Strangers,
}

/// Дорога входящего личного сообщения.
///
/// В «незнакомцы» уходит только живая реплика того, кого нет в ростере и чей
/// чат не открыт. Всё остальное — как раньше:
///
/// - `enabled = false` — правило выключено опцией `[ui] strangers_tab`;
/// - `in_roster` — контакт на месте, ему обычная дорога;
/// - `has_open_buffer` — человек сам открыл этот чат (`/open`, Enter по строке
///   незнакомцев, закладка): после этого реплики едут в чат;
/// - `is_self` — собственная копия (carbon): она обязана попасть в тот же
///   разговор, что и оригинал, иначе «отправлено» и «получено» разъедутся;
/// - `archived` — станция из MAM/forward-fill (у неё есть метка). Такую
///   выкладку просил сам человек, и парковать её — значит прятать ответ на
///   собственный запрос.
pub fn incoming_route(
    in_roster: bool,
    has_open_buffer: bool,
    is_self: bool,
    archived: bool,
    enabled: bool,
) -> Route {
    if enabled && !(in_roster || has_open_buffer || is_self || archived) {
        Route::Strangers
    } else {
        Route::Chat
    }
}

/// Один незнакомец в списке: последнее слово, сколько их накопилось, когда.
#[derive(Debug, Clone)]
pub struct Parked {
    /// Голый JID — ключ разговора, им же строится чат при открытии.
    pub jid: String,
    /// Подпись в строке: узел JID (`alice` у `alice@t.org`), а если узла нет —
    /// адрес целиком.
    pub nick: String,
    /// Последнее сообщение (обрезано до [`PREVIEW_CHARS`]).
    pub preview: String,
    /// Сколько реплик от этого адреса накоплено.
    pub count: usize,
    /// Метка последней реплики, Unix-секунды.
    pub stamp: i64,
}

/// Сколько символов тела показываем в строке списка.
pub const PREVIEW_CHARS: usize = 60;

/// Ник для подписи: узел адреса, а без узла — адрес целиком.
pub fn nick_of(jid: &str) -> String {
    match jid.split_once('@') {
        Some((node, _)) if !node.is_empty() => node.to_string(),
        _ => jid.to_string(),
    }
}

/// Зарегистрировать реплику. Тот же адрес — та же строка с выросшим счётчиком:
/// десять сообщений одного спамера не должны забивать список десятью строками.
pub fn park(list: &mut Vec<Parked>, jid: &str, body: &str, stamp: i64) {
    if let Some(existing) = list.iter_mut().find(|p| p.jid == jid) {
        existing.count += 1;
        existing.preview = preview(body);
        existing.stamp = stamp;
        return;
    }
    list.push(Parked {
        jid: jid.to_string(),
        nick: nick_of(jid),
        preview: preview(body),
        count: 1,
        stamp,
    });
}

/// Убрать собеседника из списка — чат открыт, дальше реплики пойдут в него.
pub fn forget(list: &mut Vec<Parked>, jid: &str) {
    list.retain(|p| p.jid != jid);
}

/// Порядок строк: свежие сверху, при равных метках — по адресу, чтобы список не
/// переставлялся от пересборки к пересборке без причины.
pub fn sorted(list: &[Parked]) -> Vec<Parked> {
    let mut out: Vec<Parked> = list.to_vec();
    out.sort_by(|a, b| b.stamp.cmp(&a.stamp).then_with(|| a.jid.cmp(&b.jid)));
    out
}

/// Строка списка: `[время] <ник> — превью (N)`. `time` считает вызывающий —
/// формат метки знает о приложении (`[ui] date_format`), модуль про него не
/// должен ничего знать.
pub fn stranger_line(p: &Parked, time: &str) -> String {
    format!("[{time}] <{}> — {} ({})", p.nick, p.preview, p.count)
}

/// Превью тела: первая строка, не длиннее [`PREVIEW_CHARS`] символов.
fn preview(body: &str) -> String {
    let first_line = body.lines().next().unwrap_or("");
    let mut out: String = first_line.chars().take(PREVIEW_CHARS).collect();
    if first_line.chars().count() > PREVIEW_CHARS {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_дорога_выбирается_только_для_чужого_живого_сообщения() {
        assert_eq!(
            incoming_route(false, false, false, false, true),
            Route::Strangers,
            "живое от того, кого нет в ростере, паркуется"
        );
        for (in_roster, open, own, archived) in [
            (true, false, false, false),
            (false, true, false, false),
            (false, false, true, false),
            (false, false, false, true),
        ] {
            assert_eq!(
                incoming_route(in_roster, open, own, archived, true),
                Route::Chat,
                "ростер={in_roster} открыт={open} свой={own} архив={archived} — обычная дорога"
            );
        }
        assert_eq!(
            incoming_route(false, false, false, false, false),
            Route::Chat,
            "выключенная опция возвращает прежнее поведение"
        );
    }

    #[test]
    fn test_ник_берётся_из_узла_а_без_узла_берётся_адрес() {
        assert_eq!(nick_of("alice@t.org"), "alice");
        assert_eq!(nick_of("t.org"), "t.org");
        assert_eq!(nick_of("Alice@t.org"), "Alice");
    }

    #[test]
    fn test_реплики_одного_адреса_растут_в_одной_строке() {
        let mut list = Vec::new();
        park(&mut list, "bot@spam.ru", "раз", 100);
        park(&mut list, "bot@spam.ru", "два", 101);
        park(&mut list, "bot@spam.ru", "три", 102);
        assert_eq!(list.len(), 1, "один адрес — одна строка");
        assert_eq!(list[0].count, 3);
        assert_eq!(list[0].preview, "три", "показываем последнюю реплику");
        assert_eq!(list[0].stamp, 102);
    }

    #[test]
    fn test_список_сортирован_свежими_наверх() {
        let mut list = Vec::new();
        park(&mut list, "old@t.org", "старое", 10);
        park(&mut list, "new@t.org", "свежее", 20);
        park(&mut list, "mid@t.org", "среднее", 15);
        let ordered = sorted(&list);
        let order: Vec<&str> = ordered.iter().map(|p| p.jid.as_str()).collect();
        assert_eq!(order, vec!["new@t.org", "mid@t.org", "old@t.org"]);
    }

    #[test]
    fn test_строка_называет_ника_превью_и_число_реплик() {
        let mut list = Vec::new();
        park(&mut list, "spam@bot.ru", "купите слонов", 42);
        assert_eq!(
            stranger_line(&list[0], "11:20"),
            "[11:20] <spam> — купите слонов (1)"
        );
    }

    #[test]
    fn test_длинное_тело_обрезано_на_границе_символа() {
        let long = "абвгдежзийклмнопрстуфхцчшщъыьэюя".repeat(4);
        let p = preview(&long);
        assert_eq!(p.chars().count(), PREVIEW_CHARS + 1, "60 символов + «…»");
        assert!(p.ends_with('…'));
    }

    #[test]
    fn test_многострочное_тело_показано_первой_строкой() {
        let mut list = Vec::new();
        park(&mut list, "a@t.org", "первая\nвторая", 1);
        assert_eq!(list[0].preview, "первая");
    }

    #[test]
    fn test_забытый_собеседник_уходит_из_списка() {
        let mut list = Vec::new();
        park(&mut list, "a@t.org", "раз", 1);
        park(&mut list, "b@t.org", "два", 2);
        forget(&mut list, "a@t.org");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].jid, "b@t.org");
        forget(&mut list, "нет-такого@t.org");
        assert_eq!(list.len(), 1, "чужой адрес ничего не меняет");
    }
}
